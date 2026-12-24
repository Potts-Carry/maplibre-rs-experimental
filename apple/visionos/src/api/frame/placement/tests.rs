use std::ptr;

use super::*;

fn placement(symbol_up: i32) -> MaplibreVisionOSPlacement {
    MaplibreVisionOSPlacement {
        anchor_latitude: 47.0,
        anchor_longitude: 11.0,
        anchor_altitude_meters: 500.0,
        world_from_scene: ptr::null(),
        symbol_up,
        symbol_up_direction: [0.0, 1.0, 0.0],
    }
}

#[test]
fn a_host_has_to_say_what_the_symbols_stand_up_to() {
    assert_eq!(symbol_up(&placement(0)), None);
    assert_eq!(symbol_up(&placement(3)), None);
    assert_eq!(
        symbol_up(&placement(MAPLIBRE_VISIONOS_SYMBOL_UP_GROUND)),
        Some(SymbolUp::Ground)
    );
    assert_eq!(
        symbol_up(&placement(MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD)),
        Some(SymbolUp::Toward(Vector3::new(0.0, 1.0, 0.0)))
    );
}
