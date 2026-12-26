//! Data that changes every second is drawn in every frame, whatever a base map beside it
//! answers.
use image::ImageEncoder;

use super::{
    super::{
        fixture::{Fixture, Kind, TestEnvironment},
        source::{healthy_url, Response},
    },
    render::{assert_center, Frames},
    tests::{inline, NOTHING, WORLD_POLYGON},
};
use crate::{
    coords::{WorldCoords, Zoom},
    io::{
        apc::AsyncProcedureCall,
        tile_retry::{refresh, RequestKind},
        tile_sources::TileKind,
    },
    render::{
        eventually::Eventually::{self, Initialized},
        tile_view_pattern::WgpuTileViewPattern,
        view_state::ViewState,
    },
    schedule::system::System,
    sdf::{
        assets::{
            ImageProviderError, ImageRequest, ImageResolution, ProvideFuture, StyleImageProvider,
        },
        populate_world_system::PopulateWorldSystem as LabelReplies,
        SymbolLayersDataComponent,
    },
    vector::{DefaultVectorTransferables, VectorLayerBucketComponent},
    window::PhysicalSize,
};

const GREEN: [u8; 4] = [0, 255, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];

/// A red base map under a green polygon of live data, which has a label.
fn style(url: &str, maxzoom: u8) -> crate::style::Style {
    let polygon: serde_json::Value = serde_json::from_str(WORLD_POLYGON).expect("polygon");
    serde_json::from_value(serde_json::json!({"version": 8,
        "sources": {
            "base": {"type": "vector", "tiles": [format!("{url}/base/{{z}}/{{x}}/{{y}}")], "maxzoom": maxzoom},
            "live": {"type": "geojson", "data": polygon}},
        "glyphs": format!("{}/healthy/glyphs/{{fontstack}}/{{range}}.pbf", healthy_url(url)),
        "layers": [
            {"id": "base", "source": "base", "source-layer": "land", "type": "fill",
                "paint": {"fill-color": "#ff0000"}},
            {"id": "live", "source": "live", "type": "fill", "paint": {"fill-color": "#00ff00"}},
            {"id": "label", "source": "live", "type": "symbol",
                "layout": {"text-field": "A", "text-font": ["Font A"]}}]}))
    .expect("style")
}

struct Live {
    test: Fixture,
    labels: LabelReplies<TestEnvironment, DefaultVectorTransferables>,
    frames: Frames,
    /// The background where neither the base map nor the live data is.
    blank: [u8; 4],
    /// The frame after a change from which on the picture shows it. The second where the tiles of
    /// the view and the finer ones in their place are more than may be requested at once: those
    /// of the view come first.
    current_in: u32,
}

impl Live {
    async fn new(maxzoom: u8) -> Self {
        let mut test = Fixture::new(Kind::Vector, false).await;
        test.context.style = style(&test.source.url, maxzoom);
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
            current_in: 1,
        }
    }

    async fn frame(&mut self, second: u64) -> Vec<u8> {
        self.test.frame(1 + second * 1000);
        self.draw().await
    }

    /// Draws a frame with what the requests in flight bring.
    async fn draw(&mut self) -> Vec<u8> {
        self.test.receive().await;
        self.labels
            .run(&mut self.test.context)
            .expect("symbol replies");
        self.frames.render(&mut self.test)
    }

    /// Whether a tile that is drawn holds the label of the live data.
    fn holds_label(&self) -> bool {
        let world = &self.test.context.world;
        let Some(Initialized(pattern)) = world.resources.get::<Eventually<WgpuTileViewPattern>>()
        else {
            panic!("the frame has no tiles to draw");
        };
        let mut found = false;
        for tile in pattern.iter() {
            tile.render_kind(TileKind::Vector, |shape| {
                found |= world
                    .tiles
                    .query::<&SymbolLayersDataComponent>(shape.coords())
                    .is_some_and(|tile| {
                        tile.layers.iter().any(|layer| {
                            layer.style_layer_id == "label" && layer.buffer.usable_indices > 0
                        })
                    });
            });
        }
        found
    }

    /// Changes the live data every second and checks that it is drawn, or that what is `behind`
    /// it shows. Returns the seconds at which the base map was asked.
    async fn run(&mut self, seconds: std::ops::Range<u64>, behind: [u8; 4]) -> Vec<u64> {
        let mut asked_at = Vec::new();
        for second in seconds {
            let covered = second % 2 == 0;
            let data = if covered { WORLD_POLYGON } else { NOTHING };
            self.test
                .context
                .set_geojson_data("live", inline(data))
                .expect("set data");
            let before = self.test.source.requests_for("/base/");
            let mut pixels = self.frame(second).await;
            for frame in 1.. {
                let what =
                    format!("second {second}, frame {frame}: the live data is drawn, or gone");
                if frame >= self.current_in {
                    assert_center(&pixels, if covered { GREEN } else { behind }, &what);
                    assert_eq!(self.holds_label(), covered, "{what}, with its label");
                }
                if self.test.kernel.apc().pending() == 0 {
                    break;
                }
                assert!(frame < 2, "{what}: every request has had its place by now");
                pixels = self.draw().await;
            }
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

fn refusals() -> [Refusal; 7] {
    let growing: &[u64] = &[0, 30, 90, 210];
    let temporary: &[u64] = &[0, 1, 3, 7, 15, 31, 61, 91, 121, 151, 181, 211, 241, 271];
    // The server as a whole is left alone for longer and longer.
    let overloaded: &[u64] = &[0, 1, 3, 7, 15, 31, 63, 127, 255];
    [
        (Response::Status(403), growing, Some(450)),
        (Response::Corrupt, growing, Some(450)),
        (Response::Status(404), &[0], None),
        (Response::Status(425), temporary, Some(301)),
        (Response::Status(500), temporary, Some(301)),
        (Response::Status(503), overloaded, Some(511)),
        (Response::RetryAfter(429, 120), &[0, 120, 240], Some(360)),
    ]
}

/// Five minutes beside each refusal, and what follows once the base map is there.
async fn beside_every_refusal(loaded_first: bool) {
    for (answer, asked, back) in refusals() {
        let mut live = Live::new(0).await;
        let mut behind = live.blank;
        if loaded_first {
            live.test.source.set(Response::Bytes(super::tile()));
            assert_center(&live.frame(0).await, GREEN, "both sources have loaded");
            // A tile that is not there is empty; what a server refuses stays as it was.
            if !matches!(answer, Response::Status(404)) {
                behind = RED;
            }
            // The tile is made again, and by now the base map refuses it.
            refresh(&mut live.test.context.world, RequestKind::Vector);
        }
        live.test.source.set(answer);
        assert_eq!(live.run(0..300, behind).await, asked);

        live.test.source.set(Response::Bytes(super::tile()));
        let Some(back) = back else {
            assert!(live.run(300..700, behind).await.is_empty());
            continue;
        };
        assert!(live.run(300..back, behind).await.is_empty());
        assert_eq!(
            live.run(back..back + 60, RED).await,
            [back],
            "a base map that recovers is drawn, and not asked again"
        );
    }
}

#[tokio::test]
async fn live_data_is_drawn_beside_a_base_map_that_never_came() {
    beside_every_refusal(false).await;
}

#[tokio::test]
async fn live_data_is_drawn_beside_a_base_map_that_is_refused_by_now() {
    beside_every_refusal(true).await;
}

/// Labels that wait for their font leave nothing out of the tile's shapes.
#[tokio::test]
async fn a_tile_is_complete_while_a_font_server_asks_to_be_left_alone() {
    let mut live = Live::new(0).await;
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
    let mut live = Live::new(0).await;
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
        live.run(second..second + 1, RED).await;
        if providers.stats().calls > before {
            asked_at.push(second);
        }
    }
    assert_eq!(asked_at, [1, 2, 4, 8, 16, 32]);
}

impl Live {
    /// Looks from `zoom` at a place given in tiles of that zoom.
    fn look(&mut self, zoom: u8, (x, y): (f64, f64)) {
        self.test.context.view_state = ViewState::new(
            PhysicalSize::new(16, 16).expect("size"),
            WorldCoords::from((x * 512.0, y * 512.0)),
            Zoom::new(f64::from(zoom)),
            cgmath::Deg(0.0),
            cgmath::Rad(0.64),
        );
    }

    /// Looks at the middle of the world, where four tiles meet.
    fn look_from(&mut self, zoom: u8) {
        let middle = 2_f64.powi(i32::from(zoom)) / 2.0;
        self.look(zoom, (middle, middle));
    }
}

/// The base map has loaded at one zoom and is refused at the other, where the tiles of the first
/// stand in for it.
async fn between_zooms(from: u8, to: u8, current_in: u32) {
    for answer in [
        Response::Status(403),
        Response::Status(503),
        Response::RetryAfter(429, 120),
    ] {
        let mut live = Live::new(from.max(to)).await;
        if from > to {
            // The first drawing asks for the tile of zoom 0, which would stand in for all others.
            live.test.source.set(Response::Status(403));
            live.run(0..1, live.blank).await;
        }
        live.look_from(from);
        live.test.source.set(Response::Bytes(super::tile()));
        live.run(u64::from(from > to)..3, RED).await;

        live.look_from(to);
        live.current_in = current_in;
        live.test.source.set(answer);
        live.run(3..60, RED).await;
    }
}

#[tokio::test]
async fn live_data_is_drawn_where_a_coarser_tile_stands_in_for_the_base_map() {
    between_zooms(0, 1, 1).await;
    between_zooms(1, 5, 1).await;
}

#[tokio::test]
async fn live_data_is_drawn_where_finer_tiles_stand_in_for_the_base_map() {
    between_zooms(1, 0, 1).await;
    // Four tiles in view and sixteen finer ones.
    between_zooms(4, 1, 2).await;
}

/// After the map zoomed out, one quarter of a tile is covered by a finer one that has its base
/// map, and the others by nothing or by a much coarser one.
#[tokio::test]
async fn live_data_is_drawn_where_a_finer_tile_covers_a_part() {
    for coarser_comes in [false, true] {
        let mut live = Live::new(4).await;
        let behind = if coarser_comes { RED } else { live.blank };
        live.test.source.set(if coarser_comes {
            Response::Bytes(super::tile())
        } else {
            Response::Status(403)
        });
        live.look_from(0);
        live.run(0..3, behind).await;
        live.test.source.set(Response::Bytes(super::tile()));
        live.look(4, (5.5, 5.5));
        live.run(3..6, RED).await;

        // Nine tiles in view and nine finer ones.
        live.current_in = 2;
        live.test.source.set(Response::Status(403));
        live.look(3, (3.25, 3.25));
        live.run(6..20, RED).await;
        live.look(3, (3.75, 3.75));
        live.run(20..40, behind).await;
    }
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
        let pictures = healthy_url(&url);
        test.context.style = serde_json::from_value(serde_json::json!({"version": 8,
            "sources": {
                "base": {"type": "raster", "tiles": [format!("{url}/base/{{z}}/{{x}}/{{y}}")], "maxzoom": 0},
                "live": {"type": "image", "url": format!("{pictures}/healthy/none.png"),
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
            let next = format!("{pictures}/healthy/{second}.png");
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
