//! A change to a GeoJSON source's data refreshes its layers without fetching the tile's other
//! sources again.
use super::{
    super::{
        fixture::{Fixture, Kind},
        source::Response,
    },
    render::{assert_center, Frames},
    tests::{inline, NOTHING, WORLD_POLYGON},
};
use crate::vector::{VectorLayerBucket, VectorLayerBucketComponent};

/// A base map fetched from `path` of the fake server under an inline GeoJSON polygon.
fn style(url: &str, path: &str) -> crate::style::Style {
    let polygon: serde_json::Value = serde_json::from_str(WORLD_POLYGON).expect("polygon");
    serde_json::from_value(serde_json::json!({"version":8,
        "sources":{
            "base":{"type":"vector","tiles":[format!("{url}/{path}/{{z}}/{{x}}/{{y}}")],"maxzoom":0},
            "shapes":{"type":"geojson","data":polygon}},
        "layers":[
            {"id":"base","source":"base","source-layer":"land","type":"fill","paint":{"fill-color":"#ff0000"}},
            {"id":"area","source":"shapes","type":"fill","paint":{"fill-color":"#00ff00"}}]}))
    .expect("style")
}

fn drawn_layers(test: &Fixture) -> Vec<String> {
    let mut drawn: Vec<String> = test
        .context
        .world
        .tiles
        .query::<&VectorLayerBucketComponent>(Default::default())
        .expect("tile")
        .layers
        .iter()
        .filter_map(|layer| match layer {
            VectorLayerBucket::AvailableLayer(bucket)
                if !bucket.buffer.buffer.indices.is_empty() =>
            {
                Some(bucket.style_layer_id.clone())
            }
            _ => None,
        })
        .collect();
    drawn.sort_unstable();
    drawn
}

#[tokio::test]
async fn new_geojson_data_refreshes_its_layers_without_fetching_the_other_sources_again() {
    let mut test = Fixture::new(Kind::Vector, false).await;
    test.context.style = style(&test.source.url, "healthy");
    test.source.set_healthy(Response::Bytes(super::tile()));
    let mut frames = Frames::new(&mut test);
    test.frame(0);
    test.receive().await;
    assert_eq!(test.source.requests_for("/healthy/"), 1);
    assert_eq!(drawn_layers(&test), ["area", "base"]);
    assert_center(
        &frames.render(&mut test),
        [0, 255, 0, 255],
        "the GeoJSON polygon covers the base map",
    );

    test.context
        .set_geojson_data("shapes", inline(NOTHING))
        .expect("set data");
    test.frame(1000);
    assert_eq!(
        test.kernel.apc().pending(),
        1,
        "the tile is requested again"
    );
    test.receive().await;
    assert_eq!(
        test.source.requests_for("/healthy/"),
        1,
        "the base map is not fetched again for a change to the GeoJSON source"
    );
    // Rendering uploads the replacement, which then takes the old layer's place.
    assert_center(
        &frames.render(&mut test),
        [255, 0, 0, 255],
        "the base map shows through where the polygon was",
    );
    assert_eq!(
        drawn_layers(&test),
        ["base"],
        "the base map keeps its geometry and the GeoJSON layer is cleared"
    );

    test.context
        .set_geojson_data("shapes", inline(WORLD_POLYGON))
        .expect("set data again");
    test.frame(2000);
    assert_eq!(
        test.kernel.apc().pending(),
        1,
        "the tile is requested again"
    );
    test.receive().await;
    assert_eq!(test.source.requests_for("/healthy/"), 1);
    assert_center(
        &frames.render(&mut test),
        [0, 255, 0, 255],
        "the new polygon is drawn over the kept base map",
    );
    assert_eq!(drawn_layers(&test), ["area", "base"]);
}

#[tokio::test]
async fn a_retry_of_a_source_that_failed_is_not_narrowed_to_a_geojson_change_made_meanwhile() {
    let mut test = Fixture::new(Kind::Vector, false).await;
    test.context.style = style(&test.source.url, "unstable");
    test.source.set(Response::Bytes(super::tile()));
    test.frame(0);
    test.receive().await;
    assert_eq!(test.source.requests_for("/unstable/"), 1);
    // A refresh of the whole tile while the base map answers 503: the tile keeps what it
    // shows and backs off.
    test.source.set(Response::Status(503));
    crate::io::tile_retry::refresh(
        &mut test.context.world,
        crate::io::tile_retry::RequestKind::Vector,
    );
    test.frame(1);
    test.receive().await;
    assert_eq!(test.source.requests_for("/unstable/"), 2);
    // New GeoJSON data inside the back-off window must not turn the retry into a request
    // for the GeoJSON source alone, or the base map would never be asked for again.
    test.context
        .set_geojson_data("shapes", inline(NOTHING))
        .expect("set data");
    test.source.set(Response::Bytes(super::tile()));
    test.frame(1001);
    test.receive().await;
    assert_eq!(
        test.source.requests_for("/unstable/"),
        3,
        "the retry fetches the base map again, as the attempt that failed did"
    );
}

#[tokio::test]
async fn new_geojson_data_every_second_does_not_ask_for_a_base_map_that_is_refused_by_now() {
    let mut test = Fixture::new(Kind::Vector, false).await;
    test.context.style = style(&test.source.url, "refused");
    test.source.set(Response::Bytes(super::tile()));
    let mut frames = Frames::new(&mut test);
    test.frame(0);
    test.receive().await;
    frames.render(&mut test);
    // The style changes, so the tile is made again, and by now the base map refuses it.
    test.source.set(Response::Status(403));
    crate::io::tile_retry::refresh(
        &mut test.context.world,
        crate::io::tile_retry::RequestKind::Vector,
    );
    let mut asked_at = Vec::new();
    for second in 0..800 {
        if second == 300 {
            test.source.set(Response::Bytes(super::tile()));
        }
        let covered = second % 2 == 0;
        if second > 0 {
            let data = if covered { WORLD_POLYGON } else { NOTHING };
            test.context
                .set_geojson_data("shapes", inline(data))
                .expect("set data");
        }
        let before = test.source.requests_for("/refused/");
        test.frame(1 + second * 1000);
        test.receive().await;
        if test.source.requests_for("/refused/") > before {
            asked_at.push(second);
        }
        let expected = if covered {
            [0, 255, 0, 255]
        } else {
            [255, 0, 0, 255]
        };
        assert_center(
            &frames.render(&mut test),
            expected,
            "the new data is drawn at once, over the base map that the tile keeps",
        );
    }
    assert_eq!(
        asked_at,
        [0, 30, 90, 210, 450],
        "the base map waits out its own pauses, which grow, until it comes"
    );
}

/// A polygon over the north-west quarter of its tile.
fn north_west_quarter() -> Vec<u8> {
    use geozero::mvt::{tile, Message, Tile};
    Tile {
        layers: vec![tile::Layer {
            version: 2,
            name: "land".into(),
            features: vec![tile::Feature {
                id: Some(1),
                tags: vec![],
                r#type: Some(tile::GeomType::Polygon as i32),
                geometry: vec![9, 0, 0, 26, 4096, 0, 0, 4096, 4095, 0, 15],
            }],
            keys: vec![],
            values: vec![],
            extent: Some(4096),
        }],
    }
    .encode_to_vec()
}

#[tokio::test]
async fn a_source_that_ends_sooner_is_cut_from_its_last_tile_into_the_deeper_tiles() {
    use crate::{
        coords::{WorldCoords, WorldTileCoords, Zoom},
        render::view_state::ViewState,
        style::source::Source,
    };

    let mut test = Fixture::new(Kind::Vector, true).await;
    if let Some(Source::Vector(healthy)) = test.context.style.sources.get_mut("healthy") {
        healthy.maxzoom = Some(1);
    }
    test.source.set_healthy(Response::Bytes(super::tile()));
    test.source.set(Response::Bytes(north_west_quarter()));
    test.context.view_state = ViewState::new(
        crate::window::PhysicalSize::new(16, 16).expect("size"),
        WorldCoords::from((384.0, 384.0)),
        Zoom::new(1.0),
        cgmath::Deg(0.0),
        cgmath::Rad(0.64),
    );
    let mut frames = Frames::new(&mut test);
    test.frame(0);
    test.receive().await;
    assert!(
        test.source.requested("/healthy/1/0/0"),
        "the source that reaches the view's zoom is asked for the view's tile"
    );
    assert!(
        test.source.requested("/unstable/0/0/0"),
        "the source that ends at zoom 0 is asked for its tile there"
    );
    assert!(
        !test.source.requested("/unstable/1/"),
        "and never for a tile past its last zoom"
    );
    assert_eq!(
        test.source.requests_for("/unstable/0/0/0"),
        1,
        "the ancestor is fetched once however many tiles are cut from it"
    );
    let child = WorldTileCoords::from((0, 0, 1_u8.into()));
    let tile = test
        .context
        .world
        .tiles
        .query::<&VectorLayerBucketComponent>(child)
        .expect("the view's tile");
    assert!(tile.done && !tile.failed);
    let mut drawn: Vec<&str> = tile
        .layers
        .iter()
        .filter_map(|layer| match layer {
            VectorLayerBucket::AvailableLayer(bucket)
                if !bucket.buffer.buffer.indices.is_empty() =>
            {
                Some(bucket.style_layer_id.as_str())
            }
            _ => None,
        })
        .collect();
    drawn.sort_unstable();
    assert_eq!(drawn, ["healthy", "land"], "both sources reach the tile");
    assert_center(
        &frames.render(&mut test),
        [0, 255, 0, 255],
        "the quarter of the zoom 0 tile is drawn across the tile, over the deeper source",
    );
}

/// What left the graphics memory is requested anew, but not from a source that refuses it.
#[tokio::test]
async fn a_base_map_that_was_thrown_out_waits_for_its_source() {
    use crate::{
        coords::WorldTileCoords,
        io::tile_retry::{refresh, RequestKind},
        render::eventually::Eventually,
        style::source::Source,
        vector::VectorBufferPool,
    };

    let mut test = Fixture::new(Kind::Vector, false).await;
    test.context.style = style(&test.source.url, "refused");
    if let Some(Source::Vector(base)) = test.context.style.sources.get_mut("base") {
        base.maxzoom = Some(1);
    }
    test.context
        .set_geojson_data("shapes", inline(NOTHING))
        .expect("set data");
    look_at_zoom_1(&mut test, (256.0, 256.0));
    test.source.set(Response::Bytes(super::tile()));
    let mut frames = Frames::new(&mut test);
    test.frame(0);
    test.receive().await;
    let red = [255, 0, 0, 255];
    assert_center(&frames.render(&mut test), red, "the base map has loaded");

    test.source.set(Response::Status(403));
    refresh(&mut test.context.world, RequestKind::Vector);
    test.frame(1000);
    test.receive().await;
    assert_center(
        &frames.render(&mut test),
        red,
        "it stays when it is refused",
    );

    let asked = test.source.requests_for("/refused/");
    let Some(Eventually::Initialized(pool)) = test
        .context
        .world
        .resources
        .get_mut::<Eventually<VectorBufferPool>>()
    else {
        panic!("a pool");
    };
    pool.remove_tile(WorldTileCoords::from((0, 0, 1_u8.into())));
    for time in [2000, 3000, 30_999] {
        test.frame(time);
        assert_eq!(test.kernel.apc().pending(), 0, "a request at {time} ms");
        assert_ne!(
            frames.render(&mut test)[..4],
            red,
            "the base map has left the graphics memory"
        );
    }
    test.source.set(Response::Bytes(super::tile()));
    test.frame(31_000);
    test.receive().await;
    assert!(test.source.requests_for("/refused/") > asked);
    assert_center(&frames.render(&mut test), red, "the base map is back");
}

fn look_at_zoom_1(test: &mut Fixture, place: (f64, f64)) {
    use crate::{
        coords::{WorldCoords, Zoom},
        render::view_state::ViewState,
    };
    test.context.view_state = ViewState::new(
        crate::window::PhysicalSize::new(16, 16).expect("size"),
        WorldCoords::from(place),
        Zoom::new(1.0),
        cgmath::Deg(0.0),
        cgmath::Rad(0.64),
    );
}

/// A refresh of the live data alone completes no tile that its base map is missing from, so the
/// coarser tile that has one stays in its place.
#[tokio::test]
async fn new_geojson_data_does_not_take_the_base_map_of_a_coarser_tile_away() {
    use crate::style::source::Source;

    let mut test = Fixture::new(Kind::Vector, false).await;
    test.context.style = style(&test.source.url, "refused");
    if let Some(Source::Vector(base)) = test.context.style.sources.get_mut("base") {
        base.maxzoom = Some(1);
    }
    test.context
        .set_geojson_data("shapes", inline(NOTHING))
        .expect("set data");
    test.source.set(Response::Bytes(super::tile()));
    let mut frames = Frames::new(&mut test);
    test.frame(0);
    test.receive().await;
    frames.render(&mut test);

    test.source.set(Response::Status(403));
    look_at_zoom_1(&mut test, (512.0, 512.0));
    for second in 1..7 {
        let covered = second % 2 == 1;
        let data = if covered { WORLD_POLYGON } else { NOTHING };
        test.context
            .set_geojson_data("shapes", inline(data))
            .expect("set data");
        test.frame(second * 1000);
        test.receive().await;
        let pixels = frames.render(&mut test);
        if !covered {
            assert_center(
                &pixels,
                [255, 0, 0, 255],
                "the base map of the coarser tile is drawn",
            );
        }
    }
}
