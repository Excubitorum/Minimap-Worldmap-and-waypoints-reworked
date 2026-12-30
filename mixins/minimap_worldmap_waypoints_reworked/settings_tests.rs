// SPDX-License-Identifier: GPL-3.0-only
// Shared standalone/SDK tests, expanded in the runtime's private scope.

#[cfg(test)]
macro_rules! define_tests {
    () => {
        mod tests {
            use super::*;
            use std::sync::atomic::{AtomicU64, Ordering};

            #[test]
            fn public_sdk_bindings_keep_physical_keys_modifiers_and_unbinding() {
                let map = Some(("key.keyboard.m", 2));
                let waypoints = Some(("key.mouse.right", 0));
                assert_eq!(bound_screen_request("key.keyboard.m", 2, map, waypoints), Some(ScreenRequest::Map));
                assert_eq!(bound_screen_request("key.keyboard.m", 0, map, waypoints), None);
                assert_eq!(bound_screen_request("key.keyboard.m", 2 | 16, map, waypoints), Some(ScreenRequest::Map));
                assert_eq!(bound_screen_request("key.keyboard.n", 2, map, waypoints), None);
                assert_eq!(bound_screen_request("key.mouse.right", 0, map, waypoints), Some(ScreenRequest::Waypoints));
                assert_eq!(bound_screen_request("key.keyboard.m", 2, None, waypoints), None);
                assert_eq!(bound_screen_request("key.mouse.right", 0, map, None), None);
                assert_eq!(bound_screen_request("key.keyboard.m", 2, map, map), Some(ScreenRequest::Map));
            }

            #[test]
            fn public_sdk_lifecycle_coalesces_both_invalidations_without_retaining_hosts() {
                let events = std::sync::Arc::new(ClientEvents::new());
                let other = events.clone();
                std::thread::spawn(move || {
                    other.resources_reloaded();
                    other.disconnected();
                    other.resources_reloaded();
                }).join().unwrap();
                assert_eq!(events.take(), PendingClientEvents { disconnected: true, resources_reloaded: true });
                assert_eq!(events.take(), PendingClientEvents::default());
                events.resources_reloaded();
                assert_eq!(events.take(), PendingClientEvents { disconnected: false, resources_reloaded: true });
            }

            #[test]
            fn public_sdk_preference_writes_keep_unrelated_values_and_persist_reset() {
                let defaults = Settings::default();
                let mut changed = defaults;
                changed.world_dimension = Dimension::Nether;
                changed.cache_ram_mib = 192;
                let writes = sdk_preference_updates(defaults, changed, false);
                assert_eq!(writes, vec![
                    ("world_dimension", changed.option_index(8).unwrap().to_string()),
                    ("cache_ram_mib", "192".into()),
                ]);
                assert!(sdk_preference_updates(changed, changed, false).is_empty());
                let reset = sdk_preference_updates(defaults, defaults, true);
                assert_eq!(reset.len(), SDK_SETTING_ROWS.len() + 1);
                assert!(reset.contains(&("cache_ram_mib", defaults.cache_ram_mib.to_string())));
                assert!(reset.contains(&("world_dimension", defaults.option_index(8).unwrap().to_string())));
                assert!(!reset.iter().any(|(key, _)| matches!(*key, "cache_manager" | "reset")));
            }

            #[test]
            fn public_sdk_world_keys_open_existing_caches_without_using_friend_labels() {
                assert_eq!(sdk_world_key(Some("Новый мир"), Some("local")).as_deref(), Some("save:Новый мир"));
                assert_eq!(sdk_world_key(None, Some("example.org:25565")).as_deref(), Some("server:example.org:25565"));
                for address in [None, Some(""), Some("local"), Some("Friend's world"), Some("Friend's world (name-****)")] {
                    assert_eq!(sdk_world_key(None, address), None);
                }
            }

            #[test]
            fn cache_scrollbar_drag_keeps_grab_point_and_reaches_both_ends() {
                let bar = ListScrollbar::new(42., 238., 5, 100, 37);
                for grab in [0., 3., bar.thumb_height - 1.] {
                    assert_eq!(bar.row_at(bar.thumb_top + grab, grab), 37);
                    assert_eq!(bar.row_at(-100., grab), 0);
                    assert_eq!(bar.row_at(1000., grab), 95);
                }
                let resized = ListScrollbar::new(42., 46., 1, 4, 95);
                assert_eq!(resized.row_at(resized.thumb_top + 2., 2.), 3);
                for count in [0, 3, 5] {
                    let bar = ListScrollbar::new(42., 238., 5, count, 37);
                    assert_eq!(bar.thumb_height, 238.);
                    assert_eq!(bar.thumb_top, 42.);
                    assert_eq!(bar.row_at(1000., 0.), 0);
                }
            }

            #[test]
            fn smooth_list_scrolling_accumulates_sub_row_events_and_clamps() {
                let mut scroll = ListScroll::default();
                for _ in 0..9 { scroll.scroll(-0.1, 11); }
                assert_eq!(scroll.offset(11), 0);
                scroll.scroll(-0.1, 11);
                assert_eq!(scroll.offset(11), 1);
                for _ in 0..10 { scroll.scroll(0.1, 11); }
                assert_eq!(scroll.offset(11), 0);
                scroll.scroll(1., 11);
                scroll.scroll(-0.5, 11);
                assert_eq!(scroll.offset(11), 0, "outward wheel motion must not accumulate at the edge");
                scroll.scroll(-0.5, 11);
                assert_eq!(scroll.offset(11), 1);
                scroll.scroll(f64::NEG_INFINITY, 11);
                scroll.scroll(f64::NAN, 11);
                assert_eq!(scroll.offset(11), 1);
                scroll.scroll(-f64::MAX, 11);
                assert_eq!(scroll.offset(11), 11);
                scroll.scroll(f64::MAX, 11);
                assert_eq!(scroll.offset(11), 0);
                scroll.page(true, 3, 11);
                scroll.page(true, 3, 11);
                assert_eq!(scroll.offset(11), 6);
                assert_eq!(scroll.offset(2), 2, "a refreshed or resized list clamps its view");
                scroll.page(false, 3, 2);
                assert_eq!(scroll.offset(2), 0);
                scroll.jump(usize::MAX, 11);
                assert_eq!(scroll.offset(11), 11);
                scroll.scroll(-1., 0);
                assert_eq!(scroll.offset(0), 0);
            }

            #[test]
            fn worker_diagnostics_translate_all_supported_languages_without_losing_error_identity() {
                let mut keys = std::collections::BTreeSet::new();
                for (english, translations) in MESSAGES {
                    assert!(keys.insert(*english), "duplicate message: {english}");
                    assert_eq!(message_for(Language::English, english), *english);
                    for (language, expected) in [Language::Russian, Language::French, Language::Spanish, Language::German].into_iter().zip(translations) {
                        assert!(!expected.is_empty());
                        assert_ne!(expected, english);
                        assert_eq!(message_for(language, english), *expected);
                    }
                }
                let raw = "Cannot open cache; sampling paused: unsupported container version";
                for language in [Language::Russian, Language::French, Language::Spanish, Language::German] {
                    let message = message_for(language, raw);
                    assert!(!message.contains("unsupported"));
                    assert!(!message.contains("Cannot open"));
                    assert!(!message_for(language, "Permission denied (os error 13)").contains("Permission"));
                    assert!(!message_for(language, "unknown platform diagnostic").contains("platform"));
                }
                assert_eq!(message_for(Language::English, raw), raw, "stored diagnostics remain stable for format detection");
            }

            fn read_profile(path: &Path) -> io::Result<(Settings, Vec<Waypoint>)> {
                read_profile_migration(path).map(|(settings, points, _, _)| (settings, points))
            }

            fn read_settings(path: &Path) -> io::Result<Settings> {
                read_profile(path).map(|profile| profile.0)
            }
            #[test]
            fn sdk_choices_cover_saved_preferences_and_reject_actions_and_bad_indices() {
                let mut keys=std::collections::BTreeSet::new();
                for (key,button) in SDK_SETTING_ROWS {
                    assert!(keys.insert(key));
                    let options=Settings::options(button);assert!(!options.is_empty()&&options.len()<=32);
                    for (index,option) in options.iter().enumerate() {
                        assert_eq!(option.option_index(button),Some(index));
                        assert_eq!(Settings::decode(&option.encode()),*option);
                        assert!(!option.option_label(button).unwrap().is_empty());
                        let mut selected=Settings{cache_ram_mib:173,..Settings::default()};
                        assert!(selected.select_option(button,index));
                        assert_eq!(selected.option_index(button),Some(index));assert_eq!(selected.cache_ram_mib,173);
                        let before=selected;assert!(!selected.select_option(button,options.len()));assert_eq!(selected,before);
                    }
                }
                for action in [6,18,19,37,usize::MAX] {assert!(Settings::options(action).is_empty());assert_eq!(Settings::default().option_index(action),None);}
            }
            #[test]
            fn changing_marker_variants_activates_the_shape_and_preserves_saved_choices() {
                use minimap::{ArrowStyle, PlayerMarkerKind, SpearStyle};
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                assert!(controller.set_option(23, 5));
                assert_eq!(controller.settings().player_marker, PlayerMarkerKind::Classic);

                assert!(controller.change_option(22, 1));
                assert_eq!(controller.settings().player_arrow, ArrowStyle::Spectral);
                assert_eq!(controller.settings().player_marker, PlayerMarkerKind::Arrow);

                assert!(controller.change_option(23, 5));
                let after = controller.settings();
                assert_eq!(after.player_spear, SpearStyle::Diamond);
                assert_eq!(after.player_arrow, ArrowStyle::Spectral);
                assert_eq!(after.player_marker, PlayerMarkerKind::Spear);
                let mut menu_values = after;
                assert!(menu_values.select_option(21, 1));
                assert_eq!(sdk_preference_updates(menu_values, after, false), vec![("player_marker", "2".into())]);

                assert!(controller.change_option(21, 0));
                assert!(!controller.change_option(23, 99));
                controller.shutdown();
                let saved = read_settings(&directory.join(SETTINGS_FILE)).unwrap();
                assert_eq!(saved.player_marker, PlayerMarkerKind::Classic);
                assert_eq!(saved.player_spear, SpearStyle::Diamond);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn sdk_choice_during_initial_load_preserves_other_preferences() {
                let directory=scratch();fs::create_dir_all(&directory).unwrap();
                fs::write(directory.join(SETTINGS_FILE),"size=256\ncache_ram_mib=173\nwaypoint_letters=one\n").unwrap();
                let controller=Controller::open(directory.clone());
                assert!(controller.set_option(20,1));assert!(!controller.set_option(20,3));assert!(!controller.set_option(19,0));
                controller.shutdown();
                let saved=read_settings(&directory.join(SETTINGS_FILE)).unwrap();
                assert_eq!(saved.size_px,256);assert_eq!(saved.cache_ram_mib,173);assert_eq!(saved.waypoint_letters,minimap::WaypointLetters::AnyColors);
                fs::remove_dir_all(directory).unwrap();
            }
            #[test]
            fn sdk_explicit_defaults_override_nondefault_preferences_during_initial_load() {
                let directory=scratch();fs::create_dir_all(&directory).unwrap();
                fs::write(directory.join(SETTINGS_FILE),"size=256\ncache_ram_mib=256\nwaypoint_letters=one\n").unwrap();
                let controller=Controller::open(directory.clone());
                controller.set_cache_ram_mib(64);assert!(controller.set_option(20,0));controller.shutdown();
                let saved=read_settings(&directory.join(SETTINGS_FILE)).unwrap();
                assert_eq!(saved.size_px,256);assert_eq!(saved.cache_ram_mib,64);assert_eq!(saved.waypoint_letters,minimap::WaypointLetters::SimilarColors);
                fs::remove_dir_all(directory).unwrap();
            }
            #[test]
            fn waypoint_initials_expand_for_collisions_in_the_selected_colour_scope() {
                use minimap::WaypointLetters::*;
                let a=point("save:a","  Ёлка");let mut b=point("save:a","ёжик");b.color=a.color^0x000504;
                assert_eq!(waypoint_labels(&[a.clone(),b.clone()],SimilarColors),vec!["ЁЛ","ЁЖ"]);
                assert_eq!(waypoint_labels(&[a.clone(),b.clone()],One),vec!["Ё","Ё"]);
                b.color=0xff0000;assert_eq!(waypoint_labels(&[a.clone(),b.clone()],SimilarColors),vec!["Ё","Ё"]);
                assert_eq!(waypoint_labels(&[a.clone(),b.clone()],AnyColors),vec!["ЁЛ","ЁЖ"]);
                b.world="save:b".into();assert_eq!(waypoint_labels(&[a.clone(),b.clone()],AnyColors),vec!["Ё","Ё"]);
                b.world=a.world.clone();b.dimension=Dimension::Nether;assert_eq!(waypoint_labels(&[a.clone(),b.clone()],AnyColors),vec!["Ё","Ё"]);
                b.dimension=a.dimension;b.icon=WaypointIcon::Skull;assert_eq!(waypoint_labels(&[a.clone(),b.clone()],AnyColors),vec!["Ё","Ё"]);
                b.icon=WaypointIcon::Letter;b.name="Ё".into();assert_eq!(waypoint_labels(&[a,b],AnyColors),vec!["ЁЛ","Ё"]);
                assert!(similar_waypoint_colors(0xff101020,0x00101020));
                assert!(similar_waypoint_colors(0,48));assert!(!similar_waypoint_colors(0,49));
            }
            #[test]
            fn waypoint_initials_setting_roundtrips_merges_and_resets() {
                use minimap::WaypointLetters;
                for mode in WaypointLetters::ALL {
                    let settings=Settings{waypoint_letters:mode,..Settings::default()};assert_eq!(Settings::decode(&settings.encode()),settings);
                }
                assert_eq!(Settings::decode("waypoint_letters=invalid").waypoint_letters,WaypointLetters::SimilarColors);
                let mut early=Settings::default();let mask=minimap::apply(&mut early,20);
                assert_eq!(early.waypoint_letters,WaypointLetters::AnyColors);
                let mut loaded=Settings::decode("size=256\ncache_ram_mib=128\nwaypoint_letters=one");minimap::merge(&mut loaded,early,mask);
                assert_eq!(loaded.waypoint_letters,WaypointLetters::AnyColors);assert_eq!(loaded.size_px,256);assert_eq!(loaded.cache_ram_mib,128);
                let reset=minimap::apply(&mut early,6);minimap::merge(&mut loaded,early,reset);assert_eq!(loaded,Settings::default());
            }

            static NEXT: AtomicU64 = AtomicU64::new(0);
            fn scratch() -> PathBuf {
                std::env::temp_dir().join(format!(
                    "minimap-test-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ))
            }

            #[test]
            fn settings_reject_invalid_sizes_zooms_and_boolean_values() {
                let settings = Settings::decode(
                    "size=65535\nzoom=NaN\nrotate=invalid\nshape=triangle\ncorner=unknown\nenabled=false",
                );
                assert_eq!(
                    settings,
                    Settings {
                        enabled: false,
                        ..Settings::default()
                    }
                );
                assert_eq!(Settings::decode(&settings.encode()), settings);
            }

            #[test]
            fn early_edits_merge_with_loaded_preferences_instead_of_resetting_them() {
                let mut loaded = Settings::decode("size=128\nshape=round\ncorner=bottom_right");
                let mut early = Settings::default();
                let mask = minimap::apply(&mut early, 0);
                minimap::merge(&mut loaded, early, mask);
                assert!(!loaded.enabled);
                assert!(loaded.round);
                assert_eq!(loaded.size_px, 128);
                assert_eq!(loaded.corner, minimap::Corner::BottomRight);
            }

            #[test]
            fn controller_flushes_queued_edits_and_reloads_them() {
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                controller.click(3);
                controller.click(4);
                controller.click(1);
                controller.shutdown();
                let saved = read_settings(&directory.join(SETTINGS_FILE)).unwrap();
                assert!(saved.round);
                assert_eq!(saved.blocks_per_pixel, 2.0);
                assert_eq!(saved.corner, minimap::Corner::BottomLeft);
                assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                assert_eq!(reopened.settings(), saved);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn cache_ram_slider_roundtrips_and_merges_early_edits() {
                let value = Settings::decode("cache_ram_mib=128");
                assert_eq!(Settings::decode(&value.encode()).cache_ram_mib, 128);
                assert_eq!(Settings::decode("cache_ram_mib=0").cache_ram_mib, 64);
                let mut loaded = Settings::decode("cache_ram_mib=256");
                let edited = Settings {
                    cache_ram_mib: 32,
                    ..Settings::default()
                };
                minimap::merge(&mut loaded, edited, 1 << 18);
                assert_eq!(loaded.cache_ram_mib, 32);
            }

            fn point(world: &str, name: &str) -> Waypoint {
                Waypoint {
                    world: world.into(),
                    dimension: Dimension::Overworld,
                    x: 10,
                    y: 64,
                    z: -5,
                    name: name.into(),
                    color: DEFAULT_WAYPOINT_COLOR,
                    icon: WaypointIcon::Letter,
                    biome: None,
                    show_3d: true,
                    temporary: false,
                }
            }

            #[test]
            fn world_and_server_waypoints_do_not_collide_and_survive_reconnect() {
                let directory = scratch();
                let a = waypoint_world(true, "World A").unwrap();
                let b = waypoint_world(true, "World B").unwrap();
                let server = waypoint_world(false, "World A").unwrap();
                let controller = Controller::open(directory.clone());
                for (world, name) in [(&a, "A"), (&b, "B"), (&server, "Server")] {
                    assert!(controller.add_waypoint(point(world, name)));
                }
                assert_eq!(controller.waypoints(&a), vec![point(&a, "A")]);
                assert_eq!(controller.waypoints(&b), vec![point(&b, "B")]);
                assert!(controller.update_waypoint(
                    &b,
                    Dimension::Overworld,
                    10,
                    -5,
                    "B renamed",
                    DEFAULT_WAYPOINT_COLOR
                ));
                assert!(controller.remove_waypoint(&server, Dimension::Overworld, 10, -5));
                assert_eq!(controller.waypoints(&a), vec![point(&a, "A")]);
                assert!(controller.waypoints("").is_empty());
                assert!(!controller.add_waypoint(point("", "unknown")));
                controller.shutdown();
                let reconnected = Controller::open(directory.clone());
                reconnected.shutdown();
                assert_eq!(reconnected.waypoints(&a), vec![point(&a, "A")]);
                assert_eq!(reconnected.waypoints(&b), vec![point(&b, "B renamed")]);
                assert!(reconnected.waypoints(&server).is_empty());
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn temporary_waypoints_last_until_the_game_closes() {
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                let saved = point("save:A", "Saved");
                let temporary = Waypoint {
                    x: 500,
                    temporary: true,
                    ..point("save:A", "Temporary")
                };
                assert!(controller.add_waypoint(saved.clone()));
                assert!(controller.add_waypoint(temporary.clone()));
                assert_eq!(controller.waypoints("save:A").len(), 2);
                // Editing a temporary point keeps it temporary.
                assert!(controller.update_waypoint(
                    "save:A",
                    Dimension::Overworld,
                    500,
                    -5,
                    "Renamed",
                    DEFAULT_WAYPOINT_COLOR
                ));
                assert!(controller.set_waypoint_3d("save:A", Dimension::Overworld, 500, -5, false));
                assert!(
                    controller
                        .waypoints("save:A")
                        .iter()
                        .any(|w| w.name == "Renamed" && w.temporary)
                );
                controller.shutdown();
                let file = fs::read_to_string(directory.join(SETTINGS_FILE)).unwrap();
                assert!(!file.contains("Renamed"));
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                assert_eq!(reopened.waypoints("save:A"), vec![saved]);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn temporary_waypoints_never_evict_or_unsave_saved_ones() {
                let temporary = |x: i32| Waypoint {
                    x,
                    temporary: true,
                    ..point("save:A", "Temporary")
                };
                let mut points = Vec::new();
                for x in 0..MAX_WAYPOINTS as i32 {
                    push_waypoint(
                        &mut points,
                        Waypoint {
                            x,
                            ..point("save:A", "Saved")
                        },
                    );
                }
                for x in 0..=MAX_WAYPOINTS as i32 {
                    assert!(push_waypoint(&mut points, temporary(1000 + x)));
                }
                assert_eq!(points.iter().filter(|w| !w.temporary).count(), MAX_WAYPOINTS);
                assert_eq!(points.iter().filter(|w| w.temporary).count(), MAX_WAYPOINTS);
                push_waypoint(&mut points, temporary(0));
                assert!(!points[0].temporary);
                // Saving at a temporary point's place makes it permanent.
                let mut points = vec![temporary(7)];
                assert!(push_waypoint(
                    &mut points,
                    Waypoint {
                        temporary: false,
                        ..temporary(7)
                    }
                ));
                assert!(!points[0].temporary);
            }

            #[test]
            fn waypoint_limits_never_evict_other_worlds() {
                let mut points = vec![point("save:A", "A")];
                for x in 0..100 {
                    push_waypoint(
                        &mut points,
                        Waypoint {
                            x,
                            ..point("save:B", "B")
                        },
                    );
                }
                assert_eq!(points[0], point("save:A", "A"));
                assert_eq!(points.len(), MAX_WAYPOINTS + 1);
                for i in 0..MAX_TOTAL_WAYPOINTS {
                    push_waypoint(&mut points, point(&format!("save:{i}"), "other"));
                }
                assert_eq!(points.len(), MAX_TOTAL_WAYPOINTS);
                assert!(!push_waypoint(&mut points, point("save:overflow", "no")));
                assert_eq!(points[0], point("save:A", "A"));
            }

            #[test]
            fn scoped_identity_roundtrips_delimiters_and_rejects_unknown_kinds() {
                let world = waypoint_world(false, "[::1]:25565% Мир").unwrap();
                let point = point(&world, "Home: 100%");
                assert_eq!(Waypoint::decode(point.encode().trim()), Some(point));
                assert_ne!(waypoint_world(true, "same"), waypoint_world(false, "same"));
                assert!(waypoint_world(false, "").is_none());
                assert!(waypoint_world(false, "bad\naddress").is_none());
                assert!(Waypoint::decode("waypoint_v2=unknown:overworld:1:2:3:name").is_none());
            }

            #[test]
            fn legacy_waypoints_are_deleted_but_preferences_and_scoped_points_survive() {
                let directory = scratch();
                fs::create_dir_all(&directory).unwrap();
                let scoped = point("server:example.org:25565", "Scoped");
                fs::write(
                    directory.join(SETTINGS_FILE),
                    format!(
                        "size=192\nsmooth_worldmap=false\nwaypoint=overworld:10:64:-5:Old\n{}",
                        scoped.encode()
                    ),
                )
                .unwrap();
                let controller = Controller::open(directory.clone());
                // Migration must persist even without an edit or a world being joined.
                controller.shutdown();
                assert_eq!(controller.settings().size_px, 192);
                assert!(!controller.settings().encode().contains("smooth_worldmap"));
                assert_eq!(controller.waypoints(&scoped.world), vec![scoped.clone()]);
                assert!(controller.waypoints("save:A").is_empty());
                let file = fs::read_to_string(directory.join(SETTINGS_FILE)).unwrap();
                assert!(!file.lines().any(|l| l.starts_with("waypoint=")));
                assert!(file.contains("waypoint_v5="));
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                assert_eq!(reopened.waypoints(&scoped.world), vec![scoped]);
                assert_eq!(
                    fs::read_to_string(directory.join(SETTINGS_FILE)).unwrap(),
                    file
                );
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn scoped_v2_records_gain_the_default_colour_and_migrate_to_v5() {
                let directory = scratch();
                fs::create_dir_all(&directory).unwrap();
                fs::write(
                    directory.join(SETTINGS_FILE),
                    "waypoint_v2=save%3Atest:overworld:1:2:3:Старый\n",
                )
                .unwrap();
                let controller = Controller::open(directory.clone());
                controller.shutdown();
                let file = fs::read_to_string(directory.join(SETTINGS_FILE)).unwrap();
                assert!(file.contains("waypoint_v5="));
                assert!(!file.contains("waypoint_v2="));
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                let waypoint = reopened.waypoints("save:test")[0].clone();
                assert_eq!(waypoint.name, "Старый");
                assert_eq!(waypoint.color, DEFAULT_WAYPOINT_COLOR);
                assert_eq!(waypoint.icon, WaypointIcon::Letter);
                assert_eq!(waypoint.biome, None);
                assert!(waypoint.show_3d);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn waypoints_persist_deduplicate_and_stay_bounded() {
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                let point = Waypoint {
                    world: "save:test".into(),
                    dimension: Dimension::Nether,
                    x: 10,
                    y: 64,
                    z: -5,
                    name: "База".into(),
                    color: DEFAULT_WAYPOINT_COLOR,
                    icon: WaypointIcon::Letter,
                    biome: None,
                    show_3d: true,
                    temporary: false,
                };
                assert!(controller.add_waypoint(point.clone()));
                assert!(!controller.add_waypoint(point.clone()));
                for x in 0..(MAX_WAYPOINTS as i32 + 1) {
                    assert!(controller.add_waypoint(Waypoint {
                        world: "save:test".into(),
                        dimension: Dimension::Overworld,
                        x,
                        y: 64,
                        z: 0,
                        name: format!("Точка {x}"),
                        color: WAYPOINT_COLORS[(x as usize) % WAYPOINT_COLORS.len()],
                        icon: WaypointIcon::Letter,
                        biome: None,
                        show_3d: true,
                        temporary: false,
                    }));
                }
                controller.shutdown();
                let (_, saved) = read_profile(&directory.join(SETTINGS_FILE)).unwrap();
                assert_eq!(saved.len(), MAX_WAYPOINTS);
                assert!(!saved.contains(&point));
                assert_eq!(Waypoint::decode("waypoint=player:1:2:3"), None);
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                assert_eq!(reopened.waypoints("save:test"), saved);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn death_waypoint_settings_roundtrip_toggle_and_reset() {
                let mut settings = Settings::default();
                assert_eq!(minimap::apply(&mut settings, 11), 1 << 11);
                assert!(!settings.death_waypoints);
                assert_eq!(minimap::apply(&mut settings, 12), 1 << 12);
                assert!(!settings.death_waypoint_auto_remove);
                assert_eq!(Settings::decode(&settings.encode()), settings);
                let mask = minimap::apply(&mut settings, 6);
                assert_eq!(mask & (1 << 11), 1 << 11);
                assert_eq!(mask & (1 << 12), 1 << 12);
                assert!(settings.death_waypoints && settings.death_waypoint_auto_remove);
                assert!(
                    Settings::decode("death_waypoints=false\ndeath_waypoint_auto_remove=false")
                        .encode()
                        .contains("death_waypoints=false")
                );
            }

            #[test]
            fn world_waypoint_settings_roundtrip_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(settings.world_waypoints);
                assert_eq!(
                    settings.world_waypoint_style,
                    minimap::WorldMarkerStyle::LetterDistance
                );
                assert_eq!(minimap::apply(&mut settings, 13), 1 << 13);
                assert!(!settings.world_waypoints);
                assert_eq!(minimap::apply(&mut settings, 14), 1 << 14);
                assert_eq!(
                    settings.world_waypoint_style,
                    minimap::WorldMarkerStyle::Letter
                );
                assert_eq!(Settings::decode(&settings.encode()), settings);
                let mask = minimap::apply(&mut settings, 6);
                assert_eq!(mask & (1 << 13), 1 << 13);
                assert_eq!(mask & (1 << 14), 1 << 14);
                assert!(settings.world_waypoints);
                assert_eq!(
                    settings.world_waypoint_style,
                    minimap::WorldMarkerStyle::LetterDistance
                );
                assert!(
                    Settings::decode("world_waypoints=false\nworld_waypoint_style=name_distance")
                        .encode()
                        .contains("world_waypoints=false")
                );
            }

            #[test]
            fn direction_settings_roundtrip_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(!settings.directions);
                assert_eq!(settings.direction_style, minimap::DirectionStyle::Compass);
                assert_eq!(minimap::apply(&mut settings, 15), 1 << 15);
                assert!(settings.directions);
                assert_eq!(minimap::apply(&mut settings, 16), 1 << 16);
                assert_eq!(settings.direction_style, minimap::DirectionStyle::Axes);
                assert_eq!(Settings::decode(&settings.encode()), settings);
                let mask = minimap::apply(&mut settings, 6);
                assert_eq!(mask & (1 << 15), 1 << 15);
                assert_eq!(mask & (1 << 16), 1 << 16);
                assert!(!settings.directions);
                assert_eq!(settings.direction_style, minimap::DirectionStyle::Compass);
                assert!(
                    Settings::decode("directions=true\ndirection_style=axes")
                        .encode()
                        .contains("directions=true")
                );
            }

            #[test]
            fn labels_on_hover_setting_roundtrips_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(settings.labels_on_hover);
                assert_eq!(minimap::apply(&mut settings, 17), 1 << 17);
                assert!(!settings.labels_on_hover);
                assert_eq!(Settings::decode(&settings.encode()), settings);
                let mask = minimap::apply(&mut settings, 6);
                assert_eq!(mask & (1 << 17), 1 << 17);
                assert!(settings.labels_on_hover);
                assert!(
                    Settings::decode("labels_on_hover=false")
                        .encode()
                        .contains("labels_on_hover=false")
                );
            }

            #[test]
            fn performance_panel_setting_roundtrips_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(!settings.performance_panel);
                assert_eq!(minimap::apply(&mut settings, 24), 1 << 24);
                assert!(settings.performance_panel);
                assert_eq!(Settings::decode(&settings.encode()), settings);
                let mask = minimap::apply(&mut settings, 6);
                assert_eq!(mask & (1 << 24), 1 << 24);
                assert!(!settings.performance_panel);
                assert!(
                    Settings::decode("performance_panel=true")
                        .encode()
                        .contains("performance_panel=true")
                );
            }

            #[test]
            fn render_borders_setting_roundtrips_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(!settings.render_borders);
                assert_eq!(minimap::apply(&mut settings, 25), 1 << 25);
                assert!(settings.render_borders);
                assert_eq!(settings.option_index(25), Some(1));
                assert!(settings.select_option(25, 0));
                assert!(!settings.render_borders);
                assert!(
                    Settings::decode("render_borders=true")
                        .encode()
                        .contains("render_borders=true")
                );
                let _ = minimap::apply(&mut settings, 25);
                assert!(settings.render_borders);
                let mask = minimap::apply(&mut settings, 6);
                assert_ne!(mask & (1 << 25), 0);
                assert!(!settings.render_borders);
            }

            #[test]
            fn far_terrain_setting_defaults_on_roundtrips_toggle_and_reset() {
                let mut settings = Settings::default();
                assert!(settings.far_terrain);
                assert_eq!(minimap::apply(&mut settings, 31), 1u64 << 31);
                assert!(!settings.far_terrain);
                assert_eq!(settings.option_index(31), Some(1));
                assert!(settings.select_option(31, 0));
                assert!(settings.far_terrain);
                assert!(!Settings::decode("far_terrain=false").far_terrain);
                assert!(Settings::decode("far_terrain=false").encode().contains("far_terrain=false"));
                // Files written before the option existed keep far terrain.
                assert!(Settings::decode("render_borders=true").far_terrain);
                let _ = minimap::apply(&mut settings, 31);
                assert!(!settings.far_terrain);
                let mask = minimap::apply(&mut settings, 6);
                assert_ne!(mask & (1u64 << 31), 0);
                assert!(settings.far_terrain);
            }

            #[test]
            fn players_and_friends_settings_roundtrip_and_persist() {
                let mut settings = Settings::default();
                assert!(settings.show_players);
                assert_eq!(settings.friend_display, minimap::FriendDisplay::Green);
                assert_eq!(minimap::apply(&mut settings, 32), 1u64 << 32);
                assert!(!settings.show_players);
                assert_eq!(settings.option_index(32), Some(1));
                assert!(settings.select_option(32, 0));
                assert!(settings.show_players);

                assert_eq!(minimap::apply(&mut settings, 33), 1u64 << 33);
                assert_eq!(settings.friend_display, minimap::FriendDisplay::Hidden);
                assert_eq!(settings.option_index(33), Some(1));
                assert!(settings.select_option(33, 0));
                assert_eq!(settings.friend_display, minimap::FriendDisplay::Green);

                let decoded = Settings::decode("show_players=false\nfriend_display=hidden\n");
                assert!(!decoded.show_players);
                assert_eq!(decoded.friend_display, minimap::FriendDisplay::Hidden);
                let encoded = decoded.encode();
                assert!(encoded.contains("show_players=false"));
                assert!(encoded.contains("friend_display=hidden"));

                let mask = minimap::apply(&mut settings, 6);
                assert_ne!(mask & (1u64 << 32), 0);
                assert_ne!(mask & (1u64 << 33), 0);
                assert!(settings.show_players);
                assert_eq!(settings.friend_display, minimap::FriendDisplay::Green);

                // Friend nickname normalization, formatting strip, case-insensitive match, and persistence.
                assert_eq!(strip_formatting_codes("§a[VIP] §fAstroBoy33"), "[VIP] AstroBoy33");
                assert_eq!(
                    normalize_friend_name("  §aastroboy33  "),
                    Some("astroboy33".to_owned())
                );
                assert_eq!(normalize_friend_name("   "), None);

                let dir = std::env::temp_dir().join(format!(
                    "mwwr-friends-persist-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ));
                {
                    let controller = Controller::open(dir.clone());
                    assert!(controller.add_friend("astroboy33"));
                    assert!(!controller.add_friend("ASTROBOY33"));
                    assert!(controller.add_friend("Steve"));
                    assert_eq!(controller.friends(), vec!["astroboy33", "Steve"]);
                    assert!(is_friend_name(&controller.friends(), "AstroBoy33"));
                    assert!(is_friend_name(&controller.friends(), "§aastroboy33"));
                    assert!(!is_friend_name(&controller.friends(), "Alex"));
                    assert!(controller.remove_friend("STEVE"));
                    assert_eq!(controller.friends(), vec!["astroboy33"]);
                    controller.shutdown();
                }
                {
                    let reopened = Controller::open(dir.clone());
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while reopened.friends().is_empty() && std::time::Instant::now() < deadline {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    assert_eq!(reopened.friends(), vec!["astroboy33"]);
                    reopened.shutdown();
                }
                let _ = fs::remove_dir_all(&dir);
            }

            #[test]
            fn waypoint_3d_flag_roundtrips_and_legacy_records_default_on() {
                let mut point = point("save:test", "Home");
                point.show_3d = false;
                let decoded = Waypoint::decode(point.encode().trim()).unwrap();
                assert!(!decoded.show_3d);
                assert_eq!(decoded, point);
                let legacy =
                    Waypoint::decode("waypoint_v4=save%3Atest:overworld:1:64:2:ff6b6b:letter::Old")
                        .unwrap();
                assert!(legacy.show_3d);
            }

            #[test]
            fn toggling_3d_visibility_persists() {
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                assert!(controller.add_waypoint(point("save:test", "Home")));
                assert!(controller.set_waypoint_3d("save:test", Dimension::Overworld, 10, -5, false));
                assert!(!controller.set_waypoint_3d("save:test", Dimension::Overworld, 10, -5, false));
                assert!(!controller.waypoints("save:test")[0].show_3d);
                controller.shutdown();
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                assert!(!reopened.waypoints("save:test")[0].show_3d);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn death_waypoints_are_numbered_black_skulls_that_persist_their_biome() {
                let directory = scratch();
                let world = "save:death";
                let controller = Controller::open(directory.clone());
                assert!(controller.add_death_waypoint(
                    world,
                    Dimension::Overworld,
                    4,
                    64,
                    8,
                    Some("minecraft:dappled_forest")
                ));
                assert!(controller.add_death_waypoint(world, Dimension::Overworld, 12, 70, 16, None));
                assert!(!controller.add_death_waypoint(world, Dimension::Overworld, 4, 64, 8, None));
                let points = controller.waypoints(world);
                assert_eq!(points.len(), 2);
                assert_eq!(points[0].name, "Death");
                assert_eq!(points[1].name, "Death 2");
                assert!(points.iter().all(|point| {
                    point.icon == WaypointIcon::Skull && point.color == DEATH_WAYPOINT_COLOR
                }));
                assert_eq!(points[0].biome.as_deref(), Some("minecraft:dappled_forest"));
                assert!(controller.update_waypoint_biome(
                    world,
                    Dimension::Overworld,
                    12,
                    16,
                    "minecraft:plains"
                ));
                assert!(!controller.update_waypoint_biome(
                    world,
                    Dimension::Overworld,
                    12,
                    16,
                    "minecraft:plains"
                ));
                controller.shutdown();
                let reopened = Controller::open(directory.clone());
                reopened.shutdown();
                let saved = reopened.waypoints(world);
                assert_eq!(saved[0].biome.as_deref(), Some("minecraft:dappled_forest"));
                assert_eq!(saved[1].biome.as_deref(), Some("minecraft:plains"));
                assert_eq!(saved[0].icon, WaypointIcon::Skull);
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn reaching_death_waypoints_uses_three_dimensional_distance_and_skips_letters() {
                let mut death = point("save:death", "Death");
                death.icon = WaypointIcon::Skull;
                assert!(death_waypoint_reached([10.5, 64.0, -4.5], &death));
                assert!(!death_waypoint_reached([10.5, 64.0, 0.0], &death));
                assert!(!death_waypoint_reached([10.5, 72.0, -4.5], &death));
                assert!(!death_waypoint_reached(
                    [10.5, 64.0, -4.5],
                    &point("save:home", "Home")
                ));
            }

            #[test]
            fn v3_records_default_to_letters_without_a_biome() {
                let legacy =
                    Waypoint::decode("waypoint_v3=save%3Atest:overworld:1:2:3:ff6b6b:Old").unwrap();
                assert_eq!(legacy.icon, WaypointIcon::Letter);
                assert_eq!(legacy.biome, None);
                assert_eq!(legacy.color, 0xff6b6b);
                let v4 = Waypoint::decode(
                    "waypoint_v4=save%3Atest:overworld:1:64:2:000000:skull:minecraft%3Adappled_forest:Death",
                )
                .unwrap();
                assert_eq!(v4.icon, WaypointIcon::Skull);
                assert_eq!(v4.color, DEATH_WAYPOINT_COLOR);
                assert_eq!(v4.biome.as_deref(), Some("minecraft:dappled_forest"));
                assert_eq!(
                    Waypoint::decode(v4.encode().trim()).unwrap().biome,
                    v4.biome
                );
            }

            #[test]
            fn waypoint_names_roundtrip_and_waypoints_can_be_removed() {
                let directory = scratch();
                let waypoint = Waypoint {
                    world: "save:test".into(),
                    dimension: Dimension::Overworld,
                    x: 1,
                    y: 2,
                    z: 3,
                    name: "Дом: у % реки".into(),
                    color: 0x5aa9ff,
                    icon: WaypointIcon::Letter,
                    biome: Some("minecraft:plains".into()),
                    show_3d: true,
                    temporary: false,
                };
                assert_eq!(
                    Waypoint::decode(waypoint.encode().trim()).unwrap(),
                    waypoint
                );
                // 0.5.0 wrote v2 lines without a colour; they keep the default marker.
                let legacy = Waypoint::decode("waypoint_v2=save%3Atest:overworld:1:2:3:Старое").unwrap();
                assert_eq!(legacy.name, "Старое");
                assert_eq!(legacy.color, DEFAULT_WAYPOINT_COLOR);
                let controller = Controller::open(directory.clone());
                assert!(controller.add_waypoint(waypoint));
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while controller.waypoints("save:test").is_empty() {
                    assert!(std::time::Instant::now() < until);
                    thread::sleep(std::time::Duration::from_millis(1));
                }
                assert!(controller.update_waypoint(
                    "save:test",
                    Dimension::Overworld,
                    1,
                    3,
                    "Новое имя",
                    0xff6b6b
                ));
                controller.shutdown();
                let reopened = Controller::open(directory.clone());
                let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while reopened.waypoints("save:test").is_empty() {
                    assert!(std::time::Instant::now() < until);
                    thread::sleep(std::time::Duration::from_millis(1));
                }
                let saved_waypoint = reopened.waypoints("save:test")[0].clone();
                assert_eq!(saved_waypoint.name, "Новое имя");
                assert_eq!(saved_waypoint.color, 0xff6b6b);
                assert!(reopened.remove_waypoint("save:test", Dimension::Overworld, 1, 3));
                reopened.shutdown();
                let (_, saved) = read_profile(&directory.join(SETTINGS_FILE)).unwrap();
                assert!(saved.is_empty());
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn bounded_notification_queue_persists_latest_edit_after_a_burst() {
                let directory = scratch();
                let controller = Controller::open(directory.clone());
                for _ in 0..1001 {
                    controller.click(0);
                }
                controller.click(usize::MAX);
                controller.shutdown();
                assert!(
                    !read_settings(&directory.join(SETTINGS_FILE))
                        .unwrap()
                        .enabled
                );
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn failed_save_is_visible_and_keeps_the_previous_file_intact() {
                let directory = scratch();
                fs::write(&directory, b"not a directory").unwrap();
                let controller = Controller::open(directory.clone());
                controller.click(0);
                controller.shutdown();
                assert!(controller.labels().last().unwrap().contains(tr(
                    "Failed",
                    "Ошибка",
                    "Échec",
                    "Error",
                    "Fehler"
                )));
                assert_eq!(fs::read(&directory).unwrap(), b"not a directory");
                fs::remove_file(directory).unwrap();
            }

            #[test]
            fn shutdown_retries_unsaved_preferences_after_a_transient_error() {
                let directory = scratch();
                fs::write(&directory, b"temporarily blocked").unwrap();
                let controller = Controller::open(directory.clone());
                controller.click(0);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                loop {
                    let failed = controller
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .error
                        .as_deref()
                        .is_some_and(|e| e.starts_with("Save:"));
                    if failed {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "worker never reported the failed save"
                    );
                    thread::sleep(std::time::Duration::from_millis(1));
                }
                fs::remove_file(&directory).unwrap();
                fs::create_dir(&directory).unwrap();
                controller.shutdown();
                assert!(
                    !read_settings(&directory.join(SETTINGS_FILE))
                        .unwrap()
                        .enabled
                );
                assert!(controller.state.lock().unwrap().error.is_none());
                fs::remove_dir_all(directory).unwrap();
            }

            #[test]
            fn map_size_fits_gui_viewport_without_overwriting_preference() {
                let settings = Settings {
                    size_px: 128,
                    ..Settings::default()
                };
                assert_eq!(settings.fitted_size(320.0, 240.0), Some(128.0));
                assert_eq!(settings.fitted_size(100.0, 100.0), Some(36.0));
                assert_eq!(settings.fitted_size(100.0, 80.0), Some(16.0));
                assert_eq!(settings.fitted_size(1.0, 1.0), None);
                assert_eq!(settings.size_px, 128);
            }

            #[test]
            fn entity_classification_elevation_and_settings_roundtrip() {
                assert_eq!(
                    classify_mob("minecraft:zombie", true),
                    Some(EntityDisposition::Hostile)
                );
                assert_eq!(
                    classify_mob("minecraft:enderman", true),
                    Some(EntityDisposition::Neutral)
                );
                assert_eq!(
                    classify_mob("minecraft:spider", true),
                    Some(EntityDisposition::Neutral)
                );
                assert_eq!(
                    classify_mob("minecraft:wolf", false),
                    Some(EntityDisposition::Neutral)
                );
                assert_eq!(
                    classify_mob("minecraft:iron_golem", false),
                    Some(EntityDisposition::Neutral)
                );
                assert_eq!(
                    classify_mob("minecraft:cow", false),
                    Some(EntityDisposition::Passive)
                );
                assert_eq!(
                    classify_mob("mymod:custom_boss", true),
                    Some(EntityDisposition::Hostile)
                );
                assert_eq!(classify_mob("minecraft:player", false), None);
                assert_eq!(classify_mob("minecraft:armor_stand", false), None);

                assert_eq!(entity_elevation(68.1, 64.0), EntityElevation::Above);
                assert_eq!(entity_elevation(68.0, 64.0), EntityElevation::Same);
                assert_eq!(entity_elevation(64.0, 64.0), EntityElevation::Same);
                assert_eq!(entity_elevation(60.0, 64.0), EntityElevation::Same);
                assert_eq!(entity_elevation(59.9, 64.0), EntityElevation::Below);

                let mut s = Settings::default();
                assert!(s.show_entities);
                assert!(!s.entity_labels);
                assert_eq!(s.entity_hostile_color, minimap::EntityColor::Red);
                assert_eq!(s.entity_neutral_color, minimap::EntityColor::Yellow);
                assert_eq!(s.entity_passive_color, minimap::EntityColor::Green);

                assert!(s.select_option(26, 1));
                assert!(s.select_option(27, 1));
                assert!(s.select_option(28, 5));
                assert!(s.select_option(29, 4));
                assert!(s.select_option(30, 3));
                let decoded = Settings::decode(&s.encode());
                assert_eq!(decoded, s);
                assert!(!decoded.show_entities);
                assert!(decoded.entity_labels);
            }

            #[test]
            fn mob_categories_can_be_hidden_separately() {
                use EntityDisposition::{Hostile, Neutral, Passive};
                // Files written before the option existed keep every category.
                let mut s = Settings::decode("show_entities=true");
                assert!([Hostile, Neutral, Passive].into_iter().all(|d| s.shows_mob(d)));

                for (button, hidden) in [(34, Hostile), (35, Neutral), (36, Passive)] {
                    assert_eq!(minimap::apply(&mut s, button), 1u64 << button);
                    for disposition in [Hostile, Neutral, Passive] {
                        assert_eq!(s.shows_mob(disposition), disposition != hidden);
                    }
                    assert_eq!(s.option_index(button), Some(1));
                    assert_eq!(Settings::decode(&s.encode()), s);
                    assert!(s.select_option(button, 0));
                }

                // The main switch still hides everything.
                s.show_entities = false;
                assert!(![Hostile, Neutral, Passive].into_iter().any(|d| s.shows_mob(d)));

                s.show_neutral_mobs = false;
                let mask = minimap::apply(&mut s, 6);
                assert_eq!((mask >> 34) & 0b111, 0b111);
                assert_eq!(s, Settings::default());
            }
        }
    };
}

#[cfg(test)]
pub(crate) use define_tests;
