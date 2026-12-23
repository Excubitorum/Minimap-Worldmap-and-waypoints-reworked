// SPDX-License-Identifier: GPL-3.0-only
//! Pure public-SDK terrain and distant-LOD sampler feeding `runtime::maps::Service`.
//!
//! Reads loaded chunks directly from Horizon's in-memory client world via
//! `client_surface_columns` / `level_chunk_deltas` and distant terrain via
//! `client_lod_columns` / `client_far_surface`, decoding winning resource-pack
//! block PNGs through `block_sprites` + `resource(ClientResources, ...)` and
//! live biome tints through `block_tint_color`.
use crate::{
    local_chunks::{LocalChunkLoader, PaletteEntry},
    palette,
    runtime::{
        Dimension,
        maps::{
            Layer, LodKey, MapBlock, Portal, Service as MapService, Tile, View, flat_cover,
            hidden_ground_cover, is_aquatic_plant, lod_snow_color, lod_water_color,
            sample_with_biomes,
        },
    },
};
use mod_api::{
    BlockSprites, BlockState, ChunkDeltaCursor, ClientHost, Direction, FaceSprite, Heightmap,
    HostBlockStates, LevelRef, LodTileFootprint, PackType, SurfaceColumn, TerrainColumn,
    TintSource,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_CHUNKS_PER_FRAME_HUD: usize = 32;
const MAX_CHUNKS_PER_FRAME_MAP: usize = 128;
const CHUNK_BATCH_SIZE: usize = 16;
const MAX_LOD_TILES_PER_POLL: usize = 16;
const MAX_LOD_REQUESTS: usize = 128;
const MAX_LOD_CANDIDATES_PER_LEVEL: usize = 24;
const MAX_PNG_DECODES_PER_FRAME: usize = 32;
const FRAME_SAMPLING_BUDGET_HUD: Duration = Duration::from_millis(3);
const FRAME_SAMPLING_BUDGET_MAP: Duration = Duration::from_millis(6);
const LOD_POLL_INTERVAL: Duration = Duration::from_millis(80);
const LOD_MISS_COOLDOWN: Duration = Duration::from_secs(2);
const EVICT_CHECK_INTERVAL: Duration = Duration::from_millis(1500);
const DEFAULT_WATER_COLOR: u32 = 0x3f76e4;

/// Vanilla `MapColor` base RGB table indexed by `BlockState.getMapColor()` ID (`0..=61`).
const VANILLA_MAP_COLORS: [u32; 62] = [
    0x000000, 0x7fb238, 0xf7e9a3, 0xc7c7c7, 0xff0000, 0xa0a0ff, 0xa7a7a7, 0x007c00, 0xffffff,
    0xa4a8b8, 0x976d4d, 0x707070, 0x4040ff, 0x8f7748, 0xfffcf5, 0xd87f33, 0xb24cd8, 0x6699d8,
    0xe5e533, 0x7fcc19, 0xf27fa5, 0x4c4c4c, 0x999999, 0x4c7f99, 0x7f3fb2, 0x334cb2, 0x664c33,
    0x667f33, 0x993333, 0x191919, 0xfaee4d, 0x5cdbd5, 0x4a80ff, 0x00d93a, 0x815631, 0x700200,
    0xd1b1a1, 0x9f5224, 0x95576c, 0x706c8a, 0xba8524, 0x677535, 0xa04d4e, 0x392923, 0x876b62,
    0x575c5c, 0x7a4958, 0x4c3e5c, 0x4c3223, 0x4c522a, 0x8e3c2e, 0x251610, 0xbd3031, 0x943f61,
    0x5c191d, 0x167e86, 0x3a8e8c, 0x562c3e, 0x14b485, 0x646464, 0xd8af93, 0x7fa796,
];

const CURATED_PALETTE_BLOCKS: &[&str] = &[
    "minecraft:stone",
    "minecraft:granite",
    "minecraft:diorite",
    "minecraft:andesite",
    "minecraft:deepslate",
    "minecraft:tuff",
    "minecraft:calcite",
    "minecraft:dripstone_block",
    "minecraft:cobblestone",
    "minecraft:cobbled_deepslate",
    "minecraft:mossy_cobblestone",
    "minecraft:grass_block",
    "minecraft:dirt",
    "minecraft:coarse_dirt",
    "minecraft:rooted_dirt",
    "minecraft:dirt_path",
    "minecraft:farmland",
    "minecraft:podzol",
    "minecraft:mycelium",
    "minecraft:mud",
    "minecraft:packed_mud",
    "minecraft:mud_bricks",
    "minecraft:moss_block",
    "minecraft:pale_moss_block",
    "minecraft:sand",
    "minecraft:red_sand",
    "minecraft:sandstone",
    "minecraft:red_sandstone",
    "minecraft:gravel",
    "minecraft:clay",
    "minecraft:terracotta",
    "minecraft:white_terracotta",
    "minecraft:orange_terracotta",
    "minecraft:yellow_terracotta",
    "minecraft:light_gray_terracotta",
    "minecraft:brown_terracotta",
    "minecraft:red_terracotta",
    "minecraft:water",
    "minecraft:lava",
    "minecraft:ice",
    "minecraft:packed_ice",
    "minecraft:blue_ice",
    "minecraft:snow",
    "minecraft:snow_block",
    "minecraft:powder_snow",
    "minecraft:oak_leaves",
    "minecraft:spruce_leaves",
    "minecraft:birch_leaves",
    "minecraft:jungle_leaves",
    "minecraft:acacia_leaves",
    "minecraft:dark_oak_leaves",
    "minecraft:mangrove_leaves",
    "minecraft:cherry_leaves",
    "minecraft:azalea_leaves",
    "minecraft:flowering_azalea_leaves",
    "minecraft:pale_oak_leaves",
    "minecraft:oak_log",
    "minecraft:spruce_log",
    "minecraft:birch_log",
    "minecraft:jungle_log",
    "minecraft:acacia_log",
    "minecraft:dark_oak_log",
    "minecraft:mangrove_log",
    "minecraft:cherry_log",
    "minecraft:pale_oak_log",
    "minecraft:oak_planks",
    "minecraft:spruce_planks",
    "minecraft:birch_planks",
    "minecraft:dark_oak_planks",
    "minecraft:netherrack",
    "minecraft:soul_sand",
    "minecraft:soul_soil",
    "minecraft:basalt",
    "minecraft:smooth_basalt",
    "minecraft:blackstone",
    "minecraft:crimson_nylium",
    "minecraft:warped_nylium",
    "minecraft:nether_wart_block",
    "minecraft:warped_wart_block",
    "minecraft:crimson_stem",
    "minecraft:warped_stem",
    "minecraft:nether_bricks",
    "minecraft:glowstone",
    "minecraft:shroomlight",
    "minecraft:magma_block",
    "minecraft:end_stone",
    "minecraft:end_stone_bricks",
    "minecraft:purpur_block",
    "minecraft:obsidian",
    "minecraft:crying_obsidian",
    "minecraft:bedrock",
    "minecraft:amethyst_block",
    "minecraft:sculk",
    "minecraft:prismarine",
    "minecraft:dark_prismarine",
    "minecraft:sponge",
    "minecraft:wet_sponge",
    "minecraft:cactus",
    "minecraft:sugar_cane",
    "minecraft:pumpkin",
    "minecraft:melon",
    "minecraft:hay_block",
    "minecraft:bamboo_block",
    "minecraft:mangrove_roots",
    "minecraft:muddy_mangrove_roots",
    "minecraft:copper_block",
    "minecraft:coal_ore",
    "minecraft:iron_ore",
    "minecraft:gold_ore",
    "minecraft:diamond_ore",
    "minecraft:emerald_ore",
    "minecraft:lapis_ore",
    "minecraft:redstone_ore",
    "minecraft:nether_quartz_ore",
    "minecraft:nether_gold_ore",
    "minecraft:lily_pad",
    "minecraft:vine",
    "minecraft:leaf_litter",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TintKind {
    None,
    Grass,
    Foliage,
    DryFoliage,
    Water,
    Fixed(u32),
}

/// Cached block metadata resolved strictly through the public SDK.
#[derive(Clone)]
struct BlockInfo {
    name: String,
    rgb: u32,
    alpha: u8,
    water: bool,
    air: bool,
    hidden: bool,
    aquatic: bool,
    portal: Option<Portal>,
    tint_source: Option<TintSource>,
    tint_index: i32,
}

impl BlockInfo {
    fn air() -> Self {
        Self {
            name: "minecraft:air".to_owned(),
            rgb: 0,
            alpha: 0,
            water: false,
            air: true,
            hidden: false,
            aquatic: false,
            portal: None,
            tint_source: None,
            tint_index: -1,
        }
    }

    fn tint_kind(&self) -> TintKind {
        if self.water {
            return TintKind::Water;
        }
        match self.tint_source {
            Some(TintSource::Grass) => TintKind::Grass,
            Some(TintSource::Foliage) => TintKind::Foliage,
            Some(TintSource::DryFoliage) => TintKind::DryFoliage,
            Some(TintSource::Water) => TintKind::Water,
            Some(TintSource::Fixed(rgb)) if valid_tint(rgb) => TintKind::Fixed(rgb & 0x00ff_ffff),
            _ => infer_tint_from_name(&self.name, self.rgb),
        }
    }
    fn to_palette_entry(&self) -> PaletteEntry {
        PaletteEntry {
            rgb: self.rgb,
            alpha: self.alpha,
            water: self.water,
            air: self.air,
            hidden: self.hidden,
            aquatic: self.aquatic,
            portal: self.portal,
            tint: self.tint_kind(),
            flat: flat_cover(&self.name),
        }
    }
}

fn valid_tint(rgb: u32) -> bool {
    let c = rgb & 0x00ff_ffff;
    c != 0 && c != 0x00ff_ffff
}

fn is_grayscale(rgb: u32) -> bool {
    let r = (rgb >> 16) & 255;
    let g = (rgb >> 8) & 255;
    let b = rgb & 255;
    r.abs_diff(g) <= 4 && g.abs_diff(b) <= 4 && r.abs_diff(b) <= 4
}

pub(crate) fn multiply_rgb(base: u32, tint: u32) -> u32 {
    let ch = |shift: u32| ((base >> shift) & 255) * ((tint >> shift) & 255) / 255;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub(crate) fn is_air_name(name: &str) -> bool {
    matches!(
        name,
        "minecraft:air"
            | "minecraft:cave_air"
            | "minecraft:void_air"
            | "minecraft:barrier"
            | "minecraft:light"
            | "minecraft:structure_void"
            | "minecraft:moving_piston"
    )
}

pub(crate) fn portal_kind(name: &str) -> Option<Portal> {
    match name {
        "minecraft:nether_portal" => Some(Portal::Nether),
        "minecraft:end_portal" => Some(Portal::End),
        "minecraft:end_gateway" => Some(Portal::Gateway),
        _ => None,
    }
}

pub(crate) fn infer_tint_from_name(name: &str, rgb: u32) -> TintKind {
    let short = name.strip_prefix("minecraft:").unwrap_or(name);
    match short {
        "water" | "bubble_column" => TintKind::Water,
        "grass_block" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "sugar_cane"
        | "bush" => TintKind::Grass,
        "spruce_leaves" => TintKind::Fixed(0x61_9961),
        "birch_leaves" => TintKind::Fixed(0x80_a755),
        "cherry_leaves" | "azalea_leaves" | "flowering_azalea_leaves" | "pale_oak_leaves" => {
            TintKind::None
        }
        "oak_leaves" | "jungle_leaves" | "acacia_leaves" | "dark_oak_leaves"
        | "mangrove_leaves" | "vine" => TintKind::Foliage,
        "lily_pad" => TintKind::Fixed(0x20_8030),
        "leaf_litter" => TintKind::DryFoliage,
        s if s.ends_with("_leaves") && (name.starts_with("minecraft:") || is_grayscale(rgb)) => {
            TintKind::Foliage
        }
        _ => TintKind::None,
    }
}

pub(crate) fn default_biome_tint(kind: TintKind, biome: &str) -> u32 {
    let b = biome.strip_prefix("minecraft:").unwrap_or(biome);
    match kind {
        TintKind::None => 0xffffff,
        TintKind::Fixed(rgb) => rgb,
        TintKind::DryFoliage => match b {
            "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" | "badlands"
            | "eroded_badlands" | "wooded_badlands" => 0x9e814d,
            "jungle" | "sparse_jungle" | "bamboo_jungle" => 0x627337,
            "swamp" | "mangrove_swamp" => 0x6a7039,
            "snowy_plains" | "snowy_taiga" | "snowy_slopes" | "frozen_peaks" | "jagged_peaks"
            | "grove" | "ice_spikes" => 0x6e6a55,
            _ => 0x7b5334,
        },
        TintKind::Water => match b {
            "warm_ocean" => 0x43d5ee,
            "lukewarm_ocean" | "deep_lukewarm_ocean" => 0x45adf2,
            "cold_ocean" | "deep_cold_ocean" => 0x3d57d6,
            "frozen_ocean" | "deep_frozen_ocean" | "frozen_river" => 0x3938c9,
            "swamp" => 0x617b64,
            "mangrove_swamp" => 0x3a7a6a,
            "meadow" => 0x0e4ecf,
            _ => DEFAULT_WATER_COLOR,
        },
        TintKind::Grass => match b {
            "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" | "badlands"
            | "eroded_badlands" | "wooded_badlands" => 0xbfb755,
            "jungle" | "sparse_jungle" | "bamboo_jungle" => 0x59c93c,
            "swamp" | "mangrove_swamp" => 0x6a7039,
            "dark_forest" | "pale_garden" => 0x507a32,
            "taiga" | "old_growth_pine_taiga" | "old_growth_spruce_taiga" => 0x86b783,
            "snowy_plains" | "snowy_taiga" | "snowy_slopes" | "frozen_peaks" | "jagged_peaks"
            | "grove" | "ice_spikes" => 0x80b497,
            "cherry_grove" => 0xb6db61,
            "meadow" => 0x83bb6d,
            "forest" | "flower_forest" | "birch_forest" | "old_growth_birch_forest" => 0x79c05a,
            _ => 0x91bd59,
        },
        TintKind::Foliage => match b {
            "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" | "badlands"
            | "eroded_badlands" | "wooded_badlands" => 0xaea42a,
            "jungle" | "sparse_jungle" | "bamboo_jungle" => 0x30bb0b,
            "swamp" | "mangrove_swamp" => 0x6a7039,
            "taiga" | "old_growth_pine_taiga" | "old_growth_spruce_taiga" => 0x68a464,
            "snowy_plains" | "snowy_taiga" | "snowy_slopes" | "frozen_peaks" | "jagged_peaks"
            | "grove" | "ice_spikes" => 0x60a17b,
            "cherry_grove" => 0xb6db61,
            "meadow" => 0x63a948,
            _ => 0x59ae30,
        },
    }
}

fn select_top_face(sprites: &BlockSprites) -> Option<&FaceSprite> {
    sprites.sides[Direction::Up as usize]
        .iter()
        .min_by(|a, b| {
            a.inset.total_cmp(&b.inset).then_with(|| {
                let a_tinted = a.tint.is_some() || a.tint_index >= 0;
                let b_tinted = b.tint.is_some() || b.tint_index >= 0;
                b_tinted.cmp(&a_tinted)
            })
        })
        .or_else(|| sprites.sides.iter().find_map(|side| side.first()))
}

fn intern_biome(cache: &mut Vec<Arc<str>>, name: &str) -> Arc<str> {
    if let Some(existing) = cache.iter().find(|entry| entry.as_ref() == name) {
        return Arc::clone(existing);
    }
    let arc: Arc<str> = Arc::from(name);
    cache.push(Arc::clone(&arc));
    arc
}

pub struct Sampler {
    cursor: Option<ChunkDeltaCursor>,
    loaded: BTreeSet<[i32; 2]>,
    pending_chunks: Vec<[i32; 2]>,
    queued_chunks: BTreeSet<[i32; 2]>,
    sampled_chunks: BTreeSet<(Dimension, Layer, [i32; 2])>,
    submitted_lod: BTreeMap<(Dimension, LodKey), u64>,
    lod_miss_until: BTreeMap<(Dimension, LodKey), Instant>,
    last_lod_poll: Instant,
    last_evict_check: Instant,
    /// Fast O(1) lookup by `BlockState` (`Copy + Eq + Hash`).
    state_cache: HashMap<BlockState, BlockInfo>,
    /// Block-name palette shared with distant LOD resolution.
    name_palette: HashMap<String, BlockInfo>,
    /// Resource-pack texture color cache keyed by `(texture_path, cutout)`.
    texture_cache: HashMap<(String, bool), u32>,
    /// Per-`(BlockState, biome)` live tint cache so `block_tint_color` runs once per biome.
    tint_cache: HashMap<(BlockState, String), u32>,
    /// Live pack-aware biome tint colors learned from `block_tint_color` (reused for LOD).
    biome_tints: HashMap<(TintKind, String), u32>,
    world_border: Option<[f64; 4]>,
    last_dimension: Dimension,
    last_session: u64,
    palette_version: Option<u64>,
    palette_warmed: bool,
    png_decodes_this_frame: usize,
    local_chunks: LocalChunkLoader,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SamplerStats {
    pub loaded_chunks: usize,
    pub pending_chunks: usize,
    pub submitted_lod: usize,
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            cursor: None,
            loaded: BTreeSet::new(),
            pending_chunks: Vec::new(),
            queued_chunks: BTreeSet::new(),
            sampled_chunks: BTreeSet::new(),
            submitted_lod: BTreeMap::new(),
            lod_miss_until: BTreeMap::new(),
            last_lod_poll: Instant::now() - LOD_POLL_INTERVAL,
            last_evict_check: Instant::now() - EVICT_CHECK_INTERVAL,
            state_cache: HashMap::with_capacity(512),
            name_palette: HashMap::with_capacity(256),
            texture_cache: HashMap::with_capacity(512),
            tint_cache: HashMap::with_capacity(512),
            biome_tints: HashMap::with_capacity(128),
            world_border: None,
            last_dimension: Dimension::Player,
            last_session: 0,
            palette_version: None,
            palette_warmed: false,
            png_decodes_this_frame: 0,
            local_chunks: LocalChunkLoader::new(),
        }
    }

    pub fn world_border(&self) -> Option<[f64; 4]> {
        self.world_border
    }

    pub fn is_chunk_loading(&self, dimension: Dimension, layer: Layer, chunk: [i32; 2]) -> bool {
        self.queued_chunks.contains(&chunk)
            || self.local_chunks.is_chunk_loading(dimension, layer, chunk)
    }

    pub fn stats(&self) -> SamplerStats {
        SamplerStats {
            loaded_chunks: self.loaded.len(),
            pending_chunks: self.pending_chunks.len() + self.local_chunks.pending_count(),
            submitted_lod: self.submitted_lod.len(),
        }
    }

    pub fn reset(&mut self) {
        self.cursor = None;
        self.loaded.clear();
        self.pending_chunks.clear();
        self.queued_chunks.clear();
        self.sampled_chunks.clear();
        self.submitted_lod.clear();
        self.lod_miss_until.clear();
        self.world_border = None;
        self.local_chunks.reset();
    }

    pub fn clear_palette(&mut self) {
        self.state_cache.clear();
        self.name_palette.clear();
        self.texture_cache.clear();
        self.tint_cache.clear();
        self.biome_tints.clear();
        self.sampled_chunks.clear();
        self.submitted_lod.clear();
        self.lod_miss_until.clear();
        self.palette_version = None;
        self.palette_warmed = false;
        self.local_chunks
            .palette()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Re-queue a specific chunk after a remote chunk-load notification.
    pub fn mark_chunk_dirty(&mut self, chunk: [i32; 2]) {
        self.loaded.insert(chunk);
        self.sampled_chunks
            .retain(|(_, _, c)| c[0] != chunk[0] || c[1] != chunk[1]);
        if self.queued_chunks.insert(chunk) {
            self.pending_chunks.push(chunk);
        }
    }

    /// Warm curated terrain & foliage blocks once per resource-pack version by resolving
    /// faces through `block_sprites` and reading winning PNGs via `resource(ClientResources, ...)`.
    fn warm_palette(&mut self, host: &dyn ClientHost) {
        if self.palette_warmed {
            return;
        }
        let mut resolved: Vec<(&'static str, BlockState)> =
            Vec::with_capacity(CURATED_PALETTE_BLOCKS.len());
        let mut states: Vec<BlockState> = Vec::with_capacity(CURATED_PALETTE_BLOCKS.len());
        for &name in CURATED_PALETTE_BLOCKS {
            if let Some(state) = host.block_state_id(name) {
                resolved.push((name, state));
                states.push(state);
            }
        }
        let block_sprites = host.block_sprites(&states);
        let mut palette_updates = Vec::with_capacity(resolved.len());
        for ((name, state), maybe_sprites) in resolved.into_iter().zip(block_sprites) {
            let air = is_air_name(name);
            let portal = portal_kind(name);
            let water = matches!(name, "minecraft:water" | "minecraft:bubble_column");
            let hidden = hidden_ground_cover(name, &[]);
            let aquatic = is_aquatic_plant(name);
            let alpha = translucent_alpha(name);
            let mut tint_source = None;
            let mut tint_index = -1;
            let mut rgb = fallback_block_color(name)
                .or_else(|| map_color_fallback(host, state))
                .unwrap_or(0x7a7a7a);

            if let Some(sprites) = maybe_sprites
                && let Some(face) = select_top_face(&sprites)
            {
                tint_source = face.tint;
                tint_index = face.tint_index;
                if let Some(color) = self.decode_texture_color_unbounded(
                    host,
                    &face.texture,
                    face.sprite.animated,
                    face.sprite.cutout,
                ) {
                    rgb = color;
                } else if let Ok(batch) = host.sprite_pixels(&[face.sprite])
                    && let Some(Some(rgba)) = batch.into_iter().next()
                    && let Some(color) = average_rgba_srgb(&rgba, face.sprite.cutout)
                {
                    rgb = color;
                    self.texture_cache
                        .insert((face.texture.clone(), face.sprite.cutout), color);
                }
            }
            let info = BlockInfo {
                name: name.to_owned(),
                rgb,
                alpha,
                water,
                air,
                hidden,
                aquatic,
                portal,
                tint_source,
                tint_index,
            };
            palette_updates.push((name.to_owned(), info.to_palette_entry()));
            self.name_palette.insert(name.to_owned(), info.clone());
            self.state_cache.insert(state, info);
        }
        if !palette_updates.is_empty() {
            let mut shared = self
                .local_chunks
                .palette()
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for (name, entry) in palette_updates {
                shared.insert_block(name, entry);
            }
        }
        self.palette_warmed = true;
    }

    /// Run a bounded direct-SDK sampling tick for loaded chunks and distant LOD.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        host: &dyn ClientHost,
        maps: &'static MapService,
        session: u64,
        dimension: Dimension,
        layer: Layer,
        player_pos: [f64; 3],
        view: Option<&View>,
    ) {
        if session != self.last_session || dimension != self.last_dimension {
            self.reset();
            self.last_session = session;
            self.last_dimension = dimension;
        }
        let version = host.block_sprites_version();
        if self.palette_version != Some(version) {
            self.clear_palette();
            self.palette_version = Some(version);
            for &chunk in &self.loaded {
                if self.queued_chunks.insert(chunk) {
                    self.pending_chunks.push(chunk);
                }
            }
        }
        self.warm_palette(host);

        let Some(player) = host.local_player() else {
            return;
        };
        let Some(level) = player.level(host) else {
            return;
        };
        self.world_border = level.world_border(host);

        let (min_y, height) = level.height(host).unwrap_or((-64, 384));
        let max_y = min_y + height - 1;
        let focus_pos = view.map_or([player_pos[0], player_pos[2]], |v| v.center);
        let focus_chunk = [
            focus_pos[0].div_euclid(16.0) as i32,
            focus_pos[1].div_euclid(16.0) as i32,
        ];

        // Drain chunk residency & content deltas directly from Horizon's client level.
        if let Some(deltas) = host.level_chunk_deltas(level, self.cursor) {
            self.cursor = Some(deltas.cursor);
            if deltas.full {
                self.loaded.clear();
                self.pending_chunks.clear();
                self.queued_chunks.clear();
                self.sampled_chunks.clear();
            }
            for change in deltas.changes {
                if change.loaded {
                    self.loaded.insert(change.pos);
                    if !deltas.full {
                        self.sampled_chunks.remove(&(dimension, layer, change.pos));
                    }
                    if self.queued_chunks.insert(change.pos) {
                        self.pending_chunks.push(change.pos);
                    }
                } else {
                    self.loaded.remove(&change.pos);
                    self.queued_chunks.remove(&change.pos);
                    self.sampled_chunks.remove(&(dimension, layer, change.pos));
                }
            }
        }

        // If RAM eviction dropped a still-loaded chunk near the active view, re-queue it
        // so loaded chunks stay immediately available even without waiting on disk reload.
        if self.last_evict_check.elapsed() >= EVICT_CHECK_INTERVAL {
            self.last_evict_check = Instant::now();
            let mut evicted = Vec::new();
            for &pos in &self.loaded {
                if self.sampled_chunks.contains(&(dimension, layer, pos))
                    && !self.queued_chunks.contains(&pos)
                    && !maps.contains(dimension, layer, pos)
                {
                    evicted.push(pos);
                }
            }
            for pos in evicted {
                self.sampled_chunks.remove(&(dimension, layer, pos));
                if self.queued_chunks.insert(pos) {
                    self.pending_chunks.push(pos);
                }
            }
        }

        let max_chunks = if view.is_some() {
            MAX_CHUNKS_PER_FRAME_MAP
        } else {
            MAX_CHUNKS_PER_FRAME_HUD
        };
        let budget = if view.is_some() {
            FRAME_SAMPLING_BUDGET_MAP
        } else {
            FRAME_SAMPLING_BUDGET_HUD
        };

        self.png_decodes_this_frame = 0;
        let mut sampled_this_frame = 0usize;
        let start = Instant::now();
        while sampled_this_frame < max_chunks && start.elapsed() < budget {
            let mut batch = Vec::with_capacity(CHUNK_BATCH_SIZE);
            while batch.len() < CHUNK_BATCH_SIZE && sampled_this_frame + batch.len() < max_chunks {
                let Some(chunk) = self.pop_nearest(focus_chunk) else {
                    break;
                };
                self.queued_chunks.remove(&chunk);
                if self.loaded.contains(&chunk) {
                    batch.push(chunk);
                }
            }
            if batch.is_empty() {
                break;
            }
            let tiles = self.sample_chunk_batch(host, level, layer, &batch, min_y, max_y);
            let mut channel_full = false;
            for (idx, (chunk, maybe_tile)) in batch.iter().copied().zip(tiles).enumerate() {
                if channel_full {
                    if self.queued_chunks.insert(chunk) {
                        self.pending_chunks.push(chunk);
                    }
                    continue;
                }
                let Some(tile) = maybe_tile else {
                    continue;
                };
                if maps.submit(session, dimension, layer, chunk, move || tile) {
                    self.sampled_chunks.insert((dimension, layer, chunk));
                    sampled_this_frame += 1;
                } else {
                    if self.queued_chunks.insert(chunk) {
                        self.pending_chunks.push(chunk);
                    }
                    channel_full = true;
                    for &rest in &batch[idx + 1..] {
                        if self.queued_chunks.insert(rest) {
                            self.pending_chunks.push(rest);
                        }
                    }
                    break;
                }
            }
            if channel_full {
                break;
            }
        }

        // Poll distant LOD footprints periodically when slots are available.
        if layer == Layer::Surface
            && self.last_lod_poll.elapsed() >= LOD_POLL_INTERVAL
            && maps.lod_slots() > 0
        {
            self.last_lod_poll = Instant::now();
            self.poll_lod(host, maps, session, dimension, player_pos, view);
        }

        // Local singleplayer saves: when zoomed into detail on already-generated chunks
        // outside Horizon's client render distance and not yet persisted in `.mwwr`,
        // seek only those missing visible chunk sectors on demand and persist into `.mwwr`.
        if self.palette_warmed
            && let Some(v) = view
        {
            let bpp = (v.span[0] / v.width.max(1) as f64).max(v.span[1] / v.height.max(1) as f64);
            if bpp <= 8.0
                && let Some(save_dir) = crate::local_save_dir(host)
            {
                let half_x = (v.span[0] * 0.5).max(16.0);
                let half_z = (v.span[1] * 0.5).max(16.0);
                let min_cx =
                    (((v.center[0] - half_x) / 16.0).floor() as i32).max(focus_chunk[0] - 32);
                let max_cx =
                    (((v.center[0] + half_x) / 16.0).floor() as i32).min(focus_chunk[0] + 32);
                let min_cz =
                    (((v.center[1] - half_z) / 16.0).floor() as i32).max(focus_chunk[1] - 32);
                let max_cz =
                    (((v.center[1] + half_z) / 16.0).floor() as i32).min(focus_chunk[1] + 32);
                let empty_loaded = BTreeSet::new();
                let loaded_for_dim = if v.dimension == dimension {
                    &self.loaded
                } else {
                    &empty_loaded
                };
                let target_min_y = if v.dimension == dimension {
                    min_y
                } else if v.dimension == Dimension::Overworld {
                    -64
                } else {
                    0
                };
                self.local_chunks.tick(
                    maps,
                    session,
                    Some(&save_dir),
                    v.dimension,
                    v.layer,
                    version,
                    target_min_y,
                    [min_cx, max_cx, min_cz, max_cz],
                    focus_chunk,
                    loaded_for_dim,
                );
            }
        }
    }

    fn pop_nearest(&mut self, center: [i32; 2]) -> Option<[i32; 2]> {
        if self.pending_chunks.is_empty() {
            return None;
        }
        let mut best_index = 0usize;
        let mut best_dist = i64::MAX;
        for (i, &c) in self.pending_chunks.iter().enumerate() {
            let dx = i64::from(c[0] - center[0]);
            let dz = i64::from(c[1] - center[1]);
            let d = dx * dx + dz * dz;
            if d < best_dist {
                best_dist = d;
                best_index = i;
            }
        }
        Some(self.pending_chunks.swap_remove(best_index))
    }

    fn block_info(&mut self, host: &dyn ClientHost, state: BlockState) -> BlockInfo {
        if let Some(info) = self.state_cache.get(&state) {
            return info.clone();
        }
        let Some(full) = host.block_state_string(state) else {
            return BlockInfo::air();
        };
        let name = full.split('[').next().unwrap_or(&full).to_owned();
        let air = is_air_name(&name);
        let portal = portal_kind(&name);
        let water = matches!(name.as_str(), "minecraft:water" | "minecraft:bubble_column");
        let hidden = hidden_ground_cover(&name, &[]);
        let aquatic = is_aquatic_plant(&name);
        let alpha = translucent_alpha(&name);

        let mut tint_source = None;
        let mut tint_index = -1;
        let mut rgb = fallback_block_color(&name)
            .or_else(|| map_color_fallback(host, state))
            .unwrap_or(0x7a7a7a);
        let mut deferred_decode = false;
        let mut has_face = false;
        if !air
            && let Some(Some(sprites)) = host.block_sprites(&[state]).into_iter().next()
            && let Some(face) = select_top_face(&sprites)
        {
            has_face = true;
            tint_source = face.tint;
            tint_index = face.tint_index;
            if let Some(color) = self.decode_texture_color(
                host,
                &face.texture,
                face.sprite.animated,
                face.sprite.cutout,
            ) {
                rgb = color;
            } else if self.png_decodes_this_frame >= MAX_PNG_DECODES_PER_FRAME {
                deferred_decode = true;
            } else if let Ok(batch) = host.sprite_pixels(&[face.sprite])
                && let Some(Some(rgba)) = batch.into_iter().next()
                && let Some(color) = average_rgba_srgb(&rgba, face.sprite.cutout)
            {
                rgb = color;
                self.texture_cache
                    .insert((face.texture.clone(), face.sprite.cutout), color);
            }
        }
        // A flower's crossed planes or a crop lie flat on no side, so the game
        // reports no face for them and the map showed the block's vanilla map
        // colour (plant green for every flower). Take the colour of the
        // texture the model is named after instead, through the resource
        // packs. Curated fallback colours keep priority.
        if !air && !has_face && !water && !hidden && fallback_block_color(&name).is_none() {
            for texture in plant_texture_candidates(&full) {
                if let Some(color) = self.decode_texture_color(host, &texture, false, true) {
                    rgb = color;
                    break;
                }
                if self.png_decodes_this_frame >= MAX_PNG_DECODES_PER_FRAME {
                    // Out of this frame's decodes: try the whole list again later.
                    deferred_decode = true;
                    break;
                }
            }
        }
        let info = BlockInfo {
            name: name.clone(),
            rgb,
            alpha,
            water,
            air,
            hidden,
            aquatic,
            portal,
            tint_source,
            tint_index,
        };
        if !deferred_decode {
            if self.state_cache.len() > 8192 {
                self.state_cache.clear();
            }
            self.local_chunks
                .palette()
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert_block(name.clone(), info.to_palette_entry());
            self.name_palette.insert(name, info.clone());
            self.state_cache.insert(state, info.clone());
        }
        info
    }

    fn resolve_block_by_name(&mut self, host: &dyn ClientHost, name: &str) -> BlockInfo {
        if let Some(info) = self.name_palette.get(name) {
            return info.clone();
        }
        if let Some(state) = host.block_state_id(name) {
            return self.block_info(host, state);
        }
        let info = BlockInfo {
            name: name.to_owned(),
            rgb: fallback_block_color(name).unwrap_or(0x7a7a7a),
            alpha: translucent_alpha(name),
            water: matches!(name, "minecraft:water" | "minecraft:bubble_column"),
            air: is_air_name(name),
            hidden: hidden_ground_cover(name, &[]),
            aquatic: is_aquatic_plant(name),
            portal: portal_kind(name),
            tint_source: None,
            tint_index: -1,
        };
        if self.name_palette.len() < 4096 {
            self.name_palette.insert(name.to_owned(), info.clone());
        }
        info
    }

    fn tint_for_lod(&self, info: &BlockInfo, biome: &str) -> u32 {
        let kind = info.tint_kind();
        if info.water {
            return self
                .biome_tints
                .get(&(TintKind::Water, biome.to_owned()))
                .copied()
                .unwrap_or_else(|| default_biome_tint(TintKind::Water, biome));
        }
        match kind {
            TintKind::None => info.rgb,
            TintKind::Fixed(fixed) => multiply_rgb(info.rgb, fixed),
            _ => {
                let tint = self
                    .biome_tints
                    .get(&(kind, biome.to_owned()))
                    .copied()
                    .unwrap_or_else(|| default_biome_tint(kind, biome));
                multiply_rgb(info.rgb, tint)
            }
        }
    }

    fn decode_texture_color(
        &mut self,
        host: &dyn ClientHost,
        texture: &str,
        animated: bool,
        cutout: bool,
    ) -> Option<u32> {
        let key = (texture.to_owned(), cutout);
        if let Some(&cached) = self.texture_cache.get(&key) {
            return Some(cached);
        }
        if self.png_decodes_this_frame >= MAX_PNG_DECODES_PER_FRAME {
            return None;
        }
        self.png_decodes_this_frame += 1;
        self.decode_texture_color_unbounded(host, texture, animated, cutout)
    }

    fn decode_texture_color_unbounded(
        &mut self,
        host: &dyn ClientHost,
        texture: &str,
        animated: bool,
        cutout: bool,
    ) -> Option<u32> {
        let key = (texture.to_owned(), cutout);
        if let Some(&cached) = self.texture_cache.get(&key) {
            return Some(cached);
        }
        let id = palette::texture_resource(texture)?;
        let bytes = host.resource(PackType::ClientResources, &id)?;
        let (info, pixels) = palette::decode_texture(&bytes)?;
        let rows = if animated {
            info.height.min(info.width)
        } else {
            info.height
        };
        let slice = &pixels[..info.line_size * rows as usize];
        let samples = info.color_type.samples();
        let rgb = average_packed_pixels(slice, samples, cutout)?;
        self.texture_cache.insert(key, rgb);
        Some(rgb)
    }

    fn resolve_block(
        &mut self,
        host: &dyn ClientHost,
        state: BlockState,
        pos: [i32; 3],
        biome: Option<&str>,
    ) -> MapBlock {
        let info = self.block_info(host, state);
        if info.air {
            return MapBlock {
                air: true,
                ..MapBlock::default()
            };
        }
        let tint_kind = info.tint_kind();
        let live_tint = if let TintKind::Fixed(fixed) = tint_kind {
            Some(fixed)
        } else if info.tint_index >= 0 || tint_kind != TintKind::None {
            let query_idx = if info.tint_index >= 0 {
                info.tint_index
            } else {
                0
            };
            if let Some(b) = biome {
                let key = (state, b.to_owned());
                if let Some(&cached) = self.tint_cache.get(&key) {
                    Some(cached)
                } else if let Some(tint) = host
                    .block_tint_color(state, query_idx, pos)
                    .map(|t| t & 0x00ff_ffff)
                    .filter(|&t| valid_tint(t))
                {
                    if self.tint_cache.len() > 8192 {
                        self.tint_cache.clear();
                    }
                    self.tint_cache.insert(key, tint);
                    if !matches!(tint_kind, TintKind::None | TintKind::Fixed(_)) {
                        self.biome_tints.insert((tint_kind, b.to_owned()), tint);
                        self.local_chunks
                            .palette()
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert_biome_tint(tint_kind, b.to_owned(), tint);
                    }
                    Some(tint)
                } else {
                    None
                }
            } else {
                host.block_tint_color(state, query_idx, pos)
                    .map(|t| t & 0x00ff_ffff)
                    .filter(|&t| valid_tint(t))
            }
        } else {
            None
        };
        let rgb = if info.water {
            live_tint.unwrap_or_else(|| {
                default_biome_tint(TintKind::Water, biome.unwrap_or("minecraft:plains"))
            })
        } else if let Some(tint) = live_tint {
            multiply_rgb(info.rgb, tint)
        } else if tint_kind != TintKind::None {
            let tint = default_biome_tint(tint_kind, biome.unwrap_or("minecraft:plains"));
            multiply_rgb(info.rgb, tint)
        } else {
            info.rgb
        };
        MapBlock {
            rgb,
            air: false,
            alpha: info.alpha,
            hidden: info.hidden,
            water: info.water,
            aquatic: info.aquatic.then_some(rgb),
            portal: info.portal,
            flat: flat_cover(&info.name),
        }
    }

    fn sample_chunk_batch(
        &mut self,
        host: &dyn ClientHost,
        level: LevelRef,
        layer: Layer,
        chunks: &[[i32; 2]],
        min_y: i32,
        max_y: i32,
    ) -> Vec<Option<Tile>> {
        let mut coords = Vec::with_capacity(chunks.len() * 256);
        for &chunk in chunks {
            let base_x = chunk[0] * 16;
            let base_z = chunk[1] * 16;
            for dz in 0..16 {
                for dx in 0..16 {
                    coords.push((base_x + dx, base_z + dz));
                }
            }
        }
        // Scan from the highest non-air block, as the on-demand region reader
        // (`local_chunks`) and Xaero's map do. MotionBlocking starts below
        // everything one walks through (flowers, crops, saplings, rails, thin
        // snow), so the live map never showed them. Hidden ground cover on top
        // is still skipped by the column walk below.
        let Ok(surface) = host.client_surface_columns(&coords, Heightmap::WorldSurface) else {
            return vec![None; chunks.len()];
        };
        let mut out = Vec::with_capacity(chunks.len());
        for (ci, &chunk) in chunks.iter().enumerate() {
            let slice = &surface[ci * 256..(ci + 1) * 256];
            out.push(self.build_tile_from_surface(host, level, layer, chunk, slice, min_y, max_y));
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_tile_from_surface(
        &mut self,
        host: &dyn ClientHost,
        level: LevelRef,
        layer: Layer,
        chunk: [i32; 2],
        surface: &[Option<SurfaceColumn>],
        min_y: i32,
        max_y: i32,
    ) -> Option<Tile> {
        if surface.iter().all(Option::is_none) {
            return None;
        }
        let base_x = chunk[0] * 16;
        let base_z = chunk[1] * 16;
        let mut heights = [min_y; 256];
        let mut present = [false; 256];
        let mut surface_states: [Option<BlockState>; 256] = [None; 256];
        let mut column_biomes: Vec<Option<Arc<str>>> = vec![None; 256];
        let mut interned_biomes: Vec<Arc<str>> = Vec::with_capacity(4);

        for (i, col) in surface.iter().enumerate() {
            if let Some(c) = col {
                heights[i] = c.height.clamp(min_y, max_y + 1);
                surface_states[i] = Some(c.block);
                column_biomes[i] = Some(intern_biome(&mut interned_biomes, c.biome.as_str()));
                present[i] = true;
            }
        }

        let mut column_blocks: Vec<Vec<(i32, MapBlock)>> = vec![Vec::new(); 256];
        for i in 0..256 {
            if !present[i] {
                continue;
            }
            let wx = base_x + (i % 16) as i32;
            let wz = base_z + (i / 16) as i32;
            let start_y = match layer {
                Layer::Surface => (heights[i] - 1).clamp(min_y, max_y),
                Layer::Below(cut) => cut.min(heights[i] - 1).clamp(min_y, max_y),
            };
            let biome = column_biomes[i].as_deref();

            // Fast path: opaque surface blocks from `client_surface_columns` need 0 `block_state` calls.
            if layer == Layer::Surface
                && let Some(state) = surface_states[i]
            {
                let block = self.resolve_block(host, state, [wx, start_y, wz], biome);
                let opaque =
                    !block.air && !block.hidden && block.alpha == 0 && !block.water && !block.flat;
                column_blocks[i].push((start_y, block));
                if opaque {
                    continue;
                }
            }

            let max_depth = if matches!(layer, Layer::Below(_)) {
                32
            } else {
                36
            };
            let mut y = if !column_blocks[i].is_empty() {
                start_y - 1
            } else {
                start_y
            };
            let mut steps = usize::from(!column_blocks[i].is_empty());
            while y >= min_y && steps < max_depth {
                let Some(state) = level.block_state(host, [wx, y, wz]) else {
                    break;
                };
                let block = self.resolve_block(host, state, [wx, y, wz], biome);
                let opaque =
                    !block.air && !block.hidden && block.alpha == 0 && !block.water && !block.flat;
                column_blocks[i].push((y, block));
                if opaque {
                    break;
                }
                y -= 1;
                steps += 1;
            }
        }

        let tile = sample_with_biomes(
            |wx, y, wz| {
                let lx = (wx - base_x).clamp(0, 15) as usize;
                let lz = (wz - base_z).clamp(0, 15) as usize;
                let idx = lz * 16 + lx;
                column_blocks[idx]
                    .iter()
                    .find(|(by, _)| *by == y)
                    .map(|(_, b)| *b)
                    .unwrap_or(MapBlock {
                        air: true,
                        ..MapBlock::default()
                    })
            },
            |wx, wz| {
                let lx = (wx - base_x).clamp(0, 15) as usize;
                let lz = (wz - base_z).clamp(0, 15) as usize;
                heights[lz * 16 + lx]
            },
            chunk,
            min_y,
            layer,
            |[wx, _, wz]| {
                let lx = (wx - base_x).clamp(0, 15) as usize;
                let lz = (wz - base_z).clamp(0, 15) as usize;
                column_biomes[lz * 16 + lx].clone()
            },
        );
        Some(tile)
    }

    fn poll_lod(
        &mut self,
        host: &dyn ClientHost,
        maps: &MapService,
        session: u64,
        dimension: Dimension,
        player_pos: [f64; 3],
        view: Option<&View>,
    ) {
        let slots = maps.lod_slots().min(MAX_LOD_TILES_PER_POLL);
        if slots == 0 {
            return;
        }
        let now = Instant::now();
        if self.lod_miss_until.len() > 4096 {
            self.lod_miss_until.retain(|_, until| *until > now);
        }
        let center = view.map_or([player_pos[0], player_pos[2]], |v| v.center);
        let half_x = view.map_or(1024.0, |v| (v.span[0] * 0.5).max(512.0));
        let half_z = view.map_or(1024.0, |v| (v.span[1] * 0.5).max(512.0));
        let bpp = view.map_or(2.0, |v| (v.span[0] / v.width.max(1) as f64).max(0.1));
        let base_level: u8 = bpp.max(1.0).log2().floor().clamp(0.0, 10.0) as u8;

        // Probe levels 0..=10 ordered around `base_level` with a fair quota per level
        // so finer/missing near tiles can never starve coarser Horizon LOD tiles.
        let mut levels = Vec::with_capacity(11);
        levels.push(base_level);
        for lvl in base_level.saturating_add(1)..=10 {
            levels.push(lvl);
        }
        for lvl in (0..base_level).rev() {
            levels.push(lvl);
        }

        let mut requests = Vec::with_capacity(MAX_LOD_REQUESTS);
        for lvl in levels {
            if requests.len() >= MAX_LOD_REQUESTS {
                break;
            }
            let tile_size = (16_i64 << lvl) as f64;
            let search_half_x = half_x.max(tile_size * 4.0);
            let search_half_z = half_z.max(tile_size * 4.0);
            let min_tx = ((center[0] - search_half_x) / tile_size).floor() as i32;
            let max_tx = ((center[0] + search_half_x) / tile_size).floor() as i32;
            let min_tz = ((center[1] - search_half_z) / tile_size).floor() as i32;
            let max_tz = ((center[1] + search_half_z) / tile_size).floor() as i32;
            let cx = (center[0] / tile_size).floor() as i32;
            let cz = (center[1] / tile_size).floor() as i32;
            let span_x = (max_tx - min_tx).clamp(0, 16);
            let span_z = (max_tz - min_tz).clamp(0, 16);
            let start_x = cx - span_x / 2;
            let start_z = cz - span_z / 2;
            let mut candidates = Vec::new();
            for tz in start_z..=(start_z + span_z) {
                for tx in start_x..=(start_x + span_x) {
                    let key = LodKey {
                        x: tx,
                        z: tz,
                        level: lvl,
                    };
                    if self.submitted_lod.contains_key(&(dimension, key))
                        || self
                            .lod_miss_until
                            .get(&(dimension, key))
                            .is_some_and(|until| *until > now)
                    {
                        continue;
                    }
                    let dx = i64::from(tx - cx);
                    let dz = i64::from(tz - cz);
                    candidates.push((dx * dx + dz * dz, tx, tz, lvl));
                }
            }
            candidates.sort_unstable_by_key(|c| c.0);
            let quota = MAX_LOD_CANDIDATES_PER_LEVEL.min(MAX_LOD_REQUESTS - requests.len());
            for (_, tx, tz, lvl) in candidates.into_iter().take(quota) {
                requests.push((tx, tz, lvl));
            }
        }
        if requests.is_empty() {
            return;
        }
        let Ok(tiles): Result<Vec<Option<LodTileFootprint>>, _> =
            host.client_lod_columns(&requests)
        else {
            return;
        };

        let mut ready: Vec<(LodKey, LodTileFootprint)> = Vec::new();
        let miss_until = now + LOD_MISS_COOLDOWN;
        for ((tx, tz, lvl), maybe_tile) in requests.into_iter().zip(tiles) {
            let key = LodKey {
                x: tx,
                z: tz,
                level: lvl,
            };
            let Some(footprint) = maybe_tile else {
                self.lod_miss_until.insert((dimension, key), miss_until);
                continue;
            };
            if footprint.columns.len() != 256 || footprint.columns.iter().all(Option::is_none) {
                self.lod_miss_until.insert((dimension, key), miss_until);
                continue;
            }
            if ready.len() < slots {
                ready.push((key, footprint));
            }
        }
        if ready.is_empty() {
            return;
        }

        // Batch `client_far_surface` across all ready LOD footprints in one SDK call.
        let mut all_coords = Vec::with_capacity(ready.len() * 256);
        for (key, footprint) in &ready {
            let cell_w = footprint.cell_width.max(1);
            let origin_x = i64::from(key.x) * (16_i64 << key.level);
            let origin_z = i64::from(key.z) * (16_i64 << key.level);
            for idx in 0..256 {
                let gx = origin_x + (idx % 16) as i64 * i64::from(cell_w) + i64::from(cell_w / 2);
                let gz = origin_z + (idx / 16) as i64 * i64::from(cell_w) + i64::from(cell_w / 2);
                all_coords.push((gx as i32, gz as i32));
            }
        }
        let all_surfaces: Vec<Option<TerrainColumn>> = host
            .client_far_surface(&all_coords)
            .unwrap_or_else(|_| vec![None; all_coords.len()]);

        let water_info = self.resolve_block_by_name(host, "minecraft:water");
        let mut tiles_to_submit = Vec::with_capacity(ready.len());
        for (ti, (key, footprint)) in ready.into_iter().enumerate() {
            let surfaces = &all_surfaces[ti * 256..(ti + 1) * 256];
            let mut pixels = vec![0u8; 256 * 4];
            let mut heights = [0i32; 256];
            let mut biomes: Vec<Option<Arc<str>>> = vec![None; 256];
            let mut interned_biomes: Vec<Arc<str>> = Vec::with_capacity(8);
            for idx in 0..256 {
                let Some(col) = &footprint.columns[idx] else {
                    continue;
                };
                heights[idx] = i32::from(col.top_y);
                let biome_name = surfaces[idx]
                    .as_ref()
                    .map_or(col.biome.as_str(), |s| s.biome.as_str());
                biomes[idx] = Some(intern_biome(&mut interned_biomes, biome_name));
                let block_name = surfaces[idx].as_ref().map_or_else(
                    || biome_surface_fallback(biome_name, i32::from(col.top_y)),
                    |s| s.block.as_str(),
                );
                let info = self.resolve_block_by_name(host, block_name);
                let mut rgb = self.tint_for_lod(&info, biome_name);
                if let Some(surface) = &surfaces[idx]
                    && let Some(water_y) = surface.water
                    && water_y > surface.height
                {
                    let depth = (water_y - surface.height).max(1) as u32;
                    let freezes = biome_name.contains("frozen") || biome_name.contains("ice");
                    let water_rgb = self.tint_for_lod(&water_info, biome_name);
                    rgb = lod_water_color(Some(rgb), water_rgb, depth, freezes, 0x9bbdff);
                } else if col.top_y > 95 && biome_name.contains("snow") {
                    rgb = lod_snow_color(block_name, rgb, 0xe8eff5, true);
                }
                let [r, g, b] = rgb.to_be_bytes()[1..].try_into().unwrap();
                let off = idx * 4;
                pixels[off..off + 4].copy_from_slice(&[r, g, b, 255]);
            }
            tiles_to_submit.push((
                key,
                Tile {
                    pixels,
                    heights,
                    walls: [false; 256],
                    portals: Vec::new(),
                    biomes,
                },
            ));
        }

        for (key, tile) in tiles_to_submit {
            if maps.submit_lod_with_palette(session, dimension, key, false, move || tile) {
                self.submitted_lod.insert((dimension, key), 1);
            }
        }
    }
}

fn map_color_fallback(host: &dyn ClientHost, state: BlockState) -> Option<u32> {
    let id = usize::from(host.block_states().map_color(state)?);
    if id == 0 {
        return None;
    }
    VANILLA_MAP_COLORS.get(id).copied().filter(|&c| c != 0)
}

fn average_packed_pixels(slice: &[u8], samples: usize, cutout: bool) -> Option<u32> {
    let mut sum = [0u64; 3];
    let mut weight = 0u64;
    let threshold = if cutout { 128u8 } else { 1u8 };
    for px in slice.chunks_exact(samples) {
        let [r, g, b, a] = palette::pixel_rgba(px);
        if a < threshold {
            continue;
        }
        let w = u64::from(a);
        sum[0] += u64::from(r) * w;
        sum[1] += u64::from(g) * w;
        sum[2] += u64::from(b) * w;
        weight += w;
    }
    if weight == 0 && cutout {
        return average_packed_pixels(slice, samples, false);
    }
    if weight == 0 {
        return None;
    }
    Some(
        (((sum[0] / weight) as u32) << 16)
            | (((sum[1] / weight) as u32) << 8)
            | ((sum[2] / weight) as u32),
    )
}

fn average_rgba_srgb(rgba: &[u8], cutout: bool) -> Option<u32> {
    average_packed_pixels(rgba, 4, cutout)
}

pub(crate) fn biome_surface_fallback(biome: &str, top_y: i32) -> &'static str {
    let b = biome.strip_prefix("minecraft:").unwrap_or(biome);
    match b {
        "crimson_forest" => "minecraft:crimson_nylium",
        "warped_forest" => "minecraft:warped_nylium",
        "soul_sand_valley" => "minecraft:soul_sand",
        "basalt_deltas" => "minecraft:basalt",
        "desert" | "beach" => "minecraft:sand",
        "badlands" | "eroded_badlands" | "wooded_badlands" => "minecraft:red_sand",
        "snowy_plains" | "snowy_taiga" | "snowy_slopes" | "snowy_beach" | "frozen_peaks"
        | "ice_spikes" | "grove" => "minecraft:snow_block",
        "jagged_peaks" | "stony_peaks" | "stony_shore" => "minecraft:stone",
        "mushroom_fields" => "minecraft:mycelium",
        _ if b.contains("nether") => "minecraft:netherrack",
        _ if b.contains("end") => "minecraft:end_stone",
        _ if b.contains("ocean") || b.contains("river") => {
            if top_y <= 63 {
                "minecraft:water"
            } else {
                "minecraft:sand"
            }
        }
        _ => "minecraft:grass_block",
    }
}

/// Texture names to try, in order, for a block whose model has no face on
/// any side (`block/dandelion`, `block/wheat_stage7`, `block/sunflower_front`,
/// `block/lilac_top`): a crop's texture by its age, a tall flower's head,
/// then the texture named after the block.
fn plant_texture_candidates(full: &str) -> Vec<String> {
    let (name, state_suffix) = match full.split_once('[') {
        Some((name, rest)) => (name, rest.trim_end_matches(']')),
        None => (full, ""),
    };
    let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
    let prefix = if namespace == "minecraft" {
        "block/".to_owned()
    } else {
        format!("{namespace}:block/")
    };
    let age = state_suffix
        .split(',')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "age")
        .and_then(|(_, value)| value.parse::<u32>().ok());
    let mut out = Vec::new();
    if let Some(age) = age {
        // Carrots and potatoes have four textures for eight ages: the
        // nearest stage at or below the age is close enough for a map.
        for stage in (0..=age.min(7)).rev() {
            out.push(format!("{prefix}{path}_stage{stage}"));
        }
    }
    for suffix in ["_front", "_top", "", "_0"] {
        out.push(format!("{prefix}{path}{suffix}"));
    }
    out
}

pub(crate) fn translucent_alpha(name: &str) -> u8 {
    match name {
        "minecraft:water" | "minecraft:bubble_column" => 136,
        "minecraft:ice" | "minecraft:frosted_ice" => 140,
        "minecraft:glass" | "minecraft:glass_pane" | "minecraft:tinted_glass" => 80,
        n if n.ends_with("_stained_glass") || n.ends_with("_stained_glass_pane") => 115,
        "minecraft:slime_block" | "minecraft:honey_block" => 150,
        "minecraft:cobweb" | "minecraft:scaffolding" => 120,
        _ => 0,
    }
}

pub(crate) fn fallback_block_color(name: &str) -> Option<u32> {
    Some(match name {
        // Biome-tinted blocks carry a neutral grayscale base so tint multiplication stays accurate.
        "minecraft:grass_block" => 0xc8c8c8,
        "minecraft:short_grass"
        | "minecraft:tall_grass"
        | "minecraft:fern"
        | "minecraft:large_fern"
        | "minecraft:bush" => 0xb8b8b8,
        "minecraft:sugar_cane" => 0xc0c0c0,
        "minecraft:oak_leaves"
        | "minecraft:jungle_leaves"
        | "minecraft:acacia_leaves"
        | "minecraft:dark_oak_leaves"
        | "minecraft:mangrove_leaves"
        | "minecraft:vine" => 0xb0b0b0,
        // Fixed-tint & dry-foliage blocks also carry a neutral grayscale base so tint multiplication is consistent.
        "minecraft:spruce_leaves" | "minecraft:birch_leaves" | "minecraft:leaf_litter" => 0xb0b0b0,
        "minecraft:lily_pad" => 0xc0c0c0,
        // Pre-tinted foliage
        "minecraft:cherry_leaves" => 0xeb9ec2,
        "minecraft:azalea_leaves" => 0x628b3d,
        "minecraft:flowering_azalea_leaves" => 0x79914c,
        "minecraft:pale_oak_leaves" => 0x7b807a,
        // Soils & ground
        "minecraft:dirt" | "minecraft:coarse_dirt" | "minecraft:rooted_dirt" => 0x866043,
        "minecraft:dirt_path" => 0x9c8249,
        "minecraft:farmland" => 0x684830,
        "minecraft:podzol" => 0x6a492a,
        "minecraft:mycelium" => 0x6f6265,
        "minecraft:mud" | "minecraft:muddy_mangrove_roots" => 0x3d3b42,
        "minecraft:packed_mud" => 0x8b7057,
        "minecraft:mud_bricks" => 0x896a53,
        "minecraft:moss_block" | "minecraft:moss_carpet" => 0x59732e,
        "minecraft:pale_moss_block" | "minecraft:pale_moss_carpet" => 0x72786e,
        // Stone & caves
        "minecraft:stone"
        | "minecraft:stone_bricks"
        | "minecraft:smooth_stone"
        | "minecraft:andesite"
        | "minecraft:polished_andesite"
        | "minecraft:cobblestone"
        | "minecraft:infested_stone" => 0x7d7d7d,
        "minecraft:mossy_cobblestone" | "minecraft:mossy_stone_bricks" => 0x6c7c5f,
        "minecraft:deepslate"
        | "minecraft:cobbled_deepslate"
        | "minecraft:deepslate_bricks"
        | "minecraft:polished_deepslate" => 0x505054,
        "minecraft:granite" | "minecraft:polished_granite" => 0x956755,
        "minecraft:diorite" | "minecraft:polished_diorite" => 0xbcbcbc,
        "minecraft:tuff" | "minecraft:polished_tuff" | "minecraft:tuff_bricks" => 0x6c6e67,
        "minecraft:calcite" => 0xd9dbd5,
        "minecraft:dripstone_block" | "minecraft:pointed_dripstone" => 0x866b5c,
        "minecraft:sculk" | "minecraft:sculk_vein" | "minecraft:sculk_catalyst" => 0x0f252c,
        "minecraft:amethyst_block" | "minecraft:budding_amethyst" => 0x8660bc,
        "minecraft:bedrock" => 0x555555,
        // Sand, gravel, clay, terracotta
        "minecraft:sand" | "minecraft:sandstone" | "minecraft:cut_sandstone" => 0xdbd3a0,
        "minecraft:red_sand" | "minecraft:red_sandstone" => 0xbe6621,
        "minecraft:gravel" => 0x837f7e,
        "minecraft:clay" => 0x9fa6b0,
        "minecraft:terracotta" => 0x985e43,
        "minecraft:white_terracotta" => 0xd1b1a1,
        "minecraft:orange_terracotta" => 0xa15325,
        "minecraft:yellow_terracotta" => 0xba8523,
        "minecraft:light_gray_terracotta" => 0x876a61,
        "minecraft:brown_terracotta" => 0x4d3323,
        "minecraft:red_terracotta" => 0x8e3c2e,
        "minecraft:pink_terracotta" => 0xa04d4e,
        "minecraft:cyan_terracotta" => 0x565a5b,
        // Fluids, ice, snow
        "minecraft:water" | "minecraft:bubble_column" => DEFAULT_WATER_COLOR,
        "minecraft:lava" => 0xcf5b13,
        "minecraft:ice" | "minecraft:frosted_ice" => 0x91b8ff,
        "minecraft:packed_ice" => 0x8eb4fa,
        "minecraft:blue_ice" => 0x74a7fd,
        "minecraft:snow" | "minecraft:snow_block" | "minecraft:powder_snow" => 0xf2f7fa,
        // Nether
        "minecraft:netherrack" => 0x622625,
        "minecraft:nether_bricks" | "minecraft:red_nether_bricks" => 0x2c161a,
        "minecraft:soul_sand" => 0x523e33,
        "minecraft:soul_soil" => 0x4b392e,
        "minecraft:basalt" | "minecraft:smooth_basalt" | "minecraft:polished_basalt" => 0x4a494f,
        "minecraft:blackstone"
        | "minecraft:polished_blackstone"
        | "minecraft:polished_blackstone_bricks" => 0x2c272e,
        "minecraft:crimson_nylium" => 0x832020,
        "minecraft:warped_nylium" => 0x2b7668,
        "minecraft:nether_wart_block" => 0x730302,
        "minecraft:warped_wart_block" => 0x167879,
        "minecraft:crimson_stem" | "minecraft:crimson_hyphae" | "minecraft:crimson_planks" => {
            0x6a3147
        }
        "minecraft:warped_stem" | "minecraft:warped_hyphae" | "minecraft:warped_planks" => 0x2d6d67,
        "minecraft:glowstone" => 0xc4954c,
        "minecraft:shroomlight" => 0xe69557,
        "minecraft:magma_block" => 0x8e3c1b,
        // End
        "minecraft:end_stone" | "minecraft:end_stone_bricks" => 0xdcdd9d,
        "minecraft:purpur_block" | "minecraft:purpur_pillar" => 0xa97da9,
        "minecraft:chorus_plant" | "minecraft:chorus_flower" => 0x674267,
        "minecraft:obsidian" => 0x151120,
        "minecraft:crying_obsidian" => 0x2b1544,
        "minecraft:nether_portal" => 0x7d32c8,
        "minecraft:end_portal" | "minecraft:end_gateway" => 0x141428,
        // Ocean / vegetation / crops / miscellaneous
        "minecraft:prismarine" | "minecraft:prismarine_bricks" => 0x629b97,
        "minecraft:dark_prismarine" => 0x335c4c,
        "minecraft:sea_lantern" => 0xb3d5ce,
        "minecraft:sponge" | "minecraft:wet_sponge" => 0xc3c34a,
        "minecraft:cactus" => 0x527d29,
        "minecraft:pumpkin" | "minecraft:carved_pumpkin" | "minecraft:jack_o_lantern" => 0xc67618,
        "minecraft:melon" => 0x72931e,
        "minecraft:hay_block" => 0xb68f25,
        "minecraft:bamboo" | "minecraft:bamboo_block" => 0x6e8c28,
        "minecraft:mangrove_roots" => 0x4b3d2c,
        "minecraft:wheat" | "minecraft:carrots" | "minecraft:potatoes" | "minecraft:beetroots" => {
            0x6a9c36
        }
        "minecraft:copper_block" | "minecraft:cut_copper" => 0xc06b4f,
        "minecraft:exposed_copper" => 0xa17d67,
        "minecraft:weathered_copper" => 0x6c996f,
        "minecraft:oxidized_copper" => 0x52a385,
        "minecraft:iron_block" => 0xdcdcdc,
        "minecraft:gold_block" => 0xf6d03d,
        "minecraft:diamond_block" => 0x62ede4,
        "minecraft:emerald_block" => 0x2ac95a,
        "minecraft:coal_block" => 0x161616,
        "minecraft:slime_block" => 0x6fc25c,
        "minecraft:honey_block" => 0xe0962a,
        "minecraft:cobweb" => 0xdcdcdc,
        "minecraft:scaffolding" => 0xb59553,
        "minecraft:rail" | "minecraft:powered_rail" | "minecraft:detector_rail" => 0x7e6d57,
        "minecraft:oak_log" | "minecraft:oak_wood" => 0x6b5332,
        "minecraft:spruce_log" | "minecraft:spruce_wood" => 0x3b2611,
        "minecraft:birch_log" | "minecraft:birch_wood" => 0xd8d5ce,
        "minecraft:jungle_log" | "minecraft:jungle_wood" => 0x554319,
        "minecraft:acacia_log" | "minecraft:acacia_wood" => 0x676157,
        "minecraft:dark_oak_log" | "minecraft:dark_oak_wood" => 0x3c2712,
        "minecraft:mangrove_log" | "minecraft:mangrove_wood" => 0x543832,
        "minecraft:cherry_log" | "minecraft:cherry_wood" => 0x38212b,
        "minecraft:pale_oak_log" | "minecraft:pale_oak_wood" => 0x5a585c,
        n if n.ends_with("_leaves") => 0xb0b0b0,
        n if n.ends_with("_log") || n.ends_with("_wood") => 0x6c5334,
        n if n.ends_with("_planks") => 0x9c7f4e,
        n if n.ends_with("_ore") => 0x7d7d7d,
        n if n.ends_with("_terracotta") => 0x8f5b4a,
        n if n.ends_with("_concrete") || n.ends_with("_wool") => 0xb0b0b0,
        n if n.ends_with("_stained_glass") || n.ends_with("_stained_glass_pane") => 0x9cb4d0,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pop_nearest_scans_entire_queue_beyond_first_64() {
        let mut sampler = Sampler::new();
        for x in 0..80 {
            sampler.pending_chunks.push([x + 100, 100]);
        }
        sampler.pending_chunks.push([0, 0]);
        assert_eq!(sampler.pop_nearest([0, 0]), Some([0, 0]));
    }

    #[test]
    fn expanded_fallback_palette_avoids_flat_gray_on_common_blocks() {
        for block in [
            "minecraft:grass_block",
            "minecraft:sand",
            "minecraft:red_sand",
            "minecraft:spruce_leaves",
            "minecraft:birch_leaves",
            "minecraft:cherry_leaves",
            "minecraft:crimson_nylium",
            "minecraft:warped_nylium",
            "minecraft:end_stone",
            "minecraft:moss_block",
            "minecraft:tuff",
            "minecraft:calcite",
        ] {
            let color = fallback_block_color(block).expect(block);
            assert_ne!(color, 0x707070, "unexpected legacy gray for {block}");
            assert_ne!(color, 0x7a7a7a, "unexpected fallback gray for {block}");
        }
    }

    #[test]
    fn leaf_tinting_resolves_green_never_gray_even_with_white_or_missing_model_tint() {
        let sampler = Sampler::new();
        for (name, biome, tint_source) in [
            ("minecraft:oak_leaves", "minecraft:plains", None),
            (
                "minecraft:oak_leaves",
                "minecraft:forest",
                Some(TintSource::Fixed(0x00ff_ffff)),
            ),
            (
                "minecraft:spruce_leaves",
                "minecraft:taiga",
                Some(TintSource::Fixed(0x61_9961)),
            ),
            ("minecraft:birch_leaves", "minecraft:birch_forest", None),
            (
                "minecraft:dark_oak_leaves",
                "minecraft:dark_forest",
                Some(TintSource::Foliage),
            ),
            ("minecraft:jungle_leaves", "minecraft:jungle", None),
            (
                "minecraft:mangrove_leaves",
                "minecraft:mangrove_swamp",
                None,
            ),
        ] {
            let info = BlockInfo {
                name: name.to_owned(),
                rgb: 0x808080,
                alpha: 0,
                water: false,
                air: false,
                hidden: false,
                aquatic: false,
                portal: None,
                tint_source,
                tint_index: 0,
            };
            let rgb = sampler.tint_for_lod(&info, biome);
            let (r, g, b) = ((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
            assert!(
                g > r && g > b,
                "expected vibrant green for {name} in {biome}, got #{rgb:06x}"
            );
        }
        // Savanna acacia leaves take warm olive-yellow foliage tint, never neutral gray.
        let acacia = BlockInfo {
            name: "minecraft:acacia_leaves".to_owned(),
            rgb: 0x808080,
            alpha: 0,
            water: false,
            air: false,
            hidden: false,
            aquatic: false,
            portal: None,
            tint_source: None,
            tint_index: 0,
        };
        let acacia_rgb = sampler.tint_for_lod(&acacia, "minecraft:savanna");
        let (ar, ag, ab) = (
            (acacia_rgb >> 16) & 255,
            (acacia_rgb >> 8) & 255,
            acacia_rgb & 255,
        );
        assert!(ar > ab && ag > ab && !is_grayscale(acacia_rgb));
        // Pre-colored cherry leaves remain pink and untinted.
        let cherry = BlockInfo {
            name: "minecraft:cherry_leaves".to_owned(),
            rgb: 0xeb9ec2,
            alpha: 0,
            water: false,
            air: false,
            hidden: false,
            aquatic: false,
            portal: None,
            tint_source: None,
            tint_index: -1,
        };
        assert_eq!(
            sampler.tint_for_lod(&cherry, "minecraft:cherry_grove"),
            0xeb9ec2
        );
    }

    #[test]
    fn biome_surface_fallback_adapts_to_dimension_and_biome() {
        assert_eq!(
            biome_surface_fallback("minecraft:desert", 70),
            "minecraft:sand"
        );
        assert_eq!(
            biome_surface_fallback("minecraft:badlands", 70),
            "minecraft:red_sand"
        );
        assert_eq!(
            biome_surface_fallback("minecraft:ocean", 62),
            "minecraft:water"
        );
        assert_eq!(
            biome_surface_fallback("minecraft:crimson_forest", 50),
            "minecraft:crimson_nylium"
        );
        assert_eq!(
            biome_surface_fallback("minecraft:warped_forest", 50),
            "minecraft:warped_nylium"
        );
        assert_eq!(
            biome_surface_fallback("minecraft:the_end", 60),
            "minecraft:end_stone"
        );
    }

    #[test]
    fn average_rgba_srgb_ignores_transparent_and_cutout_fringe_texels() {
        // 2 opaque green pixels + 2 cutout-discarded dark fringe pixels -> pure green
        let rgba = [0, 255, 0, 255, 0, 255, 0, 255, 10, 10, 10, 40, 0, 0, 0, 0];
        assert_eq!(average_rgba_srgb(&rgba, true), Some(0x00ff00));
        assert_eq!(average_rgba_srgb(&[0, 0, 0, 0], false), None);
    }

    #[test]
    fn intern_biome_reuses_arc_allocation_for_duplicate_columns() {
        let mut pool = Vec::new();
        let a = intern_biome(&mut pool, "minecraft:plains");
        let b = intern_biome(&mut pool, "minecraft:plains");
        let c = intern_biome(&mut pool, "minecraft:forest");
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &c));
        assert_eq!(pool.len(), 2);
    }

    #[test]
    fn plant_texture_candidates_try_crop_stages_then_flower_heads_then_the_name() {
        assert_eq!(
            plant_texture_candidates("minecraft:dandelion"),
            [
                "block/dandelion_front",
                "block/dandelion_top",
                "block/dandelion",
                "block/dandelion_0"
            ]
        );
        let carrots = plant_texture_candidates("minecraft:carrots[age=5]");
        assert_eq!(carrots[0], "block/carrots_stage5");
        assert_eq!(carrots[5], "block/carrots_stage0");
        assert_eq!(carrots[8], "block/carrots");
        let modded = plant_texture_candidates("example:blue_rose[half=upper]");
        assert_eq!(modded[0], "example:block/blue_rose_front");
    }
}
