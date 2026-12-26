//! Views of different ground share what one map holds. A view that the host leaves out of its
//! frames keeps its tiles, and what falls due for them is requested with the frames of the views
//! it does draw.

use super::*;
use crate::{
    background::BackgroundPlugin,
    coords::LatLon,
    headless::create_headless_renderer_with_loader,
    io::{
        resource_loader::SharedLoader,
        tile_backpressure::total_tile_requests,
        tile_retry::{self, RequestKind},
    },
    map::{RenderPlugin, TerrainPlugin},
    raster::{DefaultRasterTransferables, RasterPlugin},
    render::settings::{BufferPoolSizes, Msaa, RendererSettings},
    style::Style,
    terrain::transferables::DefaultDemTransferables,
    vector::{DefaultVectorTransferables, VectorPlugin},
    window::PhysicalSize,
};

/// Terrain and pictures, with a road through each view or a point in it.
fn style(points: bool) -> Style {
    let place = |at: LatLon| {
        if points {
            return serde_json::json!({"type": "Feature", "properties": {}, "geometry":
                {"type": "Point", "coordinates": [at.longitude, at.latitude]}});
        }
        serde_json::json!({"type": "Feature", "properties": {}, "geometry":
            {"type": "LineString", "coordinates":
                [[at.longitude - 0.1, at.latitude], [at.longitude + 0.1, at.latitude]]}})
    };
    serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {
            "dem": {"type": "raster-dem", "encoding": "terrarium", "tileSize": 256,
                "minzoom": 0, "maxzoom": 15, "tiles": ["https://dem.example/{z}/{x}/{y}.png"]},
            "ortho": {"type": "raster", "tileSize": 256, "minzoom": 0, "maxzoom": 18,
                "tiles": ["https://ortho.example/{z}/{x}/{y}.png"]},
            "roads": {"type": "geojson", "data":
                {"type": "FeatureCollection", "features": [place(HERE), place(THERE)]}}
        },
        "terrain": {"source": "dem", "exaggeration": 1.0},
        "layers": [
            {"id": "ortho", "type": "raster", "source": "ortho",
                "paint": {"raster-fade-duration": 0}},
            {"id": "roads", "type": if points { "circle" } else { "line" }, "source": "roads"}
        ]
    }))
    .expect("style")
}

async fn host(style: Style) -> Host {
    let tiles = LateTiles::default();
    let settings = RendererSettings {
        msaa: Msaa { samples: 1 },
        symbol_pools: BufferPoolSizes::EMPTY,
        ..RendererSettings::default()
    };
    let loader = SharedLoader::new(tiles.clone());
    let (kernel, renderer) = create_headless_renderer_with_loader(64, 64, settings, loader)
        .await
        .expect("renderer");
    let mut map = HeadlessMap::new(
        style,
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(VectorPlugin::<DefaultVectorTransferables>::default()),
            Box::new(RasterPlugin::<DefaultRasterTransferables>::default()),
            Box::new(TerrainPlugin::<DefaultDemTransferables>::default()),
        ],
    )
    .expect("map");
    let first = map.register_view_slot(ViewSlotConfig {
        size: PhysicalSize::new(400, 300).expect("size"),
        depth_readout: false,
    });
    Host::new(map, first, tiles, 2)
}

fn requests(host: &Host) -> u64 {
    total_tile_requests(host.map.world())
}

#[test]
fn a_view_rests_while_tiles_of_a_hidden_one_are_refreshed() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        for kind in [RequestKind::Raster, RequestKind::Dem, RequestKind::Vector] {
            let mut host = host(style(false)).await;
            host.rest(&[chart(HERE), chart(THERE)]).await;
            host.rest(&[chart(HERE)]).await;

            let before = requests(&host);
            tile_retry::refresh(host.map.world_mut(), kind);
            host.rest(&[chart(HERE)]).await;
            assert!(requests(&host) > before, "{kind:?} is requested");

            let shown = requests(&host);
            host.rest(&[chart(HERE), chart(THERE)]).await;
            // Only what a view wants besides the tiles it covers can be left for its return.
            assert!(
                requests(&host) - shown < (shown - before) / 2,
                "the {kind:?} tiles of the hidden view were refreshed with the other's"
            );
        }
    })
}

#[test]
fn views_with_markers_on_different_terrain_rest() {
    crate::headless::map::test_async::run_async_multi_thread(async {
        let mut host = host(style(true)).await;
        host.rest(&[chart(HERE), chart(THERE)]).await;
    })
}
