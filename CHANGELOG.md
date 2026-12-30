# Changelog

## Unreleased — no bare ring around explored land (MC 26.4)

- Stop drawing the outermost chunk ring of a local world as explored land. Minecraft 26.4 saves a chunk's generation status as `status` instead of `Status`, so the map took every saved chunk for a finished one and showed that ring without its snow and trees. The far terrain draws there again.
- If a later version renames the status again, draw only the saved chunks that the game has lit. It lights a chunk after placing its trees and snow, so a new name can no longer bring the ring back.
- Don't show **Loading chunk…** for a saved chunk that the map leaves to the far terrain.

## Unreleased — no black chunks beside known terrain

- Stop leaving parts of the World Map black at `0.5x` and `0.25x` where the far terrain is known. Detailed tiles outside the screen took the atlas slots that the coarser tiles on the screen needed.
- Keep the screen filled while zooming in and after moving the map. An atlas that ran out of slots is filled again once the camera leaves the part it was filled for.
- Keep drawing far terrain in local worlds after the RAM limit removed the far tiles it was composed from.

## Unreleased — Nether coordinates in the Nether

- Always show the Nether's own coordinates below the minimap while in the Nether, even when **Nether coordinates** is off.

## Unreleased — maps centred on the player in every dimension

- Open the World Map on the player when it shows another dimension than the one they are in. With the **Overworld** tab selected in the Nether, it opened at the Nether coordinates without multiplying them by 8.
- Keep the World Map on the same place when its dimension changes, so switching tabs no longer moves it away from the player.
- Centre the minimap's terrain and waypoints the same way when **Minimap dimension** is set to another dimension.
- Place the player marker with the same conversion, also between the Nether and the End.

## Unreleased — World Map buttons in small windows

- Stop **Settings** from covering the **End** tab in small windows. The buttons along the top of the World Map now share the available width: they get narrower first, then the dimension tabs show only their icon, with the name on hover.

## Unreleased — Temporary waypoints

- Add **Create temporary waypoint** to the world map's right-click menu. Temporary waypoints last until the game closes and are never saved.

## Unreleased — Xaero-compatible waypoint sharing

- Share waypoints and map coordinates in the chat format of Xaero's Minimap, and offer **Add to map** for waypoints shared from it. `[MWP1 …]` messages from earlier versions can still be added; earlier versions cannot add the new messages.
- Announce a waypoint shared in chat as `Alex shared the waypoint "Base" (Overworld) [Add to map]` instead of showing the encoded text. Its coordinates are in the tooltip.

## Unreleased — Show or hide mob categories

- Add a switch to the **Hostile**, **Neutral** and **Passive** rows under **Entities & players**, so the maps can show, for example, only hostile mobs. All three are on by default, and **Show entities** still turns every mob off. Hidden categories do not count towards the 256-marker limit.

## 0.8.1 — Horizon Nightly 2026-12-20 (`c666da0`) SDK pin update

- Update the signed Horizon SDK pin from Nightly `2026-12-13` (`7ec3f5b46c2cd06bff377e8080bffef3e7edff19`) to Nightly `2026-12-20` (`c666da0ce8ba97d5542e9d321d40f9df10455e29`, mixins `4b21053b491513f3991272cca1898e39889de06c`) so the mod appears in Horizon Launcher's mod browser under the default compatibility filter for current Nightly instances.
- Regenerate `native/uses.json` (schema 1, 858 entries, `Nightly compatibility: portable`) against the `c666da0` signed SDK and clear obsolete legacy engine-source hashes from `compatibility.json`.

## 0.8.0 — fast pure-SDK renderer, PNG atlas icons, low-RAM persistent cache, and accurate colours & relief

- **Direct Horizon SDK terrain + persistent `.mwwr` cache + targeted on-demand local chunks (16–32 MiB RAM):** Replace bulk background `.mca` region streaming (`native/regions.rs`) with direct SDK reads (`client_surface_columns`, 16 chunks/call, up to 128/frame) for all loaded chunks, persistent `.mwwr` caching with pre-shaded `level 0..22` visual overviews for all worlds (local saves and servers), and a lightweight on-demand targeted `.mca` sector reader (`native/local_chunks.rs`) supporting Minecraft 26.3 (`dimensions/minecraft/{overworld,the_nether,the_end}/region`, heterogeneous `""`/`"id"` block palettes, `Status` filtering) plus legacy Anvil layouts. Triggers *only* when zoomed into detail (`bpp <= 8.0`) on already-generated local chunks outside render distance and not yet in `.mwwr`, reading only the missing visible chunk sectors (4 KiB cached headers, never whole `.mca` files) and persisting them permanently into `.mwwr` via `submit_ready_if_missing`. Deduplicate `Arc<str>` biomes per chunk and in `tile_bytes`, and scale the overview cache smoothly with `cache_ram_mib` (`8–64 MiB`).
- **Instant zoom-out → zoom-in restoration:** Raise visible visual seeding (`1024 → 3072` sources) and per-step saved-visual reads (`128 → 512/1024`), promote destination zoom (`fine`) detail tiles to priority 1 in `bound_visual_wanted`, and prioritize detailed composed visuals over raw LOD in `visual_atlas` so zooming back in swaps from LOD to crisp detail immediately.
- **Pixel-exact 1:1 PNG icons stitched into Horizon's GUI atlas:** Replace 738 lines of hardcoded hex biome bit arrays (`BIOME_PICTOGRAMS`) and blocky procedural button/skull rectangles with 85 native-resolution RGBA PNG textures (`67` `16×16` biomes + `16×16` `unknown`, `8×8` `skull`, and `16` `10×10` button icons) under `assets/minimap_worldmap_waypoints_reworked/textures/{mwwr_biome,mwwr_icon}/`, registered via `atlases/map_icons.json` (`type: "directory"`). Draw every icon, portal crop, and dimension icon at 1:1 texel-to-GUI-pixel scale on integer-snapped coordinates to eliminate uneven pixel thickness. Resource-pack overridable, single-draw-call rendering, zero dynamic VRAM cost.
- **Accurate resource-pack tree & block colours + crisp relief shading:** Decode block PNGs through `block_sprites` + `resource(ClientResources, ...)` first (respecting pack priority and cutout alpha thresholds, with `sprite_pixels` and `block_states().map_color()` fallbacks), guard `block_tint_color` / `TintSource::Fixed` against white/zero tints, handle all vanilla and grayscale modded `*_leaves` plus `DryFoliage`, expand `hidden_ground_cover` for pure SDK, and restore crisp 1-block relief contours with smooth asymptotic cliff saturation (`0.918` 1N, `0.841` 3N, `0.70` floor, flat strictly `1.0`).
- **Complete loaded-chunk & multi-level LOD coverage without flicker:** Respect `MapService::submit` backpressure, probe Horizon LOD levels `0..=10` with per-level quotas and a 2-second miss cooldown, batch `client_far_surface` across ready footprints, cap `visual_atlas` within Horizon's `1056×1056` dynamic-texture half-page (`12` fixed `1024×64` pages + `256×256` minimap + 16 thumbnails), prune occluded coarse tiles before slot allocation, and lock map geometry to the exact uploaded GPU atlas snapshot.
- **Crisp 1:1 minimap, redesigned right-click menu, expanding waypoint pills, zoom readout, 0.5x/0.25x detail retention, render/LOD borders & world-map-only performance overlay:** Compose the minimap at the exact inner frame pixel size (`size_px - 4`, snapped to integer GUI coordinates) and disable 2×2 subpixel box averaging at `bpp <= 1.25` so moving across fractional block coordinates stays razor-sharp; replace per-pixel `powf(1.0 / 2.2)` in `compose_minimap` with a 4096-entry linear-to-sRGB LUT; redesign the right-click context menu with symmetric padding, measured header/waypoint/button widths, screen-space waypoint hit-testing at any zoom, and dynamic waypoint marker frames that fit 2+ letter initials; animate hovered waypoints by smoothly expanding the marker pill itself into the full name with refresh-rate-independent exponential damping (`1 - exp(-16·dt)`); show the zoom multiplier (`1.0x`, `0.50x`, …) beside the footer coordinates; retain full-detail `level 0` / finer tiles at `0.5x` and `0.25x` zoom (`scale / 2.1`, up to `2,816` fine slots with `256` reserved `level + 1` fallback slots); restore the toggleable **Render & LOD borders** setting drawing the live chunk render square (`host.graphics_options().render_distance`) and Horizon LOD circle (`horizon-graphics.txt` `lodDistance`) on both the World Map (with hover tooltip) and Minimap; and show the optional **Performance panel** setting exclusively on the World Map (`M`) rather than over the HUD minimap.
- **Shared hardlinked validation cache (`tools/horizon.py`):** Reuse read-only host launcher caches (`dist`, `rust`, `native/prebuilt`, `native/prebuilt-package`, `native/source`, `native/tools`, `native/sdk`, `versions`) via hardlinks and clear `spare-game-builds` automatically after isolated SDK builds to avoid duplicating multi-gigabyte caches on disk.

## 0.7.19 — pure official Horizon SDK and vanilla UI

- Complete the migration to Horizon's official `api = "0.2"` native SDK with zero `[[native.module]]` entries and zero `[[native.mixin]]` injections.
- Pack `uses.json` for Horizon's API-surface compatibility check (`cargo-horizon-mod fits`) so future Nightly updates can rebuild the mod automatically without an exact engine-revision pin whenever the API items it uses remain unchanged.
- Target Horizon Nightly `2026-12-13 · 7ec3f5b` and Launcher `0.2.110`.
- Restyle the map screens, dialogs, and cache manager with vanilla Minecraft sprites (menu backgrounds, separators, scrollers, text fields, popups, tooltips, buttons, and row outlines) while keeping all colour icons, thumbnails, and map markers.
- Replace engine-internal rendering/sampling with `native/textures.rs` (bounded dynamic GUI textures within the 4 MiB / 1024×1024 budget), `native/sampler.rs` (public chunk/LOD/tint reads), and `native/frontend.rs` (pure `ClientHost` + `DrawContext` UI).
- Document accepted pure-SDK trade-offs: title-screen cache manager uses `W`/`S` badges because `create_dynamic_texture` is `WorldOnly`; no title-screen gamepad mixins; top-right minimap offsets below `hud_layer_bounds("minecraft:effects")`; `.mwwr` cache without direct `.mca` reads; `/tp` via `send_chat`.

## 0.7.18 — reuse local save terrain

- Target the signed SDK for Horizon Nightly `2026-11-22 · f1bb66f` (21:01 UTC).
- Read confirmed local chunk records from the world's region files for the live map and offline preview.
- Replace equivalent cached samples with small references and reclaim unused cache pages on supported Linux filesystems.
- Keep unmatched terrain and LOD coverage available from the mod cache.

## 0.7.17 — coordinate and waypoint sharing

- Send map coordinates and saved waypoints to public chat or privately through `/msg`.
- Choose a private recipient from the public SDK's Tab list.
- Add a received waypoint to the current world by clicking its local chat link.

## 0.7.16 — cache manager through mod settings

- Open the title cache manager from the mod's Options page. Keep the shortcut on the world map.
- Draw the catalog controls, offline preview overlays and forms with the public SDK.
- Route mouse clicks in the catalog, offline preview and waypoint editor through the public SDK. Controller events on the title screen use the same handlers.

## 0.7.15 — public HUD and screen input

- Move 3D waypoint drawing to the public HUD layer and rendered camera.
- Use public screen hooks for key presses, characters, drags and scrolling.
- Draw the waypoint list, waypoint and coordinate editors, and title cache button through the SDK.
- Use SDK biome translation and font measurement in map inspection.
- Remove five native injections. The package still targets signed Nightly `2b77287`.

## 0.7.14 — Nightly 2026-11-22 and player marker selection

- Target the signed SDK for Horizon Nightly `2026-11-22 · 2b77287`.
- Activate the arrow or spear marker immediately when its variant is changed.

## 0.7.13 — live surface tints

- Read the actual positional tint through `block_tint_color` for visible loaded surface tiles, with bounded queries on the client thread.
- Remove the relief brightness boost on flat and lit terrain. Rebuild derived map images from retained samples.
- Draw buttons, dimension tabs, context actions and waypoint toggles with the game's normal, highlighted and disabled button sprites.
- Use resource-pack textures for dimension and portal icons, player arrows and spears, and the minimap frame.
- Tint water over kelp and seagrass and highlight the hovered chunk softly on the world map and offline preview.

## 0.7.12 — resource-pack terrain colours

- Use public block sprites and the winning client PNG resource to colour terrain in detailed and distant maps.
- Multiply the texture's average colour by the model's tint and use Horizon's configured biome blend radius.
- Load common terrain colours first and refresh the colours of observed LOD cells without dropping unseen cells.

## 0.7.11 — public SDK services

- Read map preferences from public setting events and persist map changes and resets through the SDK.
- Use public clipboard access during the coordinate-copy click.
- Use public client session, biome, chunk-load and packet APIs for standard world keys, remote chunk arrivals and death waypoints. Preserve existing friend-world cache keys.

## 0.7.10 — offline map inspection

- Show cursor coordinates, biome and a short LOD indicator together in the cache viewer.
- Outline the selected chunk and region and add a context action for saved terrain information.

## 0.7.9 — progressive map loading and colour icons

- Redraw button and context-menu icons in colour.
- Publish ready terrain while nearby tiles are still loading. Give visible disk records and rebuilds priority over prefetch and background work.
- Reuse ordered read queues and batch portal reads. Read catalog headers and deletion identity from the same open file.

## 0.7.8 — cache manager review fixes

- Serialize cache open/create, migration and deletion and bind deletion confirmation to the selected directory and file identities.
- Retry occupied live caches, merge retained RAM samples after acquisition, and release write-failed leases on disconnect while retaining the error.
- Discover stored Nether and other underground layers during offline preview and allow switching layers.
- Close title Options before showing the cache manager. Route synthetic clicks, focus, shortcuts and Back through the cache overlay.

## 0.7.7 — cache map actions and waypoint teleport

- Show saved biome pictograms, Nether coordinates and nearby portal markers in the offline map.
- Add waypoint create, edit and delete actions to the offline context menu and a coordinate dialog for centering the camera.
- Resolve waypoint actions by the visible marker and teleport using the saved position and dimension.
- Draw action icons for custom screens and map context menus.

## 0.7.6 — shared world map renderer

- Use the same camera, terrain pages and map renderer for the world map and offline cache viewer.
- Use the actual frame interval for camera easing and prepare the newest view and zoom target in the background.
- Show player direction at the edge of the large map and allow zooming out to 512 blocks per GUI pixel.
- Persist player heading with last position and read older position records without a heading.

## 0.7.5 — 2026-11-20, offline cache viewer

- Open Map caches from the main menu and preview saved terrain with pan, zoom and dimension tabs.
- Persist the last observed player position in the terrain container and mark it in grey in the offline viewer.
- Delete the selected idle cache after confirmation. Previewing uses a read-only lease and leaves the file intact.

## 0.7.4 — 2026-11-20, public SDK migration

- Move map/waypoint bindings, mouse-mapping consumption and client language to public SDK services.
- Move disconnect, resource reload and waypoint background blur to public hooks.
- Remove four native injections and two now-unused source-file hash constraints.
- Keep all map features and the honest exact-build requirement for the 13 remaining injections.
- Document the remaining adapter work and proposed upstream API contracts in SDK-MIGRATION.md.

## 0.7.3 — 2026-11-20, Nightly SDK update

- Target Nightly `2026-11-20 · 0a875da` and its exact signed SDK.
- Update committed source hashes and validate the current cache, localization,
  minimap/HUD-layer and effect-icon adapters against the new build.
- Use launcher 0.2.88 locally and in CI. Native adapters continue to require
  an exact Horizon revision under the SDK compatibility contract.

## 0.7.2 — 2026-11-20, cache navigation and localization

- Draw 3D waypoint markers below the minimap and other corner overlays.
- Keep the top-right minimap fixed when effects change; draw effect icons below
  the map and its coordinate footer, reserving both before other corner panels.
- Keep the cache scrollbar visible, highlight it on hover/drag and preserve the
  grab point while dragging its thumb.
- Accumulate smooth wheel events in cache, waypoint and information lists.
- Add cache pages, keyboard navigation, a draggable scrollbar and a range counter.
- Identify local-world and server caches explicitly, retaining all discovered files.
- Localize cache diagnostics and display units for all five supported languages.
- Cover mixed local/server/legacy catalogs and three-row pagination with regression tests.

## 0.7.1 — 2026-11-20, current Nightly SDK

- Target the signed SDK for Nightly `2026-11-19 · 5ef7734` (Minecraft 26.3).
- Keep exact-build compatibility for the Mixins adapters, as required by Horizon.
- Verify the API SDK's commit and completed-fetch stamp before reusing it in tests;
  fetch a matching SDK through the official tool after a pin change.
- Update CI to launcher 0.2.87 and derive the archived Nightly tag from the pin.

## 0.7.0 — 2026-11-18, native SDK migration

- Port to the signed native SDK for Nightly `0b14f8a` / Rust 1.99.1 and the flat
  `.hmod` format. Compile only the mod and function copies against the prebuilt game.
- Replace renderer-specific controls/settings patches with SDK registrations;
  preserve preferences, waypoints, terrain, far samples and GUI-scale semantics.
- Add configurable two-letter waypoint initials for matching first letters and
  similar colours, or any colours, consistently on maps and in 3D.
- Add an asynchronous cache-file catalog with world/server display names, local
  icons, sizes, compatibility states and non-destructive image rebuilding.
- Track image revisions and retain update offers across saves/restarts; refuse
  unknown newer formats. Compression and canonical conversion remain unavailable.
- Keep LOD biome blending at a fixed world-space radius, preserving mangrove
  water tint; share detailed-water opacity and retain water without a known floor.
- Approximate omitted snow layers and cold exposed water from biome climate and
  elevation; retain explicit snow/ice colours and detailed-terrain priority.
- Refresh old LOD colours from new samples once per palette revision, retaining
  fallback coverage through partial upgrades without deleting saved terrain.

## 0.6.1 — 2026-11-17

- Prioritize visible far LOD and retain snapshot identities across RAM eviction,
  preventing repeated nearby submissions from starving distant coverage.
- Persist derived world-space overview tiles inside the existing map container;
  stream ready images instead of rebuilding a screen raster on wide views.
- Prefetch zoom targets, retain coarse ready pages until finer coverage is ready,
  and wake the display worker independently of terrain sampling.
- Load hover metadata asynchronously and keep atlas assembly free of disk reads.
- Add a long-distance map screenshot with a 1024-chunk LOD render distance.

### Included test organization

- Move runtime, container, map, client rendering and binding UI tests into six
  separate source files, retaining private access through test-only macros.
- Load the shared runtime through a small Cargo wrapper and register the same
  test payloads with Mixins for validation inside the pinned Horizon client.

### Included rendering performance

- Retain visual slots and dirty-tile relief, including dependent neighbours;
  reuse disk-backed visuals across payload eviction and commits.
- Add independent GUI texture pages beyond the shared image slot, grouping
  draws by page and retaining unchanged/predicted pages.
- Query container keys through a derived region index and prefetch bounded
  camera/zoom targets.
- Replace repeated full chunk sorting with membership deltas and incremental
  scanning; bound snapshot submission and separate sampling, I/O and shading.
- Add opt-in CPU timing/counters with `MWWR_PROFILE=1` and a log summary tool.
- Draw the minimap with GPU terrain tiles when coverage fits, including rotated
  UVs and circular clipping; camera-only updates reuse the uploaded terrain.
- Upload changed atlas bands instead of copying the entire image for small edits.
- Prepare relief shading with tile-level neighbour lookups.
- Skip camera-only residency/index/coverage rebuilding inside prepared GPU coverage.
- Limit raster LOD searches to existing levels and cache footprint lookups;
  use ordered disk-read LRU eviction for bounded-cache misses.
- Correct the manual benchmark to prepare coverage for each measured zoom.

## 0.6.0 — 2026-11-14

- Show a 3D waypoint's label (distance, or name and distance) only while the
  crosshair is on its marker, instead of always. A new **3D labels only on
  hover** setting (on by default) can switch back to always showing them.
- Fix 3D-world waypoint markers never appearing: `native_camera` only returns a
  frame when a trait mod (`[api]`) is registered, and this injection-based mod
  has none. Markers now use the game's exact camera — position, yaw/pitch, bob
  and spin, and the field of view from the settings (including zoom) — rebuilt
  from the client's view state, so they no longer drift, cluster, or ignore the
  FOV setting, at any resolution.
- Draw the eight compass directions (N/NE/E/SE/S/SW/W/NW, localized per
  language) at the inner edge of the minimap and world map, rotating with the
  minimap. A **Direction letters** setting turns them on, and **Direction
  style** switches them to the game's axis names (`X+`, `X-`, `Z+`, `Z-` with
  diagonal combinations). Off/compass by default.
- Draw waypoint markers in the 3D world, through walls, as the waypoint's
  first letter (or a skull) in its colour, on top of the normal HUD. A new
  **Show waypoints in the 3D world** setting turns the whole overlay off, and a
  **3D marker** setting picks the label: *Letter + distance* (default),
  *Letter only*, or *Name + distance*. Markers render as cached HUD quads with
  the GPU font atlas; no image is re-uploaded per frame.
- Let each waypoint hide its own 3D marker. Toggle it from the waypoint manager
  (the `3D` button on each row) or from the right-click menu on the world map.
  The flag is stored per point (`waypoint_v5=`), defaulting on; older `v2`–`v4`
  records load as visible.
- Pin the bundle to Horizon Nightly 2026-11-13 (`9f42064`) instead of the
  retired 2026-11-07 build. Follow the moved injection targets:
  `game::window_handler::<Game<'_> as ApplicationHandler>::exiting`,
  `game::render_settings::Game::forget_atlas_slots` and
  `options_ui::pages::OptionsUi::native_rows`. The launcher no longer skips the
  build because the installed Horizon revision differs from the manifest pin.
- Persist detailed terrain, sampled height layers, LOD, biome names and portal
  samples across reconnects and game restarts in one `.mwwr` container per
  single-player save/server address. Use checked dual roots, a paged index and
  safe in-file extent reuse; write on the background worker.
- Add a draggable 16–512 MiB map RAM setting, default 64 MiB. Evict off-screen
  payloads and page historical terrain from disk. Commit before unloading the
  previous dimension; pause new sampling after write failures.

- Place a black skull waypoint automatically where the player dies. Repeated
  deaths add `Death 2`, `Death 3` and so on. Creation and proximity removal can
  be switched off independently in the mod settings; reaching a death waypoint
  within four blocks removes it.
- Save each waypoint's sampled biome in `settings.ini` (`waypoint_v5=`, migrated
  from `waypoint_v2`–`v4`), so
  biome names and icons survive chunk unloads, dimension changes and reconnects
  instead of living only in the current connection's memory. Older `v2`/`v3`
  records load unchanged with a letter icon and an empty biome.
- Sign release packages with minisign and the original GPG key; distribute the
  public keys, detached signatures and a signed `SHA256SUMS`. See
  [SIGNING.md](SIGNING.md).

## 0.5.1 — 2026-11-11

- Publish from the Gurov08ruS repository while preserving the original signed
  development history and GPG signing key.
- Sign release packages with minisign and distribute the public key with its
  detached signature from the original GPG key. Include verification instructions.
- Include the post-0.5.0 fixes for full chunk-render borders and coloured 3D-world
  waypoint overlays; no additional gameplay changes in this release.
- Keep the existing Horizon and Horizon Mixins compatibility pins.

## 0.5.0 — 2026-11-10

- Draw the world border, the actual far-terrain/LOD render distance and the
  chunk render distance in the world-border style. The chunk border follows the
  full outer edges of the chunks the game really draws, including its view
  slack. Border labels appear only while the pointer is near a border.
- Right-clicking a point now outlines its 16×16 chunk and 32×32-chunk region.
- The chunk/region information card shows the LOD quality level together with
  its sample stride.
- Waypoints are drawn in the 3D world again, above the finished HUD: a coloured
  first-letter marker, name and distance, through walls and only in their own
  dimension.
- Preserve per-column biome names with detailed terrain in the session cache.
  Unloading a game chunk or browsing another dimension no longer removes its
  known biome name/icon. Missing resamples preserve known names; new known
  samples update them. Data remains in RAM until disconnect, not on disk.
- Give each of the 67 vanilla biomes its own original 16×16 pictogram, including
  sulfur caves and the void. Redraw all dimension pictograms at 16×16 and fit
  their tabs and waypoint rows to the larger size.

- Fix chunk stripes during zoom by publishing geometry only with its exact
  uploaded texture. Equal image dimensions no longer conceal changed atlas
  layouts; failed uploads retain the previous complete frame.
- Remove zoom-dependent texture levels and the distant-smoothing setting.
  Detailed chunks and LOD keep their original texels at every map scale.
- Added a new mod icon built from the in-game map with a thin, single-colour
  square frame, plus world-map, Nether, End, waypoint and waypoint-creation
  screenshots under `assets/screenshots`. Registry-ready copies and an entry
  fragment are in `registry/`; Horizon's mod browser reads images from its
  registry, not from this README.
- Put the cursor and converted Nether coordinates on one line in the world-map
  footer, with the biome line below.
- Let waypoints be edited with a colour palette; markers, map labels and list
  initials use the chosen colour. List rows now pair the dimension icon with
  its text and show the biome beside the waypoint name. Older scoped waypoint
  records without a colour keep the default gold and migrate to `waypoint_v3`.
- Draw grass blocks with their biome's grass colour on detailed and LOD map
  tiles, so plains, forests, swamps and other biomes no longer share one green.
- Draw every leaf block from its real texture colour multiplied by the game's
  own tint source: oak, jungle, acacia, dark oak and mangrove follow the biome
  foliage colour, birch and spruce keep their distinct fixed shades, and cherry,
  pale oak and azalea keep their untinted texture colours. Resource-pack
  textures are read too, and the cached palette refreshes when sprites reload.
- Blend grass, foliage and water tints over a small radius instead of switching
  them in hard biome bands, both on detailed tiles and on LOD tiles.
- Tint water and lily pads with the biome's water and grass colours. Vines use
  the biome foliage colour, fixing the bright grass-green vines in swamps.
- Hovering a water or lava column shows its surface Y first and the bottom Y in
  parentheses in the world-map footer and the point menu.
- Temporarily removed terrain/LOD RAM eviction limits until the persistent
  container is available. Camera changes and incoming LOD levels retain old data.
- Preserve original terrain texels at all map zoom levels.
  Cull GPU presentation independently of retained terrain,
  with a worker raster fallback instead of an oversized/failed atlas upload.
- Retain approximate LOD surface heights and biome names for cursor/menu info.

- Read existing Horizon CPU LOD into a RAM footprint cache. Detailed
  chunks always take precedence; surface LOD never impersonates an underground
  slice or a visited chunk.
- Added one context-menu action for chunk and region information, with yellow
  LOD/mixed-coverage warnings, real source precision and explicit missing data.
- Let the world map fill the viewport with contrasting floating controls.
  Removed the title/player-coordinate header; Nether coordinates now describe
  the point under the mouse.

- Added German localization, including regional German variants.
- Removed mouse-drag and scroll navigation hints from the map interface.
- Added localized biome tooltips and explicit unknown-data icons.
- Added Show on map for selected waypoints, preserving zoom and centering on the
  point in its dimension; adapted waypoint rows and controls to small viewports.
- Made the waypoint manager translucent and disabled its background blur.
- Added independent Overworld/Nether coordinate toggles below the minimap,
  replacing the standalone dimension label, with correct negative rounding.
- Skip world geometry preparation and rendering behind the full-screen map,
  keeping game/network updates, texture uploads and interface rendering active.

## 0.4.1 — 2026-11-09

- Added complete English, French and Spanish interface translations while keeping
  Russian. The interface follows the game language, including regional French
  and Spanish variants. Canadian, British, Australian and other English variants
  share the English translation; unsupported languages fall back to English.
- Replaced the square player marker with an outlined directional arrow on both
  maps. The arrow follows the player's yaw and accounts for minimap rotation.
- Translated the README fully into English and documented language selection.
- Added regressions for regional language switching, preserved settings and
  player headings on fixed and rotating maps.

## 0.4.0 — 2026-11-08

- Waypoint storage, display, create, rename and delete now include the stable
  save/server identity as well as dimension and coordinates. Matching positions
  in two worlds cannot overwrite or delete each other; reconnects restore the
  same world's list. Unknown world identities cannot access stored points.
- Legacy unscoped waypoints are deleted on first load (author-requested migration).
  Preferences and already-scoped points survive; no world is guessed.
- Keep up to 64 points per world/server and 4,096 total. Reaching the total limit
  refuses new entries instead of evicting another world's records.
- The large map now renders chunk tiles through Horizon's GPU HUD pipeline.
  Dragging and zooming reuse terrain textures instead of rasterizing a full
  screen-sized image on the CPU. Camera motion no longer waits on the sampler.
- Added default-on distant smoothing with cached, alpha-weighted detail levels,
  and a persistent setting to return to sharp sampling at every scale.
- Updated CI's official bundle check to the current artifact filename.

## 0.3.1 — 2026-11-08

- Fixed the large map still looking pixelated at GUI scale 4: it now renders at
  the visible rectangle's physical resolution (GUI size × GUI scale, up to the
  1024-pixel shared atlas slot) instead of GUI size. The previous 512-pixel cap
  was not the only cause; the texture was also only as large as the GUI
  rectangle before the GPU scaled it up.
- Slightly stronger landscape relief (north-west light) so terrain steps are
  easier to see.

## 0.3.0 — 2026-11-08

- World map opened by a rebindable key, with independent dimension tabs and
  selection for the minimap and the world map.
- Shared bounded RAM terrain repository with asynchronous sampling, drag-to-pan
  and cursor-anchored zoom.
- Eased panning, zooming, minimap follow and player marker instead of tick- or
  event-stepped jumps.
- Pointer hover on the world map: thin black outline, translucent white fill,
  pointed-at coordinates, the localised biome name, and waypoint names.
- The player marker is shown in every dimension, with ×8/÷8 Nether conversion,
  one Overworld/End scale and a dimmed style outside the player's dimension.
- Translucent water and glass-family blocks, with water tint thickening by depth
  instead of looking one block deep everywhere; seabed relief stays visible.
- Grass-like ground cover is skipped; flowers, crops and other plants use their
  real petal/crop colours, stained glass panes use their dye colour, and
  scaffolding/cobweb render semi-transparent. Render-invisible blocks (barriers,
  light blocks, moving pistons) no longer draw false pixels.
- The large map renders at the visible rectangle's physical resolution (GUI
  size × GUI scale, up to the 1024-pixel shared atlas slot), not at GUI size or
  a fixed 512-pixel texture, so GUI scale 2-4 and zooming out no longer stretch
  a low-resolution image.
- Relief shading is stronger and reads neighbouring chunks; it follows the
  seabed under water; unknown terrain is transparent, removing per-chunk seams
  and moving stripes.
- World borders are drawn on the Overworld and Nether maps (the Nether uses the
  same physical area, ÷8).
- Nether portals, End portals and End gateways are marked on the map and open a
  menu with their destination; Nether destinations prefer the nearest known
  portal within the search radius and fall back to coordinate conversion.
- Waypoints require a name, are saved with the preferences (newest 64), can be
  renamed or deleted from a separate manager screen (default key **N**) or from
  the map's right-click menu, and are drawn as first-letter markers on the HUD
  through walls, on both maps, with full names on map hover.
- The runtime uses only portable standard-library APIs; the Python tooling locks
  with `flock` on Unix and `msvcrt` on Windows.
- Dimension selection neither teleports the player nor substitutes another
  dimension's terrain for missing data.

## 0.2.0 — unreleased

Development milestone: world map, dimensions, shared RAM terrain cache, eased
camera, water/glass transparency, hover coordinates and cross-dimension markers.

## 0.1.0 — 2026-11-08

Initial native Horizon minimap release.

- Four screen corners and square/round shape.
- Sizes of 64, 96, 128, 160, 192, 224 and 256 GUI pixels; default 128.
- Zoom choices of 0.1, 0.25, 0.5, 0.75, 1, 2 and 4 blocks per pixel.
- Optional player rotation and viewport fitting.
- Asynchronous local settings persistence, drained on normal shutdown.
- Pinned to Horizon Nightly 2026-11-07 (`2ebf00a`) and Horizon Mixins `d9c83d7`.

World map, waypoints, persistent terrain history, LOD coverage and manual height
layers are planned. Settings labels are currently in Russian. Interactive gameplay
and Windows/macOS have not been verified.
