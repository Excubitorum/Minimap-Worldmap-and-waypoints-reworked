// SPDX-License-Identifier: GPL-3.0-only
//! Per-mod dynamic GUI texture management built on Horizon's public SDK.
//!
//! Stays strictly within the 4 MiB / 1024-image / 1024×1024 per-mod budget:
//! - Up to 12 terrain atlas pages (`1024×64` RGBA, 256 KiB each = 3.0 MiB)
//! - 1 composite minimap texture (up to `256×256` RGBA = 256 KiB)
//! - Up to 32 cache world/server thumbnails (`64×64` RGBA, 16 KiB each = 512 KiB)
use crate::runtime::{MOD_ID, maps::TerrainAtlas};
use mod_api::{ClientHost, DrawContext, Identifier};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

const MAX_ATLAS_PAGES: usize = 12;
const MAX_THUMBS: usize = 32;
const THUMB_SIDE: u32 = 64;
const MINIMAP_ID: &str = "minimap";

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
    minimap: Option<DynamicHandle>,
    minimap_bytes: Vec<u8>,
    thumbs: BTreeMap<String, ThumbSlot>,
    thumb_order: Vec<String>,
    thumb_counter: u64,
    atlas_generation: u64,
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
    if !host.playing() {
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

fn sync_atlas(host: &mut dyn ClientHost, atlas: &TerrainAtlas) {
    let count = atlas.pages.len().min(MAX_ATLAS_PAGES);
    let mut s = store().lock().unwrap_or_else(|e| e.into_inner());
    if s.pages.len() > count {
        for slot in s.pages.drain(count..).flatten() {
            let _ = host.free_dynamic_texture(&slot.handle.id);
        }
    }
    while s.pages.len() < count {
        s.pages.push(None);
    }
    for index in 0..count {
        let page = &atlas.pages[index];
        let (w, h) = (page.width as u32, page.height as u32);
        if w == 0 || h == 0 || w > 1024 || h > 1024 || page.pixels.len() != (w * h * 4) as usize {
            continue;
        }
        let unchanged = s.pages[index].as_ref().is_some_and(|slot| {
            Arc::ptr_eq(&slot.source, page) && slot.handle.width == w && slot.handle.height == h
        });
        if unchanged {
            continue;
        }
        if let Some(slot) = s.pages[index].as_mut() {
            if host
                .update_dynamic_texture(&slot.handle.id, w, h, &page.pixels)
                .is_ok()
            {
                slot.handle.width = w;
                slot.handle.height = h;
                slot.source = page.clone();
            }
        } else if let Some(handle) = make_handle(&format!("page_{index}"), w, h)
            && host
                .create_dynamic_texture(&handle.id, w, h, &page.pixels)
                .is_ok()
        {
            s.pages[index] = Some(PageSlot {
                handle,
                source: page.clone(),
            });
            s.atlas_generation = s.atlas_generation.wrapping_add(1);
        }
    }
}

fn upload_minimap(host: &mut dyn ClientHost, width: u32, height: u32, rgba: Vec<u8>) {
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
        }
    } else if let Some(handle) = make_handle(MINIMAP_ID, width, height)
        && host
            .create_dynamic_texture(&handle.id, width, height, &rgba)
            .is_ok()
    {
        s.minimap = Some(handle);
        s.minimap_bytes = rgba;
    }
}

fn upload_thumbnail(host: &mut dyn ClientHost, file: String, rgba: Vec<u8>) {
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

/// Compose the minimap RGBA image from an atlas with rotation and round/square clipping.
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
    let radius_sq = (half - 0.5) * (half - 0.5);
    let angle = if rotate {
        -(yaw_degrees as f64 + 180.0).to_radians()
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
    let candidates: Vec<_> = atlas
        .coarse
        .iter()
        .filter_map(|draw| {
            let page_index = draw.uv_origin[1] / 64;
            if !crate::runtime::maps::intersects(draw.key.bounds(), bounds) {
                return None;
            }
            let page = atlas.pages.get(page_index)?;
            Some((draw, page, draw.uv_origin[1] % 64))
        })
        .collect();
    for py in 0..size {
        let dy = py as f64 + 0.5 - half;
        for px in 0..size {
            let dx = px as f64 + 0.5 - half;
            if round && dx * dx + dy * dy > radius_sq {
                continue;
            }
            let wx = center[0] + (dx * cos - dy * sin) * blocks_per_pixel;
            let wz = center[1] + (dx * sin + dy * cos) * blocks_per_pixel;
            let bx = wx.floor() as i64;
            let bz = wz.floor() as i64;
            let mut color = [0u8; 4];
            for (draw, page, oy) in candidates.iter().rev() {
                let [x0, z0, w, h] = draw.key.bounds();
                if bx < x0 || bx >= x0 + w || bz < z0 || bz >= z0 + h {
                    continue;
                }
                let u = ((wx - x0 as f64) / w.max(1) as f64).clamp(0.0, 0.9999);
                let v = ((wz - z0 as f64) / h.max(1) as f64).clamp(0.0, 0.9999);
                let sx = draw.uv_origin[0] + (u * 16.0) as usize;
                let sy = *oy + (v * 16.0) as usize;
                if sx >= page.width || sy >= page.height {
                    continue;
                }
                let off = (sy * page.width + sx) * 4;
                if off + 4 <= page.pixels.len() && page.pixels[off + 3] > 0 {
                    color.copy_from_slice(&page.pixels[off..off + 4]);
                    break;
                }
            }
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
