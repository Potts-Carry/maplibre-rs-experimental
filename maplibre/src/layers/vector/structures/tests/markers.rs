#![allow(clippy::expect_used)]

use super::{super::for_frame, pacing::setup_world};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    style::Style,
    tcs::world::World,
    terrain::{coverage::TerrainCoverageIndex, source::dem_source},
};

/// The world of the paced buildings, with circles in their place.
fn setup() -> (World, Style, [WorldTileCoords; 3]) {
    let (world, buildings, tiles) = setup_world();
    let mut json = serde_json::to_value(&buildings).expect("json");
    json["layers"] = serde_json::json!([
        {"id": "inspected-airspace", "type": "circle", "source": "pick"}
    ]);
    let style: Style = serde_json::from_value(json).expect("style");
    (world, style, tiles)
}

/// Has the next frame draw the terrain of `rendered` only.
fn look_at(world: &mut World, style: &Style, rendered: &[WorldTileCoords]) {
    let dem = dem_source(style).expect("dem");
    let index = TerrainCoverageIndex::build(rendered.iter().copied(), &world.tiles, &dem);
    world.resources.insert(index);
}

#[test]
fn views_of_different_ground_leave_each_other_s_markers_alone() {
    let (mut world, style, tiles) = setup();
    let [here, _, there] = tiles;
    for view in [here, there] {
        look_at(&mut world, &style, &[view]);
        for_frame(&mut world, &style, &tiles);
    }
    for view in [here, there, here, there] {
        look_at(&mut world, &style, &[view]);
        let frame = for_frame(&mut world, &style, &tiles);
        assert_eq!(frame.all.len(), 3);
        assert!(!frame.deferred);
        assert!(frame.dirty.is_empty(), "{view:?} prepares nothing again");
    }
}

#[test]
fn markers_follow_the_terrain_drawn_under_and_next_to_them() {
    let (mut world, style, tiles) = setup();
    let [here, next, there] = tiles;
    let mut prepared = |rendered: &[WorldTileCoords]| {
        look_at(&mut world, &style, rendered);
        let frame = for_frame(&mut world, &style, &[here]);
        frame.dirty.len()
    };
    let parent = here.get_parent().expect("parent");
    assert_eq!(prepared(&[here]), 1);
    assert_eq!(prepared(&[here, there]), 0, "far away");
    assert_eq!(prepared(&[here, next]), 1, "stitched to the next tile");
    assert_eq!(prepared(&[parent]), 1, "coarser ground");
    let finer = WorldTileCoords {
        x: here.x * 2,
        y: here.y * 2,
        z: ZoomLevel::new(5),
    };
    assert_eq!(prepared(&[finer]), 1, "finer ground");
}
