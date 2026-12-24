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
