// SPDX-License-Identifier: GPL-3.0-only
//! Targeted, viewport-only, on-demand Anvil (`.mca`) chunk reader for already-generated
//! local chunks outside Horizon's client render distance that are not yet cached in `.mwwr`.
//!
//! Unlike bulk region streaming, this reader never loads full multi-megabyte `.mca` files
//! or scans off-screen regions: it caches only the 4 KiB chunk-location header per active
//! region file (max 32 headers = 128 KiB), seeks directly to the exact 4–16 KiB chunk
//! sector for missing visible chunks while zoomed in (`bpp <= 8.0`), decodes them using
//! the live resource-pack palette, and submits them via `submit_ready_if_missing` so they
//! persist in `.mwwr` permanently while keeping RAM strictly within `cache_ram_mib`.
use crate::{
    runtime::{
        Dimension,
        maps::{
            Layer, MapBlock, Portal, Service as MapService, Tile, flat_cover, hidden_ground_cover,
            is_aquatic_plant, sample_with_biomes,
        },
    },
    sampler::{
        BiomeTints, TintKind, biome_tint, fallback_block_color, infer_tint_from_name, is_air_name,
        multiply_rgb, portal_kind, translucent_alpha,
    },
};
use flate2::read::{GzDecoder, ZlibDecoder};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const SECTOR_BYTES: usize = 4096;
const MAX_CHUNK_COMPRESSED: usize = 4 * 1024 * 1024;
const MAX_CHUNK_UNCOMPRESSED: usize = 16 * 1024 * 1024;
const MAX_QUEUED_CHUNKS: usize = 256;
const MAX_CACHED_HEADERS: usize = 256;
const REGION_DIR_TTL: Duration = Duration::from_secs(5);
const ABSENT_RECHECK_COOLDOWN: Duration = Duration::from_secs(10);
const SUBMIT_COOLDOWN: Duration = Duration::from_secs(2);
const MAX_SEEN_ENTRIES: usize = 32768;
/// Save chunks read per second in the background ([`Backfill`]), and how many
/// may queue at once: well below one core, so playing stays smooth.
const BACKFILL_RATE: f64 = 256.0;
const BACKFILL_BURST: f64 = 64.0;
const BACKFILL_QUEUE: usize = 32;

/// How far the server got with a chunk, from its save `status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// `full`: finished, so the player had it loaded.
    Full,
    /// Decorated (trees, snow layer) but never made `full`.
    Decorated,
}

/// A chunk the map draws, by its save `status`. An earlier one is never read:
/// `terrain` (noise, surface and carvers), the outermost ring of a save, has
/// no trees and no snow layer yet, so the far terrain draws there.
fn chunk_stage(status: &str) -> Option<Stage> {
    match status.strip_prefix("minecraft:").unwrap_or(status) {
        "full" => Some(Stage::Full),
        "spawn" | "light" | "initialize_light" | "features" | "postprocessed" => {
            Some(Stage::Decorated)
        }
        _ => None,
    }
}

/// Which chunks of the save the reader draws; follows the far-terrain option.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SaveChunks {
    /// Far terrain off: only `full` chunks, those the player had loaded, so
    /// the map ends at the explored edge, as Xaero's world map does.
    Finished,
    /// Far terrain on: every decorated chunk too, those with their trees and
    /// snow that the player never had loaded.
    Generated,
}

impl SaveChunks {
    pub fn for_far_terrain(on: bool) -> Self {
        if on { Self::Generated } else { Self::Finished }
    }

    fn accepts(self, stage: Stage) -> bool {
        match stage {
            Stage::Full => true,
            Stage::Decorated => self == Self::Generated,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PaletteEntry {
    pub rgb: u32,
    pub alpha: u8,
    pub water: bool,
    pub air: bool,
    pub hidden: bool,
    pub aquatic: bool,
    pub portal: Option<Portal>,
    pub tint: TintKind,
    /// Drawn, but adds no height to the relief ([`flat_cover`]).
    pub flat: bool,
}

impl PaletteEntry {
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
            flat: false,
        }
    }
}

/// The block colours and biome colours `Sampler` works out up front
/// (`warm_palette`, `ensure_biome_tints`), shared with the `.mca` worker
/// threads, which have no host to ask.
#[derive(Default)]
pub struct SharedPalette {
    blocks: HashMap<String, PaletteEntry>,
    biome_tints: HashMap<String, BiomeTints>,
}

impl SharedPalette {
    /// A block's colour by name; the first one given stays (its default
    /// state's, which the sampler names first).
    pub fn insert_block(&mut self, name: String, entry: PaletteEntry) {
        self.blocks.entry(name).or_insert(entry);
    }

    pub(crate) fn set_biome_tints(&mut self, colors: HashMap<String, BiomeTints>) {
        self.biome_tints = colors;
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
        self.biome_tints.clear();
    }

    fn resolve(&self, name: &str) -> PaletteEntry {
        if let Some(entry) = self.blocks.get(name) {
            return entry.clone();
        }
        let rgb = fallback_block_color(name).unwrap_or(0x7a7a7a);
        PaletteEntry {
            rgb,
            alpha: translucent_alpha(name),
            water: matches!(name, "minecraft:water" | "minecraft:bubble_column"),
            air: is_air_name(name),
            hidden: hidden_ground_cover(name, &[]),
            aquatic: is_aquatic_plant(name),
            portal: portal_kind(name),
            tint: infer_tint_from_name(name, rgb),
            flat: flat_cover(name),
        }
    }

    /// A block's colour in `biome` at block column `at`, as `Sampler` gives
    /// the loaded chunks and the far tiles theirs.
    fn tinted_rgb(&self, entry: &PaletteEntry, biome: Option<&str>, at: [i32; 2]) -> u32 {
        let biome_name = biome.unwrap_or("minecraft:plains");
        if entry.water {
            return biome_tint(&self.biome_tints, TintKind::Water, biome_name, at);
        }
        match entry.tint {
            TintKind::None => entry.rgb,
            TintKind::Fixed(fixed) => multiply_rgb(entry.rgb, fixed),
            kind => multiply_rgb(
                entry.rgb,
                biome_tint(&self.biome_tints, kind, biome_name, at),
            ),
        }
    }
}

struct CachedHeader {
    mtime: Option<SystemTime>,
    /// 1024 big-endian location words from bytes 0..4096 of `r.x.z.mca`.
    locations: Option<[u32; 1024]>,
    checked_at: Instant,
}

#[derive(Default)]
struct HeaderCache {
    entries: HashMap<PathBuf, CachedHeader>,
    order: VecDeque<PathBuf>,
}

impl HeaderCache {
    /// Fast in-memory lookup (no disk I/O while holding the shared lock).
    /// Returns `Some(entry_opt)` if cached and fresh, or `None` if the caller
    /// should stat/read the `.mca` header outside the lock and call `store`.
    fn lookup(&self, path: &Path, lx: usize, lz: usize, now: Instant) -> Option<Option<u32>> {
        let entry = self.entries.get(path)?;
        let ttl = if entry.locations.is_some() {
            Duration::from_secs(2)
        } else {
            ABSENT_RECHECK_COOLDOWN
        };
        if now.duration_since(entry.checked_at) < ttl {
            return Some(entry.locations.map(|locs| locs[lz * 32 + lx]));
        }
        None
    }

    fn cached_mtime(&self, path: &Path) -> Option<(Option<SystemTime>, Option<[u32; 1024]>)> {
        let entry = self.entries.get(path)?;
        Some((entry.mtime, entry.locations))
    }

    fn store(
        &mut self,
        path: &Path,
        mtime: Option<SystemTime>,
        locations: Option<[u32; 1024]>,
        now: Instant,
    ) {
        if !self.entries.contains_key(path) {
            while self.entries.len() >= MAX_CACHED_HEADERS {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(path.to_path_buf());
        }
        self.entries.insert(
            path.to_path_buf(),
            CachedHeader {
                mtime,
                locations,
                checked_at: now,
            },
        );
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    fn location(&mut self, path: &Path, lx: usize, lz: usize) -> Option<u32> {
        let now = Instant::now();
        if let Some(loc) = self.lookup(path, lx, lz, now) {
            return loc;
        }
        let meta_mtime = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        let locations = match self.cached_mtime(path) {
            Some((prev_mtime, Some(prev_locs))) if prev_mtime == meta_mtime => Some(prev_locs),
            _ => read_location_header(path),
        };
        self.store(path, meta_mtime, locations, Instant::now());
        locations.map(|locs| locs[lz * 32 + lx])
    }
}

fn read_location_header(path: &Path) -> Option<[u32; 1024]> {
    let mut file = File::open(path).ok()?;
    let mut raw = [0u8; SECTOR_BYTES];
    file.read_exact(&mut raw).ok()?;
    let mut locs = [0u32; 1024];
    for (i, slot) in locs.iter_mut().enumerate() {
        let off = i * 4;
        *slot = u32::from_be_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
    }
    Some(locs)
}

#[derive(Clone)]
struct WorkItem {
    chunk: [i32; 2],
    region_dir: PathBuf,
    dimension: Dimension,
    layer: Layer,
    min_y: i32,
    policy: SaveChunks,
    /// Queued by [`Backfill`], not for the viewport: kept when the view moves.
    backfill: bool,
}

/// Reads, nearest region first, every chunk of the save that the cache lacks,
/// so the map holds all land ever explored, not only what was in view while
/// zoomed in. A cache made again after a Delete fills up this way too.
struct Backfill {
    /// Region files not visited yet, the nearest last.
    regions: Vec<[i32; 2]>,
    /// The region being visited and the cache worker's answer for it.
    asked: Option<([i32; 2], mpsc::Receiver<Vec<[i32; 2]>>)>,
    /// Chunks of that region that the cache lacks, the nearest last.
    missing: Vec<[i32; 2]>,
    budget: f64,
    last: Instant,
}

impl Backfill {
    fn new(region_dir: &Path, focus: [i32; 2]) -> Self {
        let mut regions: Vec<[i32; 2]> = std::fs::read_dir(region_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| region_coords(entry.file_name().to_str()?))
            .collect();
        let focus = [focus[0].div_euclid(32), focus[1].div_euclid(32)];
        regions.sort_unstable_by_key(|r| std::cmp::Reverse(distance2(*r, focus)));
        Self {
            regions,
            asked: None,
            missing: Vec::new(),
            budget: 0.0,
            last: Instant::now(),
        }
    }

    /// Queues up to the rate budget, when the viewport has nothing to read.
    #[allow(clippy::too_many_arguments)]
    fn step(
        &mut self,
        s: &mut SharedState,
        maps: &MapService,
        session: u64,
        item: &WorkItem,
        focus: [i32; 2],
        loaded: &BTreeSet<[i32; 2]>,
        now: Instant,
    ) {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.budget = (self.budget + elapsed * BACKFILL_RATE).min(BACKFILL_BURST);
        while self.budget >= 1.0 && s.queue.len() < BACKFILL_QUEUE {
            if let Some(chunk) = self.missing.pop() {
                let key = (item.dimension, item.layer, chunk);
                if loaded.contains(&chunk)
                    || s.in_flight.contains(&key)
                    || s.submitted_until
                        .get(&key)
                        .is_some_and(|until| *until > now)
                    || s.absent_until.get(&key).is_some_and(|until| *until > now)
                {
                    continue;
                }
                s.in_flight.insert(key);
                s.queue.push_back(WorkItem {
                    chunk,
                    backfill: true,
                    ..item.clone()
                });
                self.budget -= 1.0;
                continue;
            }
            if let Some((region, asked)) = &self.asked {
                let region = *region;
                match asked.try_recv() {
                    Ok(mut missing) => {
                        self.asked = None;
                        missing.sort_unstable_by_key(|c| std::cmp::Reverse(distance2(*c, focus)));
                        self.missing = missing;
                        continue;
                    }
                    Err(mpsc::TryRecvError::Empty) => return,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        // Dropped unanswered between sessions: ask again later.
                        self.asked = None;
                        self.regions.push(region);
                        return;
                    }
                }
            }
            let Some(region) = self.regions.pop() else {
                return;
            };
            let path = item
                .region_dir
                .join(format!("r.{}.{}.mca", region[0], region[1]));
            let Some(locations) = read_location_header(&path) else {
                continue;
            };
            let chunks: Vec<[i32; 2]> = (0..1024)
                .filter(|&i| locations[i] != 0)
                .map(|i| {
                    [
                        region[0] * 32 + (i % 32) as i32,
                        region[1] * 32 + (i / 32) as i32,
                    ]
                })
                .collect();
            if chunks.is_empty() {
                continue;
            }
            match maps.missing_chunks(session, item.dimension, item.layer, chunks) {
                Some(asked) => self.asked = Some((region, asked)),
                None => {
                    // The cache worker is busy or between sessions: ask again later.
                    self.regions.push(region);
                    return;
                }
            }
        }
    }
}

fn region_coords(name: &str) -> Option<[i32; 2]> {
    let mut parts = name.strip_prefix("r.")?.strip_suffix(".mca")?.split('.');
    let x = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some([x, z])
}

fn distance2(a: [i32; 2], b: [i32; 2]) -> i64 {
    let dx = i64::from(a[0]) - i64::from(b[0]);
    let dz = i64::from(a[1]) - i64::from(b[1]);
    dx * dx + dz * dz
}

#[derive(Default)]
struct SharedState {
    queue: VecDeque<WorkItem>,
    in_flight: BTreeSet<(Dimension, Layer, [i32; 2])>,
    absent_until: BTreeMap<(Dimension, Layer, [i32; 2]), Instant>,
    submitted_until: BTreeMap<(Dimension, Layer, [i32; 2]), Instant>,
    headers: HeaderCache,
}

/// On-demand targeted `.mca` chunk loader for already-generated local chunks.
pub struct LocalChunkLoader {
    palette: Arc<RwLock<SharedPalette>>,
    shared: Arc<Mutex<SharedState>>,
    generation: Arc<AtomicU64>,
    active_workers: Arc<AtomicUsize>,
    last_scope: Option<(u64, PathBuf, Dimension, Layer, u64, SaveChunks)>,
    last_scan: Option<(Instant, Option<[i32; 4]>)>,
    known_regions: Option<(PathBuf, Instant, HashSet<[i32; 2]>)>,
    backfill: Option<Backfill>,
}

impl Default for LocalChunkLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalChunkLoader {
    pub fn new() -> Self {
        Self {
            palette: Arc::new(RwLock::new(SharedPalette::default())),
            shared: Arc::new(Mutex::new(SharedState::default())),
            generation: Arc::new(AtomicU64::new(1)),
            active_workers: Arc::new(AtomicUsize::new(0)),
            last_scope: None,
            last_scan: None,
            known_regions: None,
            backfill: None,
        }
    }

    pub fn palette(&self) -> &Arc<RwLock<SharedPalette>> {
        &self.palette
    }

    pub fn reset(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.last_scope = None;
        self.last_scan = None;
        self.known_regions = None;
        self.backfill = None;
        let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.queue.clear();
        s.in_flight.clear();
        s.absent_until.clear();
        s.submitted_until.clear();
        s.headers.clear();
    }

    pub fn pending_count(&self) -> usize {
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        s.queue.len() + s.in_flight.len()
    }

    /// Returns `true` when `chunk` is queued/in-flight for `.mca` decoding or is known to
    /// exist in a cached `.mca` region header while not yet shown on the map. A chunk that
    /// was read and refused, as the bare ring of a save is, does not load.
    pub fn is_chunk_loading(&self, dimension: Dimension, layer: Layer, chunk: [i32; 2]) -> bool {
        let now = Instant::now();
        let s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let key = (dimension, layer, chunk);
        if s.absent_until.contains_key(&key) {
            return false;
        }
        if s.in_flight.contains(&key)
            || s.submitted_until
                .get(&key)
                .is_some_and(|until| *until > now)
        {
            return true;
        }
        let Some((_, ref region_dir, scope_dim, _, _, _)) = self.last_scope else {
            return false;
        };
        if scope_dim != dimension {
            return false;
        }
        let rx = chunk[0].div_euclid(32);
        let rz = chunk[1].div_euclid(32);
        let lx = chunk[0].rem_euclid(32) as usize;
        let lz = chunk[1].rem_euclid(32) as usize;
        let path = region_dir.join(format!("r.{rx}.{rz}.mca"));
        s.headers
            .lookup(&path, lx, lz, now)
            .flatten()
            .is_some_and(|entry| entry != 0)
    }

    /// Queue missing visible chunks (`visible_bounds`, while zoomed in) for
    /// targeted `.mca` sector decoding, and in the background, at a bounded
    /// rate, every other chunk of the save that the cache lacks ([`Backfill`]).
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        maps: &'static MapService,
        session: u64,
        save_dir: Option<&Path>,
        dimension: Dimension,
        layer: Layer,
        palette_version: u64,
        min_y: i32,
        visible_bounds: Option<[i32; 4]>,
        focus_chunk: [i32; 2],
        loaded: &std::collections::BTreeSet<[i32; 2]>,
        policy: SaveChunks,
    ) {
        let Some(save_dir) = save_dir else {
            return;
        };
        let Some(region_dir) = dimension_region_dir(save_dir, dimension) else {
            return;
        };
        let scope = (
            session,
            region_dir.clone(),
            dimension,
            layer,
            palette_version,
            policy,
        );
        if self.last_scope.as_ref() != Some(&scope) {
            self.generation.fetch_add(1, Ordering::AcqRel);
            self.backfill = None;
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            s.queue.clear();
            s.in_flight.clear();
            // Another policy accepts chunks the last one refused.
            if self.last_scope.as_ref().is_none_or(|old| {
                old.0 != session
                    || old.1 != region_dir
                    || old.4 != palette_version
                    || old.5 != policy
            }) {
                s.absent_until.clear();
                s.submitted_until.clear();
                s.headers.clear();
            }
            self.last_scope = Some(scope);
        }

        let now = Instant::now();
        let item = WorkItem {
            chunk: [0, 0],
            region_dir: region_dir.clone(),
            dimension,
            layer,
            min_y,
            policy,
            backfill: false,
        };
        let mut candidates: Vec<(i64, [i32; 2])> = Vec::new();
        {
            let mut s = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            let same_bounds = self.last_scan.is_some_and(|(at, b)| {
                b == visible_bounds && now.duration_since(at) < Duration::from_millis(50)
            });
            if same_bounds && s.queue.len() >= MAX_QUEUED_CHUNKS / 2 {
                // Workers are already busy with this exact viewport; avoid rescanning the grid on the UI thread.
            } else {
                self.last_scan = Some((now, visible_bounds));
                let visible = |c: [i32; 2]| {
                    visible_bounds.is_some_and(|[min_cx, max_cx, min_cz, max_cz]| {
                        c[0] >= min_cx && c[0] <= max_cx && c[1] >= min_cz && c[1] <= max_cz
                    })
                };
                // Prune off-screen queued chunks immediately so workers always track the camera.
                let mut retained = VecDeque::with_capacity(s.queue.len());
                while let Some(item) = s.queue.pop_front() {
                    if item.backfill || visible(item.chunk) {
                        retained.push_back(item);
                    } else {
                        s.in_flight
                            .remove(&(item.dimension, item.layer, item.chunk));
                    }
                }
                s.queue = retained;

                if s.submitted_until.len() > MAX_SEEN_ENTRIES {
                    s.submitted_until.retain(|_, until| *until > now);
                }
                if s.absent_until.len() > MAX_SEEN_ENTRIES {
                    s.absent_until.retain(|_, until| *until > now);
                }

                if let Some([min_cx, max_cx, min_cz, max_cz]) = visible_bounds {
                    let refresh_regions = self.known_regions.as_ref().is_none_or(|(dir, at, _)| {
                        dir != &region_dir || now.duration_since(*at) >= REGION_DIR_TTL
                    });
                    if refresh_regions {
                        let regions: HashSet<[i32; 2]> = std::fs::read_dir(&region_dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .filter_map(|entry| region_coords(entry.file_name().to_str()?))
                            .collect();
                        self.known_regions = Some((region_dir.clone(), now, regions));
                    }
                    let existing_regions = self.known_regions.as_ref().map(|(_, _, r)| r);
                    // Acquire the residency lock ONCE for the entire viewport scan
                    // instead of once per chunk (up to 37k lock/unlock pairs).
                    maps.with_residency(|resident| {
                        let min_rx = min_cx.div_euclid(32);
                        let max_rx = max_cx.div_euclid(32);
                        let min_rz = min_cz.div_euclid(32);
                        let max_rz = max_cz.div_euclid(32);
                        for rz in min_rz..=max_rz {
                            let cz0 = (rz * 32).max(min_cz);
                            let cz1 = (rz * 32 + 31).min(max_cz);
                            for rx in min_rx..=max_rx {
                                if existing_regions.is_some_and(|r| !r.contains(&[rx, rz])) {
                                    continue;
                                }
                                let cx0 = (rx * 32).max(min_cx);
                                let cx1 = (rx * 32 + 31).min(max_cx);
                                for cz in cz0..=cz1 {
                                    for cx in cx0..=cx1 {
                                        let chunk = [cx, cz];
                                        let key = (dimension, layer, chunk);
                                        if loaded.contains(&chunk)
                                            || resident.contains(&(dimension, layer, cx, cz))
                                            || s.in_flight.contains(&key)
                                            || s.submitted_until
                                                .get(&key)
                                                .is_some_and(|until| *until > now)
                                            || s.absent_until
                                                .get(&key)
                                                .is_some_and(|until| *until > now)
                                        {
                                            continue;
                                        }
                                        candidates.push((distance2(chunk, focus_chunk), chunk));
                                    }
                                }
                            }
                        }
                    });
                }
                if candidates.is_empty() {
                    let backfill = self
                        .backfill
                        .get_or_insert_with(|| Backfill::new(&region_dir, focus_chunk));
                    backfill.step(&mut s, maps, session, &item, focus_chunk, loaded, now);
                }
                if candidates.is_empty() && s.queue.is_empty() {
                    return;
                }
                candidates.sort_unstable_by_key(|c| c.0);
                let room = MAX_QUEUED_CHUNKS.saturating_sub(s.queue.len());
                for (_, chunk) in candidates.into_iter().take(room) {
                    let key = (dimension, layer, chunk);
                    if s.in_flight.insert(key) {
                        s.queue.push_back(WorkItem {
                            chunk,
                            ..item.clone()
                        });
                    }
                }
            }
        }

        let queued = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .len();
        if queued == 0 {
            return;
        }
        let max_workers = thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        let active = self.active_workers.load(Ordering::Acquire);
        let need = max_workers.saturating_sub(active).min(queued);
        let my_gen = self.generation.load(Ordering::Acquire);

        for idx in 0..need {
            let shared = Arc::clone(&self.shared);
            let palette = Arc::clone(&self.palette);
            let generation = Arc::clone(&self.generation);
            let active_workers = Arc::clone(&self.active_workers);
            active_workers.fetch_add(1, Ordering::AcqRel);
            let _ = thread::Builder::new()
                .name(format!("mwwr-mca-{idx}"))
                .spawn(move || {
                    struct WorkerGuard(Arc<AtomicUsize>);
                    impl Drop for WorkerGuard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                    let _guard = WorkerGuard(active_workers);
                    // Reuse up to 4 open region file handles per worker thread so
                    // decoding consecutive chunks in the same `.mca` avoids per-chunk open().
                    let mut open_files: VecDeque<(PathBuf, File)> = VecDeque::with_capacity(4);

                    loop {
                        if generation.load(Ordering::Acquire) != my_gen {
                            break;
                        }
                        let next = {
                            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                            s.queue.pop_front()
                        };
                        let Some(item) = next else {
                            break;
                        };
                        let key = (item.dimension, item.layer, item.chunk);
                        if maps.contains(item.dimension, item.layer, item.chunk) {
                            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                            s.in_flight.remove(&key);
                            s.submitted_until
                                .insert(key, Instant::now() + SUBMIT_COOLDOWN);
                            continue;
                        }

                        let rx = item.chunk[0].div_euclid(32);
                        let rz = item.chunk[1].div_euclid(32);
                        let lx = item.chunk[0].rem_euclid(32) as usize;
                        let lz = item.chunk[1].rem_euclid(32) as usize;
                        let path = item.region_dir.join(format!("r.{rx}.{rz}.mca"));
                        let now = Instant::now();
                        let cached = {
                            let s = shared.lock().unwrap_or_else(|e| e.into_inner());
                            (
                                s.headers.lookup(&path, lx, lz, now),
                                s.headers.cached_mtime(&path),
                            )
                        };
                        let loc = match cached {
                            (Some(loc), _) => loc,
                            (None, prev) => {
                                // Perform stat + 4 KiB header read outside the shared mutex so
                                // sibling workers and the UI thread never stall on disk I/O.
                                let meta_mtime = std::fs::metadata(&path)
                                    .ok()
                                    .and_then(|m| m.modified().ok());
                                let locations = match prev {
                                    Some((prev_mtime, Some(prev_locs)))
                                        if prev_mtime == meta_mtime =>
                                    {
                                        Some(prev_locs)
                                    }
                                    _ => read_location_header(&path),
                                };
                                shared
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .headers
                                    .store(&path, meta_mtime, locations, Instant::now());
                                locations.map(|locs| locs[lz * 32 + lx])
                            }
                        };
                        let tile = loc
                            .filter(|&entry| entry != 0)
                            .and_then(|entry| {
                                read_single_chunk_bytes_cached(&mut open_files, &path, entry)
                            })
                            .and_then(|raw| parse_chunk_nbt(&raw))
                            .filter(|nbt| item.policy.accepts(nbt.stage))
                            .and_then(|nbt| {
                                decode_chunk_tile(
                                    &nbt, item.chunk, item.min_y, item.layer, &palette,
                                )
                            });

                        if generation.load(Ordering::Acquire) != my_gen {
                            break;
                        }
                        let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
                        s.in_flight.remove(&key);
                        if let Some(tile) = tile {
                            drop(s);
                            let ok = maps.submit_ready_if_missing(
                                session,
                                item.dimension,
                                item.layer,
                                item.chunk,
                                tile,
                            );
                            if ok {
                                shared
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .submitted_until
                                    .insert(key, Instant::now() + SUBMIT_COOLDOWN);
                            }
                        } else {
                            s.absent_until
                                .insert(key, Instant::now() + ABSENT_RECHECK_COOLDOWN);
                        }
                    }
                });
        }
    }
}

fn dimension_region_dir(save_dir: &Path, dimension: Dimension) -> Option<PathBuf> {
    let (modern, legacy) = match dimension {
        Dimension::Overworld => (
            save_dir
                .join("dimensions")
                .join("minecraft")
                .join("overworld")
                .join("region"),
            save_dir.join("region"),
        ),
        Dimension::Nether => (
            save_dir
                .join("dimensions")
                .join("minecraft")
                .join("the_nether")
                .join("region"),
            save_dir.join("DIM-1").join("region"),
        ),
        Dimension::End => (
            save_dir
                .join("dimensions")
                .join("minecraft")
                .join("the_end")
                .join("region"),
            save_dir.join("DIM1").join("region"),
        ),
        Dimension::Player => return None,
    };
    if modern.is_dir() {
        Some(modern)
    } else if legacy.is_dir() {
        Some(legacy)
    } else {
        None
    }
}

/// Seek directly to one chunk's sectors inside `r.x.z.mca` using a small
/// per-worker open-file LRU so batches in the same region reuse one FD.
fn read_single_chunk_bytes_cached(
    open_files: &mut VecDeque<(PathBuf, File)>,
    path: &Path,
    loc: u32,
) -> Option<Vec<u8>> {
    let sector_offset = (loc >> 8) as u64;
    let sector_count = (loc & 0xff) as usize;
    if sector_offset < 2 || sector_count == 0 {
        return None;
    }
    let file = if let Some(pos) = open_files.iter().position(|(p, _)| p == path) {
        let entry = open_files.remove(pos)?;
        open_files.push_front(entry);
        &mut open_files.front_mut()?.1
    } else {
        let opened = File::open(path).ok()?;
        if open_files.len() >= 4 {
            open_files.pop_back();
        }
        open_files.push_front((path.to_path_buf(), opened));
        &mut open_files.front_mut()?.1
    };
    read_chunk_from_file(file, sector_offset)
}

#[cfg(test)]
/// Seek directly to one chunk's sectors inside `r.x.z.mca` and decompress its NBT payload.
fn read_single_chunk_bytes(path: &Path, loc: u32) -> Option<Vec<u8>> {
    let sector_offset = (loc >> 8) as u64;
    let sector_count = (loc & 0xff) as usize;
    if sector_offset < 2 || sector_count == 0 {
        return None;
    }
    let mut file = File::open(path).ok()?;
    read_chunk_from_file(&mut file, sector_offset)
}

fn read_chunk_from_file(file: &mut File, sector_offset: u64) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(sector_offset * SECTOR_BYTES as u64))
        .ok()?;
    let mut header = [0u8; 5];
    file.read_exact(&mut header).ok()?;
    let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let compression = header[4];
    if length <= 1 || length - 1 > MAX_CHUNK_COMPRESSED {
        return None;
    }
    let payload_len = length - 1;
    let mut compressed = vec![0u8; payload_len];
    file.read_exact(&mut compressed).ok()?;
    decompress_chunk(&compressed, compression)
}

fn decompress_chunk(compressed: &[u8], compression: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match compression {
        1 => {
            let mut dec = GzDecoder::new(compressed).take(MAX_CHUNK_UNCOMPRESSED as u64 + 1);
            dec.read_to_end(&mut out).ok()?;
        }
        2 => {
            let mut dec = ZlibDecoder::new(compressed).take(MAX_CHUNK_UNCOMPRESSED as u64 + 1);
            dec.read_to_end(&mut out).ok()?;
        }
        3 => {
            if compressed.len() > MAX_CHUNK_UNCOMPRESSED {
                return None;
            }
            out.extend_from_slice(compressed);
        }
        _ => return None,
    }
    if out.len() > MAX_CHUNK_UNCOMPRESSED {
        return None;
    }
    Some(out)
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
    stage: Stage,
}

fn decode_chunk_tile(
    nbt: &ChunkNbt,
    chunk: [i32; 2],
    min_y: i32,
    layer: Layer,
    palette_lock: &RwLock<SharedPalette>,
) -> Option<Tile> {
    let table = palette_lock.read().unwrap_or_else(|e| e.into_inner());

    struct ResolvedSection<'a> {
        y: i32,
        blocks: Vec<PaletteEntry>,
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
        fn block_at(&self, lx: usize, ly: usize, lz: usize) -> &PaletteEntry {
            if self.blocks.is_empty() {
                static AIR: std::sync::OnceLock<PaletteEntry> = std::sync::OnceLock::new();
                return AIR.get_or_init(PaletteEntry::air);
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

    let mut interned_biomes: Vec<Arc<str>> = Vec::with_capacity(8);
    let mut intern = |name: &str| -> Arc<str> {
        if let Some(existing) = interned_biomes.iter().find(|b| b.as_ref() == name) {
            return Arc::clone(existing);
        }
        let arc: Arc<str> = Arc::from(name);
        interned_biomes.push(Arc::clone(&arc));
        arc
    };

    let mut sections: Vec<ResolvedSection> = Vec::with_capacity(nbt.sections.len());
    for s in &nbt.sections {
        if s.block_palette.is_empty() {
            continue;
        }
        let blocks: Vec<PaletteEntry> = s
            .block_palette
            .iter()
            .map(|name| table.resolve(name))
            .collect();
        let all_air = blocks.iter().all(|b| b.air);
        let block_bits = bits_for_palette(blocks.len(), 4);
        let block_per_long = (64 / block_bits).max(1);
        let block_mask = (1u64 << block_bits) - 1;

        let biomes: Vec<Arc<str>> = s.biome_palette.iter().map(|b| intern(b)).collect();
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
    let tile = sample_with_biomes(
        |wx, y, wz| {
            let sec_y = y.div_euclid(16);
            if sec_y < min_sec || sec_y > max_sec {
                return MapBlock {
                    air: true,
                    ..MapBlock::default()
                };
            }
            let Some(si) = by_y[(sec_y - min_sec) as usize] else {
                return MapBlock {
                    air: true,
                    ..MapBlock::default()
                };
            };
            let sec = &sections[si];
            if sec.all_air {
                return MapBlock {
                    air: true,
                    ..MapBlock::default()
                };
            }
            let lx = (wx - base_x).clamp(0, 15) as usize;
            let ly = y.rem_euclid(16) as usize;
            let lz = (wz - base_z).clamp(0, 15) as usize;
            let entry = sec.block_at(lx, ly, lz);
            if entry.air {
                return MapBlock {
                    air: true,
                    ..MapBlock::default()
                };
            }
            let biome = sec.biome_at(lx, ly, lz).map(Arc::as_ref);
            let rgb = table.tinted_rgb(entry, biome, [wx, wz]);
            MapBlock {
                rgb,
                air: false,
                alpha: entry.alpha,
                hidden: entry.hidden,
                water: entry.water,
                aquatic: entry.aquatic.then_some(rgb),
                flat: entry.flat,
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
            sections[si].biome_at(lx, ly, lz).cloned()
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
// Minimal streaming NBT parser for Anvil chunk `sections`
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
        if !(0..=65536).contains(&count) {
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
                let len = usize::try_from(self.read_i32()?).ok()?;
                self.skip(len)
            }
            8 => {
                let len = self.read_u16()? as usize;
                self.skip(len)
            }
            9 => {
                let elem_tag = self.read_u8()?;
                let len = usize::try_from(self.read_i32()?).ok()?;
                match elem_tag {
                    1 => self.skip(len),
                    2 => self.skip(len.checked_mul(2)?),
                    3 | 5 => self.skip(len.checked_mul(4)?),
                    4 | 6 => self.skip(len.checked_mul(8)?),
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
                let len = usize::try_from(self.read_i32()?).ok()?;
                self.skip(len.checked_mul(4)?)
            }
            12 => {
                let len = usize::try_from(self.read_i32()?).ok()?;
                self.skip(len.checked_mul(8)?)
            }
            _ => None,
        }
    }
}

fn parse_chunk_nbt(bytes: &[u8]) -> Option<ChunkNbt> {
    let mut cur = NbtCursor::new(bytes);
    if cur.read_u8()? != 10 {
        return None;
    }
    let _root_name = cur.read_str()?;
    let mut sections = Vec::new();
    let mut status = None;
    let mut lit = false;
    loop {
        let tag = cur.read_u8()?;
        if tag == 0 {
            break;
        }
        let name = cur.read_str()?;
        match (tag, name) {
            (9, "sections") => sections = parse_sections_list(&mut cur)?,
            // MC 26.4 renamed `Status`.
            (8, "status" | "Status") => status = Some(cur.read_str()?),
            (1, "isLightOn") => lit = cur.read_u8()? != 0,
            _ => cur.skip_payload(tag, 0)?,
        }
    }
    let stage = match status {
        Some(status) => chunk_stage(status),
        // Should the key be renamed again, a lit chunk still counts: light
        // comes after the trees and the snow. Taking every chunk without a
        // known status for a finished one drew the bare ring.
        None => lit.then_some(Stage::Full),
    }?;
    Some(ChunkNbt { sections, stage })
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
                (3, "Y") => y = Some(cur.read_i32()?),
                (10, "block_states") => {
                    let (p, d) = parse_palette_compound(cur, 4096, true)?;
                    block_palette = p;
                    block_data = d;
                }
                (10, "biomes") => {
                    let (p, d) = parse_palette_compound(cur, 256, false)?;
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

fn parse_palette_compound(
    cur: &mut NbtCursor<'_>,
    max_len: i32,
    strip_props: bool,
) -> Option<(Vec<String>, Vec<i64>)> {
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
                if elem_tag == 8 && len > 0 && len <= max_len {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        let raw = cur.read_str()?;
                        let clean = if strip_props {
                            raw.split('[').next().unwrap_or(raw)
                        } else {
                            raw
                        };
                        palette.push(clean.to_owned());
                    }
                } else if elem_tag == 10 && len > 0 && len <= max_len {
                    palette.reserve(len as usize);
                    for _ in 0..len {
                        let mut item_name = String::new();
                        loop {
                            let ctag = cur.read_u8()?;
                            if ctag == 0 {
                                break;
                            }
                            let cname = cur.read_str()?;
                            if ctag == 8 && (cname == "Name" || cname == "id" || cname.is_empty()) {
                                let raw = cur.read_str()?;
                                let clean = if strip_props {
                                    raw.split('[').next().unwrap_or(raw)
                                } else {
                                    raw
                                };
                                item_name = clean.to_owned();
                            } else {
                                cur.skip_payload(ctag, 2)?;
                            }
                        }
                        palette.push(item_name);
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
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    fn put_str(buf: &mut Vec<u8>, s: &str) {
        buf.extend_from_slice(&(s.len() as u16).to_be_bytes());
        buf.extend_from_slice(s.as_bytes());
    }

    fn build_sample_chunk_nbt(block_name: &str, biome_name: &str) -> Vec<u8> {
        let mut nbt = Vec::new();
        nbt.push(10);
        put_str(&mut nbt, "");
        nbt.push(9);
        put_str(&mut nbt, "sections");
        nbt.push(10);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        // Section Y=4
        nbt.push(1);
        put_str(&mut nbt, "Y");
        nbt.push(4);
        // block_states with MC 26.3 compact string palette
        nbt.push(10);
        put_str(&mut nbt, "block_states");
        nbt.push(9);
        put_str(&mut nbt, "palette");
        nbt.push(8);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        put_str(&mut nbt, block_name);
        nbt.push(0);
        // biomes with wrapped heterogeneous compound palette
        nbt.push(10);
        put_str(&mut nbt, "biomes");
        nbt.push(9);
        put_str(&mut nbt, "palette");
        nbt.push(10);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        nbt.push(8);
        put_str(&mut nbt, "");
        put_str(&mut nbt, biome_name);
        nbt.push(0);
        nbt.push(0);
        nbt.push(0); // end section
        nbt.push(0); // end root
        nbt
    }

    /// The sample chunk with a `key` tag naming its status, lit as the game
    /// saves it: only once `full`.
    fn build_status_chunk(key: &str, status: &str) -> Vec<u8> {
        let mut nbt = vec![10];
        put_str(&mut nbt, "");
        nbt.push(1);
        put_str(&mut nbt, "isLightOn");
        nbt.push(u8::from(status == "minecraft:full"));
        nbt.push(8);
        put_str(&mut nbt, key);
        put_str(&mut nbt, status);
        nbt.extend_from_slice(
            &build_sample_chunk_nbt("minecraft:grass_block", "minecraft:plains")[3..],
        );
        nbt
    }

    #[test]
    fn a_chunks_stage_is_read_under_either_status_key() {
        for key in ["status", "Status"] {
            let stage = |status: &str| {
                parse_chunk_nbt(&build_status_chunk(key, status)).map(|chunk| chunk.stage)
            };
            assert_eq!(stage("minecraft:full"), Some(Stage::Full), "{key}");
            assert_eq!(stage("minecraft:features"), Some(Stage::Decorated), "{key}");
            // The bare ring of a save: no trees, no snow.
            assert_eq!(stage("minecraft:terrain"), None, "{key}");
        }
    }

    #[test]
    fn a_chunk_without_a_known_status_is_drawn_only_when_lit() {
        let stage = |status: &str| {
            parse_chunk_nbt(&build_status_chunk("generation_step", status)).map(|chunk| chunk.stage)
        };
        assert_eq!(stage("minecraft:full"), Some(Stage::Full));
        assert_eq!(stage("minecraft:features"), None);
        assert_eq!(stage("minecraft:terrain"), None);
    }

    #[test]
    fn targeted_mca_seek_reads_generated_chunk_and_tints_trees_green() {
        let dir = std::env::temp_dir().join(format!(
            "mwwr-mca-seek-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("r.0.0.mca");

        let mut nbt = vec![10];
        put_str(&mut nbt, "");
        nbt.push(8);
        put_str(&mut nbt, "status");
        put_str(&mut nbt, "minecraft:full");
        nbt.extend_from_slice(
            &build_sample_chunk_nbt("minecraft:oak_leaves[distance=2]", "minecraft:forest")[3..],
        );
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&nbt).unwrap();
        let compressed = enc.finish().unwrap();

        // Build minimal 3-sector .mca file with chunk (3, 5) at sector 2.
        let mut region = vec![0u8; SECTOR_BYTES * 3];
        let header_idx = (5 * 32 + 3) * 4;
        let loc: u32 = (2 << 8) | 1;
        region[header_idx..header_idx + 4].copy_from_slice(&loc.to_be_bytes());
        let off = SECTOR_BYTES * 2;
        let payload_len = (compressed.len() + 1) as u32;
        region[off..off + 4].copy_from_slice(&payload_len.to_be_bytes());
        region[off + 4] = 2; // zlib
        region[off + 5..off + 5 + compressed.len()].copy_from_slice(&compressed);
        std::fs::write(&path, &region).unwrap();

        let mut headers = HeaderCache::default();
        assert_eq!(headers.location(&path, 0, 0), Some(0));
        let got_loc = headers.location(&path, 3, 5).unwrap();
        assert_eq!(got_loc, loc);

        let raw = read_single_chunk_bytes(&path, got_loc).unwrap();
        let parsed = parse_chunk_nbt(&raw).unwrap();
        let palette = RwLock::new(SharedPalette::default());
        let tile = decode_chunk_tile(&parsed, [3, 5], -64, Layer::Surface, &palette).unwrap();

        // Every pixel must be opaque vibrant green, and biomes must share one Arc<str>.
        let [r, g, b, a] = [
            tile.pixels[0],
            tile.pixels[1],
            tile.pixels[2],
            tile.pixels[3],
        ];
        assert_eq!(a, 255);
        assert!(
            g > r && g > b,
            "expected green oak canopy, got #{r:02x}{g:02x}{b:02x}"
        );
        assert!(Arc::ptr_eq(
            tile.biomes.get(0).unwrap(),
            tile.biomes.get(255).unwrap()
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backfill_reads_the_chunks_the_cache_lacks_as_the_option_allows() {
        let root = std::env::temp_dir().join(format!(
            "mwwr-backfill-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let save = root.join("save");
        std::fs::create_dir_all(save.join("region")).unwrap();
        std::fs::create_dir_all(root.join("cache")).unwrap();
        // Far from the focus and never in view: only the backfill reads them.
        let (finished, decorated, bare) = ([33, 34], [34, 34], [35, 34]);
        let mut region = vec![0u8; SECTOR_BYTES * 5];
        for (i, (chunk, status)) in [
            (finished, "minecraft:full"),
            (decorated, "minecraft:features"),
            (bare, "minecraft:terrain"),
        ]
        .into_iter()
        .enumerate()
        {
            let nbt = build_status_chunk("status", status);
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
            enc.write_all(&nbt).unwrap();
            let compressed = enc.finish().unwrap();
            let sector = 2 + i;
            let header = ((chunk[1] - 32) as usize * 32 + (chunk[0] - 32) as usize) * 4;
            region[header..header + 4].copy_from_slice(&(((sector as u32) << 8) | 1).to_be_bytes());
            let off = SECTOR_BYTES * sector;
            region[off..off + 4].copy_from_slice(&((compressed.len() + 1) as u32).to_be_bytes());
            region[off + 4] = 2;
            region[off + 5..off + 5 + compressed.len()].copy_from_slice(&compressed);
        }
        std::fs::write(save.join("region").join("r.1.1.mca"), &region).unwrap();

        let maps: &'static MapService = Box::leak(Box::new(MapService::with_directory(Some(
            root.join("cache"),
        ))));
        let session = 7;
        maps.reset(session);
        maps.configure(session, "save:backfill", Dimension::Overworld, 64);
        let mut loader = LocalChunkLoader::new();
        let shared = Arc::clone(&loader.shared);
        let loaded = BTreeSet::new();
        let mut run = |policy: SaveChunks, until: &dyn Fn() -> bool, ticks: usize| {
            for _ in 0..ticks {
                loader.tick(
                    maps,
                    session,
                    Some(&save),
                    Dimension::Overworld,
                    Layer::Surface,
                    1,
                    -64,
                    None,
                    [0, 0],
                    &loaded,
                    policy,
                );
                if until() {
                    return true;
                }
                thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let has = |chunk: [i32; 2]| maps.contains(Dimension::Overworld, Layer::Surface, chunk);
        // Never handed over in any way: the far terrain draws there.
        let bare_taken = || {
            has(bare)
                || shared.lock().unwrap().submitted_until.contains_key(&(
                    Dimension::Overworld,
                    Layer::Surface,
                    bare,
                ))
        };
        assert!(
            run(SaveChunks::Finished, &|| has(finished), 500),
            "finished chunk not read"
        );
        // Far terrain off: only the finished chunk.
        assert!(!run(
            SaveChunks::Finished,
            &|| has(decorated) || bare_taken(),
            30
        ));
        // On, the decorated one too, but never the bare ring.
        assert!(
            run(SaveChunks::Generated, &|| has(decorated), 500),
            "decorated chunk not read"
        );
        assert!(
            !run(SaveChunks::Generated, &bare_taken, 30),
            "bare chunk drawn"
        );
        assert!(
            !loader.is_chunk_loading(Dimension::Overworld, Layer::Surface, bare),
            "a refused chunk reads as loading"
        );
        maps.shutdown();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn region_files_are_found_by_name() {
        assert_eq!(region_coords("r.0.0.mca"), Some([0, 0]));
        assert_eq!(region_coords("r.-3.12.mca"), Some([-3, 12]));
        for name in [
            "r.0.mca",
            "r.0.0.0.mca",
            "r.a.0.mca",
            "r.0.0.mcc",
            "c.0.0.mca",
        ] {
            assert_eq!(region_coords(name), None, "{name}");
        }
    }

    #[test]
    fn dimension_region_dir_supports_mc_26_3_and_legacy_layouts() {
        let root = std::env::temp_dir().join(format!(
            "mwwr-dim-dirs-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let modern_ow = root.join("modern/dimensions/minecraft/overworld/region");
        let modern_nether = root.join("modern/dimensions/minecraft/the_nether/region");
        let modern_end = root.join("modern/dimensions/minecraft/the_end/region");
        std::fs::create_dir_all(&modern_ow).unwrap();
        std::fs::create_dir_all(&modern_nether).unwrap();
        std::fs::create_dir_all(&modern_end).unwrap();
        assert_eq!(
            dimension_region_dir(&root.join("modern"), Dimension::Overworld),
            Some(modern_ow)
        );
        assert_eq!(
            dimension_region_dir(&root.join("modern"), Dimension::Nether),
            Some(modern_nether)
        );
        assert_eq!(
            dimension_region_dir(&root.join("modern"), Dimension::End),
            Some(modern_end)
        );

        let legacy_ow = root.join("legacy/region");
        let legacy_nether = root.join("legacy/DIM-1/region");
        let legacy_end = root.join("legacy/DIM1/region");
        std::fs::create_dir_all(&legacy_ow).unwrap();
        std::fs::create_dir_all(&legacy_nether).unwrap();
        std::fs::create_dir_all(&legacy_end).unwrap();
        assert_eq!(
            dimension_region_dir(&root.join("legacy"), Dimension::Overworld),
            Some(legacy_ow)
        );
        assert_eq!(
            dimension_region_dir(&root.join("legacy"), Dimension::Nether),
            Some(legacy_nether)
        );
        assert_eq!(
            dimension_region_dir(&root.join("legacy"), Dimension::End),
            Some(legacy_end)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_mc_26_3_heterogeneous_id_palette_and_filters_protochunk_status() {
        let build = |status: &str| {
            let mut nbt = Vec::new();
            nbt.push(10);
            put_str(&mut nbt, "");
            nbt.push(8);
            put_str(&mut nbt, "Status");
            put_str(&mut nbt, status);
            nbt.push(9);
            put_str(&mut nbt, "sections");
            nbt.push(10);
            nbt.extend_from_slice(&1i32.to_be_bytes());
            // Section Y=4
            nbt.push(1);
            put_str(&mut nbt, "Y");
            nbt.push(4);
            // MC 26.3 heterogeneous compound palette: {"id": "minecraft:oak_leaves", "properties": {...}}
            nbt.push(10);
            put_str(&mut nbt, "block_states");
            nbt.push(9);
            put_str(&mut nbt, "palette");
            nbt.push(10);
            nbt.extend_from_slice(&1i32.to_be_bytes());
            nbt.push(8);
            put_str(&mut nbt, "id");
            put_str(&mut nbt, "minecraft:oak_leaves");
            nbt.push(10);
            put_str(&mut nbt, "properties");
            nbt.push(8);
            put_str(&mut nbt, "distance");
            put_str(&mut nbt, "2");
            nbt.push(0); // end properties
            nbt.push(0); // end palette item
            nbt.push(0); // end block_states
            nbt.push(10);
            put_str(&mut nbt, "biomes");
            nbt.push(9);
            put_str(&mut nbt, "palette");
            nbt.push(8);
            nbt.extend_from_slice(&1i32.to_be_bytes());
            put_str(&mut nbt, "minecraft:forest");
            nbt.push(0); // end biomes
            nbt.push(0); // end section
            nbt.push(0); // end root
            nbt
        };

        // Unfinished protochunks are skipped, `terrain` too: it has no trees
        // and no snow yet, so the far terrain draws there.
        assert!(parse_chunk_nbt(&build("minecraft:noise")).is_none());
        assert!(parse_chunk_nbt(&build("minecraft:terrain")).is_none());
        // Decorated chunks the player never had loaded are drawn only while
        // far terrain is on.
        let stage = |status: &str| parse_chunk_nbt(&build(status)).unwrap().stage;
        assert_eq!(stage("minecraft:features"), Stage::Decorated);
        assert_eq!(stage("minecraft:full"), Stage::Full);
        for (status, off, on) in [
            ("minecraft:features", false, true),
            ("minecraft:full", true, true),
        ] {
            let accepts = |far: bool| SaveChunks::for_far_terrain(far).accepts(stage(status));
            assert_eq!(accepts(false), off, "{status}");
            assert_eq!(accepts(true), on, "{status}");
        }

        // Full MC 26.3 chunk with `id` + `properties` must decode green oak canopy.
        let parsed = parse_chunk_nbt(&build("minecraft:full")).unwrap();
        assert_eq!(parsed.sections[0].block_palette, ["minecraft:oak_leaves"]);
        let palette = RwLock::new(SharedPalette::default());
        let tile = decode_chunk_tile(&parsed, [0, 0], -64, Layer::Surface, &palette).unwrap();
        let [r, g, b, a] = [
            tile.pixels[0],
            tile.pixels[1],
            tile.pixels[2],
            tile.pixels[3],
        ];
        assert_eq!(a, 255);
        assert!(
            g > r && g > b,
            "expected green oak leaves from MC 26.3 id palette, got #{r:02x}{g:02x}{b:02x}"
        );
    }
}
