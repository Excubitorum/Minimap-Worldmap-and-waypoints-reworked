// SPDX-License-Identifier: GPL-3.0-only
// Engine adapter: this module is injected under game, never into the standalone library.
use super::Game;
use super::minimap_compat::MapAccess;
use super::minimap_lod_adapter;
use runtime::{Language, language, tr};

macro_rules! localized_format {
    ($en:literal, $ru:literal, $fr:literal, $es:literal, $de:literal $(, $arg:expr)* $(,)?) => {
        match language() {
            Language::Russian => format!($ru $(, $arg)*),
            Language::French => format!($fr $(, $arg)*),
            Language::Spanish => format!($es $(, $arg)*),
            Language::German => format!($de $(, $arg)*),
            Language::English => format!($en $(, $arg)*),
        }
    };
}

use ::minimap_worldmap_waypoints_reworked::appearance::{self, MarkerShade};
use ::minimap_worldmap_waypoints_reworked::palette::{PaletteBuild, SurfaceColor, SurfacePalette};
use ::minimap_worldmap_waypoints_reworked::runtime::{
    self as runtime, Dimension, Waypoint,
    maps::{self, Layer, Portal, View},
};
use ::minimap_worldmap_waypoints_reworked::sharing;
use horizon_client::{chunk::Chunk, extras::Corner, extras_hud::Corners, hud::HudBatch};
use mod_api::{ClientHost, DrawContext, TintSource};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Map,
    Waypoints,
    Name,
    Caches,
}

#[derive(Default)]
struct CacheUi {
    title_open: bool,
    pad_buttons: u8,
    preview: Option<CachePreview>,
    confirm_delete: Option<runtime::container::DeleteSelection>,
    deleting: bool,
    attention: bool,
    catalog_revision: u64,
    displayed: Option<Arc<runtime::cache_manager::Snapshot>>,
    selected: Option<String>,
    scroll: runtime::ListScroll,
    scrollbar_grab: Option<f32>,
    revision: u64,
    icons: BTreeMap<String, Arc<horizon_client::hud::pictures::Picture>>,
    operation: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    message: Option<String>,
    confirm: Option<String>,
}

type PageImages = Vec<(
    Arc<maps::AtlasPage>,
    Arc<horizon_client::hud::pictures::Picture>,
)>;
#[derive(Clone, PartialEq)]
struct PreviewRequest {
    view: View,
    target: View,
    point: Option<[i32; 2]>,
}

#[derive(Clone)]
struct PreparedPreview {
    dimension: Dimension,
    layer: Layer,
    atlas: Arc<maps::TerrainAtlas>,
    portals: Arc<Vec<([i32; 3], Portal)>>,
}

#[derive(Clone)]
struct PreviewProbe {
    dimension: Dimension,
    layer: Layer,
    point: [i32; 2],
    column: Option<maps::CachedColumn>,
}

struct CachePreview {
    world: String,
    menu: Option<Menu>,
    info: Option<Menu>,
    info_scroll: runtime::ListScroll,
    form: Option<PreviewForm>,
    notice: Option<(String, Instant)>,
    waypoints: Vec<Waypoint>,
    waypoint_labels: Vec<String>,
    waypoint_letters: runtime::minimap::WaypointLetters,
    wake: std::sync::mpsc::SyncSender<()>,
    request: Arc<Mutex<Option<PreviewRequest>>>,
    prepared: Arc<Mutex<Option<PreparedPreview>>>,
    hover: Arc<Mutex<Option<PreviewProbe>>>,
    response: std::sync::mpsc::Receiver<PreviewUpdate>,
    dimensions: Vec<maps::PreviewDimension>,
    layer_index: usize,
    position: Option<maps::LastPosition>,
    camera: maps::Camera,
    last_frame: Instant,
    displayed: Option<(View, Option<[i32; 2]>)>,
    dimension: Dimension,
    uploaded: Option<Arc<maps::TerrainAtlas>>,
    page_images: PageImages,
    dragging: bool,
    error: Option<String>,
}

enum PreviewForm {
    Waypoint(NameForm),
    Coordinates { text: String, invalid: bool },
}

enum PreviewUpdate {
    Ready(Vec<maps::PreviewDimension>, Option<maps::LastPosition>),
    Error(String),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Spot {
    dimension: Dimension,
    x: i32,
    z: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Target {
    dimension: Dimension,
    x: i32,
    y: i32,
    z: i32,
}

struct NameForm {
    text: String,
    color: u32,
    target: Option<Target>,
    rename: Option<Spot>,
    background: Mode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FluidKind {
    Water,
    Lava,
}

#[derive(Clone, Copy)]
struct FluidColumn {
    kind: FluidKind,
    bottom: i32,
}

#[derive(Clone, Copy)]
struct ColumnInfo {
    height: i32,
    fluid: Option<FluidColumn>,
}

#[derive(Clone, Copy)]
struct Menu {
    height_approximate: bool,
    block: [i32; 2],
    height: Option<i32>,
    fluid: Option<FluidColumn>,
    dimension: Dimension,
    at: [f32; 2],
    portal: Option<Portal>,
    waypoint: Option<Spot>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Copy,
    ShareCoordinates,
    ShareWaypoint,
    Waypoint,
    CopyDestination,
    Teleport,
    TeleportDestination,
    DeleteWaypoint,
    EditWaypoint,
    TeleportWaypoint,
    MoveView,
    Toggle3D,
    Information,
}

fn blend_biome_tint(
    palette: &horizon_client::biome::Biomes,
    at: [i32; 2],
    radius: i32,
    tint: TintSource,
    mut biome: impl FnMut(i32, i32) -> Option<u16>,
) -> Option<u32> {
    let mut sum = [0u64; 3];
    let mut count = 0;
    for dz in -radius..=radius {
        for dx in -radius..=radius {
            let x = at[0].saturating_add(dx);
            let z = at[1].saturating_add(dz);
            if let Some(id) = biome(x, z)
                && let Some(info) = palette.list.get(usize::from(id))
            {
                let rgb = match tint {
                    TintSource::Grass => palette.grass(id, f64::from(x), f64::from(z)),
                    TintSource::Foliage => info.foliage,
                    TintSource::DryFoliage => info.dry_foliage,
                    TintSource::Water => info.water,
                    _ => return None,
                };
                for (channel, shift) in sum.iter_mut().zip([16, 8, 0]) {
                    *channel += u64::from((rgb >> shift) & 255);
                }
                count += 1;
            }
        }
    }
    if count == 0 {
        return None;
    }
    let [red, green, blue] = sum.map(|value| (value / count) as u32);
    Some((red << 16) | (green << 8) | blue)
}

fn surface_rgb(
    name: &str,
    base: u32,
    texture: Option<SurfaceColor>,
    water: bool,
    live_tint: Option<u32>,
    tint: impl Fn(TintSource) -> Option<u32>,
) -> u32 {
    if let Some(texture) = texture {
        return texture.tinted(live_tint, tint);
    }
    if water {
        return tint(TintSource::Water).unwrap_or(if base == 0 { 0x3f76e4 } else { base });
    }
    plant_color(name).unwrap_or_else(|| {
        let grass = maps::needs_grass_tint(name)
            .then(|| tint(TintSource::Grass))
            .flatten();
        let foliage = maps::needs_foliage_tint(name)
            .then(|| tint(TintSource::Foliage))
            .flatten();
        maps::block_map_color(name, base, grass, foliage)
    })
}

#[derive(Default)]
struct PaletteState {
    version: Option<u64>,
    ready: Option<SurfacePalette>,
    build: Option<PaletteBuild>,
    blend_radius: i32,
    sample_revision: u64,
}

fn update_surface_palette(game: &Game<'_>, state: &mut State) {
    let _timing = runtime::profiling::measure("surface-palette");
    let host: &dyn mod_api::ClientHost = game;
    let version = host.block_sprites_version();
    let radius = host.graphics_options().biome_blend.clamp(0, 7);
    let mut resample = state.palette.blend_radius != radius;
    state.palette.blend_radius = radius;
    let registry = &game.pack.context.assets.registry;
    if state.palette.version != Some(version) {
        let book = game.res.facts();
        let mut priority = std::collections::VecDeque::new();
        let mut ordinary = std::collections::VecDeque::new();
        for (index, info) in book.states.iter().enumerate() {
            let id = horizon_world::registry::BlockStateId(index as u32);
            if book.is_air(id) || maps::hidden_ground_cover(&info.name, &info.classes) {
                continue;
            }
            let first = matches!(
                info.name.as_ref(),
                "minecraft:grass_block"
                    | "minecraft:dirt"
                    | "minecraft:coarse_dirt"
                    | "minecraft:rooted_dirt"
                    | "minecraft:dirt_path"
                    | "minecraft:farmland"
                    | "minecraft:podzol"
                    | "minecraft:mycelium"
                    | "minecraft:stone"
                    | "minecraft:sand"
                    | "minecraft:gravel"
                    | "minecraft:water"
                    | "minecraft:snow_block"
                    | "minecraft:snow"
                    | "minecraft:ice"
                    | "minecraft:netherrack"
                    | "minecraft:end_stone"
            );
            if first {
                priority.push_back(id.0);
            } else if !matches!(
                info.render_shape,
                horizon_client::blocks::RenderShape::Invisible
            ) {
                ordinary.push_back(id.0);
            }
        }
        priority.append(&mut ordinary);
        state.palette.version = Some(version);
        state.palette.build = Some(PaletteBuild::new(book.states.len(), priority));
    }
    if let Some(build) = &mut state.palette.build
        && let Some((palette, complete)) = build.advance(host, |id| {
            let block = registry.state(horizon_world::registry::BlockStateId(id))?;
            if block.properties.is_empty() {
                return host.block_state_id(&block.name);
            }
            let properties = block
                .properties
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>();
            host.block_state_id(&format!("{}[{}]", block.name, properties.join(",")))
        })
    {
        state.palette.ready = Some(palette);
        if complete {
            state.palette.build = None;
        }
        resample = true;
    }
    if resample {
        state.palette.sample_revision += 1;
        state.seen.clear();
        state.lod_sources.clear();
    }
}

fn texture_color(palette: Option<&SurfacePalette>, state: u32) -> Option<SurfaceColor> {
    palette?.get(state as usize).copied().flatten()
}

type SurfaceTints = [Option<(i32, u32)>; 256];

struct TintQuery {
    column: usize,
    at: [i32; 3],
    state: mod_api::BlockState,
    tint_index: i32,
}

struct TintTile {
    chunk: (i32, i32),
    dimension: Dimension,
    palette_revision: u64,
    source: Weak<Chunk>,
    snapshot: Arc<super::minimap_compat::Snapshot>,
    next_column: usize,
    queries: std::vec::IntoIter<TintQuery>,
    tints: SurfaceTints,
    sample: Arc<dyn Fn(SurfaceTints) -> maps::Tile + Send + Sync>,
}

fn surface_tint_queries(
    host: &dyn mod_api::ClientHost,
    palette: &SurfacePalette,
    snapshot: &super::minimap_compat::Snapshot,
    chunk: (i32, i32),
    columns: std::ops::Range<usize>,
) -> Vec<TintQuery> {
    let first = columns.start;
    let positions: Vec<_> = columns
        .map(|i| {
            (
                chunk.0 * 16 + (i % 16) as i32,
                chunk.1 * 16 + (i / 16) as i32,
            )
        })
        .collect();
    let Ok(heights) = host.client_surface_heights(&positions, mod_api::Heightmap::MotionBlocking)
    else {
        return Vec::new();
    };
    positions
        .into_iter()
        .zip(heights)
        .enumerate()
        .filter_map(|(column, ((x, z), height))| {
            let at = [x, height?.saturating_sub(1), z];
            let (state, tint_index) =
                texture_color(Some(palette), snapshot.block(at).0)?.tint_state?;
            Some(TintQuery {
                column: first + column,
                at,
                state,
                tint_index,
            })
        })
        .collect()
}

fn update_surface_tints(game: &Game<'_>, service: &maps::Service, state: &mut State, layer: Layer) {
    let _timing = runtime::profiling::measure("surface-tints");
    let host: &dyn mod_api::ClientHost = game;
    let started = Instant::now();
    for _ in 0..64 {
        if started.elapsed() >= Duration::from_micros(800) {
            break;
        }
        let Some(tile) = state.tint_tiles.front_mut() else {
            break;
        };
        let current = tile.dimension == state.dimension
            && tile.palette_revision == state.palette.sample_revision;
        let live = current
            && layer == Layer::Surface
            && game
                .world
                .chunks
                .get(&tile.chunk)
                .is_some_and(|chunk| tile.source.as_ptr() == Arc::as_ptr(chunk));
        if live {
            if let Some(query) = tile.queries.next() {
                tile.tints[query.column] = host
                    .block_tint_color(query.state, query.tint_index, query.at)
                    .map(|rgb| (query.at[1], rgb));
                continue;
            }
            if let Some(palette) = &state.palette.ready
                && tile.next_column < 256
            {
                let end = (tile.next_column + 16).min(256);
                tile.queries = surface_tint_queries(
                    host,
                    palette,
                    &tile.snapshot,
                    tile.chunk,
                    tile.next_column..end,
                )
                .into_iter();
                tile.next_column = end;
                continue;
            }
        }
        // The snapshot still contains the chunk even when the game unloads
        // it. Save it with the tints already available and retry on congestion.
        let sample = tile.sample.clone();
        let tints = tile.tints;
        if !service.submit(
            state.session,
            tile.dimension,
            Layer::Surface,
            [tile.chunk.0, tile.chunk.1],
            move || sample(tints),
        ) {
            break;
        }
        let tile = state.tint_tiles.pop_front().unwrap();
        if current && layer == Layer::Surface {
            state.seen.insert(
                tile.chunk,
                (tile.source, Layer::Surface, Instant::now(), live),
            );
        }
    }
}

struct State {
    caches: CacheUi,
    world: String,
    session: u64,
    dimension: Dimension,
    seen: BTreeMap<(i32, i32), (Weak<Chunk>, Layer, Instant, bool)>,
    tint_tiles: VecDeque<TintTile>,
    chunk_keys: BTreeSet<(i32, i32)>,
    chunk_revision: u64,
    chunk_cursor: Option<(i32, i32)>,
    layers: BTreeMap<Dimension, Layer>,
    selected: Dimension,
    large: bool,
    camera: maps::Camera,
    marker: [f64; 2],
    elapsed: f64,
    frame: Option<Arc<maps::Frame>>,
    page_images: PageImages,
    dragging: bool,
    close: bool,
    mode: Mode,
    menu: Option<Menu>,
    name_form: Option<NameForm>,
    waypoints: Vec<Waypoint>,
    waypoint_label_source: Vec<Waypoint>,
    waypoint_labels: Vec<String>,
    waypoint_letter_mode: runtime::minimap::WaypointLetters,
    portals: Vec<(Dimension, [i32; 3], Portal)>,
    waypoint_scroll: runtime::ListScroll,
    waypoint_selected: Option<usize>,
    notice: Option<(String, Instant)>,
    pending_command: Option<String>,
    share: Option<ShareDialog>,
    map_focus: Option<Spot>,
    /// Chunks the server sent since the last sampling pass. A waypoint's biome
    /// is sampled when its chunk arrives, rather than polling every point.
    palette: PaletteState,
    saved_style: Option<Arc<Mutex<SavedMapStyle>>>,
    lod_elapsed: f64,
    lod_sources: BTreeMap<(i32, i32, u8), Weak<horizon_client::lod::TileColumns>>,
    info: Option<Menu>,
    info_scroll: runtime::ListScroll,
}
impl Default for State {
    fn default() -> Self {
        Self {
            caches: CacheUi::default(),
            world: String::new(),
            session: 0,
            dimension: Dimension::Player,
            seen: BTreeMap::new(),
            tint_tiles: VecDeque::new(),
            chunk_keys: BTreeSet::new(),
            chunk_revision: 0,
            chunk_cursor: None,
            layers: BTreeMap::new(),
            selected: Dimension::Player,
            large: false,
            camera: maps::Camera::new([0.0; 2], 2.0),
            marker: [0.0; 2],
            elapsed: 1.0,
            frame: None,
            page_images: Vec::new(),
            dragging: false,
            close: false,
            mode: Mode::Map,
            menu: None,
            name_form: None,
            waypoints: Vec::new(),
            waypoint_label_source: Vec::new(),
            waypoint_labels: Vec::new(),
            waypoint_letter_mode: runtime::minimap::WaypointLetters::default(),
            portals: Vec::new(),
            waypoint_scroll: runtime::ListScroll::default(),
            waypoint_selected: None,
            notice: None,
            pending_command: None,
            share: None,
            map_focus: None,
            palette: PaletteState::default(),
            saved_style: None,
            lod_elapsed: 1.0,
            lod_sources: BTreeMap::new(),
            info: None,
            info_scroll: runtime::ListScroll::default(),
        }
    }
}
impl State {
    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        runtime::set_waypoint_background_transparent(
            mode == Mode::Waypoints
                || (mode == Mode::Name
                    && self
                        .name_form
                        .as_ref()
                        .is_some_and(|form| form.background == Mode::Waypoints)),
        );
    }
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn state() -> std::sync::MutexGuard<'static, State> {
    STATE
        .get_or_init(|| Mutex::new(State::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
fn rectangle(width: f32, height: f32) -> [f32; 4] {
    [0.0, 0.0, width.max(1.0), height.max(1.0)]
}
fn inside(mouse: [f32; 2], rect: [f32; 4]) -> bool {
    mouse[0] >= rect[0]
        && mouse[1] >= rect[1]
        && mouse[0] < rect[0] + rect[2]
        && mouse[1] < rect[1] + rect[3]
}

// Curated petal, crop and plant colours: the vanilla map colour of most plants
// is one generic green, which hides what actually grows there.
fn plant_color(name: &str) -> Option<u32> {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    if let Some(inner) = short.strip_prefix("potted_")
        && let Some(color) = plant_color(&format!("minecraft:{inner}"))
    {
        return Some(color);
    }
    Some(match short {
        "poppy" => 0xc0392b,
        "dandelion" => 0xf1c40f,
        "blue_orchid" => 0x2e86c1,
        "allium" => 0xb57edc,
        "azure_bluet" => 0xf0f0f0,
        "oxeye_daisy" => 0xf5f5dc,
        "cornflower" => 0x4a69bd,
        "lily_of_the_valley" => 0xf8f8f8,
        "wither_rose" => 0x2c2c2c,
        "orange_tulip" => 0xe67e22,
        "red_tulip" => 0xc0392b,
        "white_tulip" => 0xecf0f1,
        "pink_tulip" => 0xe88bb0,
        "sunflower" => 0xf4d03f,
        "lilac" => 0xc39bd3,
        "rose_bush" => 0xc0392b,
        "peony" => 0xf5b7d7,
        "torchflower" => 0xe67e22,
        "cactus_flower" => 0xe88bb0,
        "open_eyeblossom" => 0xee8a26,
        "closed_eyeblossom" => 0x7f8c8d,
        "golden_dandelion" => 0xd4a017,
        "wildflowers" | "pink_petals" => 0xf08ac0,
        "spore_blossom" => 0xe88bb0,
        "chorus_flower" => 0xa569bd,
        "wheat" => 0xd9b44a,
        "carrots" => 0xe67e22,
        "potatoes" => 0xb8a06a,
        "beetroots" => 0xa03040,
        "nether_wart" => 0xa03040,
        "melon_stem" | "attached_melon_stem" | "pumpkin_stem" | "attached_pumpkin_stem" => 0x5b8a3c,
        "pitcher_crop" => 0x9dc183,
        "torchflower_crop" => 0xe67e22,
        "oak_sapling" | "spruce_sapling" | "birch_sapling" | "jungle_sapling"
        | "acacia_sapling" | "dark_oak_sapling" | "cherry_sapling" | "pale_oak_sapling"
        | "poplar_sapling" => 0x4f7f2f,
        "mangrove_propagule" | "bamboo_sapling" => 0x6a9f3f,
        "red_mushroom" => 0xd94b44,
        "brown_mushroom" => 0x9a755c,
        "crimson_fungus" => 0xa03030,
        "warped_fungus" => 0x4a8f7f,
        "crimson_roots" => 0x8a3030,
        "warped_roots" => 0x3f7f7f,
        "nether_sprouts" => 0x3f8f5f,
        "cave_vines" | "cave_vines_plant" => 0x3f6f2f,
        "twisting_vines" | "twisting_vines_plant" => 0x3fa0a0,
        "weeping_vines" | "weeping_vines_plant" => 0x8a3030,
        "sugar_cane" => 0x8fbf5a,
        "bamboo" => 0xb7c65a,
        "cactus" => 0x3f7f3f,
        "sea_pickle" => 0x6a8f3f,
        "seagrass" | "tall_seagrass" | "kelp" | "kelp_plant" => 0x3f9f3f,
        "moss_carpet" | "pale_moss_carpet" | "moss_block" => 0x5f8f3f,
        "fern" | "short_grass" | "tall_grass" | "large_fern" => 0x4f8f3f,
        "dead_bush" | "bush" | "red_shrub" | "firefly_bush" => 0x8a6a3a,
        "pale_hanging_moss" => 0x8a9f8a,
        "hanging_roots" => 0x8a6a4a,
        "mangrove_roots" => 0x6a5a3a,
        "big_dripleaf" | "big_dripleaf_stem" | "small_dripleaf" => 0x4f8f3f,
        "azalea" | "flowering_azalea" | "azalea_bush" | "flowering_azalea_bush" => 0x4f8f3f,
        "sweet_berry_bush" => 0x5f8f3f,
        "nether_wart_block" => 0xa03040,
        "warped_wart_block" => 0x2f8f8f,
        _ => return None,
    })
}

// The dye of a stained pane, whose vanilla map colour is unset.
fn dye_color(name: &str) -> Option<u32> {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    let dye = short.strip_suffix("_stained_glass_pane")?;
    Some(match dye {
        "white" => 0xecf0f1,
        "orange" => 0xe67e22,
        "magenta" => 0xc0398b,
        "light_blue" => 0x5dade2,
        "yellow" => 0xf4d03f,
        "lime" => 0x7dce3a,
        "pink" => 0xf5b7d7,
        "gray" => 0x7f8c8d,
        "light_gray" => 0xbdc3c7,
        "cyan" => 0x2e9a9a,
        "purple" => 0x8e44ad,
        "blue" => 0x2e4fa3,
        "brown" => 0x8a5a2b,
        "green" => 0x2e7d32,
        "red" => 0xc0392b,
        "black" => 0x1c1c1c,
        _ => return None,
    })
}

fn portal_tint(kind: Portal) -> (u32, u8) {
    match kind {
        Portal::Nether => (0x9b4dff, 150),
        Portal::End => (0x4a1a6a, 190),
        Portal::Gateway => (0x1a0a2a, 190),
    }
}

fn draw_icon(draw: &mut dyn DrawContext, at: [f32; 2], rows: &[&str], colors: [u32; 3]) {
    for (y, row) in rows.iter().enumerate() {
        let bytes = row.as_bytes();
        let mut x = 0;
        while x < bytes.len() {
            let color = bytes[x];
            let start = x;
            while x < bytes.len() && bytes[x] == color {
                x += 1;
            }
            if let Some(index) = color.checked_sub(b'1').filter(|i| *i < 3) {
                draw.fill(
                    [
                        at[0] + start as f32,
                        at[1] + y as f32,
                        (x - start) as f32,
                        1.0,
                    ],
                    colors[index as usize],
                );
            }
        }
    }
}

fn dimension_icon(game: &Game<'_>, batch: &mut HudBatch, dimension: Dimension, at: [f32; 2]) {
    dimension_icon_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        dimension,
        at,
    );
}

fn dimension_icon_sdk(draw: &mut dyn DrawContext, dimension: Dimension, at: [f32; 2]) {
    if appearance::dimension_icon(draw, dimension, at) {
        return;
    }
    let (rows, colors) = match dimension {
        Dimension::Player => (
            [
                "................",
                ".......11.......",
                "......1111......",
                ".....111111.....",
                "....11211211....",
                "...1122112211...",
                "..112221122211..",
                ".11222211222211.",
                ".......11.......",
                ".......11.......",
                ".......11.......",
                ".......11.......",
                "......2112......",
                ".....222222.....",
                "................",
                "................",
            ],
            [0xffff6262, 0xffffffff, 0xffffffff],
        ),
        Dimension::Overworld => (
            [
                "................",
                "................",
                "..111111111111..",
                ".11111111111111.",
                ".11111111111111.",
                ".22111221112212.",
                ".22212222122222.",
                ".22222222222222.",
                ".22332222233222.",
                ".22222232222222.",
                ".22222222222222.",
                ".23222222222322.",
                "..222233222222..",
                "....22222222....",
                "......2222......",
                "................",
            ],
            [0xff68b34a, 0xff93643d, 0xffbc8a54],
        ),
        Dimension::Nether => (
            [
                "................",
                "..111111111111..",
                "..111111111111..",
                "..112222222211..",
                "..112233222211..",
                "..112333322211..",
                "..112233222211..",
                "..112222233211..",
                "..112222333211..",
                "..112222233211..",
                "..112332222211..",
                "..112233222211..",
                "..112222222211..",
                "..111111111111..",
                "..111111111111..",
                "................",
            ],
            [0xff44263f, 0xffb649cf, 0xffef9aff],
        ),
        Dimension::End => (
            [
                "................",
                "................",
                "......2222......",
                "....22111122....",
                "..221111111122..",
                ".22111333311122.",
                ".21113333331112.",
                ".21133333333112.",
                ".22113333331122.",
                "..221133331122..",
                "...2211111122...",
                "....22211222....",
                "......2222......",
                ".......22.......",
                "................",
                "................",
            ],
            [0xffc6c78c, 0xff598f88, 0xff191d35],
        ),
    };
    draw_icon(draw, at, &rows, colors);
}

fn biome_at(host: &dyn ClientHost, dimension: Dimension, at: [i32; 3]) -> Option<String> {
    if host.dimension() != dimension.id() {
        return None;
    }
    let level = host.local_player()?.level(host)?;
    // The zoomed biome lookup can select a neighbouring chunk. Verify the
    // actual column is present before writing a biome into a persistent map.
    let (min_y, _) = level.height(host)?;
    level.block_state(host, [at[0], min_y, at[2]])?;
    level.client_biome(host, at)
}

fn localized_biome(host: &dyn ClientHost, id: &str) -> String {
    host.translate(&format!("biome.{}", id.replace(':', ".")))
        .unwrap_or_else(|| id.to_owned())
}

fn biome_icon(game: &Game<'_>, batch: &mut HudBatch, biome: Option<&str>, at: [f32; 2]) {
    biome_icon_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        biome,
        at,
    );
}

fn biome_icon_sdk(draw: &mut dyn DrawContext, biome: Option<&str>, at: [f32; 2]) {
    let icon = runtime::biome_pictogram(biome);
    for (y, row) in icon.rows.iter().enumerate() {
        let mut x = 0;
        while x < runtime::BIOME_ICON_SIZE {
            let index = (row >> (x * 2)) & 3;
            let start = x;
            while x < runtime::BIOME_ICON_SIZE && (row >> (x * 2)) & 3 == index {
                x += 1;
            }
            if index != 0 {
                draw.fill(
                    [
                        at[0] + start as f32,
                        at[1] + y as f32,
                        (x - start) as f32,
                        1.0,
                    ],
                    icon.colors[index as usize - 1],
                );
            }
        }
    }
}

// A small skull for automatic death waypoints, drawn from relative blocks so
// it stays legible on the map, in the world and in the waypoint list.
fn draw_skull(game: &Game<'_>, batch: &mut HudBatch, at: [f32; 2], size: f32) {
    runtime::draw_waypoint_skull(at, size, |rect, color| game.native_fill(batch, rect, color));
}

fn portal_label(kind: Portal) -> &'static str {
    match kind {
        Portal::Nether => tr(
            "Nether portal",
            "Портал Незера",
            "Portail du Nether",
            "Portal del Nether",
            "Netherportal",
        ),
        Portal::End => tr(
            "End portal",
            "Портал Энда",
            "Portail de l’End",
            "Portal del End",
            "Endportal",
        ),
        Portal::Gateway => tr(
            "End gateway",
            "Врата Энда",
            "Passerelle de l’End",
            "Puerta de enlace del End",
            "Endtransitportal",
        ),
    }
}

// The world block under the pointer, when the pointer is over the map.
fn hovered_block(view: &View, rect: [f32; 4], mouse: [f32; 2]) -> Option<[i32; 2]> {
    if !inside(mouse, rect) {
        return None;
    }
    let x = f64::from((mouse[0] - rect[0]) / rect[2]) * view.width as f64;
    let y = f64::from((mouse[1] - rect[1]) / rect[3]) * view.height as f64;
    Some(view.block_at(x, y))
}

// A block's rectangle in GUI pixels, from the frame's own pixel mapping.
fn block_rect(view: &View, rect: [f32; 4], block: [i32; 2]) -> [f32; 4] {
    let first = view.screen_at([f64::from(block[0]), f64::from(block[1])]);
    let second = view.screen_at([f64::from(block[0]) + 1.0, f64::from(block[1]) + 1.0]);
    let scale_x = rect[2] / view.width as f32;
    let scale_y = rect[3] / view.height as f32;
    [
        rect[0] + first[0].min(second[0]) as f32 * scale_x,
        rect[1] + first[1].min(second[1]) as f32 * scale_y,
        (first[0] - second[0]).abs() as f32 * scale_x,
        (first[1] - second[1]).abs() as f32 * scale_y,
    ]
}

fn highlight(game: &Game<'_>, batch: &mut HudBatch, view: &View, rect: [f32; 4], block: [i32; 2]) {
    let cell = block_rect(view, rect, block);
    if cell[2] < 1.0 || cell[3] < 1.0 {
        return;
    }
    let left = cell[0].max(rect[0]);
    let top = cell[1].max(rect[1]);
    let right = (cell[0] + cell[2]).min(rect[0] + rect[2]);
    let bottom = (cell[1] + cell[3]).min(rect[1] + rect[3]);
    let (width, height) = (right - left, bottom - top);
    if width < 1.0 || height < 1.0 {
        return;
    }
    game.native_fill(batch, [left, top, width, height], 0x40ffffff);
    let line = 1.0_f32.min(width).min(height);
    game.native_fill(batch, [left, top, width, line], 0xff000000);
    game.native_fill(batch, [left, top + height - line, width, line], 0xff000000);
    game.native_fill(batch, [left, top, line, height], 0xff000000);
    game.native_fill(batch, [left + width - line, top, line, height], 0xff000000);
}

fn highlight_chunk(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    block: [i32; 2],
) {
    let (chunk, _) = maps::chunk_region(block);
    let [x, z] = chunk.map(|index| f64::from(index) * 16.);
    let [left, top] = world_screen(view, rect, [x, z]);
    let [right, bottom] = world_screen(view, rect, [x + 16., z + 16.]);
    if right - left < 2. || bottom - top < 2. {
        return;
    }
    let mut draw = super::host::draw::GameDrawContext::new(game, batch);
    if draw.push_clip(rect).is_err() {
        return;
    }
    draw.fill([left, top, right - left, bottom - top], 0x12ffffff);
    for edge in [
        [left, top, right - left, 1.],
        [left, bottom - 1., right - left, 1.],
        [left, top + 1., 1., bottom - top - 2.],
        [right - 1., top + 1., 1., bottom - top - 2.],
    ] {
        draw.fill(edge, 0x4affffff);
    }
    draw.pop_clip();
}

struct PlayerMarker {
    at: [f64; 2],
    yaw: Option<f64>,
    colors: (u32, u32),
    shade: MarkerShade,
}

fn draw_marker(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    marker: PlayerMarker,
    settings: &runtime::minimap::Settings,
) {
    let pixel = view.screen_at(marker.at);
    let mut point = [
        rect[0] + pixel[0] as f32 * rect[2] / view.width as f32,
        rect[1] + pixel[1] as f32 * rect[3] / view.height as f32,
    ];
    let bounds = [rect[0] + 16., rect[1] + 42., rect[2] - 32., rect[3] - 100.];
    let (forward, size, has_heading) = if view.large
        && let Some((edge, forward)) = maps::edge_indicator(point, bounds)
    {
        point = edge;
        (forward, 6., true)
    } else if !inside(point, rect) {
        return;
    } else if let Some(yaw) = marker.yaw {
        (view.player_heading(yaw, [rect[2], rect[3]]), 7., true)
    } else {
        ([0., -1.], 7., false)
    };
    if appearance::player_marker(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        settings,
        point,
        forward,
        2. * size + 1.,
        marker.shade,
    ) {
        return;
    }
    if !has_heading {
        game.native_fill(
            batch,
            [point[0] - 4., point[1] - 4., 8., 8.],
            marker.colors.0,
        );
        game.native_fill(
            batch,
            [point[0] - 2., point[1] - 2., 4., 4.],
            marker.colors.1,
        );
        return;
    }
    let [x, y] = point;
    let (border, fill) = marker.colors;
    let right = [-forward[1], forward[0]];
    for (size, color) in [(size, border), (size - 2., fill)] {
        let point = |along: f32, across: f32| {
            [
                x + size * (forward[0] * along + right[0] * across),
                y + size * (forward[1] * along + right[1] * across),
            ]
        };
        let tip = point(1.0, 0.0);
        game.native_quad(
            batch,
            [tip, point(-0.65, 0.55), point(-0.65, -0.55), tip],
            color,
        );
    }
}

fn first_letter(name: &str) -> char {
    name.chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or('?')
        .to_uppercase()
        .next()
        .unwrap_or('?')
}
fn refresh_waypoint_labels(state: &mut State, mode: runtime::minimap::WaypointLetters) {
    if state.waypoint_label_source != state.waypoints || state.waypoint_letter_mode != mode {
        state.waypoint_labels = runtime::waypoint_labels(&state.waypoints, mode);
        state.waypoint_label_source.clone_from(&state.waypoints);
        state.waypoint_letter_mode = mode;
    }
}
fn waypoint_text<'a>(
    state: &'a State,
    index: usize,
    waypoint: &Waypoint,
) -> std::borrow::Cow<'a, str> {
    state.waypoint_labels.get(index).map_or_else(
        || std::borrow::Cow::Owned(first_letter(&waypoint.name).to_string()),
        |s| std::borrow::Cow::Borrowed(s.as_str()),
    )
}

fn waypoint_argb(color: u32) -> u32 {
    0xff00_0000 | (color & 0x00ff_ffff)
}

fn default_waypoint_color(state: &State) -> u32 {
    runtime::WAYPOINT_COLORS[state.waypoints.len() % runtime::WAYPOINT_COLORS.len()]
}

fn fit_text(game: &Game<'_>, text: &str, width: f32) -> String {
    fit_text_with(text, width, |s| game.map_text_width(s))
}

fn fit_text_with(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(text) <= width {
        return text.to_owned();
    }
    let mut out = String::new();
    for c in text.chars() {
        let mut candidate = out.clone();
        candidate.push(c);
        candidate.push('…');
        if measure(&candidate) > width {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

fn draw_waypoint(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    waypoint: &Waypoint,
    letter: &str,
    size: f32,
) {
    let pixel = view.screen_at([f64::from(waypoint.x) + 0.5, f64::from(waypoint.z) + 0.5]);
    let x = rect[0] + pixel[0] as f32 * rect[2] / view.width as f32;
    let y = rect[1] + pixel[1] as f32 * rect[3] / view.height as f32;
    if !inside([x, y], rect) {
        return;
    }
    let half = size / 2.0;
    let width = if waypoint.icon == runtime::WaypointIcon::Letter {
        size.max(sdk_text_width(game, letter) + 4.)
    } else {
        size
    };
    game.native_fill(
        batch,
        [
            x - width / 2. - 1.0,
            y - half - 1.0,
            width + 2.0,
            size + 2.0,
        ],
        0xff101010,
    );
    game.native_fill(
        batch,
        [x - width / 2., y - half, width, size],
        waypoint_argb(waypoint.color),
    );
    if waypoint.icon == runtime::WaypointIcon::Skull {
        draw_skull(game, batch, [x, y], size * 0.95);
        return;
    }
    game.map_text(
        batch,
        &letter,
        [x - sdk_text_width(game, &letter) / 2.0, y - 4.0],
        0xff201800,
        false,
    );
}

fn draw_portal_marker(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    at: [i32; 3],
    kind: Portal,
) {
    let pixel = view.screen_at([f64::from(at[0]) + 0.5, f64::from(at[2]) + 0.5]);
    let x = rect[0] + pixel[0] as f32 * rect[2] / view.width as f32;
    let y = rect[1] + pixel[1] as f32 * rect[3] / view.height as f32;
    if !inside([x, y], rect) {
        return;
    }
    if view.round {
        let dx = x - rect[0] - rect[2] / 2.;
        let dy = y - rect[1] - rect[3] / 2.;
        if dx.hypot(dy) + 6. > rect[2] / 2. {
            return;
        }
    }
    let mut draw = super::host::draw::GameDrawContext::new(game, batch);
    if draw.push_clip(rect).is_ok() {
        let textured = appearance::portal_marker(&mut draw, kind, [x, y]);
        draw.pop_clip();
        if textured {
            return;
        }
    }
    drop(draw);
    let (color, _) = portal_tint(kind);
    game.native_fill(batch, [x - 3.5, y - 3.5, 7.0, 7.0], 0xff101010);
    game.native_fill(batch, [x - 2.5, y - 2.5, 5.0, 5.0], color);
    match kind {
        Portal::Nether => {
            game.native_fill(batch, [x - 0.5, y - 2.0, 1.0, 4.0], 0xfff0e0ff);
            game.native_fill(batch, [x - 2.0, y - 0.5, 4.0, 1.0], 0xfff0e0ff);
        }
        Portal::End => {
            game.native_fill(batch, [x - 1.0, y - 1.0, 2.0, 2.0], 0xffe0d0ff);
        }
        Portal::Gateway => {
            game.native_fill(batch, [x - 1.5, y - 1.5, 3.0, 3.0], 0xffb090ff);
        }
    }
}

// The visible height at a hovered column, in the player's current dimension
// (the only one whose loaded chunks the client holds). Water and lava also
// report the lowest block of their column.
fn hovered_column(game: &Game<'_>, layer: Layer, block: [i32; 2]) -> Option<ColumnInfo> {
    let chunk = game
        .world
        .chunks
        .get(&(block[0].div_euclid(16), block[1].div_euclid(16)))?;
    let (x, z) = (block[0].rem_euclid(16), block[1].rem_euclid(16));
    let facts = game.res.facts();
    let ceiling = match layer {
        Layer::Surface => i32::MAX,
        Layer::Below(y) => y,
    };
    let height = chunk.highest(game.world.air.0, |y| {
        if y > ceiling {
            return false;
        }
        let id = chunk.block(x, y, z);
        let Some(entry) = facts.states.get(id.0 as usize) else {
            return false;
        };
        if maps::hidden_ground_cover(entry.name.as_ref(), entry.classes.as_ref()) {
            return false;
        }
        !facts.is_air(id)
            && (matches!(
                entry.fluid,
                horizon_client::blocks::Fluid::Water | horizon_client::blocks::Fluid::Lava
            ) || horizon_client::blocks::MAP_COLORS
                .get(entry.map_color as usize)
                .copied()
                .unwrap_or(0)
                != 0)
    })?;
    let fluid = facts
        .states
        .get(chunk.block(x, height, z).0 as usize)
        .and_then(|entry| match entry.fluid {
            horizon_client::blocks::Fluid::Water => Some(FluidKind::Water),
            horizon_client::blocks::Fluid::Lava => Some(FluidKind::Lava),
            horizon_client::blocks::Fluid::None | horizon_client::blocks::Fluid::Modded => None,
        })
        .map(|kind| {
            let mut bottom = height;
            while bottom > chunk.min_y() {
                let below = chunk.block(x, bottom - 1, z);
                let Some(entry) = facts.states.get(below.0 as usize) else {
                    break;
                };
                let same = match kind {
                    FluidKind::Water => entry.fluid == horizon_client::blocks::Fluid::Water,
                    FluidKind::Lava => entry.fluid == horizon_client::blocks::Fluid::Lava,
                };
                if !same {
                    break;
                }
                bottom -= 1;
            }
            FluidColumn { kind, bottom }
        });
    Some(ColumnInfo { height, fluid })
}

const MENU_HEADER: f32 = 19.0;
const MENU_SUBLINE: f32 = 14.0;
const MENU_ROW: f32 = 15.0;
const MENU_PAD: f32 = 4.0;

fn teleport_allowed(game: &Game<'_>) -> bool {
    game.ui.registries.permission >= 2
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortalTarget {
    Exact { dimension: Dimension, at: [i32; 3] },
    Spawn,
    Outer,
    Unknown,
}

fn portal_target(state: &State, menu: Menu, player_y: i32) -> Option<PortalTarget> {
    let kind = menu.portal?;
    Some(match kind {
        Portal::Nether => {
            let (dimension, nominal) = match menu.dimension {
                Dimension::Overworld => (
                    Dimension::Nether,
                    [
                        menu.block[0] / 8,
                        menu.height.unwrap_or(player_y),
                        menu.block[1] / 8,
                    ],
                ),
                Dimension::Nether => (
                    Dimension::Overworld,
                    [
                        menu.block[0] * 8,
                        menu.height.unwrap_or(player_y),
                        menu.block[1] * 8,
                    ],
                ),
                _ => return Some(PortalTarget::Unknown),
            };
            let nearest = state
                .portals
                .iter()
                .filter(|(at_dimension, _, at_kind)| {
                    *at_dimension == dimension && *at_kind == Portal::Nether
                })
                .map(|(_, at, _)| *at)
                .filter(|at| {
                    let dx = f64::from(at[0] - nominal[0]);
                    let dz = f64::from(at[2] - nominal[2]);
                    dx * dx + dz * dz <= 128.0 * 128.0
                })
                .min_by_key(|at| {
                    let dx = i64::from(at[0] - nominal[0]);
                    let dz = i64::from(at[2] - nominal[2]);
                    dx * dx + dz * dz
                });
            PortalTarget::Exact {
                dimension,
                at: nearest.unwrap_or(nominal),
            }
        }
        Portal::End => {
            if menu.dimension == Dimension::End {
                PortalTarget::Spawn
            } else {
                PortalTarget::Exact {
                    dimension: Dimension::End,
                    at: [100, 49, 0],
                }
            }
        }
        Portal::Gateway => PortalTarget::Outer,
    })
}

fn portal_target_text(target: PortalTarget) -> String {
    match target {
        PortalTarget::Exact { dimension, at } => {
            format!("{}: {} {} {}", dimension.label(), at[0], at[1], at[2])
        }
        PortalTarget::Spawn => tr(
            "Overworld: spawn point",
            "Верхний мир: точка спавна",
            "Surface : point d’apparition",
            "Mundo normal: punto de aparición",
            "Oberwelt: Spawnpunkt",
        )
        .into(),
        PortalTarget::Outer => tr(
            "End: outer islands",
            "Энд: внешние острова",
            "End : îles extérieures",
            "End: islas exteriores",
            "Ende: äußere Inseln",
        )
        .into(),
        PortalTarget::Unknown => tr(
            "unknown destination",
            "назначение неизвестно",
            "destination inconnue",
            "destino desconocido",
            "Unbekanntes Ziel",
        )
        .into(),
    }
}

fn menu_title(menu: Menu) -> String {
    match menu.height {
        Some(y) => {
            let bottom = menu.fluid.map_or_else(String::new, |fluid| {
                localized_format!(
                    " (bottom {})",
                    " (дно {})",
                    " (fond {})",
                    " (fondo {})",
                    " (Grund {})",
                    fluid.bottom
                )
            });
            format!(
                "X: {}  Y: {}{}{}  Z: {}",
                menu.block[0],
                if menu.height_approximate { "≈" } else { "" },
                y,
                bottom,
                menu.block[1]
            )
        }
        None => format!("X: {}  Z: {}", menu.block[0], menu.block[1]),
    }
}

fn menu_subtitle(
    state: &State,
    menu: Menu,
    player: &crate::game::native_hooks::NativePlayer,
) -> Option<String> {
    if let Some(spot) = menu.waypoint {
        return state
            .waypoints
            .iter()
            .find(|w| waypoint_spot(w) == spot)
            .map(|w| w.name.clone());
    }
    menu.portal.map(|kind| {
        let target = portal_target(state, menu, player.y.floor() as i32);
        format!(
            "{} → {}",
            portal_label(kind),
            target.map_or_else(
                || tr(
                    "unknown destination",
                    "назначение неизвестно",
                    "destination inconnue",
                    "destino desconocido",
                    "Unbekanntes Ziel"
                )
                .to_owned(),
                portal_target_text
            )
        )
    })
}

fn share_waypoint_label() -> &'static str {
    tr(
        "Share waypoint in chat…",
        "Поделиться вейпоинтом в чате…",
        "Partager le repère dans le chat…",
        "Compartir marcador en el chat…",
        "Wegpunkt im Chat teilen…",
    )
}

fn share_button_label() -> &'static str {
    tr(
        "Share…",
        "Поделиться…",
        "Partager…",
        "Compartir…",
        "Teilen…",
    )
}

fn waypoint_menu(can_teleport: bool) -> Vec<(&'static str, MenuAction)> {
    let mut items = vec![
        (
            tr(
                "Edit waypoint",
                "Изменить вейпоинт",
                "Modifier le repère",
                "Editar marcador",
                "Wegpunkt bearbeiten",
            ),
            MenuAction::EditWaypoint,
        ),
        (
            tr(
                "Delete waypoint",
                "Удалить вейпоинт",
                "Supprimer le repère",
                "Eliminar marcador",
                "Wegpunkt löschen",
            ),
            MenuAction::DeleteWaypoint,
        ),
    ];
    if can_teleport {
        items.push((
            tr(
                "Teleport to waypoint",
                "Телепорт к вейпоинту",
                "Se téléporter au repère",
                "Teletransporte al marcador",
                "Zum Wegpunkt teleportieren",
            ),
            MenuAction::TeleportWaypoint,
        ));
    }
    items
}

fn move_view_label() -> &'static str {
    tr(
        "Move view to…",
        "Перенести вид на…",
        "Centrer la vue sur…",
        "Centrar vista en…",
        "Ansicht verschieben…",
    )
}

fn create_waypoint_label() -> &'static str {
    tr(
        "Create waypoint",
        "Поставить вейпоинт",
        "Créer un repère",
        "Crear marcador",
        "Wegpunkt erstellen",
    )
}

fn menu_items(
    game: &Game<'_>,
    menu: Menu,
    target: Option<PortalTarget>,
    show_3d: bool,
) -> Vec<(&'static str, MenuAction)> {
    if menu.waypoint.is_some() {
        let mut items = waypoint_menu(teleport_allowed(game));
        items.insert(0, (share_waypoint_label(), MenuAction::ShareWaypoint));
        items.push((
            if show_3d {
                tr(
                    "Hide in 3D world",
                    "Скрыть в 3D-мире",
                    "Masquer dans le monde 3D",
                    "Ocultar en el mundo 3D",
                    "In 3D-Welt ausblenden",
                )
            } else {
                tr(
                    "Show in 3D world",
                    "Показать в 3D-мире",
                    "Afficher dans le monde 3D",
                    "Mostrar en el mundo 3D",
                    "In 3D-Welt zeigen",
                )
            },
            MenuAction::Toggle3D,
        ));
        return items;
    }
    let mut items = vec![
        (chunk_information_label(), MenuAction::Information),
        (
            tr(
                "Copy coordinates",
                "Скопировать координаты",
                "Copier les coordonnées",
                "Copiar coordenadas",
                "Koordinaten kopieren",
            ),
            MenuAction::Copy,
        ),
        (
            tr(
                "Send coordinates to chat…",
                "Отправить координаты в чат…",
                "Envoyer les coordonnées dans le chat…",
                "Enviar coordenadas al chat…",
                "Koordinaten im Chat senden…",
            ),
            MenuAction::ShareCoordinates,
        ),
        (
            tr(
                "Create waypoint",
                "Поставить вейпоинт",
                "Créer un repère",
                "Crear marcador",
                "Wegpunkt erstellen",
            ),
            MenuAction::Waypoint,
        ),
    ];
    if menu.portal.is_some() && matches!(target, Some(PortalTarget::Exact { .. })) {
        items.push((
            tr(
                "Copy destination coordinates",
                "Скопировать координаты назначения",
                "Copier les coordonnées de destination",
                "Copiar coordenadas del destino",
                "Zielkoordinaten kopieren",
            ),
            MenuAction::CopyDestination,
        ));
    }
    if teleport_allowed(game) {
        if menu.portal.is_some() {
            if matches!(target, Some(PortalTarget::Exact { .. })) {
                items.push((
                    tr(
                        "Teleport to portal",
                        "Телепортироваться к порталу",
                        "Se téléporter au portail",
                        "Teletransportarse al portal",
                        "Zum Portal teleportieren",
                    ),
                    MenuAction::TeleportDestination,
                ));
            }
        } else {
            items.push((
                tr(
                    "Teleport here",
                    "Телепортироваться туда",
                    "Se téléporter ici",
                    "Teletransportarse aquí",
                    "Hierher teleportieren",
                ),
                MenuAction::Teleport,
            ));
        }
    }
    items
}

/// Whether the waypoint under the pointer is shown in the 3D world; defaults to
/// true for a point no longer in the current snapshot.
fn waypoint_spot(waypoint: &Waypoint) -> Spot {
    Spot {
        dimension: waypoint.dimension,
        x: waypoint.x,
        z: waypoint.z,
    }
}

fn waypoint_form(waypoint: &Waypoint, background: Mode) -> NameForm {
    NameForm {
        text: waypoint.name.clone(),
        color: waypoint.color,
        target: None,
        rename: Some(waypoint_spot(waypoint)),
        background,
    }
}

fn waypoint_show_3d(state: &State, spot: Spot) -> bool {
    state
        .waypoints
        .iter()
        .find(|waypoint| {
            waypoint.dimension == spot.dimension && waypoint.x == spot.x && waypoint.z == spot.z
        })
        .map_or(true, |waypoint| waypoint.show_3d)
}

fn menu_layout(
    host: &dyn ClientHost,
    size: [f32; 2],
    menu: Menu,
    subtitle: Option<&str>,
    items: &[(&'static str, MenuAction)],
) -> ([f32; 4], Vec<[f32; 4]>) {
    let mut width = sdk_text_width(host, &menu_title(menu));
    if let Some(subtitle) = subtitle {
        width = width.max(sdk_text_width(host, subtitle));
    }
    for (label, _) in items {
        width = width.max(sdk_text_width(host, label));
    }
    let width = (width + 32.).min((size[0] - 12.).clamp(40., 340.));
    let header = MENU_HEADER
        + if subtitle.is_some() {
            MENU_SUBLINE
        } else {
            0.0
        };
    let height = header + items.len() as f32 * MENU_ROW + MENU_PAD;
    let x = if menu.at[0] + width > size[0] - 6.0 {
        size[0] - width - 6.0
    } else {
        menu.at[0]
    }
    .max(6.0);
    let y = if menu.at[1] + height > size[1] - 6.0 {
        size[1] - height - 6.0
    } else {
        menu.at[1]
    }
    .max(6.0);
    let rect = [x, y, width, height];
    let rows = (0..items.len())
        .map(|index| {
            [
                rect[0] + 4.0,
                rect[1] + header + index as f32 * MENU_ROW,
                rect[2] - 8.0,
                MENU_ROW,
            ]
        })
        .collect();
    (rect, rows)
}

fn teleport_command(dimension: Dimension, at: [i32; 3], from: Dimension) -> String {
    let coords = format!(
        "{:.3} {:.3} {:.3}",
        f64::from(at[0]) + 0.5,
        f64::from(at[1]),
        f64::from(at[2]) + 0.5
    );
    if dimension == from {
        format!("tp {coords}")
    } else {
        format!("execute in {} run tp {coords}", dimension.id())
    }
}

fn default_waypoint_name(state: &State) -> String {
    localized_format!(
        "Waypoint {}",
        "Вейпоинт {}",
        "Repère {}",
        "Marcador {}",
        "Wegpunkt {}",
        state.waypoints.len() + 1
    )
}

fn copy_coordinates(game: &Game<'_>, state: &mut State, at: [i32; 3], success: &str) {
    let [x, y, z] = at;
    let host: &dyn mod_api::ClientHost = game;
    let copied = host.set_clipboard_text(&format!("{x} {y} {z}"));
    let message = if copied {
        success
    } else {
        tr(
            "Clipboard unavailable",
            "Буфер обмена недоступен",
            "Presse-papiers indisponible",
            "Portapapeles no disponible",
            "Zwischenablage nicht verfügbar",
        )
    };
    state.notice = Some((message.into(), Instant::now()));
}

fn perform_menu(game: &Game<'_>, state: &mut State, menu: Menu, action: MenuAction) {
    let Some(player) = game.native_player() else {
        state.menu = None;
        return;
    };
    let fallback = player.y.floor() as i32;
    let y = menu.height.unwrap_or(fallback);
    let target = portal_target(state, menu, fallback);
    state.menu = None;
    match action {
        MenuAction::Information => {
            state.info = Some(menu);
            state.info_scroll = runtime::ListScroll::default();
        }
        MenuAction::Copy => copy_coordinates(
            game,
            state,
            [menu.block[0], y, menu.block[1]],
            tr(
                "Coordinates copied",
                "Координаты скопированы",
                "Coordonnées copiées",
                "Coordenadas copiadas",
                "Koordinaten kopiert",
            ),
        ),
        MenuAction::ShareCoordinates => {
            let [x, z] = menu.block;
            let height = menu.height.map_or_else(String::new, |y| {
                let approximate = if menu.height_approximate { "≈" } else { "" };
                format!("  Y {approximate}{y}")
            });
            open_share(
                game,
                state,
                format!("{} · X {x}{height}  Z {z}", menu.dimension.label()),
            );
        }
        MenuAction::ShareWaypoint => {
            let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
            if let Some(waypoint) = controller
                .waypoints(&state.world)
                .into_iter()
                .find(|point| Some(waypoint_spot(point)) == menu.waypoint)
            {
                share_waypoint(game, state, &waypoint);
            }
        }
        MenuAction::Waypoint => {
            let target = Target {
                dimension: menu.dimension,
                x: menu.block[0],
                y,
                z: menu.block[1],
            };
            state.name_form = Some(NameForm {
                text: default_waypoint_name(state),
                color: default_waypoint_color(state),
                target: Some(target),
                rename: None,
                background: Mode::Map,
            });
            state.set_mode(Mode::Name);
            runtime::set_text_input(true);
        }
        MenuAction::CopyDestination => {
            if let Some(PortalTarget::Exact { at, .. }) = target {
                copy_coordinates(
                    game,
                    state,
                    at,
                    tr(
                        "Destination coordinates copied",
                        "Координаты назначения скопированы",
                        "Coordonnées de destination copiées",
                        "Coordenadas del destino copiadas",
                        "Zielkoordinaten kopiert",
                    ),
                );
            }
        }
        MenuAction::EditWaypoint | MenuAction::TeleportWaypoint => {
            let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
            let points = controller.waypoints(&state.world);
            let Some(waypoint) = points
                .iter()
                .find(|w| Some(waypoint_spot(w)) == menu.waypoint)
            else {
                return;
            };
            if action == MenuAction::EditWaypoint {
                state.name_form = Some(waypoint_form(waypoint, Mode::Map));
                state.set_mode(Mode::Name);
                runtime::set_text_input(true);
            } else if teleport_allowed(game) {
                state.pending_command = Some(teleport_command(
                    waypoint.dimension,
                    [waypoint.x, waypoint.y, waypoint.z],
                    Dimension::from_id(player.dimension),
                ));
                state.close = true;
            }
        }
        MenuAction::MoveView => {}
        MenuAction::Teleport => {
            if !teleport_allowed(game) {
                return;
            }
            state.pending_command = Some(teleport_command(
                menu.dimension,
                [menu.block[0], y + 1, menu.block[1]],
                Dimension::from_id(player.dimension),
            ));
            state.close = true;
        }
        MenuAction::TeleportDestination => {
            if !teleport_allowed(game) {
                return;
            }
            if let Some(PortalTarget::Exact { dimension, at }) = target {
                state.pending_command = Some(teleport_command(
                    dimension,
                    at,
                    Dimension::from_id(player.dimension),
                ));
                state.close = true;
            }
        }
        MenuAction::DeleteWaypoint => {
            if let Some(spot) = menu.waypoint {
                runtime::initialize(game.native_data_dir(runtime::MOD_ID)).remove_waypoint(
                    &state.world,
                    spot.dimension,
                    spot.x,
                    spot.z,
                );
                state.notice = Some((
                    tr(
                        "Waypoint deleted",
                        "Вейпоинт удалён",
                        "Repère supprimé",
                        "Marcador eliminado",
                        "Wegpunkt gelöscht",
                    )
                    .into(),
                    Instant::now(),
                ));
            }
        }
        MenuAction::Toggle3D => {
            if let Some(spot) = menu.waypoint {
                let show_3d = waypoint_show_3d(state, spot);
                runtime::initialize(game.native_data_dir(runtime::MOD_ID)).set_waypoint_3d(
                    &state.world,
                    spot.dimension,
                    spot.x,
                    spot.z,
                    !show_3d,
                );
            }
        }
    }
}

fn draw_menu(game: &Game<'_>, batch: &mut HudBatch, state: &State) {
    let Some(menu) = state.menu else {
        return;
    };
    let Some(player) = game.native_player() else {
        return;
    };
    let subtitle = menu_subtitle(state, menu, &player);
    let target = portal_target(state, menu, player.y.floor() as i32);
    let show_3d = menu
        .waypoint
        .map_or(true, |spot| waypoint_show_3d(state, spot));
    let items = menu_items(game, menu, target, show_3d);
    draw_context_menu(game, batch, menu, subtitle.as_deref(), &items);
}

fn draw_context_menu(
    game: &Game<'_>,
    batch: &mut HudBatch,
    menu: Menu,
    subtitle: Option<&str>,
    items: &[(&'static str, MenuAction)],
) {
    let mouse = game.cursor();
    draw_context_menu_sdk(
        game,
        &mut super::host::draw::GameDrawContext::new(game, batch),
        mouse,
        menu,
        subtitle,
        items,
    );
}

fn draw_context_menu_sdk(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
    menu: Menu,
    subtitle: Option<&str>,
    items: &[(&'static str, MenuAction)],
) {
    let has_subtitle = subtitle.is_some();
    let (rect, rows) = menu_layout(host, draw.size(), menu, subtitle, items);
    vanilla_popup_sdk(draw, rect);
    draw.text(
        &menu_title(menu),
        [rect[0] + 8.0, rect[1] + 5.0],
        0xffffffff,
        true,
    );
    if let Some(subtitle) = subtitle {
        draw.text(
            subtitle,
            [rect[0] + 8.0, rect[1] + MENU_HEADER - 3.0],
            0xffd8b0ff,
            true,
        );
    }
    let header = MENU_HEADER + if has_subtitle { MENU_SUBLINE } else { 0.0 };
    draw.fill(
        [rect[0] + 4.0, rect[1] + header - 1.0, rect[2] - 8.0, 1.0],
        0x60ffffff,
    );
    for ((label, action), row) in items.iter().zip(rows) {
        let [x, y, w, h] = row;
        button_background_sdk(draw, [x, y, w, h - 1.], true, inside(mouse, row));
        paint_button_icon_sdk(draw, action_icon(*action), [x + 5., y + 3.], true);
        draw.text(
            &fit_text_with(label, row[2] - 23., |s| draw.text_width(s)),
            [x + 18., y + 3.],
            0xffffffff,
            true,
        );
    }
}

fn draw_notice(game: &Game<'_>, batch: &mut HudBatch, state: &State) {
    draw_notice_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        runtime::initialize(game.native_data_dir(runtime::MOD_ID)),
        state,
    );
}

fn draw_notice_sdk(draw: &mut dyn DrawContext, controller: &runtime::Controller, state: &State) {
    let [width, height] = draw.size();
    if let Some(error) = controller.maps.status() {
        let text = localized_format!(
            "Map cache: {}",
            "Кеш карты: {}",
            "Cache carte : {}",
            "Caché: {}",
            "Karten-Cache: {}",
            error
        );
        draw.fill([0.0, height - 20.0, width, 20.0], 0xc8280808);
        draw.fill([0.0, height - 20.0, width, 1.0], 0xffff5555);
        draw.text(&text, [6.0, height - 15.0], 0xffffd24a, true);
    }
    let Some((text, since)) = state.notice.as_ref() else {
        return;
    };
    if since.elapsed() > Duration::from_secs(2) {
        return;
    }
    let text_width = draw.text_width(text);
    let x = (width - text_width) / 2.0;
    let y = height - 38.0;
    vanilla_tooltip_box_sdk(draw, [x, y, text_width, 9.0]);
    draw.text(text, [x, y], 0xffffd24a, true);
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
    Info,
    Toggle,
}

impl ButtonIcon {
    fn art(self) -> ([&'static str; 8], [u32; 3]) {
        match self {
            Self::Add => (
                [
                    "........", "...11...", "...12...", ".111221.", ".122221.", "...12...",
                    "...11...", "........",
                ],
                [0xff259756, 0xff94f4a8, 0xffe9ffef],
            ),
            Self::Back => (
                [
                    "........", "...1....", "..12....", ".122111.", "1222221.", ".122111.",
                    "..12....", "...1....",
                ],
                [0xff4383bc, 0xffb8e6ff, 0xffeefaff],
            ),
            Self::Edit => (
                [
                    ".....33.", "....3223", "...3213.", "..3213..", ".3213...", "3213....",
                    "213.....", "1.......",
                ],
                [0xff9d642d, 0xffffdf77, 0xfff6a74d],
            ),
            Self::Delete => (
                [
                    "...22...", ".222222.", "..1111..", "..1231..", "..1231..", "..1231..",
                    "..1111..", "........",
                ],
                [0xffbb3a4b, 0xffff8588, 0xfff75b67],
            ),
            Self::View => (
                [
                    "........", "..1111..", ".123321.", "12311321", "12311321", ".123321.",
                    "..1111..", "........",
                ],
                [0xff2a8a9d, 0xff89f0e0, 0xffd0fff8],
            ),
            Self::Save => (
                [
                    ".11111..", ".122211.", ".122311.", ".111111.", ".133331.", ".132231.",
                    ".133331.", ".111111.",
                ],
                [0xff427dc1, 0xff88b9f0, 0xffd2ecff],
            ),
            Self::Cancel => (
                [
                    "........", ".12..21.", "..1221..", "...22...", "...22...", "..1221..",
                    ".12..21.", "........",
                ],
                [0xffab415a, 0xffffa0a2, 0xffffd1cc],
            ),
            Self::Cache => (
                [
                    "..2222..", ".233332.", ".111111.", ".233332.", ".111111.", ".233332.",
                    "..1111..", "........",
                ],
                [0xff936730, 0xfff6b953, 0xffffe29b],
            ),
            Self::Refresh => (
                [
                    "..222...", ".21122..", "21...222", "2....132", "231....2", "222...12",
                    "..22112.", "...222..",
                ],
                [0xff328c7f, 0xff83dfb6, 0xffd2ffe4],
            ),
            Self::Previous => (
                [
                    "........", "....21..", "...21...", "..21....", "..21....", "...21...",
                    "....21..", "........",
                ],
                [0xff477eb1, 0xffa8d7ff, 0xffeefaff],
            ),
            Self::Next => (
                [
                    "........", "..12....", "...12...", "....12..", "....12..", "...12...",
                    "..12....", "........",
                ],
                [0xff477eb1, 0xffa8d7ff, 0xffeefaff],
            ),
            Self::Move => (
                [
                    "...22...", "...22...", ".11..11.", "22.33.22", "22.33.22", ".11..11.",
                    "...22...", "...22...",
                ],
                [0xff4678cb, 0xff8cd8ff, 0xfff0fbff],
            ),
            Self::Copy => (
                [
                    ".1111...", ".122111.", ".1221321", ".1111321", "...13321", "...13321",
                    "...11111", "........",
                ],
                [0xff7587c0, 0xffaebdf4, 0xffeceeff],
            ),
            Self::Teleport => (
                [
                    ".....22.", "....21..", "...21...", "..22222.", "...121..", "..121...",
                    ".121....", ".11.....",
                ],
                [0xffb773fe, 0xfff9d366, 0xfffff0c0],
            ),
            Self::Info => (
                [
                    "..1111..", ".112111.", "11111111", "11122111", "11112111", "11112111",
                    ".112211.", "..1111..",
                ],
                [0xff3e7db7, 0xffe4f8ff, 0xff84cffd],
            ),
            Self::Toggle => (
                [
                    "........", ".111111.", "12332221", "12332221", "12222221", ".111111.",
                    "........", "........",
                ],
                [0xff37766d, 0xff60a997, 0xffc2ffe0],
            ),
        }
    }
}

fn paint_button_icon(
    game: &Game<'_>,
    batch: &mut HudBatch,
    icon: ButtonIcon,
    at: [f32; 2],
    enabled: bool,
) {
    paint_button_icon_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        icon,
        at,
        enabled,
    );
}

fn paint_button_icon_sdk(
    draw: &mut dyn DrawContext,
    icon: ButtonIcon,
    at: [f32; 2],
    enabled: bool,
) {
    let (rows, colors) = icon.art();
    let colors = colors.map(|color| {
        if enabled {
            color
        } else {
            (color & 0x00ffffff) | 0x60000000
        }
    });
    draw_icon(draw, at, &rows, colors);
}

fn action_icon(action: MenuAction) -> ButtonIcon {
    match action {
        MenuAction::Copy
        | MenuAction::CopyDestination
        | MenuAction::ShareCoordinates
        | MenuAction::ShareWaypoint => ButtonIcon::Copy,
        MenuAction::Waypoint => ButtonIcon::Add,
        MenuAction::DeleteWaypoint => ButtonIcon::Delete,
        MenuAction::EditWaypoint => ButtonIcon::Edit,
        MenuAction::Teleport | MenuAction::TeleportWaypoint | MenuAction::TeleportDestination => {
            ButtonIcon::Teleport
        }
        MenuAction::MoveView => ButtonIcon::Move,
        MenuAction::Toggle3D => ButtonIcon::Toggle,
        MenuAction::Information => ButtonIcon::Info,
    }
}

fn button_background(
    game: &Game<'_>,
    batch: &mut HudBatch,
    rect: [f32; 4],
    enabled: bool,
    highlighted: bool,
) {
    button_background_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        rect,
        enabled,
        highlighted,
    );
}

fn button_background_sdk(
    draw: &mut dyn DrawContext,
    rect: [f32; 4],
    enabled: bool,
    highlighted: bool,
) {
    let sprite = match (enabled, highlighted) {
        (false, _) => "gui/sprites/widget/button_disabled",
        (true, true) => "gui/sprites/widget/button_highlighted",
        (true, false) => "gui/sprites/widget/button",
    };
    draw.gui_nine_slice(sprite, rect, u32::MAX);
}

fn vanilla_modal_backdrop_sdk(draw: &mut dyn DrawContext) {
    let [w, h] = draw.size();
    draw.fill_gradient([0.0, 0.0, w, h], 0xc0101010, 0xd0101010);
}

fn vanilla_popup_sdk(draw: &mut dyn DrawContext, rect: [f32; 4]) {
    draw.gui_nine_slice("gui/sprites/popup/background", rect, u32::MAX);
}

fn vanilla_tooltip_box_sdk(draw: &mut dyn DrawContext, content: [f32; 4]) {
    let rect = [
        content[0] - 12.0,
        content[1] - 12.0,
        content[2] + 24.0,
        content[3] + 24.0,
    ];
    draw.gui_nine_slice("gui/sprites/tooltip/background", rect, u32::MAX);
    draw.gui_nine_slice("gui/sprites/tooltip/frame", rect, u32::MAX);
}

fn vanilla_text_field_sdk(draw: &mut dyn DrawContext, rect: [f32; 4], focused: bool) {
    let sprite = if focused {
        "gui/sprites/widget/text_field_highlighted"
    } else {
        "gui/sprites/widget/text_field"
    };
    draw.gui_nine_slice(sprite, rect, u32::MAX);
}

fn vanilla_scrollbar_sdk(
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

fn vanilla_list_row_sdk(draw: &mut dyn DrawContext, rect: [f32; 4], selected: bool, hovered: bool) {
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

fn button(
    game: &Game<'_>,
    batch: &mut HudBatch,
    icon: ButtonIcon,
    rect: [f32; 4],
    label: &str,
    mouse: [f32; 2],
    enabled: bool,
) {
    button_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        icon,
        rect,
        label,
        mouse,
        enabled,
    );
}

fn button_sdk(
    draw: &mut dyn DrawContext,
    icon: ButtonIcon,
    rect: [f32; 4],
    label: &str,
    mouse: [f32; 2],
    enabled: bool,
) {
    button_background_sdk(draw, rect, enabled, inside(mouse, rect));
    let text_color = if enabled { 0xffffffff } else { 0xffa0a0a0 };
    let icon_width = if label.is_empty() { 8. } else { 12. };
    let label = fit_text_with(label, (rect[2] - icon_width - 6.).max(0.), |s| {
        draw.text_width(s)
    });
    let x = rect[0] + (rect[2] - draw.text_width(&label) - icon_width) / 2.;
    paint_button_icon_sdk(
        draw,
        icon,
        [x.round(), (rect[1] + (rect[3] - 8.) / 2.).round()],
        enabled,
    );
    draw.text(
        &label,
        [x + icon_width, rect[1] + (rect[3] - 10.) / 2.],
        text_color,
        true,
    );
}

fn waypoint_visible_rows(height: f32) -> usize {
    (((height - 90.0) / 42.0).floor() as usize).clamp(1, 12)
}

fn waypoint_row_at(state: &State, width: f32, height: f32, index: usize) -> Option<[f32; 4]> {
    let start = state.waypoint_scroll.offset(
        state
            .waypoints
            .len()
            .saturating_sub(waypoint_visible_rows(height)),
    );
    if index < start || index >= start + waypoint_visible_rows(height) {
        return None;
    }
    let row = index - start;
    Some([
        12.0,
        44.0 + row as f32 * 42.0,
        (width - 24.0).max(1.0),
        41.0,
    ])
}

/// The clickable 3D-visibility toggle at the right end of a waypoint row.
fn waypoint_3d_rect(row: [f32; 4]) -> [f32; 4] {
    [row[0] + row[2] - 30.0, row[1] + 10.0, 26.0, 18.0]
}

// Shared by drawing and hit testing, including narrow GUI viewports.
fn waypoint_actions(width: f32, height: f32) -> [[f32; 4]; 4] {
    let button_width = ((width - 42.0) / 4.0).max(1.0);
    std::array::from_fn(|i| {
        [
            12.0 + i as f32 * (button_width + 6.0),
            height - 42.0,
            button_width,
            18.0,
        ]
    })
}

fn show_selected_waypoint(state: &mut State) -> Option<Dimension> {
    let waypoint = state.waypoints.get(state.waypoint_selected?)?;
    if waypoint.world != state.world {
        return None;
    }
    let spot = Spot {
        dimension: waypoint.dimension,
        x: waypoint.x,
        z: waypoint.z,
    };
    state.map_focus = Some(spot);
    state.set_mode(Mode::Map);
    state.menu = None;
    state.dragging = false;
    state.elapsed = 1.0;
    Some(spot.dimension)
}

// Apply after the normal dimension/mode transition so it cannot recenter on
// the player and overwrite the requested waypoint on the following frame.
fn apply_map_focus(state: &mut State, large: bool, selected: Dimension) {
    if large
        && let Some(spot) = state.map_focus.take()
        && spot.dimension == selected
    {
        state
            .camera
            .snap([f64::from(spot.x) + 0.5, f64::from(spot.z) + 0.5]);
        state.frame = None;
    }
}

fn draw_waypoints_screen(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    controller: &runtime::Controller,
    state: &State,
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
    let create = [width - 260.0, 6.0, 120.0, 18.0];
    let back = [width - 132.0, 6.0, 120.0, 18.0];
    button_sdk(
        draw,
        ButtonIcon::Add,
        create,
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
    button_sdk(
        draw,
        ButtonIcon::Back,
        back,
        tr("Back", "Назад", "Retour", "Volver", "Zurück"),
        mouse,
        true,
    );
    if state.waypoints.is_empty() {
        draw.text(
            tr(
                "No waypoints yet. Right-click the map or choose “Create here”.",
                "Вейпоинтов пока нет. ПКМ на карте или «Создать здесь».",
                "Aucun repère. Faites un clic droit sur la carte ou choisissez « Créer ici ».",
                "Aún no hay marcadores. Haz clic derecho en el mapa o elige «Crear aquí».",
                "Noch keine Wegpunkte. Rechtsklick auf die Karte oder „Hier erstellen“ wählen.",
            ),
            [16.0, 50.0],
            0xffaaaaaa,
            true,
        );
    }
    let mut biome_tooltip = None;
    for (index, waypoint) in state.waypoints.iter().enumerate() {
        let Some(row) = waypoint_row_at(state, width, height, index) else {
            continue;
        };
        let selected = state.waypoint_selected == Some(index);
        vanilla_list_row_sdk(draw, row, selected, inside(mouse, row));
        let letter_x = row[0] + 6.0;
        if waypoint.icon == runtime::WaypointIcon::Skull {
            runtime::draw_waypoint_skull([letter_x + 4.0, row[1] + 8.0], 10.0, |rect, color| {
                draw.fill(rect, color)
            });
        }
        let letter = waypoint_text(state, index, waypoint);
        if waypoint.icon == runtime::WaypointIcon::Letter {
            draw.text(
                &letter,
                [letter_x, row[1] + 3.0],
                waypoint_argb(waypoint.color),
                false,
            );
        }
        let name_x = letter_x + draw.text_width(&letter).max(6.0) + 6.0;
        draw.text(&waypoint.name, [name_x, row[1] + 3.0], 0xffffffff, true);
        let biome = waypoint.biome.as_deref();
        let biome_x = name_x + draw.text_width(&waypoint.name) + 7.0;
        let right = row[0] + row[2] - 30.0;
        if biome_x + runtime::BIOME_ICON_SIZE as f32 <= right {
            biome_icon_sdk(draw, biome, [biome_x, row[1] + 3.0]);
            if let Some(biome) = biome {
                let label_x = biome_x + 20.0;
                if label_x < right {
                    let label =
                        fit_text_with(&localized_biome(host, biome), right - label_x, |s| {
                            draw.text_width(s)
                        });
                    draw.text(&label, [label_x, row[1] + 3.0], 0xff8fcf86, false);
                }
            }
            if inside(mouse, [biome_x, row[1] + 2.0, right - biome_x, 17.0]) {
                let label = biome.map_or_else(
                    || tr("Biome: —", "биом: —", "Biome : —", "Bioma: —", "Biom: —").to_owned(),
                    |biome| localized_biome(host, biome),
                );
                biome_tooltip = Some(label);
            }
        }
        dimension_icon_sdk(draw, waypoint.dimension, [row[0] + 6.0, row[1] + 22.0]);
        draw.text(
            &format!(
                "{}  {} {} {}",
                waypoint.dimension.label(),
                waypoint.x,
                waypoint.y,
                waypoint.z
            ),
            [row[0] + 26.0, row[1] + 25.0],
            0xffa0a0a0,
            true,
        );
        let toggle = waypoint_3d_rect(row);
        let on = waypoint.show_3d;
        button_background_sdk(draw, toggle, true, on || inside(mouse, toggle));
        paint_button_icon_sdk(
            draw,
            ButtonIcon::Toggle,
            [toggle[0] + 3., toggle[1] + 5.],
            on,
        );
        draw.text(
            "3D",
            [toggle[0] + 12., toggle[1] + 4.],
            if on { 0xffffffff } else { 0xffa0a0a0 },
            true,
        );
    }
    let bottom = height - 42.0;
    let selected = state
        .waypoint_selected
        .and_then(|index| state.waypoints.get(index));
    let [rename, delete, show, share] = waypoint_actions(width, height);
    button_sdk(
        draw,
        ButtonIcon::Edit,
        rename,
        tr("Edit", "Изменить", "Modifier", "Editar", "Bearbeiten"),
        mouse,
        selected.is_some(),
    );
    button_sdk(
        draw,
        ButtonIcon::Delete,
        delete,
        tr("Delete", "Удалить", "Supprimer", "Eliminar", "Löschen"),
        mouse,
        selected.is_some(),
    );
    button_sdk(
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
        selected.is_some(),
    );
    button_sdk(
        draw,
        ButtonIcon::Copy,
        share,
        share_button_label(),
        mouse,
        selected.is_some(),
    );
    let hint = tr(
        "Select a waypoint to see its colour, name, biome and coordinates",
        "Выберите точку, чтобы увидеть её цвет, имя, биом и координаты",
        "Sélectionnez un repère pour voir sa couleur, son nom, son biome et ses coordonnées",
        "Selecciona un marcador para ver su color, nombre, bioma y coordenadas",
        "Wegpunkt auswählen, um Farbe, Namen, Biom und Koordinaten anzuzeigen",
    );
    draw.text(hint, [12.0, bottom + 24.0], 0xffa0a0a0, true);
    draw_notice_sdk(draw, controller, state);
    if let Some(label) = biome_tooltip {
        draw_tooltip_sdk(draw, &label, mouse);
    }
}

const NAME_FORM_HEIGHT: f32 = 126.0;

fn name_form_rect(viewport_width: f32, height: f32) -> [f32; 4] {
    let width = 340.0_f32.min(viewport_width - 24.0);
    [
        (viewport_width - width) / 2.0,
        height / 2.0 - NAME_FORM_HEIGHT / 2.0,
        width,
        NAME_FORM_HEIGHT,
    ]
}

fn color_swatch_at(rect: [f32; 4], index: usize) -> [f32; 4] {
    [
        rect[0] + 10.0 + index as f32 * 22.0,
        rect[1] + 61.0,
        18.0,
        18.0,
    ]
}

fn name_form_buttons(rect: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    let save = [
        rect[0] + rect[2] - 184.0,
        rect[1] + rect[3] - 24.0,
        80.0,
        18.0,
    ];
    let cancel = [
        rect[0] + rect[2] - 96.0,
        rect[1] + rect[3] - 24.0,
        80.0,
        18.0,
    ];
    (save, cancel)
}

fn draw_name_panel(draw: &mut dyn DrawContext, form: &NameForm, mouse: [f32; 2]) {
    let [width, height] = draw.size();
    vanilla_modal_backdrop_sdk(draw);
    let rect = name_form_rect(width, height);
    vanilla_popup_sdk(draw, rect);
    draw.text(
        if form.rename.is_some() {
            tr(
                "Edit waypoint",
                "Изменить вейпоинт",
                "Modifier le repère",
                "Editar marcador",
                "Wegpunkt bearbeiten",
            )
        } else {
            tr(
                "Waypoint name",
                "Название вейпоинта",
                "Nom du repère",
                "Nombre del marcador",
                "Wegpunktname",
            )
        },
        [rect[0] + 10.0, rect[1] + 8.0],
        0xffffffff,
        true,
    );
    let field = [rect[0] + 10.0, rect[1] + 26.0, rect[2] - 20.0, 18.0];
    vanilla_text_field_sdk(draw, field, true);
    draw.text(
        &format!("{}_", form.text),
        [field[0] + 4.0, field[1] + 5.0],
        0xffffffff,
        true,
    );
    draw.text(
        tr("Colour", "Цвет", "Couleur", "Color", "Farbe"),
        [rect[0] + 10.0, rect[1] + 49.0],
        0xffa0a0a0,
        true,
    );
    for (index, &color) in runtime::WAYPOINT_COLORS.iter().enumerate() {
        let [x, y, w, h] = color_swatch_at(rect, index);
        let swatch = [x, y, w, h];
        button_background_sdk(
            draw,
            swatch,
            true,
            form.color == color || inside(mouse, swatch),
        );
        draw.fill([x + 4., y + 4., w - 8., h - 8.], waypoint_argb(color));
    }
    let (save, cancel) = name_form_buttons(rect);
    button_sdk(
        draw,
        ButtonIcon::Save,
        save,
        tr("Save", "Сохранить", "Enregistrer", "Guardar", "Speichern"),
        mouse,
        true,
    );
    button_sdk(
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
        0xffa0a0a0,
        true,
    );
}

fn draw_tooltip(game: &Game<'_>, batch: &mut HudBatch, text: &str, at: [f32; 2]) {
    draw_tooltip_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        text,
        at,
    );
}

fn draw_tooltip_sdk(draw: &mut dyn DrawContext, text: &str, at: [f32; 2]) {
    let [width, _] = draw.size();
    let text_width = draw.text_width(text);
    let x = (at[0] + 10.0).min(width - text_width - 10.0).max(4.0);
    let y = (at[1] - 18.0).max(4.0);
    vanilla_tooltip_box_sdk(draw, [x, y, text_width, 9.0]);
    draw.text(text, [x, y], 0xffffd24a, true);
}

// Hit-test the full short label of the waypoint under the map pointer.
fn waypoint_at_pointer<'a>(
    game: &Game<'_>,
    state: &'a State,
    view: &View,
    rect: [f32; 4],
    mouse: [f32; 2],
) -> Option<&'a Waypoint> {
    waypoint_hit(
        game,
        &state.waypoints,
        &state.waypoint_labels,
        view,
        rect,
        mouse,
    )
}

fn waypoint_hit<'a>(
    host: &dyn ClientHost,
    points: &'a [Waypoint],
    labels: &[String],
    view: &View,
    rect: [f32; 4],
    mouse: [f32; 2],
) -> Option<&'a Waypoint> {
    points
        .iter()
        .enumerate()
        .filter_map(|(index, waypoint)| {
            if waypoint.dimension != view.dimension {
                return None;
            }
            let pixel = view.screen_at([f64::from(waypoint.x) + 0.5, f64::from(waypoint.z) + 0.5]);
            let dx = mouse[0] - (rect[0] + pixel[0] as f32 * rect[2] / view.width as f32);
            let dy = mouse[1] - (rect[1] + pixel[1] as f32 * rect[3] / view.height as f32);
            let radius = if waypoint.icon == runtime::WaypointIcon::Letter {
                labels
                    .get(index)
                    .map_or(7., |label| (sdk_text_width(host, label) + 4.).max(14.) / 2.)
            } else {
                7.
            };
            (dx.abs() <= radius && dy.abs() <= 7.).then_some((waypoint, dx * dx + dy * dy))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(waypoint, _)| waypoint)
}

fn portal_near(state: &State, dimension: Dimension, block: [i32; 2]) -> Option<(Portal, [i32; 3])> {
    state
        .portals
        .iter()
        .filter(|(at_dimension, at, _)| {
            *at_dimension == dimension
                && (at[0] - block[0]).abs() <= 2
                && (at[2] - block[1]).abs() <= 2
        })
        .min_by_key(|(_, at, _)| {
            let dx = at[0] - block[0];
            let dz = at[2] - block[1];
            dx * dx + dz * dz
        })
        .map(|(_, at, kind)| (*kind, *at))
}

fn world_screen(view: &View, rect: [f32; 4], at: [f64; 2]) -> [f32; 2] {
    let pixel = view.screen_at(at);
    [
        rect[0] + pixel[0] as f32 * rect[2] / view.width as f32,
        rect[1] + pixel[1] as f32 * rect[3] / view.height as f32,
    ]
}

type ScreenSegment = ([f32; 2], [f32; 2]);

fn draw_segments(
    game: &Game<'_>,
    batch: &mut HudBatch,
    rect: [f32; 4],
    segments: &[ScreenSegment],
    color: u32,
) {
    for &(from, to) in segments {
        draw_line(game, batch, from, to, rect, color);
    }
}

fn world_box_segments(view: &View, rect: [f32; 4], bounds: [f64; 4]) -> Vec<ScreenSegment> {
    let [x0, z0, x1, z1] = bounds;
    let corners = [[x0, z0], [x1, z0], [x1, z1], [x0, z1]];
    let points = corners.map(|corner| world_screen(view, rect, corner));
    (0..4)
        .map(|index| (points[index], points[(index + 1) % 4]))
        .collect()
}

fn draw_world_box(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    bounds: [f64; 4],
    color: u32,
) {
    draw_segments(
        game,
        batch,
        rect,
        &world_box_segments(view, rect, bounds),
        color,
    );
}

fn circle_segments(
    view: &View,
    rect: [f32; 4],
    center: [f64; 2],
    radius: f64,
) -> Vec<ScreenSegment> {
    if radius <= 0.0 {
        return Vec::new();
    }
    let count = 96;
    let mut segments = Vec::with_capacity(count);
    let mut previous = world_screen(view, rect, [center[0] + radius, center[1]]);
    for index in 1..=count {
        let angle = std::f64::consts::TAU * index as f64 / count as f64;
        let point = world_screen(
            view,
            rect,
            [
                center[0] + angle.cos() * radius,
                center[1] + angle.sin() * radius,
            ],
        );
        segments.push((previous, point));
        previous = point;
    }
    segments
}

// The outer edges of the chunks the game actually draws at this radius,
// including the slack `in_view_distance` allows on each axis.
fn chunk_border_segments(
    view: &View,
    rect: [f32; 4],
    center: (i32, i32),
    radius: i32,
) -> Vec<ScreenSegment> {
    if radius < 1 {
        return Vec::new();
    }
    let mut rows = Vec::new();
    for dz in -radius..=radius {
        let mut min_dx = None;
        let mut max_dx = None;
        for dx in -radius..=radius {
            if horizon_client::streaming::in_view_distance((0, 0), radius, dx, dz) {
                min_dx = Some(min_dx.map_or(dx, |value: i32| value.min(dx)));
                max_dx = Some(max_dx.map_or(dx, |value: i32| value.max(dx)));
            }
        }
        if let (Some(min_dx), Some(max_dx)) = (min_dx, max_dx) {
            rows.push((dz, min_dx, max_dx));
        }
    }
    let Some(first) = rows.first().copied() else {
        return Vec::new();
    };
    let last = *rows.last().unwrap();
    let world = |dx: i32, dz: i32| {
        [
            f64::from(center.0 + dx) * 16.0,
            f64::from(center.1 + dz) * 16.0,
        ]
    };
    let mut segments = Vec::new();
    segments.push((
        world_screen(view, rect, world(first.1, first.0)),
        world_screen(view, rect, world(first.2 + 1, first.0)),
    ));
    segments.push((
        world_screen(view, rect, world(last.2 + 1, last.0 + 1)),
        world_screen(view, rect, world(last.1, last.0 + 1)),
    ));
    for (index, &(dz, min_dx, max_dx)) in rows.iter().enumerate() {
        let left = world(min_dx, dz);
        let right = world(max_dx + 1, dz);
        segments.push((
            world_screen(view, rect, left),
            world_screen(view, rect, [left[0], left[1] + 16.0]),
        ));
        segments.push((
            world_screen(view, rect, right),
            world_screen(view, rect, [right[0], right[1] + 16.0]),
        ));
        if let Some(&(_, next_min, next_max)) = rows.get(index + 1) {
            if next_min != min_dx {
                segments.push((
                    world_screen(view, rect, [left[0], left[1] + 16.0]),
                    world_screen(view, rect, [world(next_min, dz + 1)[0], left[1] + 16.0]),
                ));
            }
            if next_max != max_dx {
                segments.push((
                    world_screen(view, rect, [right[0], right[1] + 16.0]),
                    world_screen(
                        view,
                        rect,
                        [world(next_max + 1, dz + 1)[0], right[1] + 16.0],
                    ),
                ));
            }
        }
    }
    segments
}

fn segment_distance(point: [f32; 2], from: [f32; 2], to: [f32; 2]) -> f32 {
    let vx = to[0] - from[0];
    let vy = to[1] - from[1];
    let wx = point[0] - from[0];
    let wy = point[1] - from[1];
    let length = vx * vx + vy * vy;
    let t = if length > 0.0 {
        ((wx * vx + wy * vy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = point[0] - (from[0] + vx * t);
    let dy = point[1] - (from[1] + vy * t);
    (dx * dx + dy * dy).sqrt()
}

fn segments_distance(point: [f32; 2], segments: &[ScreenSegment]) -> f32 {
    segments
        .iter()
        .map(|&(from, to)| segment_distance(point, from, to))
        .fold(f32::INFINITY, f32::min)
}

fn draw_border_hint(
    game: &Game<'_>,
    batch: &mut HudBatch,
    text: &str,
    mouse: [f32; 2],
    rect: [f32; 4],
) {
    if !inside(mouse, rect) {
        return;
    }
    let width = game.map_text_width(text);
    let x = (mouse[0] + 12.0)
        .min(rect[0] + rect[2] - width - 6.0)
        .max(rect[0] + 4.0);
    let y = (mouse[1] - 16.0).max(rect[1] + 4.0);
    {
        let mut draw = super::host::draw::GameDrawContext::new(game, batch);
        vanilla_tooltip_box_sdk(&mut draw, [x, y, width, 9.0]);
    }
    game.map_text(batch, text, [x, y], 0xffff9a9a, true);
}

fn draw_border(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    mouse: Option<[f32; 2]>,
) {
    let border_color = 0xffe04040;
    let mut labels = Vec::<(String, Vec<ScreenSegment>)>::new();
    if matches!(view.dimension, Dimension::Overworld | Dimension::Nether) {
        let [mut min_x, mut min_z, mut max_x, mut max_z] = game.border.bounds();
        if view.dimension == Dimension::Nether {
            min_x /= 8.0;
            min_z /= 8.0;
            max_x /= 8.0;
            max_z /= 8.0;
        }
        let segments = world_box_segments(view, rect, [min_x, min_z, max_x, max_z]);
        draw_segments(game, batch, rect, &segments, border_color);
        if view.large {
            labels.push((
                tr(
                    "World border",
                    "Граница мира",
                    "Bordure du monde",
                    "Borde del mundo",
                    "Weltgrenze",
                )
                .to_owned(),
                segments,
            ));
        }
    }

    let Some(player) = game.native_player() else {
        return;
    };
    if view.dimension != Dimension::from_id(player.dimension) {
        return;
    }
    let center = game.streaming.center;
    let center_blocks = [
        f64::from(center.0) * 16.0 + 8.0,
        f64::from(center.1) * 16.0 + 8.0,
    ];
    // The game's view still shows the first ring outside the nominal radius
    // while chunks arrive, so draw one extra chunk to contain it.
    let chunk_radius = match &game.remote {
        Some(remote) => game.streaming.radius.min(remote.view_distance + 1),
        None => game.streaming.radius,
    }
    .max(0)
        + 1;
    let full_radius = if game.lod.is_some() {
        chunk_radius.max(game.lod_distance() as i32)
    } else {
        chunk_radius
    };
    let chunk_segments = chunk_border_segments(view, rect, center, chunk_radius);
    draw_segments(game, batch, rect, &chunk_segments, border_color);
    if view.large {
        labels.push((
            localized_format!(
                "Chunk render: {} chunks",
                "Прорисовка чанков: {} чанков",
                "Rendu des chunks : {} chunks",
                "Render de chunks: {} chunks",
                "Chunk-Sichtweite: {} Chunks",
                chunk_radius
            ),
            chunk_segments,
        ));
    }
    if full_radius > chunk_radius {
        let lod_segments =
            circle_segments(view, rect, center_blocks, f64::from(full_radius) * 16.0);
        draw_segments(game, batch, rect, &lod_segments, border_color);
        if view.large {
            labels.push((
                localized_format!(
                    "Actual render (LOD): {} chunks",
                    "Фактическая прорисовка (LOD): {} чанков",
                    "Rendu réel (LOD) : {} chunks",
                    "Render real (LOD): {} chunks",
                    "Tatsächliche Sichtweite (LOD): {} Chunks",
                    full_radius
                ),
                lod_segments,
            ));
        }
    }
    if view.large
        && let Some(mouse) = mouse
    {
        let mut nearest: Option<(f32, &String)> = None;
        for (text, segments) in &labels {
            let distance = segments_distance(mouse, segments);
            let closer = nearest.is_none_or(|(best, _)| distance < best);
            if distance <= 8.0 && closer {
                nearest = Some((distance, text));
            }
        }
        if let Some((_, text)) = nearest {
            draw_border_hint(game, batch, text, mouse, rect);
        }
    }
}

fn draw_line(
    game: &Game<'_>,
    batch: &mut HudBatch,
    mut from: [f32; 2],
    mut to: [f32; 2],
    rect: [f32; 4],
    color: u32,
) {
    let [x0, y0, x1, y1] = [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]];
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let mut t0 = 0.0_f32;
    let mut t1 = 1.0_f32;
    for (p, q) in [
        (-dx, from[0] - x0),
        (dx, x1 - from[0]),
        (-dy, from[1] - y0),
        (dy, y1 - from[1]),
    ] {
        if p.abs() < f32::EPSILON {
            if q < 0.0 {
                return;
            }
            continue;
        }
        let r = q / p;
        if p < 0.0 {
            if r > t1 {
                return;
            }
            if r > t0 {
                t0 = r;
            }
        } else {
            if r < t0 {
                return;
            }
            if r < t1 {
                t1 = r;
            }
        }
    }
    from = [from[0] + t0 * dx, from[1] + t0 * dy];
    to = [from[0] + (t1 - t0) * dx, from[1] + (t1 - t0) * dy];
    let steps = ((to[0] - from[0]).abs().max((to[1] - from[1]).abs()) / 2.0).ceil() as i32;
    for step in 0..=steps {
        let t = step as f32 / steps.max(1) as f32;
        game.native_fill(
            batch,
            [
                from[0] + (to[0] - from[0]) * t,
                from[1] + (to[1] - from[1]) * t,
                2.0,
                2.0,
            ],
            color,
        );
    }
}

fn large_camera_view(
    session: u64,
    dimension: Dimension,
    layer: Layer,
    camera: &maps::Camera,
    rect: [f32; 4],
    scale: f32,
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
        width: ((rect[2] * scale.max(1.)).ceil() as usize).max(1),
        height: ((rect[3] * scale.max(1.)).ceil() as usize).max(1),
        angle: 0.,
        round: false,
        large: true,
    }
}

fn camera_target(view: &View, camera: &maps::Camera) -> View {
    let mut target = view.clone();
    target.center = camera.target;
    if view.large {
        target.span = view
            .span
            .map(|size| size * (camera.zoom_target / camera.zoom));
    }
    target
}

// Camera motion never waits for terrain preparation. Newly exposed areas may
// be empty until the next atlas arrives; existing tiles retain world positions.
fn complete_map_view(desired: View, prepared: &View) -> View {
    if desired.session != prepared.session
        || desired.dimension != prepared.dimension
        || desired.layer != prepared.layer
        || desired.large != prepared.large
    {
        return prepared.clone();
    }
    desired
}

// The SDK covers remote chunk arrivals and ordinary death waypoints.
// Keep integrated-world arrivals and legacy friend-world keys here.
pub(super) fn client_packet(
    game: &mut Game<'_>,
    packet: &horizon_protocol::packets::play::Clientbound,
) {
    use horizon_protocol::packets::play::Clientbound;
    if !game.native_window() || !game.map_on(runtime::MOD_ID) {
        return;
    }
    match packet {
        Clientbound::LevelChunkWithLight(chunk) if game.integrated.is_some() => {
            if let Some(player) = game.native_player() {
                ::minimap_worldmap_waypoints_reworked::note_client_chunk(
                    player.dimension,
                    [chunk.x, chunk.z],
                );
            }
        }
        Clientbound::PlayerCombatKill(_) => {
            let Some(world) = super::minimap_compat::legacy_friend_world(game) else {
                return;
            };
            let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
            if !controller.settings().death_waypoints {
                return;
            }
            let Some(player) = game.native_player() else {
                return;
            };
            let dimension = Dimension::from_id(player.dimension);
            if dimension == Dimension::Player {
                return;
            }
            let at = [
                player.x.floor() as i32,
                player.y.floor() as i32,
                player.z.floor() as i32,
            ];
            let biome = biome_at(game, dimension, at);
            controller.add_death_waypoint(&world, dimension, at[0], at[1], at[2], biome.as_deref());
        }
        _ => {}
    }
}

fn apply_sdk_lifecycle(game: &Game<'_>) {
    if !game.native_window() {
        return;
    }
    let pending = runtime::CLIENT_EVENTS.take();
    if pending.disconnected {
        disconnect(game);
    }
    if pending.resources_reloaded {
        atlas_invalidated();
    }
}

#[derive(Clone)]
struct SavedMapStyle {
    resources: Arc<super::Resources>,
    registry: &'static horizon_world::registry::BlockRegistry,
    biomes: Arc<horizon_client::biome::Biomes>,
    palette: Option<SurfacePalette>,
    blend_radius: i32,
}

impl SavedMapStyle {
    fn from_game(game: &Game<'_>, state: &State) -> Self {
        Self {
            resources: game.res.clone(),
            registry: game.pack.assets.registry,
            biomes: game
                .world_biomes
                .as_ref()
                .unwrap_or_else(|| game.res.biomes())
                .clone(),
            palette: state.palette.ready.clone(),
            blend_radius: state.palette.blend_radius,
        }
    }

    fn for_saved_world(game: &Game<'_>, state: &State) -> Self {
        Self {
            biomes: game.res.biomes().clone(),
            ..Self::from_game(game, state)
        }
    }

    fn sample(
        &self,
        snapshot: &super::minimap_compat::Snapshot,
        pos: [i32; 2],
        layer: Layer,
        tints: SurfaceTints,
    ) -> maps::Tile {
        let book = self.resources.facts();
        let minimum = snapshot.height().start;
        let mut names = BTreeMap::<u16, Arc<str>>::new();
        maps::sample_with_biomes(
            |x, y, z| {
                let id = snapshot.block([x, y, z]);
                let air = book.is_air(id);
                let Some(state) = book.states.get(id.0 as usize) else {
                    return maps::Block {
                        air,
                        ..maps::Block::default()
                    };
                };
                let hidden = maps::hidden_ground_cover(&state.name, &state.classes);
                let portal = match state.name.as_ref() {
                    "minecraft:nether_portal" => Some(Portal::Nether),
                    "minecraft:end_portal" => Some(Portal::End),
                    "minecraft:end_gateway" => Some(Portal::Gateway),
                    _ => None,
                };
                if air || hidden {
                    return maps::Block {
                        air,
                        hidden,
                        ..maps::Block::default()
                    };
                }
                if let Some(kind) = portal {
                    let (rgb, alpha) = portal_tint(kind);
                    return maps::Block {
                        rgb,
                        air,
                        alpha,
                        portal: Some(kind),
                        ..maps::Block::default()
                    };
                }
                let aquatic = maps::is_aquatic_plant(&state.name);
                let water = aquatic || matches!(state.fluid, horizon_client::blocks::Fluid::Water);
                let fluid = !matches!(state.fluid, horizon_client::blocks::Fluid::None);
                let invisible = matches!(
                    state.render_shape,
                    horizon_client::blocks::RenderShape::Invisible
                );
                if invisible && !fluid && !aquatic {
                    // Barriers, light blocks, moving pistons and
                    // other render-invisible blocks leave no pixel.
                    return maps::Block {
                        air,
                        hidden: true,
                        ..maps::Block::default()
                    };
                }
                let base = horizon_client::blocks::MAP_COLORS
                    .get(state.map_color as usize)
                    .copied()
                    .unwrap_or(0);
                let tint = |tint| {
                    blend_biome_tint(&self.biomes, [x, z], self.blend_radius, tint, |wx, wz| {
                        snapshot.biome([wx, y, wz]).map(|biome| biome.0)
                    })
                };
                let texture = texture_color(self.palette.as_ref(), id.0);
                let live = tints[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize]
                    .filter(|(surface_y, _)| *surface_y == y)
                    .map(|(_, rgb)| rgb);
                let plant =
                    aquatic.then(|| surface_rgb(&state.name, base, texture, false, live, tint));
                let rgb = if aquatic {
                    tint(TintSource::Water).unwrap_or(0x3f76e4)
                } else {
                    surface_rgb(&state.name, base, texture, water, live, tint)
                };
                let glass = state.classes.iter().any(|class| {
                    class.as_ref() == "TransparentBlock" || class.as_ref() == "HalfTransparentBlock"
                }) || state.name.contains("glass");
                let soft = matches!(
                    state.name.as_ref(),
                    "minecraft:scaffolding" | "minecraft:cobweb"
                );
                let (rgb, alpha) = if water {
                    (if rgb == 0 { 0x3f76e4 } else { rgb }, 120)
                } else if glass {
                    let tint = if rgb == 0 {
                        dye_color(state.name.as_ref()).unwrap_or(0xbfd8e6)
                    } else {
                        rgb
                    };
                    let alpha = match state.name.as_ref() {
                        "minecraft:tinted_glass" => 190,
                        "minecraft:ice" | "minecraft:blue_ice" | "minecraft:frosted_ice" => 130,
                        _ if state.name.contains("glass_pane") => 80,
                        _ => 96,
                    };
                    (tint, alpha)
                } else if soft {
                    (if rgb == 0 { 0xbfb8a8 } else { rgb }, 90)
                } else {
                    (rgb, 0)
                };
                maps::Block {
                    rgb,
                    air,
                    alpha,
                    hidden: false,
                    water,
                    aquatic: plant,
                    portal: None,
                }
            },
            |x, z| snapshot.section_top([x, z]),
            pos,
            minimum,
            layer,
            |at| {
                let id = snapshot.biome(at)?.0;
                let info = self.biomes.list.get(id as usize)?;
                Some(
                    names
                        .entry(id)
                        .or_insert_with(|| Arc::from(info.name.as_str()))
                        .clone(),
                )
            },
        )
    }
}

fn local_save_root(world: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, Path};
    let name = world.strip_prefix("save:")?;
    let mut parts = Path::new(name).components();
    if name.contains('\\')
        || !matches!(parts.next(), Some(Component::Normal(_)))
        || parts.next().is_some()
    {
        return None;
    }
    Some(Game::game_dir().join("saves").join(name))
}

fn saved_tile_source(
    world: &str,
    style: Arc<Mutex<SavedMapStyle>>,
) -> Option<maps::SavedTileSource> {
    let root = local_save_root(world)?;
    let palette = style.clone();
    let read = move |dimension: Dimension, layer, [x, z]: [i32; 2]| {
        use horizon_core::{
            nbt::{Limits, Tag},
            position::ChunkPos,
        };
        use horizon_world::{DATA_VERSION, region::RegionFile};
        // Reuse only full, compatible vanilla-shaped saves. Cached samples
        // remain available for custom saves and unmigrated region layouts.
        if !std::fs::symlink_metadata(&root).ok()?.is_dir() {
            return None;
        }
        match std::fs::read_dir(root.join("datapacks")) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    return None;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return None,
        }
        let height = match dimension {
            Dimension::Overworld => -64..320,
            Dimension::Nether | Dimension::End => 0..256,
            Dimension::Player => return None,
        };
        let path = horizon_client::save::dimension_dir(&root, dimension.id())
            .join("region")
            .join(format!("r.{}.{}.mca", x.div_euclid(32), z.div_euclid(32)));
        let before = std::fs::metadata(&path).ok()?;
        let root = RegionFile::open(&path)
            .ok()?
            .read(ChunkPos::new(x, z))
            .ok()??
            .nbt(Limits::default())
            .ok()?;
        let after = std::fs::metadata(&path).ok()?;
        if before.len() != after.len()
            || before.modified().ok()? != after.modified().ok()?
            || root.tag.get("DataVersion") != Some(&Tag::Int(DATA_VERSION))
            || !matches!(root.tag.get("Status"), Some(Tag::String(status)) if matches!(status.to_string_lossy().as_ref(), "minecraft:full" | "full"))
        {
            return None;
        }
        let style = style.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let chunk = horizon_client::save::decode_with(
            &root,
            style.registry,
            &style.biomes,
            None,
            horizon_client::chunk::ColumnLayout::of_level(height.start, height.end - height.start),
        )?;
        if [chunk.x, chunk.z] != [x, z] {
            return None;
        }
        let air = style.registry.default_state("minecraft:air")?;
        let snapshot = super::minimap_compat::Snapshot::saved(chunk, height, air);
        Some(style.sample(&snapshot, [x, z], layer, [None; 256]))
    };
    Some(maps::SavedTileSource::new(read, move || {
        palette
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .palette
            .is_some()
    }))
}

pub(super) fn install_sdk_screen_frontend() {
    use ::minimap_worldmap_waypoints_reworked as entry;
    entry::install_screen_frontend(entry::ScreenFrontend {
        draw: draw_sdk_screen,
        press: sdk_press,
        drag,
        scroll,
        key: screen_key,
        character: screen_char,
    });
}

pub(super) fn frame(game: &mut Game<'_>, elapsed: Duration) {
    install_sdk_screen_frontend();
    let _timing = runtime::profiling::measure("client-frame");
    apply_sdk_lifecycle(game);
    if !game.native_window() {
        return;
    }
    let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
    if !game.map_on(runtime::MOD_ID) {
        if game.mod_screen() == Some(runtime::MOD_ID) {
            game.mod_screen_close(runtime::MOD_ID);
        }
        return;
    }
    let Some(player) = game.native_player() else {
        return;
    };
    let Some(identity) = game.map_client_state() else {
        return;
    };
    let command = state().pending_command.take();
    if let Some(command) = command {
        game.click_command(&command);
    }
    let mut state = state();
    if let Some(message) = sharing::take_result() {
        state.notice = Some((message, Instant::now()));
    }
    if state.close {
        state.close = false;
        runtime::set_text_input(false);
        game.mod_screen_close(runtime::MOD_ID);
    }
    if game.mod_screen() != Some(runtime::MOD_ID) {
        state.caches.preview = None;
        close_share(&mut state);
        if state.mode == Mode::Name {
            state.set_mode(Mode::Map);
            state.name_form = None;
        }
    }
    if let Some(request) = runtime::take_screen_request() {
        let desired = match request {
            runtime::ScreenRequest::Map => Mode::Map,
            runtime::ScreenRequest::Waypoints => Mode::Waypoints,
        };
        // The key helper opens the screen; this side only chooses its mode.
        if game.mod_screen() == Some(runtime::MOD_ID) {
            state.set_mode(desired);
            state.info = None;
            state.name_form = None;
            state.menu = None;
            state.waypoint_selected = None;
            runtime::set_text_input(false);
        }
    }
    state.portals = controller.maps.portals();
    let world = identity.world.unwrap_or_default();
    sharing::update_world(&world);
    if state.world != world {
        let next = state.session + 1;
        *state = State {
            world,
            session: next,
            palette: std::mem::take(&mut state.palette),
            ..State::default()
        };
        runtime::set_waypoint_background_transparent(false);
        controller.maps.reset(next);
    }
    if state.saved_style.is_none() {
        let style = Arc::new(Mutex::new(SavedMapStyle::for_saved_world(game, &state)));
        controller.maps.set_saved_source(
            state.session,
            saved_tile_source(&state.world, style.clone()),
        );
        state.saved_style = Some(style);
    }
    update_cache_ui(game, &mut state);
    state.waypoints = controller.waypoints(&state.world);
    let dimension = Dimension::from_id(player.dimension);
    controller.maps.configure(
        state.session,
        &state.world,
        dimension,
        controller.settings().cache_ram_mib,
    );
    if !state.world.is_empty() {
        controller.maps.remember_position(
            state.session,
            runtime::maps::LastPosition {
                dimension,
                block: [
                    player.x.floor() as i32,
                    player.y.floor() as i32,
                    player.z.floor() as i32,
                ],
                yaw: player
                    .yaw
                    .is_finite()
                    .then(|| player.yaw.rem_euclid(360.).round() as i16),
            },
        );
    }
    if state.dimension != dimension {
        state.lod_sources.clear();
        state.frame = None;
        state.portals.clear();

        state.seen.clear();
        state.chunk_keys.clear();
        state.chunk_revision = 0;
        state.chunk_cursor = None;
        state.dimension = dimension;
    }
    let head = (player.y + 1.62).floor() as i32;
    let covered = game
        .map_light([player.x.floor() as i32, head, player.z.floor() as i32])
        .1
        == 0;
    let layer = if dimension == Dimension::Nether || covered {
        Layer::Below(head)
    } else {
        Layer::Surface
    };
    state.layers.insert(dimension, layer);
    let settings = controller.settings();
    if settings.death_waypoint_auto_remove && dimension != Dimension::Player {
        let reached: Vec<_> = state
            .waypoints
            .iter()
            .filter(|waypoint| {
                waypoint.dimension == dimension
                    && runtime::death_waypoint_reached([player.x, player.y, player.z], waypoint)
            })
            .map(|waypoint| (waypoint.x, waypoint.z))
            .collect();
        if !reached.is_empty() {
            for (x, z) in reached {
                controller.remove_waypoint(&state.world, dimension, x, z);
            }
            state.waypoints = controller.waypoints(&state.world);
        }
    }
    let screen_open = game.mod_screen() == Some(runtime::MOD_ID);
    let large = screen_open && state.mode == Mode::Map;
    let selected = if large {
        settings.world_dimension
    } else {
        settings.mini_dimension
    }
    .resolve(dimension);
    let position = dimension.convert(selected, [player.x, player.z]);
    if selected != state.selected || large != state.large {
        state.camera.snap(position);
        state.marker = position;
        state.selected = selected;
        state.large = large;
        state.dragging = false;
        state.menu = None;
    }
    if !large {
        state.camera.follow(position);
    }
    apply_map_focus(&mut state, large, selected);
    let dt = elapsed.as_secs_f64();
    state.camera.advance(dt);
    state.marker = maps::follow_point(state.marker, position, dt);
    update_surface_tints(game, &controller.maps, &mut state, layer);
    state.elapsed += dt;
    if state.elapsed >= 0.05 {
        state.elapsed = 0.0;
        // Persist each newly sampled biome with its waypoint. A known biome is
        // only refreshed when its chunk arrives; an unknown one is retried
        // until the chunk is loaded. Only a change reaches the settings
        // worker, so an unchanged sample writes nothing.
        let arrived = ::minimap_worldmap_waypoints_reworked::take_client_chunks(dimension);
        for index in 0..state.waypoints.len() {
            let (world, dimension, x, y, z, current) = {
                let waypoint = &state.waypoints[index];
                (
                    waypoint.world.clone(),
                    waypoint.dimension,
                    waypoint.x,
                    waypoint.y,
                    waypoint.z,
                    waypoint.biome.clone(),
                )
            };
            if current.is_some() && !arrived.contains(&(x.div_euclid(16), z.div_euclid(16))) {
                continue;
            }
            let Some(biome) = biome_at(game, dimension, [x, y, z]) else {
                continue;
            };
            if current.as_deref() == Some(biome.as_str()) {
                continue;
            }
            state.waypoints[index].biome = Some(biome.clone());
            controller.update_waypoint_biome(&world, dimension, x, z, &biome);
        }
        let cx = (player.x.floor() as i32).div_euclid(16);
        let cz = (player.z.floor() as i32).div_euclid(16);
        let _timing = runtime::profiling::measure("chunk-collection");
        let revision = game.world.chunks.membership_revision();
        if state.chunk_revision != revision {
            if let Some(deltas) = game.world.chunks.deltas_since(state.chunk_revision) {
                use horizon_client::chunk_map::ChunkMembershipDelta;
                for (_, delta) in deltas {
                    match delta {
                        ChunkMembershipDelta::Added(pos) => {
                            state.chunk_keys.insert(pos);
                        }
                        ChunkMembershipDelta::Removed(pos) => {
                            state.chunk_keys.remove(&pos);
                            state.seen.remove(&pos);
                        }
                        ChunkMembershipDelta::Reset => {
                            unreachable!("reset requires membership rebuild")
                        }
                    }
                }
            } else {
                let keys: BTreeSet<_> = game.world.chunks.keys().copied().collect();
                state.seen.retain(|pos, _| keys.contains(pos));
                state.chunk_keys = keys;
            }
            state.chunk_revision = revision;
        }
        let requested = controller.maps.requested();
        let anchor = requested
            .as_ref()
            .filter(|v| v.dimension == dimension)
            .map_or([cx, cz], |v| {
                v.center.map(|v| (v.floor() as i32).div_euclid(16))
            });
        let mut positions: BTreeSet<_> = arrived.iter().copied().take(64).collect();
        for z in -4..=4 {
            for x in -4..=4 {
                positions.insert((anchor[0].saturating_add(x), anchor[1].saturating_add(z)));
            }
        }
        use std::ops::Bound::{Excluded, Unbounded};
        let scan: Vec<_> = state
            .chunk_keys
            .range((state.chunk_cursor.map_or(Unbounded, Excluded), Unbounded))
            .take(64)
            .copied()
            .collect();
        state.chunk_cursor = if scan.len() == 64 {
            scan.last().copied()
        } else {
            None
        };
        positions.extend(scan);
        let mut chunks: Vec<_> = positions
            .into_iter()
            .filter_map(|pos| {
                game.world
                    .chunks
                    .get(&pos)
                    .map(|chunk| (pos, Arc::downgrade(chunk)))
            })
            .collect();
        chunks.sort_by_key(|(pos, _)| {
            (
                !requested
                    .as_ref()
                    .is_some_and(|v| v.demands(dimension, layer, [pos.0, pos.1])),
                i64::from(pos.0 - cx).pow(2) + i64::from(pos.1 - cz).pow(2),
            )
        });
        let mut sent = 0;
        let mut attempted = 0;
        let collection_start = Instant::now();
        for (pos, weak) in chunks {
            if attempted > 0 && collection_start.elapsed() >= Duration::from_micros(800) {
                break;
            }
            let visible = requested
                .as_ref()
                .is_some_and(|v| v.demands(dimension, layer, [pos.0, pos.1]));
            let collect_tints = visible
                && layer == Layer::Surface
                && state.palette.ready.is_some()
                && state.tint_tiles.len() < 4;
            if state
                .seen
                .get(&pos)
                .is_some_and(|(old, old_layer, sent, tinted)| {
                    Weak::ptr_eq(old, &weak)
                        && *old_layer == layer
                        && (!collect_tints || *tinted)
                        && (!visible
                            || sent.elapsed() < Duration::from_millis(500)
                            || controller.maps.contains(dimension, layer, [pos.0, pos.1]))
                })
            {
                continue;
            }
            if state
                .tint_tiles
                .iter()
                .any(|tile| tile.dimension == dimension && tile.chunk == pos)
            {
                continue;
            }
            attempted += 1;
            let snapshot = {
                let _sampling = runtime::profiling::measure("snapshot-collection");
                game.map_chunks([pos.0 - 1, pos.1 - 1], [pos.0 + 1, pos.1 + 1])
            };
            let Ok(snapshot) = snapshot else {
                continue;
            };
            let style = SavedMapStyle::from_game(game, &state);
            let snapshot = Arc::new(snapshot);
            let sample_snapshot = snapshot.clone();
            let sample = move |tints: SurfaceTints| {
                style.sample(&sample_snapshot, [pos.0, pos.1], layer, tints)
            };
            if !collect_tints {
                if !controller.maps.submit(
                    state.session,
                    dimension,
                    layer,
                    [pos.0, pos.1],
                    move || sample([None; 256]),
                ) {
                    break;
                }
                state.seen.insert(pos, (weak, layer, Instant::now(), false));
            } else {
                let palette_revision = state.palette.sample_revision;
                state.tint_tiles.push_back(TintTile {
                    chunk: pos,
                    dimension,
                    palette_revision,
                    source: weak,
                    snapshot,
                    next_column: 0,
                    queries: Vec::new().into_iter(),
                    tints: [None; 256],
                    sample: Arc::new(sample),
                });
            }
            sent += 1;
            if sent == 4 {
                break;
            }
        }
    }
    update_surface_palette(game, &mut state);
    if let Some(style) = &state.saved_style {
        *style.lock().unwrap_or_else(|e| e.into_inner()) =
            SavedMapStyle::for_saved_world(game, &state);
    }
    state.lod_elapsed += dt;
    let lod_slots = controller.maps.lod_slots();
    if state.lod_elapsed >= 0.05 && lod_slots != 0 {
        state.lod_elapsed = 0.0;
        if let Some(lod) = game.lod.as_ref() {
            let _timing = runtime::profiling::measure("lod-snapshot-pick");
            state
                .lod_sources
                .retain(|_, source| source.strong_count() != 0);
            let span = controller
                .maps
                .requested()
                .filter(|v| v.dimension == dimension)
                .map_or([256.; 2], |v| v.span);
            let focus = if selected == dimension {
                state.camera.target
            } else {
                [player.x, player.z]
            };
            for (key, columns) in
                minimap_lod_adapter::snapshots(lod, &state.lod_sources, focus, span, lod_slots)
            {
                let source = Arc::downgrade(&columns);
                let biome_palette = game
                    .world_biomes
                    .as_ref()
                    .unwrap_or_else(|| game.res.biomes())
                    .clone();
                let palette = state.palette.ready.clone();
                let blend_radius = state.palette.blend_radius;
                let registry = &game.pack.context.assets.registry;
                let material_color = |name, fallback| {
                    registry
                        .default_state(name)
                        .and_then(|id| texture_color(palette.as_ref(), id.0))
                        .map_or(fallback, |color| color.rgb)
                };
                let snow = material_color("minecraft:snow_block", 0xffffff);
                let ice = material_color("minecraft:ice", 0xa0a0ff);
                let resources = Arc::clone(&game.res);
                let key = maps::LodKey {
                    x: key.x,
                    z: key.z,
                    level: key.level,
                };
                let accepted = controller.maps.submit_lod_with_palette(
                    state.session,
                    dimension,
                    key,
                    palette.is_some(),
                    move || {
                        let mut biome_names = BTreeMap::<u16, Arc<str>>::new();
                        let book = resources.facts();
                        let [origin_x, origin_z, size, _] = key.bounds();
                        let stride = size / 16;
                        let biome_at = |wx: i32, wz: i32| -> Option<u16> {
                            let dx = i64::from(wx) - origin_x;
                            let dz = i64::from(wz) - origin_z;
                            if dx < 0 || dz < 0 || dx >= size || dz >= size {
                                return None;
                            }
                            let cell = ((dz / stride) * 16 + (dx / stride)) as usize;
                            minimap_lod_adapter::surface(&columns, cell)
                                .map(|surface| surface.biome)
                        };
                        let color = |id: horizon_world::registry::BlockStateId, at: [i32; 2]| {
                            let state = book.states.get(id.0 as usize)?;
                            if book.is_air(id) {
                                return None;
                            }
                            let base = horizon_client::blocks::MAP_COLORS
                                .get(state.map_color as usize)
                                .copied()
                                .unwrap_or(0);
                            let water = matches!(state.fluid, horizon_client::blocks::Fluid::Water);
                            Some(surface_rgb(
                                &state.name,
                                base,
                                texture_color(palette.as_ref(), id.0),
                                water,
                                None,
                                |tint| {
                                    blend_biome_tint(
                                        &biome_palette,
                                        at,
                                        blend_radius,
                                        tint,
                                        biome_at,
                                    )
                                },
                            ))
                        };
                        let mut tile = maps::Tile {
                            pixels: vec![0; 1024],
                            biomes: vec![None; 256],
                            ..maps::Tile::default()
                        };
                        let hidden = |id: horizon_world::registry::BlockStateId| {
                            book.states.get(id.0 as usize).is_some_and(|state| {
                                maps::hidden_ground_cover(&state.name, &state.classes)
                            })
                        };
                        for i in 0..minimap_lod_adapter::TILE_CELLS {
                            let Some(mut surface) = minimap_lod_adapter::surface(&columns, i)
                            else {
                                continue;
                            };
                            if hidden(surface.state) {
                                // A detailed LOD column can retain the terrain under its top face.
                                let under = minimap_lod_adapter::spans(&columns, i)
                                    .iter()
                                    .rev()
                                    .find(|span| {
                                        i32::from(span.max) < surface.height
                                            && !hidden(span.state)
                                            && !book.is_air(span.state)
                                    });
                                if let Some(under) = under {
                                    surface.state = under.state;
                                    surface.height = i32::from(under.max);
                                    surface.biome = under.biome;
                                } else if surface.water.is_some() {
                                    surface.state = book.air;
                                } else {
                                    continue;
                                }
                            }
                            let at = [
                                (origin_x + (i as i64 % 16) * stride + stride / 2) as i32,
                                (origin_z + (i as i64 / 16) * stride + stride / 2) as i32,
                            ];
                            let height = surface
                                .water
                                .map_or(surface.height, |(h, _)| h)
                                .saturating_sub(1);
                            let snows = dimension == Dimension::Overworld
                                && biome_palette.list.get(surface.biome as usize).is_some_and(
                                    |b| b.snows_at(at[0], height, at[1]) == Some(true),
                                );
                            let base = color(surface.state, at);
                            let rgb = if let Some((height, fluid)) = surface.water {
                                let Some(fluid_color) = color(fluid, at) else {
                                    continue;
                                };
                                if book.states.get(fluid.0 as usize).is_some_and(|s| {
                                    matches!(s.fluid, horizon_client::blocks::Fluid::Water)
                                }) {
                                    maps::lod_water_color(
                                        base,
                                        fluid_color,
                                        height.saturating_sub(surface.height).max(0) as u32,
                                        snows,
                                        ice,
                                    )
                                } else {
                                    fluid_color
                                }
                            } else {
                                let Some(base) = base else {
                                    continue;
                                };
                                let name = book
                                    .states
                                    .get(surface.state.0 as usize)
                                    .map_or("", |s| s.name.as_ref());
                                maps::lod_snow_color(name, base, snow, snows)
                            };
                            if let Some(info) = biome_palette.list.get(surface.biome as usize) {
                                let name = biome_names
                                    .entry(surface.biome)
                                    .or_insert_with(|| Arc::from(info.name.as_str()));
                                tile.biomes[i] = Some(name.clone());
                            }
                            tile.heights[i] = surface
                                .water
                                .map(|(height, _)| height)
                                .unwrap_or(surface.height)
                                .saturating_sub(1);
                            tile.pixels[i * 4..i * 4 + 4].copy_from_slice(&[
                                (rgb >> 16) as u8,
                                (rgb >> 8) as u8,
                                rgb as u8,
                                255,
                            ]);
                        }
                        tile
                    },
                );
                if !accepted {
                    break;
                }
                state.lod_sources.insert((key.x, key.z, key.level), source);
            }
        }
    }
    let mut current_view = None;
    if let Some(renderer) = game.renderer.as_ref() {
        let viewport = HudBatch::new(
            [renderer.config.width, renderer.config.height],
            game.settings.gui_scale_inputs(),
        );
        let rect = rectangle(viewport.width, viewport.height);
        let selected_layer = state
            .layers
            .get(&selected)
            .copied()
            .unwrap_or(Layer::Surface);
        let view = if large {
            large_camera_view(
                state.session,
                selected,
                selected_layer,
                &state.camera,
                rect,
                viewport.scale,
            )
        } else {
            let size = settings
                .fitted_size(viewport.width, viewport.height)
                .unwrap_or(128.0);
            let texture = (size * 4.0).round().clamp(64.0, 1024.0) as usize;
            View {
                session: state.session,
                dimension: selected,
                layer: selected_layer,
                center: state.camera.center,
                span: [f64::from(settings.blocks_per_pixel) * 128.0; 2],
                width: texture,
                height: texture,
                angle: if settings.rotate_with_player && selected == dimension {
                    (f64::from(player.yaw) + 180.0).to_radians()
                } else {
                    0.0
                },
                round: settings.round,
                large: false,
            }
        };
        let target = camera_target(&view, &state.camera);
        controller.maps.request_ahead(view.clone(), target);
        current_view = Some(view);
    }
    refresh_waypoint_labels(&mut state, controller.settings().waypoint_letters);
    ::minimap_worldmap_waypoints_reworked::world_markers::publish(
        &state.waypoints,
        &state.waypoint_labels,
        game.control.is_some(),
    );
    // Overlay updates can proceed while a new terrain layer is being prepared.
    if let Some(image) = controller.maps.frame()
        && image.view.session == state.session
        && image.view.dimension == selected
        && image.view.large == large
    {
        if current_view
            .as_ref()
            .is_some_and(|view| view.layer != image.view.layer)
        {
            return;
        }
        // Camera movement is independent of worker sampling/upload latency.
        // Pointer queries and overlays use this exact same displayed view.
        let next = if let (Some(atlas), Some(view)) = (&image.atlas, current_view.clone()) {
            let view = complete_map_view(view, &image.view);
            Arc::new(maps::Frame {
                raster_source: None,
                serial: image.serial,
                view,
                pixels: Vec::new(),
                known: image.known,
                atlas: Some(atlas.clone()),
            })
        } else if let Some(view) = current_view.filter(|view| view.large) {
            Arc::new(maps::Frame {
                raster_source: Some(image.clone()),
                serial: image.serial,
                view: complete_map_view(view, &image.view),
                pixels: Vec::new(),
                known: image.known,
                atlas: None,
            })
        } else {
            image
        };
        let paged = next.atlas.as_ref().is_some_and(|a| !a.pages.is_empty());
        sync_page_images(&mut state.page_images, next.atlas.as_deref());
        let previous = if next.atlas.is_some() {
            state.frame.as_ref().and_then(|f| f.atlas.clone())
        } else {
            None
        };
        maps::present_frame(&mut state.frame, next, |width, height, pixels| {
            if paged {
                true
            } else if let Some(previous) = &previous {
                upload_terrain_patches(game, previous, width, height, pixels)
            } else {
                game.mod_image(width, height, pixels)
            }
        });
    }
}

fn minimap_coordinate_lines(game: &Game<'_>, settings: runtime::minimap::Settings) -> Vec<String> {
    game.native_player().map_or_else(Vec::new, |player| {
        let dimension = match player.dimension {
            "minecraft:overworld" => Dimension::Overworld,
            "minecraft:the_nether" => Dimension::Nether,
            _ => return Vec::new(),
        };
        runtime::coordinate_lines(settings, dimension, [player.x, player.y, player.z])
    })
}

fn minimap_footer_height(lines: usize) -> f32 {
    if lines == 0 {
        0.
    } else {
        lines as f32 * 12. + 2.
    }
}

/// Fixed map slot, including coordinates and the gap before effect rows.
/// Use the same visibility and size checks as the actual HUD draw.
pub(super) fn top_right_map_height(game: &Game<'_>, width: f32, height: f32) -> Option<f32> {
    if !game.native_window()
        || !game.map_on(runtime::MOD_ID)
        || game.native_player().is_none()
        || game.mod_screen().is_some()
        || game.native_minimap_now().is_some()
        || !game.native_corner_shown(Corner::TopRight)
    {
        return None;
    }
    let settings = runtime::initialize(game.native_data_dir(runtime::MOD_ID)).settings();
    if !settings.enabled || settings.corner != runtime::minimap::Corner::TopRight {
        return None;
    }
    let size = settings.fitted_size(width, height)?;
    Some(size + minimap_footer_height(minimap_coordinate_lines(game, settings).len()) + 4.)
}

pub(super) fn hud(game: &Game<'_>, batch: &mut HudBatch, corners: &mut Corners) {
    apply_sdk_lifecycle(game);
    if !game.native_window()
        || !game.map_on(runtime::MOD_ID)
        || game.native_player().is_none()
        || game.mod_screen().is_some()
    {
        return;
    }
    let settings = runtime::initialize(game.native_data_dir(runtime::MOD_ID)).settings();
    if game.native_minimap_now().is_none() && settings.enabled {
        if let Some(size) = settings.fitted_size(batch.width, batch.height) {
            let corner = match settings.corner {
                runtime::minimap::Corner::TopLeft => Corner::TopLeft,
                runtime::minimap::Corner::TopRight => Corner::TopRight,
                runtime::minimap::Corner::BottomLeft => Corner::BottomLeft,
                runtime::minimap::Corner::BottomRight => Corner::BottomRight,
            };
            if game.native_corner_shown(corner) {
                let state = state();
                let lines = minimap_coordinate_lines(game, settings);
                let footer = minimap_footer_height(lines.len());
                let width = lines
                    .iter()
                    .map(|line| game.map_text_width(line))
                    .fold(size, f32::max);
                // The top-right map owns a fixed slot above status effects.
                // effect_rows_height reserves that slot for other HUD panels.
                let (x, y) = if corner == Corner::TopRight {
                    Corners::new(batch.width, batch.height, 0.).place(corner, width, size + footer)
                } else {
                    corners.place(corner, width, size + footer)
                };
                let map_x = if matches!(corner, Corner::TopRight | Corner::BottomRight) {
                    x + width - size
                } else {
                    x
                };
                let frame = [map_x, y, size, size];
                appearance::minimap_frame(
                    &mut super::host::draw::GameDrawContext::new(game, batch),
                    frame,
                    settings.round,
                );
                let inset = 3.;
                let inner = size - 2. * inset;
                draw(
                    game,
                    batch,
                    &state,
                    [map_x + inset, y + inset, inner, inner],
                    false,
                    None,
                );
                for (index, line) in lines.iter().enumerate() {
                    game.map_text(
                        batch,
                        line,
                        [x, y + size + 2.0 + index as f32 * 12.0],
                        0xdddddd,
                        true,
                    );
                }
            }
        }
    }
}

/// The eight compass points as world-space unit steps (`dx`, `dz`): north is
/// `-Z`, east is `+X`. `draw_directions` rotates them by the map's angle.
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

fn direction_label(style: runtime::minimap::DirectionStyle, index: usize) -> &'static str {
    match style {
        runtime::minimap::DirectionStyle::Compass => match index {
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
        runtime::minimap::DirectionStyle::Axes => match index {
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

/// Cardinal letters at the inner edge of the map. They rotate with the map so
/// the north marker always points at real north.
fn draw_directions(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    round: bool,
    large: bool,
    settings: &runtime::minimap::Settings,
) {
    if !settings.directions {
        return;
    }
    let (s, c) = view.angle.sin_cos();
    let cx = f64::from(rect[0]) + f64::from(rect[2]) / 2.0;
    let cy = f64::from(rect[1]) + f64::from(rect[3]) / 2.0;
    // The large map's dimension tabs and coordinate footer float at the top and
    // bottom; keep the letters clear of them there.
    let (inset, top, bottom) = if large {
        (12.0, 36.0, 52.0)
    } else {
        (8.0, 8.0, 8.0)
    };
    let radius = f64::from(rect[2].min(rect[3])) / 2.0 - f64::from(inset);
    let half_width = f64::from(rect[2]) / 2.0 - f64::from(inset);
    let half_top = f64::from(rect[3]) / 2.0 - f64::from(top);
    let half_bottom = f64::from(rect[3]) / 2.0 - f64::from(bottom);
    for (index, (dx, dz)) in DIRECTION_STEPS.iter().copied().enumerate() {
        // Screen direction of a world step, rotating with the map's angle.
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
        let width = game.map_text_width(label);
        let lx = x as f32 - width / 2.0;
        let ly = y as f32 - 4.0;
        game.native_fill(batch, [lx - 2.0, ly - 2.0, width + 4.0, 12.0], 0x90000000);
        game.map_text(batch, label, [lx, ly], 0xffffffff, true);
    }
}

fn upload_terrain_patches(
    game: &mut Game<'_>,
    previous: &maps::TerrainAtlas,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> bool {
    let _timing = runtime::profiling::measure("upload");
    if previous.width != width as usize || previous.height != height as usize {
        return game.mod_image(width, height, pixels);
    }
    let Some(sprite) = game
        .gui
        .atlas
        .sprites
        .get(horizon_client::hud::MOD_IMAGE_SPRITE)
        .copied()
    else {
        return false;
    };
    if width > sprite.w || height > sprite.h || pixels.len() != width as usize * height as usize * 4
    {
        return false;
    }
    let origin = [
        (sprite.u0 * game.gui.atlas.width as f32).round() as u32,
        (sprite.v0 * game.gui.atlas.height as f32).round() as u32,
    ];
    for [x, y, w, h] in
        maps::image_patch_regions(&previous.pixels, pixels, width as usize, height as usize)
    {
        runtime::profiling::record("texture-transfer", Duration::ZERO, 1, (w * h * 4) as u64);
        let mut rgba = Vec::with_capacity(w * h * 4);
        for row in y..y + h {
            let start = (row * width as usize + x) * 4;
            rgba.extend_from_slice(&pixels[start..start + w * 4]);
        }
        game.map_patches.push(horizon_client::font::Patch {
            x: origin[0] + x as u32,
            y: origin[1] + y as u32,
            width: w as u32,
            height: h as u32,
            rgba,
        });
    }
    true
}

fn draw_terrain_polygon(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    bounds: [i64; 4],
    uv: [f32; 4],
) -> bool {
    let points = maps::terrain_polygon(view, bounds, uv);
    let Some(sprite) = game
        .gui
        .atlas
        .sprites
        .get(horizon_client::hud::MOD_IMAGE_SPRITE)
    else {
        return false;
    };
    let pos = |p: [f64; 4]| {
        [
            rect[0] + (p[0] as f32 + 0.5) * rect[2],
            rect[1] + (p[1] as f32 + 0.5) * rect[3],
        ]
    };
    let texture = |p: [f64; 4]| {
        [
            sprite.u0 + p[2] as f32 / sprite.w as f32 * (sprite.u1 - sprite.u0),
            sprite.v0 + p[3] as f32 / sprite.h as f32 * (sprite.v1 - sprite.v0),
        ]
    };
    for i in 1..points.len().saturating_sub(1) {
        let p = [points[0], points[i], points[i + 1], points[i + 1]];
        batch.quad(p.map(pos), p.map(texture), u32::MAX);
    }
    points.len() >= 3
}

fn sync_page_images(images: &mut PageImages, atlas: Option<&maps::TerrainAtlas>) {
    let Some(atlas) = atlas else {
        images.clear();
        return;
    };
    if images.len() == atlas.pages.len()
        && images
            .iter()
            .zip(&atlas.pages)
            .all(|((old, _), page)| Arc::ptr_eq(old, page))
    {
        return;
    }
    let _timing = runtime::profiling::measure("page-upload");
    *images = atlas
        .pages
        .iter()
        .map(|page| {
            let image = images
                .iter()
                .find(|(old, _)| Arc::ptr_eq(old, page))
                .map(|(_, image)| image.clone())
                .unwrap_or_else(|| {
                    runtime::profiling::record(
                        "texture-transfer",
                        Duration::ZERO,
                        1,
                        page.pixels.len() as u64,
                    );
                    super::minimap_pages::create(
                        page.width as u32,
                        page.height as u32,
                        page.pixels.clone(),
                    )
                });
            (page.clone(), image)
        })
        .collect();
}

fn draw_paged_terrain(
    batch: &mut HudBatch,
    images: &PageImages,
    view: &View,
    atlas: &maps::TerrainAtlas,
    rect: [f32; 4],
) -> bool {
    let mut visible = false;
    // Keep the padded/predicted page set resident on the GPU, including pages
    // just behind the camera. Horizon drops picture textures absent from a batch.
    for (_, image) in images {
        if !batch.pictures.iter().any(|old| Arc::ptr_eq(old, image)) {
            batch.pictures.push(image.clone());
        }
    }
    let mut paint = |bounds: [i64; 4], mut uv: [f32; 4]| {
        let page = uv[1] as usize / 64;
        let Some((_, image)) = images.get(page) else {
            return;
        };
        uv[1] -= (page * 64) as f32;
        let mut points = maps::terrain_polygon(view, bounds, uv);
        for p in &mut points {
            p[0] = f64::from(rect[0]) + (p[0] + 0.5) * f64::from(rect[2]);
            p[1] = f64::from(rect[1]) + (p[1] + 0.5) * f64::from(rect[3]);
        }
        visible |= points.len() >= 3;
        super::minimap_pages::paint(batch, image, &points);
    };
    for coarse in &atlas.coarse {
        let bounds = coarse.key.bounds();
        for part in &coarse.fragments {
            paint(
                *part,
                [
                    coarse.uv_origin[0] as f32
                        + ((part[0] - bounds[0]) as f64 * 16. / bounds[2] as f64) as f32,
                    coarse.uv_origin[1] as f32
                        + ((part[1] - bounds[1]) as f64 * 16. / bounds[3] as f64) as f32,
                    (part[2] as f64 * 16. / bounds[2] as f64) as f32,
                    (part[3] as f64 * 16. / bounds[3] as f64) as f32,
                ],
            );
        }
    }
    for &i in &atlas.draw_order {
        let chunk = &atlas.chunks[i];
        let slot = atlas.slots[i];
        paint(
            [i64::from(chunk[0]) * 16, i64::from(chunk[1]) * 16, 16, 16],
            [(slot % 64 * 16) as f32, (slot / 64 * 16) as f32, 16., 16.],
        );
    }
    visible
}

struct MapScene<'a> {
    rect: [f32; 4],
    frame: &'a maps::Frame,
    images: &'a PageImages,
    hover: Option<[i32; 2]>,
    waypoints: &'a [Waypoint],
    labels: &'a [String],
    marker: Option<PlayerMarker>,
    settings: &'a runtime::minimap::Settings,
}

fn draw_map_scene(
    game: &Game<'_>,
    batch: &mut HudBatch,
    scene: MapScene<'_>,
    draw_live_overlays: impl FnOnce(&mut HudBatch),
) -> bool {
    let frame = scene.frame;
    let view = &frame.view;
    let rect = scene.rect;
    let mut terrain_visible = frame.known > 0;
    if let Some(atlas) = &frame.atlas {
        terrain_visible = false;
        if !atlas.pages.is_empty() {
            terrain_visible = draw_paged_terrain(batch, scene.images, view, atlas, rect);
        } else {
            for coarse in &atlas.coarse {
                for part in &coarse.fragments {
                    if view.large {
                        if let Some((src, dst)) = atlas.coarse_quad(view, rect, coarse, *part) {
                            game.map_sprite(batch, horizon_client::hud::MOD_IMAGE_SPRITE, src, dst);
                            terrain_visible = true;
                        }
                    } else {
                        let bounds = coarse.key.bounds();
                        let uv = [
                            coarse.uv_origin[0] as f32
                                + ((part[0] - bounds[0]) as f64 * 16.0 / bounds[2] as f64) as f32,
                            coarse.uv_origin[1] as f32
                                + ((part[1] - bounds[1]) as f64 * 16.0 / bounds[3] as f64) as f32,
                            (part[2] as f64 * 16.0 / bounds[2] as f64) as f32,
                            (part[3] as f64 * 16.0 / bounds[3] as f64) as f32,
                        ];
                        terrain_visible |= draw_terrain_polygon(game, batch, view, rect, *part, uv);
                    }
                }
            }
            for (slot, chunk) in atlas.chunks.iter().enumerate() {
                if view.large {
                    if let Some((src, dst)) = atlas.quad(view, rect, *chunk, slot) {
                        game.map_sprite(batch, horizon_client::hud::MOD_IMAGE_SPRITE, src, dst);
                        terrain_visible = true;
                    }
                } else {
                    let columns = atlas.width / 16;
                    let slot = atlas.slots[slot];
                    terrain_visible |= draw_terrain_polygon(
                        game,
                        batch,
                        view,
                        rect,
                        [i64::from(chunk[0]) * 16, i64::from(chunk[1]) * 16, 16, 16],
                        [
                            (slot % columns * 16) as f32,
                            (slot / columns * 16) as f32,
                            16.,
                            16.,
                        ],
                    );
                }
            }
        }
    } else if let Some(source) = &frame.raster_source {
        if let Some((src, dst)) = maps::raster_quad(&source.view, view, rect) {
            game.map_sprite(batch, horizon_client::hud::MOD_IMAGE_SPRITE, src, dst);
        } else {
            terrain_visible = false;
        }
    } else if frame.known > 0 {
        game.map_sprite(
            batch,
            horizon_client::hud::MOD_IMAGE_SPRITE,
            [0.0, 0.0, frame.view.width as f32, frame.view.height as f32],
            rect,
        );
    }
    if view.large
        && let Some(block) = scene.hover
    {
        highlight_chunk(game, batch, view, rect, block);
    }
    draw_live_overlays(batch);
    if let Some(block) = scene.hover {
        highlight(game, batch, view, rect, block);
    }
    for (index, waypoint) in scene
        .waypoints
        .iter()
        .enumerate()
        .filter(|(_, waypoint)| waypoint.dimension == view.dimension)
    {
        let fallback;
        let label = if let Some(label) = scene.labels.get(index) {
            label
        } else {
            fallback = first_letter(&waypoint.name).to_string();
            &fallback
        };
        draw_waypoint(
            game,
            batch,
            view,
            rect,
            waypoint,
            label,
            if view.large { 11. } else { 8. },
        );
    }
    if let Some(marker) = scene.marker {
        draw_marker(game, batch, view, rect, marker, scene.settings);
    }
    draw_directions(
        game,
        batch,
        view,
        rect,
        view.round,
        view.large,
        scene.settings,
    );
    terrain_visible
}

fn draw(
    game: &Game<'_>,
    batch: &mut HudBatch,
    state: &State,
    rect: [f32; 4],
    large: bool,
    mouse: Option<[f32; 2]>,
) {
    let _timing = runtime::profiling::measure("hud-map");
    let settings = runtime::initialize(game.native_data_dir(runtime::MOD_ID)).settings();
    if large {
        game.native_fill(batch, rect, 0xef181b20);
    }
    let valid = state.frame.as_ref().filter(|f| {
        f.view.dimension == state.selected
            && f.view.large == large
            && f.view.session == state.session
    });
    if let Some(frame) = valid {
        let selection = if large {
            state.menu.or(state.info)
        } else {
            None
        };
        let pointed = mouse.and_then(|mouse| hovered_block(&frame.view, rect, mouse));
        let at = selection.map(|menu| menu.block).or(pointed);
        if let Some(at) = at {
            runtime::initialize(game.native_data_dir(runtime::MOD_ID))
                .maps
                .inspect(
                    frame.view.session,
                    frame.view.dimension,
                    frame.view.layer,
                    at,
                );
        }
        let hover = if large { at } else { None };
        let marker = game.native_player().map(|player| PlayerMarker {
            at: state.marker,
            yaw: Some(f64::from(player.yaw)),
            colors: if Dimension::from_id(player.dimension) == frame.view.dimension {
                (0xfff0f4fa, 0xffff5050)
            } else {
                (0xc0f0f4fa, 0xc060a0ff)
            },
            shade: if Dimension::from_id(player.dimension) == frame.view.dimension {
                MarkerShade::Normal
            } else {
                MarkerShade::OtherDimension
            },
        });
        let terrain_visible = draw_map_scene(
            game,
            batch,
            MapScene {
                rect,
                frame,
                images: &state.page_images,
                hover,
                waypoints: &state.waypoints,
                labels: &state.waypoint_labels,
                marker,
                settings: &settings,
            },
            |batch| {
                draw_border(game, batch, &frame.view, rect, mouse);
                let mut drawn: Vec<[i32; 2]> = Vec::new();
                for (dimension, at, kind) in &state.portals {
                    if *dimension != frame.view.dimension {
                        continue;
                    }
                    if drawn
                        .iter()
                        .any(|point| (point[0] - at[0]).abs() <= 2 && (point[1] - at[2]).abs() <= 2)
                    {
                        continue;
                    }
                    drawn.push([at[0], at[2]]);
                    draw_portal_marker(game, batch, &frame.view, rect, *at, *kind);
                }
                if let Some(menu) = selection {
                    draw_chunk_region(game, batch, &frame.view, rect, menu.block);
                }
            },
        );
        if terrain_visible {
            return;
        }
    }
    let text = if valid.is_some() {
        tr(
            "No data",
            "Нет данных",
            "Aucune donnée",
            "Sin datos",
            "Keine Daten",
        )
    } else {
        tr(
            "Preparing map…",
            "Подготовка карты…",
            "Préparation de la carte…",
            "Preparando mapa…",
            "Karte wird vorbereitet…",
        )
    };
    game.map_text(
        batch,
        text,
        [
            rect[0] + (rect[2] - game.map_text_width(text)) / 2.0,
            rect[1] + rect[3] / 2.0 - 4.0,
        ],
        0xcccccc,
        true,
    );
}

fn tab(width: f32, index: usize) -> [f32; 4] {
    let w = ((width - 16.0) / 4.0).max(1.0);
    [8.0 + w * index as f32, 8.0, (w - 2.0).max(1.0), 24.0]
}

fn information_rect(width: f32, height: f32) -> [f32; 4] {
    let w = (width - 24.).clamp(1., 520.);
    let h = (height - 24.).clamp(1., 346.);
    [(width - w) / 2.0, (height - h) / 2.0, w, h]
}

fn draw_chunk_region(
    game: &Game<'_>,
    batch: &mut HudBatch,
    view: &View,
    rect: [f32; 4],
    block: [i32; 2],
) {
    let (chunk, region) = maps::chunk_region(block);
    for (cell, size, color) in [(region, 512., REGION_ACCENT), (chunk, 16., CHUNK_ACCENT)] {
        let [x, z] = cell.map(|v| f64::from(v) * size);
        draw_world_box(game, batch, view, rect, [x, z, x + size, z + size], color);
    }
}

fn lod_source_label() -> &'static str {
    tr(
        "LOD — approximate data",
        "LOD — приблизительные данные",
        "LOD — données approximatives",
        "LOD — datos aproximados",
        "LOD — ungefähre Daten",
    )
}

const INFO_TEXT: u32 = 0xffffffff;
const INFO_MUTED: u32 = 0xffa0a0a0;
const CHUNK_ACCENT: u32 = 0xffffd45c;
const REGION_ACCENT: u32 = 0xff58c7ff;
const INFO_ROW: f32 = 14.;
const INFO_HEADER: f32 = 44.;
const INFO_FOOTER: f32 = 36.;

struct InformationCard {
    title: &'static str,
    accent: u32,
    fields: Vec<(&'static str, String, u32)>,
}

impl InformationCard {
    fn new(title: &'static str, accent: u32) -> Self {
        Self {
            title,
            accent,
            fields: Vec::new(),
        }
    }

    fn field(&mut self, label: &'static str, value: impl Into<String>, color: u32) {
        self.fields.push((label, value.into(), color));
    }

    fn bounds(&mut self, [x, z, width, depth]: [i64; 4]) {
        self.field("X", format!("{x} … {}", x + width - 1), INFO_TEXT);
        self.field("Z", format!("{z} … {}", z + depth - 1), INFO_TEXT);
    }
}

struct MapInformation {
    subtitle: String,
    point: InformationCard,
    chunk: InformationCard,
    region: InformationCard,
    lod: Option<InformationCard>,
}

fn biome_label() -> &'static str {
    tr("Biome", "Биом", "Biome", "Bioma", "Biom")
}

fn height_label() -> &'static str {
    tr("Height", "Высота", "Altitude", "Altura", "Höhe")
}

fn cached_chunk_source() -> &'static str {
    tr(
        "Detailed chunk (cache)",
        "Подробный чанк (кэш)",
        "Chunk détaillé (cache)",
        "Chunk detallado (caché)",
        "Detaillierter Chunk (Cache)",
    )
}

fn missing_layer_source() -> &'static str {
    tr(
        "No data for this layer",
        "Нет данных для этого слоя",
        "Aucune donnée pour cette couche",
        "Sin datos para esta capa",
        "Keine Daten für diese Ebene",
    )
}

impl MapInformation {
    fn new(
        host: &dyn ClientHost,
        menu: Menu,
        layer: Layer,
        source: &str,
        biome: Option<&str>,
        rough: bool,
    ) -> Self {
        let mut point = InformationCard::new(
            tr(
                "Selected point",
                "Выбранная точка",
                "Point sélectionné",
                "Punto seleccionado",
                "Ausgewählter Punkt",
            ),
            INFO_TEXT,
        );
        point.field(
            tr("Position", "Позиция", "Position", "Posición", "Position"),
            format!("X {}   Z {}", menu.block[0], menu.block[1]),
            INFO_TEXT,
        );
        if let Some(y) = menu.height {
            let approx = if menu.height_approximate { "≈" } else { "" };
            let value = match menu.fluid {
                Some(fluid) => {
                    let kind = match fluid.kind {
                        FluidKind::Water => tr("Water", "Вода", "Eau", "Agua", "Wasser"),
                        FluidKind::Lava => tr("Lava", "Лава", "Lave", "Lava", "Lava"),
                    };
                    localized_format!(
                        "{kind} · surface Y {y} · bottom Y {}",
                        "{kind} · поверхность Y {y} · дно Y {}",
                        "{kind} · surface Y {y} · fond Y {}",
                        "{kind} · superficie Y {y} · fondo Y {}",
                        "{kind} · Oberfläche Y {y} · Grund Y {}",
                        fluid.bottom
                    )
                }
                None => format!("Y {approx}{y}"),
            };
            point.field(
                height_label(),
                value,
                if menu.height_approximate {
                    CHUNK_ACCENT
                } else {
                    INFO_TEXT
                },
            );
        }
        if let Some(biome) = biome {
            point.field(biome_label(), localized_biome(host, biome), INFO_TEXT);
        }
        point.field(
            tr("Source", "Источник", "Source", "Fuente", "Quelle"),
            source,
            if rough { CHUNK_ACCENT } else { INFO_TEXT },
        );

        let (chunk, region) = maps::chunk_region(menu.block);
        let area = |title, accent, [x, z]: [i32; 2], size| {
            let mut card = InformationCard::new(title, accent);
            card.field(
                tr("Index", "Индекс", "Indice", "Índice", "Index"),
                format!("X {x}   Z {z}"),
                INFO_TEXT,
            );
            card.bounds([i64::from(x) * size, i64::from(z) * size, size, size]);
            card
        };
        Self {
            subtitle: format!(
                "{}  ·  {}",
                menu.dimension.label(),
                cache_layer_label(layer)
            ),
            point,
            chunk: area(
                tr("Chunk", "Чанк", "Chunk", "Chunk", "Chunk"),
                CHUNK_ACCENT,
                chunk,
                16,
            ),
            region: area(
                tr("Region", "Регион", "Région", "Región", "Region"),
                REGION_ACCENT,
                region,
                512,
            ),
            lod: None,
        }
    }

    fn add_lod(
        &mut self,
        host: &dyn ClientHost,
        key: maps::LodKey,
        other_sample: Option<&maps::LodSample>,
    ) {
        let mut card = InformationCard::new(
            tr(
                "LOD sample",
                "Отсчёт LOD",
                "Échantillon LOD",
                "Muestra LOD",
                "LOD-Abtastwert",
            ),
            CHUNK_ACCENT,
        );
        let level = key.level;
        let stride = 1_i64 << level;
        card.field(
            tr("Level", "Уровень", "Niveau", "Nivel", "Stufe"),
            level.to_string(),
            CHUNK_ACCENT,
        );
        card.field(
            tr(
                "Resolution",
                "Разрешение",
                "Résolution",
                "Resolución",
                "Auflösung",
            ),
            localized_format!(
                "1 sample per {stride}×{stride} blocks",
                "1 отсчёт на {stride}×{stride} блоков",
                "1 échantillon pour {stride}×{stride} blocs",
                "1 muestra por {stride}×{stride} bloques",
                "1 Abtastwert je {stride}×{stride} Blöcke",
            ),
            INFO_TEXT,
        );
        card.bounds(key.bounds());
        if let Some(sample) = other_sample {
            card.field(
                height_label(),
                format!("Y ≈{}", sample.height),
                CHUNK_ACCENT,
            );
            if let Some(biome) = &sample.biome {
                card.field(biome_label(), localized_biome(host, biome), INFO_TEXT);
            }
        }
        self.lod = Some(card);
    }
}

fn live_information(
    host: &dyn ClientHost,
    controller: &runtime::Controller,
    state: &State,
    menu: Menu,
) -> MapInformation {
    let layer = state
        .frame
        .as_ref()
        .filter(|frame| frame.view.dimension == menu.dimension)
        .map(|frame| frame.view.layer)
        .or_else(|| state.layers.get(&menu.dimension).copied())
        .unwrap_or(Layer::Surface);
    let coverage = controller.maps.coverage();
    let detail = coverage.detailed_at(menu.dimension, layer, menu.block);
    let lod = coverage.lod_sample(menu.dimension, layer, menu.block);
    let rough = !detail && lod.is_some();
    let displayed = if rough && menu.height.is_none() {
        Menu {
            height: lod.as_ref().map(|sample| sample.height),
            height_approximate: true,
            ..menu
        }
    } else {
        menu
    };
    let biome = if rough {
        lod.as_ref()
            .and_then(|sample| sample.biome.as_deref())
            .map(str::to_owned)
    } else {
        coverage
            .detailed_biome(menu.dimension, layer, menu.block)
            .map(|name| name.to_string())
            .or_else(|| {
                let y = menu.height?;
                (state.dimension == menu.dimension)
                    .then(|| biome_at(host, menu.dimension, [menu.block[0], y, menu.block[1]]))
                    .flatten()
            })
    };
    let source = if detail {
        cached_chunk_source()
    } else if rough {
        lod_source_label()
    } else {
        missing_layer_source()
    };
    let mut info = MapInformation::new(host, displayed, layer, source, biome.as_deref(), rough);
    let (chunk, region) = maps::chunk_region(menu.block);
    let bounds = |[x, z]: [i32; 2], size| [i64::from(x) * size, i64::from(z) * size, size, size];
    let chunk_lod = coverage
        .counts(menu.dimension, Layer::Surface, bounds(chunk, 16))
        .1;
    let region_bounds = bounds(region, 512);
    let (detailed, mut region_lod) = coverage.counts(menu.dimension, layer, region_bounds);
    if layer != Layer::Surface {
        region_lod = coverage
            .counts(menu.dimension, Layer::Surface, region_bounds)
            .1;
    }
    if chunk_lod > 0 {
        info.chunk.field(
            lod_footprints_label(layer),
            chunk_lod.to_string(),
            CHUNK_ACCENT,
        );
    }
    info.region.field(
        tr(
            "Detailed chunks",
            "Подробные чанки",
            "Chunks détaillés",
            "Chunks detallados",
            "Detaillierte Chunks",
        ),
        format!("{detailed} / 1024"),
        INFO_TEXT,
    );
    info.region.field(
        lod_footprints_label(layer),
        region_lod.to_string(),
        if region_lod > 0 {
            CHUNK_ACCENT
        } else {
            INFO_MUTED
        },
    );
    if let Some(lod) = &lod {
        info.add_lod(host, lod.key, detail.then_some(lod));
    }
    info
}

fn lod_footprints_label(layer: Layer) -> &'static str {
    if layer == Layer::Surface {
        tr(
            "LOD tiles",
            "Тайлы LOD",
            "Tuiles LOD",
            "Teselas LOD",
            "LOD-Kacheln",
        )
    } else {
        tr(
            "Surface LOD tiles",
            "Тайлы LOD поверхности",
            "Tuiles LOD de surface",
            "Teselas LOD de superficie",
            "Oberflächen-LOD-Kacheln",
        )
    }
}

struct InformationColumn {
    left: f32,
    width: f32,
    top: usize,
    accent: u32,
    lines: Vec<InformationRow>,
}

struct InformationRow {
    label: Option<&'static str>,
    left: f32,
    text: String,
    color: u32,
}

impl InformationColumn {
    fn new(
        host: &dyn ClientHost,
        card: InformationCard,
        left: f32,
        width: f32,
        top: usize,
    ) -> Self {
        let inner = (width - 20.).max(1.);
        let label_width = card
            .fields
            .iter()
            .map(|(label, _, _)| sdk_text_width(host, label))
            .fold(0., f32::max)
            + 12.;
        let inline = inner - label_width >= 78.;
        let value_x = if inline { label_width } else { 0. };
        let row = |text, color| InformationRow {
            label: None,
            left: 0.,
            text,
            color,
        };
        let mut lines = information_wrap(host, card.title, inner)
            .into_iter()
            .map(|text| row(text, card.accent))
            .collect::<Vec<_>>();
        for (label, value, color) in card.fields {
            if !inline {
                lines.extend(
                    information_wrap(host, label, inner)
                        .into_iter()
                        .map(|text| row(text, INFO_MUTED)),
                );
            }
            let values = information_wrap(host, &value, inner - value_x);
            lines.extend(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(index, text)| InformationRow {
                        label: (inline && index == 0).then_some(label),
                        left: value_x,
                        text,
                        color,
                    }),
            );
        }
        Self {
            left,
            width,
            top,
            accent: card.accent,
            lines,
        }
    }

    fn end(&self) -> usize {
        self.top + self.lines.len()
    }
}

fn sdk_text_width(host: &dyn ClientHost, text: &str) -> f32 {
    host.text_width(&mod_api::Text::literal(text))
        .unwrap_or_default() as f32
}

fn information_wrap(host: &dyn ClientHost, text: &str, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let next = if line.is_empty() {
            word.to_owned()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && sdk_text_width(host, &next) > width {
            lines.push(std::mem::replace(&mut line, word.to_owned()));
        } else {
            line = next;
        }
    }
    lines.push(line);
    lines
}

fn information_columns(
    host: &dyn ClientHost,
    info: MapInformation,
    rect: [f32; 4],
) -> Vec<InformationColumn> {
    let left = rect[0] + 10.;
    let width = (rect[2] - 24.).max(1.);
    let point = InformationColumn::new(host, info.point, left, width, 0);
    let next = point.end() + 1;
    let (area_width, region_left) = if width >= 392. {
        let half = (width - 8.) / 2.;
        (half, left + half + 8.)
    } else {
        (width, left)
    };
    let chunk = InformationColumn::new(host, info.chunk, left, area_width, next);
    let region_row = if region_left == left {
        chunk.end() + 1
    } else {
        next
    };
    let region = InformationColumn::new(host, info.region, region_left, area_width, region_row);
    let next = chunk.end().max(region.end()) + 1;
    let mut columns = vec![point, chunk, region];
    if let Some(lod) = info.lod {
        columns.push(InformationColumn::new(host, lod, left, width, next));
    }
    columns
}

fn information_close(rect: [f32; 4]) -> [f32; 4] {
    let width = (rect[2] - 20.).clamp(1., 84.);
    [
        rect[0] + rect[2] - width - 10.,
        rect[1] + rect[3] - 28.,
        width,
        20.,
    ]
}

fn information_visible(rect: [f32; 4]) -> usize {
    ((rect[3] - INFO_HEADER - INFO_FOOTER) / INFO_ROW).max(0.) as usize
}

fn information_rows(columns: &[InformationColumn]) -> usize {
    columns
        .iter()
        .map(InformationColumn::end)
        .max()
        .unwrap_or(0)
}

fn draw_information_panel(
    game: &Game<'_>,
    batch: &mut HudBatch,
    info: MapInformation,
    scroll: &runtime::ListScroll,
) {
    let mouse = game.cursor();
    draw_information_panel_sdk(
        game,
        &mut super::host::draw::GameDrawContext::new(game, batch),
        mouse,
        info,
        scroll,
    );
}

fn draw_information_panel_sdk(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
    info: MapInformation,
    scroll: &runtime::ListScroll,
) {
    let [screen_width, screen_height] = draw.size();
    vanilla_modal_backdrop_sdk(draw);
    let rect = information_rect(screen_width, screen_height);
    let [x, y, width, height] = rect;
    vanilla_popup_sdk(draw, rect);
    draw.fill([x + 6., y + INFO_HEADER - 7., width - 12., 1.], 0x50ffffff);
    paint_button_icon_sdk(draw, ButtonIcon::Info, [x + 10., y + 10.], true);
    draw.text(
        &fit_text_with(chunk_information_label(), (width - 38.).max(1.), |s| {
            draw.text_width(s)
        }),
        [x + 24., y + 10.],
        INFO_TEXT,
        false,
    );
    draw.text(
        &fit_text_with(&info.subtitle, (width - 34.).max(1.), |s| {
            draw.text_width(s)
        }),
        [x + 24., y + 24.],
        INFO_MUTED,
        false,
    );

    let columns = information_columns(host, info, rect);
    let rows = information_rows(&columns);
    let visible = information_visible(rect);
    let max = rows.saturating_sub(visible);
    let start = scroll.offset(max);
    let body_y = y + INFO_HEADER;
    for column in columns {
        let first = column.top.max(start);
        let end = column.end().min(start + visible);
        if first >= end {
            continue;
        }
        let top = body_y + (first - start) as f32 * INFO_ROW;
        let card_height = (end - first) as f32 * INFO_ROW;
        draw.fill([column.left, top, column.width, card_height], 0x60000000);
        draw.fill([column.left, top, column.width, 1.], 0x38ffffff);
        draw.fill(
            [column.left, top + card_height - 1., column.width, 1.],
            0x38ffffff,
        );
        draw.fill(
            [column.left + column.width - 1., top, 1., card_height],
            0x38ffffff,
        );
        draw.fill([column.left, top, 2., card_height], column.accent);
        let text_x = column.left + 10.;
        for (index, row) in column.lines[(first - column.top)..(end - column.top)]
            .iter()
            .enumerate()
        {
            let y = top + index as f32 * INFO_ROW + 3.;
            if let Some(label) = row.label {
                draw.text(label, [text_x, y], INFO_MUTED, false);
            }
            draw.text(
                &fit_text_with(&row.text, (column.width - 20. - row.left).max(1.), |s| {
                    draw.text_width(s)
                }),
                [text_x + row.left, y],
                row.color,
                false,
            );
        }
    }
    if max > 0 && visible > 0 {
        let track = visible as f32 * INFO_ROW;
        let thumb = (track * visible as f32 / rows as f32).max(8.);
        let top = body_y + (track - thumb) * start as f32 / max as f32;
        vanilla_scrollbar_sdk(draw, [x + width - 10., body_y, 6., track], top, thumb);
    }
    draw.fill(
        [x + 6., y + height - INFO_FOOTER, width - 12., 1.],
        0x50ffffff,
    );
    button_sdk(
        draw,
        ButtonIcon::Cancel,
        information_close(rect),
        tr("Close", "Закрыть", "Fermer", "Cerrar", "Schließen"),
        mouse,
        true,
    );
}

fn scroll_information(
    host: &dyn ClientHost,
    screen: &mod_api::ScreenView<'_>,
    info: MapInformation,
    scroll: &mut runtime::ListScroll,
    delta: f64,
) {
    let rect = information_rect(screen.rect[2], screen.rect[3]);
    let rows = information_rows(&information_columns(host, info, rect));
    scroll.scroll(delta, rows.saturating_sub(information_visible(rect)));
}

fn nether_coordinates(view: &View, block: [i32; 2]) -> Option<String> {
    let [x, _, z] = runtime::portal_coordinates(
        view.dimension,
        Dimension::Nether,
        [f64::from(block[0]), 0., f64::from(block[1])],
    )?;
    Some(format!("{}: X {x}  Z {z}", Dimension::Nether.label()))
}

fn map_footer(width: f32, height: f32) -> [f32; 4] {
    [
        8.0,
        (height - 47.0).max(0.0),
        (width - 16.0).max(1.0),
        39.0_f32.min(height),
    ]
}
fn over_map_controls(mouse: [f32; 2], width: f32, height: f32) -> bool {
    inside(mouse, cache_map_button(width))
        || inside(mouse, map_footer(width, height))
        || (0..4).any(|i| inside(mouse, tab(width, i)))
}
fn draw_dimension_tab(
    game: &Game<'_>,
    batch: &mut HudBatch,
    rect: [f32; 4],
    dimension: Dimension,
    selected: bool,
    available: bool,
) {
    let mouse = game.cursor();
    draw_dimension_tab_sdk(
        &mut super::host::draw::GameDrawContext::new(game, batch),
        mouse,
        rect,
        dimension,
        selected,
        available,
    );
}

fn draw_dimension_tab_sdk(
    draw: &mut dyn DrawContext,
    mouse: [f32; 2],
    rect: [f32; 4],
    dimension: Dimension,
    selected: bool,
    available: bool,
) {
    button_background_sdk(draw, rect, available, selected || inside(mouse, rect));
    dimension_icon_sdk(draw, dimension, [rect[0] + 4., rect[1] + 4.]);
    let label = fit_text_with(dimension.label(), rect[2] - 25., |s| draw.text_width(s));
    draw.text(
        &label,
        [rect[0] + 24., rect[1] + 8.],
        if available { 0xffffffff } else { 0xffa0a0a0 },
        true,
    );
}

fn draw_map_screen(game: &Game<'_>, batch: &mut HudBatch, state: &State) {
    let mouse = game.cursor();
    let rect = rectangle(batch.width, batch.height);
    let pointer = (!over_map_controls(mouse, batch.width, batch.height)).then_some(mouse);
    draw(game, batch, state, rect, true, pointer);
    let mut coordinates = tr(
        "Cursor: —",
        "Курсор: —",
        "Curseur : —",
        "Cursor: —",
        "Mauszeiger: —",
    )
    .to_owned();
    let mut nether = tr(
        "Nether: —",
        "Незер: —",
        "Nether : —",
        "Nether: —",
        "Nether: —",
    )
    .to_owned();
    let mut biome = None;
    let mut lod_warning = false;
    let mut tooltip = None;
    if !over_map_controls(mouse, batch.width, batch.height)
        && let Some(frame) = state.frame.as_ref().filter(|f| {
            f.view.dimension == state.selected && f.view.large && f.view.session == state.session
        })
        && let Some(block) = hovered_block(&frame.view, rect, mouse)
    {
        let column = if state.dimension == frame.view.dimension {
            hovered_column(game, frame.view.layer, block)
        } else {
            match frame.view.layer {
                Layer::Below(y) => Some(ColumnInfo {
                    height: y,
                    fluid: None,
                }),
                Layer::Surface => None,
            }
        };
        let coverage = runtime::initialize(game.native_data_dir(runtime::MOD_ID))
            .maps
            .coverage();
        let rough = if coverage.detailed_at(frame.view.dimension, frame.view.layer, block) {
            None
        } else {
            coverage.lod_sample(frame.view.dimension, frame.view.layer, block)
        };
        let detailed = coverage.detailed_biome(frame.view.dimension, frame.view.layer, block);
        let height_approximate = column.is_none() && rough.is_some();
        let height = column
            .map(|column| column.height)
            .or_else(|| rough.as_ref().map(|p| p.height));
        let bottom = column.and_then(|column| column.fluid.map(|fluid| fluid.bottom));
        coordinates = match height {
            Some(y) => {
                let bottom = bottom.map_or_else(String::new, |bottom| {
                    localized_format!(
                        " (bottom {})",
                        " (дно {})",
                        " (fond {})",
                        " (fondo {})",
                        " (Grund {})",
                        bottom
                    )
                });
                format!(
                    "{}: X {}  Y {}{}{}  Z {}",
                    frame.view.dimension.label(),
                    block[0],
                    if height_approximate { "≈" } else { "" },
                    y,
                    bottom,
                    block[1]
                )
            }
            None => format!(
                "{}: X {}  Z {}",
                frame.view.dimension.label(),
                block[0],
                block[1]
            ),
        };
        if let Some(converted) = nether_coordinates(&frame.view, block) {
            nether = converted;
        }
        if state.dimension == frame.view.dimension {
            if let Some(y) = height.or_else(|| game.native_player().map(|p| p.y.floor() as i32)) {
                biome = biome_at(game, state.dimension, [block[0], y, block[1]]);
            }
        }
        if biome.is_none() {
            biome = detailed
                .as_ref()
                .or_else(|| rough.as_ref().and_then(|sample| sample.biome.as_ref()))
                .map(|name| name.to_string());
        }
        lod_warning = !coverage.detailed_at(frame.view.dimension, frame.view.layer, block)
            && coverage
                .lod_at(frame.view.dimension, frame.view.layer, block)
                .is_some();
        if let Some(waypoint) = waypoint_at_pointer(game, state, &frame.view, rect, mouse) {
            tooltip = Some(format!(
                "{}  ({} {} {})",
                waypoint.name, waypoint.x, waypoint.y, waypoint.z
            ));
        }
    }
    let settings = runtime::initialize(game.native_data_dir(runtime::MOD_ID)).settings();
    for (i, dimension) in Dimension::ALL.into_iter().enumerate() {
        draw_dimension_tab(
            game,
            batch,
            tab(batch.width, i),
            dimension,
            dimension == settings.world_dimension,
            true,
        );
    }
    let footer = map_footer(batch.width, batch.height);
    {
        let mut draw = super::host::draw::GameDrawContext::new(game, batch);
        draw.draw_menu_background(footer, true);
        draw.tiled_sprite(
            "gui/inworld_footer_separator",
            [footer[0], footer[1], footer[2], 2.0],
            32.0,
            u32::MAX,
        );
    }
    let coordinates = fit_text(game, &format!("{coordinates}   {nether}"), footer[2] - 12.0);
    game.map_text(
        batch,
        &coordinates,
        [footer[0] + 6.0, footer[1] + 5.0],
        0xffffff,
        true,
    );
    biome_icon(
        game,
        batch,
        biome.as_deref(),
        [footer[0] + 6.0, footer[1] + 18.0],
    );
    let mut label = biome.as_deref().map_or_else(
        || tr("Biome: —", "биом: —", "Biome : —", "Bioma: —", "Biom: —").to_owned(),
        |biome| localized_biome(game, biome),
    );
    if lod_warning {
        label.push_str(tr(
            " | LOD — approximate",
            " | LOD — приблизительно",
            " | LOD — approximatif",
            " | LOD — aproximado",
            " | LOD — ungefähr",
        ));
    }
    game.map_text(
        batch,
        &label,
        [footer[0] + 26.0, footer[1] + 21.0],
        if lod_warning { 0xffffd45c } else { 0xffffff },
        true,
    );
    if let Some(tooltip) = tooltip
        && state.info.is_none()
    {
        draw_tooltip(game, batch, &tooltip, mouse);
    }
    draw_menu(game, batch, state);
    draw_notice(game, batch, state);
    if state.info.is_none() && state.menu.is_none() {
        let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
        let attention = controller.maps.needs_upgrade(&state.world) || state.caches.attention;
        button(
            game,
            batch,
            ButtonIcon::Cache,
            cache_map_button(batch.width),
            if attention {
                tr(
                    "Update cache…",
                    "Обновить кеш…",
                    "Actualiser cache…",
                    "Actualizar caché…",
                    "Cache aktualisieren…",
                )
            } else {
                tr(
                    "Map caches…",
                    "Кеши карт…",
                    "Caches…",
                    "Cachés…",
                    "Karten-Caches…",
                )
            },
            mouse,
            true,
        );
    }
    if let Some(info) = state.info {
        draw_information_panel(
            game,
            batch,
            live_information(
                game,
                runtime::initialize(game.native_data_dir(runtime::MOD_ID)),
                state,
                info,
            ),
            &state.info_scroll,
        );
    }
}

fn cache_map_button(width: f32) -> [f32; 4] {
    [(width - 106.).max(6.), 36., 100., 18.]
}
fn cache_rows(height: f32) -> usize {
    (((height - 122.).max(0.) / 48.) as usize).clamp(1, 16)
}
fn cache_row(width: f32, index: usize) -> [f32; 4] {
    [12., 42. + index as f32 * 48., (width - 38.).max(1.), 46.]
}
fn cache_page_button(width: f32, forwards: bool) -> [f32; 4] {
    [width - if forwards { 122. } else { 150. }, 10., 24., 18.]
}
fn cache_scrollbar(width: f32, height: f32) -> [f32; 4] {
    [width - 20., 42., 8., cache_rows(height) as f32 * 48. - 2.]
}
fn cache_scroll_to(state: &mut State, width: f32, height: f32, mouse_y: f32, count: usize) {
    let max = count.saturating_sub(cache_rows(height));
    let track = cache_scrollbar(width, height);
    let bar = runtime::ListScrollbar::new(
        track[1],
        track[3],
        cache_rows(height),
        count,
        state.caches.scroll.offset(max),
    );
    let grab = state.caches.scrollbar_grab.unwrap_or(bar.thumb_height / 2.);
    state.caches.scroll.jump(bar.row_at(mouse_y, grab), max);
}

fn cache_footer(width: f32, height: f32, index: usize) -> [f32; 4] {
    let w = ((width - 36.) / 4.).max(1.);
    [12. + index as f32 * (w + 4.), height - 55., w, 18.]
}
fn cache_status(status: &runtime::container::Compatibility) -> &'static str {
    use runtime::container::Compatibility::*;
    match status {
        Current => tr(
            "Compatible",
            "Совместим",
            "Compatible",
            "Compatible",
            "Kompatibel",
        ),
        RebuildImages => tr(
            "Update available: rebuild map images",
            "Доступно обновление: перестройте изображения карты",
            "Mise à jour : reconstruire les images",
            "Actualización: reconstruir imágenes",
            "Update: Kartenbilder neu aufbauen",
        ),
        Older(_) => tr(
            "Old format: conversion is not available yet",
            "Старый формат: конвертация пока недоступна",
            "Ancien format : conversion indisponible",
            "Formato antiguo: conversión no disponible",
            "Altes Format: Konvertierung noch nicht verfügbar",
        ),
        Newer(_) => tr(
            "Requires a newer mod version",
            "Нужна более новая версия мода",
            "Version plus récente du mod requise",
            "Requiere una versión más reciente del mod",
            "Neuere Mod-Version erforderlich",
        ),
        Damaged => tr(
            "Header unreadable; file preserved",
            "Заголовок не читается; файл сохранён",
            "En-tête illisible ; fichier conservé",
            "Cabecera ilegible; archivo conservado",
            "Header unlesbar; Datei erhalten",
        ),
    }
}
fn cache_kind(world: Option<&str>) -> &'static str {
    match world {
        Some(world) if world.starts_with("save:") => tr(
            "Local world",
            "Локальный мир",
            "Monde local",
            "Mundo local",
            "Lokale Welt",
        ),
        Some(world) if world.starts_with("server:") => {
            tr("Server", "Сервер", "Serveur", "Servidor", "Server")
        }
        _ => tr(
            "Unknown world",
            "Неизвестный мир",
            "Monde inconnu",
            "Mundo desconocido",
            "Unbekannte Welt",
        ),
    }
}
fn cache_text(draw: &dyn DrawContext, value: &str, width: f32) -> String {
    let mut text: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect();
    if draw.text_width(&text) <= width {
        return text;
    }
    while !text.is_empty() && draw.text_width(&format!("{text}…")) > width {
        text.pop();
    }
    format!("{text}…")
}
fn cache_icon(bytes: &[u8]) -> Option<Arc<Vec<u8>>> {
    // Validate size before the PNG decoder allocates its output.
    if bytes.len() > 1024 * 1024
        || bytes.len() < 24
        || &bytes[..8] != b"\x89PNG\r\n\x1a\n"
        || &bytes[12..16] != b"IHDR"
        || u32::from_be_bytes(bytes[16..20].try_into().ok()?) != 64
        || u32::from_be_bytes(bytes[20..24].try_into().ok()?) != 64
    {
        return None;
    }
    horizon_client::hud::decode_bytes(bytes)
        .ok()
        .filter(|(w, h, p)| *w == 64 && *h == 64 && p.len() == 64 * 64 * 4)
        .map(|(_, _, p)| Arc::new(p))
}
fn refresh_cache_catalog(controller: &runtime::Controller) {
    controller.caches.refresh(|rows| {
        use std::io::Read;
        let saves = std::env::current_dir()?.join("saves");
        let (servers, hidden) =
            horizon_protocol::servers::load_all(&horizon_client::multiplayer::servers_file(&saves));
        let servers: Vec<_> = servers.into_iter().chain(hidden).collect();
        for row in rows {
            let Some(world) = row.world.as_deref() else {
                continue;
            };
            if let Some(folder) = world.strip_prefix("save:") {
                let mut parts = std::path::Path::new(folder).components();
                if !matches!(parts.next(), Some(std::path::Component::Normal(_)))
                    || parts.next().is_some()
                    || folder.contains('\\')
                {
                    continue;
                }
                let root = saves.join(folder);
                if let Some(level) = horizon_client::save::Level::read_summary(&root) {
                    row.name = level.name;
                }
                if let Ok(file) = std::fs::File::open(root.join("icon.png")) {
                    let mut bytes = Vec::new();
                    if file.take(1024 * 1024 + 1).read_to_end(&mut bytes).is_ok() {
                        row.icon = cache_icon(&bytes);
                    }
                }
            } else if let Some(address) = world.strip_prefix("server:")
                && let Some(server) = servers.iter().find(|s| s.ip == address)
            {
                if !server.name.is_empty() {
                    row.name = server.name.clone();
                }
                row.icon = server
                    .icon
                    .as_deref()
                    .filter(|s| s.len() <= 1400000)
                    .and_then(horizon_client::skins::base64_decode)
                    .and_then(|png| cache_icon(&png));
            }
        }
        Ok(())
    });
}
fn close_cache_manager(state: &mut State) {
    runtime::set_text_input(false);
    state.caches.title_open = false;
    state.caches.preview = None;
    state.caches.displayed = None;
    state.caches.confirm = None;
    state.caches.confirm_delete = None;
    state.set_mode(Mode::Map);
}

fn is_active_cache(state: &State, entry: &runtime::cache_manager::Entry) -> bool {
    !state.world.is_empty()
        && (entry.world.as_ref() == Some(&state.world)
            || runtime::container::world_path(std::path::Path::new(""), &state.world)
                .file_name()
                .is_some_and(|name| name == entry.file.as_str()))
}

impl CachePreview {
    fn layers(&self) -> &[(Layer, [f64; 2])] {
        self.dimensions
            .iter()
            .find(|d| d.dimension == self.dimension)
            .map_or(&[], |d| d.layers.as_slice())
    }

    fn layer(&self) -> Layer {
        self.layers()
            .get(self.layer_index)
            .map_or(Layer::Surface, |(layer, _)| *layer)
    }

    fn probe(&self) -> Option<PreviewProbe> {
        self.hover
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .filter(|probe| probe.dimension == self.dimension && probe.layer == self.layer())
            .cloned()
    }

    fn column_at(&self, dimension: Dimension, point: [i32; 2]) -> Option<maps::CachedColumn> {
        self.probe()
            .filter(|probe| probe.dimension == dimension && probe.point == point)
            .and_then(|probe| probe.column)
    }
}

fn preview_layer_button(width: f32) -> [f32; 4] {
    [8., 36., (width / 2. - 22.).clamp(1., 124.), 18.]
}

fn cache_layer_label(layer: Layer) -> String {
    match layer {
        Layer::Surface => tr(
            "Surface",
            "Поверхность",
            "Surface",
            "Superficie",
            "Oberfläche",
        )
        .into(),
        Layer::Below(y) => localized_format!(
            "Below Y {y}",
            "Ниже Y {y}",
            "Sous Y {y}",
            "Por debajo de Y {y}",
            "Unter Y {y}"
        ),
    }
}

fn preview_footer(width: f32, height: f32) -> [f32; 4] {
    let h = height.min(24.);
    [8., (height - h - 8.).max(0.), (width - 16.).max(1.), h]
}

fn over_preview_controls(mouse: [f32; 2], width: f32, height: f32) -> bool {
    inside(mouse, preview_footer(width, height))
        || inside(mouse, preview_move_button(width))
        || inside(mouse, preview_layer_button(width))
        || (0..4).any(|i| inside(mouse, tab(width, i)))
}

fn open_preview(
    controller: &runtime::Controller,
    entry: &runtime::cache_manager::Entry,
    style: Option<Arc<Mutex<SavedMapStyle>>>,
) -> Result<CachePreview, String> {
    let directory = ::minimap_worldmap_waypoints_reworked::data_dir()
        .ok_or("Map cache directory unavailable")?
        .join("cache");
    let world = entry.world.clone().ok_or("Unknown cache identity")?;
    let file = entry.file.clone();
    let (wake, changes) = std::sync::mpsc::sync_channel(1);
    let (updates, response) = std::sync::mpsc::sync_channel(1);
    let request = Arc::new(Mutex::new(None::<PreviewRequest>));
    let prepared = Arc::new(Mutex::new(None));
    let hover = Arc::new(Mutex::new(None));
    let (requested, output, hover_output) = (request.clone(), prepared.clone(), hover.clone());
    let preview_world = world.clone();
    let saved = style.and_then(|style| saved_tile_source(&world, style));
    std::thread::Builder::new()
        .name("map-preview".into())
        .spawn(move || {
            let mut preview =
                match maps::Preview::open_with_saved(&directory, &file, &preview_world, saved) {
                    Ok(preview) => preview,
                    Err(error) => {
                        let _ = updates.send(PreviewUpdate::Error(error.to_string()));
                        return;
                    }
                };
            if updates
                .send(PreviewUpdate::Ready(
                    preview.dimensions.clone(),
                    preview.position,
                ))
                .is_err()
            {
                return;
            }
            let mut pending = false;
            let mut portals_pending = false;
            let mut last_probe = None;
            let mut previous = None::<(View, View, Arc<maps::TerrainAtlas>)>;
            loop {
                use std::sync::mpsc::RecvTimeoutError;
                let change = if pending || portals_pending {
                    changes.recv_timeout(Duration::from_millis(8))
                } else {
                    changes.recv().map_err(|_| RecvTimeoutError::Disconnected)
                };
                if change == Err(RecvTimeoutError::Disconnected) {
                    break;
                }
                let current = requested.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let Some(PreviewRequest {
                    view,
                    target,
                    point,
                }) = current
                else {
                    continue;
                };
                // Publish hover metadata before terrain preparation and portal scans.
                let probe = point.map(|point| (view.dimension, view.layer, point));
                if probe != last_probe {
                    let result = probe.map(|(dimension, layer, point)| PreviewProbe {
                        dimension,
                        layer,
                        point,
                        column: preview.column(dimension, layer, point),
                    });
                    *hover_output.lock().unwrap_or_else(|e| e.into_inner()) = result;
                    last_probe = probe;
                }
                let atlas = if !pending
                    && let Some((old, old_target, atlas)) = &previous
                    && *old == view
                    && *old_target == target
                {
                    atlas.clone()
                } else {
                    match preview.prepare(&view, &target) {
                        Ok(atlas) => {
                            pending = preview.preparing();
                            previous = Some((view.clone(), target, atlas.clone()));
                            atlas
                        }
                        Err(error) => {
                            let _ = updates.send(PreviewUpdate::Error(error.to_string()));
                            break;
                        }
                    }
                };
                let portals = preview.portals(&view);
                portals_pending = preview.portals_pending();
                *output.lock().unwrap_or_else(|e| e.into_inner()) = Some(PreparedPreview {
                    dimension: view.dimension,
                    layer: view.layer,
                    atlas,
                    portals,
                });
            }
        })
        .map_err(|error| error.to_string())?;
    let waypoints = controller.waypoints(&world);
    let waypoint_letters = controller.settings().waypoint_letters;
    let waypoint_labels = runtime::waypoint_labels(&waypoints, waypoint_letters);
    Ok(CachePreview {
        world,
        menu: None,
        info: None,
        info_scroll: Default::default(),
        form: None,
        notice: None,
        waypoints,
        waypoint_labels,
        waypoint_letters,
        wake,
        request,
        prepared,
        hover,
        response,
        dimensions: Vec::new(),
        layer_index: 0,
        position: None,
        camera: maps::Camera::new([0.; 2], 2.),
        last_frame: Instant::now(),
        displayed: None,
        dimension: Dimension::Overworld,
        uploaded: None,
        page_images: Vec::new(),
        dragging: false,
        error: None,
    })
}

fn draw_cache_frontend(game: &Game<'_>, batch: &mut HudBatch, state: &mut State) {
    if let Some(preview) = &mut state.caches.preview {
        draw_preview(game, batch, preview);
    } else {
        draw_cache_background(game, batch, state);
    }
}

fn draw_preview(game: &Game<'_>, batch: &mut HudBatch, preview: &mut CachePreview) {
    use std::sync::mpsc::TryRecvError;
    match preview.response.try_recv() {
        Ok(PreviewUpdate::Ready(dimensions, position)) => {
            if let Some(first) = dimensions.first() {
                preview.dimension = first.dimension;
                if let Some(&(_, center)) = first.layers.first() {
                    preview.camera.snap(center);
                }
            }
            preview.position = position;
            preview.dimensions = dimensions;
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
            }
        }
        Ok(PreviewUpdate::Error(error)) => preview.error = Some(runtime::localize_message(&error)),
        Err(TryRecvError::Disconnected) if preview.error.is_none() => {
            preview.error = Some(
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
        _ => {}
    }
    game.native_fill(batch, [0., 0., batch.width, batch.height], 0xff181b20);
    let rect = rectangle(batch.width, batch.height);
    let now = Instant::now();
    preview
        .camera
        .advance((now - preview.last_frame).as_secs_f64());
    preview.last_frame = now;
    let view = large_camera_view(
        0,
        preview.dimension,
        preview.layer(),
        &preview.camera,
        rect,
        batch.scale,
    );
    let mouse = game.cursor();
    let point = preview
        .menu
        .or(preview.info)
        .map(|menu| menu.block)
        .or_else(|| {
            (preview.form.is_none() && !over_preview_controls(mouse, batch.width, batch.height))
                .then(|| hovered_block(&view, rect, mouse))
                .flatten()
        });
    if preview.error.is_none() && !preview.dimensions.is_empty() {
        let request = PreviewRequest {
            target: camera_target(&view, &preview.camera),
            view: view.clone(),
            point,
        };
        let mut latest = preview.request.lock().unwrap_or_else(|e| e.into_inner());
        if latest.as_ref() != Some(&request) {
            *latest = Some(request);
            let _ = preview.wake.try_send(());
        }
    }
    let prepared = preview
        .prepared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .filter(|prepared| prepared.dimension == view.dimension && prepared.layer == view.layer);
    let atlas = prepared.as_ref().map(|prepared| prepared.atlas.clone());
    if let Some(atlas) = &atlas
        && preview
            .uploaded
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, atlas))
    {
        sync_page_images(&mut preview.page_images, Some(atlas));
        preview.uploaded = Some(atlas.clone());
    }
    let settings = runtime::initialize(game.native_data_dir(runtime::MOD_ID)).settings();
    if preview.waypoint_letters != settings.waypoint_letters {
        preview.waypoint_letters = settings.waypoint_letters;
        preview.waypoint_labels =
            runtime::waypoint_labels(&preview.waypoints, preview.waypoint_letters);
    }
    let marker = preview
        .position
        .filter(|at| at.dimension == view.dimension)
        .map(|at| PlayerMarker {
            at: [f64::from(at.block[0]) + 0.5, f64::from(at.block[2]) + 0.5],
            yaw: at.yaw.map(f64::from),
            colors: (0xff343434, 0xffaaaaaa),
            shade: MarkerShade::Offline,
        });
    let frame = maps::Frame {
        view: view.clone(),
        atlas,
        raster_source: None,
        serial: 0,
        pixels: Vec::new(),
        known: 0,
    };
    draw_map_scene(
        game,
        batch,
        MapScene {
            rect,
            frame: &frame,
            images: &preview.page_images,
            hover: point,
            waypoints: &preview.waypoints,
            labels: &preview.waypoint_labels,
            marker,
            settings: &settings,
        },
        |batch| {
            if let Some(menu) = preview.menu.or(preview.info) {
                draw_chunk_region(game, batch, &view, rect, menu.block);
            }
            if let Some(prepared) = &prepared {
                for &(at, kind) in prepared.portals.iter() {
                    draw_portal_marker(game, batch, &view, rect, at, kind);
                }
            }
        },
    );
    preview.displayed = Some((view, point));
}

fn draw_preview_controls(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    preview: &CachePreview,
    mouse: [f32; 2],
) {
    let Some((view, point)) = &preview.displayed else {
        return;
    };
    let [width, height] = draw.size();
    button_sdk(
        draw,
        ButtonIcon::Back,
        tab(width, 0),
        tr("Back", "Назад", "Retour", "Atrás", "Zurück"),
        mouse,
        true,
    );
    for (index, dimension) in Dimension::ALL.into_iter().enumerate().skip(1) {
        let tab = tab(width, index);
        let available = preview.dimensions.iter().any(|d| d.dimension == dimension);
        draw_dimension_tab_sdk(
            draw,
            mouse,
            tab,
            dimension,
            dimension == view.dimension,
            available,
        );
    }
    button_sdk(
        draw,
        ButtonIcon::Move,
        preview_move_button(width),
        move_view_label(),
        mouse,
        !preview.dimensions.is_empty(),
    );
    if !preview.layers().is_empty() {
        button_sdk(
            draw,
            ButtonIcon::Next,
            preview_layer_button(width),
            &cache_layer_label(preview.layer()),
            mouse,
            preview.layers().len() > 1,
        );
    }
    let probe = preview.probe();
    draw_preview_footer(host, draw, preview, view, *point, probe.as_ref());
    if let Some((notice, at)) = &preview.notice
        && at.elapsed() < Duration::from_secs(2)
    {
        draw_tooltip_sdk(draw, notice, [12., (height - 80.).max(12.)]);
    }
    if let Some(menu) = preview.menu {
        let subtitle = preview
            .waypoints
            .iter()
            .find(|w| Some(waypoint_spot(w)) == menu.waypoint)
            .map(|w| w.name.as_str());
        draw_context_menu_sdk(host, draw, mouse, menu, subtitle, &preview_menu_items(menu));
    }
    if let Some(menu) = preview.info {
        let info = preview_information(
            host,
            preview.layer(),
            menu,
            probe.as_ref().filter(|p| p.point == menu.block),
        );
        draw_information_panel_sdk(host, draw, mouse, info, &preview.info_scroll);
    }
}

fn draw_preview_footer(
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    preview: &CachePreview,
    view: &View,
    point: Option<[i32; 2]>,
    probe: Option<&PreviewProbe>,
) {
    let rect = {
        let [w, h] = draw.size();
        preview_footer(w, h)
    };
    let [x, y, width, h] = rect;
    let text_y = y + (h - 9.) / 2.;
    draw.draw_menu_background(rect, true);
    draw.tiled_sprite(
        "gui/inworld_footer_separator",
        [x, y, width, 2.0],
        32.0,
        u32::MAX,
    );
    let status = preview.error.as_deref().or_else(|| {
        preview.dimensions.is_empty().then(|| {
            tr(
                "Loading map…",
                "Загрузка карты…",
                "Chargement de la carte…",
                "Cargando mapa…",
                "Karte wird geladen…",
            )
        })
    });
    if let Some(status) = status {
        draw.text(
            &fit_text_with(status, (width - 12.).max(0.), |s| draw.text_width(s)),
            [x + 6., text_y],
            INFO_MUTED,
            true,
        );
        return;
    }
    let Some([block_x, block_z]) = point else {
        return;
    };

    // Keep the last resolved biome and LOD marker visible while a mouse move
    // is in flight. Numeric height and context actions still require an exact hit.
    let column = probe.and_then(|probe| probe.column.as_ref());
    let lod = column.is_some_and(|column| column.lod.is_some());
    let height = probe
        .filter(|probe| probe.point == [block_x, block_z])
        .and_then(|probe| probe.column.as_ref())
        .and_then(|column| column.height)
        .map_or_else(String::new, |y| {
            let approx = if lod { "≈" } else { "" };
            format!("  Y {approx}{y}")
        });
    let coordinates = format!("X {block_x}{height}  Z {block_z}");
    let biome = column.and_then(|column| column.biome.as_deref());
    let biome_label = biome.map(|biome| localized_biome(host, biome));
    let biome_space = biome_label
        .as_ref()
        .map_or(0., |label| 20. + draw.text_width(label).min(54.));

    let mut right = x + width - 6.;
    if lod {
        right -= draw.text_width("LOD") + 10.;
        draw.text("LOD", [right + 10., text_y], CHUNK_ACCENT, true);
    }
    let icon_y = y + (h - 16.) / 2.;
    dimension_icon_sdk(draw, view.dimension, [x + 6., icon_y]);
    let mut left = x + 26.;
    let text = fit_text_with(&coordinates, (right - left).max(0.), |s| draw.text_width(s));
    draw.text(&text, [left, text_y], INFO_TEXT, true);
    left += draw.text_width(&text) + 12.;

    if view.dimension == Dimension::Overworld
        && let Some(nether) = nether_coordinates(view, [block_x, block_z])
    {
        let w = draw.text_width(&nether);
        if left + 20. + w + 12. + biome_space <= right {
            dimension_icon_sdk(draw, Dimension::Nether, [left, icon_y]);
            draw.text(&nether, [left + 20., text_y], INFO_MUTED, true);
            left += 20. + w + 12.;
        }
    }
    if let (Some(biome), Some(label)) = (biome, biome_label)
        && left + 26. <= right
    {
        biome_icon_sdk(draw, Some(biome), [left, icon_y]);
        let label = fit_text_with(&label, right - left - 20., |s| draw.text_width(s));
        draw.text(&label, [left + 20., text_y], INFO_TEXT, true);
    }
}

fn preview_information(
    host: &dyn ClientHost,
    layer: Layer,
    menu: Menu,
    probe: Option<&PreviewProbe>,
) -> MapInformation {
    let column = probe.and_then(|p| p.column.as_ref());
    let lod = column.and_then(|c| c.lod);
    let source = match (probe, column) {
        (None, _) => tr(
            "Reading cache…",
            "Чтение кэша…",
            "Lecture du cache…",
            "Leyendo la caché…",
            "Cache wird gelesen…",
        ),
        (_, Some(_)) if lod.is_some() => lod_source_label(),
        (_, Some(_)) => cached_chunk_source(),
        _ => missing_layer_source(),
    };
    let displayed = Menu {
        height: column.and_then(|c| c.height),
        height_approximate: lod.is_some(),
        ..menu
    };
    let mut info = MapInformation::new(
        host,
        displayed,
        layer,
        source,
        column.and_then(|c| c.biome.as_deref()),
        lod.is_some(),
    );
    if let Some(key) = lod {
        info.add_lod(host, key, None);
    }
    info
}

fn chunk_information_label() -> &'static str {
    tr(
        "Chunk and region information",
        "Информация о чанке и регионе",
        "Informations sur le chunk et la région",
        "Información del chunk y la región",
        "Chunk- und Regionsinformationen",
    )
}

fn preview_menu_items(menu: Menu) -> Vec<(&'static str, MenuAction)> {
    let mut items = if menu.waypoint.is_some() {
        waypoint_menu(false)
    } else {
        vec![(create_waypoint_label(), MenuAction::Waypoint)]
    };
    items.insert(0, (chunk_information_label(), MenuAction::Information));
    items.push((move_view_label(), MenuAction::MoveView));
    items
}

fn preview_move_button(width: f32) -> [f32; 4] {
    [(width - 154.).max(8.), 36., 146., 18.]
}

fn coordinate_buttons(rect: [f32; 4]) -> ([f32; 4], [f32; 4]) {
    (
        [
            rect[0] + 10.,
            rect[1] + rect[3] - 26.,
            (rect[2] - 29.) / 2.,
            18.,
        ],
        [
            rect[0] + (rect[2] + 9.) / 2.,
            rect[1] + rect[3] - 26.,
            (rect[2] - 29.) / 2.,
            18.,
        ],
    )
}

fn draw_coordinate_panel(draw: &mut dyn DrawContext, text: &str, invalid: bool, mouse: [f32; 2]) {
    let [width, height] = draw.size();
    vanilla_modal_backdrop_sdk(draw);
    let rect = name_form_rect(width, height);
    vanilla_popup_sdk(draw, rect);
    draw.text(
        move_view_label(),
        [rect[0] + 10., rect[1] + 8.],
        0xffffffff,
        true,
    );
    let field = [rect[0] + 10., rect[1] + 30., rect[2] - 20., 18.];
    vanilla_text_field_sdk(draw, field, true);
    draw.text(
        &format!("{text}_"),
        [field[0] + 4., field[1] + 4.],
        0xffffffff,
        true,
    );
    let hint = if invalid {
        tr(
            "Enter valid X Z",
            "Введите допустимые X Z",
            "Saisissez des X Z valides",
            "Introduce X Z válidas",
            "Gültige X Z eingeben",
        )
    } else {
        tr(
            "Enter X and Z, e.g. -120 64",
            "Введите X и Z, например -120 64",
            "Saisissez X et Z, p. ex. -120 64",
            "Introduce X y Z, p. ej. -120 64",
            "X und Z eingeben, z. B. -120 64",
        )
    };
    draw.text(
        &fit_text_with(hint, rect[2] - 20., |s| draw.text_width(s)),
        [rect[0] + 10., rect[1] + 54.],
        if invalid { 0xffff5555 } else { 0xffa0a0a0 },
        true,
    );
    let (apply, cancel) = coordinate_buttons(rect);
    button_sdk(
        draw,
        ButtonIcon::Move,
        apply,
        move_view_label(),
        mouse,
        true,
    );
    button_sdk(
        draw,
        ButtonIcon::Cancel,
        cancel,
        tr("Cancel", "Отмена", "Annuler", "Cancelar", "Abbrechen"),
        mouse,
        true,
    );
}

fn open_preview_coordinates(preview: &mut CachePreview, block: Option<[i32; 2]>) {
    preview.dragging = false;
    preview.menu = None;
    preview.form = Some(PreviewForm::Coordinates {
        text: block.map_or_else(String::new, |[x, z]| format!("{x} {z}")),
        invalid: false,
    });
    runtime::set_text_input(true);
}

fn finish_preview_form(controller: &runtime::Controller, preview: &mut CachePreview, save: bool) {
    let Some(form) = preview.form.take() else {
        return;
    };
    if save {
        match form {
            PreviewForm::Coordinates { text, .. } => {
                let Some([x, z]) = maps::map_coordinates(&text) else {
                    preview.form = Some(PreviewForm::Coordinates {
                        text,
                        invalid: true,
                    });
                    return;
                };
                preview
                    .camera
                    .snap([f64::from(x) + 0.5, f64::from(z) + 0.5]);
            }
            PreviewForm::Waypoint(form) => {
                let changed = if let Some(spot) = form.rename {
                    controller.update_waypoint(
                        &preview.world,
                        spot.dimension,
                        spot.x,
                        spot.z,
                        &form.text,
                        form.color,
                    )
                } else if let Some(at) = form.target {
                    let biome = preview
                        .column_at(at.dimension, [at.x, at.z])
                        .and_then(|column| column.biome.map(|biome| biome.to_string()));
                    controller.add_waypoint(Waypoint {
                        world: preview.world.clone(),
                        dimension: at.dimension,
                        x: at.x,
                        y: at.y,
                        z: at.z,
                        name: form.text,
                        color: form.color,
                        icon: runtime::WaypointIcon::Letter,
                        biome,
                        show_3d: true,
                        temporary: false,
                    })
                } else {
                    false
                };
                refresh_preview_waypoints(preview, controller);
                preview.notice = Some((
                    if changed {
                        tr(
                            "Waypoint saved",
                            "Вейпоинт сохранён",
                            "Repère enregistré",
                            "Marcador guardado",
                            "Wegpunkt gespeichert",
                        )
                    } else {
                        tr(
                            "Waypoint unchanged",
                            "Вейпоинт не изменён",
                            "Repère inchangé",
                            "Marcador sin cambios",
                            "Wegpunkt unverändert",
                        )
                    }
                    .into(),
                    Instant::now(),
                ));
            }
        }
    }
    runtime::set_text_input(false);
}

fn refresh_preview_waypoints(preview: &mut CachePreview, controller: &runtime::Controller) {
    preview.waypoints = controller.waypoints(&preview.world);
    preview.waypoint_labels =
        runtime::waypoint_labels(&preview.waypoints, preview.waypoint_letters);
}

fn preview_form_press(
    controller: &runtime::Controller,
    preview: &mut CachePreview,
    screen: &mod_api::ScreenView<'_>,
) {
    let rect = name_form_rect(screen.rect[2], screen.rect[3]);
    let (save, cancel) = match preview.form.as_mut() {
        Some(PreviewForm::Coordinates { .. }) => coordinate_buttons(rect),
        Some(PreviewForm::Waypoint(form)) => {
            for (index, &color) in runtime::WAYPOINT_COLORS.iter().enumerate() {
                if inside(screen.mouse, color_swatch_at(rect, index)) {
                    form.color = color;
                    return;
                }
            }
            name_form_buttons(rect)
        }
        None => return,
    };
    if inside(screen.mouse, save) {
        finish_preview_form(controller, preview, true);
    } else if inside(screen.mouse, cancel) {
        finish_preview_form(controller, preview, false);
    }
}

fn perform_preview_menu(
    controller: &runtime::Controller,
    preview: &mut CachePreview,
    menu: Menu,
    action: MenuAction,
) {
    preview.menu = None;
    match action {
        MenuAction::Information => {
            preview.info = Some(menu);
            preview.info_scroll = Default::default();
            preview.dragging = false;
        }
        MenuAction::MoveView => open_preview_coordinates(preview, Some(menu.block)),
        MenuAction::Waypoint => {
            let y = preview
                .column_at(menu.dimension, menu.block)
                .and_then(|column| column.height)
                .or(menu.height)
                .or_else(|| {
                    preview
                        .position
                        .filter(|p| p.dimension == menu.dimension)
                        .map(|p| p.block[1])
                })
                .unwrap_or(64);
            let text = localized_format!(
                "Waypoint {}",
                "Вейпоинт {}",
                "Repère {}",
                "Marcador {}",
                "Wegpunkt {}",
                preview.waypoints.len() + 1
            );
            preview.form = Some(PreviewForm::Waypoint(NameForm {
                text,
                color: runtime::WAYPOINT_COLORS
                    [preview.waypoints.len() % runtime::WAYPOINT_COLORS.len()],
                target: Some(Target {
                    dimension: menu.dimension,
                    x: menu.block[0],
                    y,
                    z: menu.block[1],
                }),
                rename: None,
                background: Mode::Caches,
            }));
            runtime::set_text_input(true);
        }
        MenuAction::EditWaypoint => {
            if let Some(waypoint) = preview
                .waypoints
                .iter()
                .find(|w| Some(waypoint_spot(w)) == menu.waypoint)
            {
                preview.form = Some(PreviewForm::Waypoint(waypoint_form(waypoint, Mode::Caches)));
                runtime::set_text_input(true);
            }
        }
        MenuAction::DeleteWaypoint => {
            if let Some(spot) = menu.waypoint {
                controller.remove_waypoint(&preview.world, spot.dimension, spot.x, spot.z);
                refresh_preview_waypoints(preview, controller);
            }
        }
        _ => {}
    }
}

fn cache_frontend_press(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    state: &mut State,
    screen: &mod_api::ScreenView<'_>,
    button: i32,
) {
    let Some(preview) = &mut state.caches.preview else {
        cache_press(controller, state, screen, button);
        return;
    };
    if preview.info.is_some() {
        let rect = information_rect(screen.rect[2], screen.rect[3]);
        if button == 0
            && (!inside(screen.mouse, rect) || inside(screen.mouse, information_close(rect)))
        {
            preview.info = None;
        }
        return;
    }
    if preview.form.is_some() {
        if button == 0 {
            preview_form_press(controller, preview, screen);
        }
        return;
    }
    let [_, _, width, height] = screen.rect;
    if button == 1 {
        preview.dragging = false;
        preview.menu = None;
        if preview.dimensions.is_empty() || over_preview_controls(screen.mouse, width, height) {
            return;
        }
        let rect = rectangle(width, height);
        let view = large_camera_view(
            0,
            preview.dimension,
            preview.layer(),
            &preview.camera,
            rect,
            1.,
        );
        if let Some(waypoint) = waypoint_hit(
            host,
            &preview.waypoints,
            &preview.waypoint_labels,
            &view,
            rect,
            screen.mouse,
        ) {
            preview.menu = Some(waypoint_context(waypoint, screen.mouse));
        } else if let Some(block) = hovered_block(&view, rect, screen.mouse) {
            let column = preview.column_at(view.dimension, block);
            preview.menu = Some(Menu {
                block,
                height: column.as_ref().and_then(|column| column.height),
                height_approximate: column.as_ref().is_some_and(|c| c.lod.is_some()),
                fluid: None,
                dimension: view.dimension,
                at: screen.mouse,
                portal: None,
                waypoint: None,
            });
        }
        return;
    }
    if button != 0 {
        return;
    }
    if let Some(menu) = preview.menu.take() {
        let items = preview_menu_items(menu);
        let subtitle = preview
            .waypoints
            .iter()
            .find(|w| Some(waypoint_spot(w)) == menu.waypoint)
            .map(|w| w.name.as_str());
        let (_, rows) = menu_layout(host, [width, height], menu, subtitle, &items);
        if let Some(((_, action), _)) = items
            .iter()
            .zip(rows)
            .find(|(_, row)| inside(screen.mouse, *row))
        {
            perform_preview_menu(controller, preview, menu, *action);
        }
        return;
    }
    if inside(screen.mouse, preview_layer_button(width)) && preview.layers().len() > 1 {
        preview.layer_index = (preview.layer_index + 1) % preview.layers().len();
        preview.dragging = false;
        return;
    }
    if inside(screen.mouse, preview_move_button(width)) && !preview.dimensions.is_empty() {
        open_preview_coordinates(preview, None);
        return;
    }
    if inside(screen.mouse, tab(screen.rect[2], 0)) {
        state.caches.preview = None;
        return;
    }
    preview.dragging = false;
    for entry in &preview.dimensions {
        if inside(screen.mouse, tab(screen.rect[2], entry.dimension as usize)) {
            if preview.dimension != entry.dimension
                && let Some(&(_, center)) = entry.layers.first()
            {
                preview.dimension = entry.dimension;
                preview.layer_index = 0;
                preview.camera.snap(center);
            }
            return;
        }
    }
    preview.dragging = !over_preview_controls(screen.mouse, screen.rect[2], screen.rect[3]);
}

fn show_cache_manager(controller: &runtime::Controller, state: &mut State) {
    state.set_mode(Mode::Caches);
    state.menu = None;
    state.info = None;
    state.name_form = None;
    state.caches.scrollbar_grab = None;
    state.caches.preview = None;
    state.caches.displayed = None;
    state.caches.confirm = None;
    state.caches.confirm_delete = None;
    runtime::set_text_input(false);
    refresh_cache_catalog(controller);
}
pub(super) fn open_cache_manager(game: &mut Game<'_>) {
    let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
    if game.title.is_some() {
        if game.screen == super::Screen::Options {
            game.settings.save(&Game::options_path());
            game.set_screen(super::Screen::Playing);
            if game.screen != super::Screen::Playing {
                return;
            }
        }
        if game.screen != super::Screen::Playing {
            return;
        }
        if let Some(title) = game.title.as_mut() {
            title.mode = horizon_client::title::Mode::Main;
        }
        game.pad_clear_focus();
        let mut state = state();
        state.caches.title_open = true;
        show_cache_manager(controller, &mut state);
        return;
    }
    if game.native_player().is_none() {
        return;
    }
    if game.screen == super::Screen::Options {
        game.settings.save(&Game::options_path());
        game.screen = super::Screen::Playing;
    }
    if game.mod_screen_open(runtime::MOD_ID) {
        show_cache_manager(controller, &mut state());
    }
}
fn update_cache_ui(game: &Game<'_>, state: &mut State) {
    let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
    let snapshot = controller.caches.snapshot();
    if state.caches.catalog_revision != snapshot.revision {
        state.caches.catalog_revision = snapshot.revision;
        let file = runtime::container::world_path(std::path::Path::new(""), &state.world);
        state.caches.attention = snapshot.entries.iter().any(|e| {
            (e.world.as_ref() == Some(&state.world)
                || file.file_name().is_some_and(|f| f == e.file.as_str()))
                && e.compatibility != runtime::container::Compatibility::Current
        });
    }
    if state.mode != Mode::Caches {
        return;
    }
    if let Some(rx) = &state.caches.operation {
        match rx.try_recv() {
            Ok(result) => {
                state.caches.operation = None;
                state.caches.message = Some(match result {
                    Ok(()) if state.caches.deleting => tr(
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
                state.caches.deleting = false;
                refresh_cache_catalog(controller);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                state.caches.operation = None;
                state.caches.message = Some(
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
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    if state.caches.revision != snapshot.revision {
        state.caches.confirm_delete = None;
        state.caches.revision = snapshot.revision;
        state.caches.confirm = None;
        state.caches.icons.clear();
        if state
            .caches
            .selected
            .as_ref()
            .is_some_and(|name| !snapshot.entries.iter().any(|e| e.file == *name))
        {
            state.caches.selected = None;
        }
    }
    let height = game.gui_size().1;
    let start = state
        .caches
        .scroll
        .offset(snapshot.entries.len().saturating_sub(cache_rows(height)));
    let visible: BTreeSet<_> = snapshot
        .entries
        .iter()
        .skip(start)
        .take(cache_rows(height))
        .map(|e| e.file.as_str())
        .collect();
    state
        .caches
        .icons
        .retain(|file, _| visible.contains(file.as_str()));
    for entry in snapshot.entries.iter().skip(start).take(cache_rows(height)) {
        if let Some(pixels) = &entry.icon {
            state
                .caches
                .icons
                .entry(entry.file.clone())
                .or_insert_with(|| super::minimap_pages::create(64, 64, (**pixels).clone()));
        }
    }
    state.caches.displayed = Some(snapshot);
}
fn draw_cache_background(game: &Game<'_>, batch: &mut HudBatch, state: &mut State) {
    let controller = runtime::initialize(game.native_data_dir(runtime::MOD_ID));
    let snapshot = state
        .caches
        .displayed
        .clone()
        .unwrap_or_else(|| controller.caches.snapshot());
    let [width, height] = [batch.width, batch.height];
    let in_world = game.native_player().is_some();
    horizon_client::ui::menu_background(batch, &game.gui.atlas, 0.0, 0.0, width, height, in_world);
    let list_top = 36.0;
    let list_bottom = (height - 78.0).max(list_top + 48.0);
    horizon_client::ui::list_background(batch, &game.gui.atlas, list_top, list_bottom, in_world);
    horizon_client::ui::separators(batch, &game.gui.atlas, list_top, list_bottom, in_world);
    let rows = cache_rows(height);
    let start = state
        .caches
        .scroll
        .offset(snapshot.entries.len().saturating_sub(rows));
    let mouse = game.cursor();
    for (i, entry) in snapshot.entries.iter().skip(start).take(rows).enumerate() {
        let row = cache_row(batch.width, i);
        {
            let mut draw = super::host::draw::GameDrawContext::new(game, batch);
            vanilla_list_row_sdk(
                &mut draw,
                row,
                state.caches.selected.as_ref() == Some(&entry.file),
                inside(mouse, row),
            );
        }
        if let Some(icon) = state.caches.icons.get(&entry.file) {
            let x = f64::from(row[0] + 6.);
            let y = f64::from(row[1] + 6.);
            super::minimap_pages::paint(
                batch,
                icon,
                &[
                    [x, y, 0., 0.],
                    [x + 32., y, 64., 0.],
                    [x + 32., y + 32., 64., 64.],
                    [x, y + 32., 0., 64.],
                ],
            );
        }
    }
    state.caches.displayed = Some(snapshot);
}

fn draw_cache_catalog(draw: &mut dyn DrawContext, state: &State, mouse: [f32; 2]) {
    let Some(snapshot) = &state.caches.displayed else {
        return;
    };
    let [width, height] = draw.size();
    let title = cache_text(
        draw,
        tr(
            "Map caches",
            "Кеши карт",
            "Caches des cartes",
            "Cachés de mapas",
            "Karten-Caches",
        ),
        (width - 166.).max(1.),
    );
    draw.text(&title, [12., 14.], 0xffffffff, true);
    button_sdk(
        draw,
        ButtonIcon::Refresh,
        [width - 92., 10., 80., 18.],
        tr(
            "Refresh",
            "Обновить",
            "Actualiser",
            "Actualizar",
            "Aktualisieren",
        ),
        mouse,
        !snapshot.loading && state.caches.operation.is_none(),
    );
    let start = state
        .caches
        .scroll
        .offset(snapshot.entries.len().saturating_sub(cache_rows(height)));
    for forwards in [false, true] {
        button_sdk(
            draw,
            if forwards {
                ButtonIcon::Next
            } else {
                ButtonIcon::Previous
            },
            cache_page_button(width, forwards),
            "",
            mouse,
            if forwards {
                start + cache_rows(height) < snapshot.entries.len()
            } else {
                start > 0
            },
        );
    }
    let track = cache_scrollbar(width, height);
    let bar = runtime::ListScrollbar::new(
        track[1],
        track[3],
        cache_rows(height),
        snapshot.entries.len(),
        start,
    );
    vanilla_scrollbar_sdk(draw, track, bar.thumb_top, bar.thumb_height);
    for (i, entry) in snapshot
        .entries
        .iter()
        .skip(start)
        .take(cache_rows(height))
        .enumerate()
    {
        let row = cache_row(width, i);
        if !state.caches.icons.contains_key(&entry.file) {
            let icon_rect = [row[0] + 6., row[1] + 6., 32., 32.];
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
                [row[0] + 18., row[1] + 18.],
                0xffffffff,
                true,
            );
        }
        let title = cache_text(draw, &entry.name, row[2] - 52.);
        draw.text(&title, [row[0] + 44., row[1] + 4.], 0xffffffff, true);
        let detail = cache_text(
            draw,
            &localized_format!(
                "{:.2} MiB · {} · {}",
                "{:.2} МиБ · {} · {}",
                "{:.2} Mio · {} · {}",
                "{:.2} MiB · {} · {}",
                "{:.2} MiB · {} · {}",
                entry.bytes as f64 / 1048576.,
                cache_kind(entry.world.as_deref()),
                entry.file
            ),
            row[2] - 52.,
        );
        draw.text(&detail, [row[0] + 44., row[1] + 17.], 0xffa0a0a0, false);
        let label = cache_text(draw, cache_status(&entry.compatibility), row[2] - 52.);
        draw.text(
            &label,
            [row[0] + 44., row[1] + 30.],
            if entry.compatibility == runtime::container::Compatibility::Current {
                0xff55ff55
            } else {
                0xffffd24a
            },
            false,
        );
    }
    if snapshot.entries.is_empty() {
        draw.text(
            tr(
                "No map cache files",
                "Файлов кеша карт нет",
                "Aucun cache",
                "No hay cachés",
                "Keine Karten-Caches",
            ),
            [12., 46.],
            0xffa0a0a0,
            true,
        );
    }
    let busy = snapshot.loading || state.caches.operation.is_some();
    let selected = snapshot
        .entries
        .iter()
        .find(|e| Some(&e.file) == state.caches.selected.as_ref());
    if let Some(entry) = selected {
        let identity = cache_text(
            draw,
            &format!(
                "{} · {}",
                cache_kind(entry.world.as_deref()),
                entry
                    .world
                    .as_deref()
                    .and_then(|w| w.split_once(':').map(|(_, id)| id))
                    .unwrap_or(&entry.file)
            ),
            width - 24.,
        );
        draw.text(&identity, [12., height - 73.], 0xffa0a0a0, true);
    }
    let can_rebuild = selected.is_some_and(|e| {
        e.world.is_some()
            && matches!(
                e.compatibility,
                runtime::container::Compatibility::Current
                    | runtime::container::Compatibility::RebuildImages
            )
    });
    button_sdk(
        draw,
        ButtonIcon::Refresh,
        cache_footer(width, height, 0),
        if state.caches.confirm.is_some() {
            tr(
                "Confirm rebuild",
                "Подтвердить",
                "Confirmer",
                "Confirmar",
                "Bestätigen",
            )
        } else {
            tr(
                "Rebuild images",
                "Перестроить",
                "Reconstruire",
                "Reconstruir",
                "Neu aufbauen",
            )
        },
        mouse,
        can_rebuild && !busy,
    );
    for (index, label, enabled) in [
        (
            1,
            tr("View", "Просмотр", "Voir", "Ver", "Ansehen"),
            can_rebuild && !busy && selected.is_some_and(|entry| !is_active_cache(state, entry)),
        ),
        (
            2,
            if state.caches.confirm_delete.is_some() {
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
            !busy
                && selected.is_some_and(|entry| {
                    entry.deletion.is_some() && !is_active_cache(state, entry)
                }),
        ),
        (3, tr("Back", "Назад", "Retour", "Atrás", "Zurück"), true),
    ] {
        let rect = cache_footer(width, height, index);
        let label = cache_text(draw, label, rect[2] - 4.);
        button_sdk(
            draw,
            [
                ButtonIcon::Refresh,
                ButtonIcon::View,
                ButtonIcon::Delete,
                ButtonIcon::Back,
            ][index],
            rect,
            &label,
            mouse,
            enabled,
        );
    }
    let diagnostic = snapshot.error.as_deref().map(runtime::localize_message);
    let message = state
        .caches
        .message
        .as_deref()
        .or(diagnostic.as_deref())
        .unwrap_or(if busy {
            tr(
                "Working…",
                "Обработка…",
                "En cours…",
                "Procesando…",
                "Verarbeitung…",
            )
        } else if state.caches.confirm_delete.is_some() {
            tr(
                "Delete the selected terrain cache permanently?",
                "Удалить выбранный кеш карты безвозвратно?",
                "Supprimer définitivement le cache sélectionné ?",
                "¿Eliminar definitivamente la caché seleccionada?",
                "Ausgewählten Karten-Cache endgültig löschen?",
            )
        } else if state.caches.confirm.is_some() {
            tr(
                "Only images are rebuilt; saved terrain is retained",
                "Перестроятся только изображения; исходная карта сохранится",
                "Seules les images changent, le terrain est conservé",
                "Solo se reconstruyen imágenes; se conserva el terreno",
                "Nur Bilder werden neu aufgebaut; Gelände bleibt erhalten",
            )
        } else {
            tr(
                "Wheel / ‹ › to browse. Select a cache to rebuild its images",
                "Колесо / ‹ › — листать. Выберите кеш для перестроения изображений",
                "Molette / ‹ › : parcourir. Sélectionnez un cache à reconstruire",
                "Rueda / ‹ › para navegar. Selecciona una caché para reconstruir imágenes",
                "Mausrad / ‹ › zum Blättern. Cache zum Neuaufbau der Bilder auswählen",
            )
        });
    let message = cache_text(draw, message, width - 24.);
    draw.text(&message, [12., height - 29.], 0xffffd24a, true);
    let count = localized_format!(
        "Caches: {}–{} / {}{}",
        "Кеши: {}–{} / {}{}",
        "Caches : {}–{} / {}{}",
        "Cachés: {}–{} / {}{}",
        "Caches: {}–{} / {}{}",
        if snapshot.entries.is_empty() {
            0
        } else {
            start + 1
        },
        (start + cache_rows(height)).min(snapshot.entries.len()),
        snapshot.entries.len(),
        if snapshot.truncated { "+" } else { "" }
    );
    draw.text(&count, [12., height - 15.], 0xffa0a0a0, true);
}
fn cache_press(
    controller: &runtime::Controller,
    state: &mut State,
    screen: &mod_api::ScreenView<'_>,
    button_id: i32,
) {
    if button_id != 0 {
        return;
    }
    let Some(snapshot) = state.caches.displayed.clone() else {
        return;
    };
    state.caches.scrollbar_grab = None;
    let max = snapshot
        .entries
        .len()
        .saturating_sub(cache_rows(screen.rect[3]));
    for forwards in [false, true] {
        if inside(screen.mouse, cache_page_button(screen.rect[2], forwards)) {
            state
                .caches
                .scroll
                .page(forwards, cache_rows(screen.rect[3]), max);
            return;
        }
    }
    if max > 0
        && inside(
            screen.mouse,
            cache_scrollbar(screen.rect[2], screen.rect[3]),
        )
    {
        let track = cache_scrollbar(screen.rect[2], screen.rect[3]);
        let bar = runtime::ListScrollbar::new(
            track[1],
            track[3],
            cache_rows(screen.rect[3]),
            snapshot.entries.len(),
            state.caches.scroll.offset(max),
        );
        state.caches.scrollbar_grab = Some(
            if screen.mouse[1] >= bar.thumb_top
                && screen.mouse[1] <= bar.thumb_top + bar.thumb_height
            {
                screen.mouse[1] - bar.thumb_top
            } else {
                bar.thumb_height / 2.
            },
        );
        cache_scroll_to(
            state,
            screen.rect[2],
            screen.rect[3],
            screen.mouse[1],
            snapshot.entries.len(),
        );
        return;
    }
    if inside(
        screen.mouse,
        cache_footer(screen.rect[2], screen.rect[3], 3),
    ) {
        close_cache_manager(state);
        return;
    }
    let current = controller.caches.snapshot();
    if snapshot.revision != current.revision || current.loading || state.caches.operation.is_some()
    {
        return;
    }
    if inside(screen.mouse, [screen.rect[2] - 92., 10., 80., 18.]) {
        state.caches.confirm = None;
        state.caches.confirm_delete = None;
        refresh_cache_catalog(controller);
        return;
    }
    for index in [1, 2] {
        if !inside(
            screen.mouse,
            cache_footer(screen.rect[2], screen.rect[3], index),
        ) {
            continue;
        }
        state.caches.confirm = None;
        state.caches.message = None;
        let Some(entry) = snapshot
            .entries
            .iter()
            .find(|entry| Some(&entry.file) == state.caches.selected.as_ref())
            .filter(|entry| !is_active_cache(state, entry))
        else {
            return;
        };
        if index == 1 {
            state.caches.confirm_delete = None;
            if matches!(
                entry.compatibility,
                runtime::container::Compatibility::Current
                    | runtime::container::Compatibility::RebuildImages
            ) {
                match open_preview(controller, entry, state.saved_style.clone()) {
                    Ok(preview) => state.caches.preview = Some(preview),
                    Err(error) => state.caches.message = Some(runtime::localize_message(&error)),
                }
            }
        } else if let Some(selection) = entry.deletion.as_ref() {
            if state.caches.confirm_delete.as_ref() == Some(selection) {
                state.caches.confirm_delete = None;
                match controller
                    .maps
                    .delete_cache(selection.clone(), &state.world)
                {
                    Ok(rx) => {
                        state.caches.operation = Some(rx);
                        state.caches.deleting = true;
                    }
                    Err(error) => state.caches.message = Some(runtime::localize_message(&error)),
                }
            } else {
                state.caches.confirm_delete = Some(selection.clone());
            }
        }
        return;
    }
    if inside(
        screen.mouse,
        cache_footer(screen.rect[2], screen.rect[3], 0),
    ) {
        state.caches.confirm_delete = None;
        if let Some(entry) = snapshot
            .entries
            .iter()
            .find(|e| Some(&e.file) == state.caches.selected.as_ref())
            && matches!(
                entry.compatibility,
                runtime::container::Compatibility::Current
                    | runtime::container::Compatibility::RebuildImages
            )
            && let Some(world) = entry.world.as_deref()
        {
            if state.caches.confirm.as_deref() == Some(&entry.file) {
                state.caches.confirm = None;
                match controller.maps.rebuild_images(world, &entry.file) {
                    Ok(rx) => {
                        state.caches.operation = Some(rx);
                        state.caches.message = None;
                    }
                    Err(error) => state.caches.message = Some(runtime::localize_message(&error)),
                }
            } else {
                state.caches.confirm = Some(entry.file.clone());
                state.caches.message = None;
            }
        }
        return;
    }
    let start = state.caches.scroll.offset(
        snapshot
            .entries
            .len()
            .saturating_sub(cache_rows(screen.rect[3])),
    );
    for (i, entry) in snapshot
        .entries
        .iter()
        .skip(start)
        .take(cache_rows(screen.rect[3]))
        .enumerate()
    {
        if inside(screen.mouse, cache_row(screen.rect[2], i)) {
            state.caches.selected = Some(entry.file.clone());
            state.caches.confirm_delete = None;
            state.caches.confirm = None;
            state.caches.message = None;
            break;
        }
    }
}

// Only the map and its name prompt cover the world. Other screens keep
// Horizon's normal rendering and overlay priorities.
fn map_covers_world(state: &State) -> bool {
    state.mode == Mode::Map
        || (state.mode == Mode::Name
            && state
                .name_form
                .as_ref()
                .is_some_and(|form| form.background == Mode::Map))
}

pub(super) fn covers_world(game: &Game<'_>) -> bool {
    game.map_on(runtime::MOD_ID)
        && game.mod_screen() == Some(runtime::MOD_ID)
        && game.native_player().is_some()
        && map_covers_world(&state())
}

pub(super) fn screen(game: &Game<'_>, batch: &mut HudBatch, screen: &mod_api::ScreenView<'_>) {
    install_sdk_screen_frontend();
    apply_sdk_lifecycle(game);
    if !game.map_on(runtime::MOD_ID) {
        return;
    }
    if game.title.is_some() {
        runtime::set_language(&horizon_client::lang::code());
        let mut state = state();
        if state.caches.title_open {
            update_surface_palette(game, &mut state);
            let style = SavedMapStyle::for_saved_world(game, &state);
            if let Some(slot) = &state.saved_style {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = style;
            } else {
                state.saved_style = Some(Arc::new(Mutex::new(style)));
            }
        }
        if screen.id == "title" {
            if state.caches.title_open {
                update_cache_ui(game, &mut state);
                draw_cache_frontend(game, batch, &mut state);
            }
        } else if state.caches.title_open {
            close_cache_manager(&mut state);
        }
        return;
    }
    if game.mod_screen() != Some(runtime::MOD_ID) {
        return;
    }
    let mut state = state();
    match state.mode {
        Mode::Map => draw_map_screen(game, batch, &state),
        Mode::Waypoints => {}
        Mode::Name => match state.name_form.as_ref().map(|form| form.background) {
            Some(Mode::Map) => draw_map_screen(game, batch, &state),
            Some(Mode::Caches) => draw_cache_background(game, batch, &mut state),
            _ => {}
        },
        Mode::Caches => draw_cache_frontend(game, batch, &mut state),
    }
}

fn draw_sdk_screen(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    draw: &mut dyn DrawContext,
    screen: &mod_api::ScreenView<'_>,
    title: bool,
) {
    let state = state();
    if title && !state.caches.title_open {
        return;
    }
    match state.mode {
        Mode::Waypoints => draw_waypoints_screen(host, draw, controller, &state, screen.mouse),
        Mode::Name => {
            if let Some(form) = &state.name_form {
                if form.background == Mode::Waypoints {
                    draw_waypoints_screen(host, draw, controller, &state, screen.mouse);
                }
                draw_name_panel(draw, form, screen.mouse);
            }
        }
        Mode::Caches => {
            if let Some(preview) = &state.caches.preview {
                draw_preview_controls(host, draw, preview, screen.mouse);
                match &preview.form {
                    Some(PreviewForm::Waypoint(form)) => draw_name_panel(draw, form, screen.mouse),
                    Some(PreviewForm::Coordinates { text, invalid }) => {
                        draw_coordinate_panel(draw, text, *invalid, screen.mouse);
                    }
                    None => {}
                }
            } else {
                draw_cache_catalog(draw, &state, screen.mouse);
            }
        }
        Mode::Map => {}
    }
    if let Some(dialog) = &state.share {
        draw_share(draw, dialog, screen.mouse);
    }
}

pub(super) fn press(
    game: &Game<'_>,
    screen: &mod_api::ScreenView<'_>,
    button: i32,
    canceled: &mut bool,
) {
    if game.mod_screen() != Some(runtime::MOD_ID) || !game.map_on(runtime::MOD_ID) {
        return;
    }
    let mut state = state();
    if state.mode == Mode::Map
        && state.share.is_none()
        && state.info.is_none()
        && !inside(screen.mouse, cache_map_button(screen.rect[2]))
        && !is_map_binding(game, button)
    {
        map_press(game, &mut state, screen, button, canceled);
    }
}

fn is_map_binding(host: &dyn ClientHost, button: i32) -> bool {
    let mouse = match button {
        0 => "key.mouse.left",
        1 => "key.mouse.right",
        2 => "key.mouse.middle",
        _ => return false,
    };
    let binding = host.mod_key(runtime::MOD_ID, runtime::WORLD_MAP_KEY);
    binding
        .as_ref()
        .map_or(runtime::WORLD_MAP_DEFAULT, |(key, _)| key)
        == mouse
}

fn sdk_press(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    screen: &mod_api::ScreenView<'_>,
    title: bool,
    button: i32,
) -> bool {
    let mut state = state();
    if title {
        if !state.caches.title_open {
            return false;
        }
        cache_frontend_press(controller, host, &mut state, screen, button);
        return true;
    }
    if state.share.is_some() {
        share_press(&mut state, screen, button);
        return true;
    }
    if is_map_binding(host, button) {
        state.close = true;
        return true;
    }
    if state.info.is_some() {
        if button == 0 {
            let rect = information_rect(screen.rect[2], screen.rect[3]);
            if !inside(screen.mouse, rect) || inside(screen.mouse, information_close(rect)) {
                state.info = None;
            }
        }
        return true;
    }
    if state.mode == Mode::Map && inside(screen.mouse, cache_map_button(screen.rect[2])) {
        if button == 0 {
            show_cache_manager(controller, &mut state);
        }
        return true;
    }
    let mut handled = false;
    match state.mode {
        Mode::Map => {}
        Mode::Waypoints => {
            waypoint_press(controller, host, &mut state, screen, button, &mut handled)
        }
        Mode::Name => name_press(controller, host, &mut state, screen, button, &mut handled),
        Mode::Caches => {
            cache_frontend_press(controller, host, &mut state, screen, button);
            handled = true;
        }
    }
    handled
}

struct ShareDialog {
    message: String,
    players: Vec<String>,
    scroll: runtime::ListScroll,
}

impl ShareDialog {
    fn panel([width, height]: [f32; 2]) -> [f32; 4] {
        let panel_width = (width - 20.).clamp(1., 350.);
        let panel_height = (height - 16.).clamp(1., 266.);
        [
            (width - panel_width) / 2.,
            (height - panel_height) / 2.,
            panel_width,
            panel_height,
        ]
    }

    fn visible_rows(panel: [f32; 4]) -> usize {
        ((panel[3] - 106.) / 20.).floor().max(0.) as usize
    }

    fn row(panel: [f32; 4], y: f32) -> [f32; 4] {
        [panel[0] + 10., y, (panel[2] - 20.).max(1.), 18.]
    }

    fn all(panel: [f32; 4]) -> [f32; 4] {
        Self::row(panel, panel[1] + 40.)
    }

    fn player(panel: [f32; 4], row: usize) -> [f32; 4] {
        Self::row(panel, panel[1] + 64. + row as f32 * 20.)
    }

    fn cancel(panel: [f32; 4]) -> [f32; 4] {
        Self::row(panel, panel[1] + panel[3] - 25.)
    }

    fn visible_players(&self, panel: [f32; 4]) -> impl Iterator<Item = &String> {
        let rows = Self::visible_rows(panel);
        let offset = self.scroll.offset(self.players.len().saturating_sub(rows));
        self.players.iter().skip(offset).take(rows)
    }
}

fn open_share(host: &dyn ClientHost, state: &mut State, message: String) {
    if state.world.is_empty() {
        return;
    }
    state.dragging = false;
    state.share = Some(ShareDialog {
        message,
        players: sharing::recipients(host),
        scroll: runtime::ListScroll::default(),
    });
    runtime::set_text_input(true);
}

fn share_waypoint(host: &dyn ClientHost, state: &mut State, point: &Waypoint) {
    open_share(
        host,
        state,
        runtime::waypoint_chat::SharedWaypoint::from_waypoint(point).encode(),
    );
}

fn close_share(state: &mut State) {
    state.share = None;
    runtime::set_text_input(false);
}

fn draw_share(draw: &mut dyn DrawContext, dialog: &ShareDialog, mouse: [f32; 2]) {
    vanilla_modal_backdrop_sdk(draw);
    let panel = ShareDialog::panel(draw.size());
    vanilla_popup_sdk(draw, panel);
    let title = tr(
        "Send to…",
        "Кому отправить…",
        "Envoyer à…",
        "Enviar a…",
        "Senden an…",
    );
    draw.text(title, [panel[0] + 10., panel[1] + 9.], 0xffffffff, true);
    let message = fit_text_with(&dialog.message, (panel[2] - 20.).max(1.), |text| {
        draw.text_width(text)
    });
    draw.text(
        &message,
        [panel[0] + 10., panel[1] + 24.],
        INFO_MUTED,
        false,
    );
    button_sdk(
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
    for (row, name) in dialog.visible_players(panel).enumerate() {
        button_sdk(
            draw,
            ButtonIcon::Copy,
            ShareDialog::player(panel, row),
            name,
            mouse,
            true,
        );
    }
    let rows = ShareDialog::visible_rows(panel);
    if rows > 0 && dialog.players.len() > rows {
        let track_height = rows as f32 * 20. - 2.;
        let max = dialog.players.len() - rows;
        let track = runtime::ListScrollbar::new(
            panel[1] + 64.,
            track_height,
            rows,
            dialog.players.len(),
            dialog.scroll.offset(max),
        );
        let x = panel[0] + panel[2] - 8.;
        vanilla_scrollbar_sdk(
            draw,
            [x, panel[1] + 64., 6., track_height],
            track.thumb_top,
            track.thumb_height,
        );
    }
    button_sdk(
        draw,
        ButtonIcon::Cancel,
        ShareDialog::cancel(panel),
        tr("Cancel", "Отмена", "Annuler", "Cancelar", "Abbrechen"),
        mouse,
        true,
    );
}

fn share_press(state: &mut State, screen: &mod_api::ScreenView<'_>, button: i32) {
    if button != 0 {
        return;
    }
    let Some(dialog) = &state.share else { return };
    let panel = ShareDialog::panel([screen.rect[2], screen.rect[3]]);
    if inside(screen.mouse, ShareDialog::cancel(panel)) {
        close_share(state);
        return;
    }
    let recipient = dialog
        .visible_players(panel)
        .enumerate()
        .find_map(|(row, name)| {
            inside(screen.mouse, ShareDialog::player(panel, row)).then_some(name.as_str())
        });
    if recipient.is_some() || inside(screen.mouse, ShareDialog::all(panel)) {
        sharing::queue(&state.world, dialog.message.clone(), recipient);
        close_share(state);
    }
}

fn map_press(
    game: &Game<'_>,
    state: &mut State,
    screen: &mod_api::ScreenView<'_>,
    button: i32,
    canceled: &mut bool,
) {
    if state.menu.is_none() && over_map_controls(screen.mouse, screen.rect[2], screen.rect[3]) {
        if button == 0 {
            for (i, dimension) in Dimension::ALL.into_iter().enumerate() {
                if inside(screen.mouse, tab(screen.rect[2], i)) {
                    runtime::initialize(game.native_data_dir(runtime::MOD_ID))
                        .choose_dimension(true, dimension);
                    break;
                }
            }
        }
        state.menu = None;
        *canceled = true;
        return;
    }
    if button == 1 {
        let menu = menu_target_at(game, state, screen, screen.mouse);
        state.menu = menu;
        *canceled = true;
        return;
    }
    if button != 0 {
        return;
    }
    let width = screen.rect[2];
    state.dragging = false;
    if let Some(menu) = state.menu {
        let Some(player) = game.native_player() else {
            state.menu = None;
            return;
        };
        let subtitle = menu_subtitle(state, menu, &player);
        let target = portal_target(state, menu, player.y.floor() as i32);
        let show_3d = menu
            .waypoint
            .map_or(true, |spot| waypoint_show_3d(state, spot));
        let items = menu_items(game, menu, target, show_3d);
        let (rect, rows) = menu_layout(
            game,
            [screen.rect[2], screen.rect[3]],
            menu,
            subtitle.as_deref(),
            &items,
        );
        if inside(screen.mouse, rect) {
            for ((_, action), row) in items.iter().zip(rows) {
                if inside(screen.mouse, row) {
                    perform_menu(game, state, menu, *action);
                    *canceled = true;
                    return;
                }
            }
            *canceled = true;
            return;
        }
        state.menu = None;
    }
    let portal_click = state
        .frame
        .as_ref()
        .filter(|frame| {
            frame.view.dimension == state.selected
                && frame.view.large
                && frame.view.session == state.session
        })
        .and_then(|frame| {
            hovered_block(&frame.view, rectangle(width, screen.rect[3]), screen.mouse)
        })
        .is_some_and(|block| portal_near(state, state.selected, block).is_some());
    if portal_click {
        let menu = menu_target_at(game, state, screen, screen.mouse);
        state.menu = menu;
        *canceled = true;
        return;
    }
    for (i, dimension) in Dimension::ALL.into_iter().enumerate() {
        if inside(screen.mouse, tab(width, i)) {
            runtime::initialize(game.native_data_dir(runtime::MOD_ID))
                .choose_dimension(true, dimension);
            *canceled = true;
            return;
        }
    }
    if inside(screen.mouse, rectangle(width, screen.rect[3])) {
        state.dragging = true;
        *canceled = true;
    }
}

fn waypoint_context(waypoint: &Waypoint, at: [f32; 2]) -> Menu {
    Menu {
        height_approximate: false,
        block: [waypoint.x, waypoint.z],
        height: Some(waypoint.y),
        fluid: None,
        dimension: waypoint.dimension,
        at,
        portal: None,
        waypoint: Some(waypoint_spot(waypoint)),
    }
}

fn menu_target_at(
    game: &Game<'_>,
    state: &State,
    screen: &mod_api::ScreenView<'_>,
    at: [f32; 2],
) -> Option<Menu> {
    let rect = rectangle(screen.rect[2], screen.rect[3]);
    let frame = state.frame.as_ref().filter(|frame| {
        frame.view.dimension == state.selected
            && frame.view.large
            && frame.view.session == state.session
    })?;
    if let Some(waypoint) = waypoint_at_pointer(game, state, &frame.view, rect, at) {
        return Some(waypoint_context(waypoint, at));
    }
    let block = hovered_block(&frame.view, rect, at)?;
    let portal = portal_near(state, state.selected, block);
    let column = if state.dimension == frame.view.dimension {
        hovered_column(game, frame.view.layer, block)
    } else {
        match frame.view.layer {
            Layer::Below(y) => Some(ColumnInfo {
                height: y,
                fluid: None,
            }),
            Layer::Surface => None,
        }
    };
    let height = if let Some((_, at)) = portal {
        Some(at[1])
    } else {
        column.map(|column| column.height)
    };
    let fluid = if portal.is_some() {
        None
    } else {
        column.and_then(|column| column.fluid)
    };
    let rough = runtime::initialize(game.native_data_dir(runtime::MOD_ID))
        .maps
        .coverage()
        .lod_sample(state.selected, frame.view.layer, block);
    let height_approximate = height.is_none() && rough.is_some();
    let height = height.or_else(|| rough.map(|p| p.height));
    Some(Menu {
        height_approximate,
        block,
        height,
        fluid,
        dimension: state.selected,
        at,
        portal: portal.map(|(kind, _)| kind),
        waypoint: None,
    })
}

fn waypoint_press(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    state: &mut State,
    screen: &mod_api::ScreenView<'_>,
    button: i32,
    canceled: &mut bool,
) {
    if button != 0 {
        return;
    }
    let create = [screen.rect[2] - 260.0, 6.0, 120.0, 18.0];
    let back = [screen.rect[2] - 132.0, 6.0, 120.0, 18.0];
    if inside(screen.mouse, create) {
        let Some([x, y, z]) = host.local_player().and_then(|p| p.entity().position(host)) else {
            return;
        };
        state.name_form = Some(NameForm {
            text: default_waypoint_name(state),
            color: default_waypoint_color(state),
            target: Some(Target {
                dimension: Dimension::from_id(host.dimension()),
                x: x.floor() as i32,
                y: y.floor() as i32,
                z: z.floor() as i32,
            }),
            rename: None,
            background: Mode::Waypoints,
        });
        state.set_mode(Mode::Name);
        runtime::set_text_input(true);
        *canceled = true;
        return;
    }
    if inside(screen.mouse, back) {
        state.set_mode(Mode::Map);
        *canceled = true;
        return;
    }
    for index in 0..state.waypoints.len() {
        if let Some(row) = waypoint_row_at(state, screen.rect[2], screen.rect[3], index)
            && inside(screen.mouse, waypoint_3d_rect(row))
            && let Some(waypoint) = state.waypoints.get(index)
        {
            controller.set_waypoint_3d(
                &state.world,
                waypoint.dimension,
                waypoint.x,
                waypoint.z,
                !waypoint.show_3d,
            );
            *canceled = true;
            return;
        }
    }
    for index in 0..state.waypoints.len() {
        if let Some(row) = waypoint_row_at(state, screen.rect[2], screen.rect[3], index)
            && inside(screen.mouse, row)
        {
            state.waypoint_selected = Some(index);
            *canceled = true;
            return;
        }
    }
    let [rename, delete, show, share] = waypoint_actions(screen.rect[2], screen.rect[3]);
    if inside(screen.mouse, share) {
        if let Some(point) = state
            .waypoint_selected
            .and_then(|index| state.waypoints.get(index))
            .cloned()
        {
            share_waypoint(host, state, &point);
        }
        *canceled = true;
        return;
    }
    if inside(screen.mouse, show) {
        if let Some(dimension) = show_selected_waypoint(state) {
            controller.choose_dimension(true, dimension);
        }
        *canceled = true;
        return;
    }
    if inside(screen.mouse, rename)
        && let Some(index) = state.waypoint_selected
        && let Some(waypoint) = state.waypoints.get(index)
    {
        state.name_form = Some(NameForm {
            text: waypoint.name.clone(),
            color: waypoint.color,
            target: None,
            rename: Some(Spot {
                dimension: waypoint.dimension,
                x: waypoint.x,
                z: waypoint.z,
            }),
            background: Mode::Waypoints,
        });
        state.set_mode(Mode::Name);
        runtime::set_text_input(true);
        *canceled = true;
        return;
    }
    if inside(screen.mouse, delete)
        && let Some(index) = state.waypoint_selected
        && let Some(waypoint) = state.waypoints.get(index).cloned()
    {
        controller.remove_waypoint(&state.world, waypoint.dimension, waypoint.x, waypoint.z);
        state.notice = Some((
            tr(
                "Waypoint deleted",
                "Вейпоинт удалён",
                "Repère supprimé",
                "Marcador eliminado",
                "Wegpunkt gelöscht",
            )
            .into(),
            Instant::now(),
        ));
        state.waypoint_selected = None;
        *canceled = true;
    }
}

fn name_press(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    state: &mut State,
    screen: &mod_api::ScreenView<'_>,
    button: i32,
    canceled: &mut bool,
) {
    if button != 0 {
        return;
    }
    let rect = name_form_rect(screen.rect[2], screen.rect[3]);
    for (index, &color) in runtime::WAYPOINT_COLORS.iter().enumerate() {
        if inside(screen.mouse, color_swatch_at(rect, index)) {
            if let Some(form) = state.name_form.as_mut() {
                form.color = color;
            }
            *canceled = true;
            return;
        }
    }
    let (save, cancel) = name_form_buttons(rect);
    if inside(screen.mouse, save) {
        save_name(host, controller, state);
        *canceled = true;
    } else if inside(screen.mouse, cancel) {
        cancel_name(state);
        *canceled = true;
    }
}

fn save_name(host: &dyn mod_api::ClientHost, controller: &runtime::Controller, state: &mut State) {
    let Some(form) = state.name_form.take() else {
        return;
    };
    if let Some(rename) = form.rename {
        controller.update_waypoint(
            &state.world,
            rename.dimension,
            rename.x,
            rename.z,
            &form.text,
            form.color,
        );
        state.notice = Some((
            tr(
                "Waypoint updated",
                "Вейпоинт обновлён",
                "Repère modifié",
                "Marcador actualizado",
                "Wegpunkt aktualisiert",
            )
            .into(),
            Instant::now(),
        ));
    } else if let Some(target) = form.target {
        let biome = biome_at(host, target.dimension, [target.x, target.y, target.z]);
        let saved = controller.add_waypoint(Waypoint {
            world: state.world.clone(),
            dimension: target.dimension,
            x: target.x,
            y: target.y,
            z: target.z,
            name: Waypoint::clean_name(&form.text),
            color: form.color,
            icon: runtime::WaypointIcon::Letter,
            biome,
            show_3d: true,
            temporary: false,
        });
        state.notice = Some((
            if saved {
                tr(
                    "Waypoint saved",
                    "Вейпоинт сохранён",
                    "Repère enregistré",
                    "Marcador guardado",
                    "Wegpunkt gespeichert",
                )
            } else {
                tr(
                    "Waypoint unchanged: duplicate, limit reached or world unavailable",
                    "Вейпоинт не изменён: дубликат, лимит или мир недоступен",
                    "Repère inchangé : doublon, limite atteinte ou monde indisponible",
                    "Marcador sin cambios: duplicado, límite alcanzado o mundo no disponible",
                    "Wegpunkt unverändert: Duplikat, Grenze erreicht oder Welt nicht verfügbar",
                )
            }
            .into(),
            Instant::now(),
        ));
    }
    state.set_mode(form.background);
    runtime::set_text_input(false);
}

fn cancel_name(state: &mut State) {
    if let Some(form) = state.name_form.take() {
        state.set_mode(form.background);
    }
    runtime::set_text_input(false);
}

fn drag(
    controller: &runtime::Controller,
    screen: &mod_api::ScreenView<'_>,
    title: bool,
    button: i32,
    delta: [f32; 2],
) -> bool {
    let mut state = state();
    if (title && !state.caches.title_open) || button != 0 {
        return false;
    }
    if state.mode == Mode::Caches {
        if let Some(preview) = &mut state.caches.preview {
            if preview.dragging {
                preview.camera.pan(delta.map(f64::from));
            }
            return true;
        }
        if state.caches.scrollbar_grab.is_some() {
            let snapshot = controller.caches.snapshot();
            let [_, _, width, height] = screen.rect;
            cache_scroll_to(
                &mut state,
                width,
                height,
                screen.mouse[1],
                snapshot.entries.len(),
            );
        }
        return true;
    }
    if state.share.is_some() {
        return true;
    }
    if state.info.is_some() {
        return true;
    }
    if state.mode != Mode::Map || !state.dragging {
        return false;
    }
    state.camera.pan([f64::from(delta[0]), f64::from(delta[1])]);
    state.elapsed = 1.0;
    true
}

fn scroll(
    controller: &runtime::Controller,
    host: &dyn ClientHost,
    screen: &mod_api::ScreenView<'_>,
    title: bool,
    scroll: [f64; 2],
) -> bool {
    let mut state = state();
    if title && !state.caches.title_open {
        return false;
    }
    if let Some(dialog) = &mut state.share {
        let panel = ShareDialog::panel([screen.rect[2], screen.rect[3]]);
        let max = dialog
            .players
            .len()
            .saturating_sub(ShareDialog::visible_rows(panel));
        dialog.scroll.scroll(scroll[1], max);
        return true;
    }
    if state.mode == Mode::Caches {
        if let Some(preview) = &mut state.caches.preview {
            if let Some(menu) = preview.info {
                let probe = preview.probe();
                let info = preview_information(
                    host,
                    preview.layer(),
                    menu,
                    probe.as_ref().filter(|p| p.point == menu.block),
                );
                scroll_information(host, screen, info, &mut preview.info_scroll, scroll[1]);
                return true;
            }
            if preview.form.is_some() || preview.menu.is_some() {
                return true;
            }
            let rect = rectangle(screen.rect[2], screen.rect[3]);
            if !over_preview_controls(screen.mouse, screen.rect[2], screen.rect[3]) {
                preview.camera.zoom_at(
                    scroll[1],
                    [
                        f64::from(screen.mouse[0] - rect[0] - rect[2] / 2.),
                        f64::from(screen.mouse[1] - rect[1] - rect[3] / 2.),
                    ],
                );
            }
            return true;
        }
        let snapshot = controller.caches.snapshot();
        let max = snapshot
            .entries
            .len()
            .saturating_sub(cache_rows(screen.rect[3]));
        state.caches.scroll.scroll(scroll[1], max);
        return true;
    }
    if let Some(menu) = state.info {
        let info = live_information(host, controller, &state, menu);
        scroll_information(host, screen, info, &mut state.info_scroll, scroll[1]);
        return true;
    }
    if state.mode == Mode::Waypoints {
        let rows = state
            .waypoints
            .len()
            .saturating_sub(waypoint_visible_rows(screen.rect[3]));
        state.waypoint_scroll.scroll(scroll[1], rows);
        return true;
    }
    if state.mode != Mode::Map {
        return false;
    }
    if over_map_controls(screen.mouse, screen.rect[2], screen.rect[3]) {
        return true;
    }
    let rect = rectangle(screen.rect[2], screen.rect[3]);
    if !inside(screen.mouse, rect) {
        return false;
    }
    let offset = [
        f64::from(screen.mouse[0] - rect[0] - rect[2] / 2.0),
        f64::from(screen.mouse[1] - rect[1] - rect[3] / 2.0),
    ];
    state.camera.zoom_at(scroll[1], offset);
    state.elapsed = 1.0;
    true
}

fn title_cache_screen(game: &Game<'_>) -> bool {
    game.screen == super::Screen::Playing
        && game
            .title
            .as_ref()
            .is_some_and(|title| title.mode.id() == "title")
        && !game.prompt_open()
        && game.map_on(runtime::MOD_ID)
}

pub(super) fn title_cache_open(game: &Game<'_>) -> bool {
    title_cache_screen(game) && state().caches.title_open
}

pub(super) fn cache_pad_event(game: &Game<'_>, event: &winit::event::WindowEvent) -> bool {
    use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
    if !title_cache_screen(game) {
        return false;
    }
    let open = state().caches.title_open;
    let Some(screen) = game.screen_view_now() else {
        return false;
    };
    match event {
        WindowEvent::MouseInput {
            state: pressed,
            button,
            ..
        } => {
            let button = match button {
                MouseButton::Left => 0,
                MouseButton::Right => 1,
                _ => 2,
            };
            let mask = 1 << button;
            if *pressed == ElementState::Released {
                let mut state = state();
                let captured = state.caches.pad_buttons & mask != 0;
                state.caches.pad_buttons &= !mask;
                return captured || open;
            }
            if !open {
                return false;
            }
            state().caches.pad_buttons |= mask;
            sdk_press(
                runtime::initialize(game.native_data_dir(runtime::MOD_ID)),
                game,
                &screen,
                true,
                button,
            )
        }
        WindowEvent::MouseWheel { delta, .. } if open => {
            let amount = match delta {
                MouseScrollDelta::LineDelta(x, y) => [f64::from(*x), f64::from(*y)],
                MouseScrollDelta::PixelDelta(p) => [p.x / 16., p.y / 16.],
            };
            scroll(
                runtime::initialize(game.native_data_dir(runtime::MOD_ID)),
                game,
                &screen,
                true,
                amount,
            );
            true
        }
        _ => false,
    }
}

pub(super) fn cache_pad_targets(game: &Game<'_>) -> Option<Vec<horizon_client::widgets::Target>> {
    use horizon_client::widgets::{Kind, Target};
    if !title_cache_screen(game) {
        return None;
    }
    let state = state();
    let (width, height) = game.gui_size();
    if !state.caches.title_open {
        return None;
    }
    let mut rects = Vec::new();
    if let Some(preview) = &state.caches.preview {
        if preview.info.is_some() {
            rects.push(information_close(information_rect(width, height)));
        } else if let Some(form) = &preview.form {
            let panel = name_form_rect(width, height);
            let (save, cancel) = match form {
                PreviewForm::Waypoint(_) => {
                    rects.extend(
                        (0..runtime::WAYPOINT_COLORS.len()).map(|i| color_swatch_at(panel, i)),
                    );
                    name_form_buttons(panel)
                }
                PreviewForm::Coordinates { .. } => coordinate_buttons(panel),
            };
            rects.extend([save, cancel]);
        } else if let Some(menu) = preview.menu {
            let items = preview_menu_items(menu);
            let subtitle = preview
                .waypoints
                .iter()
                .find(|w| Some(waypoint_spot(w)) == menu.waypoint)
                .map(|w| w.name.as_str());
            rects = menu_layout(game, [width, height], menu, subtitle, &items).1;
        } else {
            rects.push(tab(width, 0));
            rects.extend(
                preview
                    .dimensions
                    .iter()
                    .map(|entry| tab(width, entry.dimension as usize)),
            );
            if preview.layers().len() > 1 {
                rects.push(preview_layer_button(width));
            }
            if !preview.dimensions.is_empty() {
                rects.push(preview_move_button(width));
            }
        }
    } else {
        let catalog = state.caches.displayed.as_ref()?;
        let rows = cache_rows(height);
        let start = state
            .caches
            .scroll
            .offset(catalog.entries.len().saturating_sub(rows));
        rects.extend(
            (0..rows.min(catalog.entries.len().saturating_sub(start))).map(|i| cache_row(width, i)),
        );
        if start > 0 {
            rects.push(cache_page_button(width, false));
        }
        if start + rows < catalog.entries.len() {
            rects.push(cache_page_button(width, true));
        }
        if !catalog.loading && state.caches.operation.is_none() {
            rects.push([width - 92., 10., 80., 18.]);
            if let Some(entry) = catalog
                .entries
                .iter()
                .find(|entry| Some(&entry.file) == state.caches.selected.as_ref())
            {
                let can_read = entry.world.is_some()
                    && matches!(
                        entry.compatibility,
                        runtime::container::Compatibility::Current
                            | runtime::container::Compatibility::RebuildImages
                    );
                if can_read {
                    rects.extend([
                        cache_footer(width, height, 0),
                        cache_footer(width, height, 1),
                    ]);
                }
                if entry.deletion.is_some() {
                    rects.push(cache_footer(width, height, 2));
                }
            }
        }
        rects.push(cache_footer(width, height, 3));
    }
    Some(
        rects
            .into_iter()
            .map(|rect| Target {
                rect,
                kind: Kind::Button,
            })
            .collect(),
    )
}

pub(super) fn cache_pad_back(game: &Game<'_>) -> bool {
    if !title_cache_screen(game) || !state().caches.title_open {
        return false;
    }
    let Some(screen) = game.screen_view_now() else {
        return false;
    };
    screen_key(
        runtime::initialize(game.native_data_dir(runtime::MOD_ID)),
        game,
        &screen,
        true,
        "key.keyboard.escape",
    )
}

fn screen_key(
    controller: &runtime::Controller,
    host: &dyn mod_api::ClientHost,
    screen: &mod_api::ScreenView<'_>,
    title: bool,
    key: &str,
) -> bool {
    let mut state = state();
    if title && !state.caches.title_open {
        return false;
    }
    if let Some(dialog) = &mut state.share {
        if key == "key.keyboard.escape" {
            close_share(&mut state);
        } else {
            let panel = ShareDialog::panel([screen.rect[2], screen.rect[3]]);
            let rows = ShareDialog::visible_rows(panel);
            let max = dialog.players.len().saturating_sub(rows);
            match key {
                "key.keyboard.up" => dialog.scroll.page(false, 1, max),
                "key.keyboard.down" => dialog.scroll.page(true, 1, max),
                "key.keyboard.page.up" => dialog.scroll.page(false, rows, max),
                "key.keyboard.page.down" => dialog.scroll.page(true, rows, max),
                _ => {}
            }
        }
        return true;
    }
    if state.mode == Mode::Caches {
        if let Some(preview) = state.caches.preview.as_mut() {
            if preview.info.is_some() {
                if key == "key.keyboard.escape" {
                    preview.info = None;
                }
            } else if preview.form.is_some() {
                match key {
                    "key.keyboard.escape" => finish_preview_form(controller, preview, false),
                    "key.keyboard.enter" | "key.keyboard.keypad.enter" => {
                        finish_preview_form(controller, preview, true)
                    }
                    "key.keyboard.backspace" => match preview.form.as_mut() {
                        Some(PreviewForm::Waypoint(form)) => {
                            form.text.pop();
                        }
                        Some(PreviewForm::Coordinates { text, invalid }) => {
                            text.pop();
                            *invalid = false;
                        }
                        None => {}
                    },
                    _ => {}
                }
            } else if key == "key.keyboard.escape" && preview.menu.take().is_none() {
                state.caches.preview = None;
            }
            return true;
        }
        let snapshot = controller.caches.snapshot();
        let rows = cache_rows(screen.rect[3]);
        let max = snapshot.entries.len().saturating_sub(rows);
        match key {
            "key.keyboard.up" => state.caches.scroll.page(false, 1, max),
            "key.keyboard.down" => state.caches.scroll.page(true, 1, max),
            "key.keyboard.page.up" => state.caches.scroll.page(false, rows, max),
            "key.keyboard.page.down" => state.caches.scroll.page(true, rows, max),
            "key.keyboard.home" => state.caches.scroll.jump(0, max),
            "key.keyboard.end" => state.caches.scroll.jump(max, max),
            "key.keyboard.escape" => {
                if state.caches.confirm_delete.take().is_none()
                    && state.caches.confirm.take().is_none()
                {
                    close_cache_manager(&mut state);
                }
            }
            _ => {}
        }
        return true;
    }
    if state.info.is_some() {
        if key == "key.keyboard.escape" {
            state.info = None;
        }
        return true;
    }
    if state.mode == Mode::Name {
        match key {
            "key.keyboard.escape" => cancel_name(&mut state),
            "key.keyboard.backspace" => {
                if let Some(form) = state.name_form.as_mut() {
                    form.text.pop();
                }
            }
            "key.keyboard.enter" | "key.keyboard.keypad.enter" => {
                save_name(host, controller, &mut state);
            }
            _ => {}
        }
        return true;
    }
    if key == "key.keyboard.escape" {
        runtime::set_text_input(false);
        state.close = true;
        return true;
    }
    false
}

fn screen_char(title: bool, c: char) -> bool {
    let mut state = state();
    if title && !state.caches.title_open {
        return false;
    }
    if state.share.is_some() {
        return true;
    }
    if let Some(form) = state.caches.preview.as_mut().and_then(|p| p.form.as_mut()) {
        match form {
            PreviewForm::Waypoint(form) if !c.is_control() && form.text.chars().count() < 32 => {
                form.text.push(c)
            }
            PreviewForm::Coordinates { text, invalid }
                if text.len() < 32
                    && (c.is_ascii_digit() || matches!(c, ' ' | ',' | '-' | '+')) =>
            {
                text.push(c);
                *invalid = false;
            }
            _ => {}
        }
        return true;
    }
    if state.mode != Mode::Name {
        return false;
    }
    if c.is_control() {
        return false;
    }
    if let Some(form) = state.name_form.as_mut()
        && form.text.chars().count() < 32
    {
        form.text.push(c);
    }
    true
}

pub(super) fn disconnect(game: &Game<'_>) {
    if !game.native_window() {
        return;
    }
    runtime::set_text_input(false);
    let mut s = state();
    let next = s.session + 1;
    *s = State {
        session: next,
        palette: std::mem::take(&mut s.palette),
        ..State::default()
    };
    runtime::set_waypoint_background_transparent(false);
    runtime::initialize(game.native_data_dir(runtime::MOD_ID))
        .maps
        .reset(next);
}

pub(super) fn atlas_invalidated() {
    state().frame = None;
    state().page_images.clear();
}
