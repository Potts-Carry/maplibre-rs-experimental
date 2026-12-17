#![allow(clippy::expect_used, clippy::panic)]
use super::*;
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    terrain::{drape_targets::ShapeSpec, resources::DRAPE_SIZE},
};

#[test]
fn draped_road_width_has_the_same_world_size_at_every_target_lod() {
    let view_zoom = Zoom::new(14.0);
    for target_zoom in [8, 11, 14] {
        let coords = WorldTileCoords {
            x: 0,
            y: 0,
            z: ZoomLevel::from(target_zoom),
        };
        let spec = TargetSpec {
            absent_sources: Vec::new(),
            coords,
            shapes: vec![ShapeSpec {
                view_complete: false,
                source: coords,
                is_vector: true,
                vector_layers: vec![],
                raster_layers: vec![],
                empty_raster_source: None,
            }],
        };
        let (metadata, _) = drape_metadata(&[spec], &[true], 4, view_zoom, DRAPE_SIZE);
        let width = 6.0 * metadata[0].line_width_scale as f64;
        let world_width = width / f64::from(DRAPE_SIZE) / 2_f64.powi(i32::from(target_zoom));
        let expected = 6.0 / TILE_SIZE / 2_f64.powf(view_zoom.value());
        assert!((world_width - expected).abs() < 1e-12);
    }
}

#[test]
fn polar_globe_drape_keeps_uniform_screen_width_across_latitudes() {
    let radius_pixels = 300.0_f64;
    let equatorial_zoom = (radius_pixels * std::f64::consts::TAU / TILE_SIZE).log2();
    let coords = WorldTileCoords {
        x: 0,
        y: 0,
        z: ZoomLevel::from(1_u8),
    };
    let spec = TargetSpec {
        absent_sources: Vec::new(),
        coords,
        shapes: vec![ShapeSpec {
            view_complete: false,
            source: coords,
            is_vector: true,
            vector_layers: vec![],
            raster_layers: vec![],
            empty_raster_source: None,
        }],
    };
    let (metadata, _) = drape_metadata_sized(
        &[spec],
        &[true],
        &[DRAPE_SIZE],
        4,
        Zoom::new(equatorial_zoom),
        1.0,
    );
    assert!((metadata[0].globe_drape_transition - 1.0).abs() < 1e-6);
    for lat_deg in [45.0_f64, 75.0_f64] {
        let cos_lat = lat_deg.to_radians().cos();
        let style_px = 1.3;
        let tex_px = style_px * f64::from(metadata[0].line_width_scale) / cos_lat;
        let px_per_rad = radius_pixels;
        let rad_per_tex_px = std::f64::consts::TAU * cos_lat / (f64::from(DRAPE_SIZE) * 2.0);
        let screen_px = tex_px * px_per_rad * rad_per_tex_px;
        assert!(
            (screen_px - style_px).abs() < 1e-5,
            "lat {lat_deg}: expected {style_px} screen px, got {screen_px}"
        );
    }
}
