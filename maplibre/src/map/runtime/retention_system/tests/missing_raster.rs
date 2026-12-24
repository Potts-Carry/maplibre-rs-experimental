#![cfg(feature = "raster")]
#![allow(clippy::expect_used)]

use rustc_hash::FxHashSet;

use super::{super::finish_tiles_in_use, evict_beyond, CacheBudget};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    io::tile_sources::missing_tile_fallback,
    raster::{
        AvailableRasterLayerData, MissingRasterLayerData, RasterLayerData,
        RasterLayersDataComponent, RasterSourceId,
    },
    tcs::world::World,
};

fn tile(x: i32, y: i32, zoom: u8) -> WorldTileCoords {
    WorldTileCoords::from((x, y, ZoomLevel::new(zoom)))
}

fn spawn(world: &mut World, layer: RasterLayerData, coords: WorldTileCoords) {
    world
        .tiles
        .spawn_mut(coords)
        .expect("valid tile")
        .insert(RasterLayersDataComponent {
            layers: vec![layer],
        });
}

/// A source whose tiles end above its declared deepest zoom answers "missing" for each finer
/// ancestor, and the way up to the tile that stands in leads through those answers.
#[test]
fn answers_on_the_way_to_a_stand_in_survive_a_full_cache() {
    let style: crate::style::Style = serde_json::from_str(
        r#"{
            "version": 8,
            "sources": {
                "chart": { "type": "raster", "tiles": ["https://img.example/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 12 }
            },
            "layers": [{ "id": "chart", "type": "raster", "source": "chart" }]
        }"#,
    )
    .expect("style parses");
    let chart = RasterSourceId::from("chart");
    let missing = |coords| {
        RasterLayerData::Missing(MissingRasterLayerData {
            coords,
            source: chart.clone(),
        })
    };
    let wanted = [tile(472, 824, 11), tile(473, 825, 11)];
    let between = tile(236, 412, 10);
    let stand_in = tile(118, 206, 9);
    let above = tile(59, 103, 8);
    let elsewhere = tile(3, 3, 10);

    let mut world = World::default();
    for coords in wanted.into_iter().chain([between, above, elsewhere]) {
        spawn(&mut world, missing(coords), coords);
    }
    let image = RasterLayerData::Available(AvailableRasterLayerData {
        coords: stand_in,
        source: chart.clone(),
        image: image::RgbaImage::new(4, 4),
    });
    spawn(&mut world, image, stand_in);

    let full = CacheBudget { tiles: 0, bytes: 0 };
    let mut evicted = Vec::new();
    for _ in 0..3 {
        let in_use = finish_tiles_in_use(&world, &style, FxHashSet::from_iter(wanted));
        evicted.extend(evict_beyond(&mut world, &in_use, full));
        for coords in wanted {
            let reached = missing_tile_fallback(coords, 0, |coords| {
                world
                    .tiles
                    .query::<&RasterLayersDataComponent>(coords)
                    .is_some_and(|component| component.source_is_missing(&chart))
            });
            assert_eq!(reached, Some(stand_in));
        }
    }
    evicted.sort_by_key(|coords| u8::from(coords.z));
    assert_eq!(
        evicted,
        [above, elsewhere],
        "only what no wanted tile needs"
    );
}
