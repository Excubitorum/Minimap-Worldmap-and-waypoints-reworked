// SPDX-License-Identifier: GPL-3.0-only
use crate::runtime::{
    self, Waypoint, WaypointIcon, tr,
    waypoint_chat::{SharedWaypoint, strip_formatting, valid_recipient},
};
use mod_api::{
    ChatFilter, ClientChatReceivedEvent, ClientHost, Text,
    text::{TextClick, TextContent, TextHover, TextStyle},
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
    let Ok(line) = host.text_string(event.message) else {
        return;
    };
    let dimension = runtime::Dimension::from_id(host.dimension());
    let Some(point) = SharedWaypoint::decode(&line, dimension) else {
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
    state.offers.push_back((token, point.clone()));
    drop(state);

    let players: Vec<_> = host
        .client_session()
        .client_tab_list()
        .map(|list| list.entries.into_iter().map(|entry| entry.name).collect())
        .unwrap_or_default();
    if let Some(sender) = sender(&line, &players) {
        *event.message = announcement(sender, &point, token);
    } else {
        show_offer(event.message, &line, &point, dimension, token);
    }
}

/// The player who shared the waypoint, when the line is nothing but their
/// name with the server's decoration and the waypoint. A line with other words,
/// such as a private message's, is not theirs alone and gives `None`.
fn sender<'a>(line: &str, players: &'a [String]) -> Option<&'a str> {
    let range = SharedWaypoint::find(line)?;
    let (before, after) = (&line[..range.start], &line[range.end..]);
    if !after.trim().is_empty() || before.contains("->") || before.contains('→') {
        return None;
    }
    let before = strip_formatting(before);
    let before = before.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
    let start = before
        .rfind(|c: char| !c.is_alphanumeric() && c != '_')
        .map_or(0, |at| {
            at + before[at..].chars().next().map_or(0, char::len_utf8)
        });
    let name = &before[start..];
    players
        .iter()
        .find(|player| !name.is_empty() && *player == name)
        .map(String::as_str)
}

/// `Alex shared the waypoint "Base" (Overworld) [Add to map]`.
fn announcement(sender: &str, point: &SharedWaypoint, token: u64) -> Text {
    let template = tr(
        "%s shared the waypoint \"%s\"",
        "%s делится вейпоинтом «%s»",
        "%s a partagé le repère « %s »",
        "%s ha compartido el marcador «%s»",
        "%s hat den Wegpunkt \"%s\" geteilt",
    );
    let mut parts = template.split("%s");
    let mut words = || colored(parts.next().unwrap_or_default(), "gray");
    Text::literal("")
        .with_style(tooltip(point))
        .append(words())
        .append(colored(sender, "white"))
        .append(words())
        .append(colored(&point.name, &mark_color(point)))
        .append(words())
        .append(place(point))
        .append(button(token))
}

/// Put a readable offer where the message has the encoded waypoint. The rest
/// of the line, such as the sender's name and rank, stays as the server sent it.
fn show_offer(
    message: &mut Text,
    line: &str,
    point: &SharedWaypoint,
    dimension: runtime::Dimension,
    token: u64,
) {
    let offer = offer_text(point, token);
    if replace_offer(message, point, dimension, &offer) {
        return;
    }
    // The server split the waypoint over several components: rebuild the line
    // from its characters.
    if let Some(range) = SharedWaypoint::find(line) {
        *message = Text::literal(&line[..range.start])
            .append(offer)
            .append(Text::literal(&line[range.end..]));
    } else {
        *message = message.clone().append(Text::literal(" ")).append(offer);
    }
}

/// Replace the encoded waypoint in the one literal that has all of it.
fn replace_offer(
    text: &mut Text,
    point: &SharedWaypoint,
    dimension: runtime::Dimension,
    offer: &Text,
) -> bool {
    match &mut text.content {
        TextContent::Literal(value) => {
            if let Some(range) = SharedWaypoint::find(value)
                && SharedWaypoint::decode(value, dimension).as_ref() == Some(point)
            {
                let after = value.split_off(range.end);
                value.truncate(range.start);
                text.children
                    .splice(0..0, [offer.clone(), Text::literal(after)]);
                return true;
            }
        }
        TextContent::Translatable { arguments, .. } => {
            if arguments
                .iter_mut()
                .any(|argument| replace_offer(argument, point, dimension, offer))
            {
                return true;
            }
        }
        _ => {}
    }
    text.children
        .iter_mut()
        .any(|child| replace_offer(child, point, dimension, offer))
}

/// `[B] Base (Overworld) [Add to map]`, for after the server's own words.
fn offer_text(point: &SharedWaypoint, token: u64) -> Text {
    Text::literal("")
        .with_style(tooltip(point))
        .append(colored(
            &format!("[{}] ", point.symbol()),
            &mark_color(point),
        ))
        .append(colored(&point.name, "white"))
        .append(place(point))
        .append(button(token))
}

fn colored(text: &str, color: &str) -> Text {
    let mut style = TextStyle::default();
    style.color = Some(color.to_owned());
    Text::literal(text).with_style(style)
}

fn mark_color(point: &SharedWaypoint) -> String {
    format!("#{:06x}", point.color & 0xff_ffff)
}

fn place(point: &SharedWaypoint) -> Text {
    colored(&format!(" ({}) ", point.dimension.label()), "gray")
}

/// The waypoint's name and coordinates on hover.
fn tooltip(point: &SharedWaypoint) -> TextStyle {
    let height = point.y.map_or_else(|| "~".to_owned(), |y| y.to_string());
    let place = format!(
        "{}\nX {}  Y {height}  Z {}",
        point.dimension.label(),
        point.x,
        point.z
    );
    let mut style = TextStyle::default();
    style.hover = Some(TextHover::Text(Box::new(
        colored(&format!("{}\n", point.name), &mark_color(point)).append(colored(&place, "gray")),
    )));
    style
}

fn button(token: u64) -> Text {
    let mut style = TextStyle::default();
    style.color = Some("green".into());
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
    Text::literal(label).with_style(style)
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
            let saved = crate::controller().is_some_and(|controller| {
                controller.add_waypoint(Waypoint {
                    world,
                    dimension: point.dimension,
                    x: point.x,
                    y: point.height(),
                    z: point.z,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Dimension;

    const BODY: &str =
        "xaero-waypoint:My Base:M:1266:84:-1185:14:false:0:Internal-overworld-waypoints";

    fn shown(mut message: Text, line: &str) -> Text {
        let point = SharedWaypoint::decode(line, Dimension::Nether).unwrap();
        show_offer(&mut message, line, &point, Dimension::Nether, 0x2a);
        message
    }

    fn offer() -> String {
        let point = SharedWaypoint::decode(BODY, Dimension::Nether).unwrap();
        offer_text(&point, 0x2a).plain()
    }

    #[test]
    fn an_offer_shows_its_name_and_keeps_coordinates_for_the_tooltip() {
        let point = SharedWaypoint::decode(BODY, Dimension::Nether).unwrap();
        let text = offer_text(&point, 0x2a);
        assert!(text.plain().starts_with("[M] My Base ("));
        assert!(!text.plain().contains("1266"));
        let Some(TextHover::Text(hover)) = &text.style.hover else {
            panic!("no tooltip");
        };
        assert!(hover.plain().ends_with("X 1266  Y 84  Z -1185"));
        assert_eq!(
            text.children.last().unwrap().style.click,
            Some(TextClick::RunCommand(
                "/mwwr_import_waypoint 000000000000002a".into()
            ))
        );
    }

    #[test]
    fn a_shared_waypoint_is_announced_with_its_sender() {
        let players = ["Alex".to_owned(), "Excubitores".to_owned()];
        for line in [
            format!("[※] Excubitores» {BODY}"),
            format!("<Excubitores> {BODY}"),
            format!("§7[VIP] §bExcubitores§r: {BODY} "),
        ] {
            assert_eq!(sender(&line, &players), Some("Excubitores"), "{line}");
        }
        for line in [
            BODY.to_owned(),
            format!("Excubitores whispers to you: {BODY}"),
            format!("[me -> Excubitores] {BODY}"),
            format!("<Excubitores> look: {BODY}"),
            format!("<Excubitores> {BODY} nice"),
            format!("<NotExcubitores> {BODY}"),
        ] {
            assert_eq!(sender(&line, &players), None, "{line}");
        }
        let point = SharedWaypoint::decode(BODY, Dimension::Nether).unwrap();
        let text = announcement("Excubitores", &point, 1).plain();
        assert!(text.starts_with("Excubitores "), "{text}");
        assert!(
            text.contains("My Base") && !text.contains("xaero"),
            "{text}"
        );
    }

    #[test]
    fn the_senders_part_of_the_line_is_kept() {
        let mut style = TextStyle::default();
        style.color = Some("aqua".into());
        let name = Text::literal("Alex» ").with_style(style);
        let message = Text::literal("")
            .append(name.clone())
            .append(Text::literal(format!("look: {BODY} !")));
        let text = shown(message, &format!("Alex» look: {BODY} !"));
        assert_eq!(text.children[0], name);
        assert_eq!(text.plain(), format!("Alex» look: {} !", offer()));

        // Vanilla's chat type passes the body as a translation argument.
        let message = Text::translate(
            "chat.type.text",
            vec![Text::literal("Alex"), Text::literal(BODY)],
        );
        let text = shown(message, &format!("<Alex> {BODY}"));
        let TextContent::Translatable { arguments, .. } = &text.content else {
            panic!("the chat type was replaced");
        };
        assert_eq!(arguments[0], Text::literal("Alex"));
        assert_eq!(arguments[1].plain(), offer());
    }

    #[test]
    fn an_offer_split_over_components_is_still_replaced() {
        let line = format!("Alex» {BODY}");
        let (start, end) = line.split_at(30);
        let message = Text::literal(start).append(Text::literal(end));
        assert_eq!(shown(message, &line).plain(), format!("Alex» {}", offer()));
    }
}
