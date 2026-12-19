// SPDX-License-Identifier: GPL-3.0-only
//! Public-SDK terrain, distant-LOD, and local Anvil region sampler feeding `runtime::maps::Service`.
use crate::{
    palette,
    regions::{PaletteBlock, RegionReader, TintKind, default_biome_tint, is_air_name, portal_kind},
    runtime::{
        Dimension,
        maps::{
            Block, Layer, LodKey, Portal, Service as MapService, Tile, View, hidden_ground_cover,
            is_aquatic_plant, lod_snow_color, lod_water_color, sample_with_biomes,
        },
    },
};
use mod_api::{
    BlockState, ChunkDeltaCursor, ClientHost, Heightmap, LevelRef, LodTileFootprint, SurfaceColumn,
    TerrainColumn, TintSource,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_CHUNKS_PER_FRAME_HUD: usize = 24;
const MAX_CHUNKS_PER_FRAME_MAP: usize = 96;
const CHUNK_BATCH_SIZE: usize = 8;
const MAX_LOD_TILES_PER_POLL: usize = 12;
const MAX_LOD_REQUESTS: usize = 128;
const MAX_LOD_CANDIDATES_PER_LEVEL: usize = 24;
const MAX_PNG_DECODES_PER_FRAME: usize = 24;
const FRAME_SAMPLING_BUDGET_HUD: Duration = Duration::from_millis(3);
const FRAME_SAMPLING_BUDGET_MAP: Duration = Duration::from_millis(6);
const LOD_POLL_INTERVAL: Duration = Duration::from_millis(80);
const LOD_MISS_COOLDOWN: Duration = Duration::from_secs(2);
const EVICT_CHECK_INTERVAL: Duration = Duration::from_millis(1500);
const DEFAULT_WATER_COLOR: u32 = 0x3f76e4;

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
            TintKind::Water
        } else {
            match self.tint_source {
                Some(TintSource::Grass) => TintKind::Grass,
                Some(TintSource::Foliage) => TintKind::Foliage,
                Some(TintSource::DryFoliage) => TintKind::DryFoliage,
                Some(TintSource::Water) => TintKind::Water,
                Some(TintSource::Fixed(rgb)) => TintKind::Fixed(rgb),
                _ => infer_tint_from_name(&self.name),
            }
        }
    }

    fn to_palette_block(&self) -> PaletteBlock {
        PaletteBlock {
            rgb: self.rgb,
            alpha: self.alpha,
            water: self.water,
            air: self.air,
            hidden: self.hidden,
            aquatic: self.aquatic,
            portal: self.portal,
            tint: self.tint_kind(),
        }
    }
}

fn infer_tint_from_name(name: &str) -> TintKind {
    match name {
        "minecraft:water" | "minecraft:bubble_column" => TintKind::Water,
        "minecraft:grass_block"
        | "minecraft:short_grass"
        | "minecraft:tall_grass"
        | "minecraft:fern"
        | "minecraft:large_fern"
        | "minecraft:sugar_cane"
        | "minecraft:bush" => TintKind::Grass,
        "minecraft:oak_leaves"
        | "minecraft:jungle_leaves"
        | "minecraft:acacia_leaves"
        | "minecraft:dark_oak_leaves"
        | "minecraft:mangrove_leaves"
        | "minecraft:vine" => TintKind::Foliage,
        "minecraft:spruce_leaves" => TintKind::Fixed(0x61_9961),
        "minecraft:birch_leaves" => TintKind::Fixed(0x80_a755),
        "minecraft:lily_pad" => TintKind::Fixed(0x20_8030),
        "minecraft:leaf_litter" => TintKind::DryFoliage,
        _ => TintKind::None,
    }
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
    /// Fast O(1) lookup by `BlockState` (`Copy + Eq + Hash`) — zero string allocs per block.
    state_cache: HashMap<BlockState, BlockInfo>,
    /// Resource-pack texture color cache keyed by texture path.
    texture_cache: HashMap<String, u32>,
    /// Per-`(BlockState, biome)` live tint cache so `block_tint_color` runs once per biome.
    tint_cache: HashMap<(BlockState, String), u32>,
    world_border: Option<[f64; 4]>,
    last_dimension: Dimension,
    last_session: u64,
    palette_version: Option<u64>,
    palette_warmed: bool,
    png_decodes_this_frame: usize,
    regions: RegionReader,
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
    pub regions_queued: usize,
    pub regions_done: usize,
    pub regions_total: usize,
    pub regions_workers: usize,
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
            texture_cache: HashMap::with_capacity(512),
            tint_cache: HashMap::with_capacity(512),
            world_border: None,
            last_dimension: Dimension::Player,
            last_session: 0,
            palette_version: None,
            palette_warmed: false,
            png_decodes_this_frame: 0,
            regions: RegionReader::new(),
        }
    }

    pub fn world_border(&self) -> Option<[f64; 4]> {
        self.world_border
    }

    pub fn is_loading_regions(&self) -> bool {
        self.regions.is_loading()
    }

    pub fn stats(&self) -> SamplerStats {
        let r = self.regions.stats();
        SamplerStats {
            loaded_chunks: self.loaded.len(),
            pending_chunks: self.pending_chunks.len(),
            submitted_lod: self.submitted_lod.len(),
            regions_queued: r.queued + r.in_flight,
            regions_done: r.completed,
            regions_total: r.total,
            regions_workers: r.active_workers,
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
        self.regions.reset();
    }

    pub fn clear_palette(&mut self) {
        self.state_cache.clear();
        self.texture_cache.clear();
        self.tint_cache.clear();
        self.sampled_chunks.clear();
        self.submitted_lod.clear();
        self.lod_miss_until.clear();
        self.palette_version = None;
        self.palette_warmed = false;
        self.regions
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

    /// Warm the block color & biome-tint palette once per resource-pack version via `sprite_pixels`.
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
        let mut sprite_entries = Vec::new();
        let mut sprite_refs = Vec::new();
        for ((name, state), maybe_sprites) in resolved.into_iter().zip(block_sprites) {
            if let Some(sprites) = maybe_sprites
                && let Some(face) = sprites.sides[mod_api::Direction::Up as usize]
                    .iter()
                    .min_by(|a, b| a.inset.total_cmp(&b.inset))
                    .or_else(|| sprites.sides.iter().find_map(|side| side.first()))
            {
                sprite_refs.push(face.sprite);
                sprite_entries.push((name, state, Some(face.clone())));
            } else {
                sprite_entries.push((name, state, None));
            }
        }
        let pixels_batch = if sprite_refs.is_empty() {
            Vec::new()
        } else {
            host.sprite_pixels(&sprite_refs).unwrap_or_default()
        };
        let mut pixel_iter = pixels_batch.into_iter();
        let mut palette_updates: Vec<(String, PaletteBlock)> =
            Vec::with_capacity(sprite_entries.len());

        for (name, state, maybe_face) in sprite_entries {
            let air = is_air_name(name);
            let portal = portal_kind(name);
            let water = matches!(name, "minecraft:water" | "minecraft:bubble_column");
            let hidden = hidden_ground_cover(name, &[]);
            let aquatic = is_aquatic_plant(name);
            let alpha = translucent_alpha(name);
            let mut tint_source = None;
            let mut tint_index = -1;
            let mut rgb = fallback_block_color(name);

            if let Some(face) = maybe_face {
                tint_source = face.tint;
                tint_index = face.tint_index;
                if let Some(rgba) = pixel_iter.next().flatten()
                    && let Some(color) = average_rgba_srgb(&rgba)
                {
                    rgb = color;
                    self.texture_cache.insert(face.texture.clone(), color);
                } else if let Some(color) =
                    self.decode_texture_color_unbounded(host, &face.texture, face.sprite.animated)
                {
                    rgb = color;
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
            palette_updates.push((name.to_owned(), info.to_palette_block()));
            self.state_cache.insert(state, info);
        }

        if !palette_updates.is_empty() {
            let mut table = self
                .regions
                .palette()
                .write()
                .unwrap_or_else(|e| e.into_inner());
            for (name, pb) in palette_updates {
                table.insert_block(name, pb);
            }
        }
        self.palette_warmed = true;
    }

    /// Run a bounded sampling tick using the public `ClientHost` API + background region reader.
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

        // Local worlds: stream explored chunks directly from Anvil `.mca` region files in background
        // once the resource-pack palette has been warmed.
        if self.palette_warmed {
            let save_dir = crate::local_save_dir(host);
            let region_dim = view.map_or(dimension, |v| v.dimension);
            let region_layer = view.map_or(layer, |v| v.layer);
            let frx = focus_chunk[0].div_euclid(32);
            let frz = focus_chunk[1].div_euclid(32);
            let visible_regions = if let Some(v) = view {
                let half_x = (v.span[0] * 0.5).max(256.0);
                let half_z = (v.span[1] * 0.5).max(256.0);
                let min_rx = (((v.center[0] - half_x) / 512.0).floor() as i32).max(frx - 4);
                let max_rx = (((v.center[0] + half_x) / 512.0).floor() as i32).min(frx + 4);
                let min_rz = (((v.center[1] - half_z) / 512.0).floor() as i32).max(frz - 4);
                let max_rz = (((v.center[1] + half_z) / 512.0).floor() as i32).min(frz + 4);
                [min_rx, max_rx, min_rz, max_rz]
            } else {
                [frx - 1, frx + 1, frz - 1, frz + 1]
            };
            self.regions.tick(
                maps,
                session,
                save_dir.as_deref(),
                region_dim,
                region_layer,
                focus_chunk,
                visible_regions,
                version,
                min_y,
            );
        }

        // Drain chunk residency & content deltas from the client level.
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

        // If RAM eviction dropped a still-loaded chunk (e.g. after zooming out far and returning),
        // re-queue it so loaded chunks always stay visible and sharp.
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
                    // Re-queue remaining chunks from this batch cleanly on the next iteration.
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
        let mut rgb = fallback_block_color(&name);
        let mut deferred_decode = false;
        if !air && let Some(Some(sprites)) = host.block_sprites(&[state]).into_iter().next() {
            if let Some(face) = sprites.sides[mod_api::Direction::Up as usize]
                .iter()
                .min_by(|a, b| a.inset.total_cmp(&b.inset))
                .or_else(|| sprites.sides.iter().find_map(|side| side.first()))
            {
                tint_source = face.tint;
                tint_index = face.tint_index;
                if let Some(color) =
                    self.decode_texture_color(host, &face.texture, face.sprite.animated)
                {
                    rgb = color;
                } else if self.png_decodes_this_frame >= MAX_PNG_DECODES_PER_FRAME {
                    deferred_decode = true;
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
            self.state_cache.insert(state, info.clone());
            self.regions
                .palette()
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert_block(name, info.to_palette_block());
        }
        info
    }

    fn decode_texture_color(
        &mut self,
        host: &dyn ClientHost,
        texture: &str,
        animated: bool,
    ) -> Option<u32> {
        if let Some(&cached) = self.texture_cache.get(texture) {
            return Some(cached);
        }
        if self.png_decodes_this_frame >= MAX_PNG_DECODES_PER_FRAME {
            return None;
        }
        self.png_decodes_this_frame += 1;
        self.decode_texture_color_unbounded(host, texture, animated)
    }

    fn decode_texture_color_unbounded(
        &mut self,
        host: &dyn ClientHost,
        texture: &str,
        animated: bool,
    ) -> Option<u32> {
        if let Some(&cached) = self.texture_cache.get(texture) {
            return Some(cached);
        }
        let id = palette::texture_resource(texture)?;
        let bytes = host.resource(mod_api::PackType::ClientResources, &id)?;
        let (info, pixels) = palette::decode_texture(&bytes)?;
        let rows = if animated {
            info.height.min(info.width)
        } else {
            info.height
        };
        let slice = &pixels[..info.line_size * rows as usize];
        let mut sum = [0u64; 3];
        let mut weight = 0u64;
        for px in slice.chunks_exact(info.color_type.samples()) {
            let [r, g, b, a] = palette::pixel_rgba(px);
            if a == 0 {
                continue;
            }
            let w = u64::from(a);
            sum[0] += u64::from(r) * w;
            sum[1] += u64::from(g) * w;
            sum[2] += u64::from(b) * w;
            weight += w;
        }
        if weight == 0 {
            return None;
        }
        let rgb = (((sum[0] / weight) as u32) << 16)
            | (((sum[1] / weight) as u32) << 8)
            | ((sum[2] / weight) as u32);
        self.texture_cache.insert(texture.to_owned(), rgb);
        Some(rgb)
    }

    fn resolve_block(
        &mut self,
        host: &dyn ClientHost,
        state: BlockState,
        pos: [i32; 3],
        biome: Option<&str>,
    ) -> Block {
        let info = self.block_info(host, state);
        if info.air {
            return Block {
                air: true,
                ..Block::default()
            };
        }
        let tint_kind = info.tint_kind();
        let live_tint = if let TintKind::Fixed(fixed) = tint_kind {
            Some(fixed)
        } else if info.tint_index >= 0 {
            if let Some(b) = biome {
                let key = (state, b.to_owned());
                if let Some(&cached) = self.tint_cache.get(&key) {
                    Some(cached)
                } else if let Some(tint) = host.block_tint_color(state, info.tint_index, pos) {
                    if self.tint_cache.len() > 8192 {
                        self.tint_cache.clear();
                    }
                    self.tint_cache.insert(key, tint);
                    self.regions
                        .palette()
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert_biome_tint(tint_kind, b.to_owned(), tint);
                    Some(tint)
                } else {
                    None
                }
            } else {
                host.block_tint_color(state, info.tint_index, pos)
            }
        } else {
            None
        };
        let rgb = if info.water {
            live_tint.unwrap_or_else(|| {
                default_biome_tint(TintKind::Water, biome.unwrap_or("minecraft:plains"))
            })
        } else if let Some(tint) = live_tint {
            let ch = |shift: u32| ((info.rgb >> shift) & 255) * ((tint >> shift) & 255) / 255;
            (ch(16) << 16) | (ch(8) << 8) | ch(0)
        } else if tint_kind != TintKind::None {
            let tint = default_biome_tint(tint_kind, biome.unwrap_or("minecraft:plains"));
            let ch = |shift: u32| ((info.rgb >> shift) & 255) * ((tint >> shift) & 255) / 255;
            (ch(16) << 16) | (ch(8) << 8) | ch(0)
        } else {
            info.rgb
        };
        Block {
            rgb,
            air: false,
            alpha: info.alpha,
            hidden: info.hidden,
            water: info.water,
            aquatic: info.aquatic.then_some(rgb),
            portal: info.portal,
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
        let Ok(surface) = host.client_surface_columns(&coords, Heightmap::MotionBlocking) else {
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

        for (i, col) in surface.iter().enumerate() {
            if let Some(c) = col {
                heights[i] = c.height.clamp(min_y, max_y + 1);
                surface_states[i] = Some(c.block);
                column_biomes[i] = Some(Arc::from(c.biome.as_str()));
                present[i] = true;
            }
        }

        let mut column_blocks: Vec<Vec<(i32, Block)>> = vec![Vec::new(); 256];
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
                let opaque = !block.air && !block.hidden && block.alpha == 0 && !block.water;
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
                let opaque = !block.air && !block.hidden && block.alpha == 0 && !block.water;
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
                    .unwrap_or(Block {
                        air: true,
                        ..Block::default()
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

        let table = self
            .regions
            .palette()
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut tiles_to_submit = Vec::with_capacity(ready.len());
        for (ti, (key, footprint)) in ready.into_iter().enumerate() {
            let surfaces = &all_surfaces[ti * 256..(ti + 1) * 256];
            let mut pixels = vec![0u8; 256 * 4];
            let mut heights = [0i32; 256];
            let mut biomes: Vec<Option<Arc<str>>> = vec![None; 256];
            for idx in 0..256 {
                let Some(col) = &footprint.columns[idx] else {
                    continue;
                };
                heights[idx] = i32::from(col.top_y);
                let biome_name = surfaces[idx]
                    .as_ref()
                    .map_or(col.biome.as_str(), |s| s.biome.as_str());
                biomes[idx] = Some(Arc::from(biome_name));
                let block_name = surfaces[idx].as_ref().map_or_else(
                    || biome_surface_fallback(biome_name, i32::from(col.top_y)),
                    |s| s.block.as_str(),
                );
                let entry = table.resolve_public(block_name);
                let mut rgb = table.tinted_rgb(&entry, Some(biome_name));
                if let Some(surface) = &surfaces[idx]
                    && let Some(water_y) = surface.water
                    && water_y > surface.height
                {
                    let depth = (water_y - surface.height).max(1) as u32;
                    let freezes = biome_name.contains("frozen") || biome_name.contains("ice");
                    let water_rgb = table
                        .tinted_rgb(&table.resolve_public("minecraft:water"), Some(biome_name));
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
        drop(table);

        for (key, tile) in tiles_to_submit {
            if maps.submit_lod_with_palette(session, dimension, key, false, move || tile) {
                self.submitted_lod.insert((dimension, key), 1);
            }
        }
    }
}

fn average_rgba_srgb(rgba: &[u8]) -> Option<u32> {
    let mut sum = [0u64; 3];
    let mut weight = 0u64;
    for px in rgba.chunks_exact(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let w = u64::from(a);
        sum[0] += u64::from(px[0]) * w;
        sum[1] += u64::from(px[1]) * w;
        sum[2] += u64::from(px[2]) * w;
        weight += w;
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

pub(crate) fn fallback_block_color(name: &str) -> u32 {
    match name {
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
        n if n.ends_with("_leaves") => 0x5a8f3a,
        n if n.ends_with("_log") || n.ends_with("_wood") => 0x6c5334,
        n if n.ends_with("_planks") => 0x9c7f4e,
        n if n.ends_with("_ore") => 0x7d7d7d,
        n if n.ends_with("_terracotta") => 0x8f5b4a,
        n if n.ends_with("_concrete") || n.ends_with("_wool") => 0xb0b0b0,
        n if n.ends_with("_stained_glass") || n.ends_with("_stained_glass_pane") => 0x9cb4d0,
        _ => 0x7a7a7a,
    }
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
            let color = fallback_block_color(block);
            assert_ne!(color, 0x707070, "unexpected legacy gray for {block}");
            assert_ne!(color, 0x7a7a7a, "unexpected fallback gray for {block}");
        }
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
    fn average_rgba_srgb_ignores_transparent_texels() {
        // 2 opaque green pixels + 2 fully transparent black pixels -> pure green
        let rgba = [0, 255, 0, 255, 0, 255, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(average_rgba_srgb(&rgba), Some(0x00ff00));
        assert_eq!(average_rgba_srgb(&[0, 0, 0, 0]), None);
    }
}
