// SPDX-License-Identifier: GPL-3.0-only
//! Pure public-SDK terrain and distant-LOD sampler feeding `runtime::maps::Service`.
//!
//! Reads loaded chunks directly from Horizon's in-memory client world via
//! `client_surface_columns` / `level_chunk_deltas` and distant terrain via
//! `client_lod_columns` / `client_far_surface`, decoding winning resource-pack
//! block PNGs through `block_sprites` + `resource(ClientResources, ...)`.
//! Biome colours come from the biome registry and the pack's colormaps, the
//! same for loaded chunks, far terrain and saved chunks; tints a block's own
//! state gives (a stem by its age) through `block_tint_color`.
use crate::{
    local_chunks::{LocalChunkLoader, PaletteEntry, SaveChunks},
    palette,
    runtime::{
        Dimension,
        maps::{
            Layer, LodKey, MapBlock, Portal, Service as MapService, Tile, View, flat_cover,
            hidden_ground_cover, is_aquatic_plant, lod_snow_color, lod_snowy_biome_color,
            lod_water_color, sample_with_biomes,
        },
    },
};
use mod_api::{
    BlockSprites, BlockState, ChunkDeltaCursor, ClientHost, Direction, FaceSprite, Heightmap,
    HostBlockStates, LevelRef, LodTileFootprint, PackType, SurfaceColumn, TerrainColumn,
    TintSource,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_CHUNKS_PER_FRAME_HUD: usize = 32;
const MAX_CHUNKS_PER_FRAME_MAP: usize = 128;
const CHUNK_BATCH_SIZE: usize = 16;
const MAX_LOD_TILES_PER_POLL: usize = 16;
/// Far tiles asked for in one call, the most the SDK takes (65,536 columns).
const MAX_LOD_REQUESTS: usize = 256;
/// How long one frame spends naming blocks while the palette is warmed up
/// (`Sampler::warm_palette`).
const PALETTE_WARM_BUDGET: Duration = Duration::from_millis(6);
const FRAME_SAMPLING_BUDGET_HUD: Duration = Duration::from_millis(3);
const FRAME_SAMPLING_BUDGET_MAP: Duration = Duration::from_millis(6);
const LOD_POLL_INTERVAL: Duration = Duration::from_millis(80);
const EVICT_CHECK_INTERVAL: Duration = Duration::from_millis(1500);
/// How often loaded chunks are compared with the far-terrain state table
/// until it has proved itself (`Sampler::check_lod_states`).
const LOD_CHECK_INTERVAL: Duration = Duration::from_millis(500);
/// Loaded cells compared before the state table is trusted or dropped.
const LOD_CHECK_CELLS: u32 = 2048;
/// How long the map waits for the world's biome table before it draws with
/// the built-in biome colours (`Sampler::ensure_biome_tints`).
const BIOME_TINTS_WAIT: Duration = Duration::from_secs(5);
/// `LodProbe::version` of a tile whose every cell was drawn from what it
/// holds; any other value is the `lod_states_version` it was drawn with.
const LOD_FINAL: u64 = u64::MAX;
/// The coarsest far level asked for: cells 1,024 blocks wide.
const MAX_LOD_LEVEL: u8 = 10;
/// How far around the player, in tiles of their own level, far tiles are
/// asked for. Horizon plans its far tiles around the camera, not around the
/// map: a level-`L` tile is drawn where its parent splits, within 16 tile
/// widths of the camera (20 while a split is held), and it splits itself
/// within 8.
const LOD_PROBE_TILES: i64 = 22;
/// The band, in tile widths from the player, where a tile of a level is
/// likely in Horizon's plan (see [`LOD_PROBE_TILES`]). Level 0 has no inner
/// bound: the near ring is split down to it.
const LOD_LIKELY: (i64, i64) = (7, 21);
/// How often the order of the far tiles to ask for is worked out again.
const LOD_PLAN_INTERVAL: Duration = Duration::from_millis(400);
/// A drawn far tile is read again this often: Horizon refines its tiles
/// after it first samples them (generated trees, block changes, the snow
/// of the season), and a tile drawn from guesses is drawn again sooner.
const LOD_RECHECK: Duration = Duration::from_secs(20);
const LOD_GUESS_RECHECK: Duration = Duration::from_secs(4);
/// Back-off after a miss: short where the tile is likely planned, longer
/// elsewhere, doubling with each miss in a row up to 8 times as long.
const LOD_MISS_COOLDOWN: Duration = Duration::from_secs(2);
const LOD_UNLIKELY_COOLDOWN: Duration = Duration::from_secs(10);
/// Far tiles remembered before those far from the player are forgotten.
const MAX_LOD_PROBES: usize = 64 * 1024;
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

/// Biomes cold enough for snow on their natural ground at every height.
pub(crate) fn snow_covered_biome(biome: &str) -> bool {
    matches!(
        biome.strip_prefix("minecraft:").unwrap_or(biome),
        "snowy_plains"
            | "snowy_taiga"
            | "snowy_slopes"
            | "snowy_beach"
            | "ice_spikes"
            | "grove"
            | "frozen_peaks"
            | "jagged_peaks"
            | "frozen_river"
            | "frozen_ocean"
            | "deep_frozen_ocean"
    )
}

/// Biomes whose open far water is drawn frozen over. Far terrain keeps real ice
/// blocks, so the lakes of other snowy biomes show their own ice.
pub(crate) fn freezing_biome(biome: &str) -> bool {
    biome.contains("frozen") || biome.contains("ice")
}

/// Whether Minecraft freezes open water at `pos` in `biome` (`Biome.shouldFreeze`:
/// colder than 0.15 there). Within a frozen ocean that is patchy, so freezing
/// all of its water drew ice sheets where the world has open water. A biome
/// the table does not know freezes where [`freezing_biome`] says.
pub(crate) fn water_freezes(biome: &str, pos: [i32; 3]) -> bool {
    climate::temperature(biome, pos).map_or_else(|| freezing_biome(biome), |t| t < 0.15)
}

/// Whether Minecraft's snow falls and settles at `pos` in `biome`
/// (`Biome.coldEnoughToSnow`). A biome the table does not know snows where
/// [`snow_covered_biome`] says.
pub(crate) fn snows_at(biome: &str, pos: [i32; 3]) -> bool {
    climate::temperature(biome, pos).map_or_else(|| snow_covered_biome(biome), |t| t < 0.15)
}

/// Minecraft's temperature at a block (`Biome.getHeightAdjustedTemperature`)
/// for the vanilla biomes: the biome's own, warmer in the patches the frozen
/// oceans' noise picks, cooler above sea level + 17.
mod climate {
    use std::sync::OnceLock;

    /// The overworld's sea level.
    const SEA_LEVEL: i32 = 63;

    /// A vanilla biome's base temperature and whether it has the `frozen`
    /// temperature modifier.
    fn base(biome: &str) -> Option<(f32, bool)> {
        Some(match biome.strip_prefix("minecraft:").unwrap_or(biome) {
            "frozen_ocean" => (0.0, true),
            "deep_frozen_ocean" => (0.5, true),
            "frozen_peaks" | "jagged_peaks" => (-0.7, false),
            "snowy_taiga" => (-0.5, false),
            "snowy_slopes" => (-0.3, false),
            "grove" => (-0.2, false),
            "snowy_plains" | "ice_spikes" | "frozen_river" => (0.0, false),
            "snowy_beach" => (0.05, false),
            "windswept_hills" | "windswept_gravelly_hills" | "windswept_forest" | "stony_shore" => {
                (0.2, false)
            }
            "taiga" | "old_growth_spruce_taiga" => (0.25, false),
            "old_growth_pine_taiga" => (0.3, false),
            "ocean"
            | "deep_ocean"
            | "cold_ocean"
            | "deep_cold_ocean"
            | "lukewarm_ocean"
            | "deep_lukewarm_ocean"
            | "warm_ocean"
            | "river"
            | "meadow"
            | "cherry_grove"
            | "lush_caves"
            | "the_void" => (0.5, false),
            "birch_forest" | "old_growth_birch_forest" => (0.6, false),
            "forest" | "flower_forest" | "dark_forest" | "pale_garden" => (0.7, false),
            "plains" | "sunflower_plains" | "swamp" | "mangrove_swamp" | "beach"
            | "dripstone_caves" | "deep_dark" => (0.8, false),
            "mushroom_fields" => (0.9, false),
            "jungle" | "sparse_jungle" | "bamboo_jungle" => (0.95, false),
            "stony_peaks" => (1.0, false),
            "desert" | "savanna" | "savanna_plateau" | "windswept_savanna" | "badlands"
            | "eroded_badlands" | "wooded_badlands" => (2.0, false),
            _ => return None,
        })
    }

    pub(super) fn temperature(biome: &str, [x, y, z]: [i32; 3]) -> Option<f32> {
        let (mut temperature, frozen_modifier) = base(biome)?;
        let noises = noises();
        if frozen_modifier {
            // `TemperatureModifier.FROZEN`.
            let (x, z) = (f64::from(x), f64::from(z));
            let frost = f64::from(noises.frost(x * 0.05, z * 0.05) * 7.0);
            let info = f64::from(noises.info.get(x * 0.2, z * 0.2));
            if frost + info < 0.3 && f64::from(noises.info.get(x * 0.09, z * 0.09)) < 0.8 {
                temperature = 0.2;
            }
        }
        let snow_line = SEA_LEVEL + 17;
        if y > snow_line {
            let variation = noises
                .height
                .get(f64::from(x as f32 / 8.0), f64::from(z as f32 / 8.0))
                * 8.0;
            temperature -= (variation + y as f32 - snow_line as f32) * 0.05 / 40.0;
        }
        Some(temperature)
    }

    /// `GrassColorModifier.SWAMP`: a swamp's grass takes one of two colours
    /// by `Biome.BIOME_INFO_NOISE`.
    pub(super) fn swamp_grass([x, z]: [i32; 2]) -> u32 {
        let value = noises()
            .info
            .get(f64::from(x) * 0.0225, f64::from(z) * 0.0225);
        if f64::from(value) < -0.1 {
            0x4C_763C
        } else {
            0x6A_7039
        }
    }

    struct Noises {
        /// `Biome.TEMPERATURE_NOISE`, seed 1234.
        height: Simplex,
        /// `Biome.FROZEN_TEMPERATURE_NOISE`, seed 3456, octaves -2..=0.
        frost: [Simplex; 3],
        /// `Biome.BIOME_INFO_NOISE`, seed 2345.
        info: Simplex,
    }

    impl Noises {
        /// `PerlinSimplexNoise.getValue` over the three frozen octaves, in
        /// floats as Minecraft 26 sums them.
        fn frost(&self, x: f64, z: f64) -> f32 {
            let mut value = 0.0_f32;
            for (noise, (frequency, amplitude)) in self.frost.iter().zip([
                (1.0, 1.0_f32 / 7.0),
                (0.5, 2.0_f32 / 7.0),
                (0.25, 4.0_f32 / 7.0),
            ]) {
                value += amplitude * noise.get(x * frequency, z * frequency);
            }
            value
        }
    }

    fn noises() -> &'static Noises {
        static NOISES: OnceLock<Noises> = OnceLock::new();
        NOISES.get_or_init(|| {
            let mut frost_rng = JavaRandom::new(3456);
            Noises {
                height: Simplex::new(&mut JavaRandom::new(1234)),
                frost: std::array::from_fn(|_| Simplex::new(&mut frost_rng)),
                info: Simplex::new(&mut JavaRandom::new(2345)),
            }
        })
    }

    /// `java.util.Random`, which `LegacyRandomSource` is.
    struct JavaRandom(i64);

    impl JavaRandom {
        const MASK: i64 = (1 << 48) - 1;

        fn new(initial: i64) -> Self {
            JavaRandom((initial ^ 0x5_DEEC_E66D) & Self::MASK)
        }

        fn next(&mut self, bits: u32) -> i32 {
            self.0 = self.0.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB) & Self::MASK;
            (self.0 >> (48 - bits)) as i32
        }

        fn next_double(&mut self) -> f64 {
            let value = (i64::from(self.next(26)) << 27) + i64::from(self.next(27));
            value as f64 / (1_u64 << 53) as f64
        }

        fn next_int(&mut self, bound: i32) -> i32 {
            if bound & (bound - 1) == 0 {
                return ((i64::from(bound) * i64::from(self.next(31))) >> 31) as i32;
            }
            loop {
                let bits = self.next(31);
                let value = bits % bound;
                if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                    return value;
                }
            }
        }
    }

    /// Minecraft's 2D `SimplexNoise.getValue(x, y)`; its offsets are drawn but
    /// unused, as `PerlinSimplexNoise.getValue(.., false)` leaves them out.
    struct Simplex {
        permutation: [u8; 256],
    }

    impl Simplex {
        fn new(rng: &mut JavaRandom) -> Self {
            for _ in 0..3 {
                rng.next_double();
            }
            let mut permutation: [u8; 256] = std::array::from_fn(|i| i as u8);
            for i in 0..256 {
                let other = i + rng.next_int((256 - i) as i32) as usize;
                permutation.swap(i, other);
            }
            Self { permutation }
        }

        fn p(&self, i: i32) -> i32 {
            i32::from(self.permutation[(i & 255) as usize])
        }

        /// A float since Minecraft 26.
        fn get(&self, x: f64, y: f64) -> f32 {
            // The 3D gradients' x and y; `getValue(x, y)` puts z at 0.
            const GRADIENTS: [[f64; 2]; 12] = [
                [1.0, 1.0],
                [-1.0, 1.0],
                [1.0, -1.0],
                [-1.0, -1.0],
                [1.0, 0.0],
                [-1.0, 0.0],
                [1.0, 0.0],
                [-1.0, 0.0],
                [0.0, 1.0],
                [0.0, -1.0],
                [0.0, 1.0],
                [0.0, -1.0],
            ];
            let root3 = 3.0_f64.sqrt();
            let skew = 0.5 * (root3 - 1.0);
            let unskew = (3.0 - root3) / 6.0;
            let shift = (x + y) * skew;
            let i = (x + shift).floor() as i32;
            let j = (y + shift).floor() as i32;
            let shift = f64::from(i.wrapping_add(j)) * unskew;
            let x0 = x - (f64::from(i) - shift);
            let y0 = y - (f64::from(j) - shift);
            let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
            let corners = [
                (self.p(i + self.p(j)) % 12, x0, y0),
                (
                    self.p(i + i1 + self.p(j + j1)) % 12,
                    x0 - f64::from(i1) + unskew,
                    y0 - f64::from(j1) + unskew,
                ),
                (
                    self.p(i + 1 + self.p(j + 1)) % 12,
                    x0 - 1.0 + 2.0 * unskew,
                    y0 - 1.0 + 2.0 * unskew,
                ),
            ];
            let mut sum = 0.0;
            for (gradient, x, y) in corners {
                let falloff = 0.5 - x * x - y * y;
                if falloff >= 0.0 {
                    let g = GRADIENTS[gradient as usize];
                    let squared = falloff * falloff;
                    sum += squared * squared * (g[0] * x + g[1] * y);
                }
            }
            (70.0 * sum) as f32
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn java_random_matches_java_util_random() {
            // new java.util.Random(0).nextInt() is -1155484576, then -723955400.
            let mut rng = JavaRandom::new(0);
            assert_eq!(rng.next(32), -1_155_484_576);
            assert_eq!(rng.next(32), -723_955_400);
            // new Random(42).nextInt(10) is 0, then 3.
            let mut rng = JavaRandom::new(42);
            assert_eq!(rng.next_int(10), 0);
            assert_eq!(rng.next_int(10), 3);
        }

        #[test]
        fn frozen_oceans_freeze_in_patches_and_deep_ones_never() {
            let mut icy = 0;
            let mut open = 0;
            for x in (0..4096).step_by(7) {
                for z in (0..4096).step_by(11) {
                    let t = temperature("minecraft:frozen_ocean", [x, 62, z]).unwrap();
                    assert!(t == 0.0 || t == 0.2, "{t}");
                    if t < 0.15 {
                        icy += 1
                    } else {
                        open += 1
                    }
                    assert!(
                        temperature("minecraft:deep_frozen_ocean", [x, 62, z]).unwrap() >= 0.15
                    );
                }
            }
            // Roughly half of it: the patches are where it is warmer.
            assert!(
                icy * 2 > open && open * 2 > icy,
                "{icy} frozen, {open} open"
            );
            assert_eq!(temperature("minecraft:plains", [0, 62, 0]), Some(0.8));
            assert!(temperature("minecraft:taiga", [0, 200, 0]).unwrap() < 0.15);
            assert_eq!(temperature("mymod:glacier", [0, 62, 0]), None);
        }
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

/// How a biome changes its grass colour from place to place
/// (`effects.grass_color_modifier`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrassModifier {
    None,
    DarkForest,
    Swamp,
}

/// A biome's colours, as Minecraft tints grass, leaves, leaf litter and water
/// in it (`Biome.getGrassColor` and the rest, without the blend across its
/// border). They follow from the biome table and the resource packs'
/// colormaps alone: worked out once a world ([`Sampler::ensure_biome_tints`])
/// and the same for every tile, loaded, read from the save or far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BiomeTints {
    grass: u32,
    modifier: GrassModifier,
    foliage: u32,
    dry_foliage: u32,
    water: u32,
}

impl BiomeTints {
    /// The tint of `kind` at block column `[x, z]`; None for a kind no biome
    /// sets.
    pub(crate) fn tint(&self, kind: TintKind, [x, z]: [i32; 2]) -> Option<u32> {
        Some(match kind {
            TintKind::Grass => match self.modifier {
                GrassModifier::None => self.grass,
                GrassModifier::DarkForest => ((self.grass & 0xFE_FEFE) + 0x28_340A) >> 1,
                GrassModifier::Swamp => climate::swamp_grass([x, z]),
            },
            TintKind::Foliage => self.foliage,
            TintKind::DryFoliage => self.dry_foliage,
            TintKind::Water => self.water,
            TintKind::None | TintKind::Fixed(_) => return None,
        })
    }
}

/// The tint of `kind` in `biome` at block column `at`: its [`BiomeTints`],
/// or the built-in colour for a biome the table does not hold.
pub(crate) fn biome_tint(
    colors: &HashMap<String, BiomeTints>,
    kind: TintKind,
    biome: &str,
    at: [i32; 2],
) -> u32 {
    colors
        .get(biome)
        .and_then(|c| c.tint(kind, at))
        .unwrap_or_else(|| default_biome_tint(kind, biome))
}

/// What vanilla's biome files set over the colormaps (`effects.grass_color`,
/// `foliage_color`, `dry_foliage_color`, `grass_color_modifier`, as Minecraft
/// 26.3 ships them): the SDK's biome reads leave these out, and a client does
/// not read the server's data.
struct BiomeOverrides {
    grass: Option<u32>,
    foliage: Option<u32>,
    dry_foliage: Option<u32>,
    modifier: GrassModifier,
}

fn vanilla_biome_overrides(biome: &str) -> BiomeOverrides {
    let (grass, foliage, dry_foliage, modifier) =
        match biome.strip_prefix("minecraft:").unwrap_or(biome) {
            "badlands" | "eroded_badlands" | "wooded_badlands" => {
                (Some(0x90_814d), Some(0x9e_814d), None, GrassModifier::None)
            }
            "cherry_grove" => (Some(0xb6_db61), Some(0xb6_db61), None, GrassModifier::None),
            "dappled_forest" => (
                Some(0xdf_6827),
                Some(0xe6_8e30),
                Some(0x8c_3a04),
                GrassModifier::None,
            ),
            "dark_forest" => (None, None, Some(0x7b_5334), GrassModifier::DarkForest),
            "mangrove_swamp" => (None, Some(0x8d_b127), Some(0x7b_5334), GrassModifier::Swamp),
            "pale_garden" => (
                Some(0x77_8272),
                Some(0x87_8d76),
                Some(0xa0_a69c),
                GrassModifier::None,
            ),
            "sulfur_caves" => (Some(0xab_a64f), None, None, GrassModifier::None),
            "swamp" => (None, Some(0x6a_7039), Some(0x7b_5334), GrassModifier::Swamp),
            _ => (None, None, None, GrassModifier::None),
        };
    BiomeOverrides {
        grass,
        foliage,
        dry_foliage,
        modifier,
    }
}

/// A resource pack's colormap (`textures/colormap/grass.png`): 256 × 256
/// colours by temperature and downfall.
struct Colormap(Vec<u32>);

impl Colormap {
    fn read(host: &dyn ClientHost, name: &str) -> Option<Self> {
        let id = palette::texture_resource(name)?;
        let bytes = host.resource(PackType::ClientResources, &id)?;
        let (info, pixels) = palette::decode_texture(&bytes)?;
        if info.width != 256 || info.height != 256 {
            return None;
        }
        let samples = info.color_type.samples();
        let mut colors = Vec::with_capacity(256 * 256);
        for row in 0..256 {
            let line = pixels.get(row * info.line_size..)?.get(..256 * samples)?;
            for pixel in line.chunks_exact(samples) {
                let [r, g, b, _] = palette::pixel_rgba(pixel);
                colors.push(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b));
            }
        }
        Some(Colormap(colors))
    }

    /// `ColorMapColorUtil.get` at the clamped climate `Biome` hands it.
    fn get(&self, temperature: f32, downfall: f32) -> Option<u32> {
        let temperature = f64::from(temperature.clamp(0.0, 1.0));
        let downfall = f64::from(downfall.clamp(0.0, 1.0)) * temperature;
        let x = ((1.0 - temperature) * 255.0) as usize;
        let y = ((1.0 - downfall) * 255.0) as usize;
        self.0.get(y << 8 | x).copied()
    }
}

struct Colormaps {
    grass: Option<Colormap>,
    foliage: Option<Colormap>,
    dry_foliage: Option<Colormap>,
}

impl Colormaps {
    fn read(host: &dyn ClientHost) -> Self {
        Self {
            grass: Colormap::read(host, "minecraft:colormap/grass"),
            foliage: Colormap::read(host, "minecraft:colormap/foliage"),
            dry_foliage: Colormap::read(host, "minecraft:colormap/dry_foliage"),
        }
    }

    /// `biome`'s colours from its climate and water colour (the SDK's biome
    /// reads) and vanilla's overrides; the built-in colours where those are
    /// missing.
    fn biome_tints(
        &self,
        biome: &str,
        climate: Option<(f32, f32)>,
        water: Option<u32>,
    ) -> BiomeTints {
        let overrides = vanilla_biome_overrides(biome);
        let sample = |map: &Option<Colormap>, kind: TintKind| {
            climate
                .and_then(|(temperature, downfall)| map.as_ref()?.get(temperature, downfall))
                .unwrap_or_else(|| default_biome_tint(kind, biome))
        };
        BiomeTints {
            grass: overrides
                .grass
                .unwrap_or_else(|| sample(&self.grass, TintKind::Grass)),
            modifier: overrides.modifier,
            foliage: overrides
                .foliage
                .unwrap_or_else(|| sample(&self.foliage, TintKind::Foliage)),
            dry_foliage: overrides
                .dry_foliage
                .unwrap_or_else(|| sample(&self.dry_foliage, TintKind::DryFoliage)),
            water: water.map_or_else(
                || default_biome_tint(TintKind::Water, biome),
                |water| water & 0xFF_FFFF,
            ),
        }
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

/// The loaded cells compared with the far-terrain state table
/// (`Sampler::check_lod_states`).
#[derive(Clone, Copy, Debug, Default)]
struct LodStateCheck {
    agree: u32,
    disagree: u32,
    /// Enough were compared: the table is trusted, or it was dropped.
    done: bool,
}

/// What the sampler knows of one of Horizon's far tiles in this session.
#[derive(Clone, Copy, Debug)]
struct LodProbe {
    /// When to ask for the tile again.
    next: Instant,
    /// Misses in a row, for the back-off.
    misses: u8,
    /// The fingerprint of the footprint last drawn, so an unchanged tile is
    /// not drawn again.
    drawn: Option<u64>,
    /// The `lod_states_version` it was drawn with, or [`LOD_FINAL`].
    version: u64,
}

/// A far tile to ask for, in the order of the map's need: on screen first,
/// never drawn before drawn, nearest the map's centre first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LodWanted {
    class: u8,
    distance: i64,
    level: u8,
    x: i32,
    z: i32,
}

/// The distance in blocks from `point` to the nearest block of the tile.
fn lod_tile_distance(key: LodKey, point: [i64; 2]) -> i64 {
    let size = 16_i64 << key.level;
    let gap = |p: i64, origin: i64| (origin - p).max(p - origin - size + 1).max(0);
    gap(point[0], i64::from(key.x) * size).max(gap(point[1], i64::from(key.z) * size))
}

/// Whether Horizon's far plan likely holds `key` with the camera at `player`.
fn lod_likely(key: LodKey, player: [i64; 2]) -> bool {
    let size = 16_i64 << key.level;
    let distance = lod_tile_distance(key, player);
    distance <= LOD_LIKELY.1 * size && (key.level == 0 || distance >= LOD_LIKELY.0 * size)
}

/// A footprint's fingerprint: what its cells hold, light left out.
fn lod_fingerprint(tile: &LodTileFootprint) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    tile.cell_width.hash(&mut hasher);
    for column in &tile.columns {
        match column {
            None => 0_u8.hash(&mut hasher),
            Some(column) => {
                1_u8.hash(&mut hasher);
                column.min_y.hash(&mut hasher);
                column.top_y.hash(&mut hasher);
                column.state.0.hash(&mut hasher);
                column.biome.hash(&mut hasher);
            }
        }
    }
    hasher.finish()
}

/// Whether a far surface is this LOD cell's own: its ground, or the water over
/// it, ends where the cell's top run does. Answers from a coarser tile almost
/// never match both ends of the run.
fn surface_fits(top_y: i16, min_y: i16, surface: &TerrainColumn) -> bool {
    match surface.water {
        Some(water) => water == i32::from(top_y) && surface.height == i32::from(min_y),
        None => surface.height == i32::from(top_y),
    }
}

/// How deep far water is drawn: as the map draws deep water, whatever its
/// depth. A tile Horizon refined from generated chunks keeps its water as
/// runs of a block each (a light level less per block) and no surface, so
/// its depth is unknown; a generated tile's surface knows it. Drawn by depth,
/// the water would change shade at the edge of every refined tile.
const LOD_WATER_DEPTH: u32 = 12;

/// The leaves a biome's trees usually have, for a far cell standing well
/// above the ground there whose state the state table does not name: a
/// treetop, which the biome's ground block would paint as a clearing.
fn biome_canopy(biome: &str) -> Option<&'static str> {
    let b = biome.strip_prefix("minecraft:").unwrap_or(biome);
    Some(if b.contains("cherry") {
        "minecraft:cherry_leaves"
    } else if b.contains("pale_garden") {
        "minecraft:pale_oak_leaves"
    } else if b.contains("dark_forest") {
        "minecraft:dark_oak_leaves"
    } else if b.contains("birch") {
        "minecraft:birch_leaves"
    } else if b.contains("jungle") || b.contains("bamboo") {
        "minecraft:jungle_leaves"
    } else if b.contains("mangrove") {
        "minecraft:mangrove_leaves"
    } else if b.contains("savanna") {
        "minecraft:acacia_leaves"
    } else if b.contains("taiga")
        || b.contains("grove")
        || b.contains("snowy")
        || b.contains("windswept")
    {
        "minecraft:spruce_leaves"
    } else if b.contains("forest")
        || b.contains("swamp")
        || b.contains("plains")
        || b.contains("meadow")
    {
        "minecraft:oak_leaves"
    } else {
        return None;
    })
}

/// The ground under a far water run where the far terrain keeps no surface
/// (Horizon's tiles refined from generated chunks hold none, and a tile gives
/// only its top run): the block Minecraft 26.3's surface rule
/// (`worldgen/material_rule/overworld/surface`) puts on a floor under water
/// there. The oceans' floors lie under deep water (`gravel_or_stone_if_ceiling`,
/// sand in the warm ones); a river's or lake's under shallow water
/// (`under_biome_surface`: dirt, sand at a beach or in a desert, mud in a
/// mangrove swamp). The noise patches of stony biomes take their main block.
fn lod_water_floor(biome: &str) -> &'static str {
    let b = biome.strip_prefix("minecraft:").unwrap_or(biome);
    match b {
        "warm_ocean"
        | "lukewarm_ocean"
        | "deep_lukewarm_ocean"
        | "beach"
        | "snowy_beach"
        | "desert" => "minecraft:sand",
        "ocean"
        | "deep_ocean"
        | "cold_ocean"
        | "deep_cold_ocean"
        | "frozen_ocean"
        | "deep_frozen_ocean"
        | "windswept_gravelly_hills" => "minecraft:gravel",
        "stony_shore" | "stony_peaks" | "jagged_peaks" | "frozen_peaks" => "minecraft:stone",
        "mangrove_swamp" => "minecraft:mud",
        _ if b.contains("nether")
            || b.contains("basalt")
            || b.contains("crimson")
            || b.contains("warped") =>
        {
            "minecraft:netherrack"
        }
        _ => "minecraft:dirt",
    }
}

pub struct Sampler {
    cursor: Option<ChunkDeltaCursor>,
    loaded: BTreeSet<[i32; 2]>,
    pending_chunks: Vec<[i32; 2]>,
    queued_chunks: BTreeSet<[i32; 2]>,
    sampled_chunks: BTreeSet<(Dimension, Layer, [i32; 2])>,
    /// What is known of each far tile near the player, see [`LodProbe`].
    lod_probes: BTreeMap<(Dimension, LodKey), LodProbe>,
    /// The far tiles to ask for next, best first: those likely in Horizon's
    /// plan or drawn before, and the rest, which mostly miss.
    lod_likely: VecDeque<LodWanted>,
    lod_unlikely: VecDeque<LodWanted>,
    lod_planned: Option<(Instant, Dimension)>,
    last_lod_poll: Instant,
    last_evict_check: Instant,
    /// Fast O(1) lookup by `BlockState` (`Copy + Eq + Hash`).
    state_cache: HashMap<BlockState, BlockInfo>,
    /// Block-name palette shared with distant LOD resolution.
    name_palette: HashMap<String, BlockInfo>,
    /// Resource-pack texture color cache keyed by `(texture_path, cutout)`.
    texture_cache: HashMap<(String, bool), u32>,
    /// The tint a block's own state gives it (redstone dust by its power, a
    /// stem by its age), by state: `block_tint_color` runs once a state.
    tint_cache: HashMap<BlockState, Option<u32>>,
    /// Every biome's colours, see [`BiomeTints`]; complete once
    /// `biome_tints_ready`.
    biome_tints: HashMap<String, BiomeTints>,
    biome_tints_ready: bool,
    /// Since when the biome table is waited for.
    biome_tints_since: Option<Instant>,
    /// The block state each far-terrain state id stands for, by number (see
    /// `Sampler::ensure_lod_states`); empty until the block table is complete
    /// or after a check dropped it.
    lod_states: Vec<BlockState>,
    /// Bumped when `lod_states` is built or dropped, so a tile drawn with a
    /// guess is drawn again once its cells can be named.
    lod_states_version: u64,
    lod_check: LodStateCheck,
    last_lod_check: Instant,
    world_border: Option<[f64; 4]>,
    last_dimension: Dimension,
    last_session: u64,
    last_level: Option<LevelRef>,
    palette_version: Option<u64>,
    palette_warmed: bool,
    /// The default states `warm_palette` has still to name.
    palette_queue: Vec<BlockState>,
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
            lod_probes: BTreeMap::new(),
            lod_likely: VecDeque::new(),
            lod_unlikely: VecDeque::new(),
            lod_planned: None,
            last_lod_poll: Instant::now() - LOD_POLL_INTERVAL,
            last_evict_check: Instant::now() - EVICT_CHECK_INTERVAL,
            state_cache: HashMap::with_capacity(512),
            name_palette: HashMap::with_capacity(256),
            texture_cache: HashMap::with_capacity(512),
            tint_cache: HashMap::with_capacity(512),
            biome_tints: HashMap::with_capacity(128),
            biome_tints_ready: false,
            biome_tints_since: None,
            lod_states: Vec::new(),
            lod_states_version: 0,
            lod_check: LodStateCheck::default(),
            last_lod_check: Instant::now() - LOD_CHECK_INTERVAL,
            world_border: None,
            last_dimension: Dimension::Player,
            last_session: 0,
            last_level: None,
            palette_version: None,
            palette_warmed: false,
            palette_queue: Vec::new(),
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
            submitted_lod: self
                .lod_probes
                .values()
                .filter(|p| p.drawn.is_some())
                .count(),
        }
    }

    pub fn reset(&mut self) {
        self.cursor = None;
        self.loaded.clear();
        self.pending_chunks.clear();
        self.queued_chunks.clear();
        self.sampled_chunks.clear();
        self.forget_lod();
        // Another world can number its states otherwise (another set of
        // mods): build and check the table again.
        self.lod_states.clear();
        self.lod_states_version += 1;
        self.lod_check = LodStateCheck::default();
        // And another biome table.
        self.forget_biome_tints();
        self.world_border = None;
        self.last_level = None;
        self.local_chunks.reset();
    }

    fn forget_biome_tints(&mut self) {
        self.biome_tints.clear();
        self.biome_tints_ready = false;
        self.biome_tints_since = None;
    }

    /// Work out every biome's colours ([`BiomeTints`]) once a world and hand
    /// them to the save reader. False while the biome table is not there yet:
    /// nothing is drawn meanwhile, so no tile takes a stand-in colour. Should
    /// the table not come at all, the built-in colours are used throughout.
    fn ensure_biome_tints(&mut self, host: &dyn ClientHost, level: LevelRef) -> bool {
        if self.biome_tints_ready {
            return true;
        }
        let since = *self.biome_tints_since.get_or_insert_with(Instant::now);
        let biomes = host
            .registry_entries("minecraft:worldgen/biome")
            .unwrap_or_default();
        if biomes.is_empty() && since.elapsed() < BIOME_TINTS_WAIT {
            return false;
        }
        let maps = Colormaps::read(host);
        let mut colors = HashMap::with_capacity(biomes.len());
        for id in biomes {
            let biome = format!("{}:{}", id.namespace(), id.path());
            let climate = level
                .biome_properties(host, &biome)
                .map(|p| (p.temperature, p.downfall));
            let water = level.biome_effects(host, &biome).map(|e| e.water);
            let biome_tints = maps.biome_tints(&biome, climate, water);
            colors.insert(biome, biome_tints);
        }
        self.local_chunks
            .palette()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .set_biome_tints(colors.clone());
        self.biome_tints = colors;
        self.biome_tints_ready = true;
        true
    }

    pub fn clear_palette(&mut self) {
        self.state_cache.clear();
        self.name_palette.clear();
        self.texture_cache.clear();
        self.tint_cache.clear();
        // Other packs, other colormaps.
        self.forget_biome_tints();
        self.sampled_chunks.clear();
        self.forget_lod();
        self.palette_version = None;
        self.palette_warmed = false;
        self.palette_queue.clear();
        self.local_chunks
            .palette()
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // Forget which save chunks were already read, too: after the cache
        // was deleted or rebuilt they must be read again, not skipped as
        // delivered for the rest of the session.
        self.local_chunks.reset();
    }

    /// Forget what was read of the far tiles, so each is read and drawn again.
    fn forget_lod(&mut self) {
        self.lod_probes.clear();
        self.lod_likely.clear();
        self.lod_unlikely.clear();
        self.lod_planned = None;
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

    /// Name every block's colour once per resource-pack version, by its
    /// default state, before anything is drawn (`tick` waits for it). The save
    /// reader, which has no host to ask, and the far tiles look blocks up by
    /// name: so they find every block, in the same colour whichever states
    /// the loaded chunks happen to show. It works through the block registry
    /// a few milliseconds a frame.
    fn warm_palette(&mut self, host: &dyn ClientHost) -> bool {
        if self.palette_warmed {
            return true;
        }
        if self.palette_queue.is_empty() {
            self.palette_queue = host
                .block_keys()
                .into_iter()
                .rev()
                .filter_map(|block| host.block_state_default(block))
                .collect();
            // The block table is not complete yet.
            if self.palette_queue.is_empty() {
                return false;
            }
        }
        let started = Instant::now();
        while let Some(state) = self.palette_queue.pop() {
            self.block_info(host, state);
            if started.elapsed() >= PALETTE_WARM_BUDGET {
                break;
            }
        }
        self.palette_warmed = self.palette_queue.is_empty();
        self.palette_warmed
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
        // Nothing is drawn before every block has its colour.
        if !self.warm_palette(host) {
            return;
        }

        let Some(player) = host.local_player() else {
            return;
        };
        let Some(level) = player.level(host) else {
            return;
        };
        // Proxy servers (e.g. Hypixel lobbies/minigames) replace ClientLevel via
        // Respawn without changing server address or dimension. Reset chunk delta
        // state whenever the level handle changes so new arena chunks always sample.
        if self.last_level != Some(level) {
            self.last_level = Some(level);
            self.cursor = None;
            self.loaded.clear();
            self.pending_chunks.clear();
            self.queued_chunks.clear();
            self.sampled_chunks.clear();
            self.forget_biome_tints();
            self.forget_lod();
        }
        self.world_border = level.world_border(host);
        if !self.ensure_biome_tints(host, level) {
            return;
        }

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

        // Local singleplayer saves: already-generated chunks outside Horizon's client
        // render distance and not yet persisted in `.mwwr` are read from the save and
        // persisted: the visible ones first while zoomed into detail, the rest of the
        // save in the background at a bounded rate. Far terrain off reads only the
        // chunks the player had loaded, so the map ends at the explored edge.
        if self.palette_warmed
            && let Some(save_dir) = crate::local_save_dir(host)
        {
            let (target_dimension, target_layer) =
                view.map_or((dimension, layer), |v| (v.dimension, v.layer));
            let visible = view.and_then(|v| {
                let bpp =
                    (v.span[0] / v.width.max(1) as f64).max(v.span[1] / v.height.max(1) as f64);
                (bpp <= 8.0).then(|| {
                    let half_x = (v.span[0] * 0.5).max(16.0);
                    let half_z = (v.span[1] * 0.5).max(16.0);
                    [
                        (((v.center[0] - half_x) / 16.0).floor() as i32).max(focus_chunk[0] - 96),
                        (((v.center[0] + half_x) / 16.0).floor() as i32).min(focus_chunk[0] + 96),
                        (((v.center[1] - half_z) / 16.0).floor() as i32).max(focus_chunk[1] - 96),
                        (((v.center[1] + half_z) / 16.0).floor() as i32).min(focus_chunk[1] + 96),
                    ]
                })
            });
            let empty_loaded = BTreeSet::new();
            let loaded_for_dim = if target_dimension == dimension {
                &self.loaded
            } else {
                &empty_loaded
            };
            let target_min_y = if target_dimension == dimension {
                min_y
            } else if target_dimension == Dimension::Overworld {
                -64
            } else {
                0
            };
            self.local_chunks.tick(
                maps,
                session,
                Some(&save_dir),
                target_dimension,
                target_layer,
                version,
                target_min_y,
                visible,
                focus_chunk,
                loaded_for_dim,
                SaveChunks::for_far_terrain(maps.far_terrain()),
            );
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
        if self.state_cache.len() > 8192 {
            self.state_cache.clear();
        }
        // By name the map keeps the colour of the block's default state, which
        // `warm_palette` names first: no other state renames it later.
        if !self.name_palette.contains_key(&name) {
            self.local_chunks
                .palette()
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert_block(name.clone(), info.to_palette_entry());
            self.name_palette.insert(name, info.clone());
        }
        self.state_cache.insert(state, info.clone());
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

    /// A block's colour in `biome` at block column `at`, as every map tile
    /// takes it: its texture by the biome's fixed colours ([`BiomeTints`]).
    fn tint_for_lod(&self, info: &BlockInfo, biome: &str, at: [i32; 2]) -> u32 {
        match info.tint_kind() {
            TintKind::None => info.rgb,
            TintKind::Fixed(fixed) => multiply_rgb(info.rgb, fixed),
            // Water is drawn in the biome's water colour itself.
            TintKind::Water if info.water => {
                biome_tint(&self.biome_tints, TintKind::Water, biome, at)
            }
            kind => multiply_rgb(info.rgb, biome_tint(&self.biome_tints, kind, biome, at)),
        }
    }

    /// The tint a block's own state gives a face (`block_tint_color`), for a
    /// tinted block that takes no biome colour: the same wherever the state
    /// stands.
    fn state_tint(
        &mut self,
        host: &dyn ClientHost,
        state: BlockState,
        tint_index: i32,
        pos: [i32; 3],
    ) -> Option<u32> {
        if let Some(&tint) = self.tint_cache.get(&state) {
            return tint;
        }
        let tint = host
            .block_tint_color(state, tint_index, pos)
            .map(|t| t & 0x00ff_ffff)
            .filter(|&t| valid_tint(t));
        if self.tint_cache.len() > 8192 {
            self.tint_cache.clear();
        }
        self.tint_cache.insert(state, tint);
        tint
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
        // Grass, leaves and water take their biome's fixed colours, as in the
        // save reader's and the far tiles; the map does not blend them across
        // a border, so a biome has the same colour in all three.
        let rgb = match info.tint_kind() {
            TintKind::None if info.tint_index >= 0 => self
                .state_tint(host, state, info.tint_index, pos)
                .map_or(info.rgb, |tint| multiply_rgb(info.rgb, tint)),
            _ => self.tint_for_lod(&info, biome.unwrap_or("minecraft:plains"), [pos[0], pos[2]]),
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
        self.check_lod_states(host, level, chunks, &surface);
        let mut out = Vec::with_capacity(chunks.len());
        for (ci, &chunk) in chunks.iter().enumerate() {
            let slice = &surface[ci * 256..(ci + 1) * 256];
            out.push(self.build_tile_from_surface(host, level, layer, chunk, slice, min_y, max_y));
        }
        out
    }

    /// Far terrain names each cell's material by its number in the game's
    /// state table (`Block.BLOCK_STATE_REGISTRY`), which the SDK does not look
    /// up. Minecraft numbers that table in one pass: each block in
    /// registration order takes the next ids, one per state in
    /// `getPossibleStates` order. The SDK lists both orders (`block_keys`,
    /// `states_of`), so the table is that pass again, fixed for the world;
    /// nothing has to be learned from what the map happens to see.
    fn ensure_lod_states(&mut self, host: &dyn ClientHost) {
        if !self.lod_states.is_empty() || self.lod_check.done {
            return;
        }
        let states = host.block_states();
        let mut table = Vec::with_capacity(32 * 1024);
        for block in host.block_keys() {
            // A block without its states leaves every number after it
            // unknown: try again once the table is complete.
            let Some(range) = states.states_of(block) else {
                return;
            };
            table.extend(range.iter());
        }
        if !table.is_empty() {
            self.lod_states = table;
            self.lod_states_version += 1;
        }
    }

    /// The block far-terrain state `id` stands for (see
    /// [`Self::ensure_lod_states`]); None before the table is built and for a
    /// number past its end.
    fn lod_state_info(&mut self, host: &dyn ClientHost, id: u32) -> Option<BlockInfo> {
        let state = *self.lod_states.get(id as usize)?;
        Some(self.block_info(host, state))
    }

    /// Compare the state table with the loaded chunks, once a world: a
    /// chunk's level-0 far tile holds each column's top run, whose block the
    /// client holds just below the run's top (the surface itself, or the
    /// ground under a snow layer or a plant that far terrain leaves out).
    /// Should Horizon ever number its states otherwise, the table is dropped
    /// and far cells are guessed from their biomes rather than painted with
    /// the wrong blocks.
    fn check_lod_states(
        &mut self,
        host: &dyn ClientHost,
        level: LevelRef,
        chunks: &[[i32; 2]],
        surface: &[Option<SurfaceColumn>],
    ) {
        if self.lod_check.done
            || self.lod_states.is_empty()
            || self.last_lod_check.elapsed() < LOD_CHECK_INTERVAL
        {
            return;
        }
        self.last_lod_check = Instant::now();
        let keys: Vec<(i32, i32, u8)> = chunks.iter().map(|c| (c[0], c[1], 0)).collect();
        let Ok(tiles) = host.client_lod_columns(&keys) else {
            return;
        };
        for (ci, tile) in tiles.into_iter().enumerate() {
            let Some(tile) = tile else {
                continue;
            };
            if tile.cell_width != 1 || tile.columns.len() != 256 {
                continue;
            }
            for (i, col) in tile.columns.iter().enumerate() {
                let (Some(col), Some(Some(s))) = (col, surface.get(ci * 256 + i)) else {
                    continue;
                };
                let top = i32::from(col.top_y);
                // Above the client's surface the tile lags an edit.
                if top > s.height {
                    continue;
                }
                let state = if top == s.height {
                    s.block
                } else {
                    let x = chunks[ci][0] * 16 + (i % 16) as i32;
                    let z = chunks[ci][1] * 16 + (i / 16) as i32;
                    let Some(state) = level.block_state(host, [x, top - 1, z]) else {
                        continue;
                    };
                    state
                };
                let held = self.block_info(host, state);
                if held.air {
                    continue;
                }
                // Far terrain draws water plants and waterlogged blocks as water.
                let liquid = |info: &BlockInfo| info.water || info.aquatic;
                let agrees = self.lod_state_info(host, col.state.0).is_some_and(|named| {
                    named.name == held.name || liquid(&named) && liquid(&held)
                });
                if agrees {
                    self.lod_check.agree += 1;
                } else {
                    self.lod_check.disagree += 1;
                }
            }
        }
        let LodStateCheck {
            agree, disagree, ..
        } = self.lod_check;
        if agree + disagree < LOD_CHECK_CELLS {
            return;
        }
        self.lod_check.done = true;
        // Edits the far tile lags and blocks it reduces differ here and there;
        // a table numbered otherwise would agree almost nowhere.
        if agree < disagree {
            self.lod_states.clear();
            self.lod_states_version += 1;
            eprintln!(
                "[minimap] far terrain numbers its block states otherwise ({agree} of {} loaded cells agree): far cells are drawn from their biomes",
                agree + disagree
            );
        } else {
            eprintln!(
                "[minimap] far terrain state table holds: {agree} of {} loaded cells agree",
                agree + disagree
            );
        }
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
        // A chunk without a single block has no data yet (or no longer, while
        // it unloads): no tile, as `local_chunks` reads none for such a chunk.
        // Stored empty, it counted as known void, cut the far terrain out and
        // left a black square at the edge of the loaded area.
        if !(0..256).any(|i| present[i] && heights[i] > min_y) {
            return None;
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

            let max_translucent_depth = if matches!(layer, Layer::Below(_)) {
                32
            } else {
                36
            };
            let mut y = if !column_blocks[i].is_empty() {
                start_y - 1
            } else {
                start_y
            };
            let mut visible_steps = usize::from(
                column_blocks[i]
                    .first()
                    .is_some_and(|(_, b)| !b.air && !b.hidden),
            );
            // Walk past invisible ceilings (`barrier`, `light`, `structure_void`,
            // air gaps below sky roofs on servers like Hypixel) without burning
            // the translucent depth budget, so arenas under Y=255 barrier roofs
            // still sample cleanly.
            while y >= min_y && visible_steps < max_translucent_depth {
                let Some(state) = level.block_state(host, [wx, y, wz]) else {
                    break;
                };
                let block = self.resolve_block(host, state, [wx, y, wz], biome);
                let opaque =
                    !block.air && !block.hidden && block.alpha == 0 && !block.water && !block.flat;
                if !block.air && !block.hidden {
                    column_blocks[i].push((y, block));
                    visible_steps += 1;
                    if opaque {
                        break;
                    }
                }
                y -= 1;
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

    /// Order the far tiles to ask for: every level's tiles around the player,
    /// where Horizon keeps them, whatever part of the world the map shows.
    /// The map only decides which go first: those on screen, then those
    /// nearest its centre. Asking only around the map's centre left the rest
    /// of a zoomed-out map with the coarse tiles it had, so a place sharpened
    /// only once the map had been zoomed in on it.
    fn plan_lod(
        &mut self,
        dimension: Dimension,
        player: [i64; 2],
        view: Option<&View>,
        now: Instant,
    ) {
        self.lod_planned = Some((now, dimension));
        self.lod_likely.clear();
        self.lod_unlikely.clear();
        if self.lod_probes.len() > MAX_LOD_PROBES {
            self.lod_probes.retain(|(d, key), _| {
                *d == dimension
                    && lod_tile_distance(*key, player) <= 2 * LOD_PROBE_TILES * (16 << key.level)
            });
        }
        let focus = view.map_or(player, |v| {
            [v.center[0].floor() as i64, v.center[1].floor() as i64]
        });
        // A turned minimap shows the corners of a larger square.
        let screen = view.map(|v| {
            let reach = if v.angle == 0.0 {
                0.5
            } else {
                0.5 * std::f64::consts::SQRT_2
            };
            let half = [v.span[0] * reach, v.span[1] * reach];
            [
                (v.center[0] - half[0]).floor() as i64,
                (v.center[1] - half[1]).floor() as i64,
                (v.center[0] + half[0]).ceil() as i64,
                (v.center[1] + half[1]).ceil() as i64,
            ]
        });
        let mut likely = Vec::new();
        let mut unlikely = Vec::new();
        for level in 0..=MAX_LOD_LEVEL {
            let size = 16_i64 << level;
            let (px, pz) = (player[0].div_euclid(size), player[1].div_euclid(size));
            for tz in pz - LOD_PROBE_TILES..=pz + LOD_PROBE_TILES {
                for tx in px - LOD_PROBE_TILES..=px + LOD_PROBE_TILES {
                    let (Ok(x), Ok(z)) = (i32::try_from(tx), i32::try_from(tz)) else {
                        continue;
                    };
                    let key = LodKey { x, z, level };
                    let probe = self.lod_probes.get(&(dimension, key));
                    if probe.is_some_and(|p| p.next > now) {
                        continue;
                    }
                    // A far tile over loaded chunks holds nothing they don't.
                    if level <= 2 && self.tile_chunks_loaded(key) {
                        continue;
                    }
                    let onscreen = screen.is_some_and(|[x0, z0, x1, z1]| {
                        tx * size < x1
                            && tz * size < z1
                            && tx * size + size > x0
                            && tz * size + size > z0
                    });
                    let drawn = probe.is_some_and(|p| p.drawn.is_some());
                    let wanted = LodWanted {
                        class: u8::from(drawn) * 2 + u8::from(!onscreen),
                        distance: lod_tile_distance(key, focus),
                        level,
                        x,
                        z,
                    };
                    if lod_likely(key, player)
                        || probe.is_some_and(|p| p.drawn.is_some() && p.misses == 0)
                    {
                        likely.push(wanted);
                    } else {
                        unlikely.push(wanted);
                    }
                }
            }
        }
        likely.sort_unstable();
        unlikely.sort_unstable();
        self.lod_likely = likely.into();
        self.lod_unlikely = unlikely.into();
    }

    /// Whether every chunk under the far tile is loaded (and so sampled).
    fn tile_chunks_loaded(&self, key: LodKey) -> bool {
        let chunks = 1_i32 << key.level;
        let (x0, z0) = (key.x * chunks, key.z * chunks);
        (0..chunks).all(|dz| (0..chunks).all(|dx| self.loaded.contains(&[x0 + dx, z0 + dz])))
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
        let player = [player_pos[0].floor() as i64, player_pos[2].floor() as i64];
        if self
            .lod_planned
            .is_none_or(|(at, d)| d != dimension || now.duration_since(at) >= LOD_PLAN_INTERVAL)
        {
            self.plan_lod(dimension, player, view, now);
        }

        // A tile that answers costs a footprint, and only `slots` of them are
        // drawn a poll, so few of the likely ones are asked for at a time; a
        // miss is cheap.
        let mut requests: Vec<(i32, i32, u8)> = Vec::with_capacity(MAX_LOD_REQUESTS);
        let due = |probes: &BTreeMap<(Dimension, LodKey), LodProbe>, wanted: &LodWanted| {
            let key = LodKey {
                x: wanted.x,
                z: wanted.z,
                level: wanted.level,
            };
            probes.get(&(dimension, key)).is_none_or(|p| p.next <= now)
        };
        while requests.len() < slots * 2
            && let Some(wanted) = self.lod_likely.pop_front()
        {
            if due(&self.lod_probes, &wanted) {
                requests.push((wanted.x, wanted.z, wanted.level));
            }
        }
        while requests.len() < MAX_LOD_REQUESTS
            && let Some(wanted) = self.lod_unlikely.pop_front()
        {
            if due(&self.lod_probes, &wanted) {
                requests.push((wanted.x, wanted.z, wanted.level));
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

        self.ensure_lod_states(host);
        let materials = self.lod_states_version;
        let mut ready: Vec<(LodKey, LodTileFootprint, u64)> = Vec::new();
        for ((x, z, level), maybe_tile) in requests.into_iter().zip(tiles) {
            let key = LodKey { x, z, level };
            let likely = lod_likely(key, player);
            let probe = self.lod_probes.entry((dimension, key)).or_insert(LodProbe {
                next: now,
                misses: 0,
                drawn: None,
                version: LOD_FINAL,
            });
            let Some(footprint) = maybe_tile
                .filter(|f| f.columns.len() == 256 && f.columns.iter().any(Option::is_some))
            else {
                probe.misses = probe.misses.saturating_add(1);
                let cooldown = if likely {
                    LOD_MISS_COOLDOWN
                } else {
                    LOD_UNLIKELY_COOLDOWN
                };
                probe.next = now + cooldown * (1_u32 << (probe.misses - 1).min(3));
                continue;
            };
            probe.misses = 0;
            let fingerprint = lod_fingerprint(&footprint);
            if probe.drawn == Some(fingerprint)
                && (probe.version == LOD_FINAL || probe.version == materials)
            {
                probe.next = now + LOD_RECHECK;
                continue;
            }
            // Past the slots it stays due and is asked for again.
            if ready.len() < slots {
                ready.push((key, footprint, fingerprint));
            }
        }
        if ready.is_empty() {
            return;
        }

        // Batch `client_far_surface` across all ready LOD footprints in one SDK call.
        let mut all_coords = Vec::with_capacity(ready.len() * 256);
        for (key, footprint, _) in &ready {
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
        // Far terrain leaves the snow layer out, and the generator's water is
        // from before it froze: both are drawn in the colours the loaded
        // chunks give snow and ice, so they don't change shade where those end.
        let snow_info = self.resolve_block_by_name(host, "minecraft:snow");
        let snow_rgb = self.tint_for_lod(&snow_info, "minecraft:snowy_plains", [0, 0]);
        let ice_info = self.resolve_block_by_name(host, "minecraft:ice");
        let ice_rgb = self.tint_for_lod(&ice_info, "minecraft:frozen_ocean", [0, 0]);
        let mut tiles_to_submit = Vec::with_capacity(ready.len());
        for (ti, (key, footprint, fingerprint)) in ready.into_iter().enumerate() {
            let surfaces = &all_surfaces[ti * 256..(ti + 1) * 256];
            let cells = &all_coords[ti * 256..(ti + 1) * 256];
            let mut pixels = vec![0u8; 256 * 4];
            let mut heights = [0i32; 256];
            let mut biomes: Vec<Option<Arc<str>>> = vec![None; 256];
            let mut interned_biomes: Vec<Arc<str>> = Vec::with_capacity(8);
            // A cell drawn from what it holds repaints what the cache stored
            // for it, and so does a guess where a coarse tile's colour was
            // drawn before. A guess without any far surface only fills a gap.
            let mut refresh = [false; 256];
            let mut guessed = false;
            for idx in 0..256 {
                let Some(col) = &footprint.columns[idx] else {
                    continue;
                };
                let top_y = i32::from(col.top_y);
                heights[idx] = top_y;
                let own = surfaces[idx]
                    .as_ref()
                    .filter(|s| surface_fits(col.top_y, col.min_y, s));
                let biome_name = own.map_or(col.biome.as_str(), |s| s.biome.as_str());
                biomes[idx] = Some(intern_biome(&mut interned_biomes, biome_name));
                let named = match own {
                    Some(_) => None,
                    None => self
                        .lod_state_info(host, col.state.0)
                        .filter(|info| !info.air)
                        .map(|info| (!info.water && !info.aquatic).then_some(info.name)),
                };
                // The cell's own surface, else its top run by its state, else
                // a guess from its biome (only while the state table is not
                // built). A fluid run is open water: ice is a block of its own.
                let canopy = || {
                    surfaces[idx]
                        .as_ref()
                        .filter(|s| s.water.is_none() && top_y >= s.height + 3)
                        .and_then(|_| biome_canopy(biome_name))
                };
                let (block_name, water, exact): (
                    std::borrow::Cow<'_, str>,
                    Option<(u32, bool)>,
                    bool,
                ) = match (own, named) {
                    (Some(s), _) => (
                        s.block.as_str().into(),
                        s.water.filter(|w| *w > s.height).map(|w| {
                            // The generator's surface is from before
                            // `features` froze the water: freeze it
                            // where Minecraft does.
                            let (x, z) = cells[idx];
                            let freezes = water_freezes(biome_name, [x, w - 1, z]);
                            (LOD_WATER_DEPTH, freezes)
                        }),
                        true,
                    ),
                    (None, Some(Some(name))) => (name.into(), None, true),
                    // The top run keeps only the water, a block of it: a
                    // tile refined from generated chunks holds neither
                    // the ground under it nor its depth. A coarser tile's
                    // surface would paint one floor and depth over a cell
                    // many blocks wide, squares of a shade each: it takes
                    // the floor Minecraft makes under such water instead,
                    // as deep water.
                    (None, Some(None)) => (
                        lod_water_floor(biome_name).into(),
                        Some((LOD_WATER_DEPTH, false)),
                        true,
                    ),
                    (None, None) => (
                        canopy()
                            .unwrap_or_else(|| biome_surface_fallback(biome_name, top_y))
                            .into(),
                        None,
                        false,
                    ),
                };
                refresh[idx] = exact || surfaces[idx].is_some();
                guessed |= !exact;
                let block_name = block_name.as_ref();
                let info = self.resolve_block_by_name(host, block_name);
                let at = [cells[idx].0, cells[idx].1];
                let mut rgb = self.tint_for_lod(&info, biome_name, at);
                if let Some((depth, freezes)) = water {
                    let water_rgb = self.tint_for_lod(&water_info, biome_name, at);
                    rgb = lod_water_color(Some(rgb), water_rgb, depth, freezes, ice_rgb);
                } else if block_name == "minecraft:water" {
                    // No far surface here, so the biome fallback guessed open
                    // water: freeze it where Minecraft would, like the branch above.
                    let (x, z) = cells[idx];
                    if water_freezes(biome_name, [x, top_y - 1, z]) {
                        rgb = ice_rgb;
                    }
                } else if snows_at(biome_name, [cells[idx].0, top_y, cells[idx].1]) {
                    // Far terrain keeps only full blocks, so it reports the ground
                    // and the treetops under the snow layer: cover both where
                    // Minecraft's snow settles, so the map doesn't turn green
                    // where the loaded chunks end.
                    rgb = lod_snowy_biome_color(block_name, rgb, snow_rgb);
                } else if col.top_y > 95 && biome_name.contains("snow") {
                    rgb = lod_snow_color(block_name, rgb, snow_rgb, true);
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
                    biomes: crate::runtime::maps::BiomeGrid::from_vec(biomes),
                },
                refresh,
                guessed,
                fingerprint,
            ));
        }

        for (key, tile, refresh, guessed, fingerprint) in tiles_to_submit {
            // The cache repaints a whole tile or only fills its gaps: send the
            // cells that repaint and those that fill as two parts.
            let mut accepted = true;
            for refresh_colors in [true, false] {
                let mut part = tile.clone();
                for (i, pixel) in part.pixels.chunks_exact_mut(4).enumerate() {
                    if refresh[i] != refresh_colors {
                        pixel.fill(0);
                    }
                }
                if part.pixels.chunks_exact(4).any(|p| p[3] != 0) {
                    accepted &= maps.submit_lod_with_palette(
                        session,
                        dimension,
                        key,
                        refresh_colors,
                        move || part,
                    );
                }
            }
            // Not accepted (the cache is busy), it stays due and is drawn later.
            if accepted && let Some(probe) = self.lod_probes.get_mut(&(dimension, key)) {
                probe.drawn = Some(fingerprint);
                probe.version = if guessed {
                    self.lod_states_version
                } else {
                    LOD_FINAL
                };
                probe.next = now
                    + if guessed {
                        LOD_GUESS_RECHECK
                    } else {
                        LOD_RECHECK
                    };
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
            let rgb = sampler.tint_for_lod(&info, biome, [0, 0]);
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
        let acacia_rgb = sampler.tint_for_lod(&acacia, "minecraft:savanna", [0, 0]);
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
            sampler.tint_for_lod(&cherry, "minecraft:cherry_grove", [0, 0]),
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
