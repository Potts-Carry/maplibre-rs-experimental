//! A tile whose source refuses it, or sends what is no tile, is asked for again after the longest
//! pause and then shown; a tile that does not exist is asked for once.

#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::{
    io::{Cursor, Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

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
    map::TerrainPlugin,
    platform::http_client::ReqwestHttpClient,
    raster::{DefaultRasterTransferables, RasterPlugin},
    render::settings::{Msaa, RendererSettings},
    style::Style,
    terrain::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
    RenderPlugin,
};

const SIZE: u32 = 128;
const PAUSE: Duration = Duration::from_secs(30);
const NOTHING: [u8; 3] = [255, 0, 0];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Picture,
    Heights,
    Land,
}

const KINDS: [Kind; 3] = [Kind::Picture, Kind::Heights, Kind::Land];

#[derive(Clone, Copy, Debug)]
enum Answer {
    Refused,
    Missing,
    Garbage,
    Good,
}

fn png(pixel: [u8; 3]) -> Vec<u8> {
    let mut body = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(256, 256, image::Rgb(pixel))
        .write_to(&mut body, image::ImageFormat::Png)
        .expect("png");
    body.into_inner()
}

fn good_tile(kind: Kind) -> Vec<u8> {
    match kind {
        Kind::Picture => png([20, 40, 200]),
        // Sea level in the Terrarium encoding.
        Kind::Heights => png([128, 0, 0]),
        Kind::Land => {
            let mut feature = tile::Feature::default();
            feature.set_type(tile::GeomType::Polygon);
            feature.geometry = vec![9, 127, 127, 26, 8448, 0, 0, 8448, 8447, 0, 15];
            Tile {
                layers: vec![tile::Layer {
                    name: "land".to_owned(),
                    version: 2,
                    extent: Some(4096),
                    features: vec![feature],
                    ..Default::default()
                }],
            }
            .encode_to_vec()
        }
    }
}

/// A source that gives every request the same answer, until told to give another.
#[derive(Clone)]
struct Source {
    kind: Kind,
    answer: Arc<Mutex<Answer>>,
    asked: Arc<AtomicUsize>,
}

impl Source {
    fn new(kind: Kind, answer: Answer) -> Self {
        Self {
            kind,
            answer: Arc::new(Mutex::new(answer)),
            asked: Arc::default(),
        }
    }

    fn answer_with(&self, answer: Answer) {
        *self.answer.lock().expect("answer") = answer;
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for Source {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        match *self.answer.lock().expect("answer") {
            Answer::Refused => Err(SourceFetchError(Box::new(std::io::Error::other(
                "403 Forbidden",
            )))),
            Answer::Missing => Err(SourceFetchError::not_found(url)),
            Answer::Garbage => Ok(vec![255; 8]),
            Answer::Good => Ok(good_tile(self.kind)),
        }
    }
}

/// One tile of `kind`, the whole world, over a background that shows where it is missing.
fn style(kind: Kind, server: &str) -> Style {
    let tiles = [format!("{server}/{{z}}/{{x}}/{{y}}")];
    let mut style = serde_json::json!({
        "version": 8, "center": [0.0, 0.0], "zoom": 0.0,
        "sources": {},
        "layers": [
            {"id": "nothing", "type": "background", "paint": {"background-color": "#ff0000"}}
        ]
    });
    let (source, layer) = match kind {
        Kind::Picture => (
            serde_json::json!({"type": "raster", "tileSize": 256, "maxzoom": 0, "tiles": tiles}),
            Some(
                serde_json::json!({"id": "picture", "type": "raster", "source": "tiles",
                "paint": {"raster-fade-duration": 0}}),
            ),
        ),
        Kind::Heights => {
            style["terrain"] = serde_json::json!({"source": "tiles", "exaggeration": 1.0});
            (
                serde_json::json!({"type": "raster-dem", "encoding": "terrarium",
                    "tileSize": 256, "maxzoom": 0, "tiles": tiles}),
                None,
            )
        }
        Kind::Land => (
            serde_json::json!({"type": "vector", "maxzoom": 0, "tiles": tiles}),
            Some(
                serde_json::json!({"id": "land", "type": "fill", "source": "tiles",
                "source-layer": "land",
                "paint": {"fill-color": "#00ff00", "fill-antialias": false}}),
            ),
        ),
    };
    style["sources"]["tiles"] = source;
    if let (Some(layers), Some(layer)) = (style["layers"].as_array_mut(), layer) {
        layers.push(layer);
    }
    serde_json::from_value(style).expect("style")
}

struct Host {
    runtime: tokio::runtime::Runtime,
    map: HeadlessMap,
    readback: FrameReadback,
    clock: Duration,
}

impl Host {
    fn new(style: Style, loader: SharedLoader) -> Self {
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
                SIZE, SIZE, settings, loader,
            ))
            .expect("renderer");
        let map = HeadlessMap::new(
            style,
            renderer,
            kernel,
            vec![
                Box::new(RenderPlugin),
                Box::new(BackgroundPlugin),
                Box::new(RasterPlugin::<DefaultRasterTransferables>::default()),
                Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
                Box::new(TerrainPlugin::<DefaultDemTransferables>::default()),
            ],
        )
        .expect("map");
        let readback = FrameReadback::new(&map, SIZE, SIZE);
        Self {
            runtime,
            map,
            readback,
            clock: Duration::ZERO,
        }
    }

    /// Draws until the map has nothing to do, letting every request end between two frames.
    fn settle(&mut self) {
        for _ in 0..100 {
            {
                let _entered = self.runtime.enter();
                self.clock += Duration::from_millis(1);
                self.map.frame_input_mut().timestamp = self.clock;
                self.map.run_frame().expect("frame");
            }
            self.runtime.block_on(async {
                while tokio::runtime::Handle::current()
                    .metrics()
                    .num_alive_tasks()
                    > 0
                {
                    tokio::task::yield_now().await;
                }
            });
            if !self.map.needs_redraw() {
                return;
            }
        }
        panic!("the map does not settle: {:?}", self.map.redraw_reasons());
    }

    fn settle_after(&mut self, pause: Duration) {
        self.clock += pause;
        self.settle();
    }

    /// Whether no tile is to be asked for again, and what a tile paints is painted.
    fn has_its_tile(&mut self, kind: Kind) -> bool {
        self.map.context().next_retry_delay().is_none()
            && (kind == Kind::Heights || self.pixels_with_nothing() == 0)
    }

    fn pixels_with_nothing(&mut self) -> usize {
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
            .filter(|pixel| pixel[..3] == NOTHING)
            .count()
    }
}

fn failed_for_good(kind: Kind, answer: Answer) {
    let source = Source::new(kind, answer);
    let loader = SharedLoader::new(source.clone());
    let mut host = Host::new(style(kind, "https://tiles.test"), loader);
    host.settle();
    assert_eq!(source.asked(), 1, "{kind:?} {answer:?}");
    assert!(
        !host.map.has_scheduled_retries(),
        "{kind:?} {answer:?}: a host that waits for its tiles does not wait for this one"
    );
    let pause = host
        .map
        .context()
        .next_retry_delay()
        .expect("a time to ask again");
    assert!(
        pause <= PAUSE && pause > PAUSE - Duration::from_secs(1),
        "{kind:?} {answer:?}: {pause:?}"
    );

    source.answer_with(Answer::Good);
    host.settle_after(PAUSE - Duration::from_secs(1));
    assert_eq!(source.asked(), 1, "{kind:?} {answer:?}: asked too soon");
    assert!(
        host.map.has_ready_work_at(Some(host.clock + PAUSE)),
        "{kind:?} {answer:?}: a host that draws only on demand would not draw again"
    );
    host.settle_after(Duration::from_secs(1));
    assert_eq!(source.asked(), 2, "{kind:?} {answer:?}: not asked again");
    assert!(host.has_its_tile(kind), "{kind:?} {answer:?}");
}

#[test]
fn a_refused_tile_is_asked_for_again_after_the_longest_pause() {
    for kind in KINDS {
        failed_for_good(kind, Answer::Refused);
    }
}

#[test]
fn a_tile_that_cannot_be_decoded_is_asked_for_again_after_the_longest_pause() {
    for kind in KINDS {
        failed_for_good(kind, Answer::Garbage);
    }
}

#[test]
fn a_tile_that_does_not_exist_is_asked_for_once() {
    for kind in KINDS {
        let source = Source::new(kind, Answer::Missing);
        let loader = SharedLoader::new(source.clone());
        let mut host = Host::new(style(kind, "https://tiles.test"), loader);
        host.settle();
        assert_eq!(host.map.context().next_retry_delay(), None, "{kind:?}");
        source.answer_with(Answer::Good);
        for _ in 0..5 {
            host.settle_after(PAUSE);
        }
        assert_eq!(source.asked(), 1, "{kind:?}");
    }
}

/// Serves one body for each request in turn, each to be kept for a day; returns its address.
fn serve(bodies: Vec<Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("server");
    let address = format!("http://{}", listener.local_addr().expect("address"));
    std::thread::spawn(move || {
        for body in bodies {
            let (mut stream, _) = listener.accept().expect("connection");
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).expect("request");
                request.extend(byte);
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nCache-Control: max-age=86400\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("head");
            stream.write_all(&body).expect("body");
        }
    });
    address
}

fn asking(kind: Kind, server: &str, cache: &PathBuf) -> Host {
    let loader = SharedLoader::new(ReqwestHttpClient::new(Some(cache)));
    let mut host = Host::new(style(kind, server), loader);
    host.settle();
    host
}

#[test]
fn a_body_that_cannot_be_decoded_is_not_kept() {
    for kind in KINDS {
        let cache = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("failed-tiles-{kind:?}-{}", std::process::id()));
        let server = serve(vec![vec![255; 8], good_tile(kind)]);
        let mut host = asking(kind, &server, &cache);
        assert!(!host.has_its_tile(kind), "{kind:?}: nothing to show yet");
        host.settle_after(PAUSE);
        assert!(
            host.has_its_tile(kind),
            "{kind:?}: the second request did not get the server's second answer"
        );
        // No server is left to ask.
        assert!(
            asking(kind, &server, &cache).has_its_tile(kind),
            "{kind:?}: a good body is still kept"
        );
        std::fs::remove_dir_all(&cache).expect("cache directory");
    }
}
