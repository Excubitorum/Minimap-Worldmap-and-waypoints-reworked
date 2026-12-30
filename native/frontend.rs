// SPDX-License-Identifier: GPL-3.0-only
//! Pure-SDK UI and map frontend (no engine internals, no mixins, no `HudBatch`).
//!
//! Draws the minimap HUD, full-screen world map, chunk/region inspector, context
//! menu, waypoint manager, waypoint name/edit form, share dialog, and cache
//! manager (with vanilla Minecraft resource-pack-aware sprites and offline
//! preview while in-world) strictly through `ClientHost` and `DrawContext`.
use crate::{
    appearance::{self, MarkerShade},
    runtime::{
        self, Dimension, ListScroll, ListScrollbar, ScreenRequest, Waypoint, WaypointIcon,
        container::Compatibility,
        maps::{
            self, Camera as MapCamera, Layer, Preview, PreviewDimension, View, chunk_region,
            edge_indicator, map_coordinates,
        },
        minimap::{Corner, DirectionStyle, Settings},
        tr,
        waypoint_chat::SharedWaypoint,
    },
    sampler::Sampler,
    sharing, textures, world_markers,
};
use mod_api::{ClientHost, Corners, DrawContext, ScreenView};
use std::{
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

const INFO_TEXT: u32 = 0xffffffff;
const INFO_MUTED: u32 = 0xffa0a0a0;
const CHUNK_ACCENT: u32 = 0xffffd45c;
/// The classic player arrow is red, like the default arrow of Xaero's Minimap
/// (0.8, 0.1, 0.1): it stays visible on snow, ice and sand, where a white
/// arrow disappears into the map.
const PLAYER_ARROW: u32 = 0xffcc1919;
const MENU_PAD: f32 = 6.0;
const MENU_HEADER_PLAIN: f32 = 20.0;
const MENU_HEADER_WAYPOINT: f32 = 32.0;
const MENU_ROW: f32 = 18.0;
const NAME_FORM_HEIGHT: f32 = 126.0;
const INFO_ROW: f32 = 14.0;
const INFO_HEADER: f32 = 44.0;
const INFO_FOOTER: f32 = 36.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Map,
    Waypoints,
    Name,
    Caches,
    Settings,
}

#[derive(Clone, Copy)]
enum ButtonIcon {
    Add,
    Back,
    Edit,
    Delete,
    View,
    Save,
    Cancel,
    Cache,
    Refresh,
    Previous,
    Next,
    Move,
    Copy,
    Teleport,
    Toggle,
    Info,
}

impl ButtonIcon {
    fn sprite_name(self) -> &'static str {
        match self {
            ButtonIcon::Add => "add",
            ButtonIcon::Back => "back",
            ButtonIcon::Edit => "edit",
            ButtonIcon::Delete => "delete",
            ButtonIcon::View => "view",
            ButtonIcon::Save => "save",
            ButtonIcon::Cancel => "cancel",
            ButtonIcon::Cache => "cache",
            ButtonIcon::Refresh => "refresh",
            ButtonIcon::Previous => "previous",
            ButtonIcon::Next => "next",
            ButtonIcon::Move => "move",
            ButtonIcon::Copy => "copy",
            ButtonIcon::Teleport => "teleport",
            ButtonIcon::Toggle => "toggle",
            ButtonIcon::Info => "info",
        }
    }
}

#[derive(Clone, Copy)]
enum MenuAction {
    Information,
    Copy,
    Share,
    Waypoint,
    TemporaryWaypoint,
    Edit,
    Delete,
    Toggle3d,
    Teleport,
    MoveView,
}

#[derive(Clone, Copy)]
struct Menu {
    at: [f32; 2],
    block: [i32; 2],
    dimension: Dimension,
    height: Option<i32>,
    height_approximate: bool,
    waypoint: Option<[i32; 2]>,
    waypoint_dimension: Option<Dimension>,
}

struct NameForm {
    text: String,
    color: u32,
    background: Mode,
    dimension: Dimension,
    x: i32,
    y: i32,
    z: i32,
    biome: Option<String>,
    rename: Option<(Dimension, i32, i32)>,
    /// The new point is kept only until the game closes.
    temporary: bool,
}

enum PreviewForm {
    Waypoint(NameForm),
    Coordinates { text: String, invalid: bool },
}

enum PreviewUpdate {
    Ready(Vec<PreviewDimension>, Option<maps::LastPosition>),
    Atlas(Arc<maps::TerrainAtlas>),
    Error(String),
}

struct HoverTooltip {
    progress: std::collections::BTreeMap<(Dimension, i32, i32), f32>,
    last_frame: Instant,
}

impl Default for HoverTooltip {
    fn default() -> Self {
        Self {
            progress: std::collections::BTreeMap::new(),
            last_frame: Instant::now(),
        }
    }
}

impl HoverTooltip {
    /// Frame-rate-independent exponential damping (identical visual speed at 60/120/144/240/360 Hz).
    fn advance(&mut self, hovered: Option<(Dimension, i32, i32)>, dt: f32) {
        let dt = dt.clamp(0.0, 0.1);
        let factor = 1.0 - (-16.0_f32 * dt).exp();
        if let Some(key) = hovered {
            self.progress.entry(key).or_insert(0.0);
        }
        self.progress.retain(|key, value| {
            let target = if hovered == Some(*key) { 1.0 } else { 0.0 };
            *value += (target - *value) * factor;
            if (target - *value).abs() < 0.002 {
                *value = target;
            }
            *value > 0.0
        });
    }

    fn value(&self, wp: &Waypoint) -> f32 {
        self.progress
            .get(&(wp.dimension, wp.x, wp.z))
            .copied()
            .unwrap_or(0.0)
    }
}

struct CachePreview {
    file: String,
    world: String,
    name: String,
    response: mpsc::Receiver<PreviewUpdate>,
    dimensions: Vec<PreviewDimension>,
    dimension: Dimension,
    layer_index: usize,
    position: Option<maps::LastPosition>,
    camera: MapCamera,
    last_frame: Instant,
    waypoints: Vec<Waypoint>,
    labels: Vec<String>,
    menu: Option<Menu>,
    info: Option<Menu>,
    info_scroll: ListScroll,
    form: Option<PreviewForm>,
    error: Option<String>,
    atlas: Option<Arc<maps::TerrainAtlas>>,
    request_tx: mpsc::SyncSender<(View, View)>,
    ready: bool,
    last_prepare: Instant,
    hover: HoverTooltip,
}

impl CachePreview {
    fn layer(&self) -> Layer {
        self.dimensions
            .iter()
            .find(|d| d.dimension == self.dimension)
            .and_then(|d| d.layers.get(self.layer_index))
            .map_or(Layer::Surface, |(layer, _)| *layer)
    }
}

#[derive(Default)]
struct CacheState {
    title_open: bool,
    selected: Option<String>,
    scroll: ListScroll,
    displayed: Option<Arc<runtime::cache_manager::Snapshot>>,
    operation: Option<mpsc::Receiver<Result<(), String>>>,
    deleting: bool,
    confirm: Option<String>,
    confirm_delete: Option<String>,
    message: Option<String>,
    scrollbar_grab: Option<f32>,
    catalog_revision: u64,
    attention: bool,
    preview: Option<CachePreview>,
}

struct ShareDialog {
    point: SharedWaypoint,
    players: Vec<String>,
    scroll: ListScroll,
}

impl ShareDialog {
    /// Where the list of players starts, below the waypoint's two lines, the
    /// title and the button for all players.
    const LIST_TOP: f32 = 76.0;

    fn panel([w, h]: [f32; 2]) -> [f32; 4] {
        let pw = 240.0_f32.min(w - 24.0).max(160.0);
        let ph = 192.0_f32.min(h - 24.0).max(132.0);
        [(w - pw) / 2.0, (h - ph) / 2.0, pw, ph]
    }
    fn all(panel: [f32; 4]) -> [f32; 4] {
        [panel[0] + 10.0, panel[1] + 52.0, panel[2] - 20.0, 18.0]
    }
    fn visible_rows(panel: [f32; 4]) -> usize {
        ((panel[3] - Self::LIST_TOP - 30.0).max(0.0) / 20.0) as usize
    }
    fn player(panel: [f32; 4], row: usize) -> [f32; 4] {
        [
            panel[0] + 10.0,
            panel[1] + Self::LIST_TOP + row as f32 * 20.0,
            panel[2] - 26.0,
            18.0,
        ]
    }
    fn cancel(panel: [f32; 4]) -> [f32; 4] {
        [
            panel[0] + panel[2] - 90.0,
            panel[1] + panel[3] - 26.0,
            80.0,
            18.0,
        ]
    }
}

#[derive(Clone, Debug)]
struct MapEntity {
    pos: [f64; 3],
    disposition: runtime::EntityDisposition,
    label: String,
}

#[derive(Clone, Debug)]
struct MapPlayer {
    pos: [f64; 3],
    name: String,
    is_friend: bool,
}

struct State {
    mode: Mode,
    session: u64,
    world: String,
    player_pos: [f64; 3],
    player_yaw: f32,
    actual_dimension: Dimension,
    camera: MapCamera,
    /// The dimension whose coordinates `camera` is in.
    camera_dimension: Dimension,
    last_frame: Instant,
    waypoints: Vec<Waypoint>,
    waypoint_labels: Vec<String>,
    waypoint_selected: Option<usize>,
    waypoint_scroll: ListScroll,
    name_form: Option<NameForm>,
    menu: Option<Menu>,
    info: Option<Menu>,
    info_scroll: ListScroll,
    notice: Option<(String, Instant)>,
    dragging: bool,
    caches: CacheState,
    share: Option<ShareDialog>,
    sampler: Sampler,
    last_minimap_render: Instant,
    last_minimap_key: (u32, i32, i32, i32, i32, bool, bool),
    last_atlas_ptr: usize,
    last_cursor: [f32; 2],
    last_gui_size: [f32; 2],
    minimap_rect: [f32; 4],
    /// The world map's top buttons as last drawn, so clicks hit what is shown.
    toolbar: Option<MapToolbar>,
    world_map_open: bool,
    pending_teleport: Option<String>,
    pending_clipboard: Option<String>,
    perf_last_tick: Instant,
    perf_frame_ms: f32,
    perf_update_ms: f32,
    perf_fps: f32,
    render_distance: i32,
    lod_distance: Option<i32>,
    last_lod_cfg_check: Instant,
    entities: Vec<MapEntity>,
    players: Vec<MapPlayer>,
    friends: Vec<String>,
    last_entity_poll: Instant,
    hover: HoverTooltip,
    settings_scroll_px: f32,
    settings_ram_dragging: bool,
    settings_confirm_reset: bool,
    settings_return_to_map: bool,
    friend_input: String,
    friend_input_focused: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: Mode::Map,
            session: 1,
            world: String::new(),
            player_pos: [0.0; 3],
            player_yaw: 0.0,
            actual_dimension: Dimension::Overworld,
            camera: MapCamera::new([0.0, 0.0], 1.0),
            camera_dimension: Dimension::Player,
            last_frame: Instant::now(),
            waypoints: Vec::new(),
            waypoint_labels: Vec::new(),
            waypoint_selected: None,
            waypoint_scroll: ListScroll::default(),
            name_form: None,
            menu: None,
            info: None,
            info_scroll: ListScroll::default(),
            notice: None,
            dragging: false,
            caches: CacheState::default(),
            share: None,
            sampler: Sampler::new(),
            last_minimap_render: Instant::now() - Duration::from_secs(1),
            last_minimap_key: (0, 0, 0, 0, 0, false, false),
            last_atlas_ptr: 0,
            last_cursor: [0.0; 2],
            last_gui_size: [854.0, 480.0],
            minimap_rect: [0.0; 4],
            toolbar: None,
            world_map_open: false,
            pending_teleport: None,
            pending_clipboard: None,
            perf_last_tick: Instant::now(),
            perf_frame_ms: 16.6,
            perf_update_ms: 0.0,
            perf_fps: 60.0,
            render_distance: 12,
            lod_distance: None,
            last_lod_cfg_check: Instant::now() - Duration::from_secs(5),
            entities: Vec::new(),
            players: Vec::new(),
            friends: Vec::new(),
            last_entity_poll: Instant::now() - Duration::from_secs(1),
            hover: HoverTooltip::default(),
            settings_scroll_px: 0.0,
            settings_ram_dragging: false,
            settings_confirm_reset: false,
            settings_return_to_map: false,
            friend_input: String::new(),
            friend_input_focused: false,
        }
    }
}

fn state() -> std::sync::MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(State::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Public lifecycle hooks called from native/lib.rs
// ---------------------------------------------------------------------------

pub fn note_chunk_load(chunk: [i32; 2]) {
    state().sampler.mark_chunk_dirty(chunk);
}

pub fn on_disconnect() {
    let mut st = state();
    st.world.clear();
    st.session = st.session.wrapping_add(1).max(1);
    st.sampler.reset();
    st.waypoints.clear();
    st.waypoint_labels.clear();
    st.entities.clear();
    st.players.clear();
    st.friend_input_focused = false;
    st.caches.preview = None;
    st.caches.title_open = false;
    st.menu = None;
    st.info = None;
    st.share = None;
    st.name_form = None;
    st.dragging = false;
    runtime::set_text_input(false);
    runtime::set_waypoint_background_transparent(false);
    world_markers::clear();
    textures::queue_clear();
}

pub fn on_resources_reloaded() {
    state().sampler.clear_palette();
}

pub fn title_overlay_active() -> bool {
    state().caches.title_open
}

pub fn open_settings_from_options(host: &mut dyn ClientHost, controller: &runtime::Controller) {
    let in_mod_screen = host.playing() && host.mod_screen_open(runtime::MOD_ID);
    let mut st = state();
    st.mode = Mode::Settings;
    st.caches.title_open = !in_mod_screen;
    st.settings_return_to_map = false;
    st.settings_scroll_px = 0.0;
    st.settings_ram_dragging = false;
    st.settings_confirm_reset = false;
    st.friend_input.clear();
    st.friend_input_focused = false;
    st.friends = controller.friends();
    st.menu = None;
    st.info = None;
    st.share = None;
    runtime::set_text_input(false);
    runtime::set_waypoint_background_transparent(false);
}

pub fn open_cache_manager_from_settings(
    host: &mut dyn ClientHost,
    controller: &runtime::Controller,
) {
    if host.playing() && host.mod_screen_open(runtime::MOD_ID) {
        let mut st = state();
        st.caches.title_open = false;
        show_cache_manager(controller, &mut st, false);
    } else {
        let mut st = state();
        show_cache_manager(controller, &mut st, true);
    }
}

pub fn update(host: &mut dyn ClientHost, controller: &'static runtime::Controller) {
    appearance::ensure_loaded(host);
    let update_started = Instant::now();
    {
        let mut st = state();
        let frame_dt_ms = (update_started
            .saturating_duration_since(st.perf_last_tick)
            .as_secs_f32()
            * 1000.0)
            .clamp(0.1, 250.0);
        st.perf_last_tick = update_started;
        st.perf_frame_ms = st.perf_frame_ms * 0.9 + frame_dt_ms * 0.1;
        if st.perf_frame_ms > 0.01 {
            st.perf_fps = 1000.0 / st.perf_frame_ms;
        }
    }
    let pending_events = runtime::CLIENT_EVENTS.take();
    if pending_events.disconnected {
        on_disconnect();
        controller.maps.reset(state().session);
    }
    if pending_events.resources_reloaded {
        on_resources_reloaded();
    }

    // Apply any pending chat/clipboard commands queued from read-only screen hooks.
    let (teleport, clipboard) = {
        let mut st = state();
        (st.pending_teleport.take(), st.pending_clipboard.take())
    };
    if let Some(cmd) = teleport {
        let _ = host.send_chat(&cmd);
    }
    if let Some(text) = clipboard {
        let _ = host.set_clipboard_text(&text);
    }

    // Consume screen open requests from key bindings.
    if let Some(req) = runtime::take_screen_request() {
        let mut st = state();
        st.caches.title_open = false;
        st.caches.preview = None;
        st.menu = None;
        st.info = None;
        st.share = None;
        st.name_form = None;
        match req {
            ScreenRequest::Map => {
                st.mode = Mode::Map;
                let dim =
                    effective_dimension(controller.settings().world_dimension, st.actual_dimension);
                let center = player_centre(st.actual_dimension, dim, st.player_pos);
                st.camera.snap(center);
                st.camera_dimension = dim;
                runtime::set_waypoint_background_transparent(false);
            }
            ScreenRequest::Waypoints => {
                st.mode = Mode::Waypoints;
                reload_waypoints(controller, &mut st);
                runtime::set_waypoint_background_transparent(true);
            }
        }
        runtime::set_text_input(false);
    }

    let in_world = host.local_player().is_some();
    let settings = controller.settings();
    let mut st = state();
    st.world_map_open = in_world && host.mod_screen() == Some(runtime::MOD_ID);

    if in_world {
        // Track world identity via public ClientSession API.
        if let Some(world) = crate::world_identity(host)
            && world != st.world
        {
            st.world = world.clone();
            st.session = st.session.wrapping_add(1).max(1);
            st.last_atlas_ptr = 0;
            st.last_minimap_key = (0, 0, 0, 0, 0, false, false);
            st.sampler.reset();
            st.entities.clear();
            st.players.clear();
            st.friends = controller.friends();
            controller.maps.reset(st.session);
            textures::queue_clear();
            sharing::update_world(&world);
            reload_waypoints(controller, &mut st);
        }

        // Update player state via public EntityRef API.
        if let Some(player) = host.local_player() {
            let entity = player.entity();
            if let Some(pos) = entity.position(host) {
                st.player_pos = pos;
            }
            if let Some(rot) = entity.rotation(host) {
                st.player_yaw = rot[0];
            }
        }
        let dim = Dimension::from_id(host.dimension());
        if dim != Dimension::Player {
            st.actual_dimension = dim;
        }
        st.render_distance = host.graphics_options().render_distance.clamp(2, 64);
        if st.last_lod_cfg_check.elapsed() >= Duration::from_millis(1500) {
            st.last_lod_cfg_check = Instant::now();
            st.lod_distance = read_lod_distance();
        }

        if settings.show_entities || settings.show_players {
            if st.last_entity_poll.elapsed() >= Duration::from_millis(100) {
                st.last_entity_poll = Instant::now();
                st.friends = controller.friends();
                if settings.show_entities {
                    poll_entities(host, &mut st, &settings);
                } else if !st.entities.is_empty() {
                    st.entities.clear();
                }
                if settings.show_players {
                    poll_players(host, &mut st, &settings);
                } else if !st.players.is_empty() {
                    st.players.clear();
                }
            }
        } else {
            if !st.entities.is_empty() {
                st.entities.clear();
            }
            if !st.players.is_empty() {
                st.players.clear();
            }
        }

        if !st.world.is_empty() {
            // Local single-player worlds read live chunks from the SDK and unloaded generated
            // chunks on demand from `.mca`, so they run purely in RAM without `.mwwr` disk caches.
            // Multiplayer servers keep persistent `.mwwr` caches because there are no local `.mca` files.
            let is_local_save =
                st.world.starts_with("save:") || crate::local_save_dir(host).is_some();
            controller.maps.configure_with_persistence(
                st.session,
                &st.world,
                st.actual_dimension,
                settings.cache_ram_mib,
                !is_local_save,
            );
            // Auto-remove reached death waypoints.
            if settings.death_waypoint_auto_remove {
                let pos = st.player_pos;
                let world = st.world.clone();
                let cur_dim = st.actual_dimension;
                let reached: Vec<_> = st
                    .waypoints
                    .iter()
                    .filter(|wp| {
                        wp.dimension == cur_dim && runtime::death_waypoint_reached(pos, wp)
                    })
                    .map(|wp| (wp.dimension, wp.x, wp.z))
                    .collect();
                if !reached.is_empty() {
                    for (d, x, z) in reached {
                        controller.remove_waypoint(&world, d, x, z);
                    }
                    reload_waypoints(controller, &mut st);
                }
            }
        }

        // Advance camera and request terrain view from worker.
        let now = Instant::now();
        let dt = (now - st.last_frame).as_secs_f64().clamp(0.0, 0.25);
        st.last_frame = now;
        let view_dim = effective_dimension(settings.world_dimension, st.actual_dimension);
        show_camera_in(&mut st, view_dim);
        st.camera.advance(dt);

        let layer = active_layer(view_dim, st.player_pos[1]);
        let (current_view, target_view) = if st.world_map_open && st.mode == Mode::Map {
            let rect = map_rect(st.last_gui_size[0], st.last_gui_size[1]);
            (
                Some(large_view(st.session, view_dim, layer, &st.camera, rect)),
                Some(large_target_view(
                    st.session, view_dim, layer, &st.camera, rect,
                )),
            )
        } else {
            (None, None)
        };
        if let (Some(view), Some(target)) = (&current_view, &target_view) {
            controller.maps.request_ahead(view.clone(), target.clone());
        } else if settings.enabled {
            let mini_dim = effective_dimension(settings.mini_dimension, st.actual_dimension);
            let mini_layer = active_layer(mini_dim, st.player_pos[1]);
            let mini_bpp = f64::from(settings.blocks_per_pixel).clamp(0.1, 4.0);
            let mini_size = f64::from(minimap_texels(&*host, settings, st.last_gui_size));
            let mini_view = View {
                session: st.session,
                dimension: mini_dim,
                layer: mini_layer,
                center: player_centre(st.actual_dimension, mini_dim, st.player_pos),
                span: [mini_size * mini_bpp, mini_size * mini_bpp],
                width: mini_size as usize,
                height: mini_size as usize,
                angle: 0.0,
                round: settings.round,
                large: false,
            };
            controller.maps.request(mini_view);
        }

        controller.maps.set_far_terrain(settings.far_terrain);
        // Tick the public-SDK terrain & LOD sampler.
        if !st.world.is_empty() && st.actual_dimension != Dimension::Player {
            let session = st.session;
            let actual_dim = st.actual_dimension;
            let sample_layer = active_layer(actual_dim, st.player_pos[1]);
            let pos = st.player_pos;
            let mut sampler = std::mem::take(&mut st.sampler);
            sampler.tick(
                host,
                &controller.maps,
                session,
                actual_dim,
                sample_layer,
                pos,
                current_view.as_ref(),
            );
            st.sampler = sampler;
        }

        // Sync latest terrain atlas pages & compose minimap texture (unless previewing a cache).
        if !(st.mode == Mode::Caches && st.caches.preview.is_some())
            && let Some(frame) = controller.maps.frame()
            && let Some(atlas) = &frame.atlas
        {
            let ptr = Arc::as_ptr(atlas) as usize;
            let atlas_changed = ptr != st.last_atlas_ptr
                || textures::uploaded_atlas().is_none_or(|u| !Arc::ptr_eq(&u, atlas));
            if atlas_changed {
                st.last_atlas_ptr = ptr;
                textures::queue_atlas(atlas.clone());
            }
            if settings.enabled && !st.world_map_open {
                let tex_size = minimap_texels(&*host, settings, st.last_gui_size);
                let bpp = f64::from(settings.blocks_per_pixel).clamp(0.1, 4.0);
                let mini_dim = effective_dimension(settings.mini_dimension, st.actual_dimension);
                let center = player_centre(st.actual_dimension, mini_dim, st.player_pos);
                let key = (
                    tex_size,
                    (bpp * 100.0).round() as i32,
                    (center[0] * 4.0).floor() as i32,
                    (center[1] * 4.0).floor() as i32,
                    (st.player_yaw / 2.0).floor() as i32,
                    settings.rotate_with_player,
                    settings.round,
                );
                if atlas_changed
                    || key != st.last_minimap_key
                    || st.last_minimap_render.elapsed() >= Duration::from_millis(250)
                {
                    st.last_minimap_key = key;
                    st.last_minimap_render = Instant::now();
                    let rgba = textures::compose_minimap(
                        atlas,
                        center,
                        bpp,
                        st.player_yaw,
                        settings.rotate_with_player,
                        settings.round,
                        tex_size as usize,
                    );
                    textures::queue_minimap(tex_size, tex_size, rgba);
                }
            }
        }

        // Publish 3D waypoint markers for world_markers::draw.
        world_markers::publish(&st.waypoints, &st.waypoint_labels, false);
    }

    // Update cache catalog worker & queue thumbnails when in-world.
    update_cache_state(controller, &mut st, in_world);

    // Take sharing status notice if available.
    if let Some(msg) = sharing::take_result() {
        st.notice = Some((msg, Instant::now()));
    }
    drop(st);

    // Upload queued dynamic textures through the mutable ClientHost.
    textures::flush(host);
    let elapsed_ms = update_started.elapsed().as_secs_f32() * 1000.0;
    let mut st = state();
    st.perf_update_ms = st.perf_update_ms * 0.85 + elapsed_ms * 0.15;
}

/// The catalog entry of the world being played, filled in where the catalog
/// couldn't read it. On Windows the cache lease is a mandatory lock: even this
/// client's own catalog can't read the header through a second handle, so the
/// cache in use was listed as unsupported and without a world, and could be
/// neither rebuilt nor deleted. The cache worker opened that file for this
/// world, so it is this world's cache and of the current format.
fn with_own_cache(
    snapshot: Arc<runtime::cache_manager::Snapshot>,
    world: &str,
) -> Arc<runtime::cache_manager::Snapshot> {
    let path = runtime::container::world_path(std::path::Path::new(""), world);
    let Some(file) = path.file_name().and_then(|f| f.to_str()) else {
        return snapshot;
    };
    let own = |e: &runtime::cache_manager::Entry| e.file == file && e.world.is_none();
    if world.is_empty() || !snapshot.entries.iter().any(&own) {
        return snapshot;
    }
    let mut patched = (*snapshot).clone();
    for entry in patched.entries.iter_mut().filter(|e| own(&**e)) {
        entry.world = Some(world.to_owned());
        entry.name = world
            .split_once(':')
            .map_or_else(|| world.to_owned(), |(_, name)| name.to_owned());
        entry.compatibility = Compatibility::Current;
    }
    patched.entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.file.cmp(&b.file))
    });
    Arc::new(patched)
}

fn update_cache_state(controller: &runtime::Controller, st: &mut State, playing: bool) {
    let snapshot = controller.caches.snapshot();
    if st.caches.catalog_revision != snapshot.revision {
        st.caches.catalog_revision = snapshot.revision;
        let snapshot = with_own_cache(snapshot, &st.world);
        st.caches.displayed = Some(snapshot.clone());
        let file = runtime::container::world_path(std::path::Path::new(""), &st.world);
        st.caches.attention = snapshot.entries.iter().any(|e| {
            (e.world.as_ref() == Some(&st.world)
                || file.file_name().is_some_and(|f| f == e.file.as_str()))
                && e.compatibility != Compatibility::Current
        });
        if playing {
            for entry in &snapshot.entries {
                if let Some(icon) = &entry.icon
                    && !textures::has_thumbnail(&entry.file)
                {
                    textures::queue_thumbnail(entry.file.clone(), (**icon).clone());
                }
            }
        }
    }
    if let Some(rx) = &st.caches.operation {
        match rx.try_recv() {
            Ok(result) => {
                st.caches.operation = None;
                // The cache of the world being played was rebuilt, or deleted and
                // started anew: sample the loaded chunks and the far terrain in
                // view into it again, so the map around the player shows how
                // this version draws it.
                let own_file = runtime::container::world_path(std::path::Path::new(""), &st.world);
                if result.is_ok()
                    && !st.world.is_empty()
                    && own_file.file_name().and_then(|f| f.to_str())
                        == st.caches.selected.as_deref()
                {
                    st.sampler.clear_palette();
                }
                st.caches.message = Some(match result {
                    Ok(()) if st.caches.deleting => tr(
                        "Cache deleted",
                        "Кеш удалён",
                        "Cache supprimé",
                        "Caché eliminada",
                        "Cache gelöscht",
                    )
                    .into(),
                    Ok(()) => tr(
                        "Rebuild scheduled; images update when this cache is viewed",
                        "Перестроение назначено; изображения обновятся при просмотре кеша",
                        "Reconstruction planifiée à la prochaine consultation",
                        "Reconstrucción programada al consultar la caché",
                        "Neuaufbau beim Anzeigen geplant",
                    )
                    .into(),
                    Err(error) => runtime::localize_message(&error),
                });
                st.caches.deleting = false;
                controller.caches.refresh(|_| Ok(()));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                st.caches.operation = None;
                st.caches.message = Some(
                    tr(
                        "Cache worker stopped",
                        "Поток кеша остановлен",
                        "Gestion du cache arrêtée",
                        "Gestor detenido",
                        "Cache-Verarbeitung beendet",
                    )
                    .into(),
                );
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
    if let Some(preview) = &mut st.caches.preview {
        while let Ok(update) = preview.response.try_recv() {
            match update {
                PreviewUpdate::Ready(dims, pos) => {
                    if let Some(first) = dims.first() {
                        preview.dimension = first.dimension;
                        let center = pos
                            .filter(|p| p.dimension == first.dimension)
                            .map(|p| [f64::from(p.block[0]), f64::from(p.block[2])])
                            .or_else(|| first.layers.first().map(|&(_, c)| c));
                        if let Some(center) = center {
                            preview.camera.snap(center);
                        }
                    }
                    preview.position = pos;
                    preview.dimensions = dims;
                    preview.ready = !preview.dimensions.is_empty();
                    if preview.dimensions.is_empty() {
                        preview.error = Some(
                            tr(
                                "No saved terrain",
                                "Нет сохранённого рельефа",
                                "Aucun terrain enregistré",
                                "No hay terreno guardado",
                                "Kein Gelände gespeichert",
                            )
                            .into(),
                        );
                    } else {
                        let rect = map_rect(st.last_gui_size[0], st.last_gui_size[1]);
                        let view = large_view(
                            0,
                            preview.dimension,
                            preview.layer(),
                            &preview.camera,
                            rect,
                        );
                        let target = large_target_view(
                            0,
                            preview.dimension,
                            preview.layer(),
                            &preview.camera,
                            rect,
                        );
                        let _ = preview.request_tx.try_send((view, target));
                        preview.last_prepare = Instant::now();
                    }
                }
                PreviewUpdate::Atlas(atlas) => {
                    textures::queue_atlas(atlas.clone());
                    preview.atlas = Some(atlas);
                }
                PreviewUpdate::Error(err) => {
                    preview.error = Some(runtime::localize_message(&err));
                }
            }
        }
        let now = Instant::now();
        preview
            .camera
            .advance((now - preview.last_frame).as_secs_f64().clamp(0.0, 0.25));
        preview.last_frame = now;
        if preview.ready && preview.last_prepare.elapsed() >= Duration::from_millis(50) {
            preview.last_prepare = now;
            let rect = map_rect(st.last_gui_size[0], st.last_gui_size[1]);
            let view = large_view(0, preview.dimension, preview.layer(), &preview.camera, rect);
            let target =
                large_target_view(0, preview.dimension, preview.layer(), &preview.camera, rect);
            let _ = preview.request_tx.try_send((view, target));
        }
    }
}

// ---------------------------------------------------------------------------
// Minimap HUD (called from render_gui_post)
// ---------------------------------------------------------------------------

/// Xaero's automatic minimap scale (`GuiUtils.getAutoUIScale` in Xaero's
/// Minimap): screen pixels a minimap pixel, 2 while the window's shorter side is
/// under 1500 pixels, else that side / 500 (3 from 1500, 4 from 2000...).
pub(crate) fn minimap_ui_scale(screen_px: [f32; 2]) -> u32 {
    let short = screen_px[0].min(screen_px[1]).max(0.0) as u32;
    if short >= 1500 { short / 500 } else { 2 }
}

/// Where the minimap goes and how large it is, sized like Xaero's Minimap.
/// `size_px` counts minimap pixels, and a minimap pixel is `minimap_ui_scale`
/// screen pixels whatever the GUI scale, so "128" is as large as Xaero's 128 on
/// the same window. Before, it counted GUI pixels: at GUI scale 4 the map was
/// twice Xaero's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MinimapGeometry {
    /// The frame's outer rectangle (GUI coordinates).
    pub outer: [f32; 4],
    /// The map square inside the frame, on whole screen pixels (GUI coordinates).
    pub inner: [f32; 4],
    /// The map square's side in minimap pixels: one texel each in the composed
    /// texture (at most 256, the texture budget), `blocks_per_pixel` blocks each.
    pub texels: u32,
}

/// The minimap's place on a GUI of `gui` GUI pixels at `gui_scale`. `top_right_y`
/// is the lowest top edge in the top right corner (below the status effects).
pub(crate) fn minimap_geometry(
    settings: Settings,
    gui: [f32; 2],
    gui_scale: u32,
    top_right_y: f32,
) -> MinimapGeometry {
    let scale = gui_scale.clamp(1, 8);
    let scale_f = scale as f32;
    let [sw, sh] = gui;
    // As before, the frame never takes more than the window's shorter side less 16.
    let max_outer = (sw.min(sh) - 16.0).max(64.0).floor();
    let max_pixels = (((max_outer - 4.0) * scale_f).floor() as u32).max(16);
    let mut texels = u32::from(settings.size_px.clamp(64, 256));
    // Whole screen pixels a texel, so the GPU scales the texture without
    // filtering; a smaller window takes fewer before it takes fewer texels.
    let mut per = minimap_ui_scale([sw * scale_f, sh * scale_f]).max(1);
    while per > 1 && texels * per > max_pixels {
        per -= 1;
    }
    texels = texels.min(max_pixels);
    let side = (texels * per) as f32 / scale_f;
    let outer = side + 4.0;
    let margin = 6.0;
    let (x, y) = match settings.corner {
        Corner::TopLeft => (margin, margin),
        Corner::TopRight => (sw - outer - margin, margin.max(top_right_y)),
        Corner::BottomLeft => (margin, sh - outer - margin),
        Corner::BottomRight => (sw - outer - margin, sh - outer - margin),
    };
    // On whole screen pixels, so each texel covers whole pixels: a square
    // between pixels is filtered and looks soft.
    let ix = ((x + 2.0) * scale_f).round() / scale_f;
    let iy = ((y + 2.0) * scale_f).round() / scale_f;
    MinimapGeometry {
        outer: [ix - 2.0, iy - 2.0, outer, outer],
        inner: [ix, iy, side, side],
        texels,
    }
}

/// The side of the composed minimap texture, in texels (minimap pixels).
fn minimap_texels(host: &dyn ClientHost, settings: Settings, gui: [f32; 2]) -> u32 {
    minimap_geometry(settings, gui, host.gui_scale().unwrap_or(1), 0.0).texels
}

/// Map this mod's corner preference onto Horizon's HUD corner reservation enum.
fn sdk_corner(corner: Corner) -> mod_api::Corner {
    match corner {
        Corner::TopLeft => mod_api::Corner::TopLeft,
        Corner::TopRight => mod_api::Corner::TopRight,
        Corner::BottomLeft => mod_api::Corner::BottomLeft,
        Corner::BottomRight => mod_api::Corner::BottomRight,
    }
}

/// Shift `geometry` so its outer frame sits at `placed`, snapped to whole
/// screen pixels so each minimap texel maps to exact physical pixels.
fn minimap_geometry_at(
    geometry: MinimapGeometry,
    placed: (f32, f32),
    gui_scale: u32,
) -> MinimapGeometry {
    let scale_f = gui_scale.clamp(1, 8) as f32;
    let ix = ((placed.0 + 2.0) * scale_f).round() / scale_f;
    let iy = ((placed.1 + 2.0) * scale_f).round() / scale_f;
    MinimapGeometry {
        outer: [ix - 2.0, iy - 2.0, geometry.outer[2], geometry.outer[3]],
        inner: [ix, iy, geometry.inner[2], geometry.inner[3]],
        texels: geometry.texels,
    }
}

pub fn draw_minimap(
    _controller: &runtime::Controller,
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    corners: &mut Corners,
    settings: Settings,
) {
    if !host.playing() || host.mod_screen() == Some(runtime::MOD_ID) {
        return;
    }
    let [sw, sh] = draw.size();
    if !settings.enabled {
        return;
    }
    let gui_scale = host.gui_scale().unwrap_or(1);
    let effects_bottom = if settings.corner == Corner::TopRight {
        host.hud_layer_bounds("minecraft:effects")
            .map_or(0.0, |b| b[1] + b[3] + 4.0)
    } else {
        0.0
    };
    let base_geometry = minimap_geometry(settings, [sw, sh], gui_scale, effects_bottom);
    let coord_lines = {
        let st = state();
        runtime::coordinate_lines(settings, st.actual_dimension, st.player_pos)
    };
    let coord_extra_h = if coord_lines.is_empty() {
        0.0
    } else {
        3.0 + coord_lines.len() as f32 * 10.0
    };
    let (placed_x, mut placed_y) = corners.place(
        sdk_corner(settings.corner),
        base_geometry.outer[2],
        base_geometry.outer[3] + coord_extra_h,
    );
    if settings.corner == Corner::TopRight {
        placed_y = placed_y.max(effects_bottom);
    }
    let geometry = minimap_geometry_at(base_geometry, (placed_x, placed_y), gui_scale);
    let rect = geometry.outer;
    let [x, y, size, _] = rect;
    {
        let mut st = state();
        st.minimap_rect = rect;
        st.last_gui_size = [sw, sh];
    }
    appearance::minimap_frame(draw, rect, settings.round);
    let inner = geometry.inner;
    if !settings.round {
        draw.fill(inner, 0xff181b20);
    }
    if let Some(handle) = textures::minimap_handle() {
        handle.draw(
            draw,
            [0.0, 0.0, handle.width as f32, handle.height as f32],
            inner,
        );
    }

    let st = state();
    let center = [inner[0] + inner[2] * 0.5, inner[1] + inner[3] * 0.5];
    // Blocks a GUI pixel: the square shows `texels * blocks_per_pixel` blocks
    // across its side.
    let bpp = f64::from(settings.blocks_per_pixel).clamp(0.1, 4.0) * f64::from(geometry.texels)
        / f64::from(inner[2]).max(1.0);
    // The same rotation as `textures::compose_minimap`, so waypoints, render
    // borders and the direction labels turn with the composed terrain.
    let angle = if settings.rotate_with_player {
        (st.player_yaw as f64 + 180.0).to_radians()
    } else {
        0.0
    };
    let (sin, cos) = angle.sin_cos();
    let mini_dim = effective_dimension(settings.mini_dimension, st.actual_dimension);
    let radius = size * 0.5 - 6.0;

    // Optional chunk render & LOD distance borders on minimap.
    if settings.render_borders && mini_dim == st.actual_dimension {
        draw_minimap_render_borders(
            draw,
            &st,
            inner,
            center,
            bpp,
            sin,
            cos,
            settings.round,
            size * 0.5 - 2.0,
        );
    }

    // Draw living entities inside the minimap.
    let minimap_px = (inner[2] / geometry.texels.max(1) as f32).clamp(0.35, 0.85);
    let zoom_shrink = (1.0 / settings.blocks_per_pixel.max(1.0).sqrt()).clamp(0.65, 1.0);
    let entity_unit = minimap_px * zoom_shrink;
    if settings.show_entities && mini_dim == st.actual_dimension {
        draw_minimap_entities(
            draw,
            &st,
            &settings,
            inner,
            center,
            bpp,
            sin,
            cos,
            radius,
            entity_unit,
        );
    }

    // Draw other players inside the minimap.
    if settings.show_players && mini_dim == st.actual_dimension {
        draw_minimap_players(
            draw,
            &st,
            &settings,
            inner,
            center,
            bpp,
            sin,
            cos,
            radius,
            entity_unit,
        );
    }

    // Draw waypoints inside the minimap.
    let player = player_centre(st.actual_dimension, mini_dim, st.player_pos);
    for (wp, label) in st.waypoints.iter().zip(&st.waypoint_labels) {
        if wp.dimension != mini_dim {
            continue;
        }
        let dx = (f64::from(wp.x) + 0.5 - player[0]) / bpp;
        let dz = (f64::from(wp.z) + 0.5 - player[1]) / bpp;
        let sx = dx * cos + dz * sin;
        let sy = -dx * sin + dz * cos;
        if settings.round {
            if sx * sx + sy * sy > f64::from(radius * radius) {
                continue;
            }
        } else if sx.abs() > f64::from(radius) || sy.abs() > f64::from(radius) {
            continue;
        }
        let px = (center[0] + sx as f32).round();
        let py = (center[1] + sy as f32).round();
        if wp.icon == WaypointIcon::Skull {
            draw.fill([px - 5.0, py - 5.0, 10.0, 10.0], 0xff101010);
            draw.fill(
                [px - 4.0, py - 4.0, 8.0, 8.0],
                0xff00_0000 | (wp.color & 0x00ff_ffff),
            );
            draw_skull_icon(draw, [px, py], 8.0);
        } else {
            let tw = draw.text_width(label);
            let half_w = waypoint_marker_half_w(false, tw, true);
            draw.fill(
                [px - half_w - 1.0, py - 4.0, half_w * 2.0 + 2.0, 8.0],
                0xff101010,
            );
            draw.fill(
                [px - half_w, py - 3.0, half_w * 2.0, 6.0],
                0xff00_0000 | (wp.color & 0x00ff_ffff),
            );
            draw.text(
                label,
                [(px - tw * 0.5).round(), py - 3.5],
                0xff201800,
                false,
            );
        }
    }

    // Draw the direction letters where their directions meet the map's edge.
    draw_minimap_directions(
        draw,
        inner,
        geometry.texels,
        [sin, cos],
        host.gui_scale().unwrap_or(1),
        &settings,
    );

    // Draw player marker at the center.
    let forward = if settings.rotate_with_player {
        [0.0, -1.0]
    } else {
        let rad = (st.player_yaw as f64 + 180.0).to_radians();
        [rad.sin() as f32, -rad.cos() as f32]
    };
    // Player marker stays fixed in minimap pixels (never grows on zoom-out)
    // and clearly larger than the compact entity diamonds.
    let marker = minimap_marker_length(inner[2], geometry.texels);
    if !appearance::player_marker(
        draw,
        &settings,
        center,
        forward,
        marker * 2.0,
        MarkerShade::Normal,
    ) {
        draw_classic_arrow_sized(draw, center, forward, PLAYER_ARROW, marker * 1.45);
    }

    // Draw Overworld/Nether coordinate lines below the minimap.
    let mut ly = y + size + 3.0;
    for line in coord_lines {
        let tw = draw.text_width(&line);
        let lx = match settings.corner {
            Corner::TopRight | Corner::BottomRight => (x + size - tw).max(2.0),
            Corner::TopLeft | Corner::BottomLeft => x,
        };
        draw.fill([lx - 2.0, ly - 1.0, tw + 4.0, 10.0], 0x90000000);
        draw.text(&line, [lx, ly], 0xffffffff, true);
        ly += 10.0;
    }
}

// ---------------------------------------------------------------------------
// Screen drawing & input hooks (called from native/lib.rs)
// ---------------------------------------------------------------------------

pub fn draw_screen(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &ScreenView<'_>,
    title: bool,
) {
    let mut st = state();
    st.last_cursor = screen.mouse;
    st.last_gui_size = [screen.rect[2], screen.rect[3]];
    if title && !st.caches.title_open {
        return;
    }
    let settings = controller.settings();
    match st.mode {
        Mode::Map => draw_map_screen(host, draw, controller, &mut st, &settings, screen.mouse),
        Mode::Waypoints => draw_waypoints_screen(host, draw, controller, &st, screen.mouse),
        Mode::Name => {
            if let Some(form) = &st.name_form {
                let is_waypoints = form.background == Mode::Waypoints;
                if is_waypoints {
                    draw_waypoints_screen(host, draw, controller, &st, screen.mouse);
                } else {
                    draw_map_screen(host, draw, controller, &mut st, &settings, screen.mouse);
                }
                if let Some(form) = &st.name_form {
                    draw_name_panel(draw, form, screen.mouse);
                }
            }
        }
        Mode::Caches => {
            if let Some(preview) = &mut st.caches.preview {
                draw_preview_screen(host, draw, preview, screen.mouse);
            } else {
                draw_cache_catalog(draw, &st, screen.mouse, host.local_player().is_some());
            }
        }
        Mode::Settings => {
            draw_settings_screen(draw, controller, &mut st, &settings, screen.mouse);
        }
    }
    if let Some(dialog) = &st.share {
        draw_share(draw, dialog, screen.mouse);
    }
}

pub fn press(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    title: bool,
    button: i32,
) -> bool {
    let mut st = state();
    st.last_cursor = screen.mouse;
    st.last_gui_size = [screen.rect[2], screen.rect[3]];
    if title && !st.caches.title_open {
        return false;
    }
    let [width, height] = [screen.rect[2], screen.rect[3]];
    if st.share.is_some() {
        share_press(&mut st, screen, button);
        return true;
    }
    match st.mode {
        Mode::Map => {
            if st.info.is_some() {
                if button == 0 && inside(screen.mouse, info_close(info_rect(width, height))) {
                    st.info = None;
                }
                return true;
            }
            if let Some(menu) = st.menu {
                if button == 0 {
                    handle_menu_click(
                        host,
                        controller,
                        &mut st,
                        menu,
                        screen.mouse,
                        [width, height],
                    );
                } else if button == 1 {
                    st.menu = None;
                }
                return true;
            }
            if button == 0 {
                let toolbar = st.toolbar;
                // Check settings shortcut button.
                if toolbar.is_some_and(|t| inside(screen.mouse, t.settings)) {
                    st.mode = Mode::Settings;
                    st.settings_return_to_map = true;
                    st.settings_scroll_px = 0.0;
                    st.friend_input.clear();
                    st.friend_input_focused = false;
                    st.friends = controller.friends();
                    runtime::set_text_input(false);
                    st.settings_ram_dragging = false;
                    st.settings_confirm_reset = false;
                    return true;
                }
                // Check cache shortcut button.
                if toolbar.is_some_and(|t| inside(screen.mouse, t.cache)) {
                    show_cache_manager(controller, &mut st, false);
                    return true;
                }
                // Check dimension tabs.
                for (i, dim) in Dimension::ALL.into_iter().enumerate() {
                    if toolbar.is_some_and(|t| inside(screen.mouse, t.tabs[i])) {
                        controller.choose_dimension(true, dim);
                        return true;
                    }
                }
                st.dragging = true;
                return true;
            }
            if button == 1 {
                let settings = controller.settings();
                let dim = effective_dimension(settings.world_dimension, st.actual_dimension);
                let rect = map_rect(width, height);
                let layer = active_layer(dim, st.player_pos[1]);
                let view = large_view(st.session, dim, layer, &st.camera, rect);
                let block = view.block_at(f64::from(screen.mouse[0]), f64::from(screen.mouse[1]));
                let wp = waypoint_at_screen(
                    &st.waypoints,
                    &st.waypoint_labels,
                    dim,
                    &view,
                    rect,
                    screen.mouse,
                    |s| host.text_width(&mod_api::Text::literal(s)).unwrap_or(0) as f32,
                );
                let cov = controller.maps.coverage();
                let (height, height_approximate) = if let Some(w) = wp {
                    (Some(w.y), false)
                } else if let Some(h) = cov.detailed_height(dim, layer, block) {
                    (Some(h + 1), false)
                } else if let Some(s) = cov.lod_sample(dim, layer, block) {
                    (Some(s.height + 1), true)
                } else {
                    (Some(st.player_pos[1].floor() as i32), true)
                };
                st.menu = Some(Menu {
                    at: screen.mouse,
                    block: wp.map_or(block, |w| [w.x, w.z]),
                    dimension: dim,
                    height,
                    height_approximate,
                    waypoint: wp.map(|w| [w.x, w.z]),
                    waypoint_dimension: wp.map(|w| w.dimension),
                });
                return true;
            }
            false
        }
        Mode::Waypoints => {
            waypoints_press(
                host,
                controller,
                &mut st,
                screen.mouse,
                [width, height],
                button,
            );
            true
        }
        Mode::Name => {
            name_press(controller, &mut st, screen.mouse, [width, height], button);
            true
        }
        Mode::Caches => {
            if st.caches.preview.is_some() {
                preview_press(
                    host,
                    controller,
                    &mut st,
                    screen.mouse,
                    [width, height],
                    button,
                );
            } else {
                cache_press(
                    controller,
                    &mut st,
                    screen.mouse,
                    [width, height],
                    button,
                    title,
                );
            }
            true
        }
        Mode::Settings => {
            settings_press(controller, &mut st, screen.mouse, [width, height], button);
            true
        }
    }
}

pub fn drag(
    controller: &runtime::Controller,
    screen: &ScreenView<'_>,
    title: bool,
    button: i32,
    delta: [f32; 2],
) -> bool {
    let mut st = state();
    if title && !st.caches.title_open {
        return false;
    }
    if button != 0 {
        return false;
    }
    match st.mode {
        Mode::Map if st.menu.is_none() && st.info.is_none() && st.share.is_none() => {
            st.camera.pan([f64::from(delta[0]), f64::from(delta[1])]);
            true
        }
        Mode::Caches => {
            if let Some(preview) = &mut st.caches.preview {
                if preview.form.is_none() && preview.menu.is_none() && preview.info.is_none() {
                    preview
                        .camera
                        .pan([f64::from(delta[0]), f64::from(delta[1])]);
                    return true;
                }
            } else if st.caches.scrollbar_grab.is_some() {
                let count = st.caches.displayed.as_ref().map_or(0, |s| s.entries.len());
                cache_scroll_to(
                    &mut st,
                    screen.rect[2],
                    screen.rect[3],
                    screen.mouse[1],
                    count,
                );
                return true;
            }
            false
        }
        Mode::Settings => {
            if st.settings_ram_dragging {
                settings_update_ram_from_mouse(
                    controller,
                    &st,
                    screen.mouse[0],
                    [screen.rect[2], screen.rect[3]],
                );
                return true;
            }
            false
        }
        _ => false,
    }
}

pub fn scroll(
    _controller: &runtime::Controller,
    _host: &dyn ClientHost,
    screen: &ScreenView<'_>,
    title: bool,
    scroll: [f64; 2],
) -> bool {
    let mut st = state();
    if title && !st.caches.title_open {
        return false;
    }
    let delta = scroll[1];
    if delta.abs() < f64::EPSILON {
        return false;
    }
    match st.mode {
        Mode::Map => {
            if st.info.is_some() {
                st.info_scroll.scroll(delta, 1000);
            } else if st.menu.is_none() && st.share.is_none() {
                let [w, h] = [screen.rect[2], screen.rect[3]];
                let offset = [
                    f64::from(screen.mouse[0] - w * 0.5),
                    f64::from(screen.mouse[1] - h * 0.5),
                ];
                st.camera.zoom_at(delta, offset);
            }
            true
        }
        Mode::Waypoints => {
            let max = st
                .waypoints
                .len()
                .saturating_sub(waypoint_visible_rows(screen.rect[3]));
            st.waypoint_scroll.scroll(delta, max);
            true
        }
        Mode::Caches => {
            if let Some(preview) = &mut st.caches.preview {
                if preview.info.is_some() {
                    preview.info_scroll.scroll(delta, 1000);
                } else if preview.menu.is_none() && preview.form.is_none() {
                    let [w, h] = [screen.rect[2], screen.rect[3]];
                    let offset = [
                        f64::from(screen.mouse[0] - w * 0.5),
                        f64::from(screen.mouse[1] - h * 0.5),
                    ];
                    preview.camera.zoom_at(delta, offset);
                }
            } else {
                let count = st.caches.displayed.as_ref().map_or(0, |s| s.entries.len());
                let max = count.saturating_sub(cache_rows(screen.rect[3]));
                st.caches.scroll.scroll(delta, max);
            }
            true
        }
        Mode::Settings => {
            let max = settings_max_scroll(screen.rect[2], screen.rect[3], st.friends.len());
            st.settings_scroll_px = (st.settings_scroll_px - delta as f32 * 24.0).clamp(0.0, max);
            true
        }
        Mode::Name => false,
    }
}

pub fn key(
    controller: &runtime::Controller,
    _host: &dyn ClientHost,
    _screen: &ScreenView<'_>,
    title: bool,
    key: &str,
) -> bool {
    let mut st = state();
    if title && !st.caches.title_open {
        return false;
    }
    if key == "key.keyboard.escape" {
        if st.share.is_some() {
            st.share = None;
            return true;
        }
        if st.info.is_some() {
            st.info = None;
            return true;
        }
        if st.menu.is_some() {
            st.menu = None;
            return true;
        }
        if st.mode == Mode::Name {
            if let Some(form) = st.name_form.take() {
                st.mode = form.background;
                runtime::set_text_input(false);
                runtime::set_waypoint_background_transparent(st.mode == Mode::Waypoints);
            }
            return true;
        }
        if st.mode == Mode::Settings {
            if st.friend_input_focused {
                st.friend_input_focused = false;
                runtime::set_text_input(false);
                return true;
            }
            if st.caches.title_open {
                st.caches.title_open = false;
                st.settings_confirm_reset = false;
                st.settings_ram_dragging = false;
                return true;
            }
            if st.settings_return_to_map {
                st.mode = Mode::Map;
                st.settings_confirm_reset = false;
                st.settings_ram_dragging = false;
                return true;
            }
            return false;
        }
        if st.mode == Mode::Caches {
            if let Some(preview) = &mut st.caches.preview {
                if preview.form.is_some() {
                    preview.form = None;
                    runtime::set_text_input(false);
                    return true;
                }
                if preview.info.is_some() {
                    preview.info = None;
                    return true;
                }
                if preview.menu.is_some() {
                    preview.menu = None;
                    return true;
                }
                st.caches.preview = None;
                st.last_atlas_ptr = 0;
                return true;
            }
            if st.caches.title_open {
                st.caches.title_open = false;
                return true;
            }
            st.mode = Mode::Map;
            return true;
        }
        return false;
    }
    if st.mode == Mode::Settings && st.friend_input_focused {
        if key == "key.keyboard.backspace" {
            st.friend_input.pop();
            return true;
        }
        if key == "key.keyboard.enter" || key == "key.keyboard.keypad.enter" {
            submit_friend_input(controller, &mut st);
            return true;
        }
        return true;
    }
    if st.mode == Mode::Name {
        if key == "key.keyboard.backspace" {
            if let Some(form) = &mut st.name_form {
                form.text.pop();
            }
            return true;
        }
        if key == "key.keyboard.enter" || key == "key.keyboard.keypad.enter" {
            save_name_form(controller, &mut st);
            return true;
        }
        return true;
    }
    if let Some(preview) = &mut st.caches.preview
        && let Some(PreviewForm::Coordinates { text, invalid }) = &mut preview.form
    {
        if key == "key.keyboard.backspace" {
            text.pop();
            *invalid = false;
            return true;
        }
        if key == "key.keyboard.enter" || key == "key.keyboard.keypad.enter" {
            if let Some([x, z]) = map_coordinates(text) {
                preview.camera.snap([f64::from(x), f64::from(z)]);
                preview.form = None;
                runtime::set_text_input(false);
            } else {
                *invalid = true;
            }
            return true;
        }
        return true;
    }
    false
}

pub fn character(title: bool, ch: char) -> bool {
    let mut st = state();
    if title && !st.caches.title_open {
        return false;
    }
    if ch.is_control() {
        return false;
    }
    if st.mode == Mode::Settings && st.friend_input_focused {
        if !matches!(ch, ',' | '\n' | '\r' | '\t') && st.friend_input.chars().count() < 32 {
            st.friend_input.push(ch);
        }
        return true;
    }
    if st.mode == Mode::Name
        && let Some(form) = &mut st.name_form
    {
        if form.text.chars().count() < 48 {
            form.text.push(ch);
        }
        return true;
    }
    if let Some(preview) = &mut st.caches.preview
        && let Some(PreviewForm::Coordinates { text, invalid }) = &mut preview.form
    {
        if text.chars().count() < 32 {
            text.push(ch);
            *invalid = false;
        }
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Drawing helpers (vanilla Minecraft sprites + preserved icons)
// ---------------------------------------------------------------------------

fn button_background(draw: &mut dyn DrawContext, rect: [f32; 4], enabled: bool, highlighted: bool) {
    let sprite = match (enabled, highlighted) {
        (false, _) => "gui/sprites/widget/button_disabled",
        (true, true) => "gui/sprites/widget/button_highlighted",
        (true, false) => "gui/sprites/widget/button",
    };
    draw.gui_nine_slice(sprite, rect, u32::MAX);
}

fn vanilla_modal_backdrop(draw: &mut dyn DrawContext) {
    let [w, h] = draw.size();
    draw.fill_gradient([0.0, 0.0, w, h], 0xc0101010, 0xd0101010);
}

fn vanilla_popup(draw: &mut dyn DrawContext, rect: [f32; 4]) {
    draw.gui_nine_slice("gui/sprites/popup/background", rect, u32::MAX);
}

fn vanilla_tooltip_box(draw: &mut dyn DrawContext, content: [f32; 4]) {
    let rect = [
        content[0] - 12.0,
        content[1] - 12.0,
        content[2] + 24.0,
        content[3] + 24.0,
    ];
    draw.gui_nine_slice("gui/sprites/tooltip/background", rect, u32::MAX);
    draw.gui_nine_slice("gui/sprites/tooltip/frame", rect, u32::MAX);
}

fn vanilla_text_field(draw: &mut dyn DrawContext, rect: [f32; 4], focused: bool) {
    let sprite = if focused {
        "gui/sprites/widget/text_field_highlighted"
    } else {
        "gui/sprites/widget/text_field"
    };
    draw.gui_nine_slice(sprite, rect, u32::MAX);
}

fn vanilla_scrollbar(
    draw: &mut dyn DrawContext,
    track: [f32; 4],
    thumb_top: f32,
    thumb_height: f32,
) {
    draw.gui_nine_slice("gui/sprites/widget/scroller_background", track, u32::MAX);
    draw.gui_nine_slice(
        "gui/sprites/widget/scroller",
        [track[0], thumb_top, track[2], thumb_height],
        u32::MAX,
    );
}

fn vanilla_list_row(draw: &mut dyn DrawContext, rect: [f32; 4], selected: bool, hovered: bool) {
    if selected {
        draw.fill(rect, 0x80000000);
        draw.fill([rect[0], rect[1], rect[2], 1.0], 0xffffffff);
        draw.fill([rect[0], rect[1] + rect[3] - 1.0, rect[2], 1.0], 0xffffffff);
        draw.fill([rect[0], rect[1], 1.0, rect[3]], 0xffffffff);
        draw.fill([rect[0] + rect[2] - 1.0, rect[1], 1.0, rect[3]], 0xffffffff);
    } else if hovered {
        draw.fill(rect, 0x28ffffff);
    }
}

fn draw_button(
    draw: &mut dyn DrawContext,
    icon: ButtonIcon,
    rect: [f32; 4],
    label: &str,
    mouse: [f32; 2],
    enabled: bool,
) {
    button_background(draw, rect, enabled, inside(mouse, rect));
    let text_color = if enabled { 0xffffffff } else { 0xffa0a0a0 };
    let icon_w = if label.is_empty() { 10.0 } else { 14.0 };
    let label = fit_text(label, (rect[2] - icon_w - 6.0).max(0.0), |s| {
        draw.text_width(s)
    });
    let x = (rect[0] + (rect[2] - draw.text_width(&label) - icon_w) * 0.5).round();
    paint_icon(
        draw,
        icon,
        [x, (rect[1] + (rect[3] - 10.0) * 0.5).round()],
        enabled,
    );
    draw.text(
        &label,
        [x + icon_w, (rect[1] + (rect[3] - 9.0) * 0.5).round()],
        text_color,
        true,
    );
}

fn paint_icon(draw: &mut dyn DrawContext, icon: ButtonIcon, at: [f32; 2], enabled: bool) {
    let at = [at[0].round(), at[1].round()];
    if appearance::button_icon(draw, icon.sprite_name(), at, 10.0, enabled) {
        return;
    }
    let color = match icon {
        ButtonIcon::Add => 0xff55ff55,
        ButtonIcon::Delete => 0xffff5555,
        ButtonIcon::Save => 0xff55ff55,
        ButtonIcon::Cache => 0xffffd24a,
        ButtonIcon::Info => 0xff70c8ff,
        ButtonIcon::Teleport => 0xffb388ff,
        ButtonIcon::Refresh => 0xff70d6ff,
        ButtonIcon::Edit => 0xffffd24a,
        ButtonIcon::Copy => 0xffcfe0f5,
        ButtonIcon::View | ButtonIcon::Move => 0xff9ee6b8,
        ButtonIcon::Toggle => {
            if enabled {
                0xff55ff55
            } else {
                0xff888888
            }
        }
        ButtonIcon::Back | ButtonIcon::Cancel | ButtonIcon::Previous | ButtonIcon::Next => {
            0xffe0e0e0
        }
    };
    let tint = if enabled { color } else { 0xff888888 };
    let [x, y] = at;
    match icon {
        ButtonIcon::Add => {
            draw.fill([x + 3.0, y + 1.0, 2.0, 6.0], tint);
            draw.fill([x + 1.0, y + 3.0, 6.0, 2.0], tint);
        }
        ButtonIcon::Delete | ButtonIcon::Cancel => {
            draw.fill([x + 1.0, y + 1.0, 6.0, 1.5], tint);
            draw.fill([x + 2.0, y + 3.0, 4.0, 4.0], tint);
        }
        ButtonIcon::Previous => {
            draw.fill([x + 4.0, y + 1.0, 2.0, 6.0], tint);
            draw.fill([x + 2.0, y + 3.0, 2.0, 2.0], tint);
        }
        ButtonIcon::Next => {
            draw.fill([x + 2.0, y + 1.0, 2.0, 6.0], tint);
            draw.fill([x + 4.0, y + 3.0, 2.0, 2.0], tint);
        }
        _ => {
            draw.fill([x + 1.0, y + 1.0, 6.0, 6.0], 0xff202020);
            draw.fill([x + 2.0, y + 2.0, 4.0, 4.0], tint);
        }
    }
}

fn draw_skull_icon(draw: &mut dyn DrawContext, center: [f32; 2], size: f32) {
    if !appearance::skull_icon(draw, center, size) {
        runtime::draw_waypoint_skull(center, size, |r, c| draw.fill(r, c));
    }
}

/// Xaero's player arrow, tip to tail, in minimap pixels: about 19 screen
/// pixels on a minimap at auto scale 2 with arrow scale 1.5.
const MINIMAP_MARKER_UNITS: f64 = 9.5;

/// The minimap marker's length in GUI pixels for a map square `side` GUI pixels
/// wide that shows `texels` minimap pixels: it follows the minimap's own scale.
pub(crate) fn minimap_marker_length(side: f32, texels: u32) -> f32 {
    (MINIMAP_MARKER_UNITS * f64::from(side) / f64::from(texels.max(1))) as f32
}

fn draw_classic_arrow(draw: &mut dyn DrawContext, center: [f32; 2], forward: [f32; 2], color: u32) {
    draw_classic_arrow_sized(draw, center, forward, color, 9.0);
}

/// The classic arrow, `length` GUI pixels from tip to tail.
fn draw_classic_arrow_sized(
    draw: &mut dyn DrawContext,
    center: [f32; 2],
    forward: [f32; 2],
    color: u32,
    length: f32,
) {
    let k = length / 9.0;
    let right = [-forward[1], forward[0]];
    let tip = [
        center[0] + forward[0] * 5.0 * k,
        center[1] + forward[1] * 5.0 * k,
    ];
    let left = [
        center[0] - forward[0] * 4.0 * k - right[0] * 3.5 * k,
        center[1] - forward[1] * 4.0 * k - right[1] * 3.5 * k,
    ];
    let rt = [
        center[0] - forward[0] * 4.0 * k + right[0] * 3.5 * k,
        center[1] - forward[1] * 4.0 * k + right[1] * 3.5 * k,
    ];
    let notch = [
        center[0] - forward[0] * 2.0 * k,
        center[1] - forward[1] * 2.0 * k,
    ];
    draw.quad([tip, rt, notch, left], color);
}

fn draw_biome_icon(draw: &mut dyn DrawContext, biome: Option<&str>, at: [f32; 2]) {
    if !appearance::biome_icon(draw, biome, at, runtime::BIOME_ICON_SIZE as f32) {
        draw.fill([at[0] + 2.0, at[1] + 2.0, 12.0, 12.0], 0xff5a6672);
    }
}

const DIRECTION_STEPS: [(f64, f64); 8] = [
    (0.0, -1.0),  // N
    (1.0, -1.0),  // NE
    (1.0, 0.0),   // E
    (1.0, 1.0),   // SE
    (0.0, 1.0),   // S
    (-1.0, 1.0),  // SW
    (-1.0, 0.0),  // W
    (-1.0, -1.0), // NW
];

fn direction_label(style: DirectionStyle, index: usize) -> &'static str {
    match style {
        DirectionStyle::Compass => match index {
            0 => tr("N", "С", "N", "N", "N"),
            1 => tr("NE", "СВ", "NE", "NE", "NO"),
            2 => tr("E", "В", "E", "E", "O"),
            3 => tr("SE", "ЮВ", "SE", "SE", "SO"),
            4 => tr("S", "Ю", "S", "S", "S"),
            5 => tr("SW", "ЮЗ", "SO", "SO", "SW"),
            6 => tr("W", "З", "O", "O", "W"),
            7 => tr("NW", "СЗ", "NO", "NO", "NW"),
            _ => "",
        },
        DirectionStyle::Axes => match index {
            0 => "Z-",
            1 => "X+Z-",
            2 => "X+",
            3 => "X+Z+",
            4 => "Z+",
            5 => "X-Z+",
            6 => "X-",
            7 => "X-Z-",
            _ => "",
        },
    }
}

/// A 5 x 7 pixel letter for the minimap's direction labels, top row first,
/// bit 4 the left column: the cardinal points in every supported language
/// (N E S W, O for German Ost and French/Spanish Ouest/Oeste, Russian С В Ю З)
/// and the axes style's X, Z, + and -.
fn direction_glyph(c: char) -> Option<[u8; 7]> {
    Some(match c {
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11],
        'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'С' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        'В' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        'Ю' => [0x12, 0x15, 0x15, 0x1d, 0x15, 0x15, 0x12],
        'З' => [0x0e, 0x11, 0x01, 0x06, 0x01, 0x11, 0x0e],
        'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        'Z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        '+' => [0x00, 0x04, 0x04, 0x1f, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1f, 0x00, 0x00, 0x00],
        _ => return None,
    })
}

/// The minimap's direction labels, as Xaero's minimap shows them: the four
/// cardinal points where their direction meets the map's edge (square or
/// circle), turning with the map, as small pixel letters (one letter pixel a
/// minimap pixel, so they scale like the marker) on a faint plate so they read
/// on any terrain. North is red, like a needle. `inner` is the map square,
/// `texels` its side in minimap pixels and `[sin, cos]` the map's rotation.
fn draw_minimap_directions(
    draw: &mut dyn DrawContext,
    inner: [f32; 4],
    texels: u32,
    [sin, cos]: [f64; 2],
    gui_scale: u32,
    settings: &Settings,
) {
    if !settings.directions {
        return;
    }
    let gui_scale = gui_scale.clamp(1, 8) as f32;
    let center = [inner[0] + inner[2] * 0.5, inner[1] + inner[3] * 0.5];
    // GUI pixels a minimap pixel.
    let unit = inner[2] / texels.max(1) as f32;
    let labels = if settings.direction_style == DirectionStyle::Axes {
        ["Z-", "X+", "Z+", "X-"]
    } else {
        [
            tr("N", "С", "N", "N", "N"),
            tr("E", "В", "E", "E", "O"),
            tr("S", "Ю", "S", "S", "S"),
            tr("W", "З", "O", "O", "W"),
        ]
    };
    // North, east, south and west as world (x, z).
    const CARDINALS: [[f64; 2]; 4] = [[0.0, -1.0], [1.0, 0.0], [0.0, 1.0], [-1.0, 0.0]];
    let half = f64::from(inner[2]) * 0.5;
    for (i, (label, [dx, dz])) in labels.iter().zip(CARDINALS).enumerate() {
        // The same turn as the waypoints.
        let sx = dx * cos + dz * sin;
        let sy = -dx * sin + dz * cos;
        // The plate: the letters (5 x 7, one column apart) and a one-pixel
        // border, in minimap pixels.
        let chars = label.chars().count().max(1) as f32;
        let plate = [(6.0 * chars + 1.0) * unit, 9.0 * unit];
        // It stays inside the map square: half its size and a pixel from the edge.
        let inset = [
            f64::from(plate[0] * 0.5 + unit),
            f64::from(plate[1] * 0.5 + unit),
        ];
        let reach = if settings.round {
            half - inset[0].max(inset[1])
        } else {
            // Where the ray from the centre meets the inset square.
            let tx = (half - inset[0]) / sx.abs().max(1e-6);
            let ty = (half - inset[1]) / sy.abs().max(1e-6);
            tx.min(ty)
        };
        // On whole screen pixels, so every letter pixel stays crisp.
        let snap = |v: f32| (v * gui_scale).round() / gui_scale;
        let x0 = snap(center[0] + (sx * reach) as f32 - plate[0] * 0.5);
        let y0 = snap(center[1] + (sy * reach) as f32 - plate[1] * 0.5);
        draw.fill([x0, y0, plate[0], plate[1]], 0x66000000);
        let color = if i == 0 { 0xf0ff6b6b } else { 0xe6ffffff };
        for (n, c) in label.chars().enumerate() {
            let Some(rows) = direction_glyph(c) else {
                continue;
            };
            let gx = x0 + (1.0 + 6.0 * n as f32) * unit;
            for (row, bits) in rows.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0x10 >> col) != 0 {
                        draw.fill(
                            [
                                gx + col as f32 * unit,
                                y0 + (1.0 + row as f32) * unit,
                                unit,
                                unit,
                            ],
                            color,
                        );
                    }
                }
            }
        }
    }
}

fn draw_directions(
    draw: &mut dyn DrawContext,
    rect: [f32; 4],
    angle: f64,
    round: bool,
    large: bool,
    settings: &Settings,
) {
    if !settings.directions {
        return;
    }
    let (s, c) = angle.sin_cos();
    let cx = f64::from(rect[0]) + f64::from(rect[2]) / 2.0;
    let cy = f64::from(rect[1]) + f64::from(rect[3]) / 2.0;
    let (inset, top, bottom) = if large {
        (12.0, 36.0, 52.0)
    } else {
        (8.0, 8.0, 8.0)
    };
    let radius = f64::from(rect[2].min(rect[3])) / 2.0 - inset;
    let half_width = f64::from(rect[2]) / 2.0 - inset;
    let half_top = f64::from(rect[3]) / 2.0 - top;
    let half_bottom = f64::from(rect[3]) / 2.0 - bottom;
    for (index, (dx, dz)) in DIRECTION_STEPS.iter().copied().enumerate() {
        let sx = dx * c + dz * s;
        let sy = -dx * s + dz * c;
        let (x, y) = if round {
            let length = sx.hypot(sy);
            if length <= f64::EPSILON {
                continue;
            }
            (cx + sx / length * radius, cy + sy / length * radius)
        } else {
            let mut t = f64::INFINITY;
            if sx.abs() > 1e-6 {
                t = t.min(half_width / sx.abs());
            }
            if sy < 0.0 {
                t = t.min(half_top / sy.abs());
            } else if sy > 0.0 {
                t = t.min(half_bottom / sy.abs());
            }
            if !t.is_finite() {
                continue;
            }
            (cx + sx * t, cy + sy * t)
        };
        let label = direction_label(settings.direction_style, index);
        let width = draw.text_width(label);
        draw.text(
            label,
            [x as f32 - width / 2.0, y as f32 - 4.0],
            0xffffffff,
            true,
        );
    }
}

fn draw_loading_banner(draw: &mut dyn DrawContext, [sw, sh]: [f32; 2], title: &str) {
    static START: OnceLock<Instant> = OnceLock::new();
    let elapsed_ms = START.get_or_init(Instant::now).elapsed().as_millis();
    let dots = match (elapsed_ms / 350) % 4 {
        0 => "",
        1 => ".",
        2 => "..",
        _ => "...",
    };
    let text = format!("{title}{dots}");
    let tw = draw.text_width(&text);
    let w = (tw + 32.0).max(160.0).min(sw - 16.0);
    let h = 28.0;
    let rect = [(sw - w) * 0.5, (sh - h) * 0.5, w, h];
    vanilla_popup(draw, rect);
    draw.text(
        &text,
        [rect[0] + (w - tw) * 0.5, rect[1] + 10.0],
        INFO_TEXT,
        true,
    );
}

fn draw_tile_quad(
    draw: &mut dyn DrawContext,
    rect: [f32; 4],
    page_index: usize,
    src: [f32; 4],
    p0: [f64; 2],
    p1: [f64; 2],
) {
    let x0 = (f64::from(rect[0]) + p0[0]).round() as f32;
    let y0 = (f64::from(rect[1]) + p0[1]).round() as f32;
    let x1 = (f64::from(rect[0]) + p1[0]).round() as f32;
    let y1 = (f64::from(rect[1]) + p1[1]).round() as f32;
    let w = x1 - x0;
    let h = y1 - y0;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if x1 < rect[0] || x0 > rect[0] + rect[2] || y1 < rect[1] || y0 > rect[1] + rect[3] {
        return;
    }
    textures::draw_page_quad(draw, page_index, src, [x0, y0, w, h]);
}

fn draw_map_scene(
    draw: &mut dyn DrawContext,
    atlas: &maps::TerrainAtlas,
    view: &View,
    rect: [f32; 4],
) {
    let _ = draw.push_clip(rect);
    for entry in &atlas.coarse {
        let bounds = entry.key.bounds();
        for part in &entry.fragments {
            let uv_x = entry.uv_origin[0] as f32
                + ((part[0] - bounds[0]) as f64 * 16.0 / bounds[2].max(1) as f64) as f32;
            let raw_y = entry.uv_origin[1] as f32
                + ((part[1] - bounds[1]) as f64 * 16.0 / bounds[3].max(1) as f64) as f32;
            let page_index = (raw_y / 64.0).floor() as usize;
            if atlas.pages.get(page_index).is_none() {
                continue;
            }
            let uv_y = raw_y - (page_index * 64) as f32;
            let uv_w = (part[2] as f64 * 16.0 / bounds[2].max(1) as f64) as f32;
            let uv_h = (part[3] as f64 * 16.0 / bounds[3].max(1) as f64) as f32;
            let p0 = view.screen_at([part[0] as f64, part[1] as f64]);
            let p1 = view.screen_at([(part[0] + part[2]) as f64, (part[1] + part[3]) as f64]);
            draw_tile_quad(draw, rect, page_index, [uv_x, uv_y, uv_w, uv_h], p0, p1);
        }
    }
    for &i in &atlas.draw_order {
        let Some(&chunk) = atlas.chunks.get(i) else {
            continue;
        };
        let Some(&slot) = atlas.slots.get(i) else {
            continue;
        };
        let page_index = slot / 256;
        if atlas.pages.get(page_index).is_none() {
            continue;
        }
        let uv_x = ((slot % 64) * 16) as f32;
        let uv_y = (((slot / 64) % 4) * 16) as f32;
        let p0 = view.screen_at([f64::from(chunk[0]) * 16.0, f64::from(chunk[1]) * 16.0]);
        let p1 = view.screen_at([
            f64::from(chunk[0] + 1) * 16.0,
            f64::from(chunk[1] + 1) * 16.0,
        ]);
        draw_tile_quad(draw, rect, page_index, [uv_x, uv_y, 16.0, 16.0], p0, p1);
    }
    let _ = draw.pop_clip();
}

// ---------------------------------------------------------------------------
// World map screen
// ---------------------------------------------------------------------------

fn draw_map_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    controller: &runtime::Controller,
    st: &mut State,
    settings: &Settings,
    mouse: [f32; 2],
) {
    let [sw, sh] = draw.size();
    draw.fill([0.0, 0.0, sw, sh], 0xff181b20);
    let rect = map_rect(sw, sh);
    let dim = effective_dimension(settings.world_dimension, st.actual_dimension);
    show_camera_in(st, dim);
    let layer = active_layer(dim, st.player_pos[1]);
    let view = large_view(st.session, dim, layer, &st.camera, rect);

    let mut has_terrain = false;
    if let Some(atlas) =
        textures::uploaded_atlas().filter(|a| a.matches_scope(st.session, dim, layer))
    {
        has_terrain = !atlas.chunks.is_empty() || !atlas.coarse.is_empty();
        draw_map_scene(draw, &atlas, &view, rect);
    }
    if !has_terrain {
        draw_loading_banner(
            draw,
            [sw, sh],
            tr(
                "Loading map",
                "Загрузка карты",
                "Chargement de la carte",
                "Cargando el mapa",
                "Karte wird geladen",
            ),
        );
    }

    // World border overlay.
    if let Some([min_x, min_z, max_x, max_z]) = st.sampler.world_border() {
        let scale = if dim == Dimension::Nether { 0.125 } else { 1.0 };
        let a = view.screen_at([min_x * scale, min_z * scale]);
        let b = view.screen_at([max_x * scale, max_z * scale]);
        let bx = a[0] as f32;
        let by = a[1] as f32;
        let bw = (b[0] - a[0]) as f32;
        let bh = (b[1] - a[1]) as f32;
        draw.fill([bx, by, bw, 1.0], 0xffff5555);
        draw.fill([bx, by + bh, bw, 1.0], 0xffff5555);
        draw.fill([bx, by, 1.0, bh], 0xffff5555);
        draw.fill([bx + bw, by, 1.0, bh], 0xffff5555);
    }

    // Optional chunk render & LOD distance borders on world map.
    if settings.render_borders && dim == st.actual_dimension {
        draw_map_render_borders(
            draw,
            st,
            &view,
            rect,
            mouse,
            st.menu.is_none() && st.info.is_none() && st.share.is_none(),
        );
    }

    // Hovered block highlight: crisp empty black square outline when zoomed in enough
    // to target individual blocks (or whenever a context menu is pinned to a block).
    let highlight_block = st.menu.map(|m| (m.block, true)).or_else(|| {
        inside(mouse, rect).then(|| {
            (
                view.block_at(f64::from(mouse[0]), f64::from(mouse[1])),
                false,
            )
        })
    });
    if let Some((hb, forced)) = highlight_block {
        let p0 = view.screen_at([f64::from(hb[0]), f64::from(hb[1])]);
        let p1 = view.screen_at([f64::from(hb[0]) + 1.0, f64::from(hb[1]) + 1.0]);
        let raw_w = (p1[0] - p0[0]).abs() as f32;
        let raw_h = (p1[1] - p0[1]).abs() as f32;
        if forced || raw_w >= 0.75 {
            let bw = if raw_w >= 3.0 { raw_w.round() } else { 3.0 };
            let bh = if raw_h >= 3.0 { raw_h.round() } else { 3.0 };
            let cx = ((p0[0] + p1[0]) * 0.5) as f32;
            let cy = ((p0[1] + p1[1]) * 0.5) as f32;
            let bx = (cx - bw * 0.5).round();
            let by = (cy - bh * 0.5).round();
            if bx + bw >= rect[0]
                && by + bh >= rect[1]
                && bx <= rect[0] + rect[2]
                && by <= rect[1] + rect[3]
            {
                let black = 0xff000000;
                draw.fill([bx, by, bw, 1.0], black);
                draw.fill([bx, by + bh - 1.0, bw, 1.0], black);
                draw.fill([bx, by, 1.0, bh], black);
                draw.fill([bx + bw - 1.0, by, 1.0, bh], black);
            }
        }
    }

    // Portals on map.
    for (pdim, at, kind) in controller.maps.portals() {
        if pdim != dim {
            continue;
        }
        let sp = view.screen_at([f64::from(at[0]) + 0.5, f64::from(at[2]) + 0.5]);
        let pt = [sp[0] as f32, sp[1] as f32];
        if inside(pt, rect) {
            let _ = appearance::portal_marker(draw, kind, pt);
        }
    }

    // Living entities on map (diamonds with optional height arrow & text label).
    if settings.show_entities && dim == st.actual_dimension {
        draw_world_map_entities(draw, &st, &settings, &view, rect);
    }

    // Other players on map (cyan markers, green/hidden for friends).
    if settings.show_players && dim == st.actual_dimension {
        draw_world_map_players(draw, &st, &view, rect);
    }

    // Waypoints on map (with smooth frame-rate-independent pill expansion on hover).
    draw_map_waypoints(
        draw,
        &mut st.hover,
        &st.waypoints,
        &st.waypoint_labels,
        dim,
        &view,
        rect,
        mouse,
        st.menu.is_none() && st.info.is_none() && st.share.is_none(),
    );

    // Player marker (converted to the shown dimension) or edge arrow.
    let pp = view.screen_at(player_centre(st.actual_dimension, dim, st.player_pos));
    let p_screen = [pp[0] as f32, pp[1] as f32];
    let shade = if dim == st.actual_dimension {
        MarkerShade::Normal
    } else {
        MarkerShade::OtherDimension
    };
    if inside(p_screen, rect) {
        let rad = (st.player_yaw as f64 + 180.0).to_radians();
        let fwd = [rad.sin() as f32, -rad.cos() as f32];
        let world_bpp = (view.span[0] / view.width.max(1) as f64).max(1.0) as f32;
        let zoom_scale = (1.0 / world_bpp.powf(0.25)).clamp(0.70, 1.0);
        if !appearance::player_marker(draw, settings, p_screen, fwd, 16.0 * zoom_scale, shade) {
            draw_classic_arrow_sized(draw, p_screen, fwd, PLAYER_ARROW, 10.0 * zoom_scale);
        }
    } else if let Some((pos, dir)) = edge_indicator(p_screen, rect) {
        draw_classic_arrow(draw, pos, dir, PLAYER_ARROW);
    }

    // Highlight hovered block & chunk outline.
    if st.menu.is_none() && st.info.is_none() && inside(mouse, rect) {
        let block = view.block_at(f64::from(mouse[0]), f64::from(mouse[1]));
        let cx = block[0].div_euclid(16) * 16;
        let cz = block[1].div_euclid(16) * 16;
        let a = view.screen_at([cx as f64, cz as f64]);
        let b = view.screen_at([(cx + 16) as f64, (cz + 16) as f64]);
        let cr = [
            a[0] as f32,
            a[1] as f32,
            (b[0] - a[0]) as f32,
            (b[1] - a[1]) as f32,
        ];
        draw.fill(cr, 0x12ffffff);
        draw.fill([cr[0], cr[1], cr[2], 1.0], 0x4affffff);
        draw.fill([cr[0], cr[1] + cr[3], cr[2], 1.0], 0x4affffff);
        draw.fill([cr[0], cr[1], 1.0, cr[3]], 0x4affffff);
        draw.fill([cr[0] + cr[2], cr[1], 1.0, cr[3]], 0x4affffff);
    }

    // Compass/axis directions along the world map edge.
    draw_directions(draw, rect, 0.0, false, true, settings);

    // Dimension tabs, Settings and Map caches shortcut buttons.
    let settings_label = tr(
        "Settings",
        "Настройки",
        "Réglages",
        "Ajustes",
        "Einstellungen",
    );
    let cache_label = if controller.maps.needs_upgrade(&st.world) || st.caches.attention {
        tr(
            "Update cache…",
            "Обновить кеш…",
            "Mettre à jour…",
            "Actualizar…",
            "Aktualisieren…",
        )
    } else {
        tr(
            "Saved maps…",
            "Сохранённые карты…",
            "Cartes enregistrées…",
            "Mapas guardados…",
            "Gespeicherte Karten…",
        )
    };
    let toolbar = map_toolbar(
        sw,
        Dimension::ALL.map(|d| draw.text_width(d.label())),
        draw.text_width(settings_label),
        draw.text_width(cache_label),
    );
    st.toolbar = Some(toolbar);
    for (d, tab) in Dimension::ALL.into_iter().zip(toolbar.tabs) {
        let active = d == settings.world_dimension;
        button_background(draw, tab, true, active || inside(mouse, tab));
        let _ = appearance::dimension_icon(draw, d, [tab[0] + 4.0, tab[1] + 1.0]);
        if toolbar.tab_labels {
            let lbl = fit_text(d.label(), tab[2] - 24.0, |s| draw.text_width(s));
            draw.text(&lbl, [tab[0] + 22.0, tab[1] + 5.0], 0xffffffff, true);
        } else if d == Dimension::Player {
            // This tab has no icon of its own: show the map's player arrow.
            let center = [tab[0] + tab[2] * 0.5, tab[1] + tab[3] * 0.5];
            draw_classic_arrow_sized(draw, center, [0.0, -1.0], PLAYER_ARROW, 10.0);
        }
    }
    draw_text_button(draw, toolbar.settings, settings_label, mouse, true, false);
    draw_button(
        draw,
        ButtonIcon::Cache,
        toolbar.cache,
        cache_label,
        mouse,
        true,
    );

    // Vanilla footer bar.
    let footer = [0.0, sh - 34.0, sw, 34.0];
    draw.draw_menu_background(footer, true);
    draw.tiled_sprite(
        "gui/inworld_footer_separator",
        [footer[0], footer[1], footer[2], 2.0],
        32.0,
        u32::MAX,
    );
    let block = view.block_at(f64::from(mouse[0]), f64::from(mouse[1]));
    if inside(mouse, rect) {
        controller.maps.inspect(st.session, dim, layer, block);
    }
    let cov = controller.maps.coverage();
    let detailed_h = cov.detailed_height(dim, layer, block);
    let lod_sample = cov.lod_sample(dim, layer, block);
    let has_detailed = cov.detailed_at(dim, layer, block) || detailed_h.is_some();
    let hover_chunk = [block[0].div_euclid(16), block[1].div_euclid(16)];
    let chunk_loading = !has_detailed && st.sampler.is_chunk_loading(dim, layer, hover_chunk);

    let y_part = if let Some(h) = detailed_h {
        format!("Y {h}")
    } else if let Some(s) = &lod_sample {
        format!("Y ≈{}", s.height)
    } else {
        "Y —".to_owned()
    };
    let coords = format!("X {}  {y_part}  Z {}", block[0], block[1]);
    let nether = if dim == Dimension::Overworld {
        format!(
            "  Nether: {} {}",
            block[0].div_euclid(8),
            block[1].div_euclid(8)
        )
    } else {
        String::new()
    };
    let coords_line = format!("{coords}{nether}");
    draw.text(
        &coords_line,
        [footer[0] + 6.0, footer[1] + 6.0],
        0xffffffff,
        true,
    );
    let zoom_text = format_zoom(st.camera.zoom);
    let zoom_x = footer[0] + 6.0 + draw.text_width(&coords_line) + 12.0;
    draw.text(
        &zoom_text,
        [zoom_x.round(), footer[1] + 6.0],
        0xffa8d4ff,
        true,
    );
    let biome_id = cov
        .detailed_biome(dim, layer, block)
        .map(|b| b.to_string())
        .or_else(|| {
            lod_sample
                .as_ref()
                .and_then(|s| s.biome.as_ref().map(|b| b.to_string()))
        })
        .or_else(|| {
            host.local_player()
                .and_then(|p| p.level(host))
                .and_then(|l| {
                    l.client_biome(host, [block[0], st.player_pos[1].floor() as i32, block[1]])
                })
        });
    draw_biome_icon(
        draw,
        biome_id.as_deref(),
        [footer[0] + 6.0, footer[1] + 18.0],
    );
    let biome_text = biome_id.as_deref().map_or_else(
        || tr("Biome: —", "биом: —", "Biome : —", "Bioma: —", "Biom: —").to_owned(),
        |id| localized_biome(host, id),
    );
    let biome_x = footer[0] + 26.0;
    let biome_y = footer[1] + 21.0;
    draw.text(&biome_text, [biome_x, biome_y], 0xffffffff, true);
    let mut status_x = biome_x + draw.text_width(&biome_text) + 10.0;
    if !has_detailed && let Some(s) = &lod_sample {
        let stride = 1_u32 << s.key.level.min(20);
        let lod_tag = format!(
            "{} L{} ({stride}×{stride})",
            tr("LOD", "ЛОД", "LOD", "LOD", "LOD"),
            s.key.level,
        );
        draw.text(&lod_tag, [status_x.round(), biome_y], 0xffffd24a, true);
        status_x += draw.text_width(&lod_tag) + 10.0;
    }
    if chunk_loading {
        let loading_tag = tr(
            "Loading chunk…",
            "Загрузка чанка…",
            "Chargement du chunk…",
            "Cargando chunk…",
            "Chunk wird geladen…",
        );
        draw.text(&loading_tag, [status_x.round(), biome_y], 0xff7cd4ff, true);
    }

    // Performance overlay (optional toggle in Mod Settings).
    if settings.performance_panel {
        draw_performance_panel(draw, controller, st, settings, [8.0, 30.0], [sw, sh]);
    }

    // Name the hovered dimension while its tab only shows an icon.
    if !toolbar.tab_labels
        && st.menu.is_none()
        && st.info.is_none()
        && st.share.is_none()
        && let Some(i) = toolbar.tabs.iter().position(|tab| inside(mouse, *tab))
    {
        let label = Dimension::ALL[i].label();
        let at = [toolbar.tabs[i][0] + 4.0, toolbar.tabs[i][1] + 26.0];
        let text_w = draw.text_width(label);
        vanilla_tooltip_box(draw, [at[0], at[1], text_w, 9.0]);
        draw.text(label, at, 0xffffffff, true);
    }

    // Context menu / chunk info / notice.
    if let Some(menu) = st.menu {
        draw_context_menu(host, draw, menu, &st.waypoints, mouse, false);
    }
    if let Some(info) = st.info {
        draw_info_modal(draw, info, &st.info_scroll, mouse);
    }
    draw_notice(draw, controller, st);
}

fn budget_bar_color(ratio: f32) -> u32 {
    if ratio >= 0.90 {
        0xffe05252
    } else if ratio >= 0.70 {
        0xffe8b24a
    } else {
        0xff5cc976
    }
}

fn ram_bar_segments(bar_w: f32, limit: usize, parts: [usize; 3]) -> [(f32, f32); 3] {
    let denom = limit.max(1) as f32;
    let mut cursor = 0.0_f32;
    let mut out = [(0.0_f32, 0.0_f32); 3];
    for (slot, bytes) in out.iter_mut().zip(parts) {
        if bytes == 0 || cursor >= bar_w {
            *slot = (cursor, 0.0);
            continue;
        }
        let raw_w = (bar_w * (bytes as f32 / denom)).max(1.0);
        let w = raw_w.min((bar_w - cursor).max(0.0));
        *slot = (cursor, w);
        cursor += w;
    }
    out
}

fn draw_performance_panel(
    draw: &mut dyn DrawContext,
    controller: &runtime::Controller,
    st: &State,
    settings: &Settings,
    origin: [f32; 2],
    screen: [f32; 2],
) {
    let map_stats = controller.maps.stats();
    let tex_stats = textures::stats();
    let smp_stats = st.sampler.stats();

    let mib = 1024.0 * 1024.0;
    let ram_limit_bytes = if map_stats.ram_limit_bytes > 0 {
        map_stats.ram_limit_bytes
    } else {
        usize::from(settings.cache_ram_mib.clamp(16, 512)) * 1024 * 1024
    };
    let ram_hot_bytes = map_stats.ram_bytes;
    let ram_read_bytes = map_stats.read_cache_bytes;
    let ram_pending_bytes = map_stats.pending_bytes;
    let ram_total_bytes = ram_hot_bytes
        .saturating_add(ram_read_bytes)
        .saturating_add(ram_pending_bytes);
    let ram_used_mib = ram_total_bytes as f64 / mib;
    let ram_limit_mib = ram_limit_bytes as f64 / mib;
    let overview_mib = map_stats.overview_bytes as f64 / mib;

    const RAM_COLOR_HOT: u32 = 0xff4fc3f7;
    const RAM_COLOR_READ: u32 = 0xff66bb6a;
    const RAM_COLOR_PENDING: u32 = 0xffffb74d;
    let ram_legend = [
        (
            RAM_COLOR_HOT,
            format!(
                "{} {:.1}",
                tr("Tiles", "Тайлы", "Tuiles", "Celdas", "Kacheln"),
                ram_hot_bytes as f64 / mib,
            ),
        ),
        (
            RAM_COLOR_READ,
            format!(
                "{} {:.1}",
                tr("Disk", "Диск", "Disque", "Disco", "Disk"),
                ram_read_bytes as f64 / mib,
            ),
        ),
        (
            RAM_COLOR_PENDING,
            format!(
                "{} {:.1}",
                tr("Buf", "Буф", "Tampon", "Búf", "Puf"),
                ram_pending_bytes as f64 / mib,
            ),
        ),
    ];

    let vram_used_mib = tex_stats.vram_used_bytes as f64 / mib;
    let vram_limit_mib = tex_stats.vram_limit_bytes.max(1) as f64 / mib;
    let vram_ratio = (tex_stats.vram_used_bytes as f32 / tex_stats.vram_limit_bytes.max(1) as f32)
        .clamp(0.0, 1.0);

    let title = tr(
        "Map Performance",
        "Производительность карты",
        "Performances de la carte",
        "Rendimiento del mapa",
        "Kartenleistung",
    );
    let ram_line = format!(
        "{}: {:.1}/{:.0} MiB (+{:.1} mip)",
        tr("RAM", "ОЗУ", "RAM", "RAM", "RAM"),
        ram_used_mib,
        ram_limit_mib,
        overview_mib,
    );
    let vram_line = format!(
        "{}: {:.2}/{:.2} MiB ({}/{} pg, {}/{} px)",
        tr("VRAM", "Видеопамять", "VRAM", "VRAM", "VRAM"),
        vram_used_mib,
        vram_limit_mib,
        tex_stats.atlas_pages,
        tex_stats.atlas_max_pages,
        tex_stats.half_page_rows_used,
        tex_stats.half_page_rows_max,
    );
    let perf_line = format!(
        "FPS: {:.0} ({:.1} ms)  {}: {:.2} ms",
        st.perf_fps.clamp(0.0, 9999.0),
        st.perf_frame_ms,
        tr("Mod", "Мод", "Mod", "Mod", "Mod"),
        st.perf_update_ms,
    );
    let worker_line = format!(
        "{}: {:.2} ms  {}: {:.2} ms  R:{} U:{}",
        tr("Step", "Шаг", "Étape", "Paso", "Schritt"),
        map_stats.last_step_us as f64 / 1000.0,
        tr("Atlas", "Атлас", "Atlas", "Atlas", "Atlas"),
        map_stats.last_atlas_us as f64 / 1000.0,
        map_stats.atlas_rebuilds,
        tex_stats.page_uploads,
    );
    let terrain_line = format!(
        "{}: {} (draw {})  LOD: {}  Q: {}",
        tr("Chunks", "Чанки", "Chunks", "Chunks", "Chunks"),
        map_stats.detailed_tiles,
        tex_stats.atlas_chunks + tex_stats.atlas_coarse,
        map_stats.lod_tiles,
        smp_stats.pending_chunks + map_stats.dirty_overviews,
    );

    let all_lines = [
        title,
        ram_line.as_str(),
        vram_line.as_str(),
        perf_line.as_str(),
        worker_line.as_str(),
        terrain_line.as_str(),
    ];
    let legend_count = if map_stats.persistent_backing { 3 } else { 1 };
    let ram_legend_slice = &ram_legend[..legend_count];
    let legend_w: f32 = ram_legend_slice
        .iter()
        .enumerate()
        .map(|(idx, (_, label))| {
            let gap = if idx == 0 { 0.0 } else { 7.0 };
            gap + 5.0 + 3.0 + draw.text_width(label)
        })
        .sum();
    let max_text_w = all_lines
        .iter()
        .map(|line| draw.text_width(line))
        .fold(168.0_f32.max(legend_w), f32::max);
    let pad = 6.0;
    let pw = (max_text_w + pad * 2.0).min((screen[0] - 12.0).max(120.0));
    let ph = 97.0;
    let px = origin[0].clamp(4.0, (screen[0] - pw - 4.0).max(4.0));
    let py = origin[1].clamp(4.0, (screen[1] - ph - 4.0).max(4.0));

    // Dark translucent background + subtle 1px border.
    draw.fill([px, py, pw, ph], 0xc810141a);
    draw.fill([px, py, pw, 1.0], 0x90586c80);
    draw.fill([px, py + ph - 1.0, pw, 1.0], 0x90586c80);
    draw.fill([px, py, 1.0, ph], 0x90586c80);
    draw.fill([px + pw - 1.0, py, 1.0, ph], 0x90586c80);

    let bar_w = (pw - pad * 2.0).max(20.0);
    let mut y = py + 5.0;
    draw.text(title, [px + pad, y], 0xff9cd3ff, true);
    y += 11.0;

    draw.text(
        &fit_text(&ram_line, bar_w, |s| draw.text_width(s)),
        [px + pad, y],
        0xffe8edf2,
        true,
    );
    y += 9.5;
    draw.fill([px + pad, y, bar_w, 4.0], 0xff252c36);
    let ram_segs = ram_bar_segments(
        bar_w,
        ram_limit_bytes,
        [ram_hot_bytes, ram_read_bytes, ram_pending_bytes],
    );
    for ((offset, width), (color, _)) in ram_segs.into_iter().zip(&ram_legend) {
        if width > 0.0 {
            draw.fill([px + pad + offset, y, width, 4.0], *color);
        }
    }
    y += 5.5;
    let mut lx = px + pad;
    let max_lx = px + pad + bar_w;
    for (idx, (color, label)) in ram_legend_slice.iter().enumerate() {
        if idx > 0 {
            lx += 7.0;
        }
        let item_w = 5.0 + 3.0 + draw.text_width(label);
        if lx + item_w > max_lx + 1.0 {
            break;
        }
        draw.fill([lx, y + 1.5, 5.0, 5.0], *color);
        draw.text(label, [lx + 8.0, y], 0xffcfd9e3, true);
        lx += item_w;
    }
    y += 10.5;

    draw.text(
        &fit_text(&vram_line, bar_w, |s| draw.text_width(s)),
        [px + pad, y],
        0xffe8edf2,
        true,
    );
    y += 9.5;
    draw.fill([px + pad, y, bar_w, 3.0], 0xff252c36);
    draw.fill(
        [px + pad, y, (bar_w * vram_ratio).max(1.0), 3.0],
        budget_bar_color(vram_ratio),
    );
    y += 6.5;

    for (line, color) in [
        (&perf_line, 0xffd7e5f2),
        (&worker_line, 0xffc0cedc),
        (&terrain_line, 0xffc0cedc),
    ] {
        draw.text(
            &fit_text(line, bar_w, |s| draw.text_width(s)),
            [px + pad, y],
            color,
            true,
        );
        y += 10.5;
    }
}

// ---------------------------------------------------------------------------
// Waypoints screen, name form, context menu, info modal, share dialog
// ---------------------------------------------------------------------------

fn draw_waypoints_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    controller: &runtime::Controller,
    st: &State,
    mouse: [f32; 2],
) {
    let [width, height] = draw.size();
    draw.draw_menu_background([0.0, 0.0, width, height], true);
    let list_top = 30.0;
    let list_bottom = (height - 48.0).max(list_top + 40.0);
    draw.tiled_sprite(
        "gui/inworld_menu_list_background",
        [0.0, list_top, width, list_bottom - list_top],
        32.0,
        u32::MAX,
    );
    draw.tiled_sprite(
        "gui/inworld_header_separator",
        [0.0, list_top - 2.0, width, 2.0],
        32.0,
        u32::MAX,
    );
    draw.tiled_sprite(
        "gui/inworld_footer_separator",
        [0.0, list_bottom, width, 2.0],
        32.0,
        u32::MAX,
    );
    draw.text(
        tr(
            "Waypoints",
            "Вейпоинты",
            "Repères",
            "Marcadores",
            "Wegpunkte",
        ),
        [12.0, 8.0],
        0xffffffff,
        true,
    );
    draw_button(
        draw,
        ButtonIcon::Add,
        [width - 260.0, 6.0, 120.0, 18.0],
        tr(
            "Create here",
            "Создать здесь",
            "Créer ici",
            "Crear aquí",
            "Hier erstellen",
        ),
        mouse,
        true,
    );
    draw_button(
        draw,
        ButtonIcon::Back,
        [width - 132.0, 6.0, 120.0, 18.0],
        tr("Back", "Назад", "Retour", "Volver", "Zurück"),
        mouse,
        true,
    );
    if st.waypoints.is_empty() {
        draw.text(
            tr(
                "No waypoints yet. Right-click the map or choose “Create here”.",
                "Вейпоинтов пока нет. ПКМ на карте или «Создать здесь».",
                "Aucun repère. Clic droit sur la carte ou « Créer ici ».",
                "Sin marcadores. Clic derecho o «Crear aquí».",
                "Keine Wegpunkte. Rechtsklick oder „Hier erstellen“.",
            ),
            [16.0, 50.0],
            INFO_MUTED,
            true,
        );
    }
    let visible = waypoint_visible_rows(height);
    let start = st
        .waypoint_scroll
        .offset(st.waypoints.len().saturating_sub(visible));
    for (i, wp) in st.waypoints.iter().enumerate().skip(start).take(visible) {
        let row = waypoint_row_rect(width, i - start);
        let selected = st.waypoint_selected == Some(i);
        vanilla_list_row(draw, row, selected, inside(mouse, row));
        let letter_x = row[0] + 6.0;
        let letter = st.waypoint_labels.get(i).map(String::as_str).unwrap_or("?");
        if wp.icon == WaypointIcon::Skull {
            draw_skull_icon(draw, [letter_x + 4.0, row[1] + 7.0], 8.0);
        } else {
            draw.text(
                letter,
                [letter_x, row[1] + 3.0],
                0xff00_0000 | (wp.color & 0x00ff_ffff),
                true,
            );
        }
        let name_x = letter_x + draw.text_width(letter).max(6.0) + 6.0;
        draw.text(&wp.name, [name_x, row[1] + 3.0], 0xffffffff, true);
        let biome_x = name_x + draw.text_width(&wp.name) + 7.0;
        draw_biome_icon(draw, wp.biome.as_deref(), [biome_x, row[1] + 3.0]);
        if let Some(biome) = wp.biome.as_deref() {
            let lbl = localized_biome(host, biome);
            draw.text(&lbl, [biome_x + 20.0, row[1] + 3.0], 0xff8fcf86, true);
        }
        let _ = appearance::dimension_icon(draw, wp.dimension, [row[0] + 6.0, row[1] + 22.0]);
        let mut place = format!("{}  {} {} {}", wp.dimension.label(), wp.x, wp.y, wp.z);
        if wp.temporary {
            place.push_str("  · ");
            place.push_str(tr(
                "Temporary",
                "Временный",
                "Temporaire",
                "Temporal",
                "Temporär",
            ));
        }
        draw.text(&place, [row[0] + 26.0, row[1] + 25.0], INFO_MUTED, true);
        let toggle = waypoint_3d_rect(row);
        button_background(draw, toggle, true, wp.show_3d || inside(mouse, toggle));
        paint_icon(
            draw,
            ButtonIcon::Toggle,
            [toggle[0] + 2.0, toggle[1] + 4.0],
            wp.show_3d,
        );
        draw.text(
            "3D",
            [toggle[0] + 13.0, toggle[1] + 5.0],
            if wp.show_3d { 0xffffffff } else { 0xffa0a0a0 },
            true,
        );
    }
    let has_sel = st.waypoint_selected.is_some();
    let [edit, delete, show, share] = waypoint_actions(width, height);
    draw_button(
        draw,
        ButtonIcon::Edit,
        edit,
        tr("Edit", "Изменить", "Modifier", "Editar", "Bearbeiten"),
        mouse,
        has_sel,
    );
    draw_button(
        draw,
        ButtonIcon::Delete,
        delete,
        tr("Delete", "Удалить", "Supprimer", "Eliminar", "Löschen"),
        mouse,
        has_sel,
    );
    draw_button(
        draw,
        ButtonIcon::Move,
        show,
        tr(
            "Show on map",
            "Показать на карте",
            "Voir sur la carte",
            "Ver en el mapa",
            "Auf Karte zeigen",
        ),
        mouse,
        has_sel,
    );
    draw_button(
        draw,
        ButtonIcon::Copy,
        share,
        tr(
            "Share…",
            "Поделиться…",
            "Partager…",
            "Compartir…",
            "Teilen…",
        ),
        mouse,
        has_sel,
    );
    draw_notice(draw, controller, st);
}

fn draw_name_panel(draw: &mut dyn DrawContext, form: &NameForm, mouse: [f32; 2]) {
    let [width, height] = draw.size();
    vanilla_modal_backdrop(draw);
    let rect = name_form_rect(width, height);
    vanilla_popup(draw, rect);
    let title = if form.rename.is_some() {
        tr(
            "Edit waypoint",
            "Изменить вейпоинт",
            "Modifier le repère",
            "Editar marcador",
            "Wegpunkt bearbeiten",
        )
    } else if form.temporary {
        tr(
            "Temporary waypoint name",
            "Название временного вейпоинта",
            "Nom du repère temporaire",
            "Nombre del marcador temporal",
            "Name des temporären Wegpunkts",
        )
    } else {
        tr(
            "Waypoint name",
            "Название вейпоинта",
            "Nom du repère",
            "Nombre del marcador",
            "Wegpunktname",
        )
    };
    draw.text(title, [rect[0] + 10.0, rect[1] + 8.0], 0xffffffff, true);
    let field = [rect[0] + 10.0, rect[1] + 26.0, rect[2] - 20.0, 18.0];
    vanilla_text_field(draw, field, true);
    draw.text(
        &format!("{}_", form.text),
        [field[0] + 4.0, field[1] + 5.0],
        0xffffffff,
        true,
    );
    draw.text(
        tr("Colour", "Цвет", "Couleur", "Color", "Farbe"),
        [rect[0] + 10.0, rect[1] + 49.0],
        INFO_MUTED,
        true,
    );
    for (i, &color) in runtime::WAYPOINT_COLORS.iter().enumerate() {
        let sw = color_swatch_rect(rect, i);
        button_background(draw, sw, true, form.color == color || inside(mouse, sw));
        draw.fill(
            [sw[0] + 4.0, sw[1] + 4.0, sw[2] - 8.0, sw[3] - 8.0],
            0xff00_0000 | (color & 0x00ff_ffff),
        );
    }
    let (save, cancel) = name_form_buttons(rect);
    draw_button(
        draw,
        ButtonIcon::Save,
        save,
        tr("Save", "Сохранить", "Enregistrer", "Guardar", "Speichern"),
        mouse,
        true,
    );
    draw_button(
        draw,
        ButtonIcon::Cancel,
        cancel,
        tr("Cancel", "Отмена", "Annuler", "Cancelar", "Abbrechen"),
        mouse,
        true,
    );
    draw.text(
        tr(
            "Enter — save, Esc — cancel",
            "Enter — сохранить, Esc — отмена",
            "Entrée — enregistrer, Échap — annuler",
            "Intro — guardar, Esc — cancelar",
            "Eingabe — speichern, Esc — abbrechen",
        ),
        [rect[0] + 10.0, rect[1] + 86.0],
        INFO_MUTED,
        true,
    );
}

fn draw_context_menu(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    menu: Menu,
    waypoints: &[Waypoint],
    mouse: [f32; 2],
    preview: bool,
) {
    let items = menu_items(menu, preview);
    let (wp_header, coords_line) = menu_header(menu, waypoints);
    let (rect, rows, header_h) = menu_layout(host, draw.size(), menu, &items, waypoints);
    vanilla_popup(draw, rect);
    let max_header_w = (rect[2] - 16.0).max(20.0);
    if let Some((name, color, icon)) = wp_header {
        if icon == WaypointIcon::Skull {
            draw_skull_icon(draw, [rect[0] + 12.0, rect[1] + 10.0], 8.0);
        } else {
            draw.fill([rect[0] + 8.0, rect[1] + 6.0, 8.0, 8.0], 0xff101010);
            draw.fill(
                [rect[0] + 9.0, rect[1] + 7.0, 6.0, 6.0],
                0xff00_0000 | (color & 0x00ff_ffff),
            );
        }
        let fitted_name = fit_text(name, (max_header_w - 14.0).max(16.0), |s| {
            draw.text_width(s)
        });
        draw.text(
            &fitted_name,
            [rect[0] + 20.0, rect[1] + 6.0],
            0xffffffff,
            true,
        );
        let fitted_coords = fit_text(&coords_line, max_header_w, |s| draw.text_width(s));
        draw.text(
            &fitted_coords,
            [rect[0] + 8.0, rect[1] + 18.0],
            INFO_MUTED,
            true,
        );
    } else {
        let fitted_coords = fit_text(&coords_line, max_header_w, |s| draw.text_width(s));
        draw.text(
            &fitted_coords,
            [rect[0] + 8.0, rect[1] + 6.0],
            0xffffffff,
            true,
        );
    }
    draw.fill(
        [
            rect[0] + MENU_PAD,
            rect[1] + header_h,
            rect[2] - MENU_PAD * 2.0,
            1.0,
        ],
        0x55ffffff,
    );
    for ((label, action), row) in items.iter().zip(rows) {
        button_background(draw, row, true, inside(mouse, row));
        paint_icon(
            draw,
            action_icon(*action),
            [row[0] + 5.0, row[1] + 3.0],
            true,
        );
        let text = fit_text(label, (row[2] - 24.0).max(0.0), |s| draw.text_width(s));
        draw.text(&text, [row[0] + 19.0, row[1] + 4.0], 0xffffffff, true);
    }
}

fn draw_info_modal(draw: &mut dyn DrawContext, info: Menu, _scroll: &ListScroll, mouse: [f32; 2]) {
    let [sw, sh] = draw.size();
    vanilla_modal_backdrop(draw);
    let rect = info_rect(sw, sh);
    let [x, y, w, h] = rect;
    vanilla_popup(draw, rect);
    draw.fill([x + 6.0, y + INFO_HEADER - 7.0, w - 12.0, 1.0], 0x50ffffff);
    paint_icon(draw, ButtonIcon::Info, [x + 9.0, y + 9.0], true);
    draw.text(
        tr(
            "Chunk and region information",
            "Информация о чанке и регионе",
            "Informations sur le chunk et la région",
            "Información del chunk y la región",
            "Chunk- und Regionsinformationen",
        ),
        [x + 24.0, y + 10.0],
        INFO_TEXT,
        true,
    );
    let (chunk, region) = chunk_region(info.block);
    let lines = [
        format!("Block: {} {}", info.block[0], info.block[1]),
        format!("Chunk: {} {}", chunk[0], chunk[1]),
        format!("Region: r.{}.{}.mca", region[0], region[1]),
        format!("Dimension: {}", info.dimension.label()),
    ];
    let body_y = y + INFO_HEADER;
    draw.fill(
        [
            x + 12.0,
            body_y,
            w - 24.0,
            lines.len() as f32 * INFO_ROW + 8.0,
        ],
        0x60000000,
    );
    draw.fill(
        [x + 12.0, body_y, 2.0, lines.len() as f32 * INFO_ROW + 8.0],
        CHUNK_ACCENT,
    );
    for (i, line) in lines.iter().enumerate() {
        draw.text(
            line,
            [x + 22.0, body_y + 4.0 + i as f32 * INFO_ROW],
            INFO_TEXT,
            true,
        );
    }
    draw.fill([x + 6.0, y + h - INFO_FOOTER, w - 12.0, 1.0], 0x50ffffff);
    draw_button(
        draw,
        ButtonIcon::Cancel,
        info_close(rect),
        tr("Close", "Закрыть", "Fermer", "Cerrar", "Schließen"),
        mouse,
        true,
    );
}

fn draw_notice(draw: &mut dyn DrawContext, controller: &runtime::Controller, st: &State) {
    let [width, height] = draw.size();
    if let Some(error) = controller.maps.status() {
        let text = format!(
            "{}: {error}",
            tr(
                "Map cache",
                "Кеш карты",
                "Cache carte",
                "Caché",
                "Karten-Cache"
            )
        );
        draw.fill([0.0, height - 20.0, width, 20.0], 0xc8280808);
        draw.fill([0.0, height - 20.0, width, 1.0], 0xffff5555);
        draw.text(&text, [6.0, height - 15.0], 0xffffd24a, true);
    }
    let Some((text, since)) = st.notice.as_ref() else {
        return;
    };
    if since.elapsed() > Duration::from_secs(2) {
        return;
    }
    let tw = draw.text_width(text);
    let x = (width - tw) * 0.5;
    let y = height - 38.0;
    vanilla_tooltip_box(draw, [x, y, tw, 9.0]);
    draw.text(text, [x, y], 0xffffd24a, true);
}

/// The dimension and coordinates of a point about to be shared.
fn share_place(point: &SharedWaypoint) -> String {
    let height = point.y.map_or_else(|| "~".to_owned(), |y| y.to_string());
    format!(
        "{}  X {}  Y {height}  Z {}",
        point.dimension.label(),
        point.x,
        point.z
    )
}

fn draw_share(draw: &mut dyn DrawContext, dialog: &ShareDialog, mouse: [f32; 2]) {
    vanilla_modal_backdrop(draw);
    let panel = ShareDialog::panel(draw.size());
    vanilla_popup(draw, panel);
    // What is shared, as the recipient will see it: not the encoded message.
    let point = &dialog.point;
    let [x, y] = [panel[0] + 10.0, panel[1] + 9.0];
    draw.fill([x, y, 8.0, 8.0], 0xff101010);
    draw.fill(
        [x + 1.0, y + 1.0, 6.0, 6.0],
        0xff00_0000 | (point.color & 0x00ff_ffff),
    );
    let width = (panel[2] - 20.0).max(1.0);
    let name = fit_text(&point.name, (width - 12.0).max(1.0), |s| draw.text_width(s));
    draw.text(&name, [x + 12.0, y], 0xffc8c8c8, true);
    let place = fit_text(&share_place(point), width, |s| draw.text_width(s));
    draw.text(&place, [x, y + 12.0], INFO_MUTED, true);
    // In bold directly above the choice of recipients it belongs to.
    let title = tr(
        "Send to…",
        "Кому отправить…",
        "Envoyer à…",
        "Enviar a…",
        "Senden an…",
    );
    draw.text(&format!("§l{title}"), [x, y + 30.0], 0xffffffff, true);
    draw_button(
        draw,
        ButtonIcon::Copy,
        ShareDialog::all(panel),
        tr(
            "All players",
            "Всем игрокам",
            "Tous les joueurs",
            "Todos los jugadores",
            "Alle Spieler",
        ),
        mouse,
        true,
    );
    let rows = ShareDialog::visible_rows(panel);
    let start = dialog
        .scroll
        .offset(dialog.players.len().saturating_sub(rows));
    for (r, name) in dialog.players.iter().skip(start).take(rows).enumerate() {
        draw_button(
            draw,
            ButtonIcon::Copy,
            ShareDialog::player(panel, r),
            name,
            mouse,
            true,
        );
    }
    if rows > 0 && dialog.players.len() > rows {
        let th = rows as f32 * 20.0 - 2.0;
        let top = panel[1] + ShareDialog::LIST_TOP;
        let bar = ListScrollbar::new(top, th, rows, dialog.players.len(), start);
        vanilla_scrollbar(
            draw,
            [panel[0] + panel[2] - 8.0, top, 6.0, th],
            bar.thumb_top,
            bar.thumb_height,
        );
    }
    draw_button(
        draw,
        ButtonIcon::Cancel,
        ShareDialog::cancel(panel),
        tr("Cancel", "Отмена", "Annuler", "Cancelar", "Abbrechen"),
        mouse,
        true,
    );
}

// ---------------------------------------------------------------------------
// Cache manager & offline preview
// ---------------------------------------------------------------------------

fn draw_cache_catalog(draw: &mut dyn DrawContext, st: &State, mouse: [f32; 2], in_world: bool) {
    let [width, height] = draw.size();
    draw.draw_menu_background([0.0, 0.0, width, height], in_world);
    let list_top = 36.0;
    let list_bottom = (height - 78.0).max(list_top + 48.0);
    let list_bg = if in_world {
        "gui/inworld_menu_list_background"
    } else {
        "gui/menu_list_background"
    };
    let sep_h = if in_world {
        "gui/inworld_header_separator"
    } else {
        "gui/header_separator"
    };
    let sep_f = if in_world {
        "gui/inworld_footer_separator"
    } else {
        "gui/footer_separator"
    };
    draw.tiled_sprite(
        list_bg,
        [0.0, list_top, width, list_bottom - list_top],
        32.0,
        u32::MAX,
    );
    draw.tiled_sprite(sep_h, [0.0, list_top - 2.0, width, 2.0], 32.0, u32::MAX);
    draw.tiled_sprite(sep_f, [0.0, list_bottom, width, 2.0], 32.0, u32::MAX);

    let Some(snapshot) = &st.caches.displayed else {
        draw.text(
            tr(
                "Loading…",
                "Загрузка…",
                "Chargement…",
                "Cargando…",
                "Laden…",
            ),
            [12.0, 46.0],
            INFO_MUTED,
            true,
        );
        return;
    };
    draw.text(
        tr(
            "Saved maps",
            "Сохранённые карты",
            "Cartes enregistrées",
            "Mapas guardados",
            "Gespeicherte Karten",
        ),
        [12.0, 14.0],
        0xffffffff,
        true,
    );
    let busy = snapshot.loading || st.caches.operation.is_some();
    draw_button(
        draw,
        ButtonIcon::Refresh,
        [width - 92.0, 10.0, 80.0, 18.0],
        tr(
            "Refresh",
            "Обновить",
            "Actualiser",
            "Actualizar",
            "Aktualisieren",
        ),
        mouse,
        !busy,
    );
    let rows = cache_rows(height);
    let start = st
        .caches
        .scroll
        .offset(snapshot.entries.len().saturating_sub(rows));
    draw_button(
        draw,
        ButtonIcon::Previous,
        cache_page_button(width, false),
        "",
        mouse,
        start > 0,
    );
    draw_button(
        draw,
        ButtonIcon::Next,
        cache_page_button(width, true),
        "",
        mouse,
        start + rows < snapshot.entries.len(),
    );

    let track = cache_scrollbar(width, height);
    let bar = ListScrollbar::new(track[1], track[3], rows, snapshot.entries.len(), start);
    vanilla_scrollbar(draw, track, bar.thumb_top, bar.thumb_height);

    for (i, entry) in snapshot.entries.iter().skip(start).take(rows).enumerate() {
        let row = cache_row(width, i);
        let selected = st.caches.selected.as_ref() == Some(&entry.file);
        vanilla_list_row(draw, row, selected, inside(mouse, row));
        let icon_rect = [row[0] + 6.0, row[1] + 6.0, 32.0, 32.0];
        if let Some(handle) = textures::thumbnail_handle(&entry.file) {
            handle.draw(
                draw,
                [0.0, 0.0, handle.width as f32, handle.height as f32],
                icon_rect,
            );
        } else {
            draw.fill(icon_rect, 0xff506846);
            draw.fill([icon_rect[0], icon_rect[1], icon_rect[2], 1.0], 0xff808080);
            draw.fill(
                [
                    icon_rect[0],
                    icon_rect[1] + icon_rect[3] - 1.0,
                    icon_rect[2],
                    1.0,
                ],
                0xff808080,
            );
            draw.fill([icon_rect[0], icon_rect[1], 1.0, icon_rect[3]], 0xff808080);
            draw.fill(
                [
                    icon_rect[0] + icon_rect[2] - 1.0,
                    icon_rect[1],
                    1.0,
                    icon_rect[3],
                ],
                0xff808080,
            );
            draw.text(
                if entry
                    .world
                    .as_ref()
                    .is_some_and(|w| w.starts_with("server:"))
                {
                    tr("S", "С", "S", "S", "S")
                } else {
                    tr("W", "М", "M", "M", "W")
                },
                [row[0] + 18.0, row[1] + 18.0],
                0xffffffff,
                true,
            );
        }
        let title = fit_text(&entry.name, row[2] - 52.0, |s| draw.text_width(s));
        draw.text(&title, [row[0] + 44.0, row[1] + 4.0], 0xffffffff, true);
        let detail = fit_text(
            &format!(
                "{:.2} MiB · {}",
                entry.bytes as f64 / 1_048_576.0,
                entry.file
            ),
            row[2] - 52.0,
            |s| draw.text_width(s),
        );
        draw.text(&detail, [row[0] + 44.0, row[1] + 17.0], INFO_MUTED, false);
        let status_color = if entry.compatibility == Compatibility::Current {
            0xff55ff55
        } else {
            0xffffd24a
        };
        let status_text = match entry.compatibility {
            Compatibility::Current => tr("Current", "Актуален", "À jour", "Actual", "Aktuell"),
            Compatibility::RebuildImages => tr(
                "Update images",
                "Обновить изображения",
                "Mettre à jour",
                "Actualizar",
                "Aktualisieren",
            ),
            _ => tr(
                "Unsupported",
                "Не поддерживается",
                "Non pris en charge",
                "No compatible",
                "Nicht unterstützt",
            ),
        };
        draw.text(
            status_text,
            [row[0] + 44.0, row[1] + 30.0],
            status_color,
            false,
        );
    }

    let selected = snapshot
        .entries
        .iter()
        .find(|e| Some(&e.file) == st.caches.selected.as_ref());
    let can_rebuild = selected.is_some_and(|e| {
        e.world.is_some()
            && matches!(
                e.compatibility,
                Compatibility::Current | Compatibility::RebuildImages
            )
    });
    let can_view = can_rebuild
        && in_world
        && selected.is_some_and(|e| e.world.as_deref() != Some(st.world.as_str()));
    // The cache of the world being played can be deleted too: the cache
    // worker lets its lease go and starts the file anew.
    let can_delete = !busy && selected.is_some_and(|e| e.deletion.is_some());
    draw_button(
        draw,
        ButtonIcon::Refresh,
        cache_footer(width, height, 0),
        if st.caches.confirm.is_some() {
            tr(
                "Confirm",
                "Подтвердить",
                "Confirmer",
                "Confirmar",
                "Bestätigen",
            )
        } else {
            tr(
                "Rebuild",
                "Перестроить",
                "Reconstruire",
                "Reconstruir",
                "Neu aufbauen",
            )
        },
        mouse,
        can_rebuild && !busy,
    );
    draw_button(
        draw,
        ButtonIcon::View,
        cache_footer(width, height, 1),
        tr("View", "Просмотр", "Voir", "Ver", "Ansehen"),
        mouse,
        can_view && !busy,
    );
    draw_button(
        draw,
        ButtonIcon::Delete,
        cache_footer(width, height, 2),
        if st.caches.confirm_delete.is_some() {
            tr(
                "Confirm",
                "Подтвердить",
                "Confirmer",
                "Confirmar",
                "Bestätigen",
            )
        } else {
            tr("Delete", "Удалить", "Supprimer", "Eliminar", "Löschen")
        },
        mouse,
        can_delete,
    );
    draw_button(
        draw,
        ButtonIcon::Back,
        cache_footer(width, height, 3),
        tr("Back", "Назад", "Retour", "Atrás", "Zurück"),
        mouse,
        true,
    );

    if let Some(msg) = st.caches.message.as_deref() {
        draw.text(
            &fit_text(msg, width - 24.0, |s| draw.text_width(s)),
            [12.0, height - 29.0],
            0xffffd24a,
            true,
        );
    }
    let count = format!(
        "{}: {}–{} / {}",
        tr(
            "Saved maps",
            "Сохранённые карты",
            "Cartes enregistrées",
            "Mapas guardados",
            "Gespeicherte Karten",
        ),
        if snapshot.entries.is_empty() {
            0
        } else {
            start + 1
        },
        (start + rows).min(snapshot.entries.len()),
        snapshot.entries.len()
    );
    draw.text(&count, [12.0, height - 15.0], INFO_MUTED, true);
}

fn draw_preview_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    preview: &mut CachePreview,
    mouse: [f32; 2],
) {
    let [sw, sh] = draw.size();
    draw.fill([0.0, 0.0, sw, sh], 0xff181b20);
    let rect = map_rect(sw, sh);
    let view = large_view(0, preview.dimension, preview.layer(), &preview.camera, rect);
    if let Some(atlas) = textures::uploaded_atlas()
        .filter(|a| a.matches_scope(0, preview.dimension, preview.layer()))
        .or_else(|| preview.atlas.clone())
    {
        draw_map_scene(draw, &atlas, &view, rect);
    }
    if let Some(pos) = preview.position {
        let converted = runtime::portal_coordinates(
            pos.dimension,
            preview.dimension,
            [
                f64::from(pos.block[0]),
                f64::from(pos.block[1]),
                f64::from(pos.block[2]),
            ],
        )
        .map_or([f64::from(pos.block[0]), f64::from(pos.block[2])], |c| {
            [c[0] as f64, c[2] as f64]
        });
        let sp = view.screen_at(converted);
        let rad = (f64::from(pos.yaw.unwrap_or(0)) + 180.0).to_radians();
        draw_classic_arrow(
            draw,
            [sp[0] as f32, sp[1] as f32],
            [rad.sin() as f32, -rad.cos() as f32],
            0xffb0b0b0,
        );
    }
    draw_map_waypoints(
        draw,
        &mut preview.hover,
        &preview.waypoints,
        &preview.labels,
        preview.dimension,
        &view,
        rect,
        mouse,
        preview.menu.is_none() && preview.info.is_none() && preview.form.is_none(),
    );
    draw_button(
        draw,
        ButtonIcon::Back,
        [8.0, 8.0, 74.0, 18.0],
        tr("Back", "Назад", "Retour", "Atrás", "Zurück"),
        mouse,
        true,
    );
    draw_button(
        draw,
        ButtonIcon::Move,
        [(sw - 154.0).max(8.0), 36.0, 146.0, 18.0],
        tr(
            "Move view to…",
            "Перейти к…",
            "Aller à…",
            "Ir a…",
            "Gehe zu…",
        ),
        mouse,
        true,
    );
    let footer = [0.0, sh - 24.0, sw, 24.0];
    draw.draw_menu_background(footer, true);
    draw.tiled_sprite(
        "gui/inworld_footer_separator",
        [0.0, footer[1], sw, 2.0],
        32.0,
        u32::MAX,
    );
    let zoom_text = format_zoom(preview.camera.zoom);
    let zoom_w = draw.text_width(&zoom_text);
    let text = preview.error.as_deref().unwrap_or(&preview.name);
    draw.text(
        &fit_text(text, (sw - zoom_w - 24.0).max(20.0), |s| draw.text_width(s)),
        [6.0, footer[1] + 7.0],
        0xffffffff,
        true,
    );
    draw.text(
        &zoom_text,
        [(sw - zoom_w - 6.0).round(), footer[1] + 7.0],
        0xffa8d4ff,
        true,
    );
    if let Some(menu) = preview.menu {
        draw_context_menu(host, draw, menu, &preview.waypoints, mouse, true);
    }
    if let Some(info) = preview.info {
        draw_info_modal(draw, info, &preview.info_scroll, mouse);
    }
    if let Some(PreviewForm::Coordinates { text, invalid }) = &preview.form {
        vanilla_modal_backdrop(draw);
        let form = name_form_rect(sw, sh);
        vanilla_popup(draw, form);
        let field = [form[0] + 10.0, form[1] + 30.0, form[2] - 20.0, 18.0];
        vanilla_text_field(draw, field, true);
        draw.text(
            &format!("{text}_"),
            [field[0] + 4.0, field[1] + 4.0],
            0xffffffff,
            true,
        );
        draw.text(
            if *invalid {
                tr(
                    "Enter valid X Z",
                    "Введите допустимые X Z",
                    "X Z valides",
                    "X Z válidas",
                    "Gültige X Z",
                )
            } else {
                tr(
                    "Enter X and Z, e.g. -120 64",
                    "Введите X и Z, напр. -120 64",
                    "X et Z, ex. -120 64",
                    "X y Z, ej. -120 64",
                    "X und Z, z. B. -120 64",
                )
            },
            [form[0] + 10.0, form[1] + 54.0],
            if *invalid { 0xffff5555 } else { INFO_MUTED },
            true,
        );
    }
}

// ---------------------------------------------------------------------------
// Input action handlers
// ---------------------------------------------------------------------------

fn handle_menu_click(
    host: &dyn ClientHost,
    controller: &runtime::Controller,
    st: &mut State,
    menu: Menu,
    mouse: [f32; 2],
    size: [f32; 2],
) {
    let items = menu_items(menu, false);
    let (_, rows, _) = menu_layout(host, size, menu, &items, &st.waypoints);
    for ((_, action), row) in items.iter().zip(rows) {
        if !inside(mouse, row) {
            continue;
        }
        st.menu = None;
        let action = *action;
        match action {
            MenuAction::Information => {
                st.info = Some(menu);
                st.info_scroll = ListScroll::default();
            }
            MenuAction::Copy => {
                st.pending_clipboard = Some(format!(
                    "{} {} {}",
                    menu.block[0],
                    menu.height.unwrap_or(64),
                    menu.block[1]
                ));
                st.notice = Some((
                    tr(
                        "Coordinates copied",
                        "Координаты скопированы",
                        "Coordonnées copiées",
                        "Coordenadas copiadas",
                        "Koordinaten kopiert",
                    )
                    .into(),
                    Instant::now(),
                ));
            }
            MenuAction::Share => {
                st.share = Some(ShareDialog {
                    point: shared_point(&menu, &st.waypoints),
                    players: sharing::recipients(host),
                    scroll: ListScroll::default(),
                });
            }
            MenuAction::Waypoint | MenuAction::TemporaryWaypoint => {
                st.mode = Mode::Name;
                st.name_form = Some(NameForm {
                    text: String::new(),
                    color: runtime::WAYPOINT_COLORS[0],
                    background: Mode::Map,
                    dimension: menu.dimension,
                    x: menu.block[0],
                    y: menu.height.unwrap_or(64),
                    z: menu.block[1],
                    biome: None,
                    rename: None,
                    temporary: matches!(action, MenuAction::TemporaryWaypoint),
                });
                runtime::set_text_input(true);
            }
            MenuAction::Edit => {
                if let Some([wx, wz]) = menu.waypoint
                    && let Some(dim) = menu.waypoint_dimension
                    && let Some(wp) = st
                        .waypoints
                        .iter()
                        .find(|w| w.dimension == dim && w.x == wx && w.z == wz)
                {
                    st.mode = Mode::Name;
                    st.name_form = Some(NameForm {
                        text: wp.name.clone(),
                        color: wp.color,
                        background: Mode::Map,
                        dimension: wp.dimension,
                        x: wp.x,
                        y: wp.y,
                        z: wp.z,
                        biome: wp.biome.clone(),
                        rename: Some((wp.dimension, wp.x, wp.z)),
                        temporary: wp.temporary,
                    });
                    runtime::set_text_input(true);
                }
            }
            MenuAction::Delete => {
                if let Some([wx, wz]) = menu.waypoint
                    && let Some(dim) = menu.waypoint_dimension
                {
                    controller.remove_waypoint(&st.world, dim, wx, wz);
                    reload_waypoints(controller, st);
                }
            }
            MenuAction::Toggle3d => {
                if let Some([wx, wz]) = menu.waypoint
                    && let Some(dim) = menu.waypoint_dimension
                    && let Some(wp) = st
                        .waypoints
                        .iter()
                        .find(|w| w.dimension == dim && w.x == wx && w.z == wz)
                {
                    controller.set_waypoint_3d(&st.world, dim, wx, wz, !wp.show_3d);
                    reload_waypoints(controller, st);
                }
            }
            MenuAction::Teleport => {
                let (tx, ty, tz) = if let Some([wx, wz]) = menu.waypoint
                    && let Some(dim) = menu.waypoint_dimension
                    && let Some(wp) = st
                        .waypoints
                        .iter()
                        .find(|w| w.dimension == dim && w.x == wx && w.z == wz)
                {
                    (f64::from(wp.x) + 0.5, wp.y, f64::from(wp.z) + 0.5)
                } else {
                    (
                        f64::from(menu.block[0]) + 0.5,
                        menu.height
                            .unwrap_or_else(|| st.player_pos[1].floor() as i32),
                        f64::from(menu.block[1]) + 0.5,
                    )
                };
                let cmd = if menu.dimension != st.actual_dimension {
                    format!(
                        "/execute in {} run tp @s {tx:.1} {ty} {tz:.1}",
                        menu.dimension.id()
                    )
                } else {
                    format!("/tp @s {tx:.1} {ty} {tz:.1}")
                };
                st.pending_teleport = Some(cmd);
            }
            MenuAction::MoveView => {}
        }
        return;
    }
    st.menu = None;
}

fn waypoints_press(
    host: &dyn ClientHost,
    controller: &runtime::Controller,
    st: &mut State,
    mouse: [f32; 2],
    [width, height]: [f32; 2],
    button: i32,
) {
    if button != 0 {
        return;
    }
    if inside(mouse, [width - 260.0, 6.0, 120.0, 18.0]) {
        let [x, y, z] = st.player_pos.map(|v| v.floor() as i32);
        let biome = host
            .local_player()
            .and_then(|p| p.level(host))
            .and_then(|l| l.client_biome(host, [x, y, z]));
        st.mode = Mode::Name;
        st.name_form = Some(NameForm {
            text: String::new(),
            color: runtime::WAYPOINT_COLORS[0],
            background: Mode::Waypoints,
            dimension: st.actual_dimension,
            x,
            y,
            z,
            biome,
            rename: None,
            temporary: false,
        });
        runtime::set_text_input(true);
        return;
    }
    if inside(mouse, [width - 132.0, 6.0, 120.0, 18.0]) {
        st.mode = Mode::Map;
        runtime::set_waypoint_background_transparent(false);
        return;
    }
    let visible = waypoint_visible_rows(height);
    let start = st
        .waypoint_scroll
        .offset(st.waypoints.len().saturating_sub(visible));
    for i in start..(start + visible).min(st.waypoints.len()) {
        let row = waypoint_row_rect(width, i - start);
        if inside(mouse, waypoint_3d_rect(row)) {
            let wp = &st.waypoints[i];
            controller.set_waypoint_3d(&st.world, wp.dimension, wp.x, wp.z, !wp.show_3d);
            reload_waypoints(controller, st);
            return;
        }
        if inside(mouse, row) {
            st.waypoint_selected = Some(i);
            return;
        }
    }
    let [edit, delete, show, share] = waypoint_actions(width, height);
    let Some(idx) = st.waypoint_selected else {
        return;
    };
    let Some(wp) = st.waypoints.get(idx).cloned() else {
        return;
    };
    if inside(mouse, edit) {
        st.mode = Mode::Name;
        st.name_form = Some(NameForm {
            text: wp.name,
            color: wp.color,
            background: Mode::Waypoints,
            dimension: wp.dimension,
            x: wp.x,
            y: wp.y,
            z: wp.z,
            biome: wp.biome,
            rename: Some((wp.dimension, wp.x, wp.z)),
            temporary: wp.temporary,
        });
        runtime::set_text_input(true);
    } else if inside(mouse, delete) {
        controller.remove_waypoint(&st.world, wp.dimension, wp.x, wp.z);
        reload_waypoints(controller, st);
        st.waypoint_selected = None;
    } else if inside(mouse, show) {
        controller.choose_dimension(true, wp.dimension);
        st.camera
            .snap([f64::from(wp.x) + 0.5, f64::from(wp.z) + 0.5]);
        st.camera_dimension = wp.dimension;
        st.mode = Mode::Map;
        runtime::set_waypoint_background_transparent(false);
    } else if inside(mouse, share) {
        st.share = Some(ShareDialog {
            point: SharedWaypoint::from_waypoint(&wp),
            players: sharing::recipients(host),
            scroll: ListScroll::default(),
        });
    }
}

fn name_press(
    controller: &runtime::Controller,
    st: &mut State,
    mouse: [f32; 2],
    [width, height]: [f32; 2],
    button: i32,
) {
    if button != 0 {
        return;
    }
    let rect = name_form_rect(width, height);
    let (save, cancel) = name_form_buttons(rect);
    if inside(mouse, save) {
        save_name_form(controller, st);
        return;
    }
    if inside(mouse, cancel) {
        if let Some(form) = st.name_form.take() {
            st.mode = form.background;
            runtime::set_text_input(false);
            runtime::set_waypoint_background_transparent(st.mode == Mode::Waypoints);
        }
        return;
    }
    if let Some(form) = &mut st.name_form {
        for (i, &color) in runtime::WAYPOINT_COLORS.iter().enumerate() {
            if inside(mouse, color_swatch_rect(rect, i)) {
                form.color = color;
                return;
            }
        }
    }
}

fn save_name_form(controller: &runtime::Controller, st: &mut State) {
    let Some(form) = st.name_form.take() else {
        return;
    };
    let name = form.text.trim();
    if !name.is_empty() && !st.world.is_empty() {
        if let Some((dim, x, z)) = form.rename {
            controller.update_waypoint(&st.world, dim, x, z, name, form.color);
        } else {
            controller.add_waypoint(Waypoint {
                world: st.world.clone(),
                dimension: form.dimension,
                x: form.x,
                y: form.y,
                z: form.z,
                name: name.to_owned(),
                color: form.color,
                icon: WaypointIcon::Letter,
                biome: form.biome,
                show_3d: true,
                temporary: form.temporary,
            });
        }
        reload_waypoints(controller, st);
    }
    st.mode = form.background;
    runtime::set_text_input(false);
    runtime::set_waypoint_background_transparent(st.mode == Mode::Waypoints);
}

fn cache_press(
    controller: &runtime::Controller,
    st: &mut State,
    mouse: [f32; 2],
    [width, height]: [f32; 2],
    button: i32,
    title: bool,
) {
    if button != 0 {
        return;
    }
    if inside(mouse, cache_footer(width, height, 3)) {
        if title {
            st.caches.title_open = false;
        } else {
            st.mode = Mode::Map;
        }
        return;
    }
    let Some(snapshot) = st.caches.displayed.clone() else {
        return;
    };
    if inside(mouse, [width - 92.0, 10.0, 80.0, 18.0]) {
        controller.caches.refresh(|_| Ok(()));
        return;
    }
    let rows = cache_rows(height);
    let max = snapshot.entries.len().saturating_sub(rows);
    let start = st.caches.scroll.offset(max);
    if inside(mouse, cache_page_button(width, false)) {
        st.caches.scroll.scroll(rows as f64, max);
        return;
    }
    if inside(mouse, cache_page_button(width, true)) {
        st.caches.scroll.scroll(-(rows as f64), max);
        return;
    }
    if inside(mouse, cache_scrollbar(width, height)) {
        st.caches.scrollbar_grab = Some(mouse[1]);
        cache_scroll_to(st, width, height, mouse[1], snapshot.entries.len());
        return;
    }
    for (i, entry) in snapshot.entries.iter().skip(start).take(rows).enumerate() {
        if inside(mouse, cache_row(width, i)) {
            st.caches.selected = Some(entry.file.clone());
            st.caches.confirm = None;
            st.caches.confirm_delete = None;
            return;
        }
    }
    let Some(selected) = snapshot
        .entries
        .iter()
        .find(|e| Some(&e.file) == st.caches.selected.as_ref())
        .cloned()
    else {
        return;
    };
    if inside(mouse, cache_footer(width, height, 0))
        && let Some(world) = selected.world.clone()
    {
        if st.caches.confirm.as_deref() == Some(&selected.file) {
            st.caches.confirm = None;
            st.caches.deleting = false;
            match controller.maps.rebuild_images(&world, &selected.file) {
                Ok(rx) => st.caches.operation = Some(rx),
                Err(err) => st.caches.message = Some(err),
            }
        } else {
            st.caches.confirm = Some(selected.file);
            st.caches.confirm_delete = None;
        }
    } else if inside(mouse, cache_footer(width, height, 1))
        && !title
        && let Some(world) = selected.world.clone()
    {
        open_preview(controller, st, selected.file, world, selected.name);
    } else if inside(mouse, cache_footer(width, height, 2))
        && let Some(deletion) = selected.deletion.clone()
    {
        if st.caches.confirm_delete.as_deref() == Some(&selected.file) {
            st.caches.confirm_delete = None;
            st.caches.deleting = true;
            match controller.maps.delete_cache(deletion, &st.world) {
                Ok(rx) => st.caches.operation = Some(rx),
                Err(err) => st.caches.message = Some(err),
            }
        } else {
            st.caches.confirm_delete = Some(selected.file);
            st.caches.confirm = None;
        }
    }
}

fn open_preview(
    controller: &runtime::Controller,
    st: &mut State,
    file: String,
    world: String,
    name: String,
) {
    let Some(dir) = crate::data_dir().map(|p| p.join("cache")) else {
        return;
    };
    let (tx, rx) = mpsc::channel();
    let (req_tx, req_rx) = mpsc::sync_channel::<(View, View)>(1);
    let waypoints = controller.waypoints(&world);
    let labels = runtime::waypoint_labels(&waypoints, controller.settings().waypoint_letters);
    let preview_world = world.clone();
    let preview_file = file.clone();
    let _ = thread::Builder::new()
        .name("mwwr-cache-preview".into())
        .spawn(move || {
            let mut preview = match Preview::open(&dir, &preview_file, &preview_world) {
                Ok(preview) => preview,
                Err(e) => {
                    let _ = tx.send(PreviewUpdate::Error(e.to_string()));
                    return;
                }
            };
            let dims = std::mem::take(&mut preview.dimensions);
            let pos = preview.position;
            if tx.send(PreviewUpdate::Ready(dims, pos)).is_err() {
                return;
            }
            while let Ok(mut latest) = req_rx.recv() {
                while let Ok(newer) = req_rx.try_recv() {
                    latest = newer;
                }
                match preview.prepare(&latest.0, &latest.1) {
                    Ok(atlas) => {
                        if tx.send(PreviewUpdate::Atlas(atlas)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(PreviewUpdate::Error(e.to_string()));
                    }
                }
            }
        });
    st.caches.preview = Some(CachePreview {
        file,
        world,
        name,
        response: rx,
        dimensions: Vec::new(),
        dimension: Dimension::Overworld,
        layer_index: 0,
        position: None,
        camera: MapCamera::new([0.0, 0.0], 1.0),
        last_frame: Instant::now(),
        waypoints,
        labels,
        menu: None,
        info: None,
        info_scroll: ListScroll::default(),
        form: None,
        error: None,
        atlas: None,
        request_tx: req_tx,
        ready: false,
        last_prepare: Instant::now(),
        hover: HoverTooltip::default(),
    });
}

fn preview_press(
    host: &dyn ClientHost,
    _controller: &runtime::Controller,
    st: &mut State,
    mouse: [f32; 2],
    [sw, sh]: [f32; 2],
    button: i32,
) {
    let Some(preview) = &mut st.caches.preview else {
        return;
    };
    if button == 0 && inside(mouse, [8.0, 8.0, 74.0, 18.0]) {
        st.caches.preview = None;
        return;
    }
    if button == 0 && inside(mouse, [(sw - 154.0).max(8.0), 36.0, 146.0, 18.0]) {
        preview.form = Some(PreviewForm::Coordinates {
            text: String::new(),
            invalid: false,
        });
        runtime::set_text_input(true);
        return;
    }
    if button == 1 {
        let rect = map_rect(sw, sh);
        let view = large_view(0, preview.dimension, preview.layer(), &preview.camera, rect);
        let block = view.block_at(f64::from(mouse[0]), f64::from(mouse[1]));
        let wp = waypoint_at_screen(
            &preview.waypoints,
            &preview.labels,
            preview.dimension,
            &view,
            rect,
            mouse,
            |s| host.text_width(&mod_api::Text::literal(s)).unwrap_or(0) as f32,
        );
        preview.menu = Some(Menu {
            at: mouse,
            block: wp.map_or(block, |w| [w.x, w.z]),
            dimension: preview.dimension,
            height: wp.map(|w| w.y),
            height_approximate: wp.is_none(),
            waypoint: wp.map(|w| [w.x, w.z]),
            waypoint_dimension: wp.map(|w| w.dimension),
        });
    }
}

fn share_press(st: &mut State, screen: &ScreenView<'_>, button: i32) {
    if button != 0 {
        return;
    }
    let Some(dialog) = &st.share else {
        return;
    };
    let panel = ShareDialog::panel([screen.rect[2], screen.rect[3]]);
    if inside(screen.mouse, ShareDialog::cancel(panel)) {
        st.share = None;
        return;
    }
    if inside(screen.mouse, ShareDialog::all(panel)) {
        sharing::queue(&st.world, dialog.point.encode(), None);
        st.share = None;
        return;
    }
    let rows = ShareDialog::visible_rows(panel);
    let start = dialog
        .scroll
        .offset(dialog.players.len().saturating_sub(rows));
    for (r, name) in dialog.players.iter().skip(start).take(rows).enumerate() {
        if inside(screen.mouse, ShareDialog::player(panel, r)) {
            sharing::queue(&st.world, dialog.point.encode(), Some(name));
            st.share = None;
            return;
        }
    }
}

fn show_cache_manager(controller: &runtime::Controller, st: &mut State, title: bool) {
    st.mode = Mode::Caches;
    st.caches.title_open = title;
    st.caches.preview = None;
    st.caches.confirm = None;
    st.caches.confirm_delete = None;
    st.caches.message = None;
    controller.caches.refresh(|_| Ok(()));
    runtime::set_waypoint_background_transparent(false);
    runtime::set_text_input(false);
}

fn reload_waypoints(controller: &runtime::Controller, st: &mut State) {
    st.waypoints = if st.world.is_empty() {
        Vec::new()
    } else {
        controller.waypoints(&st.world)
    };
    st.waypoint_labels =
        runtime::waypoint_labels(&st.waypoints, controller.settings().waypoint_letters);
    world_markers::publish(&st.waypoints, &st.waypoint_labels, false);
}

// ---------------------------------------------------------------------------
// Layout & formatting helpers
// ---------------------------------------------------------------------------

fn effective_dimension(selected: Dimension, actual: Dimension) -> Dimension {
    if selected == Dimension::Player {
        actual
    } else {
        selected
    }
}

/// The player's X/Z on a map of the `shown` dimension.
fn player_centre(actual: Dimension, shown: Dimension, player_pos: [f64; 3]) -> [f64; 2] {
    actual.convert(shown, [player_pos[0], player_pos[2]])
}

/// Keeps the world map on the same place when it starts to show another
/// dimension: a tab, the setting or a portal can change it.
fn show_camera_in(st: &mut State, dimension: Dimension) {
    if st.camera_dimension != dimension {
        let center = st.camera_dimension.convert(dimension, st.camera.target);
        st.camera.snap(center);
        st.camera_dimension = dimension;
    }
}

fn active_layer(dimension: Dimension, player_y: f64) -> Layer {
    if dimension == Dimension::Nether && player_y < 120.0 {
        Layer::Below(player_y.floor() as i32 + 1)
    } else {
        Layer::Surface
    }
}

fn map_rect(width: f32, height: f32) -> [f32; 4] {
    [0.0, 0.0, width, (height - 34.0).max(1.0)]
}

fn large_view(
    session: u64,
    dimension: Dimension,
    layer: Layer,
    camera: &MapCamera,
    rect: [f32; 4],
) -> View {
    View {
        session,
        dimension,
        layer,
        center: camera.center,
        span: [
            f64::from(rect[2]) * camera.zoom,
            f64::from(rect[3]) * camera.zoom,
        ],
        width: rect[2].max(1.0) as usize,
        height: rect[3].max(1.0) as usize,
        angle: 0.0,
        round: false,
        large: true,
    }
}

fn large_target_view(
    session: u64,
    dimension: Dimension,
    layer: Layer,
    camera: &MapCamera,
    rect: [f32; 4],
) -> View {
    View {
        session,
        dimension,
        layer,
        center: camera.target,
        span: [
            f64::from(rect[2]) * camera.zoom_target,
            f64::from(rect[3]) * camera.zoom_target,
        ],
        width: rect[2].max(1.0) as usize,
        height: rect[3].max(1.0) as usize,
        angle: 0.0,
        round: false,
        large: true,
    }
}

/// The buttons along the top of the world map.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MapToolbar {
    tabs: [[f32; 4]; 4],
    /// Whether the dimension tabs have room for their names next to the icons.
    tab_labels: bool,
    settings: [f32; 4],
    cache: [f32; 4],
}

/// Lays out the top buttons for a GUI `width` and the widths of their labels.
/// A narrow window first takes away the spare room around the labels, then the
/// names of the dimension tabs, and shortens the right-hand labels last.
fn map_toolbar(width: f32, tab_text: [f32; 4], settings_text: f32, cache_text: f32) -> MapToolbar {
    const MARGIN: f32 = 8.0;
    const GAP: f32 = 4.0;
    const HEIGHT: f32 = 18.0;
    const ICON_TAB: f32 = 24.0;
    const FULL: [f32; 6] = [88.0, 88.0, 88.0, 88.0, 84.0, 136.0];

    let room = (width - 2.0 * MARGIN - 5.0 * GAP).max(0.0);
    // The smallest widths that still show every label in full.
    let mut fitted = [
        tab_text[0] + 24.0,
        tab_text[1] + 24.0,
        tab_text[2] + 24.0,
        tab_text[3] + 24.0,
        settings_text + 10.0,
        cache_text + 20.0,
    ];
    for (fit, full) in fitted.iter_mut().zip(FULL) {
        *fit = fit.ceil().min(full);
    }
    let mut full = FULL;
    let tab_labels = fitted.iter().sum::<f32>() <= room;
    if !tab_labels {
        full[..4].fill(ICON_TAB);
        fitted[..4].fill(ICON_TAB);
    }
    let (full_sum, fitted_sum) = (full.iter().sum::<f32>(), fitted.iter().sum::<f32>());
    let widths: [f32; 6] = if room >= full_sum {
        full
    } else if room >= fitted_sum {
        let spare = (room - fitted_sum) / (full_sum - fitted_sum);
        std::array::from_fn(|i| (fitted[i] + (full[i] - fitted[i]) * spare).floor())
    } else {
        // Not even that fits: the longer Saved maps label gives way first.
        let tab = ICON_TAB.min((room / 6.0).floor());
        let right = room - 4.0 * tab;
        let settings = fitted[4].min((right * 0.5).floor());
        let cache = (right - settings).floor();
        [tab, tab, tab, tab, settings, cache]
    };

    let mut x = MARGIN;
    let tabs = std::array::from_fn(|i| {
        let rect = [x, MARGIN, widths[i], HEIGHT];
        x += widths[i] + GAP;
        rect
    });
    let cache_x = width - MARGIN - widths[5];
    MapToolbar {
        tabs,
        tab_labels,
        settings: [cache_x - GAP - widths[4], MARGIN, widths[4], HEIGHT],
        cache: [cache_x, MARGIN, widths[5], HEIGHT],
    }
}

fn waypoint_visible_rows(height: f32) -> usize {
    (((height - 84.0).max(0.0) / 42.0) as usize).max(1)
}

fn waypoint_row_rect(width: f32, row: usize) -> [f32; 4] {
    [
        12.0,
        34.0 + row as f32 * 42.0,
        (width - 24.0).max(1.0),
        40.0,
    ]
}

fn waypoint_3d_rect(row: [f32; 4]) -> [f32; 4] {
    [row[0] + row[2] - 36.0, row[1] + 11.0, 30.0, 18.0]
}

fn waypoint_actions(width: f32, height: f32) -> [[f32; 4]; 4] {
    let y = height - 42.0;
    let w = ((width - 36.0) / 4.0).clamp(60.0, 120.0);
    [
        [12.0, y, w, 18.0],
        [16.0 + w, y, w, 18.0],
        [20.0 + w * 2.0, y, w, 18.0],
        [24.0 + w * 3.0, y, w, 18.0],
    ]
}

fn name_form_rect(vw: f32, vh: f32) -> [f32; 4] {
    let w = 340.0_f32.min(vw - 24.0);
    [
        (vw - w) * 0.5,
        vh * 0.5 - NAME_FORM_HEIGHT * 0.5,
        w,
        NAME_FORM_HEIGHT,
    ]
}

fn color_swatch_rect(rect: [f32; 4], index: usize) -> [f32; 4] {
    [
        rect[0] + 10.0 + index as f32 * 22.0,
        rect[1] + 61.0,
        18.0,
        18.0,
    ]
}

fn name_form_buttons(rect: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    (
        [
            rect[0] + rect[2] - 174.0,
            rect[1] + rect[3] - 24.0,
            80.0,
            18.0,
        ],
        [
            rect[0] + rect[2] - 90.0,
            rect[1] + rect[3] - 24.0,
            80.0,
            18.0,
        ],
    )
}

fn info_rect(sw: f32, sh: f32) -> [f32; 4] {
    let w = 320.0_f32.min(sw - 24.0);
    let h = 156.0_f32.min(sh - 24.0);
    [(sw - w) * 0.5, (sh - h) * 0.5, w, h]
}

fn info_close(rect: [f32; 4]) -> [f32; 4] {
    [
        rect[0] + rect[2] - 90.0,
        rect[1] + rect[3] - 26.0,
        80.0,
        18.0,
    ]
}

fn cache_rows(height: f32) -> usize {
    (((height - 122.0).max(0.0) / 48.0) as usize).clamp(1, 16)
}

fn cache_row(width: f32, index: usize) -> [f32; 4] {
    [
        12.0,
        42.0 + index as f32 * 48.0,
        (width - 38.0).max(1.0),
        46.0,
    ]
}

fn cache_page_button(width: f32, forwards: bool) -> [f32; 4] {
    [
        width - if forwards { 122.0 } else { 150.0 },
        10.0,
        24.0,
        18.0,
    ]
}

fn cache_scrollbar(width: f32, height: f32) -> [f32; 4] {
    [
        width - 20.0,
        42.0,
        8.0,
        cache_rows(height) as f32 * 48.0 - 2.0,
    ]
}

fn cache_footer(width: f32, height: f32, index: usize) -> [f32; 4] {
    let w = ((width - 36.0) / 4.0).clamp(58.0, 120.0);
    [12.0 + index as f32 * (w + 4.0), height - 54.0, w, 18.0]
}

fn cache_scroll_to(st: &mut State, _width: f32, height: f32, mouse_y: f32, count: usize) {
    let rows = cache_rows(height);
    let max = count.saturating_sub(rows);
    let track = cache_scrollbar(0.0, height);
    let bar = ListScrollbar::new(
        track[1],
        track[3],
        rows,
        count,
        st.caches.scroll.offset(max),
    );
    let frac = ((mouse_y - track[1]) / (track[3] - bar.thumb_height).max(1.0)).clamp(0.0, 1.0);
    st.caches
        .scroll
        .jump((frac * max as f32).round() as usize, max);
}

/// What the menu shares: the waypoint it was opened on, or else its block as an
/// unnamed waypoint, so the recipient can add either to a map.
fn shared_point(menu: &Menu, waypoints: &[Waypoint]) -> SharedWaypoint {
    if let Some([x, z]) = menu.waypoint
        && let Some(waypoint) = waypoints
            .iter()
            .find(|w| Some(w.dimension) == menu.waypoint_dimension && w.x == x && w.z == z)
    {
        return SharedWaypoint::from_waypoint(waypoint);
    }
    SharedWaypoint {
        dimension: menu.dimension,
        x: menu.block[0],
        y: menu.height,
        z: menu.block[1],
        color: runtime::DEFAULT_WAYPOINT_COLOR,
        name: Waypoint::clean_name(""),
    }
}

fn menu_items(menu: Menu, preview: bool) -> Vec<(&'static str, MenuAction)> {
    let mut items = Vec::new();
    items.push((
        tr(
            "Chunk and region info",
            "Инфо о чанке и регионе",
            "Infos chunk/région",
            "Info chunk/región",
            "Chunk-/Regionsinfo",
        ),
        MenuAction::Information,
    ));
    if !preview {
        items.push((
            tr(
                "Copy coordinates",
                "Копировать координаты",
                "Copier les coordonnées",
                "Copiar coordenadas",
                "Koordinaten kopieren",
            ),
            MenuAction::Copy,
        ));
        items.push((
            if menu.waypoint.is_some() {
                tr(
                    "Share waypoint",
                    "Поделиться вейпоинтом",
                    "Partager",
                    "Compartir",
                    "Teilen",
                )
            } else {
                tr(
                    "Share coordinates",
                    "Поделиться координатами",
                    "Partager",
                    "Compartir",
                    "Teilen",
                )
            },
            MenuAction::Share,
        ));
    }
    if menu.waypoint.is_some() {
        items.push((
            tr(
                "Edit waypoint",
                "Изменить вейпоинт",
                "Modifier",
                "Editar",
                "Bearbeiten",
            ),
            MenuAction::Edit,
        ));
        items.push((
            tr(
                "Delete waypoint",
                "Удалить вейпоинт",
                "Supprimer",
                "Eliminar",
                "Löschen",
            ),
            MenuAction::Delete,
        ));
        if !preview {
            items.push((
                tr(
                    "Toggle 3D",
                    "3D метка",
                    "Marqueur 3D",
                    "Marca 3D",
                    "3D-Markierung",
                ),
                MenuAction::Toggle3d,
            ));
            items.push((
                tr(
                    "Teleport",
                    "Телепорт",
                    "Téléporter",
                    "Teletransportar",
                    "Teleportieren",
                ),
                MenuAction::Teleport,
            ));
        }
    } else {
        items.push((
            tr(
                "Create waypoint",
                "Создать вейпоинт",
                "Créer un repère",
                "Crear marcador",
                "Wegpunkt erstellen",
            ),
            MenuAction::Waypoint,
        ));
        if !preview {
            items.push((
                tr(
                    "Create temporary waypoint",
                    "Создать временный вейпоинт",
                    "Créer un repère temporaire",
                    "Crear marcador temporal",
                    "Temporären Wegpunkt erstellen",
                ),
                MenuAction::TemporaryWaypoint,
            ));
            items.push((
                tr(
                    "Teleport here",
                    "Телепортироваться сюда",
                    "Téléporter ici",
                    "Teletransportar aquí",
                    "Hierher teleportieren",
                ),
                MenuAction::Teleport,
            ));
        }
    }
    items
}

fn action_icon(action: MenuAction) -> ButtonIcon {
    match action {
        MenuAction::Information => ButtonIcon::Info,
        MenuAction::Copy | MenuAction::Share => ButtonIcon::Copy,
        MenuAction::Waypoint | MenuAction::TemporaryWaypoint => ButtonIcon::Add,
        MenuAction::Edit => ButtonIcon::Edit,
        MenuAction::Delete => ButtonIcon::Delete,
        MenuAction::Toggle3d => ButtonIcon::Toggle,
        MenuAction::Teleport => ButtonIcon::Teleport,
        MenuAction::MoveView => ButtonIcon::Move,
    }
}

fn waypoint_marker_half_w(is_skull: bool, label_w: f32, compact: bool) -> f32 {
    if is_skull {
        4.0
    } else if compact {
        ((label_w.ceil() + 2.0).max(6.0) * 0.5).ceil()
    } else {
        ((label_w.ceil() + 4.0).max(8.0) * 0.5).ceil()
    }
}

fn format_zoom(bpp: f64) -> String {
    let mag = 1.0 / bpp.max(1e-6);
    if mag >= 10.0 {
        format!("{mag:.0}x")
    } else if mag >= 1.0 {
        format!("{mag:.1}x")
    } else if mag >= 0.1 {
        format!("{mag:.2}x")
    } else {
        format!("{mag:.3}x")
    }
}

fn waypoint_at_screen<'a>(
    waypoints: &'a [Waypoint],
    labels: &[String],
    dim: Dimension,
    view: &View,
    rect: [f32; 4],
    mouse: [f32; 2],
    measure: impl Fn(&str) -> f32,
) -> Option<&'a Waypoint> {
    if !inside(mouse, rect) {
        return None;
    }
    let mut best: Option<(f32, &'a Waypoint)> = None;
    for (wp, label) in waypoints.iter().zip(labels) {
        if wp.dimension != dim {
            continue;
        }
        let sp = view.screen_at([f64::from(wp.x) + 0.5, f64::from(wp.z) + 0.5]);
        let [px, py] = [(sp[0] as f32).round(), (sp[1] as f32).round()];
        if !inside([px, py], rect) {
            continue;
        }
        let half_w =
            waypoint_marker_half_w(wp.icon == WaypointIcon::Skull, measure(label), false) + 3.0;
        let half_h = 7.0;
        let dx = (mouse[0] - px).abs();
        let dy = (mouse[1] - py).abs();
        if dx <= half_w && dy <= half_h {
            let dist = dx * dx + dy * dy;
            if best.is_none_or(|(best_d, _)| dist < best_d) {
                best = Some((dist, wp));
            }
        }
    }
    best.map(|(_, wp)| wp)
}

#[derive(Clone, Copy, Debug)]
struct WaypointPillLayout {
    left: f32,
    cur_w: f32,
    short_x: f32,
    full_x: f32,
    skull_cx: f32,
}

fn waypoint_pill_layout(
    px: f32,
    rect: [f32; 4],
    base_w: f32,
    full_w: f32,
    label_w: f32,
    fitted_w: f32,
    is_skull: bool,
    t: f32,
) -> WaypointPillLayout {
    let min_x = rect[0] + 4.0;
    let base_left = (px - base_w * 0.5)
        .clamp(min_x, (rect[0] + rect[2] - base_w - 4.0).max(min_x))
        .round();
    let final_left = (px - full_w * 0.5)
        .clamp(min_x, (rect[0] + rect[2] - full_w - 4.0).max(min_x))
        .round();
    let left = (base_left + (final_left - base_left) * t).round();
    let base_right = base_left + base_w;
    let final_right = final_left + full_w;
    let right = (base_right + (final_right - base_right) * t).round();
    let cur_w = (right - left).max(base_w);
    // Keep text anchored at constant integer coordinates so glyphs never jitter while the pill expands.
    let short_x = (base_left + (base_w - label_w) * 0.5).round();
    let full_x = if is_skull {
        (final_left + 11.0).round()
    } else {
        (final_left + (full_w - fitted_w) * 0.5).round()
    };
    let skull_cx = (px + (final_left + 5.0 - px) * t).round();
    WaypointPillLayout {
        left,
        cur_w,
        short_x,
        full_x,
        skull_cx,
    }
}

#[allow(clippy::too_many_arguments)]
fn entity_color(settings: &Settings, disposition: runtime::EntityDisposition) -> u32 {
    match disposition {
        runtime::EntityDisposition::Hostile => settings.entity_hostile_color.argb(),
        runtime::EntityDisposition::Neutral => settings.entity_neutral_color.argb(),
        runtime::EntityDisposition::Passive => settings.entity_passive_color.argb(),
    }
}

fn arrow_contrast_color(argb: u32) -> u32 {
    let r = ((argb >> 16) & 0xff) as u32;
    let g = ((argb >> 8) & 0xff) as u32;
    let b = (argb & 0xff) as u32;
    // Perceived luminance: use dark ink on bright fills and white ink on dark fills.
    let luma = r * 299 + g * 587 + b * 114;
    if luma >= 145_000 {
        0xff0e1218
    } else {
        0xffffffff
    }
}

fn format_entity_fallback_name(id: &str) -> String {
    let bare = id.split_once(':').map_or(id, |(_, name)| name);
    let mut out = String::with_capacity(bare.len());
    for (idx, word) in bare.split('_').enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            for up in first.to_uppercase() {
                out.push(up);
            }
            out.push_str(chars.as_str());
        }
    }
    out
}

fn is_misc_living_mob(id: &str) -> bool {
    let bare = id.strip_prefix("minecraft:").unwrap_or(id);
    matches!(
        bare,
        "villager" | "wandering_trader" | "iron_golem" | "snow_golem" | "allay" | "happy_ghast"
    )
}

fn poll_entities(host: &dyn ClientHost, st: &mut State, settings: &Settings) {
    const MAX_MAP_ENTITIES: usize = 256;
    const ENTITY_SEARCH_RADIUS: f64 = 256.0;
    st.entities.clear();
    let Some(level) = host.client_session().client_level() else {
        return;
    };
    let min = [
        st.player_pos[0] - ENTITY_SEARCH_RADIUS,
        -128.0,
        st.player_pos[2] - ENTITY_SEARCH_RADIUS,
    ];
    let max = [
        st.player_pos[0] + ENTITY_SEARCH_RADIUS,
        384.0,
        st.player_pos[2] + ENTITY_SEARCH_RADIUS,
    ];
    let Some(all) = level.entities_in(host, min, max) else {
        return;
    };
    let local_entity = host.local_player().map(|p| p.entity());
    let mut found: Vec<(f64, MapEntity)> = Vec::new();
    for entity in all {
        if Some(entity) == local_entity {
            continue;
        }
        let Some(pos) = entity.position(host) else {
            continue;
        };
        let Some(kind) = entity.kind(host) else {
            continue;
        };
        let id = kind.id(host);
        let category = kind.category(host);
        let is_mob = category.is_some_and(|cat| cat != mod_api::MobCategory::Misc)
            || is_misc_living_mob(&id);
        if !is_mob {
            continue;
        }
        let is_enemy =
            host.entity_type_is_enemy(&id) || category == Some(mod_api::MobCategory::Monster);
        let Some(disposition) = runtime::classify_mob(&id, is_enemy) else {
            continue;
        };
        // Skip hidden categories here so they cannot use up the marker limit.
        if !settings.shows_mob(disposition) {
            continue;
        }
        let label = if settings.entity_labels {
            entity
                .name(host)
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| format_entity_fallback_name(&id))
        } else {
            String::new()
        };
        let dx = pos[0] - st.player_pos[0];
        let dz = pos[2] - st.player_pos[2];
        found.push((
            dx * dx + dz * dz,
            MapEntity {
                pos,
                disposition,
                label,
            },
        ));
    }
    if found.len() > MAX_MAP_ENTITIES {
        found.select_nth_unstable_by(MAX_MAP_ENTITIES, |a, b| {
            a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        found.truncate(MAX_MAP_ENTITIES);
    }
    st.entities.extend(found.into_iter().map(|(_, e)| e));
}

/// Draws a compact 7×7-unit diamond marker with a 1-unit dark outline and an
/// interior up/down arrow when the entity's Y differs from the player by >4 blocks.
fn draw_entity_diamond_scaled(
    draw: &mut dyn DrawContext,
    at: [f32; 2],
    fill: u32,
    elevation: runtime::EntityElevation,
    unit: f32,
) {
    let u = unit.max(0.25);
    let cx = at[0];
    let cy = at[1];
    let border = 0xe60a0d12;
    for dy in -3_i32..=3 {
        let hw = (3 - dy.abs()) as f32;
        draw.fill(
            [
                cx - (hw + 0.5) * u,
                cy + (dy as f32 - 0.5) * u,
                (hw * 2.0 + 1.0) * u,
                u,
            ],
            border,
        );
    }
    for dy in -2_i32..=2 {
        let hw = (2 - dy.abs()) as f32;
        draw.fill(
            [
                cx - (hw + 0.5) * u,
                cy + (dy as f32 - 0.5) * u,
                (hw * 2.0 + 1.0) * u,
                u,
            ],
            fill,
        );
    }
    let arrow = arrow_contrast_color(fill);
    match elevation {
        runtime::EntityElevation::Above => {
            draw.fill([cx - 0.5 * u, cy - 2.5 * u, u, u], arrow);
            draw.fill([cx - 1.5 * u, cy - 1.5 * u, 3.0 * u, u], arrow);
            draw.fill([cx - 0.5 * u, cy - 0.5 * u, u, 2.0 * u], arrow);
        }
        runtime::EntityElevation::Below => {
            draw.fill([cx - 0.5 * u, cy - 1.5 * u, u, 2.0 * u], arrow);
            draw.fill([cx - 1.5 * u, cy + 0.5 * u, 3.0 * u, u], arrow);
            draw.fill([cx - 0.5 * u, cy + 1.5 * u, u, u], arrow);
        }
        runtime::EntityElevation::Same => {}
    }
}

fn draw_entity_diamond(
    draw: &mut dyn DrawContext,
    at: [f32; 2],
    fill: u32,
    elevation: runtime::EntityElevation,
) {
    draw_entity_diamond_scaled(draw, at, fill, elevation, 1.0);
}

fn draw_entity_label(draw: &mut dyn DrawContext, at: [f32; 2], label: &str, clip: [f32; 4]) {
    if label.is_empty() {
        return;
    }
    let tw = draw.text_width(label);
    let bw = tw + 4.0;
    let bh = 9.0;
    let bx = (at[0].round() - bw * 0.5).round();
    let by = at[1].round() + 5.0;
    if bx < clip[0] || by < clip[1] || bx + bw > clip[0] + clip[2] || by + bh > clip[1] + clip[3] {
        return;
    }
    draw.fill([bx, by, bw, bh], 0xb810141a);
    draw.text(label, [bx + 2.0, by + 0.5], 0xffeef3f8, true);
}

#[allow(clippy::too_many_arguments)]
fn draw_minimap_entities(
    draw: &mut dyn DrawContext,
    st: &State,
    settings: &Settings,
    inner: [f32; 4],
    center: [f32; 2],
    bpp: f64,
    sin: f64,
    cos: f64,
    radius: f32,
    unit: f32,
) {
    let player_y = st.player_pos[1];
    for entity in &st.entities {
        let dx = (entity.pos[0] - st.player_pos[0]) / bpp;
        let dz = (entity.pos[2] - st.player_pos[2]) / bpp;
        let sx = dx * cos + dz * sin;
        let sy = -dx * sin + dz * cos;
        if settings.round {
            if sx * sx + sy * sy > f64::from(radius * radius) {
                continue;
            }
        } else if sx.abs() > f64::from(radius) || sy.abs() > f64::from(radius) {
            continue;
        }
        let pt = [center[0] + sx as f32, center[1] + sy as f32];
        let color = entity_color(settings, entity.disposition);
        let elev = runtime::entity_elevation(entity.pos[1], player_y);
        draw_entity_diamond_scaled(draw, pt, color, elev, unit);
        if settings.entity_labels {
            draw_entity_label(draw, pt, &entity.label, inner);
        }
    }
}

fn draw_world_map_entities(
    draw: &mut dyn DrawContext,
    st: &State,
    settings: &Settings,
    view: &View,
    rect: [f32; 4],
) {
    let player_y = st.player_pos[1];
    let bpp = view.span[0] / view.width.max(1) as f64;
    let zoom_scale = (1.0 / (bpp as f32).max(1.0).sqrt()).clamp(0.45, 1.0);
    let unit = 0.85 * zoom_scale;
    let show_labels = settings.entity_labels && bpp <= 2.5;
    for entity in &st.entities {
        let sp = view.screen_at([entity.pos[0], entity.pos[2]]);
        let pt = [sp[0] as f32, sp[1] as f32];
        if !inside(pt, rect) {
            continue;
        }
        let color = entity_color(settings, entity.disposition);
        let elev = runtime::entity_elevation(entity.pos[1], player_y);
        draw_entity_diamond_scaled(draw, pt, color, elev, unit);
        if show_labels {
            draw_entity_label(draw, pt, &entity.label, rect);
        }
    }
}

fn poll_players(host: &dyn ClientHost, st: &mut State, settings: &Settings) {
    const MAX_MAP_PLAYERS: usize = 128;
    const PLAYER_SEARCH_RADIUS: f64 = 512.0;
    st.players.clear();
    let Some(level) = host.client_session().client_level() else {
        return;
    };
    let min = [
        st.player_pos[0] - PLAYER_SEARCH_RADIUS,
        -128.0,
        st.player_pos[2] - PLAYER_SEARCH_RADIUS,
    ];
    let max = [
        st.player_pos[0] + PLAYER_SEARCH_RADIUS,
        384.0,
        st.player_pos[2] + PLAYER_SEARCH_RADIUS,
    ];
    let Some(all) = level.entities_in(host, min, max) else {
        return;
    };
    let local_player = host.local_player();
    let local_entity = local_player.map(|p| p.entity());
    // Resolve clean GameProfile usernames via the Tab list when available so
    // server rank prefixes/formatting codes never interfere with friend matching.
    let tab_names: std::collections::HashMap<u128, String> = host
        .client_session()
        .client_tab_list()
        .map(|list| {
            list.entries
                .into_iter()
                .filter(|e| !e.name.trim().is_empty())
                .map(|e| (e.uuid, e.name))
                .collect()
        })
        .unwrap_or_default();
    let mut found: Vec<(f64, MapPlayer)> = Vec::new();
    for entity in all {
        if Some(entity) == local_entity {
            continue;
        }
        let Some(kind) = entity.kind(host) else {
            continue;
        };
        if kind.id(host) != "minecraft:player" {
            continue;
        }
        if let Some(lp) = local_player
            && host.entity_is_invisible_to(entity, lp) == Some(true)
        {
            continue;
        }
        let Some(pos) = entity.position(host) else {
            continue;
        };
        let raw_name = entity
            .known_uuid(host)
            .and_then(|uuid| tab_names.get(&uuid).cloned())
            .or_else(|| entity.name(host))
            .unwrap_or_else(|| "Player".to_owned());
        let name = runtime::strip_formatting_codes(&raw_name).trim().to_owned();
        let name = if name.is_empty() {
            "Player".to_owned()
        } else {
            name
        };
        let is_friend = runtime::is_friend_name(&st.friends, &name);
        if is_friend && settings.friend_display == runtime::minimap::FriendDisplay::Hidden {
            continue;
        }
        let dx = pos[0] - st.player_pos[0];
        let dz = pos[2] - st.player_pos[2];
        found.push((
            dx * dx + dz * dz,
            MapPlayer {
                pos,
                name,
                is_friend,
            },
        ));
    }
    if found.len() > MAX_MAP_PLAYERS {
        found.select_nth_unstable_by(MAX_MAP_PLAYERS, |a, b| {
            a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
        });
        found.truncate(MAX_MAP_PLAYERS);
    }
    st.players.extend(found.into_iter().map(|(_, p)| p));
}

const OTHER_PLAYER_COLOR: u32 = 0xff4cc3ff;
const FRIEND_PLAYER_COLOR: u32 = 0xff3ee05e;

/// Draws a distinct rounded badge for another player (cyan for regular players,
/// bright green for friends) with an interior elevation arrow when Y differs by >4 blocks.
fn draw_other_player_marker(
    draw: &mut dyn DrawContext,
    at: [f32; 2],
    fill: u32,
    elevation: runtime::EntityElevation,
    unit: f32,
) {
    let u = (unit * 1.15).max(0.35);
    let cx = at[0];
    let cy = at[1];
    let border = 0xf0080c12;
    for dy in -4_i32..=4 {
        let hw = match dy.abs() {
            4 => 2.0,
            3 => 3.0,
            _ => 4.0,
        };
        draw.fill(
            [
                cx - (hw + 0.5) * u,
                cy + (dy as f32 - 0.5) * u,
                (hw * 2.0 + 1.0) * u,
                u,
            ],
            border,
        );
    }
    for dy in -3_i32..=3 {
        let hw = match dy.abs() {
            3 => 2.0,
            _ => 3.0,
        };
        draw.fill(
            [
                cx - (hw + 0.5) * u,
                cy + (dy as f32 - 0.5) * u,
                (hw * 2.0 + 1.0) * u,
                u,
            ],
            fill,
        );
    }
    let inner = arrow_contrast_color(fill);
    match elevation {
        runtime::EntityElevation::Above => {
            draw.fill([cx - 0.5 * u, cy - 2.5 * u, u, u], inner);
            draw.fill([cx - 1.5 * u, cy - 1.5 * u, 3.0 * u, u], inner);
            draw.fill([cx - 0.5 * u, cy - 0.5 * u, u, 2.5 * u], inner);
        }
        runtime::EntityElevation::Below => {
            draw.fill([cx - 0.5 * u, cy - 2.0 * u, u, 2.5 * u], inner);
            draw.fill([cx - 1.5 * u, cy + 0.5 * u, 3.0 * u, u], inner);
            draw.fill([cx - 0.5 * u, cy + 1.5 * u, u, u], inner);
        }
        runtime::EntityElevation::Same => {
            draw.fill([cx - 1.0 * u, cy - 1.0 * u, 2.0 * u, 2.0 * u], 0xffffffff);
        }
    }
}

fn draw_player_name_tag(
    draw: &mut dyn DrawContext,
    at: [f32; 2],
    name: &str,
    is_friend: bool,
    clip: [f32; 4],
) {
    if name.is_empty() {
        return;
    }
    let tw = draw.text_width(name);
    let bw = tw + 4.0;
    let bh = 9.0;
    let bx = (at[0].round() - bw * 0.5).round().clamp(
        clip[0] + 1.0,
        (clip[0] + clip[2] - bw - 1.0).max(clip[0] + 1.0),
    );
    let by = (at[1].round() + 5.5).round();
    if by < clip[1] || by + bh > clip[1] + clip[3] || bx + bw > clip[0] + clip[2] {
        return;
    }
    draw.fill([bx, by, bw, bh], 0xc80d1218);
    let color = if is_friend { 0xff7cff8e } else { 0xffeef6ff };
    draw.text(name, [bx + 2.0, by + 0.5], color, true);
}

#[allow(clippy::too_many_arguments)]
fn draw_minimap_players(
    draw: &mut dyn DrawContext,
    st: &State,
    settings: &Settings,
    inner: [f32; 4],
    center: [f32; 2],
    bpp: f64,
    sin: f64,
    cos: f64,
    radius: f32,
    unit: f32,
) {
    let player_y = st.player_pos[1];
    for p in &st.players {
        let dx = (p.pos[0] - st.player_pos[0]) / bpp;
        let dz = (p.pos[2] - st.player_pos[2]) / bpp;
        let sx = dx * cos + dz * sin;
        let sy = -dx * sin + dz * cos;
        if settings.round {
            if sx * sx + sy * sy > f64::from(radius * radius) {
                continue;
            }
        } else if sx.abs() > f64::from(radius) || sy.abs() > f64::from(radius) {
            continue;
        }
        let pt = [center[0] + sx as f32, center[1] + sy as f32];
        let fill = if p.is_friend {
            FRIEND_PLAYER_COLOR
        } else {
            OTHER_PLAYER_COLOR
        };
        let elev = runtime::entity_elevation(p.pos[1], player_y);
        draw_other_player_marker(draw, pt, fill, elev, unit);
        draw_player_name_tag(draw, pt, &p.name, p.is_friend, inner);
    }
}

fn draw_world_map_players(draw: &mut dyn DrawContext, st: &State, view: &View, rect: [f32; 4]) {
    let player_y = st.player_pos[1];
    let bpp = view.span[0] / view.width.max(1) as f64;
    let zoom_scale = (1.0 / (bpp as f32).max(1.0).sqrt()).clamp(0.5, 1.0);
    let unit = 0.9 * zoom_scale;
    for p in &st.players {
        let sp = view.screen_at([p.pos[0], p.pos[2]]);
        let pt = [sp[0] as f32, sp[1] as f32];
        if !inside(pt, rect) {
            continue;
        }
        let fill = if p.is_friend {
            FRIEND_PLAYER_COLOR
        } else {
            OTHER_PLAYER_COLOR
        };
        let elev = runtime::entity_elevation(p.pos[1], player_y);
        draw_other_player_marker(draw, pt, fill, elev, unit);
        if bpp <= 4.0 || p.is_friend {
            draw_player_name_tag(draw, pt, &p.name, p.is_friend, rect);
        }
    }
}

fn draw_map_waypoints(
    draw: &mut dyn DrawContext,
    hover: &mut HoverTooltip,
    waypoints: &[Waypoint],
    labels: &[String],
    dim: Dimension,
    view: &View,
    rect: [f32; 4],
    mouse: [f32; 2],
    active: bool,
) {
    let now = Instant::now();
    let dt = (now - hover.last_frame).as_secs_f32();
    hover.last_frame = now;

    // Hit-test includes any currently expanded waypoint width so the pill stays stable under cursor.
    let hovered = if active && inside(mouse, rect) {
        let mut best: Option<(f32, (Dimension, i32, i32))> = None;
        for (wp, label) in waypoints.iter().zip(labels) {
            if wp.dimension != dim {
                continue;
            }
            let sp = view.screen_at([f64::from(wp.x) + 0.5, f64::from(wp.z) + 0.5]);
            let [px, py] = [(sp[0] as f32).round(), (sp[1] as f32).round()];
            if !inside([px, py], rect) {
                continue;
            }
            let is_skull = wp.icon == WaypointIcon::Skull;
            let base_w = waypoint_marker_half_w(is_skull, draw.text_width(label), false) * 2.0;
            let name_w = draw.text_width(&wp.name);
            let full_w = if is_skull {
                (name_w.ceil() + 16.0).max(base_w)
            } else {
                (name_w.ceil() + 8.0).max(base_w)
            }
            .min((rect[2] - 12.0).max(base_w));
            let t = hover.value(wp);
            let pill = waypoint_pill_layout(px, rect, base_w, full_w, 0.0, 0.0, is_skull, t);
            if mouse[0] >= pill.left - 3.0
                && mouse[0] <= pill.left + pill.cur_w + 3.0
                && (mouse[1] - py).abs() <= 7.0
            {
                let dist = (mouse[0] - px).powi(2) + (mouse[1] - py).powi(2);
                if best.is_none_or(|(best_d, _)| dist < best_d) {
                    best = Some((dist, (wp.dimension, wp.x, wp.z)));
                }
            }
        }
        best.map(|(_, key)| key)
    } else {
        None
    };
    hover.advance(hovered, dt);

    // Draw collapsed waypoints first, then expanding/hovered waypoints on top so they never clip under neighbors.
    let mut visible: Vec<(f32, &Waypoint, &str, [f32; 2])> = Vec::new();
    for (wp, label) in waypoints.iter().zip(labels) {
        if wp.dimension != dim {
            continue;
        }
        let sp = view.screen_at([f64::from(wp.x) + 0.5, f64::from(wp.z) + 0.5]);
        let [px, py] = [(sp[0] as f32).round(), (sp[1] as f32).round()];
        if !inside([px, py], rect) {
            continue;
        }
        visible.push((hover.value(wp), wp, label.as_str(), [px, py]));
    }
    visible.sort_by(|a, b| a.0.total_cmp(&b.0));

    for (t, wp, label, [px, py]) in visible {
        let is_skull = wp.icon == WaypointIcon::Skull;
        let label_w = draw.text_width(label);
        let base_w = waypoint_marker_half_w(is_skull, label_w, false) * 2.0;
        let full_name_w = draw.text_width(&wp.name);
        let max_w = (rect[2] - 12.0).max(base_w);
        let full_w = if is_skull {
            (full_name_w.ceil() + 16.0).max(base_w)
        } else {
            (full_name_w.ceil() + 8.0).max(base_w)
        }
        .min(max_w);
        let fitted = if wp.name.is_empty() {
            String::new()
        } else {
            let max_text_w = if is_skull {
                (full_w - 14.0).max(8.0)
            } else {
                (full_w - 6.0).max(8.0)
            };
            fit_text(&wp.name, max_text_w, |s| draw.text_width(s))
        };
        let fitted_w = draw.text_width(&fitted);
        let pill = waypoint_pill_layout(px, rect, base_w, full_w, label_w, fitted_w, is_skull, t);
        let fill_color = 0xff00_0000 | (wp.color & 0x00ff_ffff);
        let border_color = if t > 0.05 { 0xffe8edf5 } else { 0xff101010 };
        draw.fill(
            [pill.left - 1.0, py - 5.0, pill.cur_w + 2.0, 10.0],
            border_color,
        );
        draw.fill([pill.left, py - 4.0, pill.cur_w, 8.0], fill_color);

        let clipped = draw
            .push_clip([pill.left, py - 4.0, pill.cur_w, 8.0])
            .is_ok();
        if is_skull {
            draw_skull_icon(draw, [pill.skull_cx, py], 8.0);
            let text_alpha = ((t - 0.15) / 0.5).clamp(0.0, 1.0);
            let a = (text_alpha * 255.0).round() as u32;
            if a >= 24 && !fitted.is_empty() {
                draw.text(
                    &fitted,
                    [pill.full_x, py - 4.0],
                    (a << 24) | 0x0020_1800,
                    false,
                );
            }
        } else {
            let short_alpha = (1.0 - t / 0.32).clamp(0.0, 1.0);
            let full_alpha = ((t - 0.12) / 0.42).clamp(0.0, 1.0);
            let sa = (short_alpha * 255.0).round() as u32;
            if sa >= 24 {
                draw.text(
                    label,
                    [pill.short_x, py - 4.0],
                    (sa << 24) | 0x0020_1800,
                    false,
                );
            }
            let fa = (full_alpha * 255.0).round() as u32;
            if fa >= 24 && !fitted.is_empty() {
                draw.text(
                    &fitted,
                    [pill.full_x, py - 4.0],
                    (fa << 24) | 0x0020_1800,
                    false,
                );
            }
        }
        if clipped {
            let _ = draw.pop_clip();
        }
    }
}

fn menu_header(menu: Menu, waypoints: &[Waypoint]) -> (Option<(&str, u32, WaypointIcon)>, String) {
    if let Some([wx, wz]) = menu.waypoint
        && let Some(dim) = menu.waypoint_dimension
        && let Some(wp) = waypoints
            .iter()
            .find(|w| w.dimension == dim && w.x == wx && w.z == wz)
    {
        return (
            Some((wp.name.as_str(), wp.color, wp.icon)),
            format!("X {}  Y {}  Z {}", wp.x, wp.y, wp.z),
        );
    }
    (None, format!("X {}  Z {}", menu.block[0], menu.block[1]))
}

fn menu_layout(
    host: &dyn ClientHost,
    [sw, sh]: [f32; 2],
    menu: Menu,
    items: &[(&'static str, MenuAction)],
    waypoints: &[Waypoint],
) -> ([f32; 4], Vec<[f32; 4]>, f32) {
    let measure = |s: &str| host.text_width(&mod_api::Text::literal(s)).unwrap_or(0) as f32;
    let (wp_header, coords_line) = menu_header(menu, waypoints);
    let mut width = 164.0_f32.max(measure(&coords_line) + 20.0);
    if let Some((name, _, _)) = wp_header {
        width = width.max(measure(name) + 32.0);
    }
    for (label, _) in items {
        width = width.max(measure(label) + 40.0);
    }
    width = width.min((sw - 12.0).max(164.0)).ceil();
    let header_h = if wp_header.is_some() {
        MENU_HEADER_WAYPOINT
    } else {
        MENU_HEADER_PLAIN
    };
    let rows_top = header_h + 4.0;
    let height = (rows_top + items.len() as f32 * MENU_ROW + MENU_PAD).ceil();
    let x = menu.at[0].min(sw - width - 6.0).max(6.0).round();
    let y = menu.at[1].min(sh - height - 6.0).max(6.0).round();
    let rows = (0..items.len())
        .map(|i| {
            [
                x + MENU_PAD,
                y + rows_top + i as f32 * MENU_ROW,
                width - MENU_PAD * 2.0,
                16.0,
            ]
        })
        .collect();
    ([x, y, width, height], rows, header_h)
}

fn read_lod_distance() -> Option<i32> {
    let path = crate::instance_dir()?.join("horizon-graphics.txt");
    let text = std::fs::read_to_string(path).ok()?;
    let mut lod_distance = None;
    let mut lod_enabled = true;
    for line in text.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        if key == "lodDistance" {
            if let Ok(parsed) = val.parse::<i32>() {
                lod_distance = Some(parsed);
            }
        } else if key == "farDetail" && val.eq_ignore_ascii_case("off") {
            lod_enabled = false;
        }
    }
    lod_enabled
        .then_some(lod_distance)
        .flatten()
        .filter(|&d| d > 0)
}

fn draw_line_quad(
    draw: &mut dyn DrawContext,
    a: [f32; 2],
    b: [f32; 2],
    thickness: f32,
    color: u32,
) {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len = dx.hypot(dy);
    if len < 0.25 {
        return;
    }
    let half = thickness * 0.5;
    let nx = -dy / len * half;
    let ny = dx / len * half;
    draw.quad(
        [
            [a[0] + nx, a[1] + ny],
            [b[0] + nx, b[1] + ny],
            [b[0] - nx, b[1] - ny],
            [a[0] - nx, a[1] - ny],
        ],
        color,
    );
}

fn point_segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let vx = b[0] - a[0];
    let vy = b[1] - a[1];
    let len_sq = vx * vx + vy * vy;
    if len_sq <= f32::EPSILON {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / len_sq).clamp(0.0, 1.0);
    let proj_x = a[0] + vx * t;
    let proj_y = a[1] + vy * t;
    (p[0] - proj_x).hypot(p[1] - proj_y)
}

#[allow(clippy::too_many_arguments)]
fn draw_minimap_render_borders(
    draw: &mut dyn DrawContext,
    st: &State,
    inner: [f32; 4],
    center: [f32; 2],
    bpp: f64,
    sin: f64,
    cos: f64,
    round: bool,
    round_radius: f32,
) {
    let chunk_cx = st.player_pos[0].div_euclid(16.0);
    let chunk_cz = st.player_pos[2].div_euclid(16.0);
    let center_blocks = [chunk_cx * 16.0 + 8.0, chunk_cz * 16.0 + 8.0];
    let chunk_radius = st.render_distance.max(2) + 1;
    let half_blocks = f64::from(chunk_radius) * 16.0;

    let project_pt = |wx: f64, wz: f64| -> [f32; 2] {
        let dx = (wx - st.player_pos[0]) / bpp;
        let dz = (wz - st.player_pos[2]) / bpp;
        [
            center[0] + (dx * cos + dz * sin) as f32,
            center[1] + (-dx * sin + dz * cos) as f32,
        ]
    };

    let draw_clipped_seg = |draw: &mut dyn DrawContext, a: [f32; 2], b: [f32; 2], color: u32| {
        if round {
            let da = (a[0] - center[0]).hypot(a[1] - center[1]);
            let db = (b[0] - center[0]).hypot(b[1] - center[1]);
            if da > round_radius && db > round_radius {
                return;
            }
        }
        draw_line_quad(draw, a, b, 1.25, color);
    };

    let clipped = draw.push_clip(inner).is_ok();
    // Chunk render square (subdivided so round clipping stays accurate).
    let corners = [
        [
            center_blocks[0] - half_blocks,
            center_blocks[1] - half_blocks,
        ],
        [
            center_blocks[0] + half_blocks,
            center_blocks[1] - half_blocks,
        ],
        [
            center_blocks[0] + half_blocks,
            center_blocks[1] + half_blocks,
        ],
        [
            center_blocks[0] - half_blocks,
            center_blocks[1] + half_blocks,
        ],
    ];
    const SUBDIVS: usize = 8;
    for edge in 0..4 {
        let p0 = corners[edge];
        let p1 = corners[(edge + 1) % 4];
        for s in 0..SUBDIVS {
            let t0 = s as f64 / SUBDIVS as f64;
            let t1 = (s + 1) as f64 / SUBDIVS as f64;
            let a = project_pt(p0[0] + (p1[0] - p0[0]) * t0, p0[1] + (p1[1] - p0[1]) * t0);
            let b = project_pt(p0[0] + (p1[0] - p0[0]) * t1, p0[1] + (p1[1] - p0[1]) * t1);
            draw_clipped_seg(draw, a, b, 0xd06ce89c);
        }
    }

    if let Some(lod_r) = st.lod_distance.filter(|&r| r > chunk_radius) {
        let lod_blocks = f64::from(lod_r) * 16.0;
        const STEPS: usize = 72;
        for i in 0..STEPS {
            let a0 = std::f64::consts::TAU * i as f64 / STEPS as f64;
            let a1 = std::f64::consts::TAU * (i + 1) as f64 / STEPS as f64;
            let p0 = project_pt(
                center_blocks[0] + a0.cos() * lod_blocks,
                center_blocks[1] + a0.sin() * lod_blocks,
            );
            let p1 = project_pt(
                center_blocks[0] + a1.cos() * lod_blocks,
                center_blocks[1] + a1.sin() * lod_blocks,
            );
            draw_clipped_seg(draw, p0, p1, 0xd070b8ff);
        }
    }
    if clipped {
        let _ = draw.pop_clip();
    }
}

fn draw_map_render_borders(
    draw: &mut dyn DrawContext,
    st: &State,
    view: &View,
    rect: [f32; 4],
    mouse: [f32; 2],
    allow_hover: bool,
) {
    let chunk_cx = st.player_pos[0].div_euclid(16.0);
    let chunk_cz = st.player_pos[2].div_euclid(16.0);
    let center_blocks = [chunk_cx * 16.0 + 8.0, chunk_cz * 16.0 + 8.0];
    let chunk_radius = st.render_distance.max(2) + 1;
    let half_blocks = f64::from(chunk_radius) * 16.0;

    let to_screen = |wx: f64, wz: f64| -> [f32; 2] {
        let p = view.screen_at([wx, wz]);
        [p[0] as f32, p[1] as f32]
    };

    let c0 = to_screen(
        center_blocks[0] - half_blocks,
        center_blocks[1] - half_blocks,
    );
    let c1 = to_screen(
        center_blocks[0] + half_blocks,
        center_blocks[1] - half_blocks,
    );
    let c2 = to_screen(
        center_blocks[0] + half_blocks,
        center_blocks[1] + half_blocks,
    );
    let c3 = to_screen(
        center_blocks[0] - half_blocks,
        center_blocks[1] + half_blocks,
    );
    let chunk_segs = [(c0, c1), (c1, c2), (c2, c3), (c3, c0)];

    let mut lod_segs: Vec<([f32; 2], [f32; 2])> = Vec::new();
    let lod_radius = st.lod_distance.filter(|&r| r > chunk_radius);
    if let Some(lod_r) = lod_radius {
        let lod_blocks = f64::from(lod_r) * 16.0;
        const STEPS: usize = 96;
        lod_segs.reserve(STEPS);
        for i in 0..STEPS {
            let a0 = std::f64::consts::TAU * i as f64 / STEPS as f64;
            let a1 = std::f64::consts::TAU * (i + 1) as f64 / STEPS as f64;
            lod_segs.push((
                to_screen(
                    center_blocks[0] + a0.cos() * lod_blocks,
                    center_blocks[1] + a0.sin() * lod_blocks,
                ),
                to_screen(
                    center_blocks[0] + a1.cos() * lod_blocks,
                    center_blocks[1] + a1.sin() * lod_blocks,
                ),
            ));
        }
    }

    let clipped = draw.push_clip(rect).is_ok();
    for &(a, b) in &chunk_segs {
        draw_line_quad(draw, a, b, 1.5, 0xd06ce89c);
    }
    for &(a, b) in &lod_segs {
        draw_line_quad(draw, a, b, 1.5, 0xd070b8ff);
    }
    if clipped {
        let _ = draw.pop_clip();
    }

    if !allow_hover || !inside(mouse, rect) {
        return;
    }
    let mut best: Option<(f32, String, u32)> = None;
    let chunk_dist = chunk_segs
        .iter()
        .map(|&(a, b)| point_segment_distance(mouse, a, b))
        .fold(f32::INFINITY, f32::min);
    if chunk_dist <= 8.0 {
        let text = tr(
            "Chunk render: {} chunks",
            "Прорисовка чанков: {} чанков",
            "Rendu des chunks : {} chunks",
            "Render de chunks: {} chunks",
            "Chunk-Sichtweite: {} Chunks",
        )
        .replace("{}", &chunk_radius.to_string());
        best = Some((chunk_dist, text, 0xff6ce89c));
    }
    if let Some(lod_r) = lod_radius {
        let lod_dist = lod_segs
            .iter()
            .map(|&(a, b)| point_segment_distance(mouse, a, b))
            .fold(f32::INFINITY, f32::min);
        if lod_dist <= 8.0 && best.as_ref().is_none_or(|(d, _, _)| lod_dist < *d) {
            let text = tr(
                "Actual render (LOD): {} chunks",
                "Фактическая прорисовка (LOD): {} чанков",
                "Rendu réel (LOD) : {} chunks",
                "Render real (LOD): {} chunks",
                "Tatsächliche Sichtweite (LOD): {} Chunks",
            )
            .replace("{}", &lod_r.to_string());
            best = Some((lod_dist, text, 0xff70b8ff));
        }
    }
    if let Some((_, text, accent)) = best {
        let tw = draw.text_width(&text);
        let box_w = (tw + 12.0).ceil();
        let box_h = 16.0;
        let bx = (mouse[0] + 10.0)
            .min((rect[0] + rect[2] - box_w - 4.0).max(rect[0] + 4.0))
            .round();
        let by = (mouse[1] - box_h - 6.0).max(rect[1] + 4.0).round();
        draw.fill([bx, by, box_w, box_h], 0xe010151d);
        draw.fill([bx, by, box_w, 1.0], accent);
        draw.fill([bx, by + box_h - 1.0, box_w, 1.0], accent);
        draw.fill([bx, by, 1.0, box_h], accent);
        draw.fill([bx + box_w - 1.0, by, 1.0, box_h], accent);
        draw.text(&text, [bx + 6.0, by + 4.0], 0xffffffff, true);
    }
}

fn localized_biome(host: &dyn ClientHost, id: &str) -> String {
    let path = id.split_once(':').map_or(id, |(_, p)| p);
    let key = format!("biome.minecraft.{path}");
    host.translate(&key)
        .unwrap_or_else(|| path.replace('_', " "))
}

fn inside(point: [f32; 2], rect: [f32; 4]) -> bool {
    point[0] >= rect[0]
        && point[1] >= rect[1]
        && point[0] < rect[0] + rect[2]
        && point[1] < rect[1] + rect[3]
}

fn fit_text(text: &str, max_width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        out.push(ch);
        if measure(&format!("{out}…")) > max_width {
            out.pop();
            break;
        }
    }
    if !out.is_empty() {
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// Refactored 2-column themed Mod Settings UI with visual color selector
// ---------------------------------------------------------------------------

const SETTINGS_HEADER_H: f32 = 32.0;
const SETTINGS_FOOTER_H: f32 = 36.0;
const SETTINGS_SECTION_H: f32 = 20.0;
const SETTINGS_BTN_H: f32 = 20.0;
const SETTINGS_BTN_PITCH: f32 = 24.0;
const SETTINGS_COLOR_H: f32 = 24.0;
const SETTINGS_COLOR_PITCH: f32 = 28.0;
const SETTINGS_SLIDER_H: f32 = 22.0;
const SETTINGS_SECTION_GAP: f32 = 10.0;

struct SettingsSection {
    title: &'static str,
    header_y: f32,
}

struct SettingsButtonItem {
    button_id: usize,
    rect: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlayerMarkerChoice {
    Classic,
    Arrow(runtime::minimap::ArrowStyle),
    Spear(runtime::minimap::SpearStyle),
}

impl PlayerMarkerChoice {
    const ALL: [Self; 11] = [
        Self::Classic,
        Self::Arrow(runtime::minimap::ArrowStyle::Standard),
        Self::Arrow(runtime::minimap::ArrowStyle::Spectral),
        Self::Arrow(runtime::minimap::ArrowStyle::Tipped),
        Self::Spear(runtime::minimap::SpearStyle::Wooden),
        Self::Spear(runtime::minimap::SpearStyle::Stone),
        Self::Spear(runtime::minimap::SpearStyle::Copper),
        Self::Spear(runtime::minimap::SpearStyle::Iron),
        Self::Spear(runtime::minimap::SpearStyle::Golden),
        Self::Spear(runtime::minimap::SpearStyle::Diamond),
        Self::Spear(runtime::minimap::SpearStyle::Netherite),
    ];

    fn from_settings(settings: &Settings) -> Self {
        match settings.player_marker {
            runtime::minimap::PlayerMarkerKind::Classic => Self::Classic,
            runtime::minimap::PlayerMarkerKind::Arrow => Self::Arrow(settings.player_arrow),
            runtime::minimap::PlayerMarkerKind::Spear => Self::Spear(settings.player_spear),
        }
    }

    fn label(self) -> String {
        match self {
            Self::Classic => runtime::minimap::PlayerMarkerKind::Classic.label().into(),
            Self::Arrow(style) => format!(
                "{}: {}",
                runtime::minimap::PlayerMarkerKind::Arrow.label(),
                style.label()
            ),
            Self::Spear(style) => format!(
                "{}: {}",
                runtime::minimap::PlayerMarkerKind::Spear.label(),
                style.label()
            ),
        }
    }
}

struct SettingsMarkerTile {
    choice: PlayerMarkerChoice,
    rect: [f32; 4],
}

struct SettingsColorRow {
    button_id: usize,
    /// Switch that shows or hides this mob category.
    toggle_id: usize,
    toggle_rect: [f32; 4],
    label: &'static str,
    row_rect: [f32; 4],
    swatches: [[f32; 4]; 8],
}

struct SettingsFriendChip {
    index: usize,
    rect: [f32; 4],
}

struct SettingsLayout {
    content_x: f32,
    content_w: f32,
    total_height: f32,
    sections: Vec<SettingsSection>,
    buttons: Vec<SettingsButtonItem>,
    marker_box: [f32; 4],
    markers: Vec<SettingsMarkerTile>,
    colors: Vec<SettingsColorRow>,
    friends_box: [f32; 4],
    friend_input_rect: [f32; 4],
    friend_add_rect: [f32; 4],
    friend_chips: Vec<SettingsFriendChip>,
    ram_slider: [f32; 4],
}

fn settings_layout(sw: f32, scroll_px: f32, friend_count: usize) -> SettingsLayout {
    let content_w = (sw - 40.0).clamp(260.0, 560.0).floor();
    let content_x = ((sw - content_w) * 0.5).floor();
    let col_gap = 8.0;
    let col_w = ((content_w - col_gap) * 0.5).floor();

    let mut sections = Vec::with_capacity(4);
    let mut buttons = Vec::with_capacity(24);
    let mut markers = Vec::with_capacity(PlayerMarkerChoice::ALL.len());
    let mut colors = Vec::with_capacity(3);

    let mut y = 8.0_f32;

    let push_grid = |title: &'static str,
                     ids: &[usize],
                     sections: &mut Vec<SettingsSection>,
                     buttons: &mut Vec<SettingsButtonItem>,
                     y: &mut f32| {
        sections.push(SettingsSection {
            title,
            header_y: SETTINGS_HEADER_H + *y - scroll_px,
        });
        *y += SETTINGS_SECTION_H + 4.0;
        for (idx, &id) in ids.iter().enumerate() {
            let col = idx % 2;
            let row = idx / 2;
            let bx = content_x + if col == 0 { 0.0 } else { col_w + col_gap };
            let by = SETTINGS_HEADER_H + *y + row as f32 * SETTINGS_BTN_PITCH - scroll_px;
            buttons.push(SettingsButtonItem {
                button_id: id,
                rect: [bx, by, col_w, SETTINGS_BTN_H],
            });
        }
        let rows = ids.len().div_ceil(2);
        *y += rows as f32 * SETTINGS_BTN_PITCH;
    };

    // 1. Minimap
    push_grid(
        tr("Minimap", "Миникарта", "Minicarte", "Minimapa", "Minikarte"),
        &[0, 1, 2, 3, 4, 5, 15, 16, 7],
        &mut sections,
        &mut buttons,
        &mut y,
    );
    // Visual player marker selector (Classic + 3 Arrows + 7 Spears)
    let tile_size = 26.0_f32;
    let tile_gap = 5.0_f32;
    let per_row = (((content_w - 12.0 + tile_gap) / (tile_size + tile_gap)).floor() as usize)
        .clamp(4, PlayerMarkerChoice::ALL.len());
    let marker_rows = PlayerMarkerChoice::ALL.len().div_ceil(per_row);
    let marker_box_h = 20.0 + marker_rows as f32 * (tile_size + tile_gap) + 3.0;
    let marker_box = [
        content_x,
        SETTINGS_HEADER_H + y - scroll_px,
        content_w,
        marker_box_h,
    ];
    for (idx, &choice) in PlayerMarkerChoice::ALL.iter().enumerate() {
        let row = idx / per_row;
        let col = idx % per_row;
        let row_items = (PlayerMarkerChoice::ALL.len() - row * per_row).min(per_row);
        let row_w = row_items as f32 * tile_size + (row_items.saturating_sub(1)) as f32 * tile_gap;
        let start_x = content_x + ((content_w - row_w) * 0.5).floor();
        let tx = start_x + col as f32 * (tile_size + tile_gap);
        let ty = marker_box[1] + 19.0 + row as f32 * (tile_size + tile_gap);
        markers.push(SettingsMarkerTile {
            choice,
            rect: [tx, ty, tile_size, tile_size],
        });
    }
    y += marker_box_h + SETTINGS_SECTION_GAP;

    // 2. Entities & Players
    push_grid(
        tr(
            "Entities & players",
            "Существа и игроки",
            "Entités et joueurs",
            "Entidades y jugadores",
            "Kreaturen & Spieler",
        ),
        &[26, 27, 32, 33],
        &mut sections,
        &mut buttons,
        &mut y,
    );
    let swatch_size = 18.0_f32;
    let swatch_gap = 4.0_f32;
    let swatches_total_w = 8.0 * swatch_size + 7.0 * swatch_gap;
    let swatch_start_x = (content_x + content_w - swatches_total_w - 6.0).max(content_x + 110.0);
    for (button_id, toggle_id, label) in [
        (
            28,
            34,
            tr("Hostile", "Враждебные", "Hostiles", "Hostiles", "Feindlich"),
        ),
        (
            29,
            35,
            tr("Neutral", "Нейтральные", "Neutres", "Neutrales", "Neutral"),
        ),
        (
            30,
            36,
            tr("Passive", "Мирные", "Passives", "Pacíficas", "Friedlich"),
        ),
    ] {
        let ry = SETTINGS_HEADER_H + y - scroll_px;
        let row_rect = [content_x, ry, content_w, SETTINGS_COLOR_H];
        let mut swatches = [[0.0_f32; 4]; 8];
        for (i, sw_rect) in swatches.iter_mut().enumerate() {
            *sw_rect = [
                swatch_start_x + i as f32 * (swatch_size + swatch_gap),
                ry + ((SETTINGS_COLOR_H - swatch_size) * 0.5).floor(),
                swatch_size,
                swatch_size,
            ];
        }
        colors.push(SettingsColorRow {
            button_id,
            toggle_id,
            toggle_rect: [
                content_x + 5.0,
                ry + ((SETTINGS_COLOR_H - 12.0) * 0.5).floor(),
                20.0,
                12.0,
            ],
            label,
            row_rect,
            swatches,
        });
        y += SETTINGS_COLOR_PITCH;
    }

    // Inline Friends list manager (input box + Add button + removable nickname chips)
    let chip_h = 18.0_f32;
    let chip_gap = 4.0_f32;
    let chips_per_row = ((content_w - 12.0) / 112.0).floor().clamp(2.0, 4.0) as usize;
    let chip_w = (((content_w - 12.0) - chip_gap * (chips_per_row.saturating_sub(1)) as f32)
        / chips_per_row as f32)
        .floor();
    let chip_rows = if friend_count == 0 {
        1
    } else {
        friend_count.div_ceil(chips_per_row)
    };
    let friends_box_h = 44.0 + chip_rows as f32 * (chip_h + chip_gap) + 4.0;
    let friends_box = [
        content_x,
        SETTINGS_HEADER_H + y - scroll_px,
        content_w,
        friends_box_h,
    ];
    let add_w = 72.0_f32;
    let friend_input_rect = [
        content_x + 6.0,
        friends_box[1] + 20.0,
        (content_w - 18.0 - add_w).max(80.0),
        18.0,
    ];
    let friend_add_rect = [
        friend_input_rect[0] + friend_input_rect[2] + 6.0,
        friends_box[1] + 20.0,
        add_w,
        18.0,
    ];
    let mut friend_chips = Vec::with_capacity(friend_count);
    for idx in 0..friend_count {
        let row = idx / chips_per_row;
        let col = idx % chips_per_row;
        let cx = content_x + 6.0 + col as f32 * (chip_w + chip_gap);
        let cy = friends_box[1] + 44.0 + row as f32 * (chip_h + chip_gap);
        friend_chips.push(SettingsFriendChip {
            index: idx,
            rect: [cx, cy, chip_w, chip_h],
        });
    }
    y += friends_box_h + SETTINGS_SECTION_GAP;

    // 3. Waypoints
    push_grid(
        tr(
            "Waypoints",
            "Вейпоинты",
            "Repères",
            "Marcadores",
            "Wegpunkte",
        ),
        &[13, 14, 17, 20, 11, 12],
        &mut sections,
        &mut buttons,
        &mut y,
    );
    y += SETTINGS_SECTION_GAP;

    // 4. World Map & Performance
    push_grid(
        tr(
            "World map & performance",
            "Карта мира и производительность",
            "Carte du monde et performances",
            "Mapa del mundo y rendimiento",
            "Weltkarte & Leistung",
        ),
        &[8, 9, 10, 24, 25, 31],
        &mut sections,
        &mut buttons,
        &mut y,
    );
    y += 2.0;
    let ram_slider = [
        content_x,
        SETTINGS_HEADER_H + y - scroll_px,
        content_w,
        SETTINGS_SLIDER_H,
    ];
    y += SETTINGS_SLIDER_H + 12.0;

    SettingsLayout {
        content_x,
        content_w,
        total_height: y,
        sections,
        buttons,
        marker_box,
        markers,
        colors,
        friends_box,
        friend_input_rect,
        friend_add_rect,
        friend_chips,
        ram_slider,
    }
}

fn settings_max_scroll(sw: f32, sh: f32, friend_count: usize) -> f32 {
    let viewport_h = (sh - SETTINGS_HEADER_H - SETTINGS_FOOTER_H).max(1.0);
    let total = settings_layout(sw, 0.0, friend_count).total_height;
    (total - viewport_h).max(0.0)
}

fn settings_footer_buttons(sw: f32, sh: f32) -> [[f32; 4]; 3] {
    let y = sh - 27.0;
    let gap = 8.0;
    let total_w = (sw - 32.0).clamp(260.0, 480.0);
    let w = ((total_w - gap * 2.0) / 3.0).floor();
    let x0 = ((sw - (w * 3.0 + gap * 2.0)) * 0.5).floor();
    [
        [x0, y, w, 20.0],
        [x0 + w + gap, y, w, 20.0],
        [x0 + (w + gap) * 2.0, y, w, 20.0],
    ]
}

fn settings_button_text(
    controller: &runtime::Controller,
    settings: &Settings,
    id: usize,
) -> String {
    let labels = controller.labels();
    if let Some(lbl) = labels.get(id) {
        return lbl.clone();
    }
    let val = settings.option_label(id).unwrap_or_default();
    let name = match id {
        20 => tr(
            "Waypoint letters",
            "Буквы вейпоинтов",
            "Lettres des repères",
            "Letras de marcadores",
            "Wegpunkt-Buchstaben",
        ),
        21 => tr(
            "Player marker",
            "Маркер игрока",
            "Marqueur du joueur",
            "Marcador del jugador",
            "Spielermarker",
        ),
        22 => tr(
            "Arrow style",
            "Стиль стрелы",
            "Style de flèche",
            "Estilo de flecha",
            "Pfeilstil",
        ),
        23 => tr(
            "Spear style",
            "Стиль копья",
            "Style de lance",
            "Estilo de lanza",
            "Speerstil",
        ),
        24 => tr(
            "Performance panel",
            "Панель производительности",
            "Panneau de performance",
            "Panel de rendimiento",
            "Leistungsanzeige",
        ),
        25 => tr(
            "Chunk & LOD borders",
            "Границы чанков и LOD",
            "Limites chunks/LOD",
            "Bordes chunks/LOD",
            "Chunk-/LOD-Grenzen",
        ),
        26 => tr(
            "Show entities",
            "Показывать существ",
            "Afficher les entités",
            "Mostrar entidades",
            "Kreaturen anzeigen",
        ),
        27 => tr(
            "Entity labels",
            "Подписи существ",
            "Noms des entités",
            "Nombres de entidades",
            "Kreaturnamen",
        ),
        31 => tr(
            "Far terrain",
            "Дальний рельеф",
            "Terrain lointain",
            "Terreno lejano",
            "Fern-Gelände",
        ),
        32 => tr("Show players", "Игроки", "Joueurs", "Jugadores", "Spieler"),
        33 => tr("Friends", "Друзья", "Amis", "Amigos", "Freunde"),
        _ => "",
    };
    format!("{name}: {val}")
}

fn select_player_marker(controller: &runtime::Controller, choice: PlayerMarkerChoice) {
    match choice {
        PlayerMarkerChoice::Classic => {
            if let Some(idx) = Settings::options(21)
                .iter()
                .position(|s| s.player_marker == runtime::minimap::PlayerMarkerKind::Classic)
            {
                controller.change_option(21, idx);
            }
        }
        PlayerMarkerChoice::Arrow(style) => {
            if let Some(idx) = Settings::options(22)
                .iter()
                .position(|s| s.player_arrow == style)
            {
                controller.change_option(22, idx);
            }
        }
        PlayerMarkerChoice::Spear(style) => {
            if let Some(idx) = Settings::options(23)
                .iter()
                .position(|s| s.player_spear == style)
            {
                controller.change_option(23, idx);
            }
        }
    }
}

fn select_entity_color(
    controller: &runtime::Controller,
    button: usize,
    color: runtime::minimap::EntityColor,
) {
    if let Some(idx) = Settings::options(button).iter().position(|s| match button {
        28 => s.entity_hostile_color == color,
        29 => s.entity_neutral_color == color,
        30 => s.entity_passive_color == color,
        _ => false,
    }) {
        controller.change_option(button, idx);
    }
}

fn draw_text_button(
    draw: &mut dyn DrawContext,
    rect: [f32; 4],
    label: &str,
    mouse: [f32; 2],
    enabled: bool,
    selected: bool,
) {
    let hovered = enabled && inside(mouse, rect);
    button_background(draw, rect, enabled, hovered || selected);
    let max_w = (rect[2] - 10.0).max(8.0);
    let fitted = fit_text(label, max_w, |s| draw.text_width(s));
    let tw = draw.text_width(&fitted);
    let tx = rect[0] + ((rect[2] - tw) * 0.5).max(5.0);
    let ty = rect[1] + ((rect[3] - 8.0) * 0.5).floor();
    let color = if !enabled {
        0xffa0a0a0
    } else if hovered || selected {
        0xffffffa0
    } else {
        0xffffffff
    };
    draw.text(&fitted, [tx, ty], color, true);
}

/// A sliding on/off switch. `active` is false while a parent option disables it.
fn draw_toggle_switch(
    draw: &mut dyn DrawContext,
    rect: [f32; 4],
    on: bool,
    active: bool,
    hovered: bool,
) {
    draw.fill(rect, if hovered { 0xffffffa0 } else { 0xff0a0d12 });
    let track = match (on, active) {
        (true, true) => 0xff3f9b4a,
        (true, false) => 0xff3a5a40,
        (false, _) => 0xff3a3f47,
    };
    draw.fill(
        [rect[0] + 1.0, rect[1] + 1.0, rect[2] - 2.0, rect[3] - 2.0],
        track,
    );
    let knob_w = 8.0;
    let knob_x = if on {
        rect[0] + rect[2] - knob_w
    } else {
        rect[0]
    };
    button_background(draw, [knob_x, rect[1], knob_w, rect[3]], true, hovered);
}

fn draw_settings_screen(
    draw: &mut dyn DrawContext,
    controller: &runtime::Controller,
    st: &mut State,
    settings: &Settings,
    mouse: [f32; 2],
) {
    let [sw, sh] = draw.size();
    st.friends = controller.friends();
    let max_scroll = settings_max_scroll(sw, sh, st.friends.len());
    st.settings_scroll_px = st.settings_scroll_px.clamp(0.0, max_scroll);
    let layout = settings_layout(sw, st.settings_scroll_px, st.friends.len());

    // Full backdrop
    draw.draw_menu_background([0.0, 0.0, sw, sh], false);
    draw.fill(
        [
            0.0,
            SETTINGS_HEADER_H,
            sw,
            sh - SETTINGS_HEADER_H - SETTINGS_FOOTER_H,
        ],
        0x55000000,
    );

    // Scrollable body
    let viewport = [
        0.0,
        SETTINGS_HEADER_H,
        sw,
        (sh - SETTINGS_HEADER_H - SETTINGS_FOOTER_H).max(1.0),
    ];
    let clipped = draw.push_clip(viewport).is_ok();
    let mouse_in_body = inside(mouse, viewport);

    // Section headers
    for sec in &layout.sections {
        if sec.header_y + SETTINGS_SECTION_H < SETTINGS_HEADER_H
            || sec.header_y > sh - SETTINGS_FOOTER_H
        {
            continue;
        }
        draw.text(
            sec.title,
            [layout.content_x + 2.0, sec.header_y + 6.0],
            CHUNK_ACCENT,
            true,
        );
        draw.fill(
            [
                layout.content_x,
                sec.header_y + SETTINGS_SECTION_H - 1.0,
                layout.content_w,
                1.0,
            ],
            0x55ffffff,
        );
    }

    // 2-column buttons
    let body_mouse = if mouse_in_body { mouse } else { [-1.0, -1.0] };
    for item in &layout.buttons {
        if item.rect[1] + item.rect[3] < SETTINGS_HEADER_H || item.rect[1] > sh - SETTINGS_FOOTER_H
        {
            continue;
        }
        let label = settings_button_text(controller, settings, item.button_id);
        draw_text_button(draw, item.rect, &label, body_mouse, true, false);
    }

    // Visual player marker selector (Classic + 3 Arrows + 7 Spears)
    let mb = layout.marker_box;
    if mb[1] + mb[3] >= SETTINGS_HEADER_H && mb[1] <= sh - SETTINGS_FOOTER_H {
        draw.fill(mb, 0x6612161d);
        draw.fill([mb[0], mb[1], mb[2], 1.0], 0x33ffffff);
        draw.fill([mb[0], mb[1] + mb[3] - 1.0, mb[2], 1.0], 0x33ffffff);
        let active_choice = PlayerMarkerChoice::from_settings(settings);
        let hovered_choice = layout
            .markers
            .iter()
            .find(|t| mouse_in_body && inside(mouse, t.rect))
            .map(|t| t.choice);
        let shown_choice = hovered_choice.unwrap_or(active_choice);
        let header_lbl = tr(
            "Player marker",
            "Маркер игрока",
            "Marqueur du joueur",
            "Marcador del jugador",
            "Spielermarker",
        );
        draw.text(header_lbl, [mb[0] + 6.0, mb[1] + 5.0], INFO_TEXT, true);
        let active_lbl = shown_choice.label();
        let active_w = draw.text_width(&active_lbl);
        draw.text(
            &active_lbl,
            [
                (mb[0] + mb[2] - active_w - 6.0).max(mb[0] + 100.0),
                mb[1] + 5.0,
            ],
            if hovered_choice.is_some() {
                0xffffffa0
            } else {
                CHUNK_ACCENT
            },
            true,
        );
        let preview_fwd = [
            std::f32::consts::FRAC_1_SQRT_2,
            -std::f32::consts::FRAC_1_SQRT_2,
        ];
        for tile in &layout.markers {
            let r = tile.rect;
            let selected = tile.choice == active_choice;
            let hovered = mouse_in_body && inside(mouse, r);
            let border = if selected {
                0xffffffff
            } else if hovered {
                0xffffffa0
            } else {
                0xaa0a0d12
            };
            let bg = if selected {
                0xaa2e4058
            } else if hovered {
                0x99242c38
            } else {
                0x88141820
            };
            draw.fill(r, border);
            let pad = if selected { 2.0 } else { 1.0 };
            draw.fill(
                [
                    r[0] + pad,
                    r[1] + pad,
                    (r[2] - pad * 2.0).max(1.0),
                    (r[3] - pad * 2.0).max(1.0),
                ],
                bg,
            );
            let center = [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5];
            match tile.choice {
                PlayerMarkerChoice::Classic => {
                    draw_classic_arrow_sized(draw, center, preview_fwd, PLAYER_ARROW, 12.0);
                }
                PlayerMarkerChoice::Arrow(style) => {
                    appearance::player_marker_preview(
                        draw,
                        runtime::minimap::PlayerMarkerKind::Arrow,
                        style,
                        settings.player_spear,
                        center,
                        preview_fwd,
                        18.0,
                        MarkerShade::Normal,
                    );
                }
                PlayerMarkerChoice::Spear(style) => {
                    appearance::player_marker_preview(
                        draw,
                        runtime::minimap::PlayerMarkerKind::Spear,
                        settings.player_arrow,
                        style,
                        center,
                        preview_fwd,
                        18.0,
                        MarkerShade::Normal,
                    );
                }
            }
        }
    }

    // Visual entity color selector rows
    for row in &layout.colors {
        if row.row_rect[1] + row.row_rect[3] < SETTINGS_HEADER_H
            || row.row_rect[1] > sh - SETTINGS_FOOTER_H
        {
            continue;
        }
        let active_color = match row.button_id {
            28 => settings.entity_hostile_color,
            29 => settings.entity_neutral_color,
            _ => settings.entity_passive_color,
        };
        draw.fill(row.row_rect, 0x6612161d);
        draw.fill(
            [row.row_rect[0], row.row_rect[1], row.row_rect[2], 1.0],
            0x33ffffff,
        );
        draw.fill(
            [
                row.row_rect[0],
                row.row_rect[1] + row.row_rect[3] - 1.0,
                row.row_rect[2],
                1.0,
            ],
            0x33ffffff,
        );
        let (shown, disposition) = match row.toggle_id {
            34 => (
                settings.show_hostile_mobs,
                runtime::EntityDisposition::Hostile,
            ),
            35 => (
                settings.show_neutral_mobs,
                runtime::EntityDisposition::Neutral,
            ),
            _ => (
                settings.show_passive_mobs,
                runtime::EntityDisposition::Passive,
            ),
        };
        let visible = settings.shows_mob(disposition);
        draw_toggle_switch(
            draw,
            row.toggle_rect,
            shown,
            settings.show_entities,
            mouse_in_body && inside(mouse, row.toggle_rect),
        );
        // Live diamond preview in the selected color, grey while hidden
        draw_entity_diamond(
            draw,
            [
                row.row_rect[0] + 34.0,
                row.row_rect[1] + row.row_rect[3] * 0.5,
            ],
            if visible {
                0xff00_0000 | active_color.rgb()
            } else {
                INFO_MUTED
            },
            runtime::EntityElevation::Same,
        );
        draw.text(
            row.label,
            [row.row_rect[0] + 42.0, row.row_rect[1] + 8.0],
            if visible { INFO_TEXT } else { INFO_MUTED },
            true,
        );
        let label_w = draw.text_width(row.label);
        let color_name_x = row.row_rect[0] + 50.0 + label_w;
        if color_name_x + 40.0 < row.swatches[0][0] {
            draw.text(
                active_color.label(),
                [color_name_x, row.row_rect[1] + 8.0],
                0xff00_0000 | active_color.rgb(),
                true,
            );
        }
        // 8 clickable color swatches
        for (i, &sw_rect) in row.swatches.iter().enumerate() {
            let c = runtime::minimap::EntityColor::ALL[i];
            let selected = c == active_color;
            let hovered = mouse_in_body && inside(mouse, sw_rect);
            let outer_border = if selected {
                0xffffffff
            } else if hovered {
                0xffffffa0
            } else {
                0xcc0a0d12
            };
            draw.fill(sw_rect, outer_border);
            let pad = if selected { 2.0 } else { 1.0 };
            draw.fill(
                [
                    sw_rect[0] + pad,
                    sw_rect[1] + pad,
                    (sw_rect[2] - pad * 2.0).max(1.0),
                    (sw_rect[3] - pad * 2.0).max(1.0),
                ],
                0xff00_0000 | c.rgb(),
            );
        }
    }

    // Inline Friends list box (nickname input + Add button + removable chips)
    let fb = layout.friends_box;
    if fb[1] + fb[3] >= SETTINGS_HEADER_H && fb[1] <= sh - SETTINGS_FOOTER_H {
        draw.fill(fb, 0x6612161d);
        draw.fill([fb[0], fb[1], fb[2], 1.0], 0x33ffffff);
        draw.fill([fb[0], fb[1] + fb[3] - 1.0, fb[2], 1.0], 0x33ffffff);
        let header = format!(
            "{} ({})",
            tr(
                "Friends list",
                "Список друзей",
                "Liste d’amis",
                "Lista de amigos",
                "Freundesliste",
            ),
            st.friends.len()
        );
        draw.text(&header, [fb[0] + 6.0, fb[1] + 5.0], INFO_TEXT, true);
        let mode_label = settings.friend_display.label();
        let mode_w = draw.text_width(mode_label);
        let mode_color = match settings.friend_display {
            runtime::minimap::FriendDisplay::Green => 0xff7cff8e,
            runtime::minimap::FriendDisplay::Hidden => INFO_MUTED,
        };
        draw.text(
            mode_label,
            [fb[0] + fb[2] - mode_w - 6.0, fb[1] + 5.0],
            mode_color,
            true,
        );
        vanilla_text_field(draw, layout.friend_input_rect, st.friend_input_focused);
        let field_max_w = (layout.friend_input_rect[2] - 8.0).max(16.0);
        if st.friend_input.is_empty() && !st.friend_input_focused {
            let hint = fit_text(
                tr(
                    "Enter friend nickname…",
                    "Введите никнейм друга…",
                    "Pseudo d’un ami…",
                    "Nombre del amigo…",
                    "Freundesname eingeben…",
                ),
                field_max_w,
                |s| draw.text_width(s),
            );
            draw.text(
                &hint,
                [
                    layout.friend_input_rect[0] + 4.0,
                    layout.friend_input_rect[1] + 5.0,
                ],
                INFO_MUTED,
                true,
            );
        } else {
            let shown = if st.friend_input_focused {
                format!("{}_", st.friend_input)
            } else {
                st.friend_input.clone()
            };
            let fitted = fit_text(&shown, field_max_w, |s| draw.text_width(s));
            draw.text(
                &fitted,
                [
                    layout.friend_input_rect[0] + 4.0,
                    layout.friend_input_rect[1] + 5.0,
                ],
                0xffffffff,
                true,
            );
        }
        let can_add = runtime::normalize_friend_name(&st.friend_input).is_some()
            && !runtime::is_friend_name(&st.friends, &st.friend_input)
            && st.friends.len() < runtime::MAX_FRIENDS;
        let add_hovered = mouse_in_body && inside(mouse, layout.friend_add_rect);
        button_background(
            draw,
            layout.friend_add_rect,
            can_add,
            can_add && add_hovered,
        );
        let add_text = tr("Add", "Добавить", "Ajouter", "Añadir", "Hinzuf.");
        let add_fitted = fit_text(add_text, (layout.friend_add_rect[2] - 8.0).max(8.0), |s| {
            draw.text_width(s)
        });
        let add_tw = draw.text_width(&add_fitted);
        draw.text(
            &add_fitted,
            [
                layout.friend_add_rect[0] + (layout.friend_add_rect[2] - add_tw) * 0.5,
                layout.friend_add_rect[1] + 5.0,
            ],
            if can_add { 0xffffffff } else { 0xffa0a0a0 },
            true,
        );
        if st.friends.is_empty() {
            let empty = tr(
                "No friends added yet",
                "Друзья ещё не добавлены",
                "Aucun ami ajouté",
                "Aún no hay amigos",
                "Noch keine Freunde hinzugefügt",
            );
            draw.text(&empty, [fb[0] + 8.0, fb[1] + 49.0], INFO_MUTED, true);
        } else {
            for chip in &layout.friend_chips {
                let Some(name) = st.friends.get(chip.index) else {
                    continue;
                };
                let hovered = mouse_in_body && inside(mouse, chip.rect);
                let border = if hovered {
                    0xffff8080
                } else if settings.friend_display == runtime::minimap::FriendDisplay::Green {
                    0xcc3ee05e
                } else {
                    0x889098a6
                };
                draw.fill(chip.rect, border);
                draw.fill(
                    [
                        chip.rect[0] + 1.0,
                        chip.rect[1] + 1.0,
                        chip.rect[2] - 2.0,
                        chip.rect[3] - 2.0,
                    ],
                    if hovered { 0xd832181c } else { 0xd8141a22 },
                );
                let label = fit_text(name, (chip.rect[2] - 18.0).max(16.0), |s| {
                    draw.text_width(s)
                });
                let text_color = if hovered {
                    0xffffb8b8
                } else if settings.friend_display == runtime::minimap::FriendDisplay::Green {
                    0xff7cff8e
                } else {
                    INFO_MUTED
                };
                draw.text(
                    &label,
                    [chip.rect[0] + 5.0, chip.rect[1] + 5.0],
                    text_color,
                    true,
                );
                draw.text(
                    "×",
                    [chip.rect[0] + chip.rect[2] - 10.0, chip.rect[1] + 5.0],
                    if hovered { 0xffff6666 } else { INFO_MUTED },
                    true,
                );
            }
        }
    }

    // Interactive Map RAM slider
    let sr = layout.ram_slider;
    if sr[1] + sr[3] >= SETTINGS_HEADER_H && sr[1] <= sh - SETTINGS_FOOTER_H {
        let hovered = (mouse_in_body && inside(mouse, sr)) || st.settings_ram_dragging;
        draw.gui_nine_slice("gui/sprites/widget/slider", sr, u32::MAX);
        let t = ((f32::from(settings.cache_ram_mib) - 16.0) / (512.0 - 16.0)).clamp(0.0, 1.0);
        let handle_w = 8.0_f32;
        let handle_x = sr[0] + t * (sr[2] - handle_w);
        let handle_sprite = if hovered {
            "gui/sprites/widget/slider_handle_highlighted"
        } else {
            "gui/sprites/widget/slider_handle"
        };
        draw.gui_nine_slice(handle_sprite, [handle_x, sr[1], handle_w, sr[3]], u32::MAX);
        let ram_label = format!(
            "{}: {} {}",
            tr(
                "Map RAM",
                "Память карты",
                "RAM carte",
                "RAM del mapa",
                "Karten-RAM",
            ),
            settings.cache_ram_mib,
            tr("MiB", "МиБ", "Mio", "MiB", "MiB")
        );
        let tw = draw.text_width(&ram_label);
        draw.text(
            &ram_label,
            [sr[0] + (sr[2] - tw) * 0.5, sr[1] + 7.0],
            if hovered { 0xffffffa0 } else { INFO_TEXT },
            true,
        );
    }

    // Scrollbar
    if max_scroll > 0.5 {
        let track_x = (layout.content_x + layout.content_w + 6.0).min(sw - 8.0);
        let track_y = SETTINGS_HEADER_H + 4.0;
        let track_h = (viewport[3] - 8.0).max(16.0);
        draw.fill([track_x, track_y, 5.0, track_h], 0x66000000);
        let thumb_h = (track_h * (viewport[3] / layout.total_height)).clamp(20.0, track_h);
        let thumb_y = track_y + (track_h - thumb_h) * (st.settings_scroll_px / max_scroll);
        draw.fill([track_x, thumb_y, 5.0, thumb_h], 0xccbfc7d5);
    }

    if clipped {
        let _ = draw.pop_clip();
    }

    // Header bar
    draw.draw_menu_background([0.0, 0.0, sw, SETTINGS_HEADER_H], true);
    draw.tiled_sprite(
        "gui/inworld_header_separator",
        [0.0, SETTINGS_HEADER_H, sw, 2.0],
        32.0,
        u32::MAX,
    );
    let title = tr(
        "Map Settings",
        "Настройки карты",
        "Réglages de la carte",
        "Ajustes del mapa",
        "Karteneinstellungen",
    );
    let title_w = draw.text_width(title);
    draw.text(title, [(sw - title_w) * 0.5, 12.0], INFO_TEXT, true);

    // Footer bar
    draw.draw_menu_background([0.0, sh - SETTINGS_FOOTER_H, sw, SETTINGS_FOOTER_H], true);
    draw.tiled_sprite(
        "gui/inworld_footer_separator",
        [0.0, sh - SETTINGS_FOOTER_H - 2.0, sw, 2.0],
        32.0,
        u32::MAX,
    );
    let [caches_btn, reset_btn, done_btn] = settings_footer_buttons(sw, sh);
    draw_button(
        draw,
        ButtonIcon::Cache,
        caches_btn,
        tr(
            "Saved maps…",
            "Сохранённые карты…",
            "Cartes enregistrées…",
            "Mapas guardados…",
            "Gespeicherte Karten…",
        ),
        mouse,
        true,
    );
    let reset_label = if st.settings_confirm_reset {
        tr(
            "Confirm reset?",
            "Сбросить?",
            "Confirmer ?",
            "¿Confirmar?",
            "Bestätigen?",
        )
    } else {
        tr(
            "Reset",
            "Сбросить",
            "Réinitialiser",
            "Restablecer",
            "Zurücksetzen",
        )
    };
    draw_button(
        draw,
        ButtonIcon::Refresh,
        reset_btn,
        reset_label,
        mouse,
        true,
    );
    draw_button(
        draw,
        ButtonIcon::Back,
        done_btn,
        tr("Done", "Готово", "Terminé", "Hecho", "Fertig"),
        mouse,
        true,
    );
}

fn submit_friend_input(controller: &runtime::Controller, st: &mut State) {
    if controller.add_friend(&st.friend_input) {
        st.friends = controller.friends();
        st.friend_input.clear();
    }
}

fn settings_update_ram_from_mouse(
    controller: &runtime::Controller,
    st: &State,
    mouse_x: f32,
    size: [f32; 2],
) {
    let layout = settings_layout(size[0], st.settings_scroll_px, st.friends.len());
    let sr = layout.ram_slider;
    let t = ((mouse_x - sr[0]) / sr[2].max(1.0)).clamp(0.0, 1.0);
    // Snap to 16 MiB increments across 16..=512 MiB
    let raw = 16.0 + t * (512.0 - 16.0);
    let snapped = ((raw / 16.0).round() as u16 * 16).clamp(16, 512);
    controller.set_cache_ram_mib(snapped);
}

fn settings_press(
    controller: &runtime::Controller,
    st: &mut State,
    mouse: [f32; 2],
    size: [f32; 2],
    button: i32,
) {
    if button != 0 {
        return;
    }
    st.settings_ram_dragging = false;
    let [sw, sh] = size;

    // Footer buttons take precedence
    let [caches_btn, reset_btn, done_btn] = settings_footer_buttons(sw, sh);
    if inside(mouse, caches_btn) {
        st.settings_confirm_reset = false;
        st.friend_input_focused = false;
        runtime::set_text_input(false);
        let keep_title = st.caches.title_open;
        show_cache_manager(controller, st, keep_title);
        return;
    }
    if inside(mouse, reset_btn) {
        st.friend_input_focused = false;
        runtime::set_text_input(false);
        if st.settings_confirm_reset {
            controller.click(6);
            st.settings_confirm_reset = false;
        } else {
            st.settings_confirm_reset = true;
        }
        return;
    }
    if inside(mouse, done_btn) {
        st.settings_confirm_reset = false;
        st.friend_input_focused = false;
        runtime::set_text_input(false);
        if st.caches.title_open {
            st.caches.title_open = false;
        } else if st.settings_return_to_map {
            st.mode = Mode::Map;
        }
        return;
    }

    st.settings_confirm_reset = false;
    let viewport = [
        0.0,
        SETTINGS_HEADER_H,
        sw,
        (sh - SETTINGS_HEADER_H - SETTINGS_FOOTER_H).max(1.0),
    ];
    if !inside(mouse, viewport) {
        st.friend_input_focused = false;
        runtime::set_text_input(false);
        return;
    }

    let layout = settings_layout(sw, st.settings_scroll_px, st.friends.len());

    // Friends text input & Add button & removable chips
    if inside(mouse, layout.friend_input_rect) {
        st.friend_input_focused = true;
        runtime::set_text_input(true);
        return;
    }
    st.friend_input_focused = false;
    runtime::set_text_input(false);
    if inside(mouse, layout.friend_add_rect) {
        submit_friend_input(controller, st);
        return;
    }
    for chip in &layout.friend_chips {
        if inside(mouse, chip.rect) {
            if let Some(name) = st.friends.get(chip.index).cloned() {
                controller.remove_friend(&name);
                st.friends = controller.friends();
            }
            return;
        }
    }

    // 2-column setting buttons
    for item in &layout.buttons {
        if inside(mouse, item.rect) {
            controller.click(item.button_id);
            return;
        }
    }

    // Visual player marker tiles
    for tile in &layout.markers {
        if inside(mouse, tile.rect) {
            select_player_marker(controller, tile.choice);
            return;
        }
    }

    // Visual entity color swatches
    for row in &layout.colors {
        if inside(mouse, row.toggle_rect) {
            controller.click(row.toggle_id);
            return;
        }
        for (i, &sw_rect) in row.swatches.iter().enumerate() {
            if inside(mouse, sw_rect) {
                let color = runtime::minimap::EntityColor::ALL[i];
                select_entity_color(controller, row.button_id, color);
                return;
            }
        }
        // Clicking the row label itself cycles the color
        if inside(mouse, row.row_rect) {
            controller.click(row.button_id);
            return;
        }
    }

    // Map RAM slider
    if inside(mouse, layout.ram_slider) {
        st.settings_ram_dragging = true;
        settings_update_ram_from_mouse(controller, st, mouse[0], size);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_zoom_scales_cleanly_across_zoom_range() {
        assert_eq!(format_zoom(1.0), "1.0x");
        assert_eq!(format_zoom(0.5), "2.0x");
        assert_eq!(format_zoom(0.1), "10x");
        assert_eq!(format_zoom(2.0), "0.50x");
        assert_eq!(format_zoom(4.0), "0.25x");
    }

    #[test]
    fn maps_centre_on_the_player_in_every_shown_dimension() {
        let at = [247.5, 70.0, -4.25];
        let (overworld, nether, end) = (Dimension::Overworld, Dimension::Nether, Dimension::End);
        assert_eq!(player_centre(nether, nether, at), [247.5, -4.25]);
        assert_eq!(player_centre(nether, overworld, at), [1980.0, -34.0]);
        assert_eq!(player_centre(nether, end, at), [1980.0, -34.0]);
        assert_eq!(
            player_centre(overworld, nether, [1980.0, 70.0, -34.0]),
            [247.5, -4.25]
        );
    }

    #[test]
    fn world_map_keeps_its_place_when_the_shown_dimension_changes() {
        let mut st = State::default();
        st.camera.snap([247.5, -4.25]);
        st.camera_dimension = Dimension::Nether;
        show_camera_in(&mut st, Dimension::Overworld);
        assert_eq!(st.camera.center, [1980.0, -34.0]);
        assert_eq!(st.camera.target, [1980.0, -34.0]);
        // The same dimension leaves a pan in flight alone.
        st.camera.pan([-10.0, 0.0]);
        show_camera_in(&mut st, Dimension::Overworld);
        assert_eq!(st.camera.center, [1980.0, -34.0]);
        assert_eq!(st.camera.target, [1990.0, -34.0]);
        show_camera_in(&mut st, Dimension::Nether);
        assert_eq!(st.camera.center, [248.75, -4.25]);
    }

    #[test]
    fn two_letter_waypoint_label_expands_marker_frame_width() {
        let one_letter = waypoint_marker_half_w(false, 5.0, false);
        let two_letters = waypoint_marker_half_w(false, 12.0, false);
        assert_eq!(one_letter, 5.0);
        assert!(two_letters * 2.0 >= 14.0);
        let compact_two = waypoint_marker_half_w(false, 11.0, true);
        assert!(compact_two * 2.0 >= 13.0);
    }

    #[test]
    fn waypoint_at_screen_selects_markers_when_zoomed_out() {
        let wp = Waypoint {
            world: "save:test".into(),
            name: "Base Camp".into(),
            dimension: Dimension::Overworld,
            x: 100,
            y: 64,
            z: -40,
            color: 0xffaa00,
            icon: WaypointIcon::Letter,
            biome: None,
            show_3d: true,
            temporary: false,
        };
        let rect = [0.0, 0.0, 800.0, 400.0];
        let view = View {
            session: 1,
            dimension: Dimension::Overworld,
            layer: Layer::Surface,
            center: [100.0, -40.0],
            span: [3200.0, 1600.0], // 4 blocks per pixel
            width: 800,
            height: 400,
            angle: 0.0,
            round: false,
            large: true,
        };
        // Marker sits at screen center (400, 200). Clicking 4px away = 16 blocks away!
        let hit = waypoint_at_screen(
            std::slice::from_ref(&wp),
            &["BC".to_owned()],
            Dimension::Overworld,
            &view,
            rect,
            [404.0, 202.0],
            |s| s.len() as f32 * 6.0,
        );
        assert!(hit.is_some());
        assert_eq!(hit.unwrap().name, "Base Camp");

        // Sharing from that marker's menu sends the waypoint itself, not the
        // block under the pointer.
        let mut menu = Menu {
            at: [404.0, 202.0],
            block: [116, -32],
            dimension: Dimension::Overworld,
            height: Some(70),
            height_approximate: false,
            waypoint: Some([100, -40]),
            waypoint_dimension: Some(Dimension::Overworld),
        };
        let points = std::slice::from_ref(&wp);
        assert_eq!(
            shared_point(&menu, points),
            SharedWaypoint::from_waypoint(&wp)
        );
        menu.waypoint = None;
        let block = shared_point(&menu, points);
        assert_eq!((block.x, block.y, block.z), (116, Some(70), -32));
    }

    #[test]
    fn the_share_dialog_names_the_place_instead_of_the_encoded_message() {
        let mut point = SharedWaypoint {
            dimension: Dimension::Nether,
            x: 14100,
            y: Some(64),
            z: -3959,
            color: 0xffd24a,
            name: "Base".into(),
        };
        let label = Dimension::Nether.label();
        assert_eq!(
            share_place(&point),
            format!("{label}  X 14100  Y 64  Z -3959")
        );
        point.y = None;
        assert_eq!(
            share_place(&point),
            format!("{label}  X 14100  Y ~  Z -3959")
        );
        // The button for all players, the list and Cancel never overlap.
        for size in [[320.0, 240.0], [640.0, 360.0], [200.0, 150.0]] {
            let panel = ShareDialog::panel(size);
            let all = ShareDialog::all(panel);
            let first = ShareDialog::player(panel, 0);
            assert!(all[1] >= panel[1] + 9.0 + 30.0 + 9.0);
            assert!(all[1] + all[3] <= first[1]);
            let rows = ShareDialog::visible_rows(panel);
            assert!(rows > 0);
            let last = ShareDialog::player(panel, rows - 1);
            assert!(last[1] + last[3] <= ShareDialog::cancel(panel)[1]);
        }
    }

    #[test]
    fn waypoint_hover_expansion_is_refresh_rate_independent() {
        let key = (Dimension::Overworld, 10, -20);
        let mut hz60 = HoverTooltip::default();
        for _ in 0..6 {
            hz60.advance(Some(key), 1.0 / 60.0);
        }
        let mut hz240 = HoverTooltip::default();
        for _ in 0..24 {
            hz240.advance(Some(key), 1.0 / 240.0);
        }
        let a = hz60.progress[&key];
        let b = hz240.progress[&key];
        assert!(
            (a - b).abs() < 0.001,
            "60Hz ({a}) and 240Hz ({b}) diverged after 100ms"
        );
        assert!(a > 0.75 && a < 0.85, "unexpected 100ms progress {a}");
    }

    #[test]
    fn waypoint_pill_text_anchors_never_jitter_during_expansion() {
        let rect = [0.0, 0.0, 800.0, 400.0];
        let mut prev_left = f32::INFINITY;
        let mut prev_right = f32::NEG_INFINITY;
        let first = waypoint_pill_layout(400.0, rect, 10.0, 79.0, 5.0, 71.0, false, 0.0);
        for step in 0..=100 {
            let t = step as f32 / 100.0;
            let p = waypoint_pill_layout(400.0, rect, 10.0, 79.0, 5.0, 71.0, false, t);
            assert_eq!(p.short_x, first.short_x, "short_x jittered at t={t}");
            assert_eq!(p.full_x, first.full_x, "full_x jittered at t={t}");
            assert!(p.left <= prev_left, "left moved backwards at t={t}");
            assert!(
                p.left + p.cur_w >= prev_right,
                "right moved backwards at t={t}"
            );
            prev_left = p.left;
            prev_right = p.left + p.cur_w;
        }
    }

    #[test]
    fn ram_bar_segments_stack_cleanly_within_bar_width() {
        let mib = 1024 * 1024;
        let segs = ram_bar_segments(200.0, 64 * mib, [32 * mib, 16 * mib, 8 * mib]);
        assert!((segs[0].0 - 0.0).abs() < 0.01 && (segs[0].1 - 100.0).abs() < 0.01);
        assert!((segs[1].0 - 100.0).abs() < 0.01 && (segs[1].1 - 50.0).abs() < 0.01);
        assert!((segs[2].0 - 150.0).abs() < 0.01 && (segs[2].1 - 25.0).abs() < 0.01);

        // Overflowing pools clamp to bar_w without overlapping.
        let clamped = ram_bar_segments(100.0, 64 * mib, [50 * mib, 30 * mib, 20 * mib]);
        let total_w: f32 = clamped.iter().map(|(_, w)| *w).sum();
        assert!((total_w - 100.0).abs() < 0.01);
        assert_eq!(clamped[2].1, 0.0);

        // Zero pools take no width.
        let sparse = ram_bar_segments(100.0, 64 * mib, [32 * mib, 0, 16 * mib]);
        assert!((sparse[0].1 - 50.0).abs() < 0.01);
        assert_eq!(sparse[1].1, 0.0);
        assert!((sparse[2].0 - 50.0).abs() < 0.01 && (sparse[2].1 - 25.0).abs() < 0.01);
    }

    /// Label widths of the default font, in the order the toolbar takes them.
    const TOOLBAR_LABELS: [([f32; 4], f32, f32); 2] = [
        ([34.0, 53.0, 35.0, 18.0], 43.0, 61.0),
        ([40.0, 50.0, 35.0, 24.0], 69.0, 108.0),
    ];

    #[test]
    fn map_toolbar_buttons_never_overlap_at_any_window_width() {
        for (tabs, settings, cache) in TOOLBAR_LABELS {
            for width in (160..=1000).map(|w| w as f32 + 0.5) {
                let bar = map_toolbar(width, tabs, settings, cache);
                let mut end = 4.0;
                for rect in bar.tabs.into_iter().chain([bar.settings, bar.cache]) {
                    assert!(rect[0] >= end + 4.0 - 0.01, "overlap at {width}: {bar:?}");
                    assert!(rect[2] >= 16.0, "button too small at {width}: {bar:?}");
                    end = rect[0] + rect[2];
                }
                assert!(end <= width - 8.0 + 0.01, "off screen at {width}: {bar:?}");
            }
        }
    }

    #[test]
    fn map_toolbar_keeps_labels_until_they_no_longer_fit() {
        let (tabs, settings, cache) = TOOLBAR_LABELS[0];
        let bar = |width| map_toolbar(width, tabs, settings, cache);

        // Enough room: the usual sizes.
        let wide = bar(640.0);
        assert_eq!(wide.tabs[3], [284.0, 8.0, 88.0, 18.0]);
        assert_eq!(wide.settings, [408.0, 8.0, 84.0, 18.0]);
        assert_eq!(wide.cache, [496.0, 8.0, 136.0, 18.0]);

        // The reported window: narrower buttons, every label still in full.
        let reported = bar(524.0);
        assert!(reported.tab_labels);
        for (rect, text) in reported.tabs.into_iter().zip(tabs) {
            assert!(rect[2] < 88.0 && rect[2] - 24.0 >= text);
        }
        assert!(reported.settings[2] - 10.0 >= settings);
        assert!(reported.cache[2] - 20.0 >= cache);

        // The smallest GUI Minecraft scales to: icon tabs, right labels in full.
        let small = bar(320.0);
        assert!(!small.tab_labels);
        assert!(small.settings[2] - 10.0 >= settings);
        assert!(small.cache[2] - 20.0 >= cache);
    }

    #[test]
    fn settings_layout_places_four_sections_in_two_columns_without_overlap() {
        let layout = settings_layout(640.0, 0.0, 3);
        assert_eq!(layout.sections.len(), 4);
        assert_eq!(layout.markers.len(), 11);
        assert_eq!(layout.colors.len(), 3);
        assert_eq!(layout.friend_chips.len(), 3);
        assert_eq!(layout.buttons.len(), 25);
        for (i, a) in layout.buttons.iter().enumerate() {
            for b in layout.buttons.iter().skip(i + 1) {
                let overlap_x =
                    a.rect[0] < b.rect[0] + b.rect[2] && a.rect[0] + a.rect[2] > b.rect[0];
                let overlap_y =
                    a.rect[1] < b.rect[1] + b.rect[3] && a.rect[1] + a.rect[3] > b.rect[1];
                assert!(
                    !(overlap_x && overlap_y),
                    "buttons {} and {} overlap: {:?} vs {:?}",
                    a.button_id,
                    b.button_id,
                    a.rect,
                    b.rect
                );
            }
        }
        for (i, a) in layout.markers.iter().enumerate() {
            for b in layout.markers.iter().skip(i + 1) {
                let overlap_x =
                    a.rect[0] < b.rect[0] + b.rect[2] && a.rect[0] + a.rect[2] > b.rect[0];
                let overlap_y =
                    a.rect[1] < b.rect[1] + b.rect[3] && a.rect[1] + a.rect[3] > b.rect[1];
                assert!(!(overlap_x && overlap_y), "marker tiles overlap");
            }
        }
        for row in &layout.colors {
            assert_eq!(row.swatches.len(), 8);
            assert_eq!(row.toggle_id, row.button_id + 6);
            assert!(row.toggle_rect[0] >= row.row_rect[0]);
            assert!(row.toggle_rect[0] + row.toggle_rect[2] < row.swatches[0][0]);
            assert!(row.toggle_rect[1] >= row.row_rect[1]);
            assert!(row.toggle_rect[1] + row.toggle_rect[3] <= row.row_rect[1] + row.row_rect[3]);
            for pair in row.swatches.windows(2) {
                assert!(pair[0][0] + pair[0][2] < pair[1][0]);
            }
        }
    }
}
