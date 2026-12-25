//! Where the host puts the scene, as the C struct gives it.

use cgmath::Vector3;
use maplibre::{
    coords::LatLon,
    render::{
        view_state::{ExternalAnchor, SymbolUp},
        xr::ScenePlacement,
    },
};

use super::{column_major, MaplibreVisionOSPlacement};

/// The symbols stand up to the ground where the eye looks.
pub const MAPLIBRE_VISIONOS_SYMBOL_UP_GROUND: i32 = 1;
/// The symbols stand up to the placement's `symbol_up_direction`.
pub const MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD: i32 = 2;

/// The placement the host describes; `None`, with the reason in the log, without a matrix or
/// without a choice of what the symbols stand up to.
///
/// # Safety
///
/// The matrix pointer must be null or address 16 floats that live for the call.
pub(super) unsafe fn scene_placement(
    placement: &MaplibreVisionOSPlacement,
) -> Option<ScenePlacement> {
    if placement.world_from_scene.is_null() {
        tracing::error!("the placement has no matrix");
        return None;
    }
    // SAFETY: the caller vouches for 16 floats behind a pointer that is not null.
    let matrix = unsafe { std::slice::from_raw_parts(placement.world_from_scene, 16) };
    Some(ScenePlacement {
        anchor: ExternalAnchor {
            position: LatLon::new(placement.anchor_latitude, placement.anchor_longitude),
            altitude_meters: placement.anchor_altitude_meters,
        },
        world_from_scene: column_major(matrix),
        symbol_up: symbol_up(placement)?,
    })
}

/// What the symbols stand up to. A host that leaves the struct at zero has not chosen, and a
/// guess would show in its pictures only.
fn symbol_up(placement: &MaplibreVisionOSPlacement) -> Option<SymbolUp> {
    match placement.symbol_up {
        MAPLIBRE_VISIONOS_SYMBOL_UP_GROUND => Some(SymbolUp::Ground),
        MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD => {
            let [x, y, z] = placement.symbol_up_direction.map(f64::from);
            Some(SymbolUp::Toward(Vector3::new(x, y, z)))
        }
        other => {
            tracing::error!(
                symbol_up = other,
                "the placement does not say what the symbols stand up to"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests;
