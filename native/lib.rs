// SPDX-License-Identifier: GPL-3.0-only
use mod_api::{self, Hooks, KeyRegistration, Registrar, RegistrationContext, SettingSpec};
pub mod appearance;
pub mod frontend;
pub mod local_chunks;
pub mod palette;
pub mod runtime;
pub mod sampler;
pub mod sharing;
pub mod textures;
pub mod world_markers;
use mod_api::*;

#[derive(Default)]
struct Mod;
use std::{
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

type Settings = runtime::minimap::Settings;

static INITIAL: OnceLock<Settings> = OnceLock::new();
static INSTANCE_DIR: OnceLock<PathBuf> = OnceLock::new();
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static MIRROR: OnceLock<Mutex<Settings>> = OnceLock::new();
static OPEN_CACHES: AtomicBool = AtomicBool::new(false);
static OPEN_SETTINGS: AtomicBool = AtomicBool::new(false);

fn screen_scope(host: &dyn ClientHost, screen: &ScreenView<'_>) -> Option<bool> {
    if !host.on(runtime::MOD_ID) {
        return None;
    }
    if host.mod_screen() == Some(runtime::MOD_ID) {
        Some(false)
    } else if screen.id == "title" || frontend::title_overlay_active() {
        Some(true)
    } else {
        None
    }
}

fn mirror(controller: &runtime::Controller) -> &Mutex<Settings> {
    MIRROR.get_or_init(|| {
        let initial = INITIAL.get().copied().unwrap_or_default();
        for (_, button) in runtime::SDK_SETTING_ROWS {
            if let Some(index) = initial.option_index(button) {
                controller.set_option(button, index);
            }
        }
        controller.set_cache_ram_mib(initial.cache_ram_mib);
        Mutex::new(initial)
    })
}

pub fn data_dir() -> Option<&'static std::path::Path> {
    DATA_DIR.get().map(PathBuf::as_path)
}

pub fn instance_dir() -> Option<&'static std::path::Path> {
    INSTANCE_DIR.get().map(PathBuf::as_path)
}

pub fn local_save_dir(host: &dyn ClientHost) -> Option<PathBuf> {
    let folder = host.client_session().client_server()?.save_folder?;
    Some(INSTANCE_DIR.get()?.join("saves").join(folder))
}

fn controller() -> Option<&'static runtime::Controller> {
    data_dir().map(|dir| {
        let controller = runtime::initialize(dir);
        mirror(controller);
        controller
    })
}

fn persist_preferences(host: &dyn ClientHost, controller: &runtime::Controller, reset: bool) {
    let mut kept = mirror(controller).lock().unwrap_or_else(|e| e.into_inner());
    let current = controller.settings();
    if !reset && *kept == current {
        return;
    }
    let writes = runtime::sdk_preference_updates(*kept, current, reset);
    for (key, value) in &writes {
        host.set_setting(runtime::MOD_ID, key, value);
    }
    *kept = current;
}

pub fn world_identity(host: &dyn ClientHost) -> Option<String> {
    let session = host.client_session().client_server()?;
    runtime::sdk_world_key(session.save_folder.as_deref(), session.address.as_deref())
}

fn legacy_preferences() -> Settings {
    use std::io::Read;
    let Some(path) = DATA_DIR.get().map(|dir| dir.join("settings.ini")) else {
        return Settings::default();
    };
    let mut text = String::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(65536).read_to_string(&mut text);
    }
    runtime::minimap::Settings::decode(&text)
}
fn native_path(directory: &mod_api::InstanceDirectory) -> Option<std::path::PathBuf> {
    #[cfg(unix)]
    if let mod_api::InstanceDirectory::Unix(bytes) = directory {
        use std::os::unix::ffi::OsStringExt;
        return Some(std::ffi::OsString::from_vec(bytes.clone()).into());
    }
    #[cfg(windows)]
    if let mod_api::InstanceDirectory::Windows(units) = directory {
        use std::os::windows::ffi::OsStringExt;
        return Some(std::ffi::OsString::from_wide(units).into());
    }
    let _ = directory;
    None
}

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn register(&self, r: &mut dyn Registrar, cx: &RegistrationContext) {
        if let Some(root) = cx.instance_dir().ok().and_then(native_path) {
            let _ = INSTANCE_DIR.set(root.clone());
            let data_dir = root
                .join("horizon-mods/.horizon-mod-data")
                .join(runtime::MOD_ID);
            let _ = DATA_DIR.set(data_dir.clone());
            // Remove legacy `.mwwr` disk caches for local saves off-thread; server caches stay intact.
            let cache_dir = data_dir.join("cache");
            let _ = std::thread::Builder::new()
                .name("mwwr-local-cache-cleanup".into())
                .spawn(move || {
                    let _ = runtime::cache_manager::cleanup_local_world_caches(&cache_dir);
                });
        }
        let mut preferences = legacy_preferences();
        for (key, button) in runtime::SDK_SETTING_ROWS {
            if let Ok(Some(raw)) = cx.setting(runtime::MOD_ID, key)
                && let Ok(index) = raw.parse()
            {
                preferences.select_option(button, index);
            }
        }
        if let Ok(Some(raw)) = cx.setting(runtime::MOD_ID, "cache_ram_mib")
            && let Ok(value) = raw.parse::<f64>()
            && (16. ..=512.).contains(&value)
        {
            preferences.cache_ram_mib = value.round() as u16;
        }
        let _ = INITIAL.set(preferences);
        for (id, default) in [
            (runtime::WORLD_MAP_KEY, runtime::WORLD_MAP_DEFAULT),
            (runtime::WAYPOINTS_KEY, runtime::WAYPOINTS_DEFAULT),
        ] {
            r.register_key_mapping(
                KeyRegistration::new(id, default).label(&format!("mwwr.key.{id}")),
            );
        }
        r.register_setting(SettingSpec::choice(
            "open_settings",
            "mwwr.setting.open_settings",
            ["mwwr.action.open_settings", "mwwr.action.open_settings"],
            0,
        ))
        .expect("valid open_settings action");
        for (key, button) in runtime::SDK_SETTING_ROWS {
            let options = runtime::minimap::Settings::options(button)
                .iter()
                .enumerate()
                .map(|(index, _)| format!("mwwr.value.{key}.{index}"))
                .collect::<Vec<_>>();
            r.register_setting(SettingSpec::choice(
                key,
                format!("mwwr.setting.{key}"),
                options,
                preferences.option_index(button).unwrap_or(0),
            ))
            .expect("valid minimap setting");
        }
        r.register_setting(SettingSpec::range(
            "cache_ram_mib",
            "mwwr.setting.cache_ram_mib",
            16.,
            512.,
            1.,
            f64::from(preferences.cache_ram_mib),
        ))
        .expect("valid RAM setting");
        for key in ["cache_manager", "reset"] {
            r.register_setting(SettingSpec::choice(
                key,
                format!("mwwr.setting.{key}"),
                [format!("mwwr.action.{key}"), format!("mwwr.action.{key}")],
                0,
            ))
            .expect("valid minimap action");
        }
    }

    fn client_setup(&self, host: &mut dyn ClientHost, _event: &mut ClientSetupEvent) {
        if host.on(runtime::MOD_ID) {
            appearance::refresh(host);
        }
    }

    fn register_texture_atlases(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterTextureAtlasesEvent<'_>,
    ) {
        event.atlases.push(appearance::atlas());
    }

    fn setting_changed(&self, host: &mut dyn ClientHost, event: &mut SettingChangedEvent<'_>) {
        if !host.on(runtime::MOD_ID) || event.mod_id != runtime::MOD_ID {
            return;
        }
        if event.key == "open_settings" {
            OPEN_SETTINGS.store(true, Ordering::Release);
            return;
        }
        if event.key == "cache_manager" {
            OPEN_CACHES.store(true, Ordering::Release);
            return;
        }
        let Some(controller) = controller() else {
            return;
        };
        if event.key == "reset" {
            controller.click(6);
            persist_preferences(host, controller, true);
            return;
        }
        let mut kept = mirror(controller).lock().unwrap_or_else(|e| e.into_inner());
        if event.key == "cache_ram_mib" {
            if let Some(value) = host.setting_f64(event.key) {
                let value = value.round() as u16;
                controller.set_cache_ram_mib(value);
                kept.cache_ram_mib = value;
            }
        } else if let Some((_, button)) = runtime::SDK_SETTING_ROWS
            .iter()
            .find(|(key, _)| *key == event.key)
            && let Some(index) = host.setting_choice(event.key).map(|index| index as usize)
            && controller.change_option(*button, index)
        {
            kept.select_option(*button, index);
            drop(kept);
            persist_preferences(host, controller, false);
        }
    }

    fn client_chunk_load(&self, host: &mut dyn ClientHost, event: &mut ClientChunkLoadEvent<'_>) {
        if host.on(runtime::MOD_ID) {
            frontend::note_chunk_load(event.chunk);
        }
    }

    fn client_packet(&self, host: &mut dyn ClientHost, event: &mut ClientPacketEvent<'_>) {
        if event.packet.id.namespace() != "minecraft"
            || event.packet.id.path() != "player_combat_kill"
            || !host.on(runtime::MOD_ID)
        {
            return;
        }
        let Some(controller) = controller().filter(|c| c.settings().death_waypoints) else {
            return;
        };
        let Some(world) = world_identity(host) else {
            return;
        };
        let Some(player) = host.local_player() else {
            return;
        };
        let Some(position) = player.entity().position(host) else {
            return;
        };
        let at = position.map(|coordinate| coordinate.floor() as i32);
        let dimension = runtime::Dimension::from_id(host.dimension());
        let biome = player
            .level(host)
            .and_then(|level| level.client_biome(host, at));
        controller.add_death_waypoint(&world, dimension, at[0], at[1], at[2], biome.as_deref());
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action != KeyAction::Press
            || !host.on(runtime::MOD_ID)
            || runtime::text_input_active()
        {
            return;
        }
        let map = host.mod_key(runtime::MOD_ID, runtime::WORLD_MAP_KEY);
        let waypoints = host.mod_key(runtime::MOD_ID, runtime::WAYPOINTS_KEY);
        fn binding(value: &Option<(String, ClientModifiers)>) -> Option<(&str, u32)> {
            value
                .as_ref()
                .map(|(key, modifiers)| (key.as_str(), modifiers.bits))
        }
        let Some(request) = runtime::bound_screen_request(
            event.key,
            event.modifiers,
            binding(&map),
            binding(&waypoints),
        ) else {
            return;
        };
        if host.mod_screen() == Some(runtime::MOD_ID) {
            host.mod_screen_close(runtime::MOD_ID);
        } else if host.playing() && host.mod_screen_open(runtime::MOD_ID) {
            runtime::request_screen(request);
        }
    }

    fn register_client_commands(
        &self,
        host: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        if host.on(runtime::MOD_ID) {
            event.commands.push(Command::new(&format!(
                "{} <token:word>",
                sharing::IMPORT_COMMAND
            )));
        }
    }

    fn command(&self, host: &mut dyn ClientHost, event: &mut CommandEvent<'_>) -> Flow {
        if host.on(runtime::MOD_ID) && sharing::import(host, event.command) {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn client_chat_received(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientChatReceivedEvent<'_>,
    ) -> Flow {
        if host.on(runtime::MOD_ID) {
            sharing::receive(host, event);
        }
        Flow::Continue
    }

    fn render_frame_pre(&self, host: &mut dyn ClientHost, _event: &mut RenderFramePreEvent) {
        if !host.on(runtime::MOD_ID) {
            return;
        }
        if let Some(controller) = controller() {
            persist_preferences(host, controller, false);
            if OPEN_SETTINGS.swap(false, Ordering::AcqRel) {
                frontend::open_settings_from_options(host, controller);
            }
            if OPEN_CACHES.swap(false, Ordering::AcqRel) {
                frontend::open_cache_manager_from_settings(host, controller);
            }
            frontend::update(host, controller);
        }
        sharing::flush(host);
        let playing = host.playing();
        if playing || host.mod_screen() == Some(runtime::MOD_ID) {
            if let Some(code) = host.client_session().client_language() {
                runtime::set_language(&code);
            }
            // Mouse mappings are counted by KeyMapping, not InputKeyEvent.
            // Drain both queues even behind our screen, where the SDK releases
            // mappings, so closing it cannot replay an earlier press.
            let mut requested = None;
            for (id, screen) in [
                (runtime::WORLD_MAP_KEY, runtime::ScreenRequest::Map),
                (runtime::WAYPOINTS_KEY, runtime::ScreenRequest::Waypoints),
            ] {
                let clicked = host.consume_click(runtime::MOD_ID, id);
                if clicked
                    && requested.is_none()
                    && host
                        .mod_key(runtime::MOD_ID, id)
                        .is_some_and(|(key, _)| key.starts_with("key.mouse."))
                {
                    requested = Some(screen);
                }
            }
            if playing
                && !runtime::text_input_active()
                && let Some(request) = requested
                && host.mod_screen_open(runtime::MOD_ID)
            {
                runtime::request_screen(request);
            }
        }
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        if host.on(runtime::MOD_ID)
            && let Some(controller) = controller()
        {
            frontend::draw_minimap(
                controller,
                host,
                event.draw,
                event.corners,
                controller.settings(),
            );
        }
    }

    fn gui_layer_post(&self, host: &dyn ClientHost, event: &mut GuiLayerPostEvent<'_>) {
        // This layer ends immediately before the built-in minimap and corner HUD.
        if event.layer == "minecraft:boss_overlay"
            && host.on(runtime::MOD_ID)
            && let Some(controller) = controller()
        {
            world_markers::draw(host, event.draw, controller.settings());
        }
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if let Some(title) = screen_scope(host, event.screen)
            && let Some(controller) = controller()
        {
            frontend::draw_screen(controller, host, event.draw, event.screen, title);
        }
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if let Some(title) = screen_scope(host, event.screen)
            && let Some(controller) = controller()
            && frontend::press(controller, host, event.screen, title, event.button)
        {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if let Some(title) = screen_scope(host, event.screen)
            && let Some(controller) = controller()
            && frontend::drag(controller, event.screen, title, event.button, event.delta)
        {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if let Some(title) = screen_scope(host, event.screen)
            && let Some(controller) = controller()
            && frontend::scroll(controller, host, event.screen, title, event.scroll)
        {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if let Some(title) = screen_scope(host, event.screen)
            && let Some(controller) = controller()
            && frontend::key(controller, host, event.screen, title, event.key)
        {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn screen_char_typed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        if let Some(title) = screen_scope(host, event.screen)
            && frontend::character(title, event.c)
        {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
    fn menu_background(&self, host: &dyn ClientHost, event: &mut MenuBackgroundEvent<'_>) {
        if host.on(runtime::MOD_ID)
            && host.mod_screen() == Some(runtime::MOD_ID)
            && runtime::waypoint_background_transparent()
        {
            *event.radius = None;
        }
    }
    fn client_disconnecting(&self, host: &dyn ClientHost, event: &mut ClientDisconnectingEvent) {
        let _ = host;
        let _ = event;
        world_markers::clear();
        sharing::update_world("");
        frontend::on_disconnect();
        runtime::CLIENT_EVENTS.disconnected();
    }
    fn client_resources_reloaded(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientResourcesReloadedEvent,
    ) {
        let _ = event;
        if host.on(runtime::MOD_ID) {
            appearance::refresh(host);
        }
        frontend::on_resources_reloaded();
        runtime::CLIENT_EVENTS.resources_reloaded();
    }
    fn client_stopping(
        &self,
        host: &mut dyn mod_api::ClientHost,
        _event: &mut mod_api::ClientStoppingEvent,
    ) {
        textures::clear_now(host);
        palette::shutdown();
        runtime::shutdown();
    }
}

#[cfg(test)]
mod minimap_container_tests;
#[cfg(test)]
mod minimap_map_regression_tests;
#[cfg(test)]
mod minimap_maps_tests;
#[cfg(test)]
mod minimap_settings_tests;
