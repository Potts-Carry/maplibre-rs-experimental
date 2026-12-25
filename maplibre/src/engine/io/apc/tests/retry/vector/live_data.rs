//! Data that changes every second reaches its tile in every frame, whatever a base map beside
//! it answers.
use image::ImageEncoder;

use super::{
    super::{
        fixture::{Fixture, Kind, TestEnvironment},
        source::Response,
    },
    render::{assert_center, Frames},
    tests::{inline, NOTHING, WORLD_POLYGON},
};
use crate::{
    io::{
        apc::AsyncProcedureCall,
        tile_retry::{refresh, RequestKind},
    },
    schedule::system::System,
    sdf::{
        assets::{
            ImageProviderError, ImageRequest, ImageResolution, ProvideFuture, StyleImageProvider,
        },
        populate_world_system::PopulateWorldSystem as LabelReplies,
        SymbolLayersDataComponent,
    },
    vector::{DefaultVectorTransferables, VectorLayerBucket, VectorLayerBucketComponent},
};

const GREEN: [u8; 4] = [0, 255, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

/// A red base map under a green polygon of live data, which has a label.
fn style(url: &str) -> crate::style::Style {
    let polygon: serde_json::Value = serde_json::from_str(WORLD_POLYGON).expect("polygon");
    serde_json::from_value(serde_json::json!({"version": 8,
        "sources": {
            "base": {"type": "vector", "tiles": [format!("{url}/base/{{z}}/{{x}}/{{y}}")], "maxzoom": 0},
            "live": {"type": "geojson", "data": polygon}},
        "glyphs": format!("{url}/healthy/glyphs/{{fontstack}}/{{range}}.pbf"),
        "layers": [
            {"id": "base", "source": "base", "source-layer": "land", "type": "fill",
                "paint": {"fill-color": "#ff0000"}},
            {"id": "live", "source": "live", "type": "fill", "paint": {"fill-color": "#00ff00"}},
            {"id": "label", "source": "live", "type": "symbol",
                "layout": {"text-field": "A", "text-font": ["Font A"]}}]}))
    .expect("style")
}

/// Where the live data is looked for.
#[derive(Clone, Copy)]
enum Seen {
    /// In the picture, over this colour.
    Over([u8; 4]),
    /// In the tile alone: one without its base map is not drawn.
    InTheTile,
}

struct Live {
    test: Fixture,
    labels: LabelReplies<TestEnvironment, DefaultVectorTransferables>,
    frames: Frames,
    /// The background where neither the base map nor the live data is.
    blank: [u8; 4],
}

impl Live {
    async fn new() -> Self {
        let mut test = Fixture::new(Kind::Vector, false).await;
        test.context.style = style(&test.source.url);
        let glyphs = include_bytes!("../../../../../../../../data/0-255.pbf");
        test.source.set_healthy(Response::Bytes(glyphs.to_vec()));
        let mut frames = Frames::new(&mut test);
        let pixels = frames.render(&mut test);
        let blank = pixels[..4].try_into().expect("a pixel");
        Self {
            labels: LabelReplies::new(&test.kernel),
            test,
            frames,
            blank,
        }
    }

    async fn frame(&mut self, second: u64) -> Vec<u8> {
        self.test.frame(1 + second * 1000);
        self.test.receive().await;
        self.labels
            .run(&mut self.test.context)
            .expect("symbol replies");
        self.frames.render(&mut self.test)
    }

    /// Whether the tile holds the polygon of the live data.
    fn holds_live_data(&self) -> bool {
        self.test
            .context
            .world
            .tiles
            .query::<&VectorLayerBucketComponent>(Default::default())
            .is_some_and(|tile| {
                tile.layers.iter().any(|layer| {
                    matches!(layer, VectorLayerBucket::AvailableLayer(bucket)
                        if bucket.style_layer_id == "live" && bucket.buffer.usable_indices > 0)
                })
            })
    }

    /// Whether the tile holds the label of the live data.
    fn holds_label(&self) -> bool {
        self.test
            .context
            .world
            .tiles
            .query::<&SymbolLayersDataComponent>(Default::default())
            .is_some_and(|tile| {
                tile.layers
                    .iter()
                    .any(|layer| layer.style_layer_id == "label" && layer.buffer.usable_indices > 0)
            })
    }

    /// Changes the live data every second and checks that it is there, or gone, at once.
    /// Returns the seconds at which the base map was asked.
    async fn run(&mut self, seconds: std::ops::Range<u64>, seen: Seen) -> Vec<u64> {
        let mut asked_at = Vec::new();
        for second in seconds {
            let covered = second % 2 == 0;
            let data = if covered { WORLD_POLYGON } else { NOTHING };
            self.test
                .context
                .set_geojson_data("live", inline(data))
                .expect("set data");
            let before = self.test.source.requests_for("/base/");
            let pixels = self.frame(second).await;
            let what = format!("second {second}: the live data is there, or gone, at once");
            match seen {
                Seen::Over(behind) => {
                    assert_center(&pixels, if covered { GREEN } else { behind }, &what);
                }
                Seen::InTheTile => assert_eq!(self.holds_live_data(), covered, "{what}"),
            }
            assert_eq!(self.holds_label(), covered, "{what}, with its label");
            if self.test.source.requests_for("/base/") > before {
                asked_at.push(second);
            }
        }
        asked_at
    }
}

/// What a base map answers for five minutes, when it is asked meanwhile, and when it is asked
/// next, by which time it has recovered.
type Refusal = (Response, &'static [u64], Option<u64>);

fn refusals() -> [Refusal; 6] {
    let growing: &[u64] = &[0, 30, 90, 210];
    let temporary: &[u64] = &[0, 1, 3, 7, 15, 31, 61, 91, 121, 151, 181, 211, 241, 271];
    [
        (Response::Status(403), growing, Some(450)),
        (Response::Corrupt, growing, Some(450)),
        (Response::Status(404), &[0], None),
        (Response::Status(425), temporary, Some(301)),
        (Response::Status(503), temporary, Some(301)),
        (Response::RetryAfter(429, 120), &[0, 120, 240], Some(360)),
    ]
}

/// Five minutes beside each refusal, and what follows once the base map is there.
async fn beside_every_refusal(loaded_first: bool) {
    for (answer, asked, back) in refusals() {
        let mut live = Live::new().await;
        let is_missing = matches!(answer, Response::Status(404));
        let mut seen = if is_missing {
            Seen::Over(live.blank)
        } else {
            Seen::InTheTile
        };
        if loaded_first {
            live.test.source.set(Response::Bytes(super::tile()));
            assert_center(&live.frame(0).await, GREEN, "both sources have loaded");
            // A tile that is not there is empty; what a server refuses stays as it was.
            if !is_missing {
                seen = Seen::Over(RED);
            }
            // The tile is made again, and by now the base map refuses it.
            refresh(&mut live.test.context.world, RequestKind::Vector);
        }
        live.test.source.set(answer);
        assert_eq!(live.run(0..300, seen).await, asked);

        live.test.source.set(Response::Bytes(super::tile()));
        let Some(back) = back else {
            assert!(live.run(300..700, seen).await.is_empty());
            continue;
        };
        assert!(live.run(300..back, seen).await.is_empty());
        assert_eq!(
            live.run(back..back + 60, Seen::Over(RED)).await,
            [back],
            "a base map that recovers is drawn, and not asked again"
        );
    }
}

#[tokio::test]
async fn live_data_reaches_its_tile_beside_a_base_map_that_never_came() {
    beside_every_refusal(false).await;
}

#[tokio::test]
async fn live_data_is_drawn_beside_a_base_map_that_is_refused_by_now() {
    beside_every_refusal(true).await;
}

/// Labels that wait for their font leave nothing out of the tile's shapes.
#[tokio::test]
async fn a_tile_is_complete_while_a_font_server_asks_to_be_left_alone() {
    let mut live = Live::new().await;
    live.test.source.set_healthy(Response::RetryAfter(503, 120));
    live.test.source.set(Response::Status(503));
    live.frame(0).await;
    live.test.source.set(Response::Bytes(super::tile()));
    let pixels = live.frame(1).await;

    assert_center(&pixels, GREEN, "both sources have loaded");
    assert!(!live.holds_label());
    let tiles = &live.test.context.world.tiles;
    let tile = tiles
        .query::<&VectorLayerBucketComponent>(Default::default())
        .expect("the tile");
    assert!(tile.done && !tile.failed);
}

fn picture(color: [u8; 4]) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&color, 1, 1, image::ExtendedColorType::Rgba8)
        .expect("PNG");
    bytes
}

#[tokio::test]
async fn live_pictures_are_drawn_beside_a_base_map_that_refuses() {
    for (answer, asked, _) in refusals() {
        let mut test = Fixture::new(Kind::Raster, false).await;
        let url = test.source.url.clone();
        test.context.style = serde_json::from_value(serde_json::json!({"version": 8,
            "sources": {
                "base": {"type": "raster", "tiles": [format!("{url}/base/{{z}}/{{x}}/{{y}}")], "maxzoom": 0},
                "live": {"type": "image", "url": format!("{url}/healthy/none.png"),
                    "coordinates": [[-180, 85.0511], [180, 85.0511], [180, -85.0511], [-180, -85.0511]]}},
            "layers": [{"id": "base", "source": "base", "type": "raster"},
                {"id": "live", "source": "live", "type": "raster",
                    "paint": {"raster-fade-duration": 0}}]}))
        .expect("style");
        test.source.set(answer);
        let mut frames = Frames::new(&mut test);
        let mut asked_at = Vec::new();
        for second in 0..300 {
            let color = if second % 2 == 0 { GREEN } else { RED };
            test.source.set_healthy(Response::Bytes(picture(color)));
            let next = format!("{url}/healthy/{second}.png");
            test.context
                .mutate_style(|style| style.update_image_source("live", next, None))
                .expect("new picture");
            let before = test.source.requests_for("/base/");
            test.frame(1 + second * 1000);
            test.receive().await;
            assert_center(
                &frames.render(&mut test),
                color,
                &format!("second {second}: the picture of this second is drawn"),
            );
            if test.source.requests_for("/base/") > before {
                asked_at.push(second);
            }
        }
        assert_eq!(asked_at, asked);
    }
}

/// Has no image yet, whenever it is asked.
struct NotYet;

impl StyleImageProvider for NotYet {
    fn generation(&self) -> String {
        "test".into()
    }

    fn provide(&self, _request: ImageRequest) -> ProvideFuture<'_> {
        Box::pin(async {
            Err::<ImageResolution, _>(ImageProviderError::Unavailable("not yet".into()))
        })
    }
}

/// Signs of a source that stays as it is wait for their image beside the live data.
#[tokio::test]
async fn an_image_provider_is_asked_less_and_less_often_beside_live_data() {
    let mut live = Live::new().await;
    live.test.source.set(Response::Bytes(super::tile()));
    live.frame(0).await;
    let mut style = serde_json::to_value(&live.test.context.style).expect("style");
    style["sources"]["signs"] = serde_json::json!({"type": "geojson", "data":
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [10, 10]}}});
    style["layers"].as_array_mut().expect("layers").push(
        serde_json::json!({"id": "signs", "source": "signs", "type": "symbol",
            "layout": {"icon-image": "sign:1"}}),
    );
    live.test.context.style = serde_json::from_value(style).expect("style");
    let providers = live
        .test
        .kernel
        .apc()
        .image_providers()
        .expect("the workers' providers")
        .clone();
    providers.register("sign", std::sync::Arc::new(NotYet));

    refresh(&mut live.test.context.world, RequestKind::Vector);
    let mut asked_at = Vec::new();
    for second in 1..40 {
        let before = providers.stats().calls;
        live.run(second..second + 1, Seen::Over(RED)).await;
        if providers.stats().calls > before {
            asked_at.push(second);
        }
    }
    assert_eq!(asked_at, [1, 2, 4, 8, 16, 32]);
}
