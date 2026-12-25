use super::*;
use crate::{coords::ZoomLevel, vector::VectorLayerBucketComponent};

fn style() -> Style {
    serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {"live": {"type": "geojson", "data": {"type": "FeatureCollection", "features": []}}},
        "layers": [{"id": "live", "type": "fill", "source": "live"}]
    }))
    .expect("style")
}

fn insert(world: &mut World, coords: WorldTileCoords, failed: bool) {
    world
        .tiles
        .spawn_mut(coords)
        .expect("tile")
        .insert(VectorLayerBucketComponent {
            done: true,
            failed,
            ..Default::default()
        });
}

fn at(z: u8) -> WorldTileCoords {
    WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::new(z),
    }
}

#[test]
fn a_coarser_tile_stands_in_only_where_its_grid_is_fine_enough() {
    let mut world = World::default();
    insert(&mut world, at(5), false);
    for (z, expected) in [
        (5, vec![]),
        (6, vec![at(5)]),
        (9, vec![at(5)]),
        (10, vec![]),
    ] {
        assert_eq!(
            stand_ins(&style(), &world, [at(z)].into_iter()).coarser,
            expected,
            "for a tile at zoom {z}"
        );
    }
    insert(&mut world, at(6), true);
    assert_eq!(
        stand_ins(&style(), &world, [at(6), at(7)].into_iter()),
        StandIns {
            coarser: vec![at(5)],
            finer: Vec::new(),
        },
        "a tile that a source is missing from needs one, and one tile is named once"
    );
}

#[test]
fn finer_tiles_stand_in_for_one_that_has_not_come() {
    let mut world = World::default();
    let children = at(5).get_children();
    for child in children.into_iter().take(2) {
        insert(&mut world, child, false);
    }
    insert(&mut world, at(4), false);
    let mut found = stand_ins(&style(), &world, [at(5)].into_iter());
    assert_eq!(found.coarser, [at(4)]);
    assert_eq!(found.finer, children[..2]);

    for child in children {
        insert(&mut world, child, false);
    }
    found = stand_ins(&style(), &world, [at(5)].into_iter());
    assert!(found.coarser.is_empty(), "the finer tiles cover all of it");
    assert_eq!(found.finer, children);
}
