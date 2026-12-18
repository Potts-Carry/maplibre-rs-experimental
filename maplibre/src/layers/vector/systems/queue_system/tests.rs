use rustc_hash::FxHashSet;

use super::phase_cache::{admit_overlay_line, UnmaskedCover};
use crate::coords::{WorldTileCoords, ZoomLevel};

#[test]
fn incoming_detail_keeps_one_complete_volume_and_rim_across_tilt() {
    let root = WorldTileCoords::from((0, 0, ZoomLevel::new(0)));
    let distant = WorldTileCoords::from((17, 27, ZoomLevel::new(6)));
    let parent = WorldTileCoords::from((71, 108, ZoomLevel::new(8)));
    let child = WorldTileCoords::from((142, 216, ZoomLevel::new(9)));
    let neighbour = WorldTileCoords::from((70, 108, ZoomLevel::new(8)));
    let mut cover = UnmaskedCover::default();
    for layer in [7, 9] {
        for tile in [root, parent, child, distant, neighbour, child] {
            cover.add((0, tile, layer));
        }
        assert!(!cover.draws((0, root, layer)));
        assert!(!cover.draws((0, distant, layer)));
        assert!(cover.draws((0, parent, layer)));
        assert!(!cover.draws((0, child, layer)));
        assert!(cover.draws((0, neighbour, layer)));
        cover.add((1, root, layer));
        assert!(cover.draws((1, root, layer)));
    }
    cover.add((0, root, 3));
    assert!(cover.draws((0, root, 3)));
    cover.clear();
    cover.add((0, child, 7));
    cover.add((0, root, 7));
    assert!(cover.draws((0, child, 7)));
    assert!(!cover.draws((0, root, 7)));
}

#[test]
fn overlay_line_keeps_distinct_within_subquadrants_of_same_coarse_tile() {
    let coarse = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(0),
    };
    let quad_a = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(1),
    };
    let quad_b = WorldTileCoords {
        x: 1,
        y: 0,
        z: ZoomLevel::new(1),
    };
    let mut queued = FxHashSet::default();
    assert!(admit_overlay_line(&mut queued, 0, coarse, Some(quad_a), 4));
    assert!(admit_overlay_line(&mut queued, 0, coarse, Some(quad_b), 4));
    assert!(!admit_overlay_line(&mut queued, 0, coarse, Some(quad_a), 4));
}
