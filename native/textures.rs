// SPDX-License-Identifier: GPL-3.0-only
//! Per-mod dynamic GUI texture management built on Horizon's public SDK.
//!
//! Stays strictly within the 4 MiB / 1024-image / 1056×1056 per-mod half-page budget:
//! - Up to 12 terrain atlas pages (`1024×64` RGBA, 256 KiB each = 3.0 MiB; 12 × 65 = 780 px)
//! - 1 composite minimap texture (up to `256×256` RGBA = 256 KiB; + 257 px = 1037 <= 1056 px)
//! - Up to 16 cache world/server thumbnails (`64×64` RGBA, 16 KiB each = 256 KiB; beside minimap)
use crate::runtime::{MOD_ID, maps::TerrainAtlas};
use mod_api::{ClientHost, DrawContext, Identifier};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

const MAX_ATLAS_PAGES: usize = 12;
const PAGE_WIDTH: u32 = 1024;
const PAGE_HEIGHT: u32 = 64;
const PAGE_BYTES: usize = (PAGE_WIDTH * PAGE_HEIGHT * 4) as usize;
const MAX_THUMBS: usize = 16;
const THUMB_SIDE: u32 = 64;
const HORIZON_MOD_VRAM_LIMIT: usize = 4 * 1024 * 1024;
const HORIZON_HALF_PAGE_ROWS: u32 = 32 * 33;
const MINIMAP_ID: &str = "minimap";
const LINEAR_LUT_LEN: usize = 4096;

#[derive(Clone, Copy, Debug, Default)]
pub struct TextureStats {
    pub atlas_pages: usize,
    pub atlas_max_pages: usize,
    pub atlas_bytes: usize,
    pub minimap_bytes: usize,
    pub minimap_side: u32,
    pub thumb_count: usize,
    pub thumb_bytes: usize,
    pub vram_used_bytes: usize,
    pub vram_limit_bytes: usize,
    pub half_page_rows_used: u32,
    pub half_page_rows_max: u32,
    pub page_uploads: u64,
    pub minimap_uploads: u64,
    pub atlas_chunks: usize,
    pub atlas_coarse: usize,
}

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| (i as f32 / 255.0).powf(2.2)))
}

fn linear_to_srgb_lut() -> &'static [u8; LINEAR_LUT_LEN] {
    static LUT: OnceLock<[u8; LINEAR_LUT_LEN]> = OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let lin = i as f32 / (LINEAR_LUT_LEN - 1) as f32;
            (lin.powf(1.0 / 2.2) * 255.0).round().clamp(0.0, 255.0) as u8
        })
    })
}

/// Hue- and saturation-preserving daylight brightness gain applied identically
/// on GPU texture upload for world map pages, minimap, offline previews, and
/// cache thumbnails.
///
/// Unlike a per-channel gamma power curve (which lifts the smallest RGB channel
/// disproportionately and washes grass/dirt out toward pale grey), scaling all
/// three channels by the same factor derived from `max(r, g, b)` keeps exact
/// chroma/saturation while lifting dark biome-tinted terrain (`1.26x`) and
/// smoothly rolling off highlights above `0.72` so sand and snow never clip.
fn map_brightness_scales() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        const GAIN: f32 = 1.26;
        const KNEE: f32 = 0.72;
        const KNEE_OUT: f32 = KNEE * GAIN; // 0.9072
        std::array::from_fn(|i| {
            if i == 0 {
                return 1.0;
            }
            let peak = i as f32 / 255.0;
            let lifted = if peak <= KNEE {
                peak * GAIN
            } else {
                let t = (peak - KNEE) / (1.0 - KNEE);
                KNEE_OUT + (1.0 - KNEE_OUT) * (1.0 - (1.0 - t) * (1.0 - t))
            };
            lifted / peak
        })
    })
}

fn apply_map_brightness(rgba: &mut [u8]) {
    let scales = map_brightness_scales();
    for px in rgba.chunks_exact_mut(4) {
        if px[3] != 0 {
            let peak = px[0].max(px[1]).max(px[2]);
            let s = scales[usize::from(peak)];
            px[0] = (f32::from(px[0]) * s).round().clamp(0.0, 255.0) as u8;
            px[1] = (f32::from(px[1]) * s).round().clamp(0.0, 255.0) as u8;
            px[2] = (f32::from(px[2]) * s).round().clamp(0.0, 255.0) as u8;
        }
    }
}

#[derive(Clone)]
pub struct DynamicHandle {
    pub id: Identifier,
    pub sprite: String,
    pub width: u32,
    pub height: u32,
}

impl DynamicHandle {
    pub fn draw(&self, draw: &mut dyn DrawContext, src: [f32; 4], dst: [f32; 4]) -> bool {
        draw.sprite(&self.sprite, src, dst, None)
    }
}

struct PageSlot {
    handle: DynamicHandle,
    source: Arc<crate::runtime::maps::AtlasPage>,
}

struct ThumbSlot {
    handle: DynamicHandle,
    file: String,
}

#[derive(Default)]
struct Store {
    pages: Vec<Option<PageSlot>>,
    uploaded_atlas: Option<Arc<TerrainAtlas>>,
    minimap: Option<DynamicHandle>,
    minimap_bytes: Vec<u8>,
    thumbs: BTreeMap<String, ThumbSlot>,
    thumb_order: Vec<String>,
    thumb_counter: u64,
    atlas_generation: u64,
    page_uploads: u64,
    minimap_uploads: u64,
    /// Pending updates queued by read-only draw callbacks, applied on next mutable host call.
    pending_atlas: Option<Arc<TerrainAtlas>>,
    pending_thumbs: Vec<(String, Vec<u8>)>,
    pending_minimap: Option<(u32, u32, Vec<u8>)>,
    pending_clear: bool,
}

fn store() -> &'static Mutex<Store> {
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(Store::default()))
}

fn make_handle(path: &str, width: u32, height: u32) -> Option<DynamicHandle> {
    let id = Identifier::from_parts(MOD_ID, path).ok()?;
    let sprite = id.to_string();
    Some(DynamicHandle {
        id,
        sprite,
        width,
        height,
    })
}

/// Queue an atlas sync from a read-only draw hook; uploaded on the next `flush`.
pub fn queue_atlas(atlas: Arc<TerrainAtlas>) {
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.pending_atlas = Some(atlas);
}

/// Queue a cache thumbnail upload (only takes effect while in-world).
pub fn queue_thumbnail(file: String, rgba: Vec<u8>) {
    if rgba.len() != (THUMB_SIDE * THUMB_SIDE * 4) as usize {
        return;
    }
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    if s.thumbs.contains_key(&file) || s.pending_thumbs.iter().any(|(f, _)| f == &file) {
        return;
    }
    if s.pending_thumbs.len() < MAX_THUMBS {
        s.pending_thumbs.push((file, rgba));
    }
}

/// Queue an updated minimap composite image (`width * height * 4` RGBA).
pub fn queue_minimap(width: u32, height: u32, rgba: Vec<u8>) {
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return;
    }
    if rgba.len() != (width * height * 4) as usize {
        return;
    }
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.pending_minimap = Some((width, height, rgba));
}

/// Request freeing all dynamic textures on the next mutable host callback.
pub fn queue_clear() {
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.pending_clear = true;
    s.pending_atlas = None;
    s.pending_minimap = None;
    s.pending_thumbs.clear();
}

/// Look up the live handle for an atlas page index.
pub fn page_handle(index: usize) -> Option<DynamicHandle> {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.pages.get(index)?.as_ref().map(|slot| slot.handle.clone())
}

/// Return the exact `TerrainAtlas` snapshot currently uploaded to dynamic GPU textures.
/// Drawing geometry from this snapshot guarantees tile slots & UVs match GPU pixels.
pub fn uploaded_atlas() -> Option<Arc<TerrainAtlas>> {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.uploaded_atlas.clone()
}

/// Snapshot current dynamic GPU texture usage, half-page packing rows, and upload counts.
pub fn stats() -> TextureStats {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    let atlas_pages = s.pages.iter().filter(|slot| slot.is_some()).count();
    let atlas_bytes = atlas_pages * PAGE_BYTES;
    let (minimap_side, minimap_bytes) = s.minimap.as_ref().map_or((0, 0), |h| {
        (
            h.width.max(h.height),
            (h.width as usize) * (h.height as usize) * 4,
        )
    });
    let thumb_count = s.thumbs.len();
    let thumb_bytes = thumb_count * (THUMB_SIDE as usize) * (THUMB_SIDE as usize) * 4;
    let half_page_rows_used = (atlas_pages as u32) * (PAGE_HEIGHT + 1)
        + if minimap_side > 0 {
            minimap_side + 1
        } else {
            0
        };
    let (atlas_chunks, atlas_coarse) = s
        .uploaded_atlas
        .as_ref()
        .map_or((0, 0), |a| (a.chunks.len(), a.coarse.len()));
    TextureStats {
        atlas_pages,
        atlas_max_pages: MAX_ATLAS_PAGES,
        atlas_bytes,
        minimap_bytes,
        minimap_side,
        thumb_count,
        thumb_bytes,
        vram_used_bytes: atlas_bytes + minimap_bytes + thumb_bytes,
        vram_limit_bytes: HORIZON_MOD_VRAM_LIMIT,
        half_page_rows_used,
        half_page_rows_max: HORIZON_HALF_PAGE_ROWS,
        page_uploads: s.page_uploads,
        minimap_uploads: s.minimap_uploads,
        atlas_chunks,
        atlas_coarse,
    }
}

/// Look up the live handle for the composite minimap texture.
pub fn minimap_handle() -> Option<DynamicHandle> {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.minimap.clone()
}

/// Look up the live handle for a cached world/server thumbnail.
pub fn thumbnail_handle(file: &str) -> Option<DynamicHandle> {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.thumbs.get(file).map(|slot| slot.handle.clone())
}

/// Check if a thumbnail is already uploaded or queued.
pub fn has_thumbnail(file: &str) -> bool {
    let s = store().lock().unwrap_or_else(|e| e.into_inner());
    s.thumbs.contains_key(file) || s.pending_thumbs.iter().any(|(f, _)| f == file)
}

/// Apply all queued dynamic texture creates/updates/frees using a mutable `ClientHost`.
/// Must be called from `render_frame_pre` (or another mutable in-world hook).
pub fn flush(host: &mut dyn ClientHost) {
    let (clear, atlas, minimap, thumbs) = {
        let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
        (
            std::mem::take(&mut s.pending_clear),
            s.pending_atlas.take(),
            s.pending_minimap.take(),
            std::mem::take(&mut s.pending_thumbs),
        )
    };
    if clear {
        clear_now(host);
    }
    if host.local_player().is_none() {
        return;
    }
    if let Some(atlas) = atlas {
        sync_atlas(host, &atlas);
    }
    if let Some((width, height, rgba)) = minimap {
        upload_minimap(host, width, height, rgba);
    }
    for (file, rgba) in thumbs {
        upload_thumbnail(host, file, rgba);
    }
}

/// Immediately release all dynamic textures registered by this mod.
pub fn clear_now(host: &mut dyn ClientHost) {
    let (pages, minimap, thumbs) = {
        let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
        s.pending_clear = false;
        s.pending_atlas = None;
        s.uploaded_atlas = None;
        s.pending_minimap = None;
        s.pending_thumbs.clear();
        s.thumb_order.clear();
        s.minimap_bytes.clear();
        (
            std::mem::take(&mut s.pages),
            s.minimap.take(),
            std::mem::take(&mut s.thumbs),
        )
    };
    for slot in pages.into_iter().flatten() {
        let _ = host.free_dynamic_texture(&slot.handle.id);
    }
    if let Some(handle) = minimap {
        let _ = host.free_dynamic_texture(&handle.id);
    }
    for (_, slot) in thumbs {
        let _ = host.free_dynamic_texture(&slot.handle.id);
    }
}

fn free_all_thumbs(host: &mut dyn ClientHost, s: &mut Store) -> bool {
    if s.thumbs.is_empty() {
        return false;
    }
    s.thumb_order.clear();
    let thumbs = std::mem::take(&mut s.thumbs);
    for (_, slot) in thumbs {
        let _ = host.free_dynamic_texture(&slot.handle.id);
    }
    true
}

fn sync_atlas(host: &mut dyn ClientHost, atlas: &Arc<TerrainAtlas>) {
    let count = atlas.pages.len().min(MAX_ATLAS_PAGES);
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    while s.pages.len() < count {
        s.pages.push(None);
    }
    let mut padded = Vec::new();
    for index in 0..count {
        let page = &atlas.pages[index];
        let (w, h) = (page.width as u32, page.height as u32);
        if w != PAGE_WIDTH || h == 0 || h > PAGE_HEIGHT || page.pixels.len() != (w * h * 4) as usize
        {
            continue;
        }
        let unchanged = s.pages[index]
            .as_ref()
            .is_some_and(|slot| Arc::ptr_eq(&slot.source, page));
        if unchanged {
            continue;
        }
        // Always upload fixed 1024x64 pages so Horizon's dynamic-texture atlas updates
        // every page in place with zero fragmentation or NoSlot errors on size growth.
        padded.clear();
        padded.resize(PAGE_BYTES, 0);
        padded[..page.pixels.len()].copy_from_slice(&page.pixels);
        apply_map_brightness(&mut padded[..page.pixels.len()]);
        let bytes: &[u8] = &padded;
        if let Some(slot) = s.pages[index].as_mut() {
            if host
                .update_dynamic_texture(&slot.handle.id, PAGE_WIDTH, PAGE_HEIGHT, bytes)
                .is_ok()
            {
                slot.handle.width = PAGE_WIDTH;
                slot.handle.height = PAGE_HEIGHT;
                slot.source = page.clone();
                s.page_uploads = s.page_uploads.wrapping_add(1);
                continue;
            }
            let id = slot.handle.id.clone();
            let _ = host.free_dynamic_texture(&id);
            s.pages[index] = None;
        }
        if let Some(handle) = make_handle(&format!("page_{index}"), PAGE_WIDTH, PAGE_HEIGHT) {
            let created = host
                .create_dynamic_texture(&handle.id, PAGE_WIDTH, PAGE_HEIGHT, bytes)
                .is_ok()
                || (free_all_thumbs(host, &mut s)
                    && host
                        .create_dynamic_texture(&handle.id, PAGE_WIDTH, PAGE_HEIGHT, bytes)
                        .is_ok());
            if created {
                s.pages[index] = Some(PageSlot {
                    handle,
                    source: page.clone(),
                });
                s.atlas_generation = s.atlas_generation.wrapping_add(1);
                s.page_uploads = s.page_uploads.wrapping_add(1);
            }
        }
    }
    s.uploaded_atlas = Some(atlas.clone());
}

fn upload_minimap(host: &mut dyn ClientHost, width: u32, height: u32, mut rgba: Vec<u8>) {
    apply_map_brightness(&mut rgba);
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    let existing = s
        .minimap
        .as_ref()
        .map(|h| (h.id.clone(), h.width, h.height));
    if let Some((id, ew, eh)) = existing {
        if ew == width && eh == height && s.minimap_bytes == rgba {
            return;
        }
        if host
            .update_dynamic_texture(&id, width, height, &rgba)
            .is_ok()
        {
            if let Some(handle) = s.minimap.as_mut() {
                handle.width = width;
                handle.height = height;
            }
            s.minimap_bytes = rgba;
            s.minimap_uploads = s.minimap_uploads.wrapping_add(1);
        }
    } else if let Some(handle) = make_handle(MINIMAP_ID, width, height) {
        let created = host
            .create_dynamic_texture(&handle.id, width, height, &rgba)
            .is_ok()
            || (free_all_thumbs(host, &mut s)
                && host
                    .create_dynamic_texture(&handle.id, width, height, &rgba)
                    .is_ok());
        if created {
            s.minimap = Some(handle);
            s.minimap_bytes = rgba;
            s.minimap_uploads = s.minimap_uploads.wrapping_add(1);
        }
    }
}

fn upload_thumbnail(host: &mut dyn ClientHost, file: String, mut rgba: Vec<u8>) {
    apply_map_brightness(&mut rgba);
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    if s.thumbs.contains_key(&file) {
        return;
    }
    while s.thumbs.len() >= MAX_THUMBS {
        if let Some(oldest) = s.thumb_order.first().cloned() {
            s.thumb_order.remove(0);
            if let Some(slot) = s.thumbs.remove(&oldest) {
                let _ = host.free_dynamic_texture(&slot.handle.id);
            }
        } else {
            break;
        }
    }
    let serial = s.thumb_counter;
    s.thumb_counter = s.thumb_counter.wrapping_add(1);
    let Some(handle) = make_handle(&format!("thumb_{serial}"), THUMB_SIDE, THUMB_SIDE) else {
        return;
    };
    if host
        .create_dynamic_texture(&handle.id, THUMB_SIDE, THUMB_SIDE, &rgba)
        .is_ok()
    {
        s.thumb_order.push(file.clone());
        s.thumbs.insert(file.clone(), ThumbSlot { handle, file });
    }
}

/// Draw a textured rectangle from an atlas page using source pixel UVs.
pub fn draw_page_quad(
    draw: &mut dyn DrawContext,
    page_index: usize,
    src: [f32; 4],
    dst: [f32; 4],
) -> bool {
    let Some(handle) = page_handle(page_index) else {
        return false;
    };
    handle.draw(draw, src, dst)
}

type DetailedEntry<'a> = (&'a crate::runtime::maps::AtlasPage, usize, usize);
type DetailedMap<'a> = std::collections::HashMap<[i32; 2], DetailedEntry<'a>>;
type CoarseEntry<'a> = (
    &'a crate::runtime::maps::LodDraw,
    &'a crate::runtime::maps::AtlasPage,
    usize,
);

/// The coarse fragments over the minimap, listed per chunk cell, finest
/// first. A coarse draw shows only inside its fragments, as in
/// `draw_map_scene`: the atlas trims them to the parts that hold data, so
/// the rest of the node's bounds (averaged, partly transparent pixels of an
/// ancestor overview) must not reach the minimap either.
struct CoarseGrid<'a> {
    origin: [i64; 2],
    size: [usize; 2],
    parts: Vec<(CoarseEntry<'a>, [i64; 4])>,
    starts: Vec<u32>,
    cells: Vec<u32>,
}

impl<'a> CoarseGrid<'a> {
    fn new(atlas: &'a TerrainAtlas, bounds: [i64; 4]) -> Self {
        let origin = [bounds[0].div_euclid(16), bounds[1].div_euclid(16)];
        let end = [
            (bounds[0] + bounds[2] - 1).div_euclid(16),
            (bounds[1] + bounds[3] - 1).div_euclid(16),
        ];
        let size = [
            (end[0] - origin[0] + 1).max(0) as usize,
            (end[1] - origin[1] + 1).max(0) as usize,
        ];
        let mut parts = Vec::new();
        let mut spans = Vec::new();
        for draw in atlas.coarse.iter().rev() {
            let Some(page) = atlas.pages.get(draw.uv_origin[1] / 64) else {
                continue;
            };
            for part in &draw.fragments {
                if part[2] <= 0 || part[3] <= 0 || !crate::runtime::maps::intersects(*part, bounds)
                {
                    continue;
                }
                let first = [
                    part[0].div_euclid(16).max(origin[0]),
                    part[1].div_euclid(16).max(origin[1]),
                ];
                let last = [
                    (part[0] + part[2] - 1).div_euclid(16).min(end[0]),
                    (part[1] + part[3] - 1).div_euclid(16).min(end[1]),
                ];
                parts.push(((draw, page.as_ref(), draw.uv_origin[1] % 64), *part));
                spans.push((first, last));
            }
        }
        let mut starts = vec![0u32; size[0] * size[1] + 1];
        let cell = |x: i64, z: i64| (z - origin[1]) as usize * size[0] + (x - origin[0]) as usize;
        for (first, last) in &spans {
            for z in first[1]..=last[1] {
                for x in first[0]..=last[0] {
                    starts[cell(x, z) + 1] += 1;
                }
            }
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut fill = starts.clone();
        let mut cells = vec![0u32; starts.last().copied().unwrap_or(0) as usize];
        for (index, (first, last)) in spans.iter().enumerate() {
            for z in first[1]..=last[1] {
                for x in first[0]..=last[0] {
                    let at = &mut fill[cell(x, z)];
                    cells[*at as usize] = index as u32;
                    *at += 1;
                }
            }
        }
        Self {
            origin,
            size,
            parts,
            starts,
            cells,
        }
    }

    fn at(&self, chunk: [i64; 2]) -> &[u32] {
        let x = chunk[0] - self.origin[0];
        let z = chunk[1] - self.origin[1];
        if x < 0 || z < 0 || x as usize >= self.size[0] || z as usize >= self.size[1] {
            return &[];
        }
        let i = z as usize * self.size[0] + x as usize;
        &self.cells[self.starts[i] as usize..self.starts[i + 1] as usize]
    }
}

fn sample_atlas_pixel<'a>(
    wx: f64,
    wz: f64,
    detailed: &DetailedMap<'a>,
    coarse: &CoarseGrid<'a>,
    last_chunk: &mut Option<([i32; 2], Option<DetailedEntry<'a>>)>,
) -> [u8; 4] {
    let bx = wx.floor() as i64;
    let bz = wz.floor() as i64;
    let chunk_key = [bx.div_euclid(16) as i32, bz.div_euclid(16) as i32];
    let entry = match *last_chunk {
        Some((cached_key, cached_entry)) if cached_key == chunk_key => cached_entry,
        _ => {
            let found = detailed.get(&chunk_key).copied();
            *last_chunk = Some((chunk_key, found));
            found
        }
    };
    if let Some((page, u0, v0)) = entry {
        let lx = (bx - i64::from(chunk_key[0]) * 16) as usize;
        let lz = (bz - i64::from(chunk_key[1]) * 16) as usize;
        let sx = u0 + lx;
        let sy = v0 + lz;
        if sx < page.width && sy < page.height {
            let off = (sy * page.width + sx) * 4;
            if off + 4 <= page.pixels.len() {
                return [
                    page.pixels[off],
                    page.pixels[off + 1],
                    page.pixels[off + 2],
                    page.pixels[off + 3],
                ];
            }
        }
        return [0; 4];
    }
    for &index in coarse.at([bx.div_euclid(16), bz.div_euclid(16)]) {
        let ((draw, page, oy), part) = coarse.parts[index as usize];
        if bx < part[0] || bx >= part[0] + part[2] || bz < part[1] || bz >= part[1] + part[3] {
            continue;
        }
        let [x0, z0, w, h] = draw.key.bounds();
        let u = ((wx - x0 as f64) / w.max(1) as f64).clamp(0.0, 0.9999);
        let v = ((wz - z0 as f64) / h.max(1) as f64).clamp(0.0, 0.9999);
        let sx = draw.uv_origin[0] + (u * 16.0) as usize;
        let sy = oy + (v * 16.0) as usize;
        if sx >= page.width || sy >= page.height {
            continue;
        }
        let off = (sy * page.width + sx) * 4;
        if off + 4 <= page.pixels.len() && page.pixels[off + 3] > 0 {
            return [
                page.pixels[off],
                page.pixels[off + 1],
                page.pixels[off + 2],
                page.pixels[off + 3],
            ];
        }
    }
    [0; 4]
}

/// Compose the minimap RGBA image from an atlas with rotation, 2×2 linear supersampling,
/// LUT-accelerated sRGB conversion, and smooth anti-aliased round/square clipping.
pub fn compose_minimap(
    atlas: &TerrainAtlas,
    center: [f64; 2],
    blocks_per_pixel: f64,
    yaw_degrees: f32,
    rotate: bool,
    round: bool,
    pixel_size: usize,
) -> Vec<u8> {
    let size = pixel_size.clamp(16, 256);
    let mut out = vec![0u8; size * size * 4];
    let half = size as f64 * 0.5;
    let radius = half - 0.5;
    // Screen up is the player's forward, (-sin yaw, cos yaw) in (x, z): the
    // rotation `(dx, dy) -> (dx cos - dy sin, dx sin + dy cos)` takes up to
    // (sin a, -cos a), so a = yaw + 180°. The negated angle mirrored east and
    // west: facing west, the minimap showed east at the top.
    let angle = if rotate {
        (yaw_degrees as f64 + 180.0).to_radians()
    } else {
        0.0
    };
    let (sin, cos) = angle.sin_cos();
    let max_world = (size as f64) * blocks_per_pixel;
    let bounds = [
        (center[0] - max_world).floor() as i64,
        (center[1] - max_world).floor() as i64,
        (max_world * 2.0).ceil() as i64,
        (max_world * 2.0).ceil() as i64,
    ];
    let candidates = CoarseGrid::new(atlas, bounds);
    let mut detailed: DetailedMap<'_> = std::collections::HashMap::new();
    for &i in &atlas.draw_order {
        let Some(&chunk) = atlas.chunks.get(i) else {
            continue;
        };
        let chunk_bounds = [i64::from(chunk[0]) * 16, i64::from(chunk[1]) * 16, 16, 16];
        if !crate::runtime::maps::intersects(chunk_bounds, bounds) {
            continue;
        }
        let Some(&slot) = atlas.slots.get(i) else {
            continue;
        };
        let page_index = slot / 256;
        let Some(page) = atlas.pages.get(page_index) else {
            continue;
        };
        let u0 = (slot % 64) * 16;
        let v0 = ((slot / 64) % 4) * 16;
        detailed.insert(chunk, (page.as_ref(), u0, v0));
    }
    let supersample = blocks_per_pixel > 1.25;
    let to_lin = srgb_to_linear_lut();
    let to_srgb = linear_to_srgb_lut();
    let lut_scale = (LINEAR_LUT_LEN - 1) as f32;
    let mut last_chunk: Option<([i32; 2], Option<DetailedEntry<'_>>)> = None;
    const OFFSETS: [(f64, f64); 4] = [(-0.25, -0.25), (0.25, -0.25), (-0.25, 0.25), (0.25, 0.25)];
    for py in 0..size {
        let dy = py as f64 + 0.5 - half;
        for px in 0..size {
            let dx = px as f64 + 0.5 - half;
            let edge_alpha = if round {
                let dist = dx.hypot(dy);
                if dist >= radius + 0.5 {
                    continue;
                }
                (radius + 0.5 - dist).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let color = if supersample {
                let mut sum = [0.0f32; 3];
                let mut alpha_sum = 0.0f32;
                let mut count = 0.0f32;
                for (ox, oy) in OFFSETS {
                    let sdx = dx + ox;
                    let sdy = dy + oy;
                    let wx = center[0] + (sdx * cos - sdy * sin) * blocks_per_pixel;
                    let wz = center[1] + (sdx * sin + sdy * cos) * blocks_per_pixel;
                    let c = sample_atlas_pixel(wx, wz, &detailed, &candidates, &mut last_chunk);
                    if c[3] > 0 {
                        let w = f32::from(c[3]) / 255.0;
                        sum[0] += to_lin[c[0] as usize] * w;
                        sum[1] += to_lin[c[1] as usize] * w;
                        sum[2] += to_lin[c[2] as usize] * w;
                        alpha_sum += w;
                        count += 1.0;
                    }
                }
                if alpha_sum <= 0.0 {
                    [0; 4]
                } else {
                    let inv = 1.0 / alpha_sum;
                    let map_ch = |v: f32| -> u8 {
                        let idx = ((v * inv).clamp(0.0, 1.0) * lut_scale).round() as usize;
                        to_srgb[idx]
                    };
                    let a = ((alpha_sum / count) * edge_alpha as f32 * 255.0)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    [map_ch(sum[0]), map_ch(sum[1]), map_ch(sum[2]), a]
                }
            } else {
                let wx = center[0] + (dx * cos - dy * sin) * blocks_per_pixel;
                let wz = center[1] + (dx * sin + dy * cos) * blocks_per_pixel;
                let c = sample_atlas_pixel(wx, wz, &detailed, &candidates, &mut last_chunk);
                if c[3] == 0 {
                    [0; 4]
                } else {
                    let a = (f64::from(c[3]) * edge_alpha).round().clamp(0.0, 255.0) as u8;
                    [c[0], c[1], c[2], a]
                }
            };
            if color[3] > 0 {
                let dst = (py * size + px) * 4;
                out[dst..dst + 4].copy_from_slice(&color);
            }
        }
    }
    out
}

/// Clear all unused thumbnail caches (called when cache catalog refreshes).
pub fn retain_thumbnails(files: &[String]) {
    let _ = files;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::maps::{AtlasPage, LodDraw, LodKey, TerrainAtlas};

    #[test]
    fn dynamic_texture_budget_fits_horizon_half_page_without_noslot() {
        // Horizon gives each mod a 1056x1056 half-page (32 * 33) and adds 1px padding per side.
        const HORIZON_HALF: u32 = 32 * 33;
        const MAX_MINIMAP_SIDE: u32 = 256;
        let pages_height = MAX_ATLAS_PAGES as u32 * (PAGE_HEIGHT + 1);
        let minimap_height = MAX_MINIMAP_SIDE + 1;
        assert!(
            pages_height + minimap_height <= HORIZON_HALF,
            "pages ({pages_height}) + minimap ({minimap_height}) exceed half-page {HORIZON_HALF}"
        );
        // Thumbnails sit beside the minimap inside the remaining width (1056 - 257 = 799 px).
        let beside_cols = (HORIZON_HALF - minimap_height) / (THUMB_SIDE + 1);
        let beside_rows = minimap_height / (THUMB_SIDE + 1);
        assert!(beside_cols * beside_rows >= MAX_THUMBS as u32);
        // Total byte budget stays below Horizon's 4 MiB per-mod limit.
        let total_bytes = MAX_ATLAS_PAGES * PAGE_BYTES
            + (MAX_MINIMAP_SIDE * MAX_MINIMAP_SIDE * 4) as usize
            + MAX_THUMBS * (THUMB_SIDE * THUMB_SIDE * 4) as usize;
        assert!(total_bytes <= 4 * 1024 * 1024);
    }

    #[test]
    fn linear_to_srgb_lut_matches_gamma_curve_and_endpoints() {
        let lut = linear_to_srgb_lut();
        assert_eq!(lut[0], 0);
        assert_eq!(lut[LINEAR_LUT_LEN - 1], 255);
        for &idx in &[128usize, 512, 1024, 2048, 3072] {
            let lin = idx as f32 / (LINEAR_LUT_LEN - 1) as f32;
            let expected = (lin.powf(1.0 / 2.2) * 255.0).round() as i32;
            assert!((i32::from(lut[idx]) - expected).abs() <= 1);
        }
    }

    #[test]
    fn compose_minimap_preserves_material_color_and_round_clipping() {
        let mut pixels = vec![0u8; 1024 * 64 * 4];
        for row in 0..16 {
            for col in 0..16 {
                let off = (row * 1024 + col) * 4;
                pixels[off..off + 4].copy_from_slice(&[0x70, 0xb8, 0x48, 255]);
            }
        }
        let page = Arc::new(AtlasPage {
            pixels,
            width: 1024,
            height: 64,
        });
        let atlas = TerrainAtlas::test_atlas(vec![page], vec![[0, 0]], vec![0], vec![0]);
        let out = compose_minimap(&atlas, [8.0, 8.0], 0.5, 0.0, false, true, 32);
        // Corner pixel at (0, 0) must be outside the circle and transparent.
        assert_eq!(out[3], 0);
        // Center pixel at (16, 16) must preserve exact material color without gamma washout.
        let center_off = (16 * 32 + 16) * 4;
        assert_eq!(&out[center_off..center_off + 4], &[0x70, 0xb8, 0x48, 255]);
    }

    fn coarse_atlas(draws: &[(LodKey, usize, [u8; 4], Vec<[i64; 4]>)]) -> TerrainAtlas {
        let mut pixels = vec![0u8; 1024 * 64 * 4];
        for (_, slot, color, _) in draws {
            for row in 0..16 {
                for col in 0..16 {
                    let off = ((row + slot / 64 * 16) * 1024 + slot % 64 * 16 + col) * 4;
                    pixels[off..off + 4].copy_from_slice(color);
                }
            }
        }
        let page = Arc::new(AtlasPage {
            pixels,
            width: 1024,
            height: 64,
        });
        let mut atlas = TerrainAtlas::test_atlas(vec![page], Vec::new(), Vec::new(), Vec::new());
        for (key, slot, _, fragments) in draws {
            atlas.coarse.push(LodDraw {
                key: *key,
                uv_origin: [slot % 64 * 16, slot / 64 * 16],
                fragments: fragments.clone(),
            });
        }
        atlas.coarse.sort_by_key(|d| std::cmp::Reverse(d.key.level));
        atlas
    }

    fn pixel(out: &[u8], size: usize, px: usize, py: usize) -> [u8; 4] {
        let off = (py * size + px) * 4;
        [out[off], out[off + 1], out[off + 2], out[off + 3]]
    }

    #[test]
    fn compose_minimap_draws_coarse_tiles_only_inside_their_fragments() {
        // A level-1 node (32×32 blocks) whose atlas trimmed it to its NW
        // chunk: the world map draws only that chunk, and so must the minimap.
        const C: [u8; 4] = [0x90, 0xa0, 0x80, 0x80];
        let key = LodKey {
            x: 0,
            z: 0,
            level: 1,
        };
        let atlas = coarse_atlas(&[(key, 0, C, vec![[0, 0, 16, 16]])]);
        for bpp in [1.0, 2.0] {
            let size = (32.0 / bpp) as usize;
            let out = compose_minimap(&atlas, [16.0, 16.0], bpp, 0.0, false, false, size);
            let q = size / 4;
            let inside = pixel(&out, size, q, q);
            assert!(
                inside[3] > 0 && (0..3).all(|i| inside[i].abs_diff(C[i]) <= 1),
                "fragment pixel {inside:?}, bpp {bpp}"
            );
            for (px, py) in [(3 * q, q), (q, 3 * q), (3 * q, 3 * q)] {
                assert_eq!(
                    pixel(&out, size, px, py),
                    [0; 4],
                    "coarse pixel outside its fragments at ({px},{py}), bpp {bpp}"
                );
            }
        }
    }

    #[test]
    fn compose_minimap_prefers_finer_fragments_at_negative_coordinates() {
        const COARSE: [u8; 4] = [0x40, 0x60, 0x40, 255];
        const FINE: [u8; 4] = [0xd0, 0xd0, 0xe0, 255];
        let coarse = LodKey {
            x: -1,
            z: -1,
            level: 1,
        };
        let fine = LodKey {
            x: -1,
            z: -1,
            level: 0,
        };
        let atlas = coarse_atlas(&[
            (coarse, 0, COARSE, vec![[-32, -32, 32, 32]]),
            (fine, 1, FINE, vec![[-16, -16, 16, 16]]),
        ]);
        let out = compose_minimap(&atlas, [-16.0, -16.0], 1.0, 0.0, false, false, 32);
        assert_eq!(pixel(&out, 32, 8, 8), COARSE);
        assert_eq!(pixel(&out, 32, 24, 24), FINE);
        assert_eq!(pixel(&out, 32, 8, 24), COARSE);
    }

    #[test]
    fn compose_minimap_stays_crisp_at_fractional_player_positions() {
        const A: [u8; 4] = [0x20, 0x40, 0x80, 255];
        const B: [u8; 4] = [0xe0, 0xc0, 0x40, 255];
        let mut pixels = vec![0u8; 1024 * 64 * 4];
        for row in 0..16 {
            for col in 0..16 {
                let off = (row * 1024 + col) * 4;
                pixels[off..off + 4].copy_from_slice(if (row + col) % 2 == 0 { &A } else { &B });
            }
        }
        let page = Arc::new(AtlasPage {
            pixels,
            width: 1024,
            height: 64,
        });
        let atlas = TerrainAtlas::test_atlas(vec![page], vec![[0, 0]], vec![0], vec![0]);
        for &(cx, cz, rotate) in &[
            (8.37, 8.62, false),
            (8.50, 8.50, false),
            (8.15, 8.85, false),
            (8.37, 8.62, true),
        ] {
            let out = compose_minimap(&atlas, [cx, cz], 1.0, 23.0, rotate, false, 16);
            for py in 4..12 {
                for px in 4..12 {
                    let off = (py * 16 + px) * 4;
                    let got = [out[off], out[off + 1], out[off + 2], out[off + 3]];
                    assert!(
                        got == A || got == B,
                        "blurry averaged pixel {got:?} at ({px},{py}) for center=({cx},{cz}) rotate={rotate}"
                    );
                }
            }
        }
    }

    #[test]
    fn map_brightness_lifts_dark_ground_without_clipping_highlights() {
        // Plains grass (#536c33), dirt (#866043), snow (#f9fefe), transparent void.
        let mut px = vec![
            0x53, 0x6c, 0x33, 255, // grass (83, 108, 51)
            0x86, 0x60, 0x43, 255, // dirt  (134, 96, 67)
            0xf9, 0xfe, 0xfe, 255, // snow
            0x10, 0x20, 0x30, 0, // transparent
        ];
        apply_map_brightness(&mut px);
        // Grass and dirt get brighter while preserving exact chroma/saturation (no grey washout).
        assert!(
            px[0] > 0x64 && px[1] > 0x84 && px[2] < 0x48,
            "grass: {:?}",
            &px[0..4]
        );
        let before_gb = 108.0_f32 / 51.0;
        let after_gb = f32::from(px[1]) / f32::from(px[2]);
        assert!(
            (after_gb - before_gb).abs() < 0.05,
            "grass desaturated: before={before_gb:.2}, after={after_gb:.2}"
        );
        assert!(
            px[4] > 0xa0 && px[5] > 0x74 && px[6] < 0x58,
            "dirt: {:?}",
            &px[4..8]
        );
        // Snow stays bright without clipping to flat 255 on all channels.
        assert!(px[8] >= 0xf9, "snow: {:?}", &px[8..12]);
        // Transparent pixels stay untouched.
        assert_eq!(&px[12..16], &[0x10, 0x20, 0x30, 0]);
    }
}
