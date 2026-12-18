# Horizon SDK gaps for persistent client maps

> **0.7.19 update:** The mod now runs **100% on the official Horizon `api = "0.2"` SDK**
> (`7ec3f5b46c2cd06bff377e8080bffef3e7edff19`, zero `[[native.module]]`, zero `[[native.mixin]]`)
> and packs `uses.json` so it is **portable** across Nightly updates. The items below remain
> useful upstream enhancements to lift the remaining pure-SDK trade-offs (`WorldOnly` dynamic
> textures on the title screen, title-screen gamepad focus, HUD corner reservation, direct `.mca`
> reads, and GUI-permission command dispatch).

**For Horizon SDK maintainers.** This report is based on the signed SDK for
Horizon 26.3 Nightly 2026-11-22, revision
`f1bb66f353cf67f2aa4665293fc75c8d91186fc7`, and Minimap, Worldmap and
waypoints reworked 0.7.18.

The mod renders a live minimap and world map, saves sampled terrain for offline
inspection, and retains waypoints across sessions. SDK hooks now handle
settings, cache catalog and offline preview overlays, most screen input,
resource-aware decorations, 3D waypoint drawing, and waypoint sharing in chat. The remaining source package has 12 function injections and four
engine modules. Every remaining engine dependency keeps the package tied to
the exact build. The goal is to publish a source package whose compatibility
can be evaluated against its declared SDK usage on subsequent Nightlies.
[SDK compatibility contract](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/docs/modding/src/reference/sdk/04-fit.md)

## Highest priority

| Request | Current constraint | Acceptance case |
| --- | --- | --- |
| Per-mod dynamic GUI textures | `mod_image` writes one shared atlas slot. Live and offline maps keep several independent terrain pages and update dirty areas. | Two mods can create RGBA pages, update subrectangles and draw by handle with source UVs. Releasing one mod's pages leaves the other's pages intact. Document byte limits, resource reload handling and handle lifetime. Provide clipping for a round minimap, including fractional GUI scale. |
| Bounded client chunk snapshots | Public live point reads include biomes and heightmaps. The sampler needs blocks, states, vertical bounds, biomes and light in a worker-safe snapshot, for both integrated and remote worlds. It uses the loaded client chunk, including for caves, water depth, vegetation and portal discovery. | A mod can subscribe to adoption, replacement, edits and removal, or resume a bounded revision query. It can pass a detached snapshot to a worker. Reading never requests or generates chunks. Missing data is distinct from known air, including after disconnect and dimension changes. |
| Bounded CPU LOD tile snapshots | `client_far_surface` returns the finest ready sample at a point. A persistent map needs the actual footprint and revision of each sampled tile, including when it is replaced or evicted. | Expose dimension, origin, extent, stride, revision and surface material, biome and ground/fluid heights and types. A mod can save existing footprints incrementally and prefer detailed chunks on overlap. Enumeration does not start or expand LOD generation. |

Offline local previews also need bounded, read-only access to saved chunks.
Expose the stable save identity, dimension, complete chunk snapshot and a
revision or availability result through a worker-safe reader. The mod can
then read existing terrain and reclaim equivalent mod-cache records without
using the native region reader and chunk decoder.

[Current image and texture API](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/client_render.rs) ·
[Current client surface API](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/client_view.rs)

## Screen and HUD behaviour

- **Owned screens in the main menu.** Let a mod open an owned screen from the
  title or Options and return to the originating screen. Route pointer events,
  focus navigation, synthetic controller clicks, wheel and Back through the
  same public screen contract. Test opening from Options, editing an offline
  waypoint, confirming or dismissing cache deletion, and
  returning with a controller. The gameplay-only `mod_screen_open` and the
  available title screen observers leave native code for ownership, focus,
  controller actions and return navigation.
- **GUI-only presentation for an owned screen.** Let a full-map screen skip
  3D scene preparation and drawing while GUI, networking, audio and ticks
  continue. Test background terrain arriving under the map and normal scene
  rendering resuming on close. The current public frame callback observes
  the frame and leaves presentation to the engine.
- **Stable HUD anchors and corner reservations.** Let a mod reserve the map
  rectangle including its coordinate footer before effect icons and other
  corner panels are laid out. Define ordering and interaction with F1, F3,
  GUI scaling and multiple mods. The public post callback for
  `minecraft:boss_overlay` is a workable waypoint anchor on the pinned
  build. An explicit anchor for world-projected overlays would make that
  ordering portable. Current corner placements cannot reflow already
  drawn effects.
- **Font parity across input and rendering.** Define whether host text
  measurements and `DrawContext` measurements use the same metrics and
  rounding. The map inspector uses host measurements in both layout paths
  because scrolling and drawing need identical wrapped row counts at each GUI
  scale.

[Public screen API](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/screens.rs) ·
[Current HUD callback](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/hooks/render_gui_post.rs)

## Smaller contracts needed for the last adapters

- **Stable client world identity.** Provide an opaque per-world key for
  friend invites that stays stable across reconnects and distinguishes two
  invites with the same display name. Publish it by the first usable world
  event. Provide guidance for migrating existing cache keys while keeping
  credentials private. A redacted display address cannot distinguish worlds.
- **Client chunk adoption in integrated worlds.** Fire the public adoption
  hook for the integrated client's adopted and replaced chunks, with the
  same semantics as remote and LAN client adoption. A server chunk event can
  occur before the local client adopts that data. Test chunk replacement at
  the same coordinate and a dimension switch with pending events.
- **Command dispatch as a GUI action.** Expose the same validation, permissions,
  signing/confirmation and feedback as a vanilla GUI command click. Test
  executing permitted waypoint teleport, rejecting unavailable commands and
  honouring server confirmation. The public `send_chat` uses the chat-entry
  route.
- **Options refresh and menu-locale notifications.** Let public setting
  actions refresh a visible Options page after a mod resets multiple fields.
  Expose the selected locale in the title screen and on changes so mods can
  localize dynamic text before a world is connected.
- **Bounded atlas sampling.** `sprite_pixels` already exposes the initial
  resource-pack atlas frame. A revisioned colour query or incremental texel
  read would avoid uncompressing the entire atlas for a small batch during
  loading. A future terrain snapshot should also carry per-position tint
  data for available blocks. The mod currently uses the winning texture
  resource and bounded live tint queries.

[Session contract](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/services.rs) ·
[Chunk adoption hook](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/hooks/client_chunk_load.rs) ·
[Network API](https://github.com/horizon-rust/horizon/blob/f1bb66f353cf67f2aa4665293fc75c8d91186fc7/crates/horizon-mod-vocab/src/host/network.rs)

## Remaining integration points in the mod

| Integration | Still needed for |
| --- | --- |
| Frame bridge and the chunk/LOD adapters | Incremental map sampling and delivery of worker snapshots |
| Map HUD, screen and pointer press | Dynamic terrain and thumbnail drawing, inspection of live columns, and map actions that need the existing permission checks |
| GUI-only render and the two effect-layout hooks | Avoiding world render under the full map and reserving room for the minimap |
| Four controller hooks | Title cache pointer, focus targets, Back and controller action routing |
| Packet hook | Integrated client chunk arrivals and death waypoints with legacy friend-world identity |

The [mod manifest](horizon-mod.toml) lists the concrete hooks and modules.
[Migration notes](SDK-MIGRATION.md) describe the working public call paths.

An end-to-end SDK fixture would exercise a live map and read-only offline
preview, edits and unloads on integrated and remote worlds, a resource reload
with a second texture-using mod, and controller navigation from the title
screen. Once the private adapters are gone, run the audited source package on
two signed builds and check both with the SDK's usage-based fit tooling.
