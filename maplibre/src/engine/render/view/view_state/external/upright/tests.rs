#![allow(clippy::expect_used)]

use cgmath::{Deg, Rad, Vector3};

use super::*;
use crate::{
    coords::{LatLon, WorldCoords, Zoom},
    projection::ProjectionType,
    render::view_state::{CameraPose, ExternalView, ViewState},
    window::PhysicalSize,
};

/// The turn for an eye tilted from straight down and then rolled counter-clockwise, and back
/// in degrees.
fn turn(tilt: f64, roll: f64) -> f64 {
    let (sin, cos) = roll.to_radians().sin_cos();
    let length = tilt.to_radians().sin();
    symbol_turn([length * sin, length * cos]).to_degrees()
}

#[test]
fn words_stand_with_the_ground_unless_the_eye_looks_almost_straight_down() {
    for roll in [-170.0, -90.0, 0.0, 30.0, 90.0, 179.0] {
        for tilt in [15.0, 20.0, 45.0, 54.0, 56.0, 70.0, 90.0] {
            let turned = turn(tilt, roll);
            assert!((turned - roll).abs() < 1e-9, "{tilt} {roll}: {turned}");
        }
        assert_eq!(turn(0.0, roll), 0.0, "straight down, rolled by {roll}");
    }
}

/// The steepest turn over the sine of the tilt is `2 tan(roll / 2) / sin(15 degrees)`: where
/// the mixed up is shortest, half way.
#[test]
fn words_never_jump_as_a_rolled_eye_tilts() {
    for roll in [30.0_f64, 60.0, 90.0, 150.0] {
        let steepest = 2.0 * (roll / 2.0).to_radians().tan() / STEEP_DEGREES.to_radians().sin();
        let step = 0.1;
        let turns: Vec<f64> = (0..=800).map(|n| turn(f64::from(n) * step, roll)).collect();
        for (before, after) in turns.iter().zip(turns.iter().skip(1)) {
            let turned = after - before;
            assert!(
                (-1e-9..=steepest * step + 1e-9).contains(&turned),
                "rolled by {roll}, turned by {turned} where {} is the most",
                steepest * step
            );
        }
        assert_eq!(turns.first(), Some(&0.0));
        assert!(turns.last().is_some_and(|last| (last - roll).abs() < 1e-9));
    }
}

/// The view a map gives of itself draws the same words when it comes back as a host's: along
/// the screen for the map's own camera, and as the host chose for a host's eye.
#[test]
fn words_survive_the_round_trip_of_a_view() {
    let mut own = ViewState::new(
        PhysicalSize::new(800, 600).expect("non-zero size"),
        WorldCoords::from_lat_lon(LatLon::new(47.0, 11.0), Zoom::new(10.0)),
        Zoom::new(10.0),
        Deg(0.0),
        Rad(0.6),
    );
    own.set_camera_pose(CameraPose {
        position: LatLon::new(47.3, 11.4),
        altitude_meters: 3000.0,
        bearing: Deg(35.0),
        pitch: Deg(55.0),
        roll: Deg(12.0),
    });
    let chosen = SymbolUp::Toward(Vector3::new(0.2, -0.3, 0.9));
    let mut again = own.clone();
    for (symbol_up, turned) in [
        (own.external_view().symbol_up, false),
        (SymbolUp::Ground, true),
        (chosen, true),
    ] {
        let view = ExternalView {
            symbol_up,
            ..own.external_view()
        };
        again
            .set_external_view(view, &ProjectionType::Mercator)
            .expect("the map's own view");
        let turn = again.symbol_turn();
        assert_eq!(turn.abs() > 0.01, turned, "{symbol_up:?}: {turn}");

        let view = again.external_view();
        assert_eq!(view.symbol_up, symbol_up);
        again
            .set_external_view(view, &ProjectionType::Mercator)
            .expect("the same view");
        assert!((again.symbol_turn() - turn).abs() < 1e-9, "{symbol_up:?}");
    }
}
