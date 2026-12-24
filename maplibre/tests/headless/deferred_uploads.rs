//! A frame uploads only as many loaded tiles as its budget admits. These tests act as a host
//! that draws until the map says nothing is outstanding, then keeps that picture.
//!
//! The library paces uploads only outside its own unit tests, so this can only be seen here.

#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::{io::Cursor, time::Duration};

use maplibre::{
    background::BackgroundPlugin,
    coords::{LatLon, Zoom},
    headless::{
        create_headless_renderer_with_loader,
        map::{
            readback::{FrameReadback, PixelLayout},
            CoveringPolicy, HeadlessMap, MultiViewFrame, SlotView, ViewSlotConfig, ViewSlotEntry,
            ViewSlotId,
        },
    },
    io::{
        resource_loader::SharedLoader,
        source_client::{HttpClient, SourceFetchError},
    },
    map::TerrainPlugin,
    raster::{DefaultRasterTransferables, RasterPlugin},
    render::settings::{Msaa, RendererSettings},
    style::Style,
    terrain::DefaultDemTransferables,
    window::PhysicalSize,
    RenderPlugin,
};

/// The whole world at zoom 0, so that every tile of it is seen.
const SIZE: u32 = 512;
/// One picture of this size is most of what a frame that stands still may upload.
const LARGE_PICTURE: u32 = 1024;

/// Answers every request at once, with the same picture all over a zoom.
#[derive(Clone)]
struct TilesByZoom {
    /// By zoom, so that a coarser tile that stands in is seen; the last for all finer ones.
    pictures: Vec<Vec<u8>>,
    heights: Vec<u8>,
}

#[cfg_attr(not(feature = "thread-safe-futures"), async_trait::async_trait(?Send))]
#[cfg_attr(feature = "thread-safe-futures", async_trait::async_trait)]
impl HttpClient for TilesByZoom {
    async fn fetch(&self, url: &str) -> Result<Vec<u8>, SourceFetchError> {
        if url.contains("/heights/") {
            return Ok(self.heights.clone());
        }
        let zoom: usize = url
            .split("/imagery/")
            .nth(1)
            .and_then(|tile| tile.split('/').next())
            .and_then(|zoom| zoom.parse().ok())
            .expect("a tile's address names its zoom");
        let picture = self.pictures.get(zoom).or(self.pictures.last());
        Ok(picture.expect("at least one picture").clone())
    }
}

fn png(size: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(size, size, |x, y| image::Rgb(pixel(x, y)));
    let mut body = Cursor::new(Vec::new());
    picture
        .write_to(&mut body, image::ImageFormat::Png)
        .expect("png");
    body.into_inner()
}

/// Metres in the Terrarium encoding.
fn terrarium(metres: u32) -> [u8; 3] {
    let value = metres + 32_768;
    [(value >> 8) as u8, (value & 0xff) as u8, 0]
}

fn style(json: serde_json::Value) -> Style {
    serde_json::from_value(json).expect("style")
}

fn imagery_style() -> Style {
    style(serde_json::json!({
        "version": 8, "center": [0.0, 0.0], "zoom": 0.0,
        "sources": {"imagery": {"type": "raster", "tileSize": 256,
            "tiles": ["https://tiles.test/imagery/{z}/{x}/{y}.png"]}},
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#ff0000"}},
            {"id": "imagery", "type": "raster", "source": "imagery",
             "paint": {"raster-fade-duration": 0}}
        ]
    }))
}

/// Few and small pictures under many heights, so the heights are the last to be uploaded.
fn terrain_style() -> Style {
    style(serde_json::json!({
        "version": 8, "center": [0.0, 0.0], "zoom": 11.0, "pitch": 60.0,
        "sources": {
            "imagery": {"type": "raster", "tileSize": 256, "maxzoom": 8,
                "tiles": ["https://tiles.test/imagery/{z}/{x}/{y}.png"]},
            "heights": {"type": "raster-dem", "encoding": "terrarium", "tileSize": 256,
                "tiles": ["https://tiles.test/heights/{z}/{x}/{y}.png"]}
        },
        "terrain": {"source": "heights", "exaggeration": 1.0},
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#ff0000"}},
            {"id": "imagery", "type": "raster", "source": "imagery",
             "paint": {"raster-fade-duration": 0}}
        ]
    }))
}

/// Draws a map whose worker tasks run only while [`Self::let_every_tile_arrive`] waits, so a
/// test decides between which two frames tiles arrive.
struct Host {
    runtime: tokio::runtime::Runtime,
    map: HeadlessMap,
    readback: FrameReadback,
    clock: Duration,
}

impl Host {
    fn new(style: Style, tiles: TilesByZoom) -> Self {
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
                SharedLoader::new(tiles),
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

    /// Draws one frame, of the map's own view or of `slots`.
    fn draw(&mut self, slots: &[ViewSlotEntry]) {
        let _entered = self.runtime.enter();
        self.clock += Duration::from_millis(16);
        if slots.is_empty() {
            self.map.frame_input_mut().timestamp = self.clock;
            self.map.run_frame().expect("frame");
        } else {
            self.map
                .run_multi_view_frame(MultiViewFrame {
                    timestamp: self.clock,
                    slots: slots.to_vec(),
                    ..Default::default()
                })
                .expect("frame");
        }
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

    fn requests_outstanding(&self) -> bool {
        let reasons = self.map.redraw_reasons();
        reasons.loading || reasons.awaiting_images || reasons.worker_results
    }

    /// Draws until no request is outstanding, no loaded tile waits for its upload and no
    /// terrain drape for its picture; returns how many frames had uploads as the only reason.
    fn draw_until_complete(&mut self, slots: &[ViewSlotEntry]) -> usize {
        let mut only_uploads = 0;
        for _ in 0..200 {
            self.draw(slots);
            self.let_every_tile_arrive();
            let deferred = self.map.redraw_reasons().uploads_deferred;
            let outstanding = self.requests_outstanding();
            if deferred && !outstanding {
                only_uploads += 1;
                assert!(self.map.needs_redraw() && self.map.has_ready_work());
            }
            let awaits_tiles = self.map.redraw_reasons().awaits_tiles();
            if !awaits_tiles && !self.map.context().has_pending_drapes() {
                return only_uploads;
            }
        }
        panic!(
            "the map never says it is complete: {:?}",
            self.map.redraw_reasons()
        );
    }

    fn picture(&mut self, slot: Option<ViewSlotId>) -> Vec<u8> {
        let texture = match slot {
            Some(slot) => self.map.view_slot_color_texture(slot),
            None => self.map.head_texture(),
        }
        .expect("the frame has a picture");
        let mut pixels = vec![0_u8; self.readback.frame_len(PixelLayout::Rgba8)];
        self.readback
            .read_into_blocking(&self.map, texture, PixelLayout::Rgba8, &mut pixels)
            .expect("readback");
        pixels
    }
    fn pictures(&mut self, slots: &[ViewSlotEntry]) -> Vec<Vec<u8>> {
        if slots.is_empty() {
            return vec![self.picture(None)];
        }
        slots
            .iter()
            .map(|entry| self.picture(Some(entry.slot)))
            .collect()
    }

    /// How much of the pictures on screen is not final yet.
    fn bytes_changed_by_later_frames(&mut self, slots: &[ViewSlotEntry]) -> usize {
        let shown = self.pictures(slots);
        for _ in 0..30 {
            self.draw(slots);
            self.let_every_tile_arrive();
        }
        let later = self.pictures(slots);
        shown
            .iter()
            .flatten()
            .zip(later.iter().flatten())
            .filter(|(before, after)| before.abs_diff(**after) > 2)
            .count()
    }
}

/// A plain picture for each zoom, each of another colour.
fn large_pictures() -> TilesByZoom {
    TilesByZoom {
        pictures: (0..5)
            .map(|zoom| png(LARGE_PICTURE, |_, _| [20, 40 * zoom, 200]))
            .collect(),
        heights: Vec::new(),
    }
}

#[test]
fn a_picture_with_nothing_outstanding_has_every_loaded_tile() {
    let mut host = Host::new(imagery_style(), large_pictures());
    let only_uploads = host.draw_until_complete(&[]);
    assert!(
        only_uploads > 0,
        "the tiles arrive together and take several frames to upload"
    );
    assert_eq!(host.bytes_changed_by_later_frames(&[]), 0);
}

/// Every view uploads one of these pictures, so the number of views decides which of them
/// uploads the last; only when it is not the first has an earlier view missed something.
#[test]
fn a_view_drawn_before_the_last_upload_of_its_frame_is_drawn_again() {
    for views in 2..=4 {
        let mut host = Host::new(imagery_style(), large_pictures());
        let entries: Vec<_> = (0..views)
            .map(|_| ViewSlotEntry {
                slot: host.map.register_view_slot(ViewSlotConfig {
                    size: PhysicalSize::new(SIZE, SIZE).expect("size"),
                    depth_readout: false,
                }),
                view: SlotView::Camera {
                    center: LatLon::new(0.0, 0.0),
                    zoom: Zoom::new(0.0),
                    bearing_deg: 0.0,
                    pitch_deg: 0.0,
                },
                policy: CoveringPolicy::Independent,
            })
            .collect();
        let only_uploads = host.draw_until_complete(&entries);
        assert!(only_uploads > 0, "one frame does not upload every tile");
        assert_eq!(
            host.bytes_changed_by_later_frames(&entries),
            0,
            "{views} views"
        );
    }
}

#[test]
fn ground_with_nothing_outstanding_has_its_final_heights() {
    let mut host = Host::new(
        terrain_style(),
        TilesByZoom {
            pictures: vec![png(256, |x, y| {
                if (x / 2 + y / 2) % 2 == 0 {
                    [20, 40, 200]
                } else {
                    [240, 240, 240]
                }
            })],
            heights: png(256, |x, _| terrarium(x.abs_diff(128) * 20)),
        },
    );
    let only_uploads = host.draw_until_complete(&[]);
    assert!(
        only_uploads > 0,
        "the heights arrive together and take several frames to upload"
    );
    assert_eq!(host.bytes_changed_by_later_frames(&[]), 0);
}
