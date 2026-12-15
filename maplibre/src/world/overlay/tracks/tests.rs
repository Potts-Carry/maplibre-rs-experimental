#![allow(clippy::unwrap_used, clippy::expect_used)]

use cgmath::Deg;

use super::*;
use crate::{
    background::BackgroundPlugin,
    coords::LatLon,
    headless::{create_headless_renderer_with_settings, map::HeadlessMap, HeadlessPlugin},
    map::RenderPlugin,
    overlay::OverlayPlugin,
    render::{
        settings::{Msaa, RendererSettings},
        view_state::{CameraOptions, NavigationMode, ViewState},
    },
    style::Style,
    tcs::world::World,
    window::PhysicalSize,
};

fn globe_style() -> Style {
    serde_json::from_value(serde_json::json!({
        "version": 8,
        "projection": { "type": "vertical-perspective" },
        "sources": {},
        "layers": [{
            "id": "bg",
            "type": "background",
            "paint": { "background-color": "#05070b" }
        }]
    }))
    .expect("style")
}

fn globe_view(center: LatLon, zoom: f64, pitch_deg: f64, size: (u32, u32)) -> ViewState {
    let z = crate::coords::Zoom::new(zoom);
    let mut vs = ViewState::new(
        PhysicalSize::new(size.0, size.1).expect("viewport"),
        crate::coords::WorldCoords::from_lat_lon(center, z),
        z,
        Deg(pitch_deg),
        cgmath::Rad(0.6435011087932844),
    );
    vs.set_navigation_mode(
        NavigationMode::FreeGlobe,
        &crate::projection::ProjectionType::VerticalPerspective,
    )
    .expect("free globe");
    vs.jump_to(CameraOptions {
        center: Some(center),
        zoom: Some(zoom),
        pitch: Some(Deg(pitch_deg)),
        ..CameraOptions::default()
    })
    .expect("jump_to");
    vs
}

#[test]
fn polar_orbit_and_antimeridian_produce_continuous_finite_mesh() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(89.5, 179.0), 1.5, 0.0, (512, 512));

    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![
            TrackPolyline {
                id: 1,
                points: vec![[80.0, 175.0, 0.0], [90.0, 0.0, 0.0], [80.0, -5.0, 0.0]],
                altitude_mode: AltitudeMode::ClampToDatum,
                interpolation: PathInterpolation::Geodesic,
                color: [0.0, 1.0, 1.0, 1.0],
                casing_color: [0.0, 0.0, 0.0, 0.9],
                width_px: 3.0,
                casing_width_px: 5.5,
                dash_px: [0.0, 0.0],
                dash_phase_px: 0.0,
                z_order: 10,
            },
            TrackPolyline {
                id: 2,
                points: vec![[75.0, 175.0, 0.0], [75.0, -175.0, 0.0]],
                altitude_mode: AltitudeMode::ClampToDatum,
                interpolation: PathInterpolation::Geodesic,
                color: [1.0, 0.25, 1.0, 1.0],
                casing_color: [0.0; 4],
                width_px: 2.5,
                casing_width_px: 0.0,
                dash_px: [6.0, 4.0],
                dash_phase_px: 0.0,
                z_order: 20,
            },
        ],
        markers: vec![TrackMarker {
            id: 3,
            position: [90.0, 0.0, 0.0],
            altitude_mode: AltitudeMode::ClampToDatum,
            radius_px: 6.0,
            fill_color: [1.0, 0.25, 1.0, 1.0],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 10.0,
            z_order: 40,
        }],
    });

    let mesh = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    )
    .visible;
    assert!(!mesh.is_empty());
    assert!(mesh.vertices.iter().all(|v| {
        v.position[0].is_finite()
            && v.position[1].is_finite()
            && v.depth.is_finite()
            && (0.0..=1.0).contains(&v.depth)
    }));
}

#[test]
fn leo_orbital_track_remains_visible_past_horizon_until_occluded_by_limb() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(0.0, 0.0), 1.5, 0.0, (512, 512));

    let mut tracks = HostTracks::default();
    // Quarter-orbit past the surface horizon at 800 km altitude: the subsatellite surface at 88 deg
    // is behind the limb from nadir, while 800 km altitude still clears the Earth sphere!
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![[0.0, 0.0, 800_000.0], [0.0, 92.0, 800_000.0]],
            altitude_mode: AltitudeMode::AbsoluteMeters,
            interpolation: PathInterpolation::Geodesic,
            color: [0.2, 0.9, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 3.0,
            casing_width_px: 0.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 1,
        }],
        markers: vec![],
    });
    let elevated = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    )
    .visible;

    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 2,
            points: vec![[0.0, 0.0, 0.0], [0.0, 92.0, 0.0]],
            altitude_mode: AltitudeMode::ClampToDatum,
            interpolation: PathInterpolation::Geodesic,
            color: [0.2, 0.9, 1.0, 1.0],
            casing_color: [0.0; 4],
            width_px: 3.0,
            casing_width_px: 0.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 1,
        }],
        markers: vec![],
    });
    let surface = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    )
    .visible;

    let max_x = |m: &crate::overlay::OverlayMesh| {
        m.vertices
            .iter()
            .map(|v| v.position[0])
            .fold(0.0_f32, f32::max)
    };
    assert!(
        max_x(&elevated) > max_x(&surface) + 2.0,
        "elevated LEO arc ({}) should extend visibly past surface horizon ({})",
        max_x(&elevated),
        max_x(&surface)
    );
}

#[test]
fn set_tracks_does_not_bump_style_revision_and_renders_gpu_pixels() {
    let size = 64_u32;
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer_with_settings(
            size,
            size,
            None,
            RendererSettings {
                msaa: Msaa { samples: 1 },
                ..Default::default()
            },
        ))
        .expect("renderer");
    let mut map = HeadlessMap::new(
        globe_style(),
        renderer,
        kernel,
        vec![
            Box::new(RenderPlugin),
            Box::new(BackgroundPlugin),
            Box::new(OverlayPlugin),
            Box::new(HeadlessPlugin::new(false)),
        ],
    )
    .expect("map");
    map.set_navigation_mode(NavigationMode::FreeGlobe)
        .expect("free globe");
    map.jump_to(CameraOptions {
        center: Some(LatLon::new(40.0, -75.0)),
        zoom: Some(5.0),
        pitch: Some(Deg(0.0)),
        ..CameraOptions::default()
    })
    .expect("jump_to");
    let rev_before = map.style_revision();
    let scene = TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![[39.0, -76.0, 0.0], [41.0, -74.0, 0.0]],
            altitude_mode: AltitudeMode::ClampToDatum,
            interpolation: PathInterpolation::Geodesic,
            color: [0.0, 1.0, 1.0, 1.0],
            casing_color: [0.0, 0.0, 0.0, 1.0],
            width_px: 4.0,
            casing_width_px: 7.0,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 10,
        }],
        markers: vec![TrackMarker {
            id: 2,
            position: [40.0, -75.0, 0.0],
            altitude_mode: AltitudeMode::ClampToDatum,
            radius_px: 6.0,
            fill_color: [1.0, 0.25, 1.0, 1.0],
            stroke_color: [1.0, 1.0, 1.0, 1.0],
            stroke_width_px: 2.0,
            outer_ring_radius_px: 0.0,
            z_order: 20,
        }],
    };
    map.set_tracks(scene.clone());
    assert_eq!(map.style_revision(), rev_before);

    // Repeating identical scene is a no-op that does not mark dirty.
    map.run_frame().expect("frame");
    assert!(!map.needs_redraw());
    map.set_tracks(scene);
    assert!(!map.needs_redraw());

    let tex = map.head_texture().expect("head texture");
    let row = (size * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = map.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("tracks readback"),
        size: u64::from(row * size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = map.device().create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        tex.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        tex.size(),
    );
    map.queue().submit([encoder.finish()]);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, |r| r.expect("read"));
    map.device()
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    let bytes = buffer.slice(..).get_mapped_range().expect("range").to_vec();
    buffer.unmap();

    let center_at = (size / 2 * row + (size / 2) * 4) as usize;
    let center_px = [bytes[center_at], bytes[center_at + 1], bytes[center_at + 2]];
    // Magenta marker at center should overwrite dark background!
    assert!(
        center_px[0] > 180 && center_px[2] > 180,
        "expected magenta center marker pixel, got {center_px:?}"
    );
}

#[test]
fn long_geodesic_leg_crossing_viewport_and_near_plane_is_never_dropped() {
    use cgmath::InnerSpace;

    use crate::projection::globe::{lat_lon_to_unit_sphere, unit_sphere_to_lat_lon};

    let kewr = [40.6895, -74.1745, 0.0];
    let ksfo = [37.619, -122.375, 0.0];
    let ua = lat_lon_to_unit_sphere(LatLon::new(kewr[0], kewr[1]));
    let ub = lat_lon_to_unit_sphere(LatLon::new(ksfo[0], ksfo[1]));
    let target_unit = (ua * 0.06 + ub * 0.94).normalize();
    let center = unit_sphere_to_lat_lon(target_unit);

    let style = globe_style();
    let world = World::default();
    let mut view = globe_view(center, 11.0, 65.0, (512, 512));
    view.jump_to(CameraOptions {
        bearing: Some(Deg(281.0)),
        ..CameraOptions::default()
    })
    .expect("bearing");

    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 10,
            points: vec![kewr, ksfo],
            altitude_mode: AltitudeMode::ClampToGround,
            interpolation: PathInterpolation::Geodesic,
            color: [1.0, 0.25, 1.0, 1.0],
            casing_color: [0.05, 0.05, 0.08, 0.9],
            width_px: 4.2,
            casing_width_px: 6.8,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 30,
        }],
        markers: vec![],
    });

    let meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!meshes.visible.is_empty());
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for v in &meshes.visible.vertices {
        assert!(
            v.position[0].is_finite()
                && v.position[1].is_finite()
                && v.depth.is_finite()
                && (0.0..=1.0).contains(&v.depth),
            "invalid vertex {v:?}"
        );
        min_y = min_y.min(v.position[1]);
        max_y = max_y.max(v.position[1]);
    }
    assert!(
        min_y < 40.0 && max_y > 470.0,
        "expected unbroken KEWR->KSFO leg spanning top to bottom of tilted viewport, got y={min_y}..{max_y}"
    );
}

#[test]
fn clamp_to_ground_emits_translucent_occluded_pass_while_orbital_does_not() {
    let style = globe_style();
    let world = World::default();
    let view = globe_view(LatLon::new(38.33, -119.63), 10.0, 60.0, (512, 512));

    let mut tracks = HostTracks::default();
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 1,
            points: vec![[37.5, -120.5, 0.0], [39.2, -118.7, 0.0]],
            altitude_mode: AltitudeMode::ClampToGround,
            interpolation: PathInterpolation::Geodesic,
            color: [1.0, 0.25, 1.0, 1.0],
            casing_color: [0.0, 0.0, 0.0, 0.9],
            width_px: 4.0,
            casing_width_px: 6.5,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 20,
        }],
        markers: vec![],
    });
    let ground_meshes = collect_track_meshes(
        &tracks,
        &style,
        &view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!ground_meshes.visible.is_empty());
    assert!(!ground_meshes.occluded.is_empty());
    assert!(ground_meshes
        .occluded
        .vertices
        .iter()
        .all(|v| v.color[3] > 0.05 && v.color[3] <= 0.40));

    let orbital_view = globe_view(LatLon::new(38.33, -119.63), 1.8, 30.0, (512, 512));
    tracks.set(TrackScene {
        polylines: vec![TrackPolyline {
            id: 2,
            points: vec![[30.0, -125.0, 420_000.0], [45.0, -112.0, 420_000.0]],
            altitude_mode: AltitudeMode::AbsoluteMeters,
            interpolation: PathInterpolation::Geodesic,
            color: [0.2, 0.9, 1.0, 1.0],
            casing_color: [0.0, 0.0, 0.0, 0.9],
            width_px: 4.0,
            casing_width_px: 6.5,
            dash_px: [0.0, 0.0],
            dash_phase_px: 0.0,
            z_order: 20,
        }],
        markers: vec![],
    });
    let orbital_meshes = collect_track_meshes(
        &tracks,
        &style,
        &orbital_view,
        &world,
        PhysicalSize::new(512, 512).expect("size"),
    );
    assert!(!orbital_meshes.visible.is_empty());
    assert!(orbital_meshes.occluded.is_empty());
}

mod markers;
mod zoom_out;
