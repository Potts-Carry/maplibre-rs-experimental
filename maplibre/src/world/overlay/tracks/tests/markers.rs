use super::*;

#[test]
fn tilted_ground_markers_keep_near_plane_depth_without_sinking_into_terrain() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(40.583, -74.736), 13.0, 75.0, (512, 512));

    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![],
        markers: vec![TrackMarker {
            id: 7,
            position: [40.583, -74.736, 0.0],
            altitude_mode: AltitudeMode::ClampToGround,
            radius_px: 6.8,
            fill_color: [0.91, 0.31, 0.91, 1.0],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.2,
            outer_ring_radius_px: 10.4,
            z_order: 55,
        }],
    });

    let meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!meshes.visible.is_empty());
    assert!(meshes
        .visible
        .vertices
        .iter()
        .all(|v| (v.depth - 1.0).abs() < 1e-6));
    assert!(meshes.visible.vertices.iter().any(|v| v.color[3] > 0.95));
}

#[test]
fn marker_behind_terrain_ridge_dims_alpha_while_keeping_near_plane_depth() {
    use image::{Rgba, RgbaImage};

    use crate::{
        coords::{WorldTileCoords, ZoomLevel},
        io::source_type::{RasterSource, SourceType},
        style::source::TileAddressingScheme,
        tcs::tiles::Tiles,
        terrain::{
            coverage::TerrainCoverageIndex, dem::DemTile, source::DemSource, DemTileComponent,
            LoadedDem,
        },
    };

    const TERRARIUM: [f64; 4] = [256.0, 1.0, 1.0 / 256.0, 32768.0];
    fn px(elev: f64) -> Rgba<u8> {
        let v = elev + 32768.0;
        let r = (v / 256.0).floor();
        let g = v - r * 256.0;
        Rgba([r as u8, g as u8, 0, 255])
    }

    // Build a narrow east-west ridge along the middle rows of z10 DEM tile (512, 511).
    let mut img = RgbaImage::new(32, 32);
    for y in 0..32 {
        let elev = if (12..=18).contains(&y) { 4_500.0 } else { 0.0 };
        for x in 0..32 {
            img.put_pixel(x, y, px(elev));
        }
    }
    let dem = DemTile::from_image(&img, TERRARIUM).expect("dem");
    let dem_coords = WorldTileCoords {
        x: 512,
        y: 511,
        z: ZoomLevel::new(10),
    };
    let render_coords = WorldTileCoords {
        x: 1024,
        y: 1022,
        z: ZoomLevel::new(11),
    };
    let mut tiles = Tiles::default();
    tiles
        .spawn_mut(dem_coords)
        .expect("coords")
        .insert(DemTileComponent::Loaded(LoadedDem::new(dem)));
    let dem_source = DemSource {
        name: "terrain".to_string(),
        source: SourceType::Raster(RasterSource::from_template(
            "https://example.invalid/{z}/{x}/{y}.png",
            TileAddressingScheme::XYZ,
        )),
        tile_size: 256,
        unpack: TERRARIUM,
        minzoom: 0,
        maxzoom: 12,
        exaggeration: 1.0,
    };
    let index = TerrainCoverageIndex::build([render_coords], &tiles, &dem_source);
    let mut world = World {
        tiles,
        ..Default::default()
    };
    world.resources.insert(index);

    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "terrain": { "source": "terrain" },
        "sources": {},
        "layers": [{
            "id": "bg",
            "type": "background",
            "paint": { "background-color": "#05070b" }
        }]
    }))
    .expect("style");

    // Camera south of the ridge looking north at shallow pitch; marker sits north of the ridge.
    let view = globe_view(LatLon::new(0.08, 0.09), 11.5, 78.0, (512, 512));
    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![],
        markers: vec![TrackMarker {
            id: 8,
            position: [0.30, 0.09, 0.0],
            altitude_mode: AltitudeMode::ClampToGround,
            radius_px: 6.0,
            fill_color: [0.0, 1.0, 1.0, 1.0],
            stroke_color: [0.0, 0.0, 0.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 0.0,
            z_order: 50,
        }],
    });

    let meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!meshes.visible.is_empty());
    assert!(meshes
        .visible
        .vertices
        .iter()
        .all(|v| (v.depth - 1.0).abs() < 1e-6));
    assert!(meshes.visible.vertices.iter().all(|v| v.color[3] <= 0.40));
}
