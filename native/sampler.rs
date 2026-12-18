// SPDX-License-Identifier: GPL-3.0-only
//! Public-SDK terrain and distant-LOD sampler feeding `runtime::maps::Service`.
use crate::{
    palette,
    runtime::{
        Dimension,
        maps::{
            Block, Layer, LodKey, Portal, Service as MapService, Tile, View, block_map_color,
            hidden_ground_cover, is_aquatic_plant, lod_snow_color, lod_water_color,
            sample_with_biomes,
        },
    },
};
use mod_api::{
    BlockState, ChunkDeltaCursor, ClientHost, Heightmap, LevelRef, LodTileFootprint, SurfaceColumn,
    TerrainColumn, TintSource,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_CHUNKS_PER_FRAME: usize = 2;
const MAX_LOD_TILES_PER_POLL: usize = 4;
const LOD_POLL_INTERVAL: Duration = Duration::from_millis(80);
const DEFAULT_WATER_COLOR: u32 = 0x3f76e4;
const DEFAULT_GRASS_COLOR: u32 = 0x79c05a;
const DEFAULT_FOLIAGE_COLOR: u32 = 0x59ae30;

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
}

pub struct Sampler {
    cursor: Option<ChunkDeltaCursor>,
    loaded: BTreeSet<[i32; 2]>,
    pending_chunks: VecDeque<[i32; 2]>,
    queued_chunks: BTreeSet<[i32; 2]>,
    sampled_chunks: BTreeSet<(Dimension, Layer, [i32; 2])>,
    submitted_lod: BTreeMap<(Dimension, LodKey), u64>,
    last_lod_poll: Instant,
    block_cache: BTreeMap<String, BlockInfo>,
    block_name_cache: BTreeMap<String, u32>,
    world_border: Option<[f64; 4]>,
    last_dimension: Dimension,
    last_session: u64,
    palette_version: Option<u64>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        Self {
            cursor: None,
            loaded: BTreeSet::new(),
            pending_chunks: VecDeque::new(),
            queued_chunks: BTreeSet::new(),
            sampled_chunks: BTreeSet::new(),
            submitted_lod: BTreeMap::new(),
            last_lod_poll: Instant::now() - LOD_POLL_INTERVAL,
            block_cache: BTreeMap::new(),
            block_name_cache: BTreeMap::new(),
            world_border: None,
            last_dimension: Dimension::Player,
            last_session: 0,
            palette_version: None,
        }
    }

    pub fn world_border(&self) -> Option<[f64; 4]> {
        self.world_border
    }

    pub fn reset(&mut self) {
        self.cursor = None;
        self.loaded.clear();
        self.pending_chunks.clear();
        self.queued_chunks.clear();
        self.sampled_chunks.clear();
        self.submitted_lod.clear();
        self.world_border = None;
    }

    pub fn clear_palette(&mut self) {
        self.block_cache.clear();
        self.block_name_cache.clear();
        self.sampled_chunks.clear();
        self.submitted_lod.clear();
        self.palette_version = None;
    }

    /// Re-queue a specific chunk after a remote chunk-load notification.
    pub fn mark_chunk_dirty(&mut self, chunk: [i32; 2]) {
        self.loaded.insert(chunk);
        if self.queued_chunks.insert(chunk) {
            self.pending_chunks.push_front(chunk);
        }
    }

    /// Run a bounded sampling tick using the public `ClientHost` API.
    pub fn tick(
        &mut self,
        host: &dyn ClientHost,
        maps: &MapService,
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
                    self.pending_chunks.push_back(chunk);
                }
            }
        }
        let Some(player) = host.local_player() else {
            return;
        };
        let Some(level) = player.level(host) else {
            return;
        };
        self.world_border = level.world_border(host);

        // Drain chunk residency deltas (covers both singleplayer and multiplayer).
        if let Some(deltas) = host.level_chunk_deltas(level, self.cursor) {
            self.cursor = Some(deltas.cursor);
            if deltas.full {
                self.loaded.clear();
                self.pending_chunks.clear();
                self.queued_chunks.clear();
            }
            for change in deltas.changes {
                if change.loaded {
                    self.loaded.insert(change.pos);
                    if self.queued_chunks.insert(change.pos) {
                        self.pending_chunks.push_back(change.pos);
                    }
                } else {
                    self.loaded.remove(&change.pos);
                    self.queued_chunks.remove(&change.pos);
                }
            }
        }

        let (min_y, height) = level.height(host).unwrap_or((-64, 384));
        let max_y = min_y + height - 1;
        let player_chunk = [
            player_pos[0].div_euclid(16.0) as i32,
            player_pos[2].div_euclid(16.0) as i32,
        ];

        // Sort front of queue occasionally so nearby chunks arrive first.
        let mut sampled_this_frame = 0usize;
        let start = Instant::now();
        while sampled_this_frame < MAX_CHUNKS_PER_FRAME
            && start.elapsed() < Duration::from_millis(3)
        {
            let Some(chunk) = self.pop_nearest(player_chunk) else {
                break;
            };
            self.queued_chunks.remove(&chunk);
            if !self.loaded.contains(&chunk) {
                continue;
            }
            if let Some(tile) =
                self.sample_chunk(host, level, dimension, layer, chunk, min_y, max_y)
            {
                self.sampled_chunks.insert((dimension, layer, chunk));
                maps.submit(session, dimension, layer, chunk, move || tile);
                sampled_this_frame += 1;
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
        let scan = self.pending_chunks.len().min(32);
        let mut best_index = 0usize;
        let mut best_dist = i64::MAX;
        for i in 0..scan {
            let c = self.pending_chunks[i];
            let dx = i64::from(c[0] - center[0]);
            let dz = i64::from(c[1] - center[1]);
            let d = dx * dx + dz * dz;
            if d < best_dist {
                best_dist = d;
                best_index = i;
            }
        }
        self.pending_chunks.remove(best_index)
    }

    fn block_info(&mut self, host: &dyn ClientHost, state: BlockState) -> BlockInfo {
        let Some(full) = host.block_state_string(state) else {
            return BlockInfo::air();
        };
        if let Some(info) = self.block_cache.get(&full) {
            return info.clone();
        }
        let name = full.split('[').next().unwrap_or(&full).to_owned();
        let air = matches!(
            name.as_str(),
            "minecraft:air"
                | "minecraft:cave_air"
                | "minecraft:void_air"
                | "minecraft:barrier"
                | "minecraft:light"
                | "minecraft:structure_void"
                | "minecraft:moving_piston"
        );
        let portal = match name.as_str() {
            "minecraft:nether_portal" => Some(Portal::Nether),
            "minecraft:end_portal" => Some(Portal::End),
            "minecraft:end_gateway" => Some(Portal::Gateway),
            _ => None,
        };
        let water = matches!(name.as_str(), "minecraft:water" | "minecraft:bubble_column");
        let hidden = hidden_ground_cover(&name, &[]);
        let aquatic = is_aquatic_plant(&name);
        let alpha = translucent_alpha(&name);

        let mut tint_source = None;
        let mut tint_index = -1;
        let mut rgb = fallback_block_color(&name);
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
                }
            }
        }
        let info = BlockInfo {
            name,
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
        if self.block_cache.len() > 4096 {
            self.block_cache.clear();
        }
        self.block_cache.insert(full, info.clone());
        info
    }

    fn decode_texture_color(
        &mut self,
        host: &dyn ClientHost,
        texture: &str,
        animated: bool,
    ) -> Option<u32> {
        if let Some(&cached) = self.block_name_cache.get(texture) {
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
            let a = u64::from(a);
            sum[0] += u64::from(r) * a;
            sum[1] += u64::from(g) * a;
            sum[2] += u64::from(b) * a;
            weight += a;
        }
        if weight == 0 {
            return None;
        }
        let rgb = ((sum[0] / weight) as u32) << 16
            | ((sum[1] / weight) as u32) << 8
            | (sum[2] / weight) as u32;
        self.block_name_cache.insert(texture.to_owned(), rgb);
        Some(rgb)
    }

    fn resolve_block(&mut self, host: &dyn ClientHost, state: BlockState, pos: [i32; 3]) -> Block {
        let info = self.block_info(host, state);
        if info.air {
            return Block {
                air: true,
                ..Block::default()
            };
        }
        let live_tint = if info.tint_index >= 0 {
            host.block_tint_color(state, info.tint_index, pos)
        } else {
            None
        };
        let rgb = if info.water {
            live_tint.unwrap_or(DEFAULT_WATER_COLOR)
        } else {
            let base = if let Some(tint) = live_tint {
                let ch = |shift: u32| ((info.rgb >> shift) & 255) * ((tint >> shift) & 255) / 255;
                (ch(16) << 16) | (ch(8) << 8) | ch(0)
            } else {
                let grass = matches!(info.tint_source, Some(TintSource::Grass))
                    .then_some(DEFAULT_GRASS_COLOR);
                let foliage = matches!(info.tint_source, Some(TintSource::Foliage))
                    .then_some(DEFAULT_FOLIAGE_COLOR);
                block_map_color(&info.name, info.rgb, grass, foliage)
            };
            base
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

    #[allow(clippy::too_many_arguments)]
    fn sample_chunk(
        &mut self,
        host: &dyn ClientHost,
        level: LevelRef,
        _dimension: Dimension,
        layer: Layer,
        chunk: [i32; 2],
        min_y: i32,
        max_y: i32,
    ) -> Option<Tile> {
        let mut coords = Vec::with_capacity(256);
        let base_x = chunk[0] * 16;
        let base_z = chunk[1] * 16;
        for dz in 0..16 {
            for dx in 0..16 {
                coords.push((base_x + dx, base_z + dz));
            }
        }
        let surface: Vec<Option<SurfaceColumn>> = host
            .client_surface_columns(&coords, Heightmap::MotionBlocking)
            .ok()?;
        if surface.iter().all(Option::is_none) {
            return None;
        }
        let mut heights = [min_y; 256];
        for (i, col) in surface.iter().enumerate() {
            if let Some(c) = col {
                heights[i] = c.height.clamp(min_y, max_y + 1);
            }
        }

        // Cache block samples inside this chunk snapshot before moving into the worker closure.
        let mut column_blocks: Vec<Vec<(i32, Block)>> = vec![Vec::new(); 256];
        let mut column_biomes: Vec<Option<Arc<str>>> = vec![None; 256];
        for (i, &(wx, wz)) in coords.iter().enumerate() {
            let Some(col) = &surface[i] else {
                continue;
            };
            column_biomes[i] = Some(Arc::from(col.biome.as_str()));
            let start_y = match layer {
                Layer::Surface => (col.height - 1).clamp(min_y, max_y),
                Layer::Below(cut) => cut.min(col.height - 1).clamp(min_y, max_y),
            };
            let max_depth = if matches!(layer, Layer::Below(_)) {
                32
            } else {
                20
            };
            let mut y = start_y;
            let mut steps = 0;
            while y >= min_y && steps < max_depth {
                let Some(state) = level.block_state(host, [wx, y, wz]) else {
                    break;
                };
                let block = self.resolve_block(host, state, [wx, y, wz]);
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
        let center = view.map_or([player_pos[0], player_pos[2]], |v| v.center);
        let level: u8 = match view.map_or(1.0, |v| (v.span[0] / v.width.max(1) as f64).max(0.1)) {
            bpp if bpp >= 16.0 => 3,
            bpp if bpp >= 6.0 => 2,
            bpp if bpp >= 2.0 => 1,
            _ => 0,
        };
        let tile_size = 16_i64 << level;
        let cx = (center[0] / tile_size as f64).floor() as i32;
        let cz = (center[1] / tile_size as f64).floor() as i32;
        let mut requests = Vec::new();
        for dz in -2..=2 {
            for dx in -2..=2 {
                let key = LodKey {
                    x: cx + dx,
                    z: cz + dz,
                    level,
                };
                if self.submitted_lod.contains_key(&(dimension, key)) {
                    continue;
                }
                requests.push((key.x, key.z, key.level));
                if requests.len() >= slots {
                    break;
                }
            }
            if requests.len() >= slots {
                break;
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
        for ((tx, tz, lvl), maybe_tile) in requests.into_iter().zip(tiles) {
            let Some(footprint) = maybe_tile else {
                continue;
            };
            let key = LodKey {
                x: tx,
                z: tz,
                level: lvl,
            };
            if footprint.columns.len() != 256 {
                continue;
            }
            let cell_w = footprint.cell_width.max(1);
            let origin_x = i64::from(tx) * (16_i64 << lvl);
            let origin_z = i64::from(tz) * (16_i64 << lvl);
            let mut coords = Vec::with_capacity(256);
            for idx in 0..256 {
                let gx = origin_x + (idx % 16) as i64 * i64::from(cell_w) + i64::from(cell_w / 2);
                let gz = origin_z + (idx / 16) as i64 * i64::from(cell_w) + i64::from(cell_w / 2);
                coords.push((gx as i32, gz as i32));
            }
            let surfaces: Vec<Option<TerrainColumn>> = host
                .client_far_surface(&coords)
                .unwrap_or_else(|_| vec![None; 256]);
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
                let block_name = surfaces[idx]
                    .as_ref()
                    .map_or("minecraft:stone", |s| s.block.as_str());
                let base = fallback_block_color(block_name);
                let grass = block_name.contains("grass").then_some(DEFAULT_GRASS_COLOR);
                let foliage = block_name
                    .contains("leaves")
                    .then_some(DEFAULT_FOLIAGE_COLOR);
                let mut rgb = block_map_color(block_name, base, grass, foliage);
                if let Some(surface) = &surfaces[idx]
                    && let Some(water_y) = surface.water
                    && water_y > surface.height
                {
                    let depth = (water_y - surface.height).max(1) as u32;
                    let freezes = biome_name.contains("frozen") || biome_name.contains("ice");
                    rgb = lod_water_color(Some(rgb), DEFAULT_WATER_COLOR, depth, freezes, 0x9bbdff);
                } else if col.top_y > 95 && biome_name.contains("snow") {
                    rgb = lod_snow_color(block_name, rgb, 0xe8eff5, true);
                }
                let [r, g, b] = rgb.to_be_bytes()[1..].try_into().unwrap();
                let off = idx * 4;
                pixels[off..off + 4].copy_from_slice(&[r, g, b, 255]);
            }
            let tile = Tile {
                pixels,
                heights,
                walls: [false; 256],
                portals: Vec::new(),
                biomes,
            };
            self.submitted_lod.insert((dimension, key), 1);
            maps.submit_lod_with_palette(session, dimension, key, false, move || tile);
        }
    }
}

fn translucent_alpha(name: &str) -> u8 {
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

fn fallback_block_color(name: &str) -> u32 {
    match name {
        "minecraft:grass_block" => 0x8fb86d,
        "minecraft:dirt" | "minecraft:coarse_dirt" | "minecraft:rooted_dirt" => 0x866043,
        "minecraft:podzol" => 0x705136,
        "minecraft:mycelium" => 0x6f6265,
        "minecraft:stone" | "minecraft:andesite" | "minecraft:cobblestone" => 0x7d7d7d,
        "minecraft:deepslate" | "minecraft:cobbled_deepslate" => 0x505052,
        "minecraft:granite" => 0x956755,
        "minecraft:diorite" => 0xbcbcbc,
        "minecraft:sand" => 0xdbd3a0,
        "minecraft:red_sand" => 0xbe6621,
        "minecraft:sandstone" => 0xd9d0a0,
        "minecraft:gravel" => 0x837f7e,
        "minecraft:water" | "minecraft:bubble_column" => 0x3f76e4,
        "minecraft:lava" => 0xcf5b13,
        "minecraft:ice" | "minecraft:packed_ice" | "minecraft:blue_ice" => 0x9bbdff,
        "minecraft:snow" | "minecraft:snow_block" | "minecraft:powder_snow" => 0xf2f7fa,
        "minecraft:netherrack" => 0x622625,
        "minecraft:soul_sand" | "minecraft:soul_soil" => 0x523e33,
        "minecraft:basalt" | "minecraft:blackstone" => 0x3a373b,
        "minecraft:end_stone" => 0xdcdd9d,
        "minecraft:obsidian" | "minecraft:crying_obsidian" => 0x1e1828,
        "minecraft:bedrock" => 0x555555,
        "minecraft:nether_portal" => 0x7d32c8,
        "minecraft:end_portal" | "minecraft:end_gateway" => 0x141428,
        "minecraft:clay" => 0x9fa6b0,
        "minecraft:terracotta" => 0x985e43,
        n if n.ends_with("_leaves") => 0x5a8f3a,
        n if n.ends_with("_log") || n.ends_with("_wood") => 0x6c5334,
        n if n.ends_with("_planks") => 0x9c7f4e,
        _ => 0x707070,
    }
}
