// SPDX-License-Identifier: GPL-3.0-only
//! Fast, multi-threaded pure-Rust Anvil (`.mca`) region reader for local worlds.
//!
//! Reads explored chunks directly from `saves/<world>/{region,DIM-1/region,DIM1/region}/r.x.z.mca`
//! on background worker threads without saving `.mwwr` cache files for local worlds.
use crate::runtime::{
    Dimension,
    maps::{
        Block, Layer, Portal, Service as MapService, Tile, block_map_color, hidden_ground_cover,
        is_aquatic_plant, sample_with_biomes,
    },
};
use flate2::read::{GzDecoder, ZlibDecoder};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

const SECTOR_BYTES: usize = 4096;
const MAX_CHUNK_COMPRESSED: usize = 4 * 1024 * 1024;
const MAX_CHUNK_UNCOMPRESSED: usize = 16 * 1024 * 1024;
const REGION_RECHECK_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TintKind {
    None,
    Grass,
    Foliage,
    DryFoliage,
    Water,
    Fixed(u32),
}

#[derive(Clone, Debug)]
pub struct PaletteBlock {
    pub rgb: u32,
    pub alpha: u8,
    pub water: bool,
    pub air: bool,
    pub hidden: bool,
    pub aquatic: bool,
    pub portal: Option<Portal>,
    pub tint: TintKind,
}

impl PaletteBlock {
    pub fn air() -> Self {
        Self {
            rgb: 0,
            alpha: 0,
            water: false,
            air: true,
            hidden: false,
            aquatic: false,
            portal: None,
            tint: TintKind::None,
        }
    }
}

/// Shared resource-pack color & biome tint table synced from the live `Sampler`.
#[derive(Default)]
pub struct PaletteTable {
    blocks: HashMap<String, PaletteBlock>,
    biome_tints: HashMap<(TintKind, String), u32>,
}

impl PaletteTable {
    pub fn insert_block(&mut self, name: String, entry: PaletteBlock) {
        self.blocks.insert(name, entry);
    }

    pub fn insert_biome_tint(&mut self, kind: TintKind, biome: String, rgb: u32) {
        if !matches!(kind, TintKind::None | TintKind::Fixed(_)) {
            self.biome_tints.insert((kind, biome), rgb);
        }
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
        self.biome_tints.clear();
    }

    pub fn resolve_public(&self, name: &str) -> PaletteBlock {
        self.resolve_entry(name)
    }

    pub fn tinted_rgb(&self, entry: &PaletteBlock, biome: Option<&str>) -> u32 {
        if entry.water {
            self.biome_tint(TintKind::Water, biome).unwrap_or(0x3f76e4)
        } else if let TintKind::Fixed(tint) = entry.tint {
            let ch = |shift: u32| ((entry.rgb >> shift) & 255) * ((tint >> shift) & 255) / 255;
            (ch(16) << 16) | (ch(8) << 8) | ch(0)
        } else if entry.tint != TintKind::None {
            let tint = self.biome_tint(entry.tint, biome).unwrap_or(0xffffff);
            let ch = |shift: u32| ((entry.rgb >> shift) & 255) * ((tint >> shift) & 255) / 255;
            (ch(16) << 16) | (ch(8) << 8) | ch(0)
        } else {
            block_map_color("", entry.rgb, None, None)
        }
    }

    fn resolve_entry(&self, name: &str) -> PaletteBlock {
        if let Some(entry) = self.blocks.get(name) {
            return entry.clone();
        }
        let air = is_air_name(name);
        let portal = portal_kind(name);
        let water = matches!(name, "minecraft:water" | "minecraft:bubble_column");
        let hidden = hidden_ground_cover(name, &[]);
        let aquatic = is_aquatic_plant(name);
        let alpha = crate::sampler::translucent_alpha(name);
        let tint = infer_tint_kind(name);
        let rgb = crate::sampler::fallback_block_color(name);
        PaletteBlock {
            rgb,
            alpha,
            water,
            air,
            hidden,
            aquatic,
            portal,
            tint,
        }
    }

    fn biome_tint(&self, kind: TintKind, biome: Option<&str>) -> Option<u32> {
        match kind {
            TintKind::None => return None,
            TintKind::Fixed(rgb) => return Some(rgb),
            _ => {}
        }
        if let Some(b) = biome
            && let Some(&rgb) = self.biome_tints.get(&(kind, b.to_owned()))
        {
            return Some(rgb);
        }
        Some(default_biome_tint(
            kind,
            biome.unwrap_or("minecraft:plains"),
        ))
    }
}

pub fn is_air_name(name: &str) -> bool {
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

pub fn portal_kind(name: &str) -> Option<Portal> {
    match name {
        "minecraft:nether_portal" => Some(Portal::Nether),
        "minecraft:end_portal" => Some(Portal::End),
        "minecraft:end_gateway" => Some(Portal::Gateway),
        _ => None,
    }
}

fn infer_tint_kind(name: &str) -> TintKind {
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
            _ => 0x3f76e4,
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

fn pack_chunk(c: [i32; 2]) -> i64 {
    ((i64::from(c[0])) << 32) | (i64::from(c[1]) & 0xffff_ffff)
}

fn unpack_chunk(v: i64) -> [i32; 2] {
    [(v >> 32) as i32, v as i32]
}

fn region_dir_for(save_dir: &Path, dimension: Dimension) -> PathBuf {
    let modern = match dimension {
        Dimension::Nether => save_dir.join("dimensions/minecraft/the_nether/region"),
        Dimension::End => save_dir.join("dimensions/minecraft/the_end/region"),
        Dimension::Overworld | Dimension::Player => {
            save_dir.join("dimensions/minecraft/overworld/region")
        }
    };
    if modern.is_dir() {
        return modern;
    }
    match dimension {
        Dimension::Nether => save_dir.join("DIM-1").join("region"),
        Dimension::End => save_dir.join("DIM1").join("region"),
        Dimension::Overworld | Dimension::Player => save_dir.join("region"),
    }
}

fn parse_region_filename(name: &str) -> Option<[i32; 2]> {
    let rest = name.strip_prefix("r.")?.strip_suffix(".mca")?;
    let (rx, rz) = rest.split_once('.')?;
    Some([rx.parse().ok()?, rz.parse().ok()?])
}

const MAX_QUEUED_REGIONS: usize = 32;

/// Manages viewport-driven background Anvil `.mca` region decoding for the active local world.
pub struct RegionReader {
    generation: Arc<AtomicU64>,
    focus: Arc<AtomicI64>,
    active_bounds: Arc<Mutex<[i32; 4]>>,
    active_workers: Arc<AtomicUsize>,
    palette: Arc<RwLock<PaletteTable>>,
    current_key: Option<(u64, PathBuf, Dimension, Layer, u64)>,
    available: HashMap<[i32; 2], PathBuf>,
    in_flight: Arc<Mutex<HashSet<[i32; 2]>>>,
    completed: Arc<Mutex<HashMap<[i32; 2], (Option<[i32; 2]>, Instant)>>>,
    queue: Arc<Mutex<Vec<([i32; 2], PathBuf)>>>,
}

impl Default for RegionReader {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RegionStats {
    pub queued: usize,
    pub in_flight: usize,
    pub completed: usize,
    pub total: usize,
    pub active_workers: usize,
}

impl RegionReader {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            focus: Arc::new(AtomicI64::new(0)),
            active_bounds: Arc::new(Mutex::new([0, 0, 0, 0])),
            active_workers: Arc::new(AtomicUsize::new(0)),
            palette: Arc::new(RwLock::new(PaletteTable::default())),
            current_key: None,
            available: HashMap::new(),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            completed: Arc::new(Mutex::new(HashMap::new())),
            queue: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn palette(&self) -> &Arc<RwLock<PaletteTable>> {
        &self.palette
    }

    pub fn stats(&self) -> RegionStats {
        RegionStats {
            queued: self.queue.lock().unwrap_or_else(|e| e.into_inner()).len(),
            in_flight: self
                .in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            completed: self
                .completed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len(),
            total: self.available.len(),
            active_workers: self.active_workers.load(Ordering::Acquire),
        }
    }

    pub fn is_loading(&self) -> bool {
        self.active_workers.load(Ordering::Acquire) > 0
            && !self
                .in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
    }

    pub fn reset(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.current_key = None;
        self.available.clear();
        self.in_flight
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.completed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Ensure background region loading covers `visible_regions = [min_rx, max_rx, min_rz, max_rz]`.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        maps: &'static MapService,
        session: u64,
        save_dir: Option<&Path>,
        dimension: Dimension,
        layer: Layer,
        focus_chunk: [i32; 2],
        visible_regions: [i32; 4],
        palette_version: u64,
        min_y: i32,
    ) {
        self.focus.store(pack_chunk(focus_chunk), Ordering::Relaxed);
        *self.active_bounds.lock().unwrap_or_else(|e| e.into_inner()) = visible_regions;
        let Some(save_dir) = save_dir else {
            if self.current_key.is_some() {
                self.reset();
            }
            return;
        };
        let key = (
            session,
            save_dir.to_path_buf(),
            dimension,
            layer,
            palette_version,
        );
        if self.current_key.as_ref() != Some(&key) {
            self.reset();
            self.current_key = Some(key);
            let region_dir = region_dir_for(save_dir, dimension);
            if let Ok(entries) = std::fs::read_dir(&region_dir) {
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let Some(name) = file_name.to_str() else {
                        continue;
                    };
                    if let Some(coords) = parse_region_filename(name) {
                        self.available.insert(coords, entry.path());
                    }
                }
            }
        }
        if self.available.is_empty() {
            return;
        }

        let [min_rx, max_rx, min_rz, max_rz] = visible_regions;
        let focus_region = [focus_chunk[0].div_euclid(32), focus_chunk[1].div_euclid(32)];

        // Prune queued regions that are now off-screen so workers immediately follow the camera.
        {
            let mut guard = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|(rc, _)| {
                let keep = rc[0] >= min_rx.saturating_sub(1)
                    && rc[0] <= max_rx.saturating_add(1)
                    && rc[1] >= min_rz.saturating_sub(1)
                    && rc[1] <= max_rz.saturating_add(1);
                if !keep {
                    flight.remove(rc);
                }
                keep
            });
        }

        // Collect nearest visible regions that are missing or were evicted from RAM.
        let now = Instant::now();
        let mut candidates: Vec<(i64, [i32; 2], PathBuf)> = Vec::new();
        {
            let flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            let completed = self.completed.lock().unwrap_or_else(|e| e.into_inner());
            for (&rc, path) in &self.available {
                if rc[0] < min_rx || rc[0] > max_rx || rc[1] < min_rz || rc[1] > max_rz {
                    continue;
                }
                if flight.contains(&rc) {
                    continue;
                }
                if let Some((sample, finished_at)) = completed.get(&rc) {
                    match sample {
                        None => continue,
                        Some(_) if now.duration_since(*finished_at) < REGION_RECHECK_COOLDOWN => {
                            continue;
                        }
                        Some(chunk) if maps.contains(dimension, layer, *chunk) => continue,
                        Some(_) => {}
                    }
                }
                let dx = i64::from(rc[0] - focus_region[0]);
                let dz = i64::from(rc[1] - focus_region[1]);
                candidates.push((dx * dx + dz * dz, rc, path.clone()));
            }
        }
        if candidates.is_empty() {
            return;
        }
        candidates.sort_unstable_by_key(|c| c.0);

        let queued_now = {
            let mut guard = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            let room = MAX_QUEUED_REGIONS.saturating_sub(guard.len());
            for (_, rc, path) in candidates.into_iter().take(room) {
                if flight.insert(rc) {
                    guard.push((rc, path));
                }
            }
            guard.len()
        };
        if queued_now == 0 {
            return;
        }

        let max_workers = thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        let active = self.active_workers.load(Ordering::Acquire);
        let need = max_workers.saturating_sub(active).min(queued_now);
        let my_gen = self.generation.load(Ordering::Acquire);

        for idx in 0..need {
            let generation = Arc::clone(&self.generation);
            let focus = Arc::clone(&self.focus);
            let active_bounds = Arc::clone(&self.active_bounds);
            let active_workers = Arc::clone(&self.active_workers);
            let in_flight = Arc::clone(&self.in_flight);
            let completed = Arc::clone(&self.completed);
            let palette = Arc::clone(&self.palette);
            let queue = Arc::clone(&self.queue);
            active_workers.fetch_add(1, Ordering::AcqRel);
            let _ = thread::Builder::new()
                .name(format!("mwwr-region-{idx}"))
                .spawn(move || {
                    struct ActiveGuard(Arc<AtomicUsize>);
                    impl Drop for ActiveGuard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    let _guard = ActiveGuard(active_workers);

                    loop {
                        if generation.load(Ordering::Acquire) != my_gen {
                            break;
                        }
                        let focus_chunk = unpack_chunk(focus.load(Ordering::Relaxed));
                        let focus_region =
                            [focus_chunk[0].div_euclid(32), focus_chunk[1].div_euclid(32)];
                        let next = {
                            let mut guard = queue.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.is_empty() {
                                None
                            } else {
                                let mut best = 0usize;
                                let mut best_dist = i64::MAX;
                                for (i, (rc, _)) in guard.iter().enumerate() {
                                    let dx = i64::from(rc[0] - focus_region[0]);
                                    let dz = i64::from(rc[1] - focus_region[1]);
                                    let d = dx * dx + dz * dz;
                                    if d < best_dist {
                                        best_dist = d;
                                        best = i;
                                    }
                                }
                                Some(guard.swap_remove(best))
                            }
                        };
                        let Some((rc, path)) = next else {
                            break;
                        };
                        let (first_chunk, aborted) = process_region_file(
                            &path,
                            rc,
                            maps,
                            session,
                            dimension,
                            layer,
                            min_y,
                            &generation,
                            my_gen,
                            &focus,
                            &active_bounds,
                            &palette,
                        );
                        if !aborted && generation.load(Ordering::Acquire) == my_gen {
                            completed
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(rc, (first_chunk, Instant::now()));
                        }
                        in_flight
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&rc);
                    }
                });
        }
    }
}

/// Decode an entire `.mca` region buffer chunk-by-chunk around `focus_chunk`.
fn visit_region_bytes(
    bytes: &[u8],
    region: [i32; 2],
    layer: Layer,
    min_y: i32,
    focus_chunk: [i32; 2],
    palette: &RwLock<PaletteTable>,
    mut should_skip: impl FnMut([i32; 2]) -> bool,
    mut should_abort: impl FnMut() -> bool,
    mut on_tile: impl FnMut([i32; 2], Tile) -> bool,
) {
    if bytes.len() < SECTOR_BYTES * 2 {
        return;
    }

    let base_cx = region[0] * 32;
    let base_cz = region[1] * 32;
    let mut entries: Vec<([i32; 2], usize, usize, i64)> = Vec::with_capacity(256);
    for local_z in 0..32_i32 {
        for local_x in 0..32_i32 {
            let idx = (local_x + local_z * 32) as usize;
            let off = idx * 4;
            let sector_offset = ((bytes[off] as usize) << 16)
                | ((bytes[off + 1] as usize) << 8)
                | (bytes[off + 2] as usize);
            let sector_count = bytes[off + 3] as usize;
            if sector_offset < 2 || sector_count == 0 {
                continue;
            }
            let byte_offset = sector_offset * SECTOR_BYTES;
            if byte_offset + 5 > bytes.len() {
                continue;
            }
            let cx = base_cx + local_x;
            let cz = base_cz + local_z;
            let dx = i64::from(cx - focus_chunk[0]);
            let dz = i64::from(cz - focus_chunk[1]);
            entries.push((
                [cx, cz],
                byte_offset,
                sector_count * SECTOR_BYTES,
                dx * dx + dz * dz,
            ));
        }
    }
    entries.sort_unstable_by_key(|e| e.3);

    let mut decompressed = Vec::with_capacity(64 * 1024);
    for (chunk, byte_offset, max_len, _) in entries {
        if should_abort() {
            return;
        }
        if should_skip(chunk) {
            continue;
        }
        let chunk_len = u32::from_be_bytes([
            bytes[byte_offset],
            bytes[byte_offset + 1],
            bytes[byte_offset + 2],
            bytes[byte_offset + 3],
        ]) as usize;
        if chunk_len < 2 || chunk_len > MAX_CHUNK_COMPRESSED {
            continue;
        }
        let compression = bytes[byte_offset + 4];
        let payload_start = byte_offset + 5;
        let payload_len = chunk_len - 1;
        let payload_end = payload_start.saturating_add(payload_len);
        if payload_end > bytes.len() || payload_len > max_len {
            continue;
        }
        let compressed = &bytes[payload_start..payload_end];
        decompressed.clear();
        let ok = match compression {
            1 => GzDecoder::new(compressed)
                .take(MAX_CHUNK_UNCOMPRESSED as u64)
                .read_to_end(&mut decompressed)
                .is_ok(),
            2 => ZlibDecoder::new(compressed)
                .take(MAX_CHUNK_UNCOMPRESSED as u64)
                .read_to_end(&mut decompressed)
                .is_ok(),
            3 => {
                decompressed.extend_from_slice(compressed);
                true
            }
            _ => false,
        };
        if !ok || decompressed.is_empty() {
            continue;
        }
        let Some(nbt) = parse_chunk_nbt(&decompressed) else {
            continue;
        };
        if nbt.sections.is_empty() {
            continue;
        }
        let Some(tile) = decode_chunk_tile(&nbt, chunk, min_y, layer, palette) else {
            continue;
        };
        if !on_tile(chunk, tile) {
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_region_file(
    path: &Path,
    region: [i32; 2],
    maps: &MapService,
    session: u64,
    dimension: Dimension,
    layer: Layer,
    min_y: i32,
    generation: &AtomicU64,
    my_gen: u64,
    focus: &AtomicI64,
    active_bounds: &Mutex<[i32; 4]>,
    palette: &RwLock<PaletteTable>,
) -> (Option<[i32; 2]>, bool) {
    let Ok(bytes) = std::fs::read(path) else {
        return (None, false);
    };
    let focus_chunk = unpack_chunk(focus.load(Ordering::Relaxed));
    let first_chunk: std::cell::Cell<Option<[i32; 2]>> = std::cell::Cell::new(None);
    let aborted = std::cell::Cell::new(false);
    visit_region_bytes(
        &bytes,
        region,
        layer,
        min_y,
        focus_chunk,
        palette,
        |chunk| {
            if first_chunk.get().is_none() {
                first_chunk.set(Some(chunk));
            }
            maps.contains(dimension, layer, chunk)
        },
        || {
            if generation.load(Ordering::Acquire) != my_gen {
                aborted.set(true);
                return true;
            }
            let b = *active_bounds.lock().unwrap_or_else(|e| e.into_inner());
            let out_of_view = region[0] < b[0].saturating_sub(1)
                || region[0] > b[1].saturating_add(1)
                || region[1] < b[2].saturating_sub(1)
                || region[1] > b[3].saturating_add(1);
            if out_of_view {
                aborted.set(true);
            }
            out_of_view
        },
        |chunk, tile| {
            if first_chunk.get().is_none() {
                first_chunk.set(Some(chunk));
            }
            let ok = maps.submit_ready(session, dimension, layer, chunk, tile);
            if !ok {
                aborted.set(true);
            }
            ok
        },
    );
    (first_chunk.get(), aborted.get())
}

struct NbtSection {
    y: i32,
    block_palette: Vec<String>,
    block_data: Vec<i64>,
    biome_palette: Vec<String>,
    biome_data: Vec<i64>,
}

struct ChunkNbt {
    sections: Vec<NbtSection>,
}

fn decode_chunk_tile(
    nbt: &ChunkNbt,
    chunk: [i32; 2],
    min_y: i32,
    layer: Layer,
    palette_lock: &RwLock<PaletteTable>,
) -> Option<Tile> {
    let table = palette_lock.read().unwrap_or_else(|e| e.into_inner());
    struct ResolvedSection<'a> {
        y: i32,
        blocks: Vec<PaletteBlock>,
        block_bits: usize,
        block_mask: u64,
        block_per_long: usize,
        block_data: &'a [i64],
        all_air: bool,
        biomes: Vec<Arc<str>>,
        biome_bits: usize,
        biome_mask: u64,
        biome_per_long: usize,
        biome_data: &'a [i64],
    }

    impl ResolvedSection<'_> {
        fn block_at(&self, lx: usize, ly: usize, lz: usize) -> &PaletteBlock {
            if self.blocks.is_empty() {
                static AIR: std::sync::OnceLock<PaletteBlock> = std::sync::OnceLock::new();
                return AIR.get_or_init(PaletteBlock::air);
            }
            if self.blocks.len() == 1 || self.block_data.is_empty() {
                return &self.blocks[0];
            }
            let idx = (ly << 8) | (lz << 4) | lx;
            let long_idx = idx / self.block_per_long;
            let bit_off = (idx % self.block_per_long) * self.block_bits;
            let palette_idx = self
                .block_data
                .get(long_idx)
                .map_or(0, |&v| ((v as u64 >> bit_off) & self.block_mask) as usize);
            self.blocks.get(palette_idx).unwrap_or(&self.blocks[0])
        }

        fn biome_at(&self, lx: usize, ly: usize, lz: usize) -> Option<&Arc<str>> {
            if self.biomes.is_empty() {
                return None;
            }
            if self.biomes.len() == 1 || self.biome_data.is_empty() {
                return Some(&self.biomes[0]);
            }
            let idx = ((ly >> 2) << 4) | ((lz >> 2) << 2) | (lx >> 2);
            let long_idx = idx / self.biome_per_long;
            let bit_off = (idx % self.biome_per_long) * self.biome_bits;
            let palette_idx = self
                .biome_data
                .get(long_idx)
                .map_or(0, |&v| ((v as u64 >> bit_off) & self.biome_mask) as usize);
            self.biomes.get(palette_idx).or_else(|| self.biomes.first())
        }
    }

    let mut sections: Vec<ResolvedSection> = Vec::with_capacity(nbt.sections.len());
    for s in &nbt.sections {
        if s.block_palette.is_empty() {
            continue;
        }
        let blocks: Vec<PaletteBlock> = s
            .block_palette
            .iter()
            .map(|name| table.resolve_entry(name))
            .collect();
        let all_air = blocks.iter().all(|b| b.air);
        let block_bits = bits_for_palette(blocks.len(), 4);
        let block_per_long = (64 / block_bits).max(1);
        let block_mask = (1u64 << block_bits) - 1;

        let biomes: Vec<Arc<str>> = s
            .biome_palette
            .iter()
            .map(|b| Arc::from(b.as_str()))
            .collect();
        let biome_bits = bits_for_palette(biomes.len(), 1);
        let biome_per_long = (64 / biome_bits).max(1);
        let biome_mask = (1u64 << biome_bits) - 1;

        sections.push(ResolvedSection {
            y: s.y,
            blocks,
            block_bits,
            block_mask,
            block_per_long,
            block_data: &s.block_data,
            all_air,
            biomes,
            biome_bits,
            biome_mask,
            biome_per_long,
            biome_data: &s.biome_data,
        });
    }
    if sections.is_empty() {
        return None;
    }
    sections.sort_unstable_by_key(|s| s.y);
    let min_sec = sections[0].y;
    let max_sec = sections[sections.len() - 1].y;
    let span = (max_sec - min_sec + 1) as usize;
    let mut by_y: Vec<Option<usize>> = vec![None; span];
    for (i, s) in sections.iter().enumerate() {
        by_y[(s.y - min_sec) as usize] = Some(i);
    }

    // Compute per-column top height (first air above highest non-air block).
    let mut tops = [min_y; 256];
    let mut any_solid = false;
    for lz in 0..16 {
        for lx in 0..16 {
            let mut found = min_y;
            'sec: for sec in sections.iter().rev() {
                if sec.all_air {
                    continue;
                }
                for ly in (0..16).rev() {
                    let b = sec.block_at(lx, ly, lz);
                    if !b.air {
                        found = sec.y * 16 + ly as i32 + 1;
                        any_solid = true;
                        break 'sec;
                    }
                }
            }
            tops[lz * 16 + lx] = found;
        }
    }
    if !any_solid {
        return None;
    }

    let base_x = chunk[0] * 16;
    let base_z = chunk[1] * 16;
    let mut seen_biomes: HashSet<Arc<str>> = HashSet::new();
    let tile = sample_with_biomes(
        |wx, y, wz| {
            let sec_y = y.div_euclid(16);
            if sec_y < min_sec || sec_y > max_sec {
                return Block {
                    air: true,
                    ..Block::default()
                };
            }
            let Some(si) = by_y[(sec_y - min_sec) as usize] else {
                return Block {
                    air: true,
                    ..Block::default()
                };
            };
            let sec = &sections[si];
            if sec.all_air {
                return Block {
                    air: true,
                    ..Block::default()
                };
            }
            let lx = (wx - base_x).clamp(0, 15) as usize;
            let ly = y.rem_euclid(16) as usize;
            let lz = (wz - base_z).clamp(0, 15) as usize;
            let entry = sec.block_at(lx, ly, lz);
            if entry.air {
                return Block {
                    air: true,
                    ..Block::default()
                };
            }
            let biome = sec.biome_at(lx, ly, lz).map(Arc::as_ref);
            let rgb = table.tinted_rgb(entry, biome);
            Block {
                rgb,
                air: false,
                alpha: entry.alpha,
                hidden: entry.hidden,
                water: entry.water,
                aquatic: entry.aquatic.then_some(rgb),
                portal: entry.portal,
            }
        },
        |wx, wz| {
            let lx = (wx - base_x).clamp(0, 15) as usize;
            let lz = (wz - base_z).clamp(0, 15) as usize;
            tops[lz * 16 + lx]
        },
        chunk,
        min_y,
        layer,
        |[wx, y, wz]| {
            let sec_y = y.div_euclid(16);
            if sec_y < min_sec || sec_y > max_sec {
                return None;
            }
            let si = by_y[(sec_y - min_sec) as usize]?;
            let lx = (wx - base_x).clamp(0, 15) as usize;
            let ly = y.rem_euclid(16) as usize;
            let lz = (wz - base_z).clamp(0, 15) as usize;
            let b = sections[si].biome_at(lx, ly, lz)?;
            if let Some(existing) = seen_biomes.get(b) {
                Some(Arc::clone(existing))
            } else {
                seen_biomes.insert(Arc::clone(b));
                Some(Arc::clone(b))
            }
        },
    );
    Some(tile)
}

fn bits_for_palette(len: usize, min_bits: usize) -> usize {
    if len <= 1 {
        return min_bits;
    }
    let needed = (usize::BITS - (len - 1).leading_zeros()) as usize;
    needed.max(min_bits)
}

// ---------------------------------------------------------------------------
// Minimal, zero-dependency streaming NBT parser for Minecraft Anvil chunks
// ---------------------------------------------------------------------------

struct NbtCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> NbtCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn read_i8(&mut self) -> Option<i8> {
        Some(self.read_u8()? as i8)
    }

    fn read_u16(&mut self) -> Option<u16> {
        let s = self.data.get(self.pos..self.pos + 2)?;
        self.pos += 2;
        Some(u16::from_be_bytes([s[0], s[1]]))
    }

    fn read_i32(&mut self) -> Option<i32> {
        let s = self.data.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn read_i64(&mut self) -> Option<i64> {
        let s = self.data.get(self.pos..self.pos + 8)?;
        self.pos += 8;
        Some(i64::from_be_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        let end = self.pos.checked_add(n)?;
        if end > self.data.len() {
            return None;
        }
        self.pos = end;
        Some(())
    }

    fn read_str(&mut self) -> Option<&'a str> {
        let len = self.read_u16()? as usize;
        let s = self.data.get(self.pos..self.pos + len)?;
        self.pos += len;
        std::str::from_utf8(s).ok()
    }

    fn read_long_array(&mut self) -> Option<Vec<i64>> {
        let count = self.read_i32()?;
        if count < 0 || count > 65536 {
            return None;
        }
        let count = count as usize;
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.read_i64()?);
        }
        Some(out)
    }

    fn skip_payload(&mut self, tag: u8, depth: usize) -> Option<()> {
        if depth > 64 {
            return None;
        }
        match tag {
            0 => Some(()),
            1 => self.skip(1),
            2 => self.skip(2),
            3 | 5 => self.skip(4),
            4 | 6 => self.skip(8),
            7 => {
                let len = self.read_i32()?;
                if len < 0 {
                    return None;
                }
                self.skip(len as usize)
            }
            8 => {
                let len = self.read_u16()? as usize;
                self.skip(len)
            }
            9 => {
                let elem_tag = self.read_u8()?;
                let len = self.read_i32()?;
                if len < 0 {
                    return None;
                }
                match elem_tag {
                    1 => self.skip(len as usize),
                    2 => self.skip((len as usize).checked_mul(2)?),
                    3 | 5 => self.skip((len as usize).checked_mul(4)?),
                    4 | 6 => self.skip((len as usize).checked_mul(8)?),
                    _ => {
                        for _ in 0..len {
                            self.skip_payload(elem_tag, depth + 1)?;
                        }
                        Some(())
                    }
                }
            }
            10 => loop {
                let child = self.read_u8()?;
                if child == 0 {
                    return Some(());
                }
                let name_len = self.read_u16()? as usize;
                self.skip(name_len)?;
                self.skip_payload(child, depth + 1)?;
            },
            11 => {
                let len = self.read_i32()?;
                if len < 0 {
                    return None;
                }
                self.skip((len as usize).checked_mul(4)?)
            }
            12 => {
                let len = self.read_i32()?;
                if len < 0 {
                    return None;
                }
                self.skip((len as usize).checked_mul(8)?)
            }
            _ => None,
        }
    }
}

fn parse_chunk_nbt(bytes: &[u8]) -> Option<ChunkNbt> {
    let mut cur = NbtCursor::new(bytes);
    let root_tag = cur.read_u8()?;
    if root_tag != 10 {
        return None;
    }
    let _root_name = cur.read_str()?;
    let mut sections = Vec::new();
    loop {
        let tag = cur.read_u8()?;
        if tag == 0 {
            break;
        }
        let name = cur.read_str()?;
        if tag == 9 && name == "sections" {
            sections = parse_sections_list(&mut cur)?;
        } else {
            cur.skip_payload(tag, 0)?;
        }
    }
    Some(ChunkNbt { sections })
}

fn parse_sections_list(cur: &mut NbtCursor<'_>) -> Option<Vec<NbtSection>> {
    let elem_tag = cur.read_u8()?;
    let len = cur.read_i32()?;
    if len <= 0 || elem_tag != 10 || len > 128 {
        if len > 0 {
            for _ in 0..len {
                cur.skip_payload(elem_tag, 1)?;
            }
        }
        return Some(Vec::new());
    }
    let mut out = Vec::with_capacity(len as usize);
    for _ in 0..len {
        let mut y: Option<i32> = None;
        let mut block_palette = Vec::new();
        let mut block_data = Vec::new();
        let mut biome_palette = Vec::new();
        let mut biome_data = Vec::new();
        loop {
            let tag = cur.read_u8()?;
            if tag == 0 {
                break;
            }
            let name = cur.read_str()?;
            match (tag, name) {
                (1, "Y") => y = Some(i32::from(cur.read_i8()?)),
                (10, "block_states") => {
                    let (p, d) = parse_block_states_compound(cur)?;
                    block_palette = p;
                    block_data = d;
                }
                (10, "biomes") => {
                    let (p, d) = parse_biomes_compound(cur)?;
                    biome_palette = p;
                    biome_data = d;
                }
                _ => cur.skip_payload(tag, 1)?,
            }
        }
        if let Some(y) = y
            && !block_palette.is_empty()
        {
            out.push(NbtSection {
                y,
                block_palette,
                block_data,
                biome_palette,
                biome_data,
            });
        }
    }
    Some(out)
}

fn parse_block_states_compound(cur: &mut NbtCursor<'_>) -> Option<(Vec<String>, Vec<i64>)> {
    let mut palette = Vec::new();
    let mut data = Vec::new();
    loop {
        let tag = cur.read_u8()?;
        if tag == 0 {
            break;
        }
        let name = cur.read_str()?;
        match (tag, name) {
            (9, "palette") => {
                let elem_tag = cur.read_u8()?;
                let len = cur.read_i32()?;
                if elem_tag == 8 && len > 0 && len <= 4096 {
                    // MC 1.21.5+ / 26.3 compact string palette.
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        let raw = cur.read_str()?;
                        let name = raw.split('[').next().unwrap_or(raw);
                        palette.push(name.to_owned());
                    }
                } else if elem_tag == 10 && len > 0 && len <= 4096 {
                    // Classic Anvil `{ Name: ... }` and MC 1.21.5+ heterogeneous list `{ "": ... }`.
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        let mut block_name = String::new();
                        loop {
                            let ctag = cur.read_u8()?;
                            if ctag == 0 {
                                break;
                            }
                            let cname = cur.read_str()?;
                            if ctag == 8 && (cname == "Name" || cname.is_empty()) {
                                let raw = cur.read_str()?;
                                block_name = raw.split('[').next().unwrap_or(raw).to_owned();
                            } else {
                                cur.skip_payload(ctag, 2)?;
                            }
                        }
                        palette.push(block_name);
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        cur.skip_payload(elem_tag, 2)?;
                    }
                }
            }
            (12, "data") => data = cur.read_long_array()?,
            _ => cur.skip_payload(tag, 2)?,
        }
    }
    Some((palette, data))
}

fn parse_biomes_compound(cur: &mut NbtCursor<'_>) -> Option<(Vec<String>, Vec<i64>)> {
    let mut palette = Vec::new();
    let mut data = Vec::new();
    loop {
        let tag = cur.read_u8()?;
        if tag == 0 {
            break;
        }
        let name = cur.read_str()?;
        match (tag, name) {
            (9, "palette") => {
                let elem_tag = cur.read_u8()?;
                let len = cur.read_i32()?;
                if elem_tag == 8 && len > 0 && len <= 256 {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        palette.push(cur.read_str()?.to_owned());
                    }
                } else if elem_tag == 10 && len > 0 && len <= 256 {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        let mut biome_name = String::new();
                        loop {
                            let ctag = cur.read_u8()?;
                            if ctag == 0 {
                                break;
                            }
                            let cname = cur.read_str()?;
                            if ctag == 8 && (cname == "Name" || cname.is_empty()) {
                                biome_name = cur.read_str()?.to_owned();
                            } else {
                                cur.skip_payload(ctag, 2)?;
                            }
                        }
                        palette.push(biome_name);
                    }
                } else if len > 0 {
                    for _ in 0..len {
                        cur.skip_payload(elem_tag, 2)?;
                    }
                }
            }
            (12, "data") => data = cur.read_long_array()?,
            _ => cur.skip_payload(tag, 2)?,
        }
    }
    Some((palette, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_region_filenames() {
        assert_eq!(parse_region_filename("r.0.0.mca"), Some([0, 0]));
        assert_eq!(parse_region_filename("r.-3.12.mca"), Some([-3, 12]));
        assert_eq!(parse_region_filename("r.a.0.mca"), None);
        assert_eq!(parse_region_filename("level.dat"), None);
    }

    #[test]
    fn computes_palette_bit_widths() {
        assert_eq!(bits_for_palette(1, 4), 4);
        assert_eq!(bits_for_palette(16, 4), 4);
        assert_eq!(bits_for_palette(17, 4), 5);
        assert_eq!(bits_for_palette(1, 1), 1);
        assert_eq!(bits_for_palette(2, 1), 1);
        assert_eq!(bits_for_palette(3, 1), 2);
    }

    #[test]
    fn parses_mc_26_3_string_and_wrapped_compound_palettes() {
        fn put_str(buf: &mut Vec<u8>, s: &str) {
            buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        // Build a synthetic MC 26.3 chunk NBT with:
        // - Section Y=4: compact string palette (elem_tag=8) ["minecraft:air"]
        // - Section Y=3: heterogeneous compound palette (elem_tag=10) [{"": "minecraft:grass_block"}]
        let mut nbt = Vec::new();
        nbt.push(10); // root compound
        put_str(&mut nbt, "");
        nbt.push(9); // list "sections"
        put_str(&mut nbt, "sections");
        nbt.push(10); // list of compounds
        nbt.extend_from_slice(&2_i32.to_be_bytes());

        // Section 0: Y=4, all air via elem_tag=8 string palette
        nbt.push(1);
        put_str(&mut nbt, "Y");
        nbt.push(4);
        nbt.push(10);
        put_str(&mut nbt, "block_states");
        nbt.push(9);
        put_str(&mut nbt, "palette");
        nbt.push(8); // string list
        nbt.extend_from_slice(&1_i32.to_be_bytes());
        put_str(&mut nbt, "minecraft:air");
        nbt.push(0); // end block_states
        nbt.push(0); // end section 0

        // Section 1: Y=3, grass_block via elem_tag=10 wrapped string {"": "minecraft:grass_block"}
        nbt.push(1);
        put_str(&mut nbt, "Y");
        nbt.push(3);
        nbt.push(10);
        put_str(&mut nbt, "block_states");
        nbt.push(9);
        put_str(&mut nbt, "palette");
        nbt.push(10); // compound list
        nbt.extend_from_slice(&1_i32.to_be_bytes());
        nbt.push(8);
        put_str(&mut nbt, ""); // empty key wrapper!
        put_str(&mut nbt, "minecraft:grass_block");
        nbt.push(0); // end entry 0
        nbt.push(0); // end block_states
        nbt.push(10);
        put_str(&mut nbt, "biomes");
        nbt.push(9);
        put_str(&mut nbt, "palette");
        nbt.push(8);
        nbt.extend_from_slice(&1_i32.to_be_bytes());
        put_str(&mut nbt, "minecraft:plains");
        nbt.push(0); // end biomes
        nbt.push(0); // end section 1

        nbt.push(0); // end root

        let parsed = parse_chunk_nbt(&nbt).expect("chunk NBT should parse");
        assert_eq!(parsed.sections.len(), 2);
        let palette = RwLock::new(PaletteTable::default());
        let tile = decode_chunk_tile(&parsed, [0, 0], -64, Layer::Surface, &palette)
            .expect("chunk tile should decode");
        // Verify pixel 0 is green grass (NOT 0x707070 gray!) and height is 63 (Y=3*16+15).
        assert_eq!(tile.heights[0], 63);
        assert_eq!(tile.pixels[3], 255);
        assert!(
            tile.pixels[1] > tile.pixels[0] && tile.pixels[1] > tile.pixels[2],
            "expected green grass pixel, got {:?}",
            &tile.pixels[..4]
        );
        assert_ne!(&tile.pixels[..3], &[0x70, 0x70, 0x70]);
    }

    #[test]
    fn tinted_rgb_applies_biome_tint_without_double_tinting() {
        let mut table = PaletteTable::default();
        let grass = table.resolve_public("minecraft:grass_block");
        assert_eq!(grass.tint, TintKind::Grass);
        let plains = table.tinted_rgb(&grass, Some("minecraft:plains"));
        let [r, g, b] = plains.to_be_bytes()[1..].try_into().unwrap();
        assert!(
            g > r && g > b && g > 0x80,
            "expected bright grass green, got #{plains:06x}"
        );

        let desert = table.tinted_rgb(&grass, Some("minecraft:desert"));
        assert_ne!(plains, desert);

        // Fixed-tint leaves (spruce & birch) must resolve to green, never grayscale.
        let spruce = table.resolve_public("minecraft:spruce_leaves");
        assert_eq!(spruce.tint, TintKind::Fixed(0x61_9961));
        let spruce_rgb = table.tinted_rgb(&spruce, Some("minecraft:taiga"));
        let [sr, sg, sb] = spruce_rgb.to_be_bytes()[1..].try_into().unwrap();
        assert!(
            sg > sr && sg > sb,
            "expected green spruce leaves, got #{spruce_rgb:06x}"
        );

        // Resource-pack grayscale PNGs with Fixed / DryFoliage tints must also stay coloured.
        table.insert_block(
            "minecraft:birch_leaves".to_owned(),
            PaletteBlock {
                rgb: 0x888888,
                alpha: 0,
                water: false,
                air: false,
                hidden: false,
                aquatic: false,
                portal: None,
                tint: TintKind::Fixed(0x80_a755),
            },
        );
        let birch = table.resolve_public("minecraft:birch_leaves");
        let birch_rgb = table.tinted_rgb(&birch, Some("minecraft:birch_forest"));
        let [br, bg, bb] = birch_rgb.to_be_bytes()[1..].try_into().unwrap();
        assert!(
            bg > br && bg > bb,
            "expected green birch leaves from grayscale PNG, got #{birch_rgb:06x}"
        );

        table.insert_block(
            "minecraft:leaf_litter".to_owned(),
            PaletteBlock {
                rgb: 0x888888,
                alpha: 0,
                water: false,
                air: false,
                hidden: false,
                aquatic: false,
                portal: None,
                tint: TintKind::DryFoliage,
            },
        );
        let dry = table.resolve_public("minecraft:leaf_litter");
        let dry_rgb = table.tinted_rgb(&dry, Some("minecraft:forest"));
        let [dr, _dg, db] = dry_rgb.to_be_bytes()[1..].try_into().unwrap();
        assert!(
            dr > db,
            "expected warm dry foliage tint, got #{dry_rgb:06x}"
        );

        // Untinted cherry leaves keep their raw pink texture colour.
        let cherry = table.resolve_public("minecraft:cherry_leaves");
        assert_eq!(cherry.tint, TintKind::None);
        assert_eq!(
            table.tinted_rgb(&cherry, Some("minecraft:cherry_grove")),
            cherry.rgb
        );
    }

    #[test]
    fn verify_real_mca_when_env_set() {
        let Some(path) = std::env::var_os("MWWR_VERIFY_MCA") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("read real .mca file");
        let palette = RwLock::new(PaletteTable::default());
        let started = std::time::Instant::now();
        let mut chunks = 0usize;
        let mut solid_gray_chunks = 0usize;
        let mut non_gray_pixels = 0usize;
        let mut gray_pixels = 0usize;
        let mut sample_colors = Vec::new();
        visit_region_bytes(
            &bytes,
            [-1, 0],
            Layer::Surface,
            -64,
            [-16, 16],
            &palette,
            |_| false,
            || false,
            |chunk, tile| {
                chunks += 1;
                let mut chunk_non_gray = 0usize;
                for px in tile.pixels.chunks_exact(4) {
                    if px[3] > 0 {
                        if px[0] == 0x70 && px[1] == 0x70 && px[2] == 0x70 {
                            gray_pixels += 1;
                        } else {
                            non_gray_pixels += 1;
                            chunk_non_gray += 1;
                        }
                    }
                }
                if chunk_non_gray == 0 {
                    solid_gray_chunks += 1;
                }
                if sample_colors.len() < 5 {
                    sample_colors.push((
                        chunk,
                        [
                            tile.pixels[0],
                            tile.pixels[1],
                            tile.pixels[2],
                            tile.pixels[3],
                        ],
                        tile.heights[0],
                    ));
                }
                true
            },
        );
        let elapsed_ms = started.elapsed().as_millis();
        eprintln!(
            "MWWR_VERIFY_MCA: chunks={chunks} elapsed={elapsed_ms}ms solid_gray_chunks={solid_gray_chunks} non_gray_px={non_gray_pixels} gray_px={gray_pixels} samples={sample_colors:?}"
        );
        assert!(chunks > 0, "expected decoded chunks > 0");
        assert_eq!(
            solid_gray_chunks, 0,
            "no chunk should decode as solid 0x707070 gray"
        );
        assert!(
            non_gray_pixels > gray_pixels * 4,
            "most pixels should have real terrain colors ({non_gray_pixels} vs {gray_pixels})"
        );
    }
}
