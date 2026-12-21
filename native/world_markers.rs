// SPDX-License-Identifier: GPL-3.0-only
use crate::{
    appearance,
    runtime::{self, Dimension, Waypoint, minimap::Settings, tr},
};
use mod_api::{ClientHost, DrawContext};
use std::sync::{Arc, Mutex};

struct Markers {
    points: Vec<Waypoint>,
    labels: Vec<String>,
    control: bool,
}

static MARKERS: Mutex<Option<Arc<Markers>>> = Mutex::new(None);

// The terrain frontend already holds the current world's points, including
// worlds whose public session address is redacted. Share only owned data.
pub fn publish(points: &[Waypoint], labels: &[String], control: bool) {
    let mut markers = MARKERS.lock().unwrap_or_else(|e| e.into_inner());
    if markers
        .as_ref()
        .is_some_and(|old| old.points == points && old.labels == labels && old.control == control)
    {
        return;
    }
    *markers = Some(Arc::new(Markers {
        points: points.to_vec(),
        labels: labels.to_vec(),
        control,
    }));
}

pub(crate) fn clear() {
    *MARKERS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

// Project using the SDK's actual render matrices, including bob and spin.
fn project(camera: &mod_api::Camera, world: [f64; 3], size: [f32; 2]) -> Option<[f32; 2]> {
    let relative = [
        (world[0] - camera.position[0]) as f32,
        (world[1] - camera.position[1]) as f32,
        (world[2] - camera.position[2]) as f32,
        1.0,
    ];
    let transform = |matrix: [f32; 16], vector: [f32; 4]| {
        [
            matrix[0] * vector[0]
                + matrix[4] * vector[1]
                + matrix[8] * vector[2]
                + matrix[12] * vector[3],
            matrix[1] * vector[0]
                + matrix[5] * vector[1]
                + matrix[9] * vector[2]
                + matrix[13] * vector[3],
            matrix[2] * vector[0]
                + matrix[6] * vector[1]
                + matrix[10] * vector[2]
                + matrix[14] * vector[3],
            matrix[3] * vector[0]
                + matrix[7] * vector[1]
                + matrix[11] * vector[2]
                + matrix[15] * vector[3],
        ]
    };
    let view = transform(camera.view, relative);
    let clip = transform(camera.projection, view);
    if clip[3] <= camera.near {
        return None;
    }
    let x = clip[0] / clip[3];
    let y = clip[1] / clip[3];
    Some([(x * 0.5 + 0.5) * size[0], (1.0 - (y * 0.5 + 0.5)) * size[1]])
}

fn waypoint_label_left(x: f32, marker_width: f32, text_width: f32, viewport_width: f32) -> f32 {
    let gap = marker_width / 2. + 4.;
    if x + text_width + gap + 3. > viewport_width {
        x - text_width - gap
    } else {
        x + gap
    }
}

pub(crate) fn draw(host: &dyn ClientHost, draw: &mut dyn DrawContext, settings: Settings) {
    if !settings.world_waypoints || !host.playing() {
        return;
    }
    let Some(snapshot) = MARKERS.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
        return;
    };
    if !host.window_focused() && !snapshot.control {
        return;
    }
    let Some(camera) = host.camera() else { return };
    let Some(position) = host
        .local_player()
        .and_then(|player| player.entity().position(host))
    else {
        return;
    };
    let dimension = Dimension::from_id(&camera.dimension);
    let [width, height] = draw.size();
    let style = settings.world_waypoint_style;
    // In the 3D view the pointer is the crosshair at the screen centre: a label
    // is "hovered" when its marker sits under it. The radius is forgiving so a
    // marker just off the crosshair still counts.
    let crosshair = [width / 2.0, height / 2.0];
    const HOVER_RADIUS: f32 = 24.0;
    for (waypoint, letter) in snapshot.points.iter().zip(&snapshot.labels) {
        if !waypoint.show_3d || waypoint.dimension != dimension {
            continue;
        }
        let world = [
            f64::from(waypoint.x) + 0.5,
            f64::from(waypoint.y) + 1.5,
            f64::from(waypoint.z) + 0.5,
        ];
        let Some([raw_x, raw_y]) = project(&camera, world, [width, height]) else {
            continue;
        };
        if raw_x < -8.0 || raw_y < -8.0 || raw_x > width + 8.0 || raw_y > height + 8.0 {
            continue;
        }
        let (x, y) = (raw_x.round(), raw_y.round());
        let marker_width = if waypoint.icon == runtime::WaypointIcon::Letter {
            (draw.text_width(letter) + 4.).max(10.)
        } else {
            10.
        };
        draw.fill(
            [x - marker_width / 2. - 1., y - 6.0, marker_width + 2., 12.0],
            0xff101010,
        );
        draw.fill(
            [x - marker_width / 2., y - 5.0, marker_width, 10.0],
            0xff00_0000 | (waypoint.color & 0x00ff_ffff),
        );
        if waypoint.icon == runtime::WaypointIcon::Skull {
            if !appearance::skull_icon(draw, [x, y], 8.0) {
                runtime::draw_waypoint_skull([x, y], 8.0, |rect, color| draw.fill(rect, color));
            }
        } else {
            draw.text(
                letter,
                [x - draw.text_width(letter) / 2.0, y - 4.0],
                0xff201800,
                false,
            );
        }
        // The coloured marker is always drawn; the label below it depends on the
        // selected style. Distance changes each frame, so it is only composed
        // when the style asks for it and, with "labels only on hover", when the
        // crosshair is over the marker.
        let hovered =
            (x - crosshair[0]).abs() <= HOVER_RADIUS && (y - crosshair[1]).abs() <= HOVER_RADIUS;
        let label = if !settings.labels_on_hover || hovered {
            match style {
                runtime::minimap::WorldMarkerStyle::Letter => None,
                runtime::minimap::WorldMarkerStyle::LetterDistance
                | runtime::minimap::WorldMarkerStyle::NameDistance => {
                    let dx = f64::from(waypoint.x) + 0.5 - position[0];
                    let dy = f64::from(waypoint.y) + 1.5 - position[1];
                    let dz = f64::from(waypoint.z) + 0.5 - position[2];
                    let distance = (dx * dx + dy * dy + dz * dz).sqrt().round() as i64;
                    match style {
                        runtime::minimap::WorldMarkerStyle::NameDistance => Some(format!(
                            "{}  {} {}",
                            waypoint.name,
                            distance,
                            tr("m", "м", "m", "m", "m")
                        )),
                        _ => Some(format!("{distance} {}", tr("m", "м", "m", "m", "m"))),
                    }
                }
            }
        } else {
            None
        };
        if let Some(label) = label {
            let label_width = draw.text_width(&label);
            let label_x = waypoint_label_left(x, marker_width, label_width, width);
            let label_y = y - 4.0;
            draw.fill(
                [label_x - 3.0, label_y - 2.0, label_width + 6.0, 11.0],
                0xd010151d,
            );
            let label_color = if waypoint.icon == runtime::WaypointIcon::Skull {
                0xffe9e6dc
            } else {
                0xff00_0000 | (waypoint.color & 0x00ff_ffff)
            };
            draw.text(&label, [label_x, label_y], label_color, true);
        }
    }
}
