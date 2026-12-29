// SPDX-License-Identifier: GPL-3.0-only
//! Resource-pack-aware map decorations drawn through Horizon's public GUI API.
use crate::{
    palette::{decode_texture, pixel_rgba, texture_resource},
    runtime::{
        self, Dimension, MOD_ID,
        maps::Portal,
        minimap::{ArrowStyle, PlayerMarkerKind, Settings, SpearStyle},
    },
};
use mod_api::{ClientHost, DrawContext, Identifier, ItemKey, PackType, TextureAtlasRegistration};
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

const BUTTON: &str = "gui/sprites/widget/button";
const ICON_SIZE: usize = 16;
const PORTAL_SPRITES: [&str; 4] = ["nether_portal", "end_frame", "end_portal", "end_gateway"];
const BUTTON_ICON_SPRITES: [&str; 16] = [
    "add", "back", "edit", "delete", "view", "save", "cancel", "cache", "refresh", "previous",
    "next", "move", "copy", "teleport", "toggle", "info",
];

pub(crate) fn atlas() -> TextureAtlasRegistration {
    let id = Identifier::from_parts(MOD_ID, "map_icons").expect("valid map atlas id");
    TextureAtlasRegistration {
        atlas: id.clone(),
        definition: id,
    }
}

struct Image {
    width: u32,
    height: u32,
    line_size: usize,
    samples: usize,
    pixels: Vec<u8>,
}

impl Image {
    fn load(host: &dyn ClientHost, path: &str) -> Option<Self> {
        let bytes = host.resource(PackType::ClientResources, &texture_resource(path)?)?;
        let (info, pixels) = decode_texture(&bytes)?;
        Some(Self {
            width: info.width,
            height: info.height,
            line_size: info.line_size,
            samples: info.color_type.samples(),
            pixels,
        })
    }

    fn rgba(&self, x: u32, y: u32) -> [u8; 4] {
        let index = y as usize * self.line_size + x as usize * self.samples;
        pixel_rgba(&self.pixels[index..index + self.samples])
    }
}

struct AtlasIcon {
    name: String,
    size: [u32; 2],
}

impl AtlasIcon {
    fn draw(&self, draw: &mut dyn DrawContext, dst: [f32; 4]) -> bool {
        self.draw_tinted(draw, dst, None)
    }

    fn draw_tinted(&self, draw: &mut dyn DrawContext, dst: [f32; 4], tint: Option<u32>) -> bool {
        let [w, h] = self.size.map(|v| v as f32);
        draw.sprite(&self.name, [0., 0., w, h], dst, tint)
    }

    fn draw_crop(&self, draw: &mut dyn DrawContext, dst: [f32; 4], crop: [f32; 4]) -> bool {
        let [w, h] = self.size.map(|v| v as f32);
        let [x, y, width, height] = crop;
        draw.sprite(&self.name, [x * w, y * h, width * w, height * h], dst, None)
    }
}

#[derive(Clone, Copy)]
struct PixelRun {
    x: usize,
    y: usize,
    width: usize,
    argb: u32,
}

fn runs(pixels: &[u32; ICON_SIZE * ICON_SIZE]) -> Vec<PixelRun> {
    let mut result = Vec::new();
    for (y, row) in pixels.chunks_exact(ICON_SIZE).enumerate() {
        let mut x = 0;
        while x < ICON_SIZE {
            let start = x;
            let argb = row[x];
            x += 1;
            while x < ICON_SIZE && row[x] == argb {
                x += 1;
            }
            if argb >> 24 != 0 {
                result.push(PixelRun {
                    x: start,
                    y,
                    width: x - start,
                    argb,
                });
            }
        }
    }
    result
}

struct MarkerIcon {
    outline: Vec<PixelRun>,
    body: Vec<PixelRun>,
    overlay: Vec<PixelRun>,
}

fn item_pixels(
    host: &dyn ClientHost,
    name: &str,
    tint: [u8; 3],
) -> Option<[u32; ICON_SIZE * ICON_SIZE]> {
    let image = Image::load(host, &format!("item/{name}"))?;
    let pixels = std::array::from_fn(|index| {
        let x = index % ICON_SIZE;
        let y = index / ICON_SIZE;
        // Pixel art stays crisp at high pack resolutions. Read only the first
        // square if a pack uses an animated strip for the inventory sprite.
        let side = image.width.min(image.height);
        let sample = |p: usize| ((p * 2 + 1) as u32 * side / (2 * ICON_SIZE as u32)).min(side - 1);
        let [r, g, b, a] = image.rgba(sample(x), sample(y));
        let shade = |value, tint| (u16::from(value) * u16::from(tint) / 255) as u8;
        u32::from_be_bytes([a, shade(r, tint[0]), shade(g, tint[1]), shade(b, tint[2])])
    });
    pixels
        .iter()
        .any(|pixel| pixel >> 24 != 0)
        .then_some(pixels)
}

impl MarkerIcon {
    fn from_layers(
        base: [u32; ICON_SIZE * ICON_SIZE],
        head: Option<[u32; ICON_SIZE * ICON_SIZE]>,
    ) -> Self {
        let opaque = |index: usize| {
            base[index] >> 24 > 96 || head.as_ref().is_some_and(|head| head[index] >> 24 > 96)
        };
        let outline = std::array::from_fn(|i| {
            let x = i % ICON_SIZE;
            let y = i / ICON_SIZE;
            let adjacent = (x > 0 && opaque(i - 1))
                || (x + 1 < ICON_SIZE && opaque(i + 1))
                || (y > 0 && opaque(i - ICON_SIZE))
                || (y + 1 < ICON_SIZE && opaque(i + ICON_SIZE));
            if !opaque(i) && adjacent {
                0xc9161820
            } else {
                0
            }
        });
        Self {
            outline: runs(&outline),
            body: runs(&base),
            overlay: head.as_ref().map_or_else(Vec::new, runs),
        }
    }

    fn load(host: &dyn ClientHost, name: &str) -> Option<Self> {
        let (base, head) = if name == "tipped_arrow" {
            (
                item_pixels(host, "tipped_arrow_base", [255; 3])?,
                item_pixels(host, "tipped_arrow_head", [107, 163, 230]),
            )
        } else {
            (item_pixels(host, name, [255; 3])?, None)
        };
        Some(Self::from_layers(base, head))
    }

    /// Crisp pixel-art fallback if a resource pack omits or fails to decode an
    /// arrow item PNG, so Arrow mode never silently falls back to Classic.
    fn fallback_arrow(style: ArrowStyle) -> Self {
        let mut px = [0u32; ICON_SIZE * ICON_SIZE];
        let mut put = |x: usize, y: usize, argb: u32| {
            if x < ICON_SIZE && y < ICON_SIZE {
                px[y * ICON_SIZE + x] = argb;
            }
        };
        let tip = match style {
            ArrowStyle::Standard => 0xffd8dde4,
            ArrowStyle::Spectral => 0xffffdd63,
            ArrowStyle::Tipped => 0xff6ba3e6,
        };
        let shaft = match style {
            ArrowStyle::Spectral => 0xffe5b83b,
            _ => 0xff9b7140,
        };
        let fletch = 0xfff0f0f0;
        for d in 3..=11 {
            put(d, 15 - d, shaft);
        }
        // Arrowhead (upper-right)
        for &(x, y) in &[(13, 2), (12, 2), (13, 3), (11, 2), (13, 4), (12, 3)] {
            put(x, y, tip);
        }
        // Fletching (lower-left)
        for &(x, y) in &[
            (2, 13),
            (2, 12),
            (3, 13),
            (1, 13),
            (2, 14),
            (4, 13),
            (2, 11),
        ] {
            put(x, y, fletch);
        }
        Self::from_layers(px, None)
    }

    /// Crisp pixel-art fallback if a resource pack omits or fails to decode a
    /// spear item PNG, so Spear mode never silently falls back to Classic.
    fn fallback_spear(style: SpearStyle) -> Self {
        let mut px = [0u32; ICON_SIZE * ICON_SIZE];
        let mut put = |x: usize, y: usize, argb: u32| {
            if x < ICON_SIZE && y < ICON_SIZE {
                px[y * ICON_SIZE + x] = argb;
            }
        };
        let (head, edge) = match style {
            SpearStyle::Wooden => (0xffb8945f, 0xff8c6d3f),
            SpearStyle::Stone => (0xff9a9a9a, 0xff6e6e6e),
            SpearStyle::Copper => (0xffe07d54, 0xffa85535),
            SpearStyle::Iron => (0xffe2e6ea, 0xffa8b0b8),
            SpearStyle::Golden => (0xffffe04a, 0xffc89c1e),
            SpearStyle::Diamond => (0xff5ce8dc, 0xff29a8a0),
            SpearStyle::Netherite => (0xff5a525a, 0xff383138),
        };
        let shaft = 0xff8a6136;
        for d in 1..=10 {
            put(d, 15 - d, shaft);
        }
        // Longer spearhead at upper-right
        for &(x, y) in &[
            (14, 1),
            (13, 1),
            (14, 2),
            (13, 2),
            (12, 2),
            (13, 3),
            (12, 3),
            (11, 3),
            (12, 4),
            (11, 4),
        ] {
            put(x, y, head);
        }
        for &(x, y) in &[(11, 2), (13, 4), (10, 4), (11, 5)] {
            put(x, y, edge);
        }
        Self::from_layers(px, None)
    }
}

struct FrameColors {
    border: u32,
    face: u32,
}
impl Default for FrameColors {
    fn default() -> Self {
        Self {
            border: 0xff000000,
            face: 0xff6e6e6e,
        }
    }
}

fn frame_colors(image: &Image) -> FrameColors {
    let [w, h] = [image.width, image.height];
    let read = |x, y| {
        let [r, g, b, a] = image.rgba(x, y);
        (a != 0).then_some(u32::from_be_bytes([a, r, g, b]))
    };
    let defaults = FrameColors::default();
    FrameColors {
        border: read(0, h / 2)
            .or_else(|| read(w / 2, 0))
            .unwrap_or(defaults.border),
        face: read(w / 2, h / 2).unwrap_or(defaults.face),
    }
}

#[derive(Default)]
struct Appearance {
    grass: Option<ItemKey>,
    icons: [Option<AtlasIcon>; PORTAL_SPRITES.len()],
    biomes: BTreeMap<&'static str, AtlasIcon>,
    unknown_biome: Option<AtlasIcon>,
    skull: Option<AtlasIcon>,
    buttons: BTreeMap<&'static str, AtlasIcon>,
    arrows: [Option<MarkerIcon>; ArrowStyle::ALL.len()],
    spears: [Option<MarkerIcon>; SpearStyle::ALL.len()],
    markers_from_pack: bool,
    last_retry: Option<Instant>,
    frame: FrameColors,
    button: bool,
}

fn load_atlas_icon(
    host: &dyn ClientHost,
    atlas: &TextureAtlasRegistration,
    path: &str,
    clamp_animated: bool,
) -> Option<AtlasIcon> {
    let sprite = atlas.sprite_name(&Identifier::from_parts(MOD_ID, path).ok()?);
    let [w, h] = host.gui_sprite(&sprite)?.size;
    let height = if clamp_animated { h.min(w) } else { h };
    Some(AtlasIcon {
        name: sprite.to_string(),
        size: [w, height],
    })
}

fn resources() -> MutexGuard<'static, Appearance> {
    static APPEARANCE: OnceLock<Mutex<Appearance>> = OnceLock::new();
    APPEARANCE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn refresh(host: &dyn ClientHost) {
    let atlas = atlas();
    let icons = PORTAL_SPRITES.map(|path| {
        // The portal has square animation frames. If an atlas passes
        // through the strip, use its first frame instead of squeezing it.
        load_atlas_icon(host, &atlas, path, path == "nether_portal")
    });
    let mut biomes = BTreeMap::new();
    for &name in runtime::BIOME_ICON_IDS {
        if let Some(icon) = load_atlas_icon(host, &atlas, &format!("mwwr_biome/{name}"), false) {
            biomes.insert(name, icon);
        }
    }
    let unknown_biome = load_atlas_icon(host, &atlas, "mwwr_biome/unknown", false);
    let skull = load_atlas_icon(host, &atlas, "mwwr_icon/skull", false);
    let mut buttons = BTreeMap::new();
    for &name in &BUTTON_ICON_SPRITES {
        if let Some(icon) = load_atlas_icon(host, &atlas, &format!("mwwr_icon/btn_{name}"), false) {
            buttons.insert(name, icon);
        }
    }
    let grass = Identifier::parse("minecraft:grass_block")
        .ok()
        .and_then(|id| host.item_key(&id));
    let arrows_raw = ArrowStyle::ALL.map(|style| MarkerIcon::load(host, style.name()));
    let spears_raw = SpearStyle::ALL.map(|style| MarkerIcon::load(host, style.name()));
    let markers_from_pack =
        arrows_raw.iter().all(Option::is_some) && spears_raw.iter().all(Option::is_some);
    let arrows = arrows_raw
        .into_iter()
        .zip(ArrowStyle::ALL)
        .map(|(loaded, style)| Some(loaded.unwrap_or_else(|| MarkerIcon::fallback_arrow(style))))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| unreachable!());
    let spears = spears_raw
        .into_iter()
        .zip(SpearStyle::ALL)
        .map(|(loaded, style)| Some(loaded.unwrap_or_else(|| MarkerIcon::fallback_spear(style))))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap_or_else(|_| unreachable!());
    let frame = Image::load(host, BUTTON)
        .as_ref()
        .map_or_else(FrameColors::default, frame_colors);
    let button = Identifier::parse(BUTTON)
        .ok()
        .is_some_and(|id| host.gui_sprite(&id).is_some());
    *resources() = Appearance {
        grass,
        icons,
        biomes,
        unknown_biome,
        skull,
        buttons,
        arrows,
        spears,
        markers_from_pack,
        last_retry: Some(Instant::now()),
        frame,
        button,
    };
}

/// Retry loading item marker textures once `ClientResources` finish mounting
/// (e.g. if `client_setup` fired before packs were ready).
pub(crate) fn ensure_loaded(host: &dyn ClientHost) {
    let needs_retry = {
        let app = resources();
        !app.markers_from_pack
            && app
                .last_retry
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
    };
    if needs_retry {
        refresh(host);
    }
}

pub fn biome_icon(
    draw: &mut dyn DrawContext,
    biome: Option<&str>,
    at: [f32; 2],
    size: f32,
) -> bool {
    let appearance = resources();
    let key = runtime::biome_icon_id(biome);
    let icon = appearance
        .biomes
        .get(key)
        .or(appearance.unknown_biome.as_ref());
    let side = size.round();
    icon.is_some_and(|icon| icon.draw(draw, [at[0].round(), at[1].round(), side, side]))
}

pub fn skull_icon(draw: &mut dyn DrawContext, center: [f32; 2], size: f32) -> bool {
    let appearance = resources();
    let side = size.round();
    appearance.skull.as_ref().is_some_and(|icon| {
        icon.draw(
            draw,
            [
                (center[0] - side * 0.5).round(),
                (center[1] - side * 0.5).round(),
                side,
                side,
            ],
        )
    })
}

pub fn button_icon(
    draw: &mut dyn DrawContext,
    name: &str,
    at: [f32; 2],
    size: f32,
    enabled: bool,
) -> bool {
    let appearance = resources();
    let tint = (!enabled).then_some(0xff888888);
    let side = size.round();
    appearance.buttons.get(name).is_some_and(|icon| {
        icon.draw_tinted(draw, [at[0].round(), at[1].round(), side, side], tint)
    })
}

pub fn dimension_icon(draw: &mut dyn DrawContext, dimension: Dimension, at: [f32; 2]) -> bool {
    let appearance = resources();
    let [x, y] = [at[0].round(), at[1].round()];
    match dimension {
        Dimension::Player => false,
        Dimension::Overworld => appearance
            .grass
            .is_some_and(|item| draw.item(item, [x, y], 16.)),
        Dimension::Nether => appearance.icons[0].as_ref().is_some_and(|icon| {
            draw.fill([x + 1., y, 14., 16.], 0xff20172a);
            icon.draw_crop(
                draw,
                [x + 3., y + 2., 10., 12.],
                [3. / 16., 2. / 16., 10. / 16., 12. / 16.],
            )
        }),
        Dimension::End => appearance.icons[1]
            .as_ref()
            .is_some_and(|icon| icon.draw(draw, [x, y, 16., 16.])),
    }
}

pub fn portal_marker(draw: &mut dyn DrawContext, kind: Portal, [raw_x, raw_y]: [f32; 2]) -> bool {
    let appearance = resources();
    let index = match kind {
        Portal::Nether => 0,
        Portal::End => 2,
        Portal::Gateway => 3,
    };
    let Some(icon) = appearance.icons[index].as_ref() else {
        return false;
    };
    let [x, y] = [raw_x.round(), raw_y.round()];
    let border = 0xff15121c;
    match kind {
        Portal::Nether => {
            draw.fill([x - 4., y - 6., 8., 12.], border);
            icon.draw_crop(
                draw,
                [x - 3., y - 5., 6., 10.],
                [5. / 16., 3. / 16., 6. / 16., 10. / 16.],
            )
        }
        Portal::End => {
            draw.fill([x - 5., y - 5., 10., 10.], border);
            draw.fill([x - 4., y - 4., 8., 8.], 0xffc7ce96);
            icon.draw_crop(
                draw,
                [x - 3., y - 3., 6., 6.],
                [5. / 16., 5. / 16., 6. / 16., 6. / 16.],
            )
        }
        Portal::Gateway => {
            draw.quad([[x, y - 6.], [x + 6., y], [x, y + 6.], [x - 6., y]], border);
            for (row, width) in [2., 4., 6., 8., 6., 4., 2.].into_iter().enumerate() {
                let src_x = (16. - width) / 32.;
                let _ = icon.draw_crop(
                    draw,
                    [x - width / 2., y - 3. + row as f32, width, 1.],
                    [src_x, (4. + row as f32) / 16., width / 16., 1. / 16.],
                );
            }
            true
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MarkerShade {
    Normal,
    OtherDimension,
    Offline,
}

fn marker_color(color: u32, shade: MarkerShade) -> u32 {
    let [a, r, g, b] = color.to_be_bytes();
    let scaled = |v, factor: u8| (u16::from(v) * u16::from(factor) / 255) as u8;
    match shade {
        MarkerShade::Normal => color,
        MarkerShade::OtherDimension => {
            u32::from_be_bytes([scaled(a, 204), scaled(r, 184), scaled(g, 220), b])
        }
        MarkerShade::Offline => {
            let gray = ((u16::from(r) * 3 + u16::from(g) * 6 + u16::from(b)) / 10) as u8;
            u32::from_be_bytes([a, gray, gray, gray])
        }
    }
}

fn marker_transform(center: [f32; 2], forward: [f32; 2], size: f32, x: f32, y: f32) -> [f32; 2] {
    // The default inventory textures point toward the upper-right.
    let scale = size / ICON_SIZE as f32 * std::f32::consts::FRAC_1_SQRT_2;
    let along = (x - y) * scale;
    let across = (x + y - ICON_SIZE as f32) * scale;
    [
        center[0] + along * forward[0] - across * forward[1],
        center[1] + along * forward[1] + across * forward[0],
    ]
}

fn draw_marker_icon(
    draw: &mut dyn DrawContext,
    icon: &MarkerIcon,
    center: [f32; 2],
    forward: [f32; 2],
    size: f32,
    shade: MarkerShade,
) {
    let at = |x, y| marker_transform(center, forward, size, x, y);
    for pixel in icon.outline.iter().chain(&icon.body).chain(&icon.overlay) {
        let (x, y, w) = (pixel.x as f32, pixel.y as f32, pixel.width as f32);
        draw.quad(
            [at(x, y), at(x + w, y), at(x + w, y + 1.), at(x, y + 1.)],
            marker_color(pixel.argb, shade),
        );
    }
}

pub fn player_marker_preview(
    draw: &mut dyn DrawContext,
    kind: PlayerMarkerKind,
    arrow: ArrowStyle,
    spear: SpearStyle,
    center: [f32; 2],
    forward: [f32; 2],
    size: f32,
    shade: MarkerShade,
) -> bool {
    if kind == PlayerMarkerKind::Classic {
        return false;
    }
    let appearance = resources();
    let icon = match kind {
        PlayerMarkerKind::Classic => None,
        PlayerMarkerKind::Arrow => appearance.arrows[arrow as usize].as_ref(),
        PlayerMarkerKind::Spear => appearance.spears[spear as usize].as_ref(),
    };
    if let Some(icon) = icon {
        draw_marker_icon(draw, icon, center, forward, size, shade);
        true
    } else {
        let fallback = match kind {
            PlayerMarkerKind::Classic => return false,
            PlayerMarkerKind::Arrow => MarkerIcon::fallback_arrow(arrow),
            PlayerMarkerKind::Spear => MarkerIcon::fallback_spear(spear),
        };
        draw_marker_icon(draw, &fallback, center, forward, size, shade);
        true
    }
}

pub fn player_marker(
    draw: &mut dyn DrawContext,
    settings: &Settings,
    center: [f32; 2],
    forward: [f32; 2],
    size: f32,
    shade: MarkerShade,
) -> bool {
    player_marker_preview(
        draw,
        settings.player_marker,
        settings.player_arrow,
        settings.player_spear,
        center,
        forward,
        size,
        shade,
    )
}

fn disk(draw: &mut dyn DrawContext, center: [f32; 2], radius: f32, color: u32) {
    let mut previous = [center[0] + radius, center[1]];
    for index in 1..=64 {
        let angle = std::f32::consts::TAU * index as f32 / 64.;
        let (sin, cos) = angle.sin_cos();
        let next = [center[0] + cos * radius, center[1] + sin * radius];
        draw.quad([center, previous, next, center], color);
        previous = next;
    }
}

pub fn minimap_frame(draw: &mut dyn DrawContext, rect: [f32; 4], round: bool) {
    let appearance = resources();
    let [x, y, w, h] = rect;
    if round {
        let center = [x + w / 2., y + h / 2.];
        disk(draw, center, w / 2., appearance.frame.border);
        disk(draw, center, w / 2. - 1., appearance.frame.face);
    } else if appearance.button {
        draw.gui_nine_slice(BUTTON, rect, u32::MAX);
    } else {
        draw.fill(rect, appearance.frame.border);
        draw.fill([x + 1., y + 1., w - 2., h - 2.], appearance.frame.face);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_frame_colors_follow_the_button_texture() {
        let mut pixels = [0x10, 0x20, 0x30, 255].repeat(9);
        pixels[16..20].copy_from_slice(&[0x73, 0x95, 0xb7, 255]);
        let image = Image {
            width: 3,
            height: 3,
            line_size: 12,
            samples: 4,
            pixels,
        };
        let theme = frame_colors(&image);
        assert_eq!(theme.border, 0xff102030);
        assert_eq!(theme.face, 0xff7395b7);
    }

    #[test]
    fn marker_texture_tip_follows_map_heading() {
        let center = [40., 30.];
        for forward in [[0., -1.], [0., 1.], [-1., 0.], [1., 0.]] {
            let tip = marker_transform(center, forward, 16., 15., 1.);
            let tail = marker_transform(center, forward, 16., 1., 15.);
            for axis in 0..2 {
                assert!(
                    (tip[axis]
                        - center[axis]
                        - 14. * std::f32::consts::FRAC_1_SQRT_2 * forward[axis])
                        .abs()
                        < 0.001
                );
                assert!((tip[axis] + tail[axis] - 2. * center[axis]).abs() < 0.001);
            }
        }
    }
}
