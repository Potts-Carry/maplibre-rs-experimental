//! Coarse `z = 5` ancestor requests for draped terrain vector tiles so bundled world water
//! and coastlines stay continuously covered while higher-zoom tiles load asynchronously.

use rustc_hash::FxHashSet;

use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    tcs::world::World,
};

/// Maximum zoom guaranteed resident in bundled offline world basemap archives (`z0..=z5`).
pub(crate) const DRAPE_BASE_ANCESTOR_ZOOM: u8 = 5;

/// Returns the deduplicated coarse `z = 5` ancestors covering any tile in `drapes` above `z = 5`
/// that is not yet uploaded on GPU, bounded to avoid saturating tile request budgets.
pub(crate) fn plan_drape_base_ancestors(
    world: &World,
    drapes: &[WorldTileCoords],
) -> Vec<WorldTileCoords> {
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for &coords in drapes {
        let z = u8::from(coords.z);
        if z <= DRAPE_BASE_ANCESTOR_ZOOM {
            continue;
        }
        if super::tile_spawned(world, coords) && crate::vector::geometry_uploaded(coords, world) {
            continue;
        }
        let shift = z - DRAPE_BASE_ANCESTOR_ZOOM;
        let ancestor = WorldTileCoords {
            x: coords.x >> shift,
            y: coords.y >> shift,
            z: ZoomLevel::new(DRAPE_BASE_ANCESTOR_ZOOM),
        };
        if seen.insert(ancestor) {
            out.push(ancestor);
            if out.len() >= 8 {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{plan_drape_base_ancestors, DRAPE_BASE_ANCESTOR_ZOOM};
    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        tcs::world::World,
        vector::VectorLayerBucketComponent,
    };

    #[test]
    fn high_zoom_unuploaded_drapes_request_deduped_z5_ancestor() {
        let mut world = World::default();
        let a = WorldTileCoords {
            x: 150,
            y: 192,
            z: ZoomLevel::new(9),
        };
        let b = WorldTileCoords {
            x: 151,
            y: 192,
            z: ZoomLevel::new(9),
        };
        let got = plan_drape_base_ancestors(&world, &[a, b]);
        assert_eq!(
            got,
            vec![WorldTileCoords {
                x: 150 >> (9 - DRAPE_BASE_ANCESTOR_ZOOM),
                y: 192 >> (9 - DRAPE_BASE_ANCESTOR_ZOOM),
                z: ZoomLevel::new(DRAPE_BASE_ANCESTOR_ZOOM),
            }]
        );

        // Once both high-zoom tiles are uploaded on GPU, no extra z5 ancestor request is needed.
        for c in [a, b] {
            let mut tile = world.tiles.spawn_mut(c).expect("spawn");
            tile.insert(VectorLayerBucketComponent {
                done: true,
                uploaded_stamp: Some((1, 0)),
                ..Default::default()
            });
        }
        assert!(plan_drape_base_ancestors(&world, &[a, b]).is_empty());
    }
}
