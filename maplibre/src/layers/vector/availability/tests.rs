use super::*;
use crate::coords::ZoomLevel;

fn style(json: serde_json::Value) -> Style {
    serde_json::from_value(json).expect("style")
}

fn finish(world: &mut World, coords: WorldTileCoords) {
    world
        .tiles
        .spawn_mut(coords)
        .expect("tile")
        .insert(VectorLayerBucketComponent {
            done: true,
            ..Default::default()
        });
}

/// A map looking closer than its source goes shows the source's last tile, also when it drew
/// frames there before it had the source and finished the deep tile with nothing in it.
#[test]
fn a_tile_finished_before_the_source_was_known_does_not_hide_its_last_zoom() {
    let deep = WorldTileCoords {
        x: 18017,
        y: 10901,
        z: ZoomLevel::new(15),
    };
    let last = deep.get_parent().expect("parent");
    let mut world = World::default();
    DeepestVectorZoom::follow(
        &mut world,
        &style(serde_json::json!({"version": 8, "sources": {}, "layers": []})),
    );
    finish(&mut world, deep);
    assert_eq!(
        VectorTilesDone.get_available_parent(deep, &world),
        Some(deep)
    );

    DeepestVectorZoom::follow(
        &mut world,
        &style(serde_json::json!({
            "version": 8,
            "sources": {"plan": {
                "type": "vector", "maxzoom": 14, "tiles": ["https://plan.invalid/{z}/{x}/{y}.pbf"]
            }},
            "layers": [
                {"id": "water", "type": "fill", "source": "plan", "source-layer": "water"}
            ]
        })),
    );
    assert_eq!(
        VectorTilesDone.get_available_parent(deep, &world),
        Some(deep),
        "what the map shows stays until there is something to take its place"
    );
    finish(&mut world, last);
    assert_eq!(
        VectorTilesDone.get_available_parent(deep, &world),
        Some(last)
    );
}

fn miss_a_source(world: &mut World, coords: WorldTileCoords) {
    finish(world, coords);
    world
        .tiles
        .query_mut::<&mut VectorLayerBucketComponent>(coords)
        .expect("tile")
        .failed = true;
}

/// Live data is drawn while its base map does not answer, but it never takes the place of a
/// base map that is there.
#[test]
fn a_tile_that_a_source_is_missing_from_counts_only_where_no_finished_one_is() {
    let tile = WorldTileCoords {
        x: 4,
        y: 4,
        z: ZoomLevel::new(5),
    };
    let above = tile.get_parent().expect("parent");
    let far_above = above.get_parent().expect("parent");
    let [below, ..] = tile.get_children();
    let [far_below, ..] = below.get_children();
    for (finished, counts) in [
        (None, true),
        (Some(above), false),
        (Some(far_above), false),
        (Some(below), false),
        (Some(far_below), false),
    ] {
        let mut world = World::default();
        for incomplete in [tile, above, below] {
            miss_a_source(&mut world, incomplete);
        }
        if let Some(finished) = finished {
            finish(&mut world, finished);
        }
        assert_eq!(
            VectorTilesDone.has_tile(tile, &world),
            counts,
            "with {finished:?} finished"
        );
        let behind = match finished {
            Some(above) if above.z < tile.z => above,
            _ => tile,
        };
        assert_eq!(
            VectorTilesDone.get_available_parent(tile, &world),
            Some(behind),
            "with {finished:?} finished"
        );
    }
}
