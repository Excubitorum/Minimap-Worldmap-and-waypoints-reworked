# Validation

## Unreleased — Cache-lock tests on Windows

Windows 11, SDK Rust `1.99.1`, pinned to `nightly-2026-12-28-a397cae`. Only tests change.

- `cargo test --workspace`: 166 runtime tests passed, 0 failed, 3 ignored; SDK crate `cargo test --lib`: 197 passed, 0 failed, 3 ignored. Before, `catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds` and `manager_rebuild_refuses_busy_missing_and_mismatched_files` failed on Windows with os error 33.
- `tools/test_template.py` stopped at its package check because `cargo-horizon-mod` is not installed here. `rustfmt` and `clippy` were not run: the launcher's toolchain does not include them.
- Not run: the changed tests on Linux and macOS, `tools/horizon.py check` and `test`, and `tools/test_stage.py`.

## Unreleased — no bare ring around explored land (MC 26.4)

Windows 11, SDK Rust `1.99.1`. Tests and audit against the pinned Nightly
`nightly-2026-12-28-a397cae`; live test on `nightly-2026-12-29-fbf1ec3`
(both Minecraft `26.4.1`).

Cause: a 26.4.1 save (DataVersion 5141) names a chunk's generation status
`status`, a 26.3 save (5023) named it `Status`. Around explored land the game
saves one ring of `minecraft:features` chunks and, outside of it, one ring of
`minecraft:terrain` chunks, which have no trees or snow yet. The map took that
outer ring for finished land.

- `cargo fmt --all -- --check`, `rustfmt --edition 2024 --check --config skip_children=true native/*.rs`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — 162 passed, 4 failed, 3 ignored. Three are the cache-lock tests that fail without this change on Windows (os error 33). The fourth, `ram_only_eviction_preserves_rendered_overviews_without_black_holes`, failed next to other builds and passed in 3 of 3 runs on its own.
- SDK crate `cargo test --lib` — 196 passed, 3 failed (the same cache-lock tests), 3 ignored. All 7 `local_chunks` tests passed.
- `tools/horizon.py check` (short launcher home for MAX_PATH) and `tools/test_stage.py` — passed (`native-a397cae-ab5eebd4aaad`, `pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).
- `tools/test_template.py` — passed from an LF checkout with Git Bash named explicitly; Python starts the WSL `bash` otherwise.
- Live, new world, render distance 12: teleported into a snowy biome, waited 12 s, teleported about 3,700 blocks away and opened the World Map. At a second snowy place, opened it while standing there, and again after leaving and restarting the game. The save has a closed `minecraft:terrain` ring around both places; the map shows far terrain with its snow and trees on it. Hovering over a ring chunk shows its LOD label and not **Loading chunk…**.
- Control: the same world with unchanged 0.9.0 shows the bare ring in the same view. Snow-white pixels on the ring went from 0% to 100% at its right edge and from 20% to 100% at its bottom edge.
- A package that also has the Xaero sharing, temporary waypoint and Nether coordinate changes: SDK crate 206 passed, 3 failed (the same cache-lock tests), 3 ignored. In a native build with five other native mods (`native-fbf1ec3-4f09749b8545`), the second place had no ring either. Going back to its edge finished the ring chunks, and the map drew them as detailed terrain without a gap to the older area.
- Not tested in game: worlds from before 26.4. From reading the code, their chunks show far terrain until the game has upgraded them.

## Unreleased — no black chunks beside known terrain

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

Cause: the World Map's atlas has 3,072 slots. Up to 2,816 went to detailed
tiles, including those outside the screen, before the coarser tiles on the
screen got theirs, nearest to the centre first. At 0.5x a maximised window at
GUI scale 4 shows about 3,200 chunks, so the edges stayed black wherever only
far terrain is known.

- `cargo fmt --all -- --check`, `rustfmt --edition 2024 --check --config skip_children=true native/*.rs`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — 167 passed, 3 failed, 3 ignored; SDK crate `cargo test --lib` — 198 passed, 3 failed, 3 ignored. The failures are the cache-lock tests that fail without this change on Windows (os error 33).
- Four new tests. `far_terrain_on_screen_is_not_displaced_by_detail_off_screen` (702 black chunks on screen before the change), `zooming_in_does_not_displace_far_terrain_on_screen` and `panning_refills_an_atlas_that_could_not_hold_its_whole_region` fail on 0.9.0. `far_terrain_beside_detail_survives_eviction_without_a_map_file` fails without the coverage check it is for.
- `tools/test_template.py` — passed up to the installer step, where Python started the WSL `bash` (exit 127).
- `tools/horizon.py check` (short launcher home for MAX_PATH) and `tools/test_stage.py` — passed (`pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).
- In game, the player who reported the black chunks checked a package that also has the Xaero sharing, temporary waypoint, Nether coordinate and bare-ring changes, and found the map in order.
- Not measured: the time the map worker spends on refilling the atlas while the map is moved.

## Unreleased — Nether coordinates in the Nether

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

- `cargo test --workspace` — 163 passed, 3 failed; SDK crate `cargo test --lib` — 194 passed, 3 failed. The three cache-lock tests that fail are `catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds` and `manager_rebuild_refuses_busy_missing_and_mismatched_files` (os error 33 on Windows).
- `ram_only_eviction_preserves_rendered_overviews_without_black_holes` and `shutdown_retries_unsaved_preferences_after_a_transient_error` fail now and then on Windows, with and without the temporary waypoints.
- The launcher build and pure-SDK audit passed for a package that also has the other two changes developed alongside, not for this change alone.
- `rustfmt` and `clippy` were not run: the launcher's toolchain does not include them.
- Not tested in game: the minimap line in the Nether.

## Unreleased — maps centred on the player in every dimension

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

Cause: opening the World Map moved the camera to the player's raw X/Z, although
the map keeps the last selected dimension tab. In the Nether with the
**Overworld** tab the factor 8 was missing. The Overworld and the End share one
scale, so it did not show between those two.

- `cargo fmt --all -- --check`, `rustfmt --edition 2024 --check --config skip_children=true native/*.rs`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — 163 passed, 3 failed, 3 ignored; SDK crate `cargo test --lib` — 196 passed, 3 failed, 3 ignored. The failures are the cache-lock tests known to fail on Windows (`catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds`, `manager_rebuild_refuses_busy_missing_and_mismatched_files`).
- Two new tests: `maps_centre_on_the_player_in_every_shown_dimension` and `world_map_keeps_its_place_when_the_shown_dimension_changes`.
- `tools/test_template.py` (with Git's `bash`), `tools/horizon.py check` (short launcher home for MAX_PATH) and `tools/test_stage.py` — passed (`pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).
- In game, offscreen, checked by screenshot: standing in the Nether at 247/-4, the Overworld map opens on 1980/-34, and the player stays centred on the Nether and End tabs. Standing in the End at 80/40, all four tabs open on the player. A minimap set to the Overworld shows the same terrain from the Nether as at the converted position in the Overworld.
- Control: a package without this change, in the same place, opens the Overworld map on 247/-4 with the player marker at the edge, and its minimap shows no terrain.
- Not checked in game: minimap waypoints of another dimension, and walking through a portal while the map is open.

## Unreleased — World Map buttons in small windows

Windows 11, SDK pin `a397cae` (`nightly-2026-12-28`), SDK Rust `1.99.1`.

- `cargo fmt`, `rustfmt --check` on `native/*.rs` and `cargo clippy -D warnings` — passed.
- `cargo test --workspace` — 163 passed, 3 failed: the known Windows cache-lock failures (os error 33), `catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds` and `manager_rebuild_refuses_busy_missing_and_mismatched_files`.
- SDK crate `cargo test --lib` — 196 passed, 3 failed: the same three. The two new `map_toolbar_*` tests passed.
- `tools/test_template.py` — passed.
- Launcher build on Nightly 2026-12-29 (`fbf1ec3`) — passed. Live check in an isolated client at GUI widths 320, 400, 480, 533, 600 and 1200: no button covers another. The **Player**, **End** and **Settings** clicks were checked at 533, **Player** and **End** also at 320, where the tabs show icons and a name on hover. English at every width, German at 320, 480 and 600.
- Not tested in game: Russian, French and Spanish, and a click on **Saved maps…**.
- Not run: `tools/horizon.py check`/`test` and `tools/test_stage.py`.

## Unreleased — Temporary waypoints

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

- `cargo test --workspace` — 165 passed, 3 failed; SDK crate `cargo test --lib` — 196 passed, 3 failed. The three cache-lock tests that fail are `catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds` and `manager_rebuild_refuses_busy_missing_and_mismatched_files` (os error 33 on Windows).
- `ram_only_eviction_preserves_rendered_overviews_without_black_holes` and `shutdown_retries_unsaved_preferences_after_a_transient_error` fail now and then on Windows, with and without the temporary waypoints.
- The launcher build and pure-SDK audit passed for a package that also has the other two changes developed alongside, not for this change alone.
- `rustfmt` and `clippy` were not run: the launcher's toolchain does not include them.
- Not tested in game: creating a temporary waypoint from the menu.

## Unreleased — Xaero-compatible waypoint sharing

Windows 11, signed Horizon Nightly `nightly-2026-12-20-c666da0`, SDK Rust `1.99.1`.
The message format was checked against `WaypointSharingHandler` in Xaero's
Minimap 26.1.0 (NeoForge 1.21.1).

- `rustfmt --check`, `cargo clippy … -D warnings` — passed.
- `cargo test --workspace` — 164 passed, 3 failed; SDK crate `cargo test --lib` — 194 passed, 3 failed. The same three cache-lock tests fail without this change on Windows (os error 33).
- `tools/horizon.py check` (with a short launcher home for MAX_PATH) and `tools/test_stage.py` — passed.
- `tools/test_template.py` — passed up to the installer step, where Python did not get a usable `bash` (exit 127); `install-horizon.sh` run by hand from an LF checkout installed the package.
- `native/uses.json` was not regenerated.
- Not tested in game: sharing in either direction with a running Xaero client.

### Readable chat line for shared waypoints

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

- `tools/horizon.py check` (short launcher home outside `target/` for MAX_PATH) — native build and pure-SDK audit passed for a package that also has the Nether coordinate and temporary waypoint changes.
- `cargo test --workspace` — 167 passed, 3 failed; SDK crate `cargo test --lib` — 203 passed, 3 failed. The failures are the three Windows cache-lock tests named above. `ram_only_eviction_preserves_rendered_overviews_without_black_holes` fails now and then on Windows, also without this change.
- `tools/test_stage.py` — passed. `tools/test_template.py` stopped at its package check because `cargo-horizon-mod` is not installed here.
- `cargo fmt --all -- --check`, `rustfmt --edition 2024 --check --config skip_children=true native/*.rs`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- Checked in game on a server: the chat line, its tooltip and the sender's name.
- Not tested in game: **Share waypoint** from the map menu, and the new layout of the **Send to…** dialog.

## Unreleased — Show or hide mob categories

Windows 11, signed Horizon Nightly `nightly-2026-12-28-a397cae`, SDK Rust `1.99.1`.

- `cargo test --workspace` — 163 passed, 4 failed; SDK crate `cargo test --lib` — 194 passed, 4 failed. Three are the known Windows cache-lock failures (os error 33): `catalog_pages_include_all_local_server_and_legacy_files`, `processes_busy_crash_release_and_independent_worlds` and `manager_rebuild_refuses_busy_missing_and_mismatched_files`. The fourth, `ram_only_eviction_preserves_rendered_overviews_without_black_holes`, passed when run alone.
- `tools/test_template.py` — passed.
- The launcher build, the pure-SDK audit and the live check used a package that also has the other open branches merged in, not this change alone.
- Live check in an isolated client: with Neutral and Passive off, the World Map and the minimap showed only the two hostile mobs out of six summoned ones. The switches grey out while **Show entities** is off, and the choice survived a restart.
- `cargo fmt --all -- --check`, `rustfmt --edition 2024 --check --config skip_children=true native/*.rs`, `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- Not tested in game: the new options on Horizon's own mod settings page, and languages other than English.

## 0.9.0 — Other players & friends list, Hypixel barrier/warp fix, visual player-marker picker, brighter terrain colors, wide-area loading & big-world RAM/eviction overhaul

Linux, signed Horizon Nightly `nightly-2026-12-28-a397cae`
(`a397caeaceaf33013856fcc42e439022effa5edb`, Minecraft `26.4.1`, mixins
`4b21053b491513f3991272cca1898e39889de06c`), SDK Rust `1.99.1`. Pure official
SDK (`api = "0.2"`, zero `[[native.module]]` entries, zero `[[native.mixin]]`
injections), shipping `native/uses.json` (116,708 bytes, schema 1, 857 entries,
`made_for = a397caeaceaf33013856fcc42e439022effa5edb`). `cargo-horizon-mod fits`
verified `fbf1ec3 fits` against Dec 29 Nightly.

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (166 runtime tests, 1 audit test, 3 manual benchmarks ignored), including `players_and_friends_settings_roundtrip_and_persist`, `wide_viewport_fills_all_four_corners_without_circular_cutoff`, and `ram_only_eviction_preserves_rendered_overviews_without_black_holes`.
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`, against `a397cae` signed SDK) — passed (197 tests, 0 failed, 3 ignored).
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, deterministic packaging, `uses.json` schema/pin check, 5 locales, installer fixture, stitched RGBA PNG icons, and `cargo-horizon-mod check --json` `"ok":true`).
- `python3 tools/horizon.py check --shared-launcher`, `python3 tools/horizon.py test --shared-launcher`, and `python3 tools/test_stage.py` — passed (`native-a397cae-3206bcfc95ae`, `pure_sdk: true`, `injections: 0`, `source_payloads_match: true`, `original_checkout_unchanged: true`).
- Live client verification via `horizon-ctl` on NVIDIA GeForce RTX 2050 (Vulkan):
  - Verified brighter hue-preserving terrain colors, visual 11-tile Player Marker selector, compact mob diamonds, and larger minimap player icon via screenshots.
  - Verified wide-area `.mca` loading across all four viewport corners without circular cutoff and big-world (`~79k` chunks) RAM/eviction smoothness without black holes.
  - Verified `minecraft:barrier` ceiling at `Y = 220` over `Y = 62` terrain renders cleanly underneath without transparent void holes.
  - Verified **Entities & players** Settings UI (`Show players`, `Friends: Green / Hidden`, `Friends list` chips and removal, persisted in `settings.ini`) via screenshots.
- Live multiplayer Hypixel server session (remote player markers) and macOS/Windows runs remain unverified in this isolated environment.

Archive `target/minimap_worldmap_waypoints_reworked-0.9.0.hmod`, 549,659 bytes.
SHA-256 `bba8e2fd6867522efb77416e7f6776c437a262c1dfee9339720ec4d7d8e4ffc0`.

## 0.8.3 — Horizon Nightly 2026-12-28 (`a397cae`, Minecraft `26.4.1`), Excubitorum PRs (#4–#9, #11–#17), HUD corner reservation (#10), and clean `uses.json` (#18)

Linux, signed Horizon Nightly `nightly-2026-12-28-a397cae`
(`a397caeaceaf33013856fcc42e439022effa5edb`, Minecraft `26.4.1`, mixins
`4b21053b491513f3991272cca1898e39889de06c`), SDK Rust `1.99.1`, and launcher
`0.2.157`. Pure official SDK (`api = "0.2"`, zero `[[native.module]]` entries,
zero `[[native.mixin]]` injections), shipping `native/uses.json` (116,184 bytes,
schema 1, 853 entries, `made_for = a397caeaceaf33013856fcc42e439022effa5edb`,
free of the spurious `Screen` / `ScreenSlot` entries that blocked Dec 23+ Nightlies).
`cargo-horizon-mod build` reported `Nightly compatibility: portable`, and
`native/uses.json` was verified with 0 API diffs against both `a397cae` (Dec 28)
and `fbf1ec3` (Dec 29).

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (165 runtime tests, 1 audit test, 3 manual benchmarks ignored).
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`, against `a397cae` signed SDK) — passed (192 tests, 0 failed, 3 ignored).
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, deterministic packaging, `uses.json` schema/pin check, 5 locales, installer fixture, 85 stitched RGBA PNG icons, and `cargo-horizon-mod check --json` `"ok":true`).
- `python3 tools/horizon.py check` and `python3 tools/test_stage.py` — passed (`native-a397cae-7915b28d67d8`, `pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).

Archive `target/minimap_worldmap_waypoints_reworked-0.8.3.hmod`, 533,226 bytes.
SHA-256 `1ad556de3539c8f8161befd4f446eb9f9faec9f52a62fc74675f089bfd73cac8`.

## 0.8.2 — Entity radar, 2-column themed settings UI, RAM/performance overhaul, RAM-only local worlds, hover Y/LOD/loading & teleport fixes

Linux, signed Horizon Nightly `nightly-2026-12-20-c666da0`
(`c666da0ce8ba97d5542e9d321d40f9df10455e29`, mixins
`4b21053b491513f3991272cca1898e39889de06c`), SDK Rust `1.99.1`, and launcher
`0.2.111`. Pure official SDK (`api = "0.2"`, zero `[[native.module]]` entries,
zero `[[native.mixin]]` injections), shipping `native/uses.json` (118,847 bytes,
schema 1, `made_for = c666da0ce8ba97d5542e9d321d40f9df10455e29`).
`cargo-horizon-mod build` reported `Nightly compatibility: portable`.

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (153 runtime tests, 1 audit test, 3 manual benchmarks ignored).
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`, against `c666da0` signed SDK) — passed (173 tests, 0 failed, 3 ignored).
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, deterministic packaging, `uses.json` schema/pin check, 5 locales / 136 keys each, installer fixture, 85 stitched RGBA PNG icons, and `cargo-horizon-mod check --json` `"ok":true`).
- `python3 tools/horizon.py check` and `python3 tools/test_stage.py` — passed (`native-c666da0-f379e65c5a43`, `pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).

Archive `target/minimap_worldmap_waypoints_reworked-0.8.2.hmod`, 501,346 bytes.
SHA-256 `21afcc12fc89adacc255a37112f54ef293ea9d4fd0d6dcbe06ce0cb87c6b8add`.

## 0.8.1 — Horizon Nightly 2026-12-20 (`c666da0`) signed SDK pin update

Linux, signed Horizon Nightly `nightly-2026-12-20-c666da0`
(`c666da0ce8ba97d5542e9d321d40f9df10455e29`, mixins
`4b21053b491513f3991272cca1898e39889de06c`), SDK Rust `1.99.1`, and launcher
`0.2.111`. Pure official SDK (`api = "0.2"`, zero `[[native.module]]` entries,
zero `[[native.mixin]]` injections), shipping `native/uses.json` (117,439 bytes,
schema 1, 858 entries, `made_for = c666da0ce8ba97d5542e9d321d40f9df10455e29`).
`cargo-horizon-mod build` (built from `c666da0`) reported
`Nightly compatibility: portable`.

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (148 runtime tests, 1 audit test, 3 manual benchmarks ignored).
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`, against `c666da0` signed SDK) — passed (169 tests, 0 failed, 3 ignored).
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, deterministic packaging, `uses.json` schema/pin check, 5 locales, installer fixture, 85 stitched RGBA PNG icons, and `cargo-horizon-mod check --json` `"ok":true`).
- `python3 tools/horizon.py check` and `python3 tools/test_stage.py` — passed in 19.1 s (`native-c666da0-2b230f5e5031`, `pure_sdk: true`, `injections: 0`, `source_payloads_match: true`).

Live in-game GUI rendering, visual resource-pack comparisons, and macOS/Windows runs remain unverified in this headless environment (no licensed account sign-in in the isolated launcher).

Archive `target/minimap_worldmap_waypoints_reworked-0.8.1.hmod`, 481,484 bytes.
SHA-256 `3223363cff5a949dc6d2482f9c0c2f8076696ecfdac29faa6f308a3292c03cc7`.

## 0.8.0 — pure-SDK renderer overhaul, PNG atlas icons, persistent cache, colour/relief/zoom fixes, and performance panel

Linux, signed Horizon Nightly `nightly-2026-12-13-7ec3f5b`
(`7ec3f5b46c2cd06bff377e8080bffef3e7edff19`), SDK Rust `1.99.1` and launcher
`0.2.110`. Pure official SDK (`api = "0.2"`, zero `[[native.module]]` entries,
zero `[[native.mixin]]` injections), shipping `native/uses.json` (103,523 bytes,
schema 1, 753 entries — free of local `Block`/`Guard` name collisions with
`mod_api::Block` / `mod_api::profiling::Guard`, with zero `built = "full"`
conflicts against `nightly-2026-12-20-c666da0`'s `surface.json`).
`cargo-horizon-mod build` reported `Nightly compatibility: portable`.

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (148 runtime tests, 1 audit test, 3 manual benchmarks ignored), including `render_borders_setting_roundtrips_toggle_and_reset`, `zoom_out_and_in_restores_detail_quickly_under_16_mib_ram_budget` (verifying `submit_ready_if_missing` preserves existing detailed chunks while inserting missing chunks), and the crisp relief-shading assertion (`[168, 168, 168]` on a 3-block north drop, flat strictly `[200, 200, 200]`).
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`) — passed (169 tests, 0 failed, 3 ignored), including `frontend::tests::{format_zoom_scales_cleanly_across_zoom_range,two_letter_waypoint_label_expands_marker_frame_width,waypoint_at_screen_selects_markers_when_zoomed_out,waypoint_hover_expansion_is_refresh_rate_independent,waypoint_pill_text_anchors_never_jitter_during_expansion}`, `textures::tests::compose_minimap_stays_crisp_at_fractional_player_positions` (crisp 1:1 nearest-neighbor minimap at fractional player positions), `local_chunks::tests::dimension_region_dir_supports_mc_26_3_and_legacy_layouts` (`dimensions/minecraft/{overworld,the_nether,the_end}/region` + legacy fallback), `local_chunks::tests::parses_mc_26_3_heterogeneous_id_palette_and_filters_protochunk_status` (MC 26.3 `DataVersion 5023` `"id"`/`""` heterogeneous palette + protochunk filtering), `local_chunks::tests::targeted_mca_seek_reads_generated_chunk_and_tints_trees_green`, all leaf species (`oak`, `spruce`, `birch`, `dark_oak`, `jungle`, `acacia`, `mangrove`, `cherry`), cutout-alpha PNG averaging, interned `Arc<str>` biome deduplication, Horizon `1056×1056` dynamic-texture half-page 12-page packing budget, `performance_panel` and `render_borders` settings toggle/roundtrip/reset, full-queue nearest-chunk prioritization, expanded fallback palette, biome-aware LOD surface fallbacks, linear-to-sRGB LUT accuracy, and minimap material-colour/round-clipping preservation.
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, deterministic packaging, `uses.json` schema/pin check, 5 locales / 101 keys each, installer fixture, and verification of all 85 stitched RGBA PNG icons: 67 visually distinct `16×16` biome PNGs + `16×16` `unknown.png` + `8×8` `skull.png` + 16 `10×10` button PNGs registered via `atlases/map_icons.json`).
- `cargo-horizon-mod check target/minimap_worldmap_waypoints_reworked-0.8.0.hmod --json` — passed (`"ok":true`, `"kind":"native-mod"`).
- Live launcher `horizon-launcher native-build --instance horizon --version nightly-2026-12-20-c666da0 --trust-native-code` — passed in 11 s (`native-c666da0-90ed0ff15b78`, portable `uses.json` fit check passed on Dec 20 Nightly with `zlib-rs 0.6.10`).

Live in-game GUI rendering, visual comparison of trees/relief shading/minimap crispness/1:1 icons/context menu/smooth expanding waypoint pills/zoom readout/chunk & LOD render borders with default and override resource packs, live zoom-out→zoom-in latency and unloaded MC 26.3 local chunk loading in a real world, and macOS/Windows execution remain unverified in this headless environment (no licensed account sign-in in the isolated launcher). Note: in-game Mods list icons for `[native]` mods are still omitted upstream in Horizon `nightly-2026-12-20-c666da0` (`horizon_client::game::native_hooks::Game::list_native_mods` passes `None` to `ModInfo::of`), whereas `[wasm]` mods (such as `zoom.hmod`) pass `Some(icon)`; our archive already ships a valid square RGBA `icon.png` at the archive root (384×384, 183 KiB, displayed by the Launcher).

Archive `target/minimap_worldmap_waypoints_reworked-0.8.0.hmod`, 478,821 bytes.
SHA-256 `7cc82431e87b01b4ea92ac9a6a5793672585892b193ae42de42932ebbc8c54ec`.

## 0.7.19 — pure official Horizon SDK (`uses.json`) and vanilla UI

Linux, signed Horizon Nightly `nightly-2026-12-13-7ec3f5b`
(`7ec3f5b46c2cd06bff377e8080bffef3e7edff19`), SDK Rust `1.99.1` and launcher
`0.2.110`. The mod has zero `[[native.module]]` entries and zero
`[[native.mixin]]` injections and ships `native/uses.json` (97,978 bytes,
schema 1, 708 entries). `cargo-horizon-mod build` reported
`Nightly compatibility: portable`.

Validation results:
- `cargo fmt --all -- --check` and `rustfmt --edition 2024 --check --config skip_children=true native/*.rs` — passed.
- `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` — passed.
- `cargo test --workspace --locked --offline` — passed (143 runtime tests, 1 audit test, 3 benchmarks ignored).
- SDK crate `cargo test --lib --offline` (Rust `1.99.1`) — passed (146 tests, 3 benchmarks ignored).
- `python3 tools/test_template.py` — passed (pure-SDK 0-mixin check, `uses.json` schema/pin check, 5 locales, installer fixture).
- `cargo-horizon-mod check target/minimap_worldmap_waypoints_reworked-0.7.19.hmod --json` — passed (`"ok":true`, `"kind":"native-mod"`).
- `cargo-horizon-mod fits target/minimap_worldmap_waypoints_reworked-0.7.19.hmod --build 7ec3f5b46c2cd06bff377e8080bffef3e7edff19` — passed (`made for`).
- `horizon-launcher native-build` & pure-SDK payload audit (`tools/horizon.py`) — passed (`uses.json` present, all `.rs` and `Cargo.lock` payloads match, pinned `source_sha256` unchanged).

Live in-game GUI rendering, vanilla sprite appearance, interactive cache-manager/controller sessions, and macOS/Windows runs remain unverified in this environment.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.19.hmod`, 410,443 bytes.
SHA-256 `f15b8219585b839944cf3c4b6c408166251e3d6cd59fdc92772dccbe3551934c`.

## 0.7.18 — local save terrain and Nightly f1bb66f

Linux, signed Horizon Nightly `f1bb66f353cf67f2aa4665293fc75c8d91186fc7`
(2026-11-22 21:01 UTC), Rust 1.99.1 and launcher 0.2.103. Formatting,
Clippy with warnings denied, workspace tests, SDK template and installer
checks, native `check` and `test`, and the stage audit passed. The workspace
passed 143 runtime tests and one audit test. The signed SDK crate passed
146 tests. Build `native-f1bb66f-260e9bf46cba` matches the delivered archive
and all 12 planned injections. The pinned source hashes match and the
original Horizon checkout was unchanged.

The cache regression test covers converting only equivalent local chunk records,
retaining unmatched and missing-source records and LOD coverage, and reopening
the map with a read-only source. The minimap rotation test waits for the
derived tiles to finish before checking reuse of the uploaded terrain.

The isolated launcher had no signed-in account. Opening a real local world,
observing cache reclamation there, and checking offline preview and sharing
in the game UI remain unverified. macOS and Windows were not run.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.18.hmod`, 435,853 bytes.
SHA-256 `a1ffd0acac9b4a49218c06900dd29dd44ea5b95fa9be7e9c6b35ce54ec9f8603`.

## 0.7.17 — sharing coordinates and waypoints in chat

Linux, signed Horizon Nightly `2b77287de099c9316278ba7ac4d83590fdb7ef30`,
Rust 1.99.1 and launcher 0.2.102. Formatting, Clippy with warnings denied,
workspace tests, SDK template validation, native `check` and `test`, and
the stage audit passed. Build `native-2b77287-f45221e303fc` compiled the
delivered archive. All 12 existing injections match the AST plan, the
pinned source hashes match, and the Horizon checkout was unchanged.

The workspace passed 142 runtime tests and one audit test. The signed SDK
crate passed 145 tests. The new tests cover the wire format in public and
private chat decoration, escaped and Unicode names, invalid coordinates and
recipient validation. The isolated launcher reported no licensed account.
Sending, receiving and importing between two logged-in clients and the local
chat-editor fallback were not exercised in game. macOS and Windows were not run.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.17.hmod`, 431,696 bytes.
SHA-256 `a108573de53a33ad74591738b1ba7cb803ced01d941e727bcb778b5ce2751f84`.

## 0.7.16 — cache manager and offline preview through the SDK

Linux, signed SDK `2b77287de099c9316278ba7ac4d83590fdb7ef30`, Rust 1.99.1
and launcher 0.2.102. Formatting, Clippy with warnings denied, standalone
tests, template and locale label checks, native `check` and `test`, and the
stage audit passed. Build `native-2b77287-81c4749addf1` matches the delivered
archive and all 12 remaining injections. The audit confirmed the pinned
source hashes and the unchanged Horizon checkout.

The workspace passed 140 runtime tests and one audit test. The SDK suite
passed 143 tests, with three benchmarks ignored by default. The isolated
launcher reported zero accounts and no Minecraft ownership. Choosing the
manager from mod Options, selecting and scrolling through the catalog,
opening an offline preview, deletion confirmation and Back navigation with
mouse and controller remain unverified in game. Windows and macOS execution
remain unverified.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.16.hmod`, 425,585 bytes.
SHA-256 `1863d7b971050bb7bf878d1c313abe75fae8670afd8e4681c2e8311b535f575d`.

## 0.7.15 — public HUD, waypoint screens and map input

Linux, signed SDK `2b77287de099c9316278ba7ac4d83590fdb7ef30`, Rust 1.99.1
and launcher 0.2.102. Formatting, workspace Clippy with warnings denied, the
standalone tests, deterministic packaging and template validation passed.
Native `check` and `test` passed. Build `native-2b77287-0fcd8be79469`
compiled the source from the delivered archive. The stage audit matched all
12 remaining injections and found only the planned AST changes. It also
verified the pinned source hashes and the unchanged Horizon checkout.

The workspace passed 140 runtime tests and one audit test. The signed-SDK
crate passed 143 tests. Three benchmarks are ignored by default. The isolated
launcher reported zero accounts and no Minecraft ownership. Live waypoint
projection and HUD layering, title/waypoint form rendering, name entry, map
dragging and zoom, and controller navigation remain unverified in game.
Windows and macOS execution remain unverified.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.15.hmod`, 425,369 bytes.
SHA-256 `5bcc4c00bdf572a4bbaf22327865eadf1025fbdc0e6b674a112aa2a8a4057878`.

## 0.7.14 — Nightly 2026-11-22 and marker selection

Linux, signed SDK `2b77287de099c9316278ba7ac4d83590fdb7ef30`, Rust 1.99.1
and launcher 0.2.102. Formatting, Clippy with warnings denied, deterministic
packaging, native `check` and `test`, and the stage audit passed. Build
`native-2b77287-577dc389574b` matched the source package and all 17 planned
injections. The pinned source hashes and the original checkout passed the audit.

The workspace passed 140 runtime tests and one audit test. The SDK suite
passed 143 tests. Three benchmarks are ignored by default. The marker
regression covers variant selection, persistence through the SDK preference
update and returning to the classic pointer. The LOD adapter compiles against
the new compact column layout. The isolated launcher had no licensed sign-in,
so in-game marker and LOD rendering remain unverified.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.14.hmod`, 425,134 bytes.
SHA-256 `1bee8160af5f28532db0c1f09c1e007b0e0e316dc9049fcaf24e7afa0862c2c7`.

## 0.7.13 — map icons, minimap frame and cursor highlight

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Workspace and injected-source formatting, Clippy with warnings denied,
package validation, native `check` and `test`, and the stage audit passed.
Build `native-0a875da-8b143a1aef7a` matched the packaged source and all 17
planned injections. The workspace passed 139 runtime tests and one audit
test. The SDK suite passed 142 tests. Three benchmarks remain ignored.

Tests cover marker rotation, resource-derived round frame colors, settings
round trips and reset, and kelp/seagrass tint fading with depth while preserving
the seabed height. The atlas entries resolve to files in the prepared Nightly
resources. The isolated launcher had no licensed sign-in. Visual checks of
the HUD, cursor highlight and switching between resource packs remain pending.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.13.hmod`, 423,908 bytes.
SHA-256 `b25f93b1e6c3af14ad16a1114e639b7bc7d0c13a9c0498a916c2d7f34b09b865`.

## 0.7.13 — cache and world-entry fixes

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Formatting, workspace Clippy with warnings denied, packaging, native
`check` and `test`, and the stage audit passed. Native build
`native-0a875da-a451b8c3789b` matches the staged payload and all 17 planned
injections. The workspace passed 138 runtime tests, plus the audit test.
The SDK crate passed 139 tests. Three benchmarks are ignored by default.

Regression tests cover a raw LOD arrival after detailed image eviction,
reuse of the derived key across LOD palette revisions, and space for an
ordinary snapshot during LOD congestion. A persisted snapshot missing biome
metadata retains the known biome without rewriting identical data.

The 4096-chunk persistent-cache benchmark with a warm OS file cache measured
5.205 ms for a first preview, 217.706 ms for the initial backfill and 7.581 ms
for reopening ready imagery. The isolated launcher had no licensed sign-in.
In-game entry latency, FPS and the flight/unload scenario remain unverified.

Archive `target/minimap_worldmap_waypoints_reworked-0.7.13.hmod`, 413,899 bytes.
SHA-256 `09dba60e7ef01ba75da81495ef8786ebbdbb05dc9db244cb01be8f92d7bca3ee`.

## 0.7.13 — live surface tints and vanilla buttons

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-73a118064c65` passed the source and AST audit
for all 17 injections. Formatting, Clippy with warnings denied, template
checks and stage audit passed. The workspace runtime suite passed 135 tests
and the SDK crate passed 136. Three performance tests in each suite are
ignored by default.

Tests cover positional tint taking precedence over the biome fallback and
flat terrain retaining its input RGB with cross-chunk shadows. The vanilla
button drawing path compiled against the pinned client. Live GUI and visual
comparison with resource packs were not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.13.hmod`,
411,834 bytes, SHA-256 `c70506b89f3f6df8dbdfb81c2103b2d05227be0ebe1d43aa637066f285ba285e`.

## 0.7.12 — resource-pack terrain colours

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-f6d38e8a879e` passed the source and AST audit for
all 17 injections. Formatting, Clippy with warnings denied for the workspace
and SDK crate, template checks and stage audit passed.

The workspace runtime suite passed 135 tests. The SDK crate passed 136 tests,
including a PNG fixture for transparent texels and texture tinting. The
runtime regression verifies that a palette refresh can change observed LOD
colours while retaining unseen cells. Three performance tests in each suite
are ignored by default. Live comparison with resource packs was not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.12.hmod`,
410,436 bytes, SHA-256 `98df258f9788be91eeb76de8ee3d2bc27286866d80b7b9e200afad6301c442bf`.

## 0.7.11 — public SDK services

Linux native build `native-0a875da-128ff8ec57ce` passed the source and AST audit
for all 17 injections. Formatting, Clippy with warnings denied, template
checks and stage audit passed. Both runtime suites passed 134 tests, with
three performance cases ignored. New tests cover persisted setting deltas,
full reset writes and compatibility with existing save and server keys.
Live GUI was not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.11.hmod`,
407,667 bytes, SHA-256 `daa3b2f2ece06f9e7a8d60dc085e87c07804c7967eb68937b48cee72b694b955`.

## 0.7.10 — offline map inspection

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-48f8f2a9de74` passed the audit for all 17 injections.
Formatting, Clippy with warnings denied, package checks and stage audit
passed. Both runtime suites passed 132 tests, with three performance cases
ignored by default.

A saved-cache fixture checks LOD classification, detailed void taking
priority over LOD, absent data in another layer, and chunk/region coordinates
at negative world positions. Live GUI was not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.10.hmod`,
404,788 bytes, SHA-256 `d8b651821b683f078204bb7ec99ead78db93a5b00702874eeecbf13a1ccc2ebb`.

## 0.7.9 — progressive map loading and colour icons

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-22680d1991ba` passed all 17 planned injections.
Formatting, Clippy with warnings denied, template validation and the
stage audit passed. Both standalone and SDK suites passed 131 runtime
tests. Three performance cases remain ignored by default.

The new regression verifies that a ready detail tile is emitted while a
neighbour is still pending. The manually run 4096-tile synthetic benchmark
with a warm OS file cache measured the first overview at 86 ms in 0.7.8
and 44 ms in 0.7.9. Reopening the visual cache took 180 ms and 91 ms,
respectively. These are worker timings from one run per version. They
do not measure GUI responsiveness or FPS. The live game was not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.9.hmod`,
403,175 bytes, SHA-256 `f6d296779917597edb47c43acff69ac5f3a2f2520ed057865f527e10ac5d99e9`.

## 0.7.8 — cache review fixes

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-5f999b94e49c` and all 17 planned injections passed
the compiled payload audit. Formatting, Clippy with warnings denied,
package templates and stage audit passed. Standalone and SDK suites each
passed 130 runtime tests, with three performance cases ignored.

- A competing writer and preview are blocked before acquiring a cache file
  while deletion owns the namespace. A later writer creates and commits to
  the visible replacement. Old confirmation tokens reject both file and
  directory replacements.
- A live writer retries after a shared preview lease and persists samples
  gathered during the wait. Disconnect after a write error releases the
  writer's lease while keeping the original error.
- A Nether preview fixture uses a persisted `Below` layer with a saved
  portal and biome, with no surface data or LOD.
- The isolated launcher refused to start Play without a Microsoft account
  that owns Minecraft Java Edition. Live mouse and gamepad smoke for opening
  from title Options, confirming deletion and returning with Back remains
  pending. Windows/macOS execution was not verified.

The namespace lock coordinates clients running 0.7.8 or later with this
protocol. Older builds do not use that lock.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.8.hmod`,
401,690 bytes, SHA-256 `85fc0bffb34ce341d9fcf12a64d35edc84c31bfa4ec79e442b7f76a7935db86e`.

## 0.7.7 — cache map actions and waypoint teleport

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-823448f0d142` and all 13 planned injections passed
the compiled payload audit. Formatting, Clippy with warnings denied, package
template validation and stage audit passed. Standalone and SDK test suites
each passed 127 runtime tests with three performance cases ignored.

Tests cover coordinate input, biome and portal data available from a read-only
preview, correct dimension filtering and preservation of cache bytes.
Live GUI and execution of teleport commands in a world remain unverified.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.7.hmod`,
394,693 bytes, SHA-256 `90b0d5555424d5f23516b44d7d23531a9f094e92828929b3287428437fa723fa`.

## 0.7.6 — shared world map renderer

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
Native build `native-0a875da-30c86744680c` passed the plan and payload audit for all
13 injections. The original Horizon checkout stayed unchanged. Formatting,
Clippy with warnings denied, workspace and SDK tests, template checks and
stage audit passed. There were 126 passing runtime tests and three ignored
performance cases in each runtime suite.

The preview regression covers saved terrain rendered with paged textures,
texture page reuse during a pan, byte-for-byte read-only viewing, and legacy
last-position records. The new zoom limit and off-screen arrow projection
are covered separately. Live GUI and frame-rate measurements were not run.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.6.hmod`,
389,028 bytes, SHA-256 `0ab23a9653028bfdd6c92276db5e0c7e84e99b1763c16c8a3be9cdc985111a8b`.

## 0.7.5 — offline cache manager

Linux, signed SDK `0a875da`, Rust 1.99.1 and launcher 0.2.88.
The isolated native build `native-0a875da-1cf8a3401a94` compiled all 13 audited
injections against the pinned export. The original Horizon checkout stayed
unchanged. Formatting, workspace Clippy with warnings denied and 125 runtime
tests pass. Three performance cases remain ignored.

The offline regression verifies last-position persistence, saved terrain
rendering, byte-for-byte preservation during preview and deletion safety.
The test exercises a second cache, a locked preview, the active-world guard,
and path traversal rejection. Live GUI, macOS and Windows execution remain
unverified.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.5.hmod`,
386,101 bytes, SHA-256 `6cf3e0b6cec8d947ef1c0abaa72c77221bbd16e6bfd088ceb994a2b73218c1b4`.

## 0.7.4 — partial public SDK migration

Linux / Rust 1.99.1 / launcher 0.2.88, signed SDK and committed source export
`0a875da91dbb0fdcb7ba8c42c11341aa229af51a`, Mixins schema 6.

- `cargo fmt --all -- --check`, Clippy with warnings denied, workspace tests
  and whitespace checks pass. Native entrypoint/adapter formatting was also applied.
- **124 runtime cases pass** standalone and inside the API SDK; three deliberate
  performance cases remain ignored. New regressions cover binding matching and
  cross-thread disconnect/reload notification coalescing.
- `tools/test_template.py`, `tools/horizon.py check/test --horizon ../horizon`
  and `tools/test_stage.py --horizon ../horizon` pass. Package validation checks
  that the four retired injections and their helpers stay out of the archive.
- Real native compilation: `native-0a875da-11b0ad1eebe0`, initial build 36 seconds.
  All **13 remaining injections** match the plan; payloads match the archive and
  only planned AST changes occur. The original Horizon checkout is unchanged.
- Public SDK callbacks now handle bindings, language, disconnect, resource reload
  and waypoint background blur. No retained host/engine references cross the
  notification boundary. Existing native frontend functionality remains included.
- No live GUI, macOS/Windows execution or remote CI run was performed. Compilation
  and runtime unit tests do not establish visual/input correctness in a live game.
- This is a partial migration with exact-build compatibility. Outstanding frontend
  conversions and missing upstream contracts are documented in SDK-MIGRATION.md;
  compatibility with a later Nightly is not claimed.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.4.hmod`, 381,069 bytes,
SHA-256 `a5ad187922213424c4629c1d14715dac8f59009b5567e5095fe27bdcd71add5c`.

## 0.7.3 — Nightly 2026-11-20 SDK port

Linux / Rust 1.99.1 / launcher 0.2.88. Published Nightly and signed SDK:
`0a875da91dbb0fdcb7ba8c42c11341aa229af51a`, Minecraft 26.3, package format 6,
Mixins `e59da90` / schema 6. SDK and game indexes were verified through the
launcher's signed local-mirror route; only committed pinned sources were exported.

- Formatting, Clippy with warnings denied and workspace tests pass.
- All **122 runtime cases** pass both standalone and inside the new API SDK;
  three intentionally ignored performance cases remain ignored.
- `tools/test_template.py`, `tools/horizon.py check/test` and `tools/test_stage.py`
  pass. All **17 injections** match the plan; compiled payloads match the archive,
  only planned AST changes occur and original Horizon checkout contents/status
  remain unchanged.
- Native result: `native-0a875da-83c7c74d495b`; initial native compilation took 53 seconds.
- Cache navigation, all five languages, HUD layers and effect-icon fixes from
  0.7.2 remain included. No live GUI, macOS or Windows run was performed for this
  port; the updated GitHub workflow has not been executed remotely.
- The SDK still requires an exact game build for `[native.*]` adapters. This
  validates this Nightly only, not automatic compatibility with future builds.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.3.hmod`, 380,862 bytes,
SHA-256 `2bbdb4f403486e2c1a02f54927a6068487072e0dc66f39ed9fe75d1ecbd2e69d`.


## 0.7.2 HUD layers, effects and cache scrollbar — 2026-11-20

Linux, Rust 1.99.1, signed Nightly SDK `5ef7734`, Mixins schema 6.

- Workspace formatting, clippy with warnings denied, tests and diff whitespace checks pass.
  Runtime: 122 passed, three deliberately ignored; source-audit test also passes.
- The same 122 runtime cases pass inside the native SDK crate. The scrollbar
  regression covers preserving different grab points, both ends of the track,
  resizing/clamped offsets and empty/non-overflowing lists.
- `tools/test_template.py`, `tools/horizon.py check/test` and `tools/test_stage.py`
  pass. All 17 injections match the plan; compiled source payloads match the
  archive; only planned AST changes occur; pinned SDK source hashes are unchanged.
- Native build: `native-5ef7734-09eea5451d84`, built in the disposable target
  instance. Player installations and resources were not modified.
- World waypoint drawing now enters `draw_extras` before corner overlays.
  Top-right map placement uses an effect-independent corner origin; the same
  map/footer height offsets effect icons and reserves room before other panels.
- Live game rendering, macOS/Windows execution and GitHub CI were not verified
  for these changes.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.2.hmod`, 380,863 bytes,
SHA-256 `aa22b5484e3d767bb5c51417e2acf194c31ecef6cd629fc0472f1818e6ba249f`.

## 0.7.2 cache-list and localization fix — 2026-11-20

Linux, Rust 1.99.1, launcher 0.2.86, signed SDK `5ef7734`, Mixins schema 6.

- Workspace formatting, Clippy with warnings denied, workspace tests and
  `python3 tools/test_template.py` pass.
- **121 runtime cases pass** in both the standalone library and the exact SDK
  mod crate; three intentionally ignored performance cases remain ignored.
- Regression coverage includes fractional smooth-wheel accumulation, boundary
  handling, non-finite input, paging and catalog resize; all 15 mixed local,
  server and legacy fixtures are reachable with three visible rows. Discovery
  leaves every fixture file byte-for-byte unchanged.
- Diagnostic translations cover all five supported languages, nested cache
  errors and OS error suffixes without changing the stored diagnostic identity.
- `tools/horizon.py check`, `tools/test_stage.py` and `tools/horizon.py test` pass:
  all 15 injections match the plan, payloads match the installed archive, only
  planned AST changes occur and the original Horizon checkout remains unchanged.
- Native build: `native-5ef7734-84eb520536a9` (initial compilation: 87 seconds).
- `examples/sdk_fixture.rs` prepares 14 cache-list entries only inside the
  disposable target instance. Live GUI validation was not completed: managed
  launch requires Launcher Play, and this isolated launcher home has no signed-in
  Microsoft account. Player accounts and resources were left unchanged.
- macOS/Windows execution and GitHub CI remain unverified for this fix.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.2.hmod`, 378,645 bytes,
SHA-256 `ca93da3af9f45c8bb9702720444a6b6d39244dd0b2ba6d690dbb771ddeafdd12`.


## 0.7.1 SDK port — 2026-11-20

Target: published Nightly `2026-11-19 · 5ef7734fdd854add5efd6817178be3c988d8d050`,
Minecraft 26.3, Rust 1.99.1, package format 6, Mixins `e59da90` / schema 6.

- Standalone workspace: fmt, clippy with warnings denied, and tests pass
  (118 runtime cases, three intentionally ignored cases, plus the audit tests).
- The same 118 runtime cases pass against the new build's fetched API SDK.
- `python3 tools/test_template.py`: deterministic source archive, exact payloads,
  five language catalogs and isolated install/legacy-backup fixture pass.
- Full installed `.hmod` native build passes with launcher 0.2.86, using the
  signed SDK's local-mirror route (all three SDK archive SHA-256 values verified).
  Result: `native-5ef7734-8434ff4c9a53`; initial compilation took 93 seconds.
- `python3 tools/horizon.py check`, `python3 tools/test_stage.py` and
  `python3 tools/horizon.py test` pass against the pinned committed source export.
  All 15 Mixins injections match the plan; source payloads match the archive and
  only planned AST changes occur. The original Horizon checkout is unchanged.
- Clean-project `cargo horizon-mod hooks minimap` fetches and verifies the new
  API SDK from the official signed archives through the local mirror route.
- No live game, macOS or Windows execution has been performed for this port.

The API-test tooling now checks both the SDK index commit and its completed-build
stamp before reusing generated SDK sources, instead of retaining the previous
pin's API. SDK changes are fetched by the official package tool.

Archive: `target/minimap_worldmap_waypoints_reworked-0.7.1.hmod`, 371,178 bytes,
SHA-256 `6db009a832bdd13d790f6fd5345ddab631c85dee4d40669d4956e6bdfd2d2130`.
CI was updated for launcher 0.2.87 but has not been executed on GitHub for this port.


## 0.7.0 SDK migration — 2026-11-18

Local Linux / Rust 1.99.1, signed SDK `0b14f8a`, Mixins `e59da90`, launcher
0.2.78. Historical 0.6.1 artifacts remain unchanged.

- Standalone workspace fmt, clippy with warnings denied and tests pass: **118**
  runtime cases, one source-audit case; three manual benchmarks ignored.
- The same **118** runtime cases pass inside the SDK mod crate against its fetched
  API source, with three benchmarks ignored. Regression coverage includes SDK
  choice persistence, explicit defaults during async loading, labels, cache
  compatibility and colour revisions.
- Official `.hmod` check passes. Packaging is deterministic and every payload
  matches its source. The installer fixture preserves unrelated mods/bindings
  and retains the retired archive outside the launcher's mod filter.
- The launcher builds the actual installed archive against the signed prebuilt
  engine. All **15** declared injections compile. The Mixins plan/apply audit
  restores the original generated function mirrors, and pinned source hashes
  and original checkout snapshots remain unchanged. The SDK's generated native
  entry appended to the mod library is checked separately.
- A real disposable SDK-test world was opened using the user's installed Nightly
  and prepared resources. The live map/LOD view and Russian overlays were captured;
  GUI entry subscriptions were corrected after the initial invisible-overlay run.
  The user also confirmed that the migrated mod works in this live instance.
  These are functional checks, not a controlled performance benchmark.
- Five base SDK language catalogs and their regional aliases ship with the mod.
  The original shared data directory is retained; testing writes only its owned
  instance/cache state, not existing player worlds.
- Rust 1.95 was removed after validation on 1.99.1. Toolchain pins and CI now use
  1.99.1. The updated GitHub workflows have not been executed remotely yet.

Release archive: `minimap_worldmap_waypoints_reworked-0.7.0.hmod`, **371,179 bytes**,
SHA-256 `e467da230b56a6a3e04ff284d822a215c2882ca0955f5a62283190e37a4501e0`.
Both author signatures verify, and the pinned official package checker reports
`signed: true`. Final template, native build/AST staging and SDK runtime tests
were repeated on these exact archive bytes before publication.

The old 18 renderer/UI and nine binding-widget fixtures are archived under
`tests/legacy_adapter/`; they are not modern SDK passes. macOS/Windows execution,
combinations with other mods and exhaustive visual biome/FPS checks remain
unverified. The optional upstream catalog-discovery command failed its path
normalizer; the validated normal build route does not use it. See
[FORMAT_MIGRATION.md](FORMAT_MIGRATION.md).

## Pre-migration development on the legacy pin — 2026-11-18

Development sources on top of `bb99f45`; the published 0.6.1 artifact below is
unchanged. Validation uses Linux/Rust 1.95.0 and the same pinned Horizon
`9f42064` / Mixins `d9c83d7` sources.

- Workspace fmt, clippy with warnings denied and locked offline tests pass:
  115 runtime tests plus one source-audit test, with three benchmarks ignored.
  Changed injected sources pass direct rustfmt checks.
- Final native client check and 115 injected runtime tests pass; all 18 client
  adapter/UI tests and nine binding UI tests pass. At that stage, module payloads
  matched the then-current sources.
- Added regressions verify bounded read-only catalog discovery, recovering the
  second checked header, asynchronous name resolution, refusing busy/missing/
  uninitialized/mismatched files, preservation of future formats and canonical
  terrain, durable upgrade offers, and image rebuild resumption after reopen.
- Colour regressions cover cold natural surfaces/canopies, preserving supplied
  ice/snow/artificial colours, shared water opacity, water without a known floor,
  one-time palette upgrades, partial fallback coverage and later cell updates.
- Native UI fixtures check small viewport layout, bounded icon input, biome
  climate at low/high elevation and fixed-world-radius mangrove water blending.
  The biome test uses generated fixture data, not a live-world visual capture.
- Waypoint-label regressions cover Cyrillic initials, similar/different colours,
  world/dimension separation, skull exclusion, colour changes, renames, removal,
  preference persistence/merging/reset and the 3D popup's expanded-marker gap.
- Template integration exercises the new settings-button dispatch. Deterministic
  AST staging audits the original checkout and changes only planned ASTs.

That earlier run had no live-game screenshot/GPU/FPS run, macOS/Windows execution
or newer-Horizon compatibility validation. Snow/ice inferred from incomplete LOD
is approximate. Existing historical colours can only be refreshed where new
Horizon samples are available; canonical detailed terrain remains authoritative.
Compression, deletion and canonical-format conversion are not implemented.
These earlier results apply only to the pinned legacy native integration.
The modern SDK validation is recorded above.

## 0.6.1 — distant LOD and visual streaming, 2026-11-17

Local Linux validation with Rust 1.95.0, pinned Horizon `9f42064` and Mixins
`d9c83d7`:

- Workspace fmt, clippy with warnings denied and locked offline tests pass:
  103 runtime tests and one source-audit test; three manual benchmarks ignored.
  Direct rustfmt checks pass for the changed injected client/LOD/test sources.
- Final native client check, template integration and deterministic AST staging
  pass. The original pinned Horizon checkout remains unchanged; only planned
  AST changes are present in the ignored export.
- Official registry review against the previous PR head reports no errors and
  one new version. Its package/signature check passes. A focused index build
  validates all four version signatures and all seven gallery images; this is
  not a full upstream registry build or a newest-Nightly compatibility claim.
- Runtime tests inside the pinned native client pass (103, three benchmarks
  ignored). All 15 separate client adapter tests and nine binding UI tests pass.
- Regressions cover snapshot dedup after off-screen RAM eviction, visible coarse
  LOD priority, coverage-aware reduction and known void, negative coordinates,
  persisted-image reopen without canonical payload loading, interrupted dirty
  checkpoints, older-writer generation mismatch, damaged derived-image repair,
  target-zoom prefetch, metadata probes without atlas invalidation, atlas
  assembly without disk reads and ready-page coverage after payload eviction.
- Packaging twice produces identical bytes. Every archived Rust/TOML source
  matches the working tree. Official package check reports `ok: true`,
  `signed: true`; minisign and detached GPG verification pass.
- Archive: `minimap_worldmap_waypoints_reworked-0.6.1.hnmod`, 168,781 bytes;
  SHA-256 `bc28471909a02514f81b035871bf6c4b774c361ae26330e57494b3aa6c9d4ed5`.
  Signatures use the existing minisign key and original GPG key.
- The supplied long-distance screenshot is 2560×1440, 884,773 bytes, copied
  unchanged into the registry assets and referenced in README and the gallery.
  It is an illustration, not evidence of measured frame pacing in this release.

The release-mode persistent-zoom fixture (4096 canonical tiles, four LOD sources)
measured 8.354 ms first preview, 256.126 ms initial backfill, 8.176 ms reopen,
4.693 ms target prefetch and 0.850 ms zoom-frame assembly, using two pages.
Reproduce with
`cargo test --release --locked --offline benchmark_persistent_zoom -- --ignored --nocapture`.
These synthetic CPU timings use warm OS file cache and exclude GPU execution,
real cold-disk latency and FPS. No live-game performance capture or macOS/Windows
execution was performed. Existing cache migration/backfill is asynchronous;
unavailable game terrain and slow disk operations can still delay new detail.

Older sections below describe their own source snapshots and limits at the time;
they are not claims about the current streaming path or release archive.

## Incremental map pages and worker pipeline — 2026-11-16

Development validation on Linux, pinned Horizon `9f42064` and Mixins `d9c83d7`:

- Workspace fmt, clippy with warnings denied and locked offline tests: pass
  (95 runtime tests, one source-audit test; two manual CPU benchmarks ignored).
  Injected client/page support sources also pass direct rustfmt checks.
- Template integration and deterministic AST staging/source audit: pass. The
  original sparse Horizon checkout remains unchanged; new HUD source hashes
  are checked against the pinned export, without materializing checkout files.
- Final native client check and runtime tests: pass (95 passed, two manual
  benchmarks ignored). Separate native filters: all 13 client adapter
  tests and all nine binding UI tests pass, including ordered picture runs and
  release of frame references.
- Coverage includes stable slot positions, dirty relief neighbours, GPU pages
  beyond 4096 tiles, unchanged page identity, disk versions across commit and
  RAM eviction, unreadable detail retaining valid LOD, bounded predictive
  coverage, stale sessions and camera publication during blocked sampling.
- Official package check: pass for the unsigned development
  `target/minimap_worldmap_waypoints_reworked-0.6.0.hnmod`, 157,773 bytes; SHA-256
  `cc515ab1edc1e4110aa879435b10271a4c5b7af22d88d51255bfef1dc0864f5f`.
  The archive includes the new public GUI page support module and matches the
  Rust/TOML sources at that validation. The manifest still says 0.6.0; this is not a signed
  release or a registry update.

The optimized 8192-tile fixture measured 45.250 ms for initial preparation,
10.230 ms for unchanged reuse and 12.454 ms for one edit (three shaded tiles,
one replaced page). Concurrent background checks were active. These are CPU
diagnostics, not controlled GPU/FPS measurements. Reproduce with
`cargo test --release --locked --offline benchmark_incremental_atlas_pages -- --ignored --nocapture`.
The profiling log summarizer was exercised with real fixture output and checked
for additive counts/bytes and worst-window percentiles, without averaging p95.

Native checks use `CARGO_INCREMENTAL=0`. No live-game GPU capture, real cold-disk
latency profile or macOS/Windows run was performed. Visual admission is bounded;
oversized views retain raster fallback. Full disk-index metadata/rewrite costs,
persistent overview and container management remain subsequent work, as listed
in PERFORMANCE.md. Schema 2 bytes and player resources are unchanged.

## Test source separation — 2026-11-16

Validated on Linux against pinned Horizon `9f42064` and Mixins `d9c83d7`:

- `cargo fmt --all --check`, workspace clippy with warnings denied, and locked
  offline workspace tests: pass (88 runtime tests, one source-audit test,
  one manual benchmark ignored).
- Template integration and full deterministic AST staging: pass. Repeated
  staging preserves bytes and mtimes; the original Horizon checkout is unchanged.
- Native client check and runtime tests: pass (88 passed, one manual benchmark
  ignored). Separate native test filters exercise all 12 client rendering tests
  and all nine binding UI tests: pass.
- Official package check: pass for the unsigned development package
  `target/minimap_worldmap_waypoints_reworked-0.6.0.hnmod` (147,219 bytes; SHA-256
  `ed932e48f02b69c30d3e5bf53b21bb7378c52ea0c98c95affefe35bd79447864`).
  All archived Rust and TOML files match the sources at that validation,
  including the six test support modules. This is not a new signed release.

Native checks used `CARGO_INCREMENTAL=0`. No live-game or macOS/Windows
validation was performed for this refactor.

## Unreleased rendering performance — 2026-11-14

Development changes against pinned Horizon `9f42064` and Mixins `d9c83d7`:

- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (88 runtime tests, one source-audit test, one manual benchmark ignored).
- Template integration and deterministic AST staging: pass; the original
  checkout is unchanged. Native client check: pass. Final runtime tests
  inside the pinned client: 88 passed, one benchmark ignored.
- Regression coverage includes rotated minimap UVs/clipping, texture reuse while
  rotating/following, reconstruction from partial uploads, ordered LRU eviction,
  disk LOD cursor reuse, paging under limited RAM and more than 4,096 entries.
- Official package check: pass for the separate, unsigned development artifact
  `target/minimap_worldmap_waypoints_reworked-0.6.0-performance-dev.hnmod`.
  Size 141,310 bytes; SHA-256
  `6410547ccdfbcdd31f33b1eb3108a310e6bf962aa05ce546dd880b08cf3e7f50`.
  The archived runtime and adapter match the sources at that validation. It
  retains the 0.6.0 manifest version and is not the signed release documented below.

Full native test compilation initially exhausted local disk space; the final
successful run disabled incremental compilation. No live-game GPU/FPS or
macOS/Windows validation was performed. Persistent overview levels, GPU paging
beyond the shared slot and removal of the oversized-view CPU fallback are still
outstanding; this is not completion of the large-history design.

## 0.6.0 — signed release validation, 2026-11-14

Validated on Linux with Rust 1.95.0 against the unchanged Horizon Nightly
2026-11-13 (`9f42064c11efe7ef3e5ed2baad7ddc2a3b36eea0`) and Horizon Mixins
`d9c83d7096b7ea5b83678da2efdfd6161f74997e` (schema 6).

- Formatting and clippy with warnings denied: pass.
- Locked offline workspace tests: 83 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- Template integration, full source audit and deterministic AST staging: pass;
  the original Horizon checkout and its existing changes are preserved.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 83 passed, one benchmark ignored.
- Packaging twice produces identical bytes and SHA-256.
- Official `cargo horizon-mod check` with the pinned minisign public key and
  `.minisig`: `ok: true`, `signed: true`.
- GPG signatures of the package, SHA256SUMS and minisign public key: verified
  using the original key `9FDE42EE71F7AB70D1767C13215D4C2574068FCC`.
- Artifact: `minimap_worldmap_waypoints_reworked-0.6.0.hnmod`, 137,165 bytes.
  SHA-256: `7892716e30548682f85ea907d41c784d7722bbc65d3ddf53b62574aa49e95a7d`.

No new live-game visual review, FPS profiling or macOS/Windows run was performed.
Publishing the release does not change the Horizon registry entry or its owners.

## 0.6.0 pre-release — 3D-waypoint labels on hover, 2026-11-14

Validated on Linux with Rust 1.95.0 against the unchanged Horizon Nightly
2026-11-13 (`9f42064`) and Horizon Mixins `d9c83d7` pins.

- A 3D waypoint's label is drawn only while the crosshair (the screen centre in
  the 3D view) is over its marker, when **3D labels only on hover** is on
  (default). The toggle restores always-on labels.
- `cargo fmt --all --check` and clippy with warnings denied: pass; injected
  adapter/helper files are rustfmt-clean.
- Locked offline workspace tests: 82 runtime tests and one source-audit test
  passed; one manual benchmark ignored. The new `labels_on_hover` setting has a
  round-trip/toggle/reset regression.
- `python3 tools/test_template.py` and `python3 tools/test_stage.py`: pass, with
  the settings list now 19 rows.
- Actual pinned Horizon client check: pass; runtime tests inside the pinned
  client: 82 passed, one benchmark ignored.

No live-game launch was performed; the hover check is type-checked and unit
tested, not reviewed interactively.

## 0.6.0 pre-release — 3D-waypoint camera fix, 2026-11-13

Validated on Linux with Rust 1.95.0 against the unchanged Horizon Nightly
2026-11-13 (`9f42064`) and Horizon Mixins `d9c83d7` pins.

- The 3D markers were never drawn because `native_camera` returns `None` for an
  injection-only mod (it is computed only when a trait mod is registered in
  `mod_api::mods`). `world_camera` reads the same camera the renderer uses:
  `view.position`, `view.y_rot`/`x_rot`, the bob and spin matrices, and
  `fov_degrees` (so the marker follows the FOV/zoom setting). It is rebuilt from
  the client's own view state, so it renders through walls without a trait mod.
- `cargo fmt --all --check` and clippy with warnings denied: pass; the injected
  adapter/helper files are also rustfmt-clean.
- Locked offline workspace tests: 81 runtime tests and one source-audit test
  passed; one manual benchmark ignored. New client-side regressions project a
  waypoint onto the screen, check that a narrower FOV moves it further from the
  centre, and check that the projection lands at the same relative position at
  1920×1080 and 3840×2160.
- `python3 tools/test_template.py` and `python3 tools/test_stage.py`: pass.
- Actual pinned Horizon client check: pass; runtime tests inside the pinned
  client: 81 passed, one benchmark ignored.

No live-game launch was performed; the projection is verified by unit tests, not
an interactive session.

## 0.6.0 pre-release — map direction letters, 2026-11-13

Validated on Linux with Rust 1.95.0 against the unchanged Horizon Nightly
2026-11-13 (`9f42064`) and Horizon Mixins `d9c83d7` pins.

- The eight direction labels are drawn at the inner edge of both maps as opaque
  HUD text over a dark backing, rotated by the map's angle so the north marker
  tracks true north. The large map keeps them clear of the dimension tabs and
  the coordinate footer.
- `cargo fmt --all --check` and clippy with warnings denied: pass.
- Locked offline workspace tests: 81 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- New regressions cover the `directions`/`direction_style` settings round-trip,
  toggle and reset, and the widened edit mask (`touched` is now `u32`).
- `python3 tools/test_template.py`: pass, with the settings list now 18 rows.
- `python3 tools/test_stage.py --horizon ../horizon`: pass; original checkout
  unchanged, only planned ASTs differ.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 81 passed, one benchmark ignored.

No live-game launch or visual review of the compass letters (including their
rotation on a rotating minimap) was performed; placement is exercised by the
type-checked renderer, not an interactive session.

## 0.6.0 pre-release — 3D-world waypoint markers and per-point visibility, 2026-11-13

Validated on Linux with Rust 1.95.0 against the unchanged Horizon Nightly
2026-11-13 (`9f42064`) and Horizon Mixins `d9c83d7` pins.

- 3D-world markers are drawn in the HUD overlay pass, so they render through
  walls on the GPU (flat-colour quads plus the cached font atlas) without a
  per-frame image upload. The label is composed only when the selected style
  asks for it.
- `cargo fmt --all --check` and clippy with warnings denied: pass.
- Locked offline workspace tests: 80 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- New regressions cover the `world_waypoints`/`world_waypoint_style` settings
  round-trip, toggle and reset; the `waypoint_v5` `show_3d` field round-trip;
  legacy `v2`–`v4` records defaulting to visible; and per-point 3D toggling
  persisting across a controller reopen.
- `python3 tools/test_template.py`: pass, with the settings list now 16 rows.
- `python3 tools/test_stage.py --horizon ../horizon`: pass; original checkout
  unchanged, only planned ASTs differ.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 80 passed, one benchmark ignored.

No live-game launch, visual review of the 3D markers or macOS/Windows run was
performed. The marker style and per-point toggles are exercised by unit tests
and the injected-client build, not by an interactive session.

## 0.6.0 pre-release — Horizon Nightly 2026-11-13 compatibility, 2026-11-13

Validated on Linux with Rust 1.95.0 against Horizon Nightly 2026-11-13
(`9f42064c11efe7ef3e5ed2baad7ddc2a3b36eea0`) and the unchanged Horizon Mixins
`d9c83d7096b7ea5b83678da2efdfd6161f74997e` (schema 6).

- `compatibility.json` and the bundle manifest now pin `9f42064`; the
  `source_sha256` entries were regenerated for `game.rs`, `native_hooks.rs`,
  `options_ui.rs`, `lod.rs` and `ui.rs`.
- Injection targets follow Horizon's module split: the application `exiting`
  hook is in `game::window_handler`, `forget_atlas_slots` is in
  `game::render_settings`, and `native_rows` is in `options_ui_pages`. The
  focused fixture in `tools/test_template.py` mirrors that layout.
- `cargo fmt --all --check` and clippy with warnings denied: pass.
- Locked offline workspace tests: 77 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- `python3 tools/test_template.py`: pass, including actual hooks and runtime on
  the client fixture, deterministic staging and missing-target rejection.
- `python3 tools/test_stage.py --horizon ../horizon`: pass; the original
  checkout is unchanged and only planned ASTs differ.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 77 passed, one benchmark ignored.
- `python3 tools/package.py` twice: byte-identical, 130,510 bytes, SHA-256
  `15b866a8925aabf41bbcdfafb3e7809d36318486030b12ac2c881aa41f259565`.
- Official `cargo horizon-mod check`: accepted, reporting
  `native-1/9f42064c11efe7ef3e5ed2baad7ddc2a3b36eea0/d9c83d7...` for 26.3.
  The package is unsigned and is a local development artifact.

No live-game launch, FPS profiling, macOS/Windows run or new gameplay check was
performed for this compatibility update. The launcher was not driven here; the
supported claim is the pinned-source build and the checks above.

## 0.6.0 pre-release — persistent map container, 2026-11-12

Validated on Linux with Rust 1.95.0. Horizon and Mixins revisions are unchanged;
`compatibility.json` additionally checks the pinned renderer `ui.rs` because the
RAM slider uses a new declarative HEAD hook there.

- `cargo fmt --all --check`, clippy with warnings denied, and `git diff --check`:
  pass. Injected adapter/helper files were also formatted with Rustfmt.
- Locked offline workspace tests: 75 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- New regressions cover disk reopen, multiple index pages, record checksums,
  unknown schema and mismatched identity rejection, safe reuse of old extents,
  short writes in data/index/root phases, retained pending bytes after failure,
  and sampling pause. Unknown world identities are verified to use RAM without
  creating an unscoped cache directory. Process tests cover simultaneous first creation, busy,
  independent worlds, abrupt owner death and reacquisition.
- Service tests flush on dimension change, verify that the old tile's Weak
  reference expires, reopen a fresh service from the disk file and recover the
  same terrain. Separate cases preserve layer Y, LOD, biomes and portals, and
  page a wide view without exceeding the synthetic payload budget.
- Template integration and deterministic AST staging/source audit: pass;
  the original Horizon checkout and its existing changes were preserved.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 75 passed, one benchmark ignored.
- The actual renderer's cache-slider mouse/drag/release test: one passed.
- Source package passes official `cargo horizon-mod check`; it is an unsigned
  local development artifact, not a published release.
  Final archive: 130006 bytes; SHA-256
  `dd209a47b1faf722fa47989005faa6410dd8a7e98fbb0f33f17f773f9448ace6`.
  All 29 bundled source/manifest files match the working tree.

The RAM setting budgets terrain payloads, the read LRU and pending record bytes;
index metadata, input snapshots and current display/GPU snapshots are extra.
The index currently materializes both roots' key/reference metadata and rewrites
its pages at commit. Very large cache metadata, slow-disk latency and live FPS
have not been profiled. Raw codec 0 is implemented; Zstd, transactional manager
operations, compaction, full vertical pages and physical unlink are not claimed.
No live game window, power-loss hardware test, macOS/Windows run or network-FS
qualification was performed. See `CONTAINER.md` for the format and limits.

## 0.6.0 pre-release — death waypoints and persistent biome samples, 2026-11-12

Validated on Linux with Rust 1.95.0 and the unchanged compatibility pins.

- Formatting and clippy with warnings denied: pass.
- Locked offline workspace tests: 59 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- New regressions cover death-waypoint settings and reset, numbered black skull
  points, rejection of duplicates, three-dimensional reach, and biome samples
  surviving a controller reopen. Older `v2`/`v3` records load as letter points
  without a biome.
- Template integration, full source audit and deterministic AST staging: pass;
  the original Horizon checkout and its existing changes are preserved.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 59 passed, one benchmark ignored;
  injected client adapter tests: 10 passed.
- Live death, respawn and proximity pickup were not exercised in-game. Visual
  review of the skull marker, FPS profiling and macOS/Windows runs were not
  performed.

## 0.5.1 — signed release validation, 2026-11-11

Validated on Linux with Rust 1.95.0 and the unchanged compatibility pins.

- Formatting and clippy with warnings denied: pass.
- Locked offline workspace tests: 55 runtime tests and one source-audit test
  passed; one manual benchmark ignored.
- Template integration, full source audit and deterministic AST staging: pass;
  the original Horizon checkout and its existing changes are preserved.
- Actual pinned Horizon client check: pass.
- Runtime tests inside the pinned client: 55 passed, one benchmark ignored.
- Packaging twice produces identical bytes and SHA-256.
- Official `cargo horizon-mod check` with the pinned minisign public key and
  `.minisig`: `ok: true`, `signed: true`.
- GPG signatures of the package, SHA256SUMS and minisign public key: verified
  using the original key `9FDE42EE71F7AB70D1767C13215D4C2574068FCC`.
- Artifact: `minimap_worldmap_waypoints_reworked-0.5.1.hnmod`, 106,415 bytes.
  SHA-256: `12420822b03b9584cc970eb3ae7e4924eb9b07b1c3f5df4c9a48614072913ad7`.

No new live-game visual review, FPS profiling or macOS/Windows run was performed.
Publishing the release does not change the Horizon registry entry or its owners.


## 0.5.0 — release validation, 2026-11-10

Validated on Linux with Rust 1.95.0 and the unchanged Horizon/Mixins pins in
`compatibility.json`. Historical checks below describe pre-release snapshots;
their older package sizes and hashes do not identify the release artifact.

- Formatting and clippy with warnings denied: pass.
- Locked offline workspace tests: pass (55 runtime tests, one ignored manual
  benchmark, one source-audit test).
- Regressions cover retained detailed biome names after chunk unload, negative
  chunk coordinates, dimension/layer isolation, missing and updated resamples,
  immutable coverage snapshots, and water-surface versus cave biome sampling.
- World, actual-render/LOD and chunk-render borders are drawn in world-border
  style; the chunk border follows full chunk edges and its slack. Labels appear
  only while hovering a border. Right-click outlines the hovered chunk and
  region, and the information card reports the LOD quality level and stride.
- 3D-world waypoints are drawn in the final GUI overlay with their coloured
  marker, name and distance, through walls and only in their dimension.
- Template integration, deterministic AST staging and full source audit: pass;
  the original Horizon checkout remains unchanged.
- Actual pinned Horizon client check: pass without warnings.
- Runtime tests inside the pinned client: pass (55 tests); injected client
  adapter tests pass (9).
- Reproducible source-only package and official package check: pass.
  Artifact: `minimap_worldmap_waypoints_reworked-0.5.0.hnmod`, 103,330 bytes.
  SHA-256: `41969c9bdfc128b6e995784060d68c01ceda2987e9476f08f7a52dc36e6cfce0`.
- Local launcher also compiled the installed package on the user's existing
  `fdc87ae` base in the performance profile. This is a compilation check,
  not an additional supported-revision or gameplay claim.

Biome and terrain history remains in RAM for the current connection. Disconnect
clears it. Previously unknown biome data requires another visit to a loaded
chunk. No live-game visual review, FPS profiling, macOS/Windows run or registry
publication was performed for this release.

## Pre-release snapshot — zoom stripes and fixed source detail, 2026-11-10

- Removed zoom-dependent atlas levels and the distant-smoothing setting;
  legacy preferences load without restoring that behavior.
- Texture publication now uses immutable snapshot identity and commits the
  matching geometry only after the upload succeeds. Resource invalidation
  discards the displayed frame and forces its next upload.
- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (53 runtime tests, one ignored manual benchmark; one source-audit test).
- New regressions cover same-size atlases with different slot layouts, failed
  uploads, repeated zoom, atlas/raster transitions, resource invalidation, and
  unchanged detailed/LOD texels through zoom and atlas repacking.
- Template integration: pass. Pinned Horizon client check: pass without warnings.
- All 53 runtime tests pass inside the pinned client; nine client UI tests pass.
  Deterministic AST staging and full source audit pass; the original Horizon
  checkout remains unchanged.
- Official package check: pass. Local source bundle: 98,052 bytes; SHA-256
  `6c2d8a04f929338902ce7efe2331c2bf792b180440d00ab33ae4a0f8eb58af26`.

No live-game visual review, FPS profiling or macOS/Windows run was performed.
The existing raster fallback remains limited to a 1024-pixel image side when
visible terrain exceeds the shared GPU slot; it samples original terrain without
zoom-dependent averaging. These checks were recorded before the 0.5.0 release.

## Pre-release snapshot — biome blending, water and fluid hover, 2026-11-10

- Hovering a detailed water or lava column reports its surface Y first and the
  lowest liquid Y in parentheses, in the world-map footer, the point menu title
  and the information card.
- Water follows the biome water colour; lily pads use the biome grass colour;
  vines use the biome foliage colour, removing the bright grass-green vines in
  swamps.
- Grass, foliage and water tints are averaged over a small radius on detailed
  tiles; LOD tiles blend the neighbouring 16×16 samples. Biome borders therefore
  fade rather than switching in hard bands.
- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (52 runtime tests, one ignored manual benchmark; one source-audit test).
- Template integration, deterministic AST staging and full source audit: pass.
  The original Horizon checkout is unchanged.
- Actual pinned Horizon client check: pass without warnings. Runtime tests pass
  in the pinned client (52); injected client adapter tests pass (9).
- No live-game visual review, FPS profiling or macOS/Windows run was performed.

## Pre-release snapshot — real leaf colours, 2026-11-09

- Leaf states get their map colour from the game's own block sprites: the mean
  texture colour is multiplied by the state's `TintSource`. Oak, jungle, acacia,
  dark oak and mangrove therefore follow the biome foliage colour; birch and
  spruce use the mesher's fixed shades (distinct from oak); cherry, pale oak and
  azalea keep their untinted texture colours. Resource-pack textures are read
  and the palette refreshes with `native_block_sprites_version`.
- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (52 runtime tests, one ignored manual benchmark; one source-audit test).
- Template integration, deterministic AST staging and full source audit: pass.
  The original Horizon checkout is unchanged.
- Actual pinned Horizon client check: pass without warnings. Runtime tests pass
  in the pinned client (52); injected client adapter tests pass (7, including
  texture-tint multiplication and colour-swatch layout).
- No live-game visual review, FPS profiling or macOS/Windows run was performed.

## Pre-release snapshot — waypoint colours and compact map footer, 2026-11-09

- World-map cursor and Nether coordinates share one footer line; the biome
  keeps its own line.
- Waypoints gained a persisted `0xRRGGBB` colour chosen from an eight-colour
  palette in the create/edit form. `waypoint_v2` records load with the default
  gold and migrate to `waypoint_v3`; map and HUD markers, list initials and
  hover labels use the selected colour.
- Waypoint rows show the dimension icon beside its text and the biome beside
  the name. The Edit action renames a waypoint and changes its colour.
- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (52 runtime tests, one ignored manual benchmark; one source-audit test).
- Template integration, deterministic AST staging and full source audit: pass.
  The original Horizon checkout is unchanged.
- Actual pinned Horizon client check: pass without warnings; the injected
  runtime tests pass inside the pinned client (52 tests).
- No live-game visual review, FPS profiling or macOS/Windows run was performed.

## Pre-release snapshot — biome-tinted grass, 2026-11-09

- Grass blocks on detailed and LOD map tiles now use the biome's grass tint,
  with the block's ordinary map colour as the fallback for unknown biomes.
- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (51 runtime tests, one ignored manual benchmark; one source-audit test).
- Template integration, deterministic AST staging and full source audit: pass.
  The original Horizon checkout is unchanged.
- Actual pinned Horizon client check: pass without warnings; the injected
  runtime tests pass inside the pinned client (51 tests).
- No live-game visual review, FPS profiling or macOS/Windows run was performed.

## Pre-release snapshot — stable LOD retention and zoom quality, 2026-11-09

- Formatting and clippy with warnings denied: pass.
- Locked offline runtime tests: 50 passed; one manual benchmark ignored.
  Source-audit regression: one passed.
- Pinned Horizon client check: pass without warnings.
- All 50 runtime tests also pass inside the pinned Horizon client.
- Template integration and deterministic AST staging/source audit: pass;
  the original Horizon checkout remains unchanged.
- Five injected client UI tests: pass, including holding the displayed map
  camera inside the uploaded atlas while the next coverage area is prepared.
- Official package check and byte-reproducible packaging: pass. Local source
  bundle: 92,062 bytes; SHA-256
  `32ef5c88434f6a230d4cb29f8dcc6446b095b4ffc7cace75579a98fdcca8f4d4`.

Regressions cover retention beyond the former terrain budgets, camera/source
changes, finest available LOD height and biome metadata, unchanged original LOD
texels at every mip level, and raster fallback beyond GPU atlas capacity.
Terrain RAM is temporarily uncapped until the persistent cache container exists;
bounded work queues and waypoint limits remain. The earlier bounded-eviction
behavior described below has been superseded.

No live-game visual review, FPS profiling or macOS/Windows run was performed.
These checks were recorded before the 0.5.0 release.

## Pre-release snapshot — RAM LOD and full-viewport map, 2026-11-09

- Formatting and clippy with warnings denied: pass.
- Locked offline workspace tests: pass (47 runtime tests, one source-audit test;
  one manual benchmark ignored).
- Template integration, deterministic AST staging and full source audit: pass.
  The original Horizon checkout is unchanged. Public module visibility is
  accepted only when explicitly declared by the Mixins plan; undeclared public
  visibility remains rejected.
- Actual pinned Horizon client check and runtime tests: pass (47 tests).
- Four client adapter tests: pass, including full-viewport map geometry and
  overlay hit testing.
- Official package check and byte-reproducible packaging: pass. Local source
  bundle: 88,933 bytes; SHA-256
  `263635b6c336a159d0997ac6439e55cab4f0fc0c2bfb6490b9a2f81a921204fe`.

New regressions cover real LOD footprint/stride preservation, negative chunk and
region boundaries, unknown portions of partial footprints, detailed known void
masking LOD in both renderers, finer LOD priority, filling unknown cells from new
CPU snapshots, bounded eviction and late jobs crossing world/session resets.
The CPU adapter reads only Horizon's existing surface columns. It does not fetch
or generate extra terrain, interpret surface spans as caves, or record visits.
No live-game visual review, FPS profiling or macOS/Windows run was performed.
These changes are local and have not been pushed or published.

## 0.5.0 — local validation, 2026-11-09

Local Linux, Rust 1.95.0, unchanged pinned Horizon and Mixins revisions.

- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (40 tests; one manual benchmark ignored).
- Template integration: pass, including German regional variants and the
  coordinate settings alongside the existing language and persistence checks.
- Deterministic staging and source audit: pass; original checkout unchanged.
- Actual Horizon client check and runtime tests: pass (40 tests).
- Four client adapter tests: pass, covering map header layout, waypoint layout,
  centering a selected waypoint across dimension transitions, preserved zoom,
  and the screens eligible for rendering without the world.
- Official package check and byte-reproducible packaging: pass.
  Source bundle: 79,909 bytes; SHA-256
  `f152cbb7f45fb09697d18009ad5d3c96428b9fbf144ba79c0f0ab5ae35ba8006`.

The new pictograms are original code-drawn assets. Waypoint biome samples live
only in the current connection's RAM and are collected from loaded chunks in
the player's actual dimension. Missing/custom biome icons use a question mark.
No live-game visual review, FPS measurement or macOS/Windows run was performed.
Registry review was not repeated for this pre-release snapshot.

## 0.4.1 — 2026-11-09

Local Linux, Rust 1.95.0, unchanged pinned Horizon and Mixins revisions.

- Formatting, clippy with warnings denied and locked offline workspace tests:
  pass (37 tests; one manual benchmark ignored).
- Template integration: pass, including English regional variants, Russian,
  French and Spanish regional variants, and settings preserved across switches.
- Deterministic staging and source audit: pass; original checkout unchanged.
- Real Horizon client check and runtime tests: pass (37 tests).
- Official `cargo horizon-mod check`: pass. Repeated packaging is byte-identical.
  Source bundle: 72,483 bytes; SHA-256
  `93b92a321377227840d5adbb21a21b968b0d4d124e8f64de3bffeccf9eada6f8`.
- Player heading regression covers cardinal directions, rotating minimaps and
  a viewport with unequal horizontal and vertical scales.

No live-game review or macOS/Windows run was performed for this release.
Registry review was not repeated for this release.

## 0.4.0 — 2026-11-08

- Standalone formatting, clippy (`-D warnings`) and locked offline tests: pass,
  36 tests plus one ignored manual benchmark.
- Official `cargo horizon-mod check`, registry review and registry file check:
  pass for the 68,514-byte source bundle, SHA-256
  `5d6423a3adfe6bb7b8634d922c5569202aeb1484fff4e9e155eedaf63d53bde6`.
- Fixture, deterministic staging, real Horizon check/test: pass (36 runtime tests, one manual benchmark ignored; source audit unchanged).

New regressions cover matching coordinates in two saves and a server, independent
rename/delete, reconnect/reload, namespace and escaped identity round-trips,
per-world limits without cross-world eviction, and idempotent deletion of legacy
unscoped waypoints while retaining preferences and scoped data. Legacy deletion
is the author's requested migration policy, not a guess at world ownership.
The release also includes the GPU map work and tests described below.
No live-game review or macOS/Windows run was performed for this release.

## GPU world-map development — 2026-11-08

Local Linux, Rust 1.95.0, same pinned Horizon/Mixins revisions.

- `cargo fmt --all --check`, clippy with warnings denied, and workspace tests:
  pass (32 tests; one manual benchmark ignored by default).
- `tools/test_template.py`: pass, including the new smoothing switch and saved
  preference.
- `tools/test_stage.py`: pass, deterministic AST staging and unchanged checkout.
- Real Horizon `check` and `test`: pass (32 runtime tests, one manual benchmark
  ignored; final test stage unchanged).
- Release CPU comparison: pass; see [PERFORMANCE.md](PERFORMANCE.md). This is not
  a GPU timing or game FPS measurement.
- Source package: 66,824 bytes, SHA-256
  `1a344896aa1245c4f7f16056de6908657a0260c6c6e1a915a5a351d70a500738`.

Added regressions compare atlas sampling against the old raster at fractional
positions, multiple zooms, negative coordinates, missing chunks, transparent
pixels, walls and neighbour-based relief. They also exercise atlas reuse across
camera movement, rebuilding after terrain changes, alpha-aware LOD without
cross-slot bleeding, LOD selection, and the smoothing default/toggle/reset.
No game window or GPU frame capture was run; live appearance/FPS and macOS/Windows
remain unverified. The original checkout and player resources were not edited.

## Earlier 0.3.1 development — 2026-11-08

Local Linux checks on Rust 1.95.0 against the pinned revisions below:

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | Pass |
| `cargo test --workspace --locked --offline` | Pass: 29 tests |
| `python3 tools/test_template.py` | Pass |
| `python3 tools/test_stage.py --horizon ../horizon` | Pass: plan-only AST changes, deterministic stage |
| `python3 tools/horizon.py check --horizon ../horizon` | Pass |
| `python3 tools/horizon.py test --horizon ../horizon` | Pass: 29 runtime tests |
| `python3 tools/package.py` | Pass: 63,055 bytes, SHA-256 `94e1028027bc2eda334528dab6422ab67c9bcd9ebf43a6eae434c1b7e0724197` |

No game window was launched here, so interactive smoothness, the hover menu,
biome readout, world-border and portal overlays, waypoint naming/manager screen,
HUD letters and cross-dimension marker placement are type-checked and
unit-tested but not verified live. The runtime tests cover translucent water and
glass compositing, depth-dependent water tint, hidden ground cover, neighbouring
chunk relief shading, transparent unknown terrain, portal recording, the eased
camera, settings/waypoint naming persistence, waypoint removal and the existing
settings failure paths.

## Release 0.1.0

Date: 2026-11-08. Linux, Rust 1.95.0, Python 3.12 in GitHub Actions.
Horizon: `2ebf00a0281c592f79191e76fce0e7d522c6f425` (Nightly 2026-11-07).
Horizon Mixins: `d9c83d7096b7ea5b83678da2efdfd6161f74997e` (schema 6).

[Full validation run](https://github.com/daniliammo/Minimap-Worldmap-and-waypoints-reworked/actions/runs/42462033254)
validates implementation and tooling commit `f15951383cbaa2275b5da203218769a3bb1b2356`.
Later release documentation changes do not alter the packaged sources.

| Check | Result |
| --- | --- |
| `cargo fmt --all --check` | Pass |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | Pass |
| `cargo test --workspace --locked --offline` | Pass: 7 runtime tests |
| `python3 tools/test_template.py` | Pass: actual hooks and runtime compiled and executed on a client fixture |
| `python3 tools/test_stage.py --horizon <pinned-checkout>` | Pass: full source audit, repeatable bytes/mtimes, original checkout unchanged |
| `python3 tools/horizon.py check --horizon <pinned-checkout>` | Pass: actual client executable and gameplay library type-check |
| `python3 tools/horizon.py test --horizon <pinned-checkout>` | Pass: all 7 runtime tests execute in the actual gameplay library |
| `python3 tools/package.py` twice | Pass: byte-identical source archives |
| Official `cargo horizon-mod check <bundle>` | Pass: native metadata and source bundle accepted |
| Local registry entry review/check and isolated index build | Pass: entry, version, hash and original icon accepted |

The current Horizon executable is a thin entry point. Native runtime tests must
run in `horizon-client --lib`; the tooling selects this target for the split
client and rejects a successful Cargo exit that ran zero passing tests.

## What is exercised

The seven runtime tests cover invalid settings, preferences round-trip, edits
made during asynchronous loading, viewport fitting, bounded notifications with
latest-state persistence, failed saves preserving prior files, and shutdown
flushing/retry. The fixture also exercises registration, seven live controls,
foreign mod IDs, disabling, server-window exclusion, another provider's occupied
minimap slot, and the original hook/exit bodies.

The source audit verifies the exact planned HEAD helpers and support module,
removes those additions, then compares normalized parsed source tokens. Optional
punctuation and layout are normalized with the transformer's formatter. Rust
files outside the planned target files remain byte-identical. Wrong revisions
and individually missing hooks are rejected before replacing the prior stage.
All game-source transformations use Horizon Mixins plan/apply.

## Artifact

`target/minimap_worldmap_waypoints_reworked-0.1.0.hnmod` — 23,422 bytes.

SHA-256: `ce92608a045f2deb146282ddd429f38ad88578f2bf1402485bbcfe3722f5e334`

The release archive is byte-identical to the successful CI artifact.

The bundle contains the five adapters, shared runtime, mixin manifest, native
metadata, GPL v3 text, upstream MIT notices, NOTICE and explicit permission for
Horizon registry reviewers to read and inspect the source. It is unsigned.

## Practical limits

Native checks use `--no-default-features`, two build jobs, no incremental
compilation and no debug information. No game window was launched; interactive
appearance, controls and live gameplay remain unverified. Windows/macOS and
combinations with other mods have not been validated. Upstream registry checks
with popular mods require maintainer staging and review.

The minimap uses Horizon's existing loaded-terrain renderer and automatic height
selection. World map, waypoints, persistent terrain history, LOD coverage,
rectangle shape and manual height layers remain planned. Existing saves,
prepared Minecraft resources and launcher installations were not changed.
