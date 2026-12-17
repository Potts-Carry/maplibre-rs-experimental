#![allow(clippy::expect_used, clippy::panic)]

use cgmath::{InnerSpace, Point2, Quaternion};
use maplibre::{
    coords::LatLon,
    headless::{create_headless_renderer_with_settings, map::HeadlessMap, HeadlessPlugin},
    map::RenderPlugin,
    render::{
        settings::{BufferPoolSizes, RendererSettings},
        view_state::{CameraOptions, NavigationMode},
    },
    style::Style,
};

use super::{
    export_pose, orbit_globe_impl, pan_globe_impl, shortest_signed_angle_deg,
    snap_globe_toward_impl, zoom_globe_impl,
};

fn test_globe_map(lat: f64, lon: f64, zoom: f64) -> (tokio::runtime::Runtime, HeadlessMap) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("tokio");
    let settings = RendererSettings {
        buffer_pools: BufferPoolSizes::EMPTY,
        symbol_pools: BufferPoolSizes::EMPTY,
        ..RendererSettings::default()
    };
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer_with_settings(
            800, 600, None, settings,
        ))
        .expect("renderer");
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [lon, lat],
        "zoom": zoom,
        "projection": { "type": "vertical-perspective" },
        "sources": {},
        "layers": [{
            "id": "bg",
            "type": "background",
            "paint": { "background-color": "#050a14" }
        }]
    }))
    .expect("style");
    let mut map = {
        let _guard = runtime.enter();
        HeadlessMap::new(
            style,
            renderer,
            kernel,
            vec![Box::new(RenderPlugin), Box::new(HeadlessPlugin::new(false))],
        )
        .expect("map")
    };
    map.set_navigation_mode(NavigationMode::FreeGlobe)
        .expect("free globe");
    (runtime, map)
}

#[test]
fn free_globe_pan_across_north_pole_keeps_constant_distance_and_smooth_orientation() {
    let (_rt, mut map) = test_globe_map(70.0, 0.0, 1.0);
    let init = export_pose(map.view_state()).expect("init pose");
    let mut prev_q = Quaternion::new(init.orient_w, init.orient_x, init.orient_y, init.orient_z);
    let mut max_lat = init.center_lat;
    let mut final_lon = init.center_lon;
    let mut anchor_held = true;
    let mut prev_px = Point2::new(400.0, 180.0);
    let anchor = map.screen_to_globe_lat_lon(prev_px).expect("start anchor");

    // Drag down across the North Pole in small continuous increments.
    for step in 1..=90 {
        let next_px = Point2::new(400.0, 180.0 + f64::from(step) * 4.0);
        let (pose, held) = pan_globe_impl(
            &mut map,
            anchor_held.then_some((anchor, 0.0)),
            prev_px,
            next_px,
            false,
            true,
        )
        .expect("pan");
        anchor_held = held;
        prev_px = next_px;

        let rel_dist_err =
            (pose.distance_meters - init.distance_meters).abs() / init.distance_meters;
        assert!(
            rel_dist_err < 1e-6,
            "step {step}: physical distance must stay constant across pole, err={rel_dist_err}"
        );
        let q = Quaternion::new(pose.orient_w, pose.orient_x, pose.orient_y, pose.orient_z);
        let dot = prev_q.dot(q).abs();
        assert!(
            dot > 0.998,
            "step {step}: orientation jumped near pole (dot={dot})"
        );
        prev_q = q;
        max_lat = max_lat.max(pose.center_lat);
        final_lon = pose.center_lon;
    }
    assert!(
        max_lat > 88.0,
        "drag should pass close to the North Pole (max_lat={max_lat})"
    );
    assert!(
        final_lon.abs() > 150.0,
        "drag should traverse over the North Pole onto the opposite meridian (final_lon={final_lon})"
    );
}

#[test]
fn north_locked_pan_to_pole_preserves_physical_distance_without_zooming() {
    let (_rt, mut map) = test_globe_map(50.0, -75.0, 2.2);
    let init = export_pose(map.view_state()).expect("init pose");
    let mut prev_px = Point2::new(400.0, 300.0);
    let mut anchor_held = true;
    let anchor = map.screen_to_globe_lat_lon(prev_px).expect("center");

    for step in 1..=80 {
        let next_px = Point2::new(400.0, 300.0 + f64::from(step) * 4.0);
        let (pose, held) = pan_globe_impl(
            &mut map,
            anchor_held.then_some((anchor, 0.0)),
            prev_px,
            next_px,
            true,
            true,
        )
        .expect("north-locked pan");
        anchor_held = held;
        prev_px = next_px;

        let rel_dist_err =
            (pose.distance_meters - init.distance_meters).abs() / init.distance_meters;
        assert!(
            rel_dist_err < 1e-6,
            "step {step}: north-locked polar pan must not change scale, err={rel_dist_err}"
        );
        assert!(pose.center_lat <= 85.052, "lat={}", pose.center_lat);
        assert!(
            pose.bearing_deg.abs() < 1e-6,
            "bearing={}",
            pose.bearing_deg
        );
    }
}

#[test]
fn free_globe_cross_limb_pan_is_continuous() {
    let (_rt, mut map) = test_globe_map(0.0, 0.0, 1.0);
    let init = export_pose(map.view_state()).expect("init");
    let mut prev_q = Quaternion::new(init.orient_w, init.orient_x, init.orient_y, init.orient_z);
    let mut prev_px = Point2::new(400.0, 300.0);
    let mut anchor_held = true;
    let anchor = map.screen_to_globe_lat_lon(prev_px).expect("center");
    let mut saw_off_limb = false;

    for step in 1..=90 {
        let next_px = Point2::new(400.0 + f64::from(step) * 4.2, 300.0);
        let (pose, held) = pan_globe_impl(
            &mut map,
            anchor_held.then_some((anchor, 0.0)),
            prev_px,
            next_px,
            false,
            true,
        )
        .expect("cross-limb pan");
        if !held {
            saw_off_limb = true;
        }
        anchor_held = held;
        prev_px = next_px;

        let q = Quaternion::new(pose.orient_w, pose.orient_x, pose.orient_y, pose.orient_z);
        let dot = prev_q.dot(q).abs();
        assert!(
            dot > 0.995,
            "step {step}: cross-limb handover jumped (dot={dot})"
        );
        prev_q = q;
    }
    assert!(
        saw_off_limb,
        "should have transitioned cleanly to off-limb trackball"
    );
}

#[test]
fn zoom_and_orbit_at_exact_north_pole_never_jumps() {
    let (_rt, mut map) = test_globe_map(85.0, 0.0, 3.0);
    // Walk exactly onto the North Pole.
    map.jump_to(CameraOptions {
        center: Some(LatLon::new(90.0, 0.0)),
        zoom: Some(3.0),
        bearing: Some(cgmath::Deg(0.0)),
        pitch: Some(cgmath::Deg(0.0)),
        ..Default::default()
    })
    .expect("jump to pole");
    let at_pole = export_pose(map.view_state()).expect("pole pose");
    assert!(at_pole.center_lat > 89.9);

    let orbited = orbit_globe_impl(&mut map, 15.0, 20.0, 82.0).expect("orbit at pole");
    assert!((orbited.pitch_deg - 20.0).abs() < 1e-4);

    let zoomed = zoom_globe_impl(
        &mut map,
        Point2::new(400.0, 300.0),
        2.0,
        (0.5, 18.0),
        82.0,
        false,
    )
    .expect("zoom at pole");
    let ratio = orbited.distance_meters / zoomed.distance_meters;
    assert!(
        (ratio - 2.0).abs() < 1e-3,
        "expected exact 2x distance zoom at pole, got ratio={ratio}"
    );
}

#[test]
fn snap_globe_toward_converges_along_shortest_arc_without_pole_jump() {
    assert!((shortest_signed_angle_deg(350.0, 0.0) - 10.0).abs() < 1e-9);
    assert!((shortest_signed_angle_deg(10.0, 0.0) + 10.0).abs() < 1e-9);

    let (_rt, mut map) = test_globe_map(40.7, -74.0, 8.0);
    orbit_globe_impl(&mut map, -14.0, 32.0, 62.0).expect("seed tilt and bearing");
    for _ in 0..8 {
        let _ = snap_globe_toward_impl(&mut map, Some(0.0), Some(0.0), 0.5, 62.0).expect("step");
    }
    let snapped = snap_globe_toward_impl(&mut map, Some(0.0), Some(0.0), 1.0, 62.0).expect("final");
    assert!(
        shortest_signed_angle_deg(0.0, snapped.bearing_deg).abs() < 1e-3,
        "expected bearing converged to 0, got {}",
        snapped.bearing_deg
    );
    assert!(
        snapped.pitch_deg.abs() < 1e-3,
        "expected pitch converged to 0, got {}",
        snapped.pitch_deg
    );
}
