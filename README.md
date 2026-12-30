# Minimap, Worldmap and waypoints reworked

A native Horizon mod by daniliammo, continued as [Gurov08ruS](https://github.com/Gurov08ruS).
Version **0.8.1** runs **100% on Horizon's official `api = "0.2"` native SDK** (zero engine modules, zero mixin injections) in the modern flat **`.hmod`** format with `uses.json` for cross-version compatibility across Nightly updates, targeting signed Horizon Nightly **2026-12-20 · `c666da0`**. It delivers fast batched chunk/region loading, complete multi-level LOD coverage, seam-free rendering with accurate resource-pack colours, the cache manager, vanilla Minecraft UI styling, and configurable two-letter waypoint markers. Earlier **0.6.1** packages use the legacy `.hnmod` format for the older game.
Use the current `.hmod` source package with the current launcher. See [CHANGELOG.md](CHANGELOG.md).

<p align="center">
  <img src="assets/icon.png" width="128" alt="Minimap, Worldmap and waypoints reworked mod icon">
</p>

## New in 0.8.1

Updated to signed Horizon Nightly **2026-12-20 · `c666da0`** (`c666da0ce8ba97d5542e9d321d40f9df10455e29`, mixins `4b21053b491513f3991272cca1898e39889de06c`) with regenerated portable `uses.json` (858 entries) so Horizon Launcher's mod browser lists the mod under its default compatibility filter for current Nightly instances.

## New in 0.8.0

Built against Horizon Nightly **2026-12-13 · `7ec3f5b`** and Launcher **0.2.110** (`Nightly compatibility: portable`, zero mixins, `uses.json` with 722 entries).

- **Fast Xaero-style streaming & complete loaded-chunk coverage:** Resource-pack block textures are batch-warmed once via `sprite_pixels` before local `.mca` region workers start; loaded chunks are sampled nearest-first across the entire queue in batched `client_surface_columns` calls; and `MapService::submit` backpressure re-queues instead of silently dropping chunks.
- **Reliable multi-level LOD discovery:** `poll_lod` probes Horizon LOD levels `0..=10` around the viewport zoom with per-level quotas and a 2-second miss cooldown so missing fine tiles cannot starve distant LODs, batches `client_far_surface`, and uses biome-aware fallbacks.
- **No holes or chunk seams:** `visual_atlas` stays within the 14-page (`3,584`-tile) SDK dynamic-texture budget (evicting thumbnails on `NoSlot`), `draw_tile_quad` removes the 0.5-texel UV crop and snaps shared edges consistently, and cached detailed/LOD biomes appear in the world-map footer beyond loaded chunks.
- **Accurate colours & faster minimap:** Eliminates double-tinted muddy grass/leaves and gamma washout, expands the fallback palette for Minecraft 26.3 blocks, and speeds up `compose_minimap` with a 4096-entry sRGB LUT, chunk-lookup caching, and display-matched texture sizing.

## New in 0.7.19

Built against Horizon Nightly **2026-12-13 · `7ec3f5b`** and Launcher **0.2.110**.

- **Official Horizon SDK only (no exact-version pin):** All four `[[native.module]]` entries and all twelve `[[native.mixin]]` injections have been removed. The package carries `uses.json`, allowing Horizon Launcher to check API compatibility and rebuild the mod automatically on future Nightly builds without pinning to a single game commit.
- **Dynamic textures, sampling, and UI via public SDK:** New `native/textures.rs`, `native/sampler.rs`, and `native/frontend.rs` drive the minimap, world map, waypoints, dialogs, and cache manager exclusively through `ClientHost` and `DrawContext`.
- **Vanilla Minecraft UI:** Menus, lists, separators, scrollers, text fields, popups, tooltips, buttons, and selected-row highlights use Horizon's resource-pack-aware vanilla sprites while preserving all colour icons, world/server badges, biome/portal pictograms, and player markers.
- **Pure-SDK trade-offs:** Because `create_dynamic_texture` is `WorldOnly`, cache thumbnails and offline preview render inside a world while the title-screen cache manager lists, deletes, and rebuilds caches with fallback `W`/`S` badges. Title-screen gamepad mixins and direct `.mca` deduplication are removed; the top-right minimap avoids `hud_layer_bounds("minecraft:effects")`; and waypoint teleportation sends `/tp` through `send_chat` (enforced by server permissions).

## New in 0.7.18

Targets Nightly **2026-11-22 · `f1bb66f`** (21:01 UTC).

For a local world, the mod checks previously mapped chunks against the
region files while the world is open. If the saved chunk reproduces the
map sample, the cache keeps a chunk reference and can release the duplicate
payload. The live map and offline preview read referenced chunks on a worker.
Unique map samples and LOD coverage stay in the mod cache.

## New in 0.7.17

Right-click a point on the world map to send its coordinates to chat as a
waypoint.
Right-click a saved waypoint or select **Share…** in the waypoint list to
send its name, dimension, coordinates and colour. Choose **All players** or
a player shown in the server's Tab list. Personal messages use the server's
`/msg` command.

A recipient using this version sees who shared which waypoint in place of the
encoded text, with the coordinates in the tooltip. They can open chat and click
**Add to map**. The point is saved in the recipient's current world.

Shared points use the chat format of Xaero's Minimap, so players with either
mod can add each other's. That format has 16 colours: a colour outside the
mod's own eight arrives as the nearest one. Messages from earlier versions
(`[MWP1 …]`) can still be added; those versions cannot add the new messages.

## New in 0.7.16

Open **Map caches → Manage…** from the mod's Options page on the title screen
or in a world. The world map keeps its **Map caches…** shortcut.

The cache catalog, offline preview controls and waypoint forms use public SDK
drawing and mouse hooks. The preview still uses the shared terrain renderer.
See the [Horizon SDK gap report](HORIZON-SDK-REPORT.md).

## New in 0.7.15

World waypoint overlays and map keyboard, text, drag and scroll events use
public SDK hooks. The waypoint list, waypoint and coordinate editors, and
title cache button use the public drawing context. The chunk inspection panel
uses SDK font measurements and biome translations. The package still targets
Nightly `2b77287`.
See the [Horizon SDK gap report](HORIZON-SDK-REPORT.md).

## New in 0.7.14

Targets Nightly **2026-11-22 · `2b77287`**. Choosing an arrow variant or spear
material also activates that marker on the maps.

## New in 0.7.13

Visible, loaded surface tiles use Horizon's positional block tint through
the public SDK. Relief can darken the map and keeps flat terrain at its
material colour. Cached images are rebuilt from retained terrain samples.
Visits refresh the saved material colours for loaded areas.

Map, waypoint and cache controls use Horizon's vanilla button sprites and
resource-pack scaling. The buttons retain their colour icons.

Dimension and portal icons follow the active resource packs. The minimap
frame uses the normal button theme. In the mod settings, **Player marker**
selects the classic pointer, an arrow or a spear. **Marker arrow** selects
ordinary, spectral or tipped arrows. **Spear material** selects wood, stone,
copper, iron, gold, diamond or netherite. Both maps use the same marker.

## New in 0.7.12

Detailed terrain and distant LOD use the top-face texture selected by Horizon
and read its PNG through the active resource stack. Grass combines the texture
and biome tint. Dirt takes its colour from the texture, including resource-pack
overrides. Returning to an area refreshes its saved map colours as terrain
arrives. See the [SDK migration notes](SDK-MIGRATION.md) for atlas limits.

## New in 0.7.11

Map settings, coordinate copying, saved-world and server identification,
client biome reads, remote chunk arrivals and ordinary death waypoints now
use public Horizon SDK services. Existing caches keep their world keys.
The terrain renderer and main-menu cache browser still require native
adapters. The package remains pinned to Nightly `0a875da`.

## New in 0.7.10

The offline map shows cursor coordinates and the biome in one row. It marks
LOD samples and approximate heights. Right-click outlines the selected chunk
and region. The **Chunk and region information** action shows their coordinates
and bounds, the saved terrain source, active layer and available biome.

## New in 0.7.9

Buttons and context actions use original colour pixel icons. The in-game map
and cache preview show ready terrain progressively, prioritizing the visible
area before prefetch. The cache preview scans for portal markers in short
batches, and the catalog reads each cache header through a single descriptor.

## New in 0.7.8

Opening, migrating and deleting cache files share a namespace lock. Delete
confirmation verifies the directory and file selected in the list. A live map
retries an occupied cache and saves the samples still in memory after a preview
closes. Leaving the world releases its lease even after a write failure.

Preview starts on a stored terrain layer. In the Nether it prefers a saved
underground layer near the last position. Use the layer button to cycle through
layers in the selected dimension. The cache manager opens from title Options
and offers its own gamepad focus and Back actions.

## New in 0.7.7

The offline map shows biome pictograms and Nether coordinates under the cursor.
It also restores nearby portal markers from saved detailed terrain. Use
**Move view to…** to enter X and Z in the selected dimension. Right-click the
map to create a waypoint, or right-click its marker to edit or delete it.
Offline waypoint changes apply to the selected world or server and persist
separately from the terrain cache.

The in-game world map's waypoint menu includes **Teleport to waypoint** when
allowed. It uses the waypoint's saved dimension, exact Y and the center of
its X/Z block, even if the click lands over a neighbouring block. Custom
buttons and context actions now have drawn icons.

## New in 0.7.6

The offline preview and the in-game world map share the map renderer, eased
camera and paged terrain pipeline. The preview streams saved detail and LOD
read-only, with cached coordinates, biome labels and saved waypoints. Both maps
zoom out to 512 blocks per GUI pixel. If the player is outside the visible map
area, a small arrow points toward their position. The offline marker is grey
and uses the saved heading when available.

## New in 0.7.5

Open the **Map caches** manager. Select a cache and choose **View**
to pan and zoom its saved surface and distant terrain, with tabs for saved
dimensions. A grey marker shows the player's last recorded position, including
the coordinates and dimension. Older caches get a marker after playing that
world with this version.

Choose **Delete** and confirm to remove the selected terrain cache. The current
world's cache and files in use are protected. Worlds and waypoints are stored
separately. Both actions are available in the existing in-world cache manager
for other caches.

## New in 0.7.4

Begins a feature-preserving migration to public SDK interfaces: key handling,
client language, disconnect/resource-reload notifications and waypoint background
blur now use public hooks and services. Four native injections were removed
(13 remain). Existing maps, LOD, caches, waypoints and HUD behaviour are retained.

This is **not yet an API-only mod**: remaining native adapters still require
Nightly **2026-11-20 · `0a875da`**. Removing the revision pin would misrepresent
compatibility. [SDK-MIGRATION.md](SDK-MIGRATION.md) records the implemented
boundary, remaining frontend work and concrete upstream API requirements for
removing it without losing features.

## New in 0.7.3

Targets the signed SDK for Nightly **2026-11-20 · `0a875da`** with launcher
**0.2.88**. This replaces the 19 November build requirement and preserves the
cache-manager, localization, HUD-layer and effect-icon fixes from 0.7.2.

## New in 0.7.2

3D waypoint markers draw below the minimap. The top-right minimap stays fixed
when potion effects appear or disappear; effect icons sit below the map and its
coordinate lines. Other corner panels stack below both.

The cache manager supports smooth mouse wheels and touchpads, a draggable
scrollbar that stays visible and preserves the grab point, previous/next page
buttons, arrow keys, Page Up/Down and Home/End.
Its range counter shows where you are in the complete list, including local
worlds, servers and legacy files. Rows identify local worlds and servers in the
game language. Waypoint and chunk-information lists also retain fractional wheel
movements instead of losing them.

Cache operations, compatibility/read/write errors and memory/distance units
follow English, Russian, French, Spanish or German, including the supported
regional variants. Worker diagnostics are translated when displayed while their
stable internal identities remain available for format detection.

## New in 0.7.0

Version 0.7.0 adds a basic **Map caches** manager, opened from the world map
or the mod's settings while in a world. It lists cache files with their saved
world/server identity, display name, available local icon, size and compatibility
status. Names and icons are read from the local save and saved server list; a
missing icon or removed list entry uses a fallback. Select a file to rebuild its
derived map images without clearing canonical terrain. Refresh updates the list.
Compression and conversion of unsupported container formats remain unavailable.

An **Update cache…** prompt appears when a cache uses an older image revision.
The offer survives ordinary saves/restarts until rebuilding is confirmed. Unknown
newer formats remain untouched and require a compatible mod version; an old
canonical format without a converter cannot be reset or silently converted.
Catalog discovery reads only two headers per file on a separate worker; only
visible icons are copied into GUI pictures. The catalog is loaded on request,
not when joining a world, so discovery does not compete with initial map loading.

LOD colour fixes use a fixed world-space biome blend radius and the same water
opacity policy as ordinary chunks. Mangrove water retains its biome tint at far
zoom. Where thin snow/weather layers are absent from LOD, cold exposed natural
surfaces and canopies receive approximate snow cover, and exposed cold water an
ice colour, using the biome's precipitation, temperature and elevation. Explicit
snow, powder snow, packed/blue ice and artificial blocks retain supplied colours;
ordinary detailed terrain always has priority. Water above an unknown seabed
remains visible. Older LOD colours are updated once fresh Horizon samples arrive;
old coverage remains a fallback until those cells have new data. Historical
terrain unavailable from Horizon cannot be reconstructed by changing the cache.

Waypoint initials can distinguish matching first letters: the default adds the
second letter when the colours are similar; a setting can apply it regardless
of colour or keep one letter. The same abbreviations appear on both maps, in
the waypoint list and in 3D. Colours are considered similar within a fixed RGB
distance of 48; world/dimension and skull icons are kept separate. Initials are
recomputed when points or this setting change, rather than for every marker draw.

The full changes since 0.6.0 are listed in [CHANGELOG.md](CHANGELOG.md).

## Screenshots

### World map

![Full-screen world map with dimension tabs and coordinates](assets/screenshots/world-map.png)

### Long-distance map (1024-chunk LOD distance)

![World map at 1024-chunk LOD distance](assets/screenshots/world-map-long-distance.png)

### Whole-map overview

![Whole-map overview with terrain and biome colours](assets/screenshots/world-map-overview.png)

### Nether and portal linking

![Nether map with a linked portal menu](assets/screenshots/nether-portal.png)

### The End

![The End dimension map](assets/screenshots/end.png)

### Creating a waypoint

![Waypoint name and colour picker](assets/screenshots/create-waypoint.png)

### Waypoint on the map

![Waypoint marker and tooltip on the world map](assets/screenshots/waypoint-on-map.png)

> Horizon's mod browser shows images from the registry, not from this README.
> `registry/` holds the exact icon, screenshots and entry fragment for
> `horizon-mods`; see `registry/README.md`.

## Install

Requires Horizon Nightly **2026-11-22 · `f1bb66f`**, Minecraft **26.3** and a
launcher with the signed-SDK native route (**0.2.103** recommended).

Build the current `.hmod` source package:

```bash
python3 tools/package.py
```

Import `target/minimap_worldmap_waypoints_reworked-0.7.18.hmod` in the launcher,
enable it for the chosen instance and build that instance's native mods. The
launcher obtains the matching signed SDK and compiles the mod and its function
copies; it does not rebuild Horizon. A `.hnmod` cannot be converted by renaming
its extension. The original data directory, world identities, waypoints and
terrain cache remain in use.

Alternatively, on Linux/macOS or Windows Git Bash:

```bash
./install-horizon.sh --horizon-dir /path/to/instance
./install-horizon.sh --build --instance NAME --launcher /path/to/horizon-launcher
```

The installer atomically installs this mod's `.hmod`, preserves other mods and
bindings, and enables only this mod. It retains a recognized old `.hnmod` as a
`.hnmod.legacy` backup outside the launcher's mod filter. `--instance` uses the
name or ID from `horizon-launcher --json instance list`.

## Release signatures

Release **0.7.0** includes minisign and OpenPGP signatures, signed checksums and
the public verification keys. It uses the same signing keys as earlier releases;
see [SIGNING.md](SIGNING.md). Legacy 0.6.1 artifacts remain available unchanged.

## Language

The interface follows the game language: Russian (`ru_*`), French (`fr_*`),
Spanish (`es_*`) and German (`de_*`) use their respective translations, including regional variants.
All English variants (`en_*`, including Canadian, British, US and Australian
English) share the English translation. Other languages fall back to English. Change the game
language in its language settings. Saved waypoint names are preserved as entered.

## Controls

- The world map fills the viewport. Dimension buttons and cursor information
  float over the terrain on contrasting backgrounds; there is no title bar or
  player-coordinate header. The Nether coordinate line converts the point under
  the mouse from the selected map dimension (Overworld ÷8; Nether unchanged).
  Unsupported dimension conversions are shown as unavailable.
- Right-click a point to outline its 16×16 chunk and 32×32-chunk region. Choose
  **Chunk and region information** to inspect the bounds, height layer, cached
  data source and LOD quality level. LOD data is flagged in yellow, including
  mixed detailed/LOD region coverage. A LOD footprint is counted as a footprint,
  rather than invented detailed chunks. Visit dates are not recorded yet.
- Dimension tabs use 16×16 icons. The Overworld uses the grass block item model,
  the Nether uses the portal texture, and the End uses the portal frame texture.
  Each of the 67 vanilla
  biomes has its own original 16×16 pixel icon, including sulfur caves and the void;
  hover over a waypoint's biome icon for its localized name.
  Each waypoint's biome sample is saved with it in `settings.ini`, so it
  survives chunk unloads, dimension changes and reconnecting. Unavailable or
  unrecognized biome data uses a question mark; no terrain is requested from
  the server to fill it in.
  Detailed terrain retains the sampled biome of each column, independently of
  the game's loaded chunks. The biome is sampled at the visible surface
  (including the top of water), while relief continues to follow the seabed.
  Terrain biome samples are also retained in the world's persistent map container.
- The waypoint manager has a translucent background with menu blur disabled.
- **Overworld coordinates** and **Nether coordinates** independently toggle the
  coordinate lines below the minimap (both default on). In the Nether its own
  coordinates are always shown, even when switched off. X/Z convert by ×8/÷8
  from the player’s actual dimension before rounding down; Y stays unchanged.
  These lines are hidden in the End and custom dimensions, which have no such
  portal mapping. The standalone dimension label below the minimap is removed.
- **N** opens the waypoint manager; **M** opens the world map. **Escape** closes
  the open screen (a name prompt cancels first).
- Rebind **Open world map** and **Waypoints** under **Options → Mods →
  this mod → Settings**. The bindings use Horizon's key assignment and
  persistence, including mouse keys and unbinding; they do not poll a hard-coded
  key.
- Conflicting native assignments are highlighted with the same brackets/style as
  Horizon's other duplicate bindings. Hover shows the conflicting actions,
  including built-in controls and other enabled native mods. Unbound and disabled
  native actions do not create warnings. Built-in binding tooltips also include
  native conflicts.
- While the full-screen map (or its waypoint name prompt) is open, the client
  skips preparing and drawing the 3D world and presents the map interface alone.
  Network traffic, game updates and terrain sampling continue; this does not
  pause the game. Closing the map restores world rendering on the next frame.
  Loading/resource-reload screens and screenshot sequences keep Horizon’s normal
  rendering path.
- Drag the world map with the left mouse button; scroll to zoom at the cursor.
  Panning, zooming, the minimap's follow and the player marker ease between
  frames instead of snapping to mouse steps or server ticks.
- The world map outlines the block under the pointer with a thin black border
  and a translucent white fill. Both maps also show a faint outline and tint
  over the chunk under the cursor. The footer puts the pointed-at coordinates and
  the converted Nether coordinates on one line, with the localised biome on the
  line below. Over water or lava, Y is the liquid surface and the bottom Y of
  the column is shown in parentheses, both there and in the point menu.
- Right-click the world map for a menu at the pointed-at block: **Copy
  coordinates**, **Create waypoint** (the name prompt opens next), **Create
  temporary waypoint** (kept only until the game closes, never saved) and, when the
  client knows the player may run `/tp`, **Teleport here**. The teleport
  entry is hidden without game-master permission (vanilla level 2 or higher).
  Teleporting to another selected dimension uses `/execute in … run tp`.
- The menu also shows **Delete waypoint** when the point is a waypoint. The
  waypoint manager (**N**) lists, edits and deletes waypoints; creation from
  there uses the player's position. **Edit** changes both the name and marker
  colour. Each row shows the first letter in the waypoint's colour, the biome
  beside the name, and the dimension icon beside the dimension text. Death
  waypoints show a skull instead of the letter. Select a waypoint and choose
  **Show on map** to open its dimension and center the map on it without
  teleporting.
- Waypoints are saved with the preferences (newest 64 per world/server). In the
  3D world they appear below the minimap and corner panels as coloured first-letter markers (or a
  skull for deaths), through walls and only in their own dimension. The marker
  label is configurable: **3D marker** chooses *letter + distance* (default),
  *letter only*, or *name + distance*. **3D labels only on hover** (default on)
  shows that label only while the crosshair is on the marker; turn it off to
  always show it. **Show waypoints in the 3D world** turns
  the whole overlay off, leaving markers only on the maps. Each waypoint can
  also hide its own 3D marker — toggle the `3D` button on its row in the
  waypoint manager or the *Show/Hide in 3D world* entry in the world map's
  right-click menu. On both maps a waypoint's full name appears when hovering
  over its marker.
- **Death waypoints** are placed automatically where the player dies: a black
  marker with a skull, named `Death`, `Death 2`, `Death 3` and so on. Two
  settings control them: **Death waypoints** (create on death, default on) and
  **Remove death waypoints when reached** (default on). Approaching a death
  waypoint within four blocks removes it; the proximity check uses all three
  coordinates and only the player's current dimension. Both options can be
  switched off independently in the mod's settings.
- Nether portals, End portals and End gateways are marked on the map; clicking
  one opens its destination. Nether destinations prefer the nearest known portal
  within the vanilla search radius, otherwise the ×8/÷8 conversion; End portals
  show the End platform and gateways the outer islands.
- World borders are drawn on both the Overworld and Nether maps; the Nether
  border shows the same physical area (÷8). On the player's current dimension,
  the actual far-terrain/LOD render distance and the chunk render distance are
  drawn in the same style. The chunk border follows the full outer chunk edges,
  not a smaller circle. Hover a border to see its label.
- The world map's **Player / Overworld / Nether / End** tabs select its dimension.
- **Minimap dimension** in the mod's settings selects the minimap's dimension
  independently. **Player** follows the player's current dimension on either map.
- The player marker follows the player's viewing direction on both maps. It
  points upward when the minimap rotates with the player.
  The player marker is drawn in every selected dimension. Nether and Overworld
  positions convert by ×8/÷8, the End and Overworld share one scale, and the
  marker is dimmed while the player stands in another dimension. The World Map
  opens on that converted position and keeps its place when its tab changes.
- Selecting a dimension never teleports the player. An uncached area displays
  **No data**, without substituting the current dimension's terrain.

## Current map implementation

Both views use one background sampler and a persistent repository. One
`cache/<kind>-<readable-name>-<identity-hash>.mwwr` file holds all dimensions and sampled height layers
of a single-player save or server address. The directory is inside Horizon's
mod data folder: `horizon-mods/.horizon-mod-data/minimap_worldmap_waypoints_reworked/`
under the game directory. The exact world identity is checked inside the file;
save and server identities remain separate. Rejoining or restarting the game
restores map data from this file. Server wipes require manual cache clearing;
no automatic server epochs are created. Close the game before manually deleting
its cache file.

Terrain changes are committed in batches at a five-second interval and on
world/dimension changes and normal shutdown. Sampling and disk operations run on
the map worker. A physical dimension change commits pending data before clearing
old terrain, biome snapshots, portal snapshots and the worker's display atlas.
Previously visited dimensions are loaded again when selected on the map.

**Map RAM** in the mod settings is a draggable slider from 16 to 512 MiB,
defaulting to 64 MiB. It budgets retained terrain, the LRU read cache and pending
record bytes; active display/coverage snapshots, queued game snapshots, disk-index
metadata and GPU textures are additional memory. It is not a cap on the whole
game process. Off-screen tiles are evicted and reloaded on demand; large views
stream persistent world-space overview tiles rather than loading the entire explored world.
A write failure pauses sampling and retains accepted unsaved records instead of
evicting them. The map and mod settings expose the error. A busy container is
left untouched and uses a bounded temporary RAM map, with a visible warning.

The initial format uses CRC32C, two recoverable roots, checked index pages and
in-file free-space reuse. It currently stores raw records (codec 0); Zstd,
transactional deletion, compaction and cache deletion controls remain future work.
See [CONTAINER.md](CONTAINER.md) for the format and its current limits.

The map also reads Horizon’s existing CPU LOD columns through an injected adapter.
It neither requests extra terrain nor drives LOD generation. LOD is stored as
16×16-sample footprints with their original extent and stride, only for the surface
layer. It does not substitute surface terrain for caves or Nether underground
layers. Detailed cached chunks always win, including known void; newer LOD never
overwrites them. Unchanged CPU snapshots are ignored. A changed snapshot can
fill gaps or update observed colours, and absent cells retain their coverage. Up to four
LOD jobs can be in flight at once. Ordinary chunk snapshots are submitted before
LOD. Available LOD slots are filled every 50 ms, prioritizing visible coarse
coverage. Snapshot identity is tracked independently of RAM coverage so
evicted tiles cannot repeatedly starve distant LOD. The disk repository retains off-screen terrain; RAM retention is budgeted by the Map RAM slider.
Work queues and snapshot submission rates remain bounded. Approximate surface
Y and biome names are retained with LOD samples, independently of Horizon’s
current camera/frustum; approximate heights are marked with `≈`.

The sampler uses ordinary client-loaded chunks. Underground and Nether views
sample below the player's head. The palette averages the resolved surface
texture with alpha weighting and applies the model's tint. The visible,
loaded surface uses SDK tint reads at the sampled block positions. Caves and
LOD continue to use the available biome samples with the configured blend
radius. Missing texture resources use the
fallback map palette. The surface palette follows resource-pack reloads.
Translucent columns are composited instead
of stopping at their top block: water (including bubble columns) and the
glass-family blocks (glass, stained glass and panes, ice, copper grates,
honey/slime blocks, tinted glass) keep their map tint as a semi-transparent
overlay over the first opaque block. Water thickens with depth, so shallow water
keeps most of the seabed colour while deep water darkens it in steps; the relief
shading also follows the seabed under the water. Clear glass and panes use a
neutral tint, while stained panes use their dye colour. Scaffolding and cobwebs
are translucent too. Kelp and seagrass tint the water in detailed terrain,
with a weaker tint farther below the surface.

Grass-like ground cover is left out so it does not carpet every pixel: short and
tall grass, ferns, bushes, dead bushes, dry grass and fallen leaf litter are
skipped and the terrain below them is shown. Flowers, crops, saplings,
mushrooms, vines and other plants use colours close to their petals, fruit and
stems. Render-invisible blocks such as barriers, light
blocks and moving pistons leave no map pixel. Nether portals, End portals and End
gateways are recorded as map features and get their own markers.

Unknown dimensions are not fetched from the server. Visit
history, manual Y selection and rectangle shape remain
future stages in [PLAN.md](PLAN.md).

The displayed camera is eased: drag and zoom targets are approached over a few
frames, zoom keeps the world point under the cursor fixed, and markers interpolate
player positions. Both maps draw world-space tiles through Horizon's portable
HUD renderer. The worker prefetches the camera's destination and zoom level.
Ready coarse coverage remains visible until the required finer tiles are ready;
ready pages also survive terrain-payload eviction. Camera movement changes
geometry immediately, without waiting for sampling or disk reads. Pointer
coordinates and overlays use the same displayed camera.

Derived 16×16 overview tiles are reduced from known terrain and persisted in the
same `.mwwr` container. They distinguish unknown samples from known transparent
void. Original detailed terrain keeps one texel per block when zoomed in, and
canonical Horizon LOD samples keep their original extent and resolution. Wide
views select reduced tiles rather than rasterizing a screen image. Existing
caches build the visual hierarchy in bounded background steps on first use;
subsequent opens read ready visual tiles. Pending rebuilds resume after restart.
No cache clearing is required.

The worker retains stable visual slots and independent 1024×64 GUI texture pages;
unchanged pages keep their textures. A spatial index selects keys by region and
resolution. Sampling, storage and dirty-tile shading use separate bounded worker
stages, and hover metadata is loaded asynchronously. Atlas assembly performs no
disk reads. Both maps use nearest texture sampling and transparent unknown
terrain. The minimap rotates the tile geometry and clips it to its configured
shape. Derived visuals use an additional 32–64 MiB cache target, with bounded
pins for requested coverage; at most 32,768 visual tiles are admitted. Images,
CPU/GPU pages, metadata and overlapping publication generations are additional
to the terrain RAM budget. Slow storage or unavailable game terrain can still
delay new detail; live-game frame latency has not been measured. See
[PERFORMANCE.md](PERFORMANCE.md) for budgets, measurements and remaining work.

Waypoints are stored in the same `settings.ini`, keyed by Horizon's stable world
identity, dimension and X/Z. Single-player saves use the save folder (not the
shown name); servers use the public joined address provided by `NativeWorldId`.
Save and server identities have separate namespaces. Rejoining the same identity
restores its points. Unknown identities cannot create or display points. A server
address alias or a renamed save folder is a different identity; friend invites
have Horizon's public invite identity, which can change between sharings.

Migration deliberately deletes old `waypoint=` records without a world identity,
as requested by the author; it never guesses a destination world. Valid scoped
`waypoint_v2=` records survive with the default marker colour and are rewritten
as `waypoint_v5=` with their colour, a letter icon, an empty biome and 3D
visibility on;
`waypoint_v3=` and `waypoint_v4=` records upgrade the same way on the next save.
Preferences also
survive. The migration is persisted even without joining a world or editing
settings. Each world keeps its newest 64
points; at 4,096 total points new worlds/points are refused rather than evicting
another world's records. Portal
destinations are computed on the client: a Nether portal prefers the nearest
already-sampled portal in the target dimension (128 blocks), otherwise the
vanilla ×8/÷8 coordinates are shown; an End portal shows the End platform
(100, 49, 0) and an End gateway is labelled as the outer islands without a
precise point. The world border is the border the client currently knows; the
Nether map draws the same physical area (÷8).

Minimap options: four corners, square/round, 64–256 GUI-pixel sizes, 0.1–4 blocks
per map pixel, and player rotation. Size follows the client's GUI scale and is
limited to the available viewport. Another provider's active native minimap slot
is respected. The world map and minimap are not drawn simultaneously.

**Direction letters** draw the eight compass points (N, NE, E, SE, S, SW, W, NW,
localized per language) at the inner edge of both maps, rotating with the
minimap so the north marker always points at true north. **Direction style**
switches them to the game's axis names (`Z-`, `X+Z-`, `X+`, `X+Z+`, `Z+`,
`X-Z+`, `X-`, `X-Z-`). Both settings are off/compass by default.

Preferences and waypoints load/save asynchronously in `settings.ini` under the
mod data folder provided by Horizon. Normal exit flushes accepted changes. The running mod writes its settings file, its short-lived settings replacement
file, and one persistent map container per world/server. Containers never use
external journals, lock files or temporary copies. Waypoints remain in the
settings file (bounded to 64 per world/server and 4,096 total). No network
requests are made by the mod.

Both map views use independent GUI picture pages through Horizon’s portable HUD
renderer. The legacy small-image path still uses the shared native RGBA slot.

## Compatibility

- Minecraft Java Edition **26.3**.
- Signed Horizon SDK / Nightly **2026-11-22**, commit
  `f1bb66f353cf67f2aa4665293fc75c8d91186fc7`.
- SDK Rust **1.99.1**, package format **6**; Horizon Mixins
  `e59da9094f0c2fdda6c627fe9eff22dec6a906f0`, plan schema **6**.

The pins and source hashes are in [compatibility.json](compatibility.json).
The signed SDK is already the build route: the launcher compiles the mod and
Mixins function copies against the prebuilt game. It does not rebuild Horizon.
This mod uses `[native.module]` and `[native.mixin]` to access loaded chunk/LOD
snapshots and the full-screen map render path. Horizon therefore requires an
exact game commit; API surface compatibility (`uses.json` / `fits`) cannot make
these internal adapters portable across builds. Other game revisions require a
validated port, even when the public API changes only additively. See Horizon's
[SDK compatibility rules](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/docs/modding/src/how-to/native-mods/14-checking-a-mod-against-a-build.md).

The shared runtime and game adapters use portable APIs; the registration path decoder is gated for Unix and
Windows, preserving non-Unicode paths. Linux was exercised with the installed
Nightly; macOS/Windows execution and combinations with other mods remain
unverified. See [VALIDATION.md](VALIDATION.md).

## Build and validate

Use Rust **1.99.1**, Python **3.12+**, the current `cargo-horizon-mod` and Horizon
launcher. The package tool can be built from the pinned Horizon commit in a
separate checkout; do not edit the original game or Mixins checkout. Set
`HORIZON_MOD_TOOL` and `HORIZON_LAUNCHER` to current executables if they are not
on PATH. Local tools also detect the ignored executables used during development.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --locked --offline
python3 tools/test_template.py
python3 tools/horizon.py check --horizon /path/to/read-only/horizon
python3 tools/test_stage.py --horizon /path/to/read-only/horizon
python3 tools/horizon.py test --horizon /path/to/read-only/horizon
python3 tools/package.py
```

`--horizon` is an optional read-only audit of an existing checkout. Native builds
use the signed SDK's committed pinned export, generated function mirrors and
Mixins plan/apply. Build state and the disposable **SDK migration** instance stay
inside ignored `target/`. The tools reuse installed Nightly files through hard
links when available; `--installed-version-dir` supports another installation.
Original worlds and prepared resources are not build destinations.

`runtime.rs` is shared by the standalone library and the SDK mod crate. Four
separate test payloads retain private-scope access in both. `test_template.py`
checks deterministic flat packaging, exact source payloads, localized SDK labels
and an isolated installer/legacy-backup fixture. The native check builds the
actual installed `.hmod`; `test_stage.py` audits its real Mixins output. The SDK
crate tests run against the fetched API source without rebuilding the game.
Archived private-renderer fixtures are documented in `tests/legacy_adapter/` and
are not counted as modern SDK passes. Live GUI checks use the disposable instance
and `examples/sdk_fixture.rs`, not a player's worlds.

After a successful SDK build in `target/modern-launcher-data`, the validation
tool asks Horizon Launcher to remove unused native game builds. The launcher
applies its instance and runtime protections.

To regenerate the SDK label catalog, run `cargo run --example export_settings`
and export its language/key/value rows to `native/assets/<id>/lang/`. The
[validation workflow](.github/workflows/validate.yml) builds the pinned package
tool, compiles the mod against the pinned SDK, runs both runtime test suites and
uploads the source package. The launcher build and `test_stage.py` need a game
prepared from a licensed Minecraft account, so they only run locally.

### Weekly Nightly check

The [`horizon-nightly` workflow](.github/workflows/horizon-nightly.yml) runs
[`tools/horizon-nightly.mjs`](tools/horizon-nightly.mjs) every Monday against
Horizon's current Nightly. It packs the mod with `tools/package.py`, checks that
the package fits the Nightly (`cargo horizon-mod fits`, with the reviewed
`native/uses.json`) and that `native/registry.Cargo.lock` agrees with the game's
lock for the crates the mod reaches itself (`png`, `flate2` and what they pull in). When the
lock no longer agrees, it opens a pull request with the lock resolved against the
game's versions, in the same registry-lock form. As set in
[`horizon-nightly.json`](horizon-nightly.json), it doesn't move the pin,
`compatibility.json` or the version: a port to a new build still goes through the
validation above. When the API the mod uses changed, the run fails and its
summary lists what changed. Locally: `node tools/horizon-nightly.mjs status`
(Node 18+, Python 3.12+, `cargo` and `cargo-horizon-mod` on `PATH`).

## License and attribution

[GPL-3.0-only](LICENSE). The MIT-licensed Horizon native mod template and its
Veinminer-derived build tooling are credited in [NOTICE](NOTICE), with their
original permissions preserved in [LICENSE-MIT](LICENSE-MIT).
[Permission for Horizon registry review](NOTICE-REVIEW-PERMISSION.md) accompanies
the distributed sources. This project is not affiliated with Mojang or Microsoft.
