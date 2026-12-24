//! A map that hangs in a viewer's surroundings as an object, seen by a camera for each of
//! their eyes, both aimed at its middle; and how its words must stand in the two pictures.

use cgmath::{Deg, InnerSpace, Matrix3, Matrix4, Rad, SquareMatrix, Vector3};

use super::ScenePlacement;
use crate::{
    coords::{LatLon, WorldCoords, Zoom},
    projection::ProjectionType,
    render::{
        camera::EyeFrustum,
        view_state::{ExternalAnchor, ExternalViewError, SymbolUp, ViewState},
    },
    window::PhysicalSize,
};

/// The up of the surroundings, in their own frame: x right, y up, z towards the viewer.
pub(crate) const CABIN_UP: Vector3<f64> = Vector3::new(0.0, 1.0, 0.0);
/// The map's radius in metres.
const RADIUS: f64 = 0.175;
/// Half the distance between the eyes in metres.
const HALF_BETWEEN_EYES: f64 = 0.032;

/// How the map hangs and how the viewer holds their head.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pose {
    /// How far the map's top is tipped away from the viewer, in degrees, from facing them.
    pub tilt: f64,
    /// How far the map is then turned on its own face, in degrees.
    pub twist: f64,
    /// Lean of the head towards the right shoulder in degrees.
    pub roll: f64,
    /// Whether the viewer looks at the map or straight ahead.
    pub at_map: bool,
    /// The head's way right and up, in metres, from the place the map faces.
    pub moved: [f64; 2],
}

/// One eye's camera.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Eye {
    pub world_from_eye: Matrix4<f64>,
    pub frustum: EyeFrustum,
}

/// The middle of the map: 0.75 m from the head, 30 degrees to its right and 25 below.
fn middle() -> Vector3<f64> {
    let (right, ahead) = 30_f64.to_radians().sin_cos();
    let (below, level) = 25_f64.to_radians().sin_cos();
    Vector3::new(level * right, -below, -level * ahead) * 0.75
}

/// A level head that looks at the map as it opens.
pub(crate) const OPENING: Pose = Pose {
    tilt: 0.0,
    twist: 0.0,
    roll: 0.0,
    at_map: true,
    moved: [0.0, 0.0],
};

/// The way to the top of the map's face as it hangs turned to the head, before it is tipped
/// or twisted: the cabin's up, laid into that face.
pub(crate) fn face_up() -> Vector3<f64> {
    let out = -middle().normalize();
    (CABIN_UP - out * CABIN_UP.dot(out)).normalize()
}

/// The map at its tilts under a level and a leaning head, twisted, and with the small changes
/// that swing the ground's up round: the head moved a hand's breadth, the top tipped a little.
pub(crate) fn poses() -> Vec<Pose> {
    let mut poses = Vec::new();
    for at_map in [true, false] {
        for tilt in [0.0, 25.0, 30.0, 45.0] {
            for roll in [-20.0, 0.0, 20.0] {
                poses.push(Pose {
                    tilt,
                    roll,
                    at_map,
                    ..OPENING
                });
            }
        }
    }
    for moved in [[0.0, 0.1], [0.1, 0.0], [-0.1, 0.0]] {
        poses.push(Pose { moved, ..OPENING });
    }
    for tilt in [-25.0, -10.0, 10.0] {
        poses.push(Pose { tilt, ..OPENING });
    }
    for (tilt, twist) in [(0.0, 90.0), (30.0, 90.0), (0.0, 180.0)] {
        poses.push(Pose {
            tilt,
            twist,
            ..OPENING
        });
    }
    poses
}

impl Pose {
    /// The map's place, showing `scale` metres of ground on each of its own.
    pub fn placement(
        &self,
        anchor: ExternalAnchor,
        scale: f64,
        symbol_up: SymbolUp,
    ) -> ScenePlacement {
        let (top, out) = (face_up(), -middle().normalize());
        let right = top.cross(out);
        let tipped = Matrix3::from_axis_angle(right, Deg(-self.tilt));
        let face = Matrix3::from_cols(right, top, out) * Matrix3::from_angle_z(Deg(self.twist));
        ScenePlacement {
            anchor,
            world_from_scene: Matrix4::from_translation(middle())
                * Matrix4::from(tipped * face)
                * Matrix4::from_scale(1.0 / scale),
            symbol_up,
        }
    }

    /// The left and the right eye's camera, each aimed at the map's middle and rolled with
    /// the head.
    pub fn eyes(&self) -> [Eye; 2] {
        let head = Vector3::new(self.moved[0], self.moved[1], 0.0);
        let ahead = if self.at_map {
            (middle() - head).normalize()
        } else {
            Vector3::new(0.0, 0.0, -1.0)
        };
        let level = ahead.cross(CABIN_UP).normalize();
        let leaning = Matrix3::from_axis_angle(ahead, Deg(self.roll));
        let (right, up) = (leaning * level, leaning * level.cross(ahead));
        [-HALF_BETWEEN_EYES, HALF_BETWEEN_EYES].map(|side| {
            let eye = head + right * side;
            let sight = (middle() - eye).normalize();
            let eye_right = sight.cross(up).normalize();
            let axes = Matrix3::from_cols(eye_right, eye_right.cross(sight), -sight);
            let distance = (middle() - eye).magnitude();
            Eye {
                world_from_eye: Matrix4::from_translation(eye) * Matrix4::from(axes),
                frustum: EyeFrustum::symmetric(
                    Rad(2.0 * (1.08 * RADIUS / distance).asin()),
                    1.0,
                    distance - 1.45 * RADIUS,
                    distance + 1.45 * RADIUS,
                ),
            }
        })
    }
}

impl Eye {
    /// How far a line leans clockwise from the picture's up, in degrees, that starts in the
    /// middle of the map and runs along `direction`: an upright post for the cabin's up, a
    /// line drawn on the map's face for the up of that face.
    pub fn line(&self, direction: Vector3<f64>) -> f64 {
        let eye_from_world = self.world_from_eye.invert().expect("a rigid pose");
        let clip_from_world = self.frustum.projection() * eye_from_world;
        let seen = |at: Vector3<f64>| {
            let clip = clip_from_world * at.extend(1.0);
            [clip.x / clip.w, clip.y / clip.w]
        };
        let (start, end) = (seen(middle()), seen(middle() + direction * 0.1));
        (end[0] - start[0]).atan2(end[1] - start[1]).to_degrees()
    }
}

/// A map whose view each test sets.
fn view_state() -> ViewState {
    let zoom = Zoom::new(4.0);
    ViewState::new(
        PhysicalSize::new(512, 512).expect("non-zero size"),
        WorldCoords::from_lat_lon(LatLon::new(0.0, 0.0), zoom),
        zoom,
        Deg(0.0),
        Rad(0.6),
    )
}

const PLACE: ExternalAnchor = ExternalAnchor {
    position: LatLon {
        latitude: 40.0,
        longitude: -76.0,
    },
    altitude_meters: 0.0,
};
const PROJECTIONS: [ProjectionType; 2] = [ProjectionType::Mercator, ProjectionType::Globe];

/// The turn of the words, in degrees, in the picture of each eye.
fn turns(pose: Pose, symbol_up: SymbolUp, projection: &ProjectionType) -> [f64; 2] {
    let placement = pose.placement(PLACE, 180_000.0, symbol_up);
    pose.eyes().map(|eye| {
        let mut view_state = view_state();
        let set = placement
            .view_from(eye.world_from_eye, eye.frustum)
            .map(|view| view_state.set_external_view(view, projection));
        assert_eq!(set, Some(Ok(())), "{pose:?}");
        view_state.symbol_turn().to_degrees()
    })
}

/// Each eye sees the words as it sees a line along the direction the host named, so what
/// remains between the eyes is what they see on every such line beside the map.
#[test]
fn the_words_of_a_near_map_stand_like_the_line_the_host_named() {
    for projection in &PROJECTIONS {
        for direction in [CABIN_UP, face_up()] {
            for pose in poses() {
                let turns = turns(pose, SymbolUp::Toward(direction), projection);
                for (turn, eye) in turns.into_iter().zip(pose.eyes()) {
                    let line = eye.line(direction);
                    assert!((turn - line).abs() < 1e-6, "{turn} not {line}: {pose:?}");
                    // Against the viewer's own lean, never on the side or upside down.
                    assert!((turn + pose.roll).abs() < 6.0, "{turn}: {pose:?}");
                }
            }
        }
    }
}

/// A direction is one of the viewer's surroundings: twisting or tipping the map there leaves
/// the words as they are, and only the ground under them moves.
#[test]
fn the_words_of_a_near_map_do_not_turn_with_it() {
    let up = SymbolUp::Toward(face_up());
    let still = turns(OPENING, up, &ProjectionType::Globe);
    for (tilt, twist) in [(0.0, 90.0), (0.0, 180.0), (45.0, 0.0), (-25.0, 60.0)] {
        let moved = Pose {
            tilt,
            twist,
            ..OPENING
        };
        for (turn, before) in turns(moved, up, &ProjectionType::Globe)
            .into_iter()
            .zip(still)
        {
            assert!(
                (turn - before).abs() < 1e-6,
                "{turn} not {before}: {moved:?}"
            );
        }
    }
}

/// Why a host has to choose: the same words along the ground's up part company.
#[test]
fn the_words_of_a_near_map_do_not_stand_up_to_its_ground() {
    let farthest = |pose: Pose| {
        turns(pose, SymbolUp::Ground, &ProjectionType::Globe)
            .into_iter()
            .zip(pose.eyes())
            .map(|(turn, eye)| (turn - eye.line(face_up())).abs())
            .fold(0.0, f64::max)
    };
    assert!(farthest(OPENING) > 5.0);
    let tipped = Pose {
        tilt: -10.0,
        ..OPENING
    };
    assert!(farthest(tipped) > 90.0, "upside down");
}

#[test]
fn a_direction_that_points_nowhere_is_refused() {
    for direction in [
        Vector3::new(0.0, 0.0, 0.0),
        Vector3::new(0.0, f64::NAN, 1.0),
        Vector3::new(f64::INFINITY, 0.0, 0.0),
    ] {
        let placement = OPENING.placement(PLACE, 1.0, SymbolUp::Toward(direction));
        let [eye, _] = OPENING.eyes();
        let mut view_state = view_state();
        let refused = placement
            .view_from(eye.world_from_eye, eye.frustum)
            .map(|view| view_state.set_external_view(view, &ProjectionType::Mercator));
        assert!(
            matches!(
                refused,
                Some(Err(ExternalViewError::InvalidSymbolUp { .. }))
            ),
            "{direction:?}: {refused:?}"
        );
        assert!(!view_state.has_external_view());
    }
}
