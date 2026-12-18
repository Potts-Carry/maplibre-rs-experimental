#![allow(clippy::expect_used, clippy::panic)]

use std::ffi::CString;

use maplibre::{
    headless::{create_headless_renderer_with_settings, map::HeadlessMap, HeadlessPlugin},
    map::RenderPlugin,
    render::settings::{BufferPoolSizes, RendererSettings},
    style::{layer::LayerPaint, Style},
};

use super::super::MaplibreVisionOSMap;
use super::{maplibre_visionos_set_layout_property, maplibre_visionos_set_paint_property};

fn test_relief_map() -> MaplibreVisionOSMap {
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
            400, 300, None, settings,
        ))
        .expect("renderer");
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "center": [-105.0, 40.0],
        "zoom": 9.0,
        "sources": {
            "dem": {
                "type": "raster-dem",
                "tiles": ["offline://dem/{z}/{x}/{y}.png"],
                "tileSize": 256,
                "encoding": "terrarium"
            }
        },
        "layers": [
            {
                "id": "bg",
                "type": "background",
                "paint": { "background-color": "#101010" }
            },
            {
                "id": "svs-terrain-relief",
                "type": "color-relief",
                "source": "dem",
                "layout": { "visibility": "none" },
                "paint": {
                    "color-relief-opacity": 1.0,
                    "color-relief-color": [
                        "interpolate", ["linear"], ["elevation"],
                        0.0, "#143a66",
                        1000.0, "#987c52"
                    ]
                }
            }
        ]
    }))
    .expect("style");
    let map = {
        let _guard = runtime.enter();
        HeadlessMap::new(
            style,
            renderer,
            kernel,
            vec![Box::new(RenderPlugin), Box::new(HeadlessPlugin::new(false))],
        )
        .expect("map")
    };
    MaplibreVisionOSMap {
        runtime,
        map,
        width: 400,
        height: 300,
        frames: 0,
        opaque_environment: false,
        last_opaque_environment: None,
        last_orbit_camera: None,
        last_globe_pose: None,
        last_sky_state: None,
        last_frame_clock: None,
        chart_layers: Default::default(),
    }
}

#[test]
fn set_paint_and_layout_property_mutate_color_relief_in_place() {
    let mut handle = test_relief_map();
    let layer = CString::new("svs-terrain-relief").expect("layer");
    let vis_prop = CString::new("visibility").expect("prop");
    let vis_val = CString::new("\"visible\"").expect("val");

    let ok_layout = unsafe {
        maplibre_visionos_set_layout_property(
            &raw mut handle,
            layer.as_ptr(),
            vis_prop.as_ptr(),
            vis_val.as_ptr(),
        )
    };
    assert!(ok_layout, "visibility update should succeed");

    let ramp_prop = CString::new("color-relief-color").expect("prop");
    let ramp_val = CString::new(
        r##"["interpolate",["linear"],["elevation"],0,"#143a66",600,"#d99b18",880,"#dc2626"]"##,
    )
    .expect("ramp");
    let ok_paint = unsafe {
        maplibre_visionos_set_paint_property(
            &raw mut handle,
            layer.as_ptr(),
            ramp_prop.as_ptr(),
            ramp_val.as_ptr(),
        )
    };
    assert!(ok_paint, "color-relief-color update should succeed");

    let relief_layer = handle
        .map
        .context()
        .style
        .layers
        .iter()
        .find(|candidate| candidate.id == "svs-terrain-relief")
        .expect("svs-terrain-relief present");
    assert!(relief_layer.is_visible_at(9.0));
    match &relief_layer.paint {
        Some(LayerPaint::ColorRelief(paint)) => {
            let stops = paint.ramp();
            assert_eq!(stops.len(), 3);
            assert_eq!(stops[0].0, 0.0);
            assert_eq!(stops[1].0, 600.0);
            assert_eq!(stops[2].0, 880.0);
        }
        other => panic!("expected ColorRelief paint, got {other:?}"),
    }

    let bad_json = CString::new("{not json").expect("bad");
    let ok_bad = unsafe {
        maplibre_visionos_set_paint_property(
            &raw mut handle,
            layer.as_ptr(),
            ramp_prop.as_ptr(),
            bad_json.as_ptr(),
        )
    };
    assert!(!ok_bad, "invalid JSON must return false cleanly");
}

#[test]
fn numeric_state_can_be_set_and_cleared_without_reloading_the_map() {
    let mut handle = test_relief_map();
    let key = c"altitude";
    // SAFETY: The handle is exclusively owned here and the key is static.
    assert!(unsafe {
        super::maplibre_visionos_set_global_state_number(&mut handle, key.as_ptr(), 1300.0)
    });
    assert_eq!(
        handle.map.global_state().get("altitude"),
        Some(&serde_json::json!(1300.0))
    );
    // SAFETY: The same exclusive borrow and static key are valid for this call.
    assert!(unsafe {
        super::maplibre_visionos_set_global_state_number(&mut handle, key.as_ptr(), f64::NAN)
    });
    assert!(!handle.map.global_state().contains_key("altitude"));
}
