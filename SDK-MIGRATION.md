# Public SDK migration: feature-preserving route

Status: mod **0.8.0** — **100% pure official Horizon SDK (`api = "0.2"`)**, signed SDK for
`7ec3f5b46c2cd06bff377e8080bffef3e7edff19` (`nightly-2026-12-13-7ec3f5b`, Launcher `0.2.110`).
Zero `[[native.module]]` entries, zero `[[native.mixin]]` injections. The package
ships `uses.json` (742 API-surface entries, schema 1), verified as **portable**
by `cargo-horizon-mod build` so future Nightly builds can recompile it automatically
whenever those API items stay unchanged.

The remaining source files inside `native/` are:
- `native/lib.rs` — public SDK hooks and lifecycle.
- `native/appearance.rs` — stitched GUI atlas icons (`map_icons.json` directory sources for 68 biome PNGs, skull PNG, 16 button icon PNGs, plus portal sprites, rotated player markers, and button-themed minimap frames).
- `native/textures.rs` — bounded dynamic GUI texture manager (`create_dynamic_texture` / `update_dynamic_texture` / `free_dynamic_texture`, capped at 12 `1024×64` atlas pages + `256×256` minimap + 16 thumbnails within Horizon's 4 MiB / 1056×1056 half-page budget).
- `native/sampler.rs` — pure direct-SDK chunk/surface/LOD/tint sampler (`level_chunk_deltas`, `client_surface_columns`, `block_state`, `block_sprites`, `resource(ClientResources, …)`, `block_states().map_color()`, `block_tint_color` for state tints, `LevelRef::biome_properties` and `biome_effects` with the pack's colormaps for biome tints, `client_lod_columns`, `client_far_surface`, `world_border`).
- `native/local_chunks.rs` — lightweight, viewport-only, targeted `.mca` sector reader for already-generated local chunks outside client render distance and not yet cached in `.mwwr`, using the live resource-pack palette and `submit_ready_if_missing`.
- `native/frontend.rs` — pure `ClientHost` + `DrawContext` minimap, world map, waypoints, dialogs, performance overlay, and cache manager with vanilla Minecraft sprites.

Accepted pure-SDK trade-offs & verified upstream Horizon `7ec3f5b` API gaps:
- `create_dynamic_texture` is `WorldOnly`, so cache thumbnails and offline preview render in-world while the title-screen cache manager uses fallback `W`/`S` badges.
- Title-screen gamepad mixins (`cache-pad-*`) are removed.
- Top-right minimap offsets below `hud_layer_bounds("minecraft:effects")` instead of patching `potions.rs`.
- Loaded chunks come directly from the Horizon SDK and persist into `.mwwr` (with pre-shaded visual overviews) for both local saves and remote servers; already-generated unloaded local chunks load on demand via targeted `.mca` sector seeks only when zoomed into detail (`bpp <= 4.0`) and persist into `.mwwr` once read.
- Teleportation sends `/tp` via `host.send_chat` (enforced by server permissions).
- `LodColumnFootprint.state` (`mod_api::BlockStateId`) has no public converter to `mod_api::BlockState` or block name in `7ec3f5b`, so distant LOD block lookup relies on `client_far_surface` (with biome-aware surface fallbacks when `surface` is cleared on chunk-baked LOD cells, which detailed `.mwwr` tiles already supersede).
- In-game Mods list icons for native mods are omitted upstream in Horizon `7ec3f5b` (`crates/horizon-client/src/game/native_hooks/shared.rs:3485` passes `None` to `ModInfo::of` instead of `package.icon`); the Launcher displays `icon.png` normally.

## Implemented boundary (historical notes from 0.7.18 below)

| Concern | Public SDK used | Native dependency removed |
| --- | --- | --- |
| Map/waypoint keyboard bindings | `Hooks::input_key`, `mod_key`, `mod_screen_open/close`, `playing` | `map-key` injection |
| Mouse bindings | `consume_click`, registered key mappings | Uses the SDK mapping queue; no new engine access |
| Language selection | `client_session().client_language()` | Private `horizon_client::lang::code()` read |
| Disconnect | `Hooks::client_disconnecting` | `map-disconnect` injection |
| Resource reload | `Hooks::client_resources_reloaded` | `map-resources` injection |
| Transparent waypoint background | `Hooks::menu_background`, `MenuBackgroundEvent::radius` | `waypoints-no-blur` injection |
| Settings | `Hooks::client_setup`, `Hooks::setting_changed`, `setting_choice`, `setting_f64`, `set_setting` | Polling and editing native settings rows, direct persistent settings writes |
| Copy coordinates | `set_clipboard_text` during the player's click | Direct clipboard writes during rendering |
| Saved worlds and ordinary servers | `client_session().client_server()` | Private connection/save-folder reads for ordinary cache keys |
| Known biome | `PlayerRef::level`, `LevelRef::client_biome` | Private biome-zoom calculation for point reads |
| Remote chunk adoption | `Hooks::client_chunk_load` | Remote chunk reads from private packet variants |
| Death waypoints in saves and ordinary servers | `Hooks::client_packet`, `local_player`, `EntityRef::position`, `LevelRef::client_biome` | Private death packet handling for ordinary world keys |
| Terrain texture colours | `block_state_id`, `block_sprites`, `block_sprites_version`, `resource(ClientResources, …)`, `graphics_options`, `client_surface_heights`, `block_tint_color`, `LevelRef::biome_properties`, `LevelRef::biome_effects` | Private sprite lookup and texture-file reader. Biome tints follow the biome table and the pack's colormaps (see contract 6) |
| Vanilla button sprites | `DrawContext::gui_nine_slice` | Custom button fills. The native screen adapter supplies the draw context |
| 3D waypoints | `gui_layer_post`, `Camera`, `DrawContext`, `local_player` | `map-gui-post` and private camera reconstruction |
| Screen keyboard, text and pointer movement | `screen_key_pressed_pre`, `screen_char_typed_pre`, `screen_mouse_dragged_pre`, `screen_mouse_scrolled_pre` | Four input injections. The existing frontend state is shared with the remaining click and gamepad adapters |
| Waypoint list and waypoint and coordinate editors | `screen_render_post`, `DrawContext` | Direct drawing with the engine GUI batch in those parts of the screen |
| Cache catalog and offline preview controls | `screen_render_post`, `screen_mouse_button_pressed_pre`, `DrawContext` | Direct GUI drawing and mouse dispatch for the catalog, context menus, information and preview navigation. Native drawing supplies terrain and thumbnails |
| Waypoint list and editor mouse input | `screen_mouse_button_pressed_pre`, `local_player` | Native mouse routing and native player reads for those screens |
| Chat sharing and waypoint import | `client_tab_list`, `send_chat`, `open_chat`, `client_chat_received`, `TextClick::RunCommand`, `command`, `chat_line` | The workflow uses public chat services and the existing map click adapter |
| Inspection layout and biome names | `ClientHost::text_width`, `translate`, `LevelRef::client_biome` | Private locale lookup and font measurement from the scroll event |
| Map decorations | `register_texture_atlases`, `gui_sprite`, `resource(ClientResources, …)`, `DrawContext::item`, `sprite`, `fill`, `quad` | Portal and dimension textures, rotated player markers, and square or round button-themed frames. The existing map adapter supplies the draw context and keeps the original overlay order |

Hooks retain no hosts or borrowed game objects. Disconnect and reload publish
coalescing atomic notifications; the remaining native frontend consumes them
before its next update/draw and applies existing cleanup. Runtime tests cover
binding priority, modifiers, unbinding and notification coalescing. The waypoint
background flag follows screen-mode transitions, including nested name forms.

The package has **12 native injections**, including title navigation and
gamepad handling introduced with the cache manager. Public callbacks compile
against the signed API crate. The remaining native modules and mixins require
the exact revision pin.

## Remaining frontend conversion

Keyboard, character, drag and scroll callbacks now dispatch through the public
SDK. They use the same map state as the native pointer-press and rendering
paths. The 3D marker overlay reads the actual camera matrices, including bob
and spin, and draws after the boss bar and before the corner HUD on this build.

The cache manager opens from the mod's Options page on the title screen and
in a world. The world map still provides a shortcut. Catalog controls and
offline preview overlays use the public draw hooks, and clicks in those
features use the public mouse hook. The catalog uses the same snapshot for
thumbnails, labels and pointer targets. File deletion still verifies the
selected cache identity.

The native pointer adapter is limited to actions on the live map. The
terrain adapter continues to draw the live and offline pages and catalog
thumbnails. The title cache manager's gamepad adapter routes synthetic events
to the same public-facing input handlers. [The upstream report](HORIZON-SDK-REPORT.md)
lists the contracts those adapters still need.

The remaining settings adapter refreshes the open Options page after a public write or opens the cache
manager when its action is selected.

`client_packet` is public and reports packet type IDs, but ordinary decoded
fields do not cross the API. The public chunk-load hook reports the coordinates
of adopted remote chunks. The compatibility adapter covers integrated-world
arrivals and keeps friend-invite world keys usable when the public session
service supplies a redacted address.

Server teleports still use the engine path for commands invoked by GUI clicks.
The SDK's `send_chat` uses the text-entry path. A public GUI command service
would need to preserve the engine's command checks and confirmation dialog.

Local save terrain uses Horizon's region file reader and chunk decoder on the
map worker. The public SDK exposes terrain from an active world. Offline cache
previews and duplicate detection also need a read-only saved-chunk snapshot
with a stable local save identity, dimension, revision and an explicit
unavailable state. The map only replaces a cached tile after the saved chunk
reproduces it.

## Requested upstream contracts

The following are proposals, **not existing SDK methods**. Names are illustrative;
Horizon maintainers should choose the final vocabulary and compatibility policy.

### 1. Immutable client terrain snapshots and revisions

Provide bounded read-only snapshots of chunks already present on the client,
on remote and integrated servers, without loading/requesting/generating terrain.
Include session/world identity, dimension, chunk coordinates, vertical bounds,
blocks, biomes and the lighting/surface data needed for map rendering. Explicitly
distinguish unavailable data from air. Provide membership/content revisions and
resource/palette revisions, including changes within an already loaded chunk.

The mod must be able to hand an owned immutable snapshot to a worker without
retaining a host, locking the live game or copying the entire world each frame.
Define quotas, eviction and lifetime across disconnect/dimension change. A
bounded query can return a cursor or continuation rather than scan every chunk.
Current server-oriented `loaded_chunks` and client point/surface reads do not
supply this bulk immutable worker contract.

Acceptance: edits, chunk replacement, unload/reload and dimension switches
refresh only affected terrain; remote worlds work; no chunk request is emitted;
worker data remains safe after disconnect; unavailable chunks do not erase maps.

### 2. Existing CPU LOD footprints

Expose bounded snapshots of *existing* far-terrain samples, with world/dimension,
world-space origin, extent, stride and a documented sample layout. The current
adapter consumes 16×16 footprints. Preserve surface/ground/water heights and
material/biome/climate/tint information sufficient for current LOD colouring,
water opacity and approximate snow/ice policy. Revisions must change when
content changes; pointer addresses must not be the public identity.

No terrain generation or request should be triggered by enumeration. Supply
change/removal notifications or a bounded revision query, including resource
reload. Ordinary detailed terrain must continue to override far samples.

Acceptance: wide maps retain distant coverage, mixed old/new footprints update
incrementally, and reloading resources refreshes colours without deleting saved
canonical terrain. The public `client_far_surface` provides the finest available point sample.
The adapter also needs tile bounds, sample stride, revisions and removal events
to retain the actual footprints for offline inspection.

### 3. Independent dynamic GUI texture pages

Provide mod-owned handles for RGBA texture creation, full/subrectangle updates,
UV drawing with clipping and retirement. Specify dimensions, byte/page quotas,
reload/device-loss recovery and handle lifetime. Support the existing paged
map atlas, zooming/panning and round minimap masking without engine types.
Texture updates should occur only when changed.

The current public `mod_image` is one shared HUD slot **for all mods**; a second
mod overwrites it. It cannot preserve independent map pages and coexistence.
Static sprites cover portal icons and public GUI quads rotate the pixels of
arrow and spear markers. The terrain still needs independent dynamic textures.

Acceptance: two map/image mods cannot overwrite each other's images; wide views
page within a fixed memory budget; resource reload restores pages; circle clips
and UV edges remain correct at fractional GUI scales.

### 4. GUI-only presentation while the full map is open

Expose a documented way for an owned mod screen to suppress preparation/drawing
of the 3D world while continuing GUI rendering, ticks, networking, background
sampling and audio. Define screenshots, screen closure and reload behaviour.
The existing public `render_frame_pre` listener does not replace the preparation
and presentation path intercepted by `map-render-only`.

Acceptance: opening the map avoids the expensive world render without pausing
terrain ingestion; closing it restores normal rendering on the next frame.

### 5. HUD ordering and reserved corner areas

Provide a public layer/area contract that places 3D waypoint overlays below the
minimap and reserves corner rectangles including coordinate footers. Define
cooperation with effect icons, other corner panels and debug overlays. Preserve
the fixed top-right minimap position when effects appear/disappear; place effects
below it and remaining panels below both. This currently needs two injections
into extras/potion layout in addition to native map drawing.

Acceptance: every corner, changing effect count, F3 and GUI scaling produce no
unintended overlap or minimap jumps; multiple mods can reserve areas predictably.

### 6. Resource-derived surface palette

The map uses `block_sprites` to find the model's top face and `resource` to read
the original PNG from the winning resource pack. Nightly `2b77287` adds public
`sprite_pixels` for the initial frame in the resolved block atlas. The terrain
palette still reads PNGs in bounded batches. Per-position connected textures
and a worker-safe equivalent of `block_tint_color` remain gaps.
When a sprite has no corresponding PNG in the resource stack, the map uses its
fallback map colours.

Biome tints (grass, foliage, dry foliage, water) come from static data: each
biome's temperature and downfall (`LevelRef::biome_properties`) looked up in
the winning pack's colormaps, its water colour (`LevelRef::biome_effects`),
vanilla's swamp noise and dark-forest modifier, and the colours vanilla's biome
files set over the colormaps, which are built in. Loaded chunks, saved chunks
and far terrain share them, so a biome has one colour on both sides of the
explored edge and no colour depends on which column was sampled first.
`block_tint_color` still supplies the tints a block's own state gives (a stem
by its age), once per state. Three differences from the rendered world remain:

- No blend across biome borders. The game averages over its Biome Blend radius
  (5×5 blocks at the default 2); the map changes colour in one step, which
  shows only at about one block per map pixel.
- `biome_effects` carries no grass, foliage or dry-foliage colour and no grass
  modifier, so a data-pack or server biome that sets its own
  (`effects.grass_color` and the rest) is drawn with its colormap colours.
- The colours in use after `biome_colors` (a season mod) cannot be read, so the
  map keeps the unchanged ones.

`block_tint_color` at every position would follow all three for loaded chunks,
but only on the game's thread (up to 256 calls per loaded chunk), and saved
chunks and far terrain could still not follow, leaving a seam at the explored
edge. `BlockAndTintGetter::block_tint` blends any resolver, but only while a
section is meshed.

Provide a resource-revisioned snapshot of sprite colours or texels and
position-dependent tints with terrain snapshots. Live calls to
`block_tint_color` require a host on the game's thread. Offline caches contain
already shaded map samples and need terrain to be observed again to recolour.
The screenshot API can capture a visible frame, which depends on the camera
and screen state. Maps need a surface colour keyed by world position. Short of
that, a worker-safe read of each biome's colours in use (`BiomeColors` after
`biome_colors`, the biome file's effects included) with a revision that changes
on `refresh_biome_colors` and on a registry sync would let the map follow
season mods and server biomes; with the Biome Blend radius from
`graphics_options` it can blend them itself.

Acceptance: resource packs and biome colours match current maps, palette rebuilds
occur once per revision, and no GPU/engine object crosses the SDK boundary.

### 7. Owned screens in the main menu

Provide a supported entry point for adding a main-menu action and opening a mod
screen before a world is loaded. The same screen should get drawing, input,
focus, close/back navigation and the active locale. The public
`mod_screen_open` is currently limited to gameplay and the public language
service requires a logged-in world. Version 0.7.5 uses the existing native
screen adapter to draw its main-menu cache browser.

Acceptance: a mod can browse local data before connecting, close with Escape
or Back, and coexist with other mods' menu actions without overlapping controls.

### 8. Native mod icons in the in-game Mods list

This package includes a valid `384×384` RGBA `icon.png` (183 KiB, within the
`256 KiB` / `512×512` limit of `horizon-mod-package/src/icon.rs`). However, in
Horizon `7ec3f5b46c2c`, `crates/horizon-client/src/game/native_hooks/shared.rs`
(`list_native_mods`) inserts every built native mod into `settings.mods.info`
with `ModInfo::of(m, None)` instead of passing `package.icon.as_ref()`. Until
Horizon forwards packaged icons for native mods, no pure-SDK native mod can
display an icon in the in-game Mods list.

### Client-only native mods recorded in `level.dat` (`fml.LoadingModList`)

Although [horizon-mod.toml](horizon-mod.toml) declares `side = "client"` and the
mod registers zero blocks, items, entities, or mob effects (`horizon.BlockNamespaces`
stays empty), Horizon `7ec3f5b` still prompts with the Missing Mods screen when a
world saved with this mod is later opened on another Nightly without the native mod
built in:

1. `crates/horizon-mod-package/src/manifest.rs:644` rejects any `api = "0.2"`
   manifest whose `capabilities` differs from `["registries"]` (`Capability` has
   no other variant and `Manifest` has no world-optional field).
2. `crates/horizon-mod-host/src/loading.rs:134-145` passes every loaded code mod
   into `horizon_client::save::level_mods::set_loaded` without filtering out
   `manifests[i].side == Side::Client`, so every saved `level.dat` records this
   mod in `fml.LoadingModList`.
3. `crates/horizon-client/src/save/level_mods.rs:384-419` flags every unloaded
   `fml.LoadingModList` entry as `MissingMod { code: true, content: false, blocks: false }`,
   and `Hooks::mod_mismatch` cannot resolve it when the mod is absent.

Because no mod code runs when opening a world without the mod, fixing this requires
an upstream Horizon change (excluding `Side::Client` code mods from
`level_mods::set_loaded` in `crates/horizon-mod-host/src/loading.rs`). Opening a
world saved with this mod without the mod installed is safe and loses no world data.

## Completion criteria and compatibility

Port the remaining frontend to public SDK values/handles, remove every native
module/mixin and private Horizon dependency, and validate packaging/auditing
against signed SDKs. Only then should this mod claim API-only compatibility.
The launcher's API-use compatibility checks, rather than a fabricated revision
range, must decide whether a later game supports the package. Native code may
still be compiled by the launcher for a new build; avoiding author updates is
not the same as eliminating native compilation.

Version 0.7.18 is pinned to `f1bb66f`. Linux compilation and automated
checks do not establish live GUI behaviour or macOS/Windows execution.

## Evidence

Contracts were checked in the pinned signed SDK export and committed sources:

- [SDK compatibility and native fit](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/docs/modding/src/reference/sdk/04-fit.md)
- [Client rendering and shared image slot](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/client_render.rs)
- [Client surface views](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/client_view.rs)
- [Level/chunk services](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/levels.rs)
- [Public packet contract](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/hooks/client_packet.rs)
- [Client chunk-load contract](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/hooks/client_chunk_load.rs)
- [Public settings services](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/config.rs)
- [Public resource priority](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/resources.rs)
