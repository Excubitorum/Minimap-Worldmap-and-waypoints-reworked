// SPDX-License-Identifier: GPL-3.0-only
use crate::runtime::{
    self, Waypoint, WaypointIcon, tr,
    waypoint_chat::{SharedWaypoint, valid_recipient},
};
use mod_api::{
    ChatFilter, ClientChatReceivedEvent, ClientHost, Text,
    text::{TextClick, TextStyle},
};
use std::{
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
    sync::Mutex,
};

pub(crate) const IMPORT_COMMAND: &str = "mwwr_import_waypoint";

#[derive(Default)]
struct Sharing {
    world: String,
    outgoing: Option<(String, String)>,
    result: Option<String>,
    offers: VecDeque<(u64, SharedWaypoint)>,
    serial: u64,
    tokens: RandomState,
}

static SHARING: std::sync::LazyLock<Mutex<Sharing>> = std::sync::LazyLock::new(Mutex::default);

fn sharing() -> std::sync::MutexGuard<'static, Sharing> {
    SHARING.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn update_world(world: &str) {
    let mut state = sharing();
    if state.world != world {
        state.world = world.to_owned();
        state.outgoing = None;
        state.offers.clear();
        state.result = None;
    }
}

pub fn recipients(host: &dyn ClientHost) -> Vec<String> {
    let local = host.local_player().map(|player| player.uuid());
    let Some(list) = host.client_session().client_tab_list() else {
        return Vec::new();
    };
    let mut names: Vec<_> = list
        .entries
        .into_iter()
        .filter(|entry| local != Some(entry.uuid) && valid_recipient(&entry.name))
        .map(|entry| entry.name)
        .collect();
    names.sort_by_cached_key(|name| name.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

pub fn queue(world: &str, message: String, recipient: Option<&str>) {
    let mut state = sharing();
    if world.is_empty() || state.world != world || message.is_empty() {
        return;
    }
    let line = match recipient {
        Some(name) if valid_recipient(name) => format!("/msg {name} {message}"),
        Some(_) => return,
        None => message,
    };
    if line.chars().count() <= 256 {
        state.outgoing = Some((world.to_owned(), line));
    }
}

pub fn take_result() -> Option<String> {
    sharing().result.take()
}

pub(crate) fn flush(host: &mut dyn ClientHost) {
    let Some((world, line)) = sharing().outgoing.take() else {
        return;
    };
    if sharing().world != world {
        return;
    }
    let status = if host.send_chat(&line).is_ok() {
        tr(
            "Sent to chat",
            "Отправлено в чат",
            "Envoyé dans le chat",
            "Enviado al chat",
            "Im Chat gesendet",
        )
    } else if host
        .client_session()
        .client_server()
        .is_some_and(|server| server.save_folder.is_some())
    {
        // A local/hosting client has no remote chat connection. Use the same
        // normal chat editor, with the exact selected /msg target if present.
        host.mod_screen_close(runtime::MOD_ID);
        if host.open_chat(&line).is_ok() {
            return;
        }
        send_failed()
    } else {
        send_failed()
    };
    sharing().result = Some(status.to_owned());
}

fn send_failed() -> &'static str {
    tr(
        "Unable to send to chat",
        "Не удалось отправить в чат",
        "Envoi dans le chat impossible",
        "No se pudo enviar al chat",
        "Senden im Chat fehlgeschlagen",
    )
}

pub(crate) fn receive(host: &dyn ClientHost, event: &mut ClientChatReceivedEvent<'_>) {
    if event.overlay
        || event
            .player_message
            .is_some_and(|line| line.filter != ChatFilter::PassThrough)
    {
        return;
    }
    let Some(point) = host
        .text_string(event.message)
        .ok()
        .and_then(|line| SharedWaypoint::decode(&line))
    else {
        return;
    };
    if let Some(world) = crate::world_identity(host) {
        update_world(&world);
    }
    let mut state = sharing();
    if state.world.is_empty() {
        return;
    }
    state.serial = state.serial.wrapping_add(1);
    let token = state.tokens.hash_one(state.serial);
    if state.offers.len() >= 128 {
        state.offers.pop_front();
    }
    state.offers.push_back((token, point));
    drop(state);

    let mut style = TextStyle::default();
    style.color = Some("aqua".into());
    style.underlined = Some(true);
    style.click = Some(TextClick::RunCommand(format!(
        "/{IMPORT_COMMAND} {token:016x}"
    )));
    let label = tr(
        "[Add to map]",
        "[Добавить на карту]",
        "[Ajouter à la carte]",
        "[Añadir al mapa]",
        "[Zur Karte hinzufügen]",
    );
    *event.message = event
        .message
        .clone()
        .append(Text::literal(" "))
        .append(Text::literal(label).with_style(style));
}

pub(crate) fn import(host: &mut dyn ClientHost, command: &str) -> bool {
    let mut parts = command.split_ascii_whitespace();
    if parts.next() != Some(IMPORT_COMMAND) {
        return false;
    }
    let Some(token) = parts
        .next()
        .filter(|s| s.len() == 16)
        .and_then(|s| u64::from_str_radix(s, 16).ok())
    else {
        return true;
    };
    if parts.next().is_some() {
        return true;
    }
    let (world, point) = {
        let state = sharing();
        (
            state.world.clone(),
            state
                .offers
                .iter()
                .find(|(id, _)| *id == token)
                .map(|(_, point)| point.clone()),
        )
    };
    let message =
        if let Some(point) = point.filter(|_| !world.is_empty() && host.local_player().is_some()) {
            let [x, y, z] = point.at;
            let saved = crate::controller().is_some_and(|controller| {
                controller.add_waypoint(Waypoint {
                    world,
                    dimension: point.dimension,
                    x,
                    y,
                    z,
                    color: point.color,
                    name: point.name,
                    icon: WaypointIcon::Letter,
                    biome: None,
                    show_3d: true,
                    temporary: false,
                })
            });
            if saved {
                tr(
                    "Waypoint added",
                    "Вейпоинт добавлен",
                    "Repère ajouté",
                    "Marcador añadido",
                    "Wegpunkt hinzugefügt",
                )
            } else {
                tr(
                    "Waypoint already exists or the list is full",
                    "Вейпоинт уже есть или список заполнен",
                    "Repère existant ou liste pleine",
                    "El marcador ya existe o la lista está llena",
                    "Wegpunkt vorhanden oder Liste voll",
                )
            }
        } else {
            tr(
                "Waypoint link expired",
                "Ссылка на вейпоинт устарела",
                "Lien du repère expiré",
                "El enlace del marcador caducó",
                "Wegpunkt-Link abgelaufen",
            )
        };
    let _ = host.chat_line(Text::literal(message));
    true
}
