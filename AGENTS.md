# Working on Minimap, Worldmap and waypoints reworked

Read [README.md](README.md) and [compatibility.json](compatibility.json) before
editing. Use [SDK-MIGRATION.md](SDK-MIGRATION.md) for the public API boundary
and [VALIDATION.md](VALIDATION.md) for what has actually been tested. Check
`git status --short` and preserve unrelated work in the checkout.

## Project layout and build compatibility

- `mixins/minimap_worldmap_waypoints_reworked/runtime.rs` is shared by the
  standalone Cargo library and the native SDK crate. Put testable map, cache,
  and waypoint logic there. `client.rs` owns the GUI and connects terrain
  workers to the game. `native/lib.rs` owns public SDK hooks,
  `native/palette.rs` handles texture colours, and `native/compat.rs` bridges
  the remaining engine internals.
- This is a source-only native `.hmod`. `.hnmod` is the legacy format.
  `tools/package.py` assembles the current package. Keep the versions in
  `horizon-mod.toml`, both Cargo manifests, and their lockfiles in sync.
  `native/registry.Cargo.lock` holds the launcher's registry pins. Keep SDK
  dependencies on the launcher-owned API and validate any registry dependency
  changes through the actual launcher build.
- `compatibility.json` is the source of truth for the supported Nightly,
  toolchain, Mixins revision, and source hashes. The launcher requires an
  exact game revision while `native.module` or `native.mixin` uses game
  internals. Moving individual calls to the SDK does not lift that pin.
  For “made for this update only,” check the installed archive and the target
  revision before debugging Cargo. Validate a port against the target signed
  SDK before claiming support or changing the pin.
- Keep Horizon, horizon-mixins, and this mod in separate checkouts. Export
  committed pinned sources only to ignored `target/` trees. Apply engine AST
  changes through horizon-mixins plan/apply. Avoid string-based Rust source
  rewriting. Preserve the original checkouts,
  player resources, and saves. Exclude binaries, exported sources, and
  Minecraft assets from source commits. Keep Linux, macOS, and Windows paths
  portable. Gate unavoidable platform-specific code and provide a fallback.

## Public SDK first

- Preserve existing features during migration. Check the signed SDK's actual
  APIs and hook access rules before replacing an adapter. Pass owned values or
  immutable snapshots to workers. Keep hosts and borrowed engine objects in
  their callbacks. Document an API gap in `SDK-MIGRATION.md` when equivalent
  public behaviour is missing.
- Check world identity and lifecycle when moving hooks. Keep existing local
  save and server keys so caches and waypoints reopen. Friend-invite display
  names are redacted and unsuitable as persistent keys. Keep clipboard writes
  inside user input. Keep verified GUI command semantics for teleportation,
  including Horizon's permission checks and confirmation.
- Check whether an API fits the actual job. The single shared `mod_image`
  slot cannot serve the independent map pages. Title-menu screen ownership,
  worker-safe terrain and LOD snapshots, and HUD ordering have separate
  requirements.

## Map rendering, colour, and performance

- Keep the `M` map and the offline preview on the same camera, terrain pages,
  and renderer (`draw_map_scene`). Apply rendering fixes to both. Keep drawing
  and hit testing on the same transforms and layout, including fractional GUI
  scales, negative coordinates, and wide zoom. Preserve the player arrow,
  grey last-position marker, biome and portal icons, LOD hover label, and
  chunk/region inspection.
- When diagnosing colours, distinguish the winning texture PNG, the model's
  positional tint, the map's relief shading, and the final lit game pixel.
  Resolve the face through `block_sprites`, read its PNG through
  `resource(ClientResources, …)` so pack priority is respected, and use
  `block_tint_color` for available live positions. The SDK does not supply
  the final rendered colour per world position or the stitched atlas texels.
  A screenshot depends on camera and visibility. LOD and cave layers can need
  approximations. Keep flat surfaces at the material colour and avoid adding
  brightness in relief shading.
- On a pack or palette change, invalidate affected derived images and
  resample available terrain. Preserve canonical coverage. Offline caches
  store sampled colours and cannot recover a new block tint on their own.
  Missing samples must preserve existing coverage. Detailed terrain,
  including known void, takes priority over LOD.
- Treat slow terrain appearance and low FPS as different symptoms. Measure
  time to the first visible terrain and during pan or zoom in both live and
  offline views. Prioritize visible reads and publish ready tiles while
  neighbours are pending. Keep disk reads and terrain sampling off the render
  thread, and bound client-thread SDK work, queues, and uploads. A synthetic
  worker benchmark does not establish GUI responsiveness or FPS.

## Cache and GUI invariants

- Share a stable namespace lock across cache open/create, migration, and
  deletion. An inode lease alone allows another client to open the file
  before unlink and later write to a detached inode. Bind delete confirmation
  to both the selected directory and file identity. Test the interleaving and
  directory/file replacement. Keep delete separate from player worlds and
  waypoint data.
- A busy writer acquisition stays pending and retries after a preview closes.
  Preserve RAM samples collected during the wait. Disconnect releases a
  paused writer's lease and keeps its write error available. Preview terrain
  through read-only leases and use the actual saved dimension/layer, including
  Nether `Below` records. Test local saves, mixed cache lists that overflow
  the viewport, and repeated open/Back navigation.
- A right-click on a waypoint operates on that marker. Edit, delete, and
  teleport resolve its stored identity and dimension. Teleport uses its
  stored Y and X/Z block centre. Offline preview supports map inspection,
  waypoint editing, and moving the view to coordinates.
- Use the game's resource-pack-aware vanilla button sprites for normal,
  highlighted, selected, and disabled controls. Preserve the colour action
  icons. Localize labels, tooltips, notices, and diagnostics in English,
  Russian, French, Spanish, and German. Regenerate SDK labels when registration
  or setting labels change. Retain the original diagnostic identity for logs
  and error handling.

## Validation and delivery

- For code changes run `cargo fmt --all -- --check`,
  `cargo clippy --workspace --all-targets --locked --offline -- -D warnings`,
  `cargo test --workspace --locked --offline`, and
  `python3 tools/test_template.py`. Check changed Rust payloads outside the
  standalone workspace with `rustfmt --edition 2024 --check --config skip_children=true`.
  For native payload, bundle, or compatibility
  changes also run `python3 tools/horizon.py check`,
  `python3 tools/horizon.py test`, and `python3 tools/test_stage.py` against the
  signed pin. These validate the installed archive, actual AST plan, and
  SDK crate. `--horizon` is an optional read-only checkout audit.
- For GUI, rendering, colour, or chunk-loading changes, run an autonomous live
  check in the staged client via `horizon-ctl` whenever `horizon-client` and
  prepared resources are available locally:
  - Run `python3 tools/horizon.py check --shared-launcher` to build the
    native client directly inside `~/.local/share/horizon-launcher` (sharing
    Horizon's existing `native/prebuilt-build` and `cargo` caches without
    duplicating ~2.2 GiB into `target/sdk-launcher`) while keeping the test
    instance isolated under `target/sdk-game/instances/sdk-migration` (never
    modify real saves or caches in `~/.local/share/horizon/`). Use
    `python3 tools/horizon.py check` without `--shared-launcher` only when a
    fully isolated launcher home is specifically needed.
  - Resolve `--resources` from the folder containing `horizon-resources.json`
    under `~/.local/share/horizon-launcher/`, and always pass a space-free
    socket path such as `--socket /tmp/mwwr-ctl.sock` (the repo path has
    spaces).
  - Chain `horizon-ctl launch --game <bin> --world <name> --creative --wait
    --game-dir <isolated> --resources <res> --width 1280 --height 720`,
    scripted inputs (`command`, `key <name> tap`, `click-at`, `scroll-at`,
    `screenshot`), and `quit` in a single shell invocation so the game process
    is not terminated between tool calls.
  - To verify wide-area `.mca` loading and absence of circular cutoff, generate
    a multi-region area (MC 26.x stores region files under
    `saves/<world>/dimensions/minecraft/overworld/region/`), restart fresh with
    a smaller `--render-distance` (e.g. `10`), open the World Map without
    dragging, zoom out (`0.5x`, `0.25x`, `0.12x`), wait for background
    decoding, and inspect screenshots of all four corners.
  - For Settings, marker, entity, or colour changes, script clicks against the
    computed GUI layout, capture Settings, World Map, and Minimap HUD
    screenshots, and inspect every PNG visually before claiming the fix works.
    Pair each live-verified bug fix with a deterministic Rust regression test.
  - When changing the title cache manager, also test direct entry and Options
    entry with both mouse and controller, including confirmation and Back
    (synthetic controller clicks can bypass mouse hooks). Use
    `examples/sdk_fixture.rs` for disposable cache fixtures. If isolation lacks
    a licensed login or GPU/display, record the blocker and skipped checks.
  - After live testing and staging audits pass, remove temporary directories
    (`target/sdk-launcher`, `target/native-project`, `target/sdk-game`,
    `/tmp/mwwr-*`) to reclaim disk space while keeping the tested `target/*.hmod`.
- Record the actual Nightly, test results, native audit, and unverified
  runtime behaviour in `VALIDATION.md` when delivering a build. Build and
  audit the exact `.hmod` being delivered. Report its checksum for registry
  updates. In `horizon-rust/horizon-mods` PRs, never add `key` or `signature`
  fields to `mods/minimap_worldmap_waypoints_reworked.toml` (this mod ID has an
  archived unsigned entry and registry checks require preserving that state).
  For requested PR updates, use configured remotes and access (prefer
  `gh api -X PATCH repos/<owner>/<repo>/pulls/<n>` if `gh pr edit` fails on
  deprecated GraphQL fields). If unavailable, report the blocker and leave the
  tested package ready without requesting repository access.
