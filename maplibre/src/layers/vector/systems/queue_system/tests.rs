use rustc_hash::FxHashSet;

use super::atomic_cover::{
    admit_overlay_line, allows_shared_overscale, within_shared_overscale, UnmaskedCover,
};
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

#[test]
fn target_aware_overscale_guard_rejects_coarse_root_and_allows_clamped_maxzoom() {
    assert!(!within_shared_overscale(0, 9));
    assert!(!within_shared_overscale(4, 9));
    assert!(!within_shared_overscale(6, 9));
    assert!(within_shared_overscale(7, 9));
    assert!(within_shared_overscale(8, 9));
    assert!(within_shared_overscale(9, 9));
    // Target z=13 clamped to source_maxzoom=10 gives effective_target_z=10 -> delta 0 allowed.
    let eff = 13_u8.min(10);
    assert!(within_shared_overscale(10, eff));
    assert!(within_shared_overscale(8, eff));
    assert!(!within_shared_overscale(0, eff));
    assert!(allows_shared_overscale(10, 14, None));
    assert!(allows_shared_overscale(10, 14, Some(10)));
    assert!(!allows_shared_overscale(8, 14, Some(12)));
}

#[test]
fn atomic_sibling_wait_holds_partial_quadrant_until_non_failed_sibling_lands() {
    use super::atomic_cover::{collect_incomplete_from_iter, AtomicSiblingWait};
    use crate::{tcs::world::World, vector::VectorLayerBucketComponent};

    let mut world = World::default();
    let root = WorldTileCoords::from((0, 0, ZoomLevel::new(0)));
    let target_a = WorldTileCoords::from((142, 216, ZoomLevel::new(9)));
    let target_b = WorldTileCoords::from((143, 216, ZoomLevel::new(9)));
    let parent = target_a.get_parent().expect("parent");
    assert_eq!(target_b.get_parent(), Some(parent));

    let entries = vec![
        (target_a, vec![(0, target_a)]),
        (target_b, vec![(0, root)]),
    ];
    let incomplete = collect_incomplete_from_iter(&world.tiles, Some(12), entries.clone());
    assert!(incomplete.contains(&(0, parent)));
    let mut wait = AtomicSiblingWait::default();
    wait.set_for_test(Some(12), incomplete);
    assert!(
        wait.waits_on_sibling(Some(12), 0, target_a, target_a),
        "partial quadrant should wait while non-failed sibling only has z=0 fallback"
    );
    assert!(
        !wait.waits_on_sibling(Some(12), 0, target_a, parent),
        "ancestor stand-in covering the parent cleanly is not blocked by sibling wait"
    );

    // Once sibling fails permanently, do not starve the ready quadrant.
    let mut tile = world.tiles.spawn_mut(target_b).expect("spawn");
    tile.insert(VectorLayerBucketComponent {
        done: true,
        failed: true,
        ..Default::default()
    });
    let after_fail = collect_incomplete_from_iter(&world.tiles, Some(12), entries);
    assert!(!after_fail.contains(&(0, parent)));
    wait.set_for_test(Some(12), after_fail);
    assert!(!wait.waits_on_sibling(Some(12), 0, target_a, target_a));
}
