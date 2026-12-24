#![allow(clippy::expect_used)]

use rustc_hash::FxHashSet;

use super::super::{super::finish_tiles_in_use, evict_beyond, CacheBudget};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    tcs::world::World,
    terrain::{request_system::missing_dem_fallback, DemTile, DemTileComponent, LoadedDem},
};

fn tile(x: i32, y: i32, zoom: u8) -> WorldTileCoords {
    WorldTileCoords::from((x, y, ZoomLevel::new(zoom)))
}

fn spawn(world: &mut World, heights: DemTileComponent, coords: WorldTileCoords) {
    world
        .tiles
        .spawn_mut(coords)
        .expect("valid tile")
        .insert(heights);
}

/// A height source whose tiles end above its declared deepest zoom answers "missing" for each
/// finer ancestor, and the way up to the tile that stands in leads through those answers.
#[test]
fn answers_on_the_way_to_coarser_heights_survive_a_full_cache() {
    let style: crate::style::Style = serde_json::from_str(
        r#"{
            "version": 8,
            "sources": {
                "dem": { "type": "raster-dem", "tiles": ["https://dem.example/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 12, "encoding": "terrarium" }
            },
            "layers": [],
            "terrain": { "source": "dem", "exaggeration": 1 }
        }"#,
    )
    .expect("style parses");
    let wanted = [tile(944, 1648, 12), tile(946, 1650, 12)];
    let between = [tile(472, 824, 11), tile(473, 825, 11), tile(236, 412, 10)];
    let stand_in = tile(118, 206, 9);
    let above = tile(59, 103, 8);
    let elsewhere = tile(3, 3, 10);

    let mut world = World::default();
    for coords in wanted.into_iter().chain(between).chain([above, elsewhere]) {
        spawn(&mut world, DemTileComponent::Missing, coords);
    }
    let heights = DemTile::from_image(
        &image::RgbaImage::from_pixel(4, 4, image::Rgba([128, 0, 0, 255])),
        [256.0, 1.0, 1.0 / 256.0, 32_768.0],
    )
    .expect("heights");
    spawn(
        &mut world,
        DemTileComponent::Loaded(LoadedDem::new(heights)),
        stand_in,
    );

    let full = CacheBudget { tiles: 0, bytes: 0 };
    let mut evicted = Vec::new();
    for _ in 0..3 {
        let in_use = finish_tiles_in_use(&world, &style, FxHashSet::from_iter(wanted));
        evicted.extend(evict_beyond(&mut world, &in_use, full));
        for coords in wanted {
            assert_eq!(
                missing_dem_fallback(&world.tiles, coords, 0),
                Some(stand_in)
            );
        }
    }
    evicted.sort_by_key(|coords| u8::from(coords.z));
    assert_eq!(
        evicted,
        [above, elsewhere],
        "only what no wanted tile needs"
    );
}
