//! A map looking closer than its vector sources go draws from their last tiles, also after a
//! change of style moved the deepest zoom.

#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::time::Duration;

use geozero::mvt::{tile, Message as _, Tile};
use maplibre::{
    background::BackgroundPlugin,
    headless::{
        create_headless_renderer_with_loader,
        map::{
            readback::{FrameReadback, PixelLayout},
            HeadlessMap,
        },
    },
    io::{
        resource_loader::SharedLoader,
        source_client::{HttpClient, SourceFetchError},
    },
    render::settings::{Msaa, RendererSettings},
    style::Style,
    vector::{DefaultVectorTransferables, VectorPlugin},
    RenderPlugin,
};

const SIZE: u32 = 128;
const LAND: [u8; 3] = [0, 255, 0];

/// Answers every request at once with a tile that is land from edge to edge.
#[derive(Clone)]
struct LandEverywhere;

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for LandEverywhere {
    async fn fetch(&self, _url: &str) -> Result<Vec<u8>, SourceFetchError> {
        let mut feature = tile::Feature::default();
        feature.set_type(tile::GeomType::Polygon);
        // A square that starts 64 units outside the tile and ends 64 units beyond it.
        feature.geometry = vec![9, 127, 127, 26, 8448, 0, 0, 8448, 8447, 0, 15];
        Ok(Tile {
            layers: vec![tile::Layer {
                name: "land".to_owned(),
                version: 2,
                extent: Some(4096),
                features: vec![feature],
                ..Default::default()
            }],
        }
        .encode_to_vec())
    }
}

/// A map at zoom 15.5, closer than its land goes, with or without its land and a route whose
/// tiles go deeper than that.
fn style(land: bool, route: bool) -> Style {
    let mut sources = serde_json::Map::new();
    let mut layers = vec![serde_json::json!(
        {"id": "sea", "type": "background", "paint": {"background-color": "#0000ff"}}
    )];
    if land {
        sources.insert(
            "base".to_owned(),
            serde_json::json!({"type": "vector", "maxzoom": 14,
                "tiles": ["https://tiles.test/{z}/{x}/{y}.pbf"]}),
        );
        layers.push(serde_json::json!(
            {"id": "land", "type": "fill", "source": "base", "source-layer": "land",
             "paint": {"fill-color": "#00ff00", "fill-antialias": false}}
        ));
    }
    if route {
        sources.insert(
            "route".to_owned(),
            serde_json::json!({"type": "geojson", "data": {"type": "Feature", "properties": {},
                "geometry": {"type": "LineString", "coordinates": [[17.0, 51.0], [17.1, 51.1]]}}}),
        );
        layers.push(serde_json::json!(
            {"id": "route", "type": "line", "source": "route"}
        ));
    }
    serde_json::from_value(serde_json::json!({
        "version": 8, "center": [17.2, 51.2], "zoom": 15.5, "sources": sources, "layers": layers
    }))
    .expect("style")
}

/// Draws a map whose worker tasks run only while [`Self::let_every_tile_arrive`] waits.
struct Host {
    runtime: tokio::runtime::Runtime,
    map: HeadlessMap,
    readback: FrameReadback,
}

impl Host {
    fn new(style: Style) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let settings = RendererSettings {
            msaa: Msaa { samples: 1 },
            ..Default::default()
        };
        let (kernel, renderer) = runtime
            .block_on(create_headless_renderer_with_loader(
                SIZE,
                SIZE,
                settings,
                SharedLoader::new(LandEverywhere),
            ))
            .expect("renderer");
        let map = HeadlessMap::new(
            style,
            renderer,
            kernel,
            vec![
                Box::new(RenderPlugin),
                Box::new(BackgroundPlugin),
                Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            ],
        )
        .expect("map");
        let readback = FrameReadback::new(&map, SIZE, SIZE);
        Self {
            runtime,
            map,
            readback,
        }
    }

    fn draw(&mut self) {
        let _entered = self.runtime.enter();
        self.map
            .frame_input_mut()
            .advance(Duration::from_millis(16));
        self.map.run_frame().expect("frame");
    }

    fn let_every_tile_arrive(&self) {
        self.runtime.block_on(async {
            while tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks()
                > 0
            {
                tokio::task::yield_now().await;
            }
        });
    }

    fn settle(&mut self) {
        for _ in 0..200 {
            self.draw();
            self.let_every_tile_arrive();
            if !self.map.needs_redraw() {
                return;
            }
        }
        panic!("the map does not settle: {:?}", self.map.redraw_reasons());
    }

    /// How many pixels of the last frame are not land.
    fn pixels_without_land(&mut self) -> usize {
        let mut pixels = vec![0_u8; self.readback.frame_len(PixelLayout::Rgba8)];
        self.readback
            .read_into_blocking(
                &self.map,
                self.map.head_texture().expect("picture"),
                PixelLayout::Rgba8,
                &mut pixels,
            )
            .expect("readback");
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[..3] != LAND)
            .count()
    }
}

#[test]
fn a_source_that_arrives_after_the_first_frames_is_drawn_past_its_last_zoom() {
    let mut host = Host::new(style(false, false));
    host.settle();
    assert_ne!(host.pixels_without_land(), 0, "there is no land yet");
    host.map.set_style(style(true, false));
    host.settle();
    assert_eq!(host.pixels_without_land(), 0);
}

#[test]
fn the_land_stays_while_a_deeper_source_leaves() {
    let mut host = Host::new(style(true, true));
    host.settle();
    assert_eq!(host.pixels_without_land(), 0);
    host.map.set_style(style(true, false));
    for frame in 0..4 {
        host.draw();
        assert_eq!(
            host.pixels_without_land(),
            0,
            "frame {frame} after the route left, before any tile arrives"
        );
    }
    host.settle();
    assert_eq!(host.pixels_without_land(), 0);
}
