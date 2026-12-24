use super::*;

async fn render_shell(
    profile: &str,
    part: &str,
    height: f64,
) -> Result<HeadlessMap, serde_json::Error> {
    render_mask(profile, part, height, false).await
}

async fn render_mask(
    profile: &str,
    part: &str,
    height: f64,
    hole: bool,
) -> Result<HeadlessMap, serde_json::Error> {
    let style = mask_style(profile, part, height)?;
    let mut feature = serde_json::json!({
        "type":"Feature","properties":{"lower_m":396.24,"class":"test"}, "geometry":{
            "type":"Polygon","coordinates":[[[0.020,0.020],[0.068,0.020],[0.068,0.068],[0.020,0.068],[0.020,0.020]]]
        }
    });
    if hole {
        let inner = serde_json::json!([
            [0.036, 0.029],
            [0.036, 0.046],
            [0.052, 0.046],
            [0.052, 0.029],
            [0.036, 0.029]
        ]);
        if let Some(rings) = feature["geometry"]["coordinates"].as_array_mut() {
            rings.push(inner);
        }
    }
    let tile = WorldTileCoords::from((512, 511, ZoomLevel::new(10)));
    Ok(build_globe_map_at(style, SEA_LEVEL_DEM, &feature, "volumes", tile).await)
}

fn mask_style(profile: &str, part: &str, height: f64) -> Result<Style, serde_json::Error> {
    serde_json::from_value(serde_json::json!({
        "version": 8, "projection": {"type":"globe"}, "terrain":{"source":"dem"},
        "sources": {
            "volumes":{"type":"vector","tiles":["https://zones.example/{z}/{x}/{y}.pbf"]},
            "dem":{"type":"raster-dem","tiles":["https://dem.example/{z}/{x}/{y}.png"],"encoding":"terrarium"}
        },
        "layers":[
            {"id":"bg","type":"background","paint":{"background-color":"#000000"}},
            {"id":"shelf","type":"fill-extrusion","source":"volumes","source-layer":"volumes",
                "paint":{
                    "fill-extrusion-translucent": true,
                    "fill-extrusion-translucent-profile":profile,
                    "fill-extrusion-part":part,
                    "fill-extrusion-color":"#0088ff", "fill-extrusion-opacity":0.32,
                    "fill-extrusion-base":["get","lower_m"], "fill-extrusion-height":height,
                    "fill-extrusion-base-datum":"msl", "fill-extrusion-height-datum":"msl"
                }
            }
        ]
    }))
}

#[test]
fn ground_density_covers_a_curved_globe_without_depth_holes() -> Result<(), serde_json::Error> {
    use super::super::{render_frustum, EyeFrustum};
    // One footprint spans hundreds of kilometres. The globe grid and the terrain
    // mesh approximate its curvature with different triangles.
    let feature = serde_json::json!({
        "type":"Feature","properties":{"lower_m":0.0}, "geometry":{
            "type":"Polygon","coordinates":[[[1.,1.],[9.,1.],[9.,9.],[1.,9.],[1.,1.]]]
        }
    });
    for (profile, top, zoom, x) in [
        ("open-density", 100_000., 5, 16),
        ("density", 5486.4, 4, 8),
        ("open-density", 100_000., 3, 4),
    ] {
        let tile = WorldTileCoords::from((x, x - 1, ZoomLevel::new(zoom)));
        let style = mask_style(profile, "roof", top)?;
        let mut map = futures::executor::block_on(build_globe_map_at(
            style,
            SEA_LEVEL_DEM,
            &feature,
            "volumes",
            tile,
        ));
        let lens = EyeFrustum::symmetric(Rad(1.0), 1.0, 15., 1_000_000.);
        let anchor = LatLon::new(5., 5.);
        let camera = Matrix4::from_translation(Vector3::new(0., 0., 500_000.));
        render_frustum(&mut map, camera, anchor, lens);
        let pixels = read_blocking(&map);
        let blue = pixels.as_chunks::<4>().0.iter().map(|[_, _, b, _]| *b);
        let samples = blue.clone().count();
        let dim = blue.clone().min().unwrap_or_default();
        let bright = blue.max().unwrap_or_default();
        assert!(
            samples == 4096 && dim > 40 && bright.abs_diff(dim) <= 12,
            "{profile} zoom={zoom} samples={samples} blue={dim}..{bright}"
        );
    }
    Ok(())
}

fn view(map: &mut HeadlessMap, altitude: f64, pitch: f64) -> Vec<u8> {
    use super::super::{render_frustum, EyeFrustum};
    let camera = Matrix4::from_translation(Vector3::new(0.0, -700.0, altitude))
        * Matrix4::from_angle_x(Rad(pitch));
    // The near plane must keep the ground in front of the globe background
    // depth floor even from above the top of the atmosphere.
    let lens = EyeFrustum::symmetric(Rad(1.0), 1.0, 1.5, 180_000.0);
    render_frustum(map, camera, ANCHOR, lens);
    read_blocking(map)
}

fn pattern_test_image(sdf: bool) -> crate::style::StyleImage {
    let w = 64_u32;
    let h = 64_u32;
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let v = (y as f32 + 0.5) / h as f32;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let du = (u - 0.5).abs().min(u.min(1.0 - u));
            let dv = (v - 0.5).abs().min(v.min(1.0 - v));
            let edge_dist = du.min(dv);
            let center_dist = ((u - 0.5).hypot(v - 0.5)).min(0.5);
            if sdf {
                let r = ((1.0 - edge_dist / 0.25).clamp(0.0, 1.0) * 255.0).round() as u8;
                let g = ((1.0 - center_dist / 0.25).clamp(0.0, 1.0) * 255.0).round() as u8;
                data.extend_from_slice(&[r, g, 0, 255]);
            } else {
                let stripe = u8::from(edge_dist < 0.08) * 255;
                data.extend_from_slice(&[stripe, stripe, stripe, stripe]);
            }
        }
    }
    crate::style::StyleImage {
        width: w,
        height: h,
        data,
        pixel_ratio: 1.0,
        sdf,
    }
}

fn pattern_mask_style(
    floor_pattern: Option<&str>,
    wall_pattern: Option<&str>,
    part: &str,
    height: f64,
    lod: [f32; 2],
) -> Result<Style, serde_json::Error> {
    let mut paint = serde_json::json!({
        "fill-extrusion-translucent": true,
        "fill-extrusion-part": part,
        "fill-extrusion-color": "#0088ff",
        "fill-extrusion-opacity": 0.32,
        "fill-extrusion-base": ["get", "lower_m"],
        "fill-extrusion-height": height,
        "fill-extrusion-base-datum": "msl",
        "fill-extrusion-height-datum": "msl"
    });
    if let Some(obj) = paint.as_object_mut() {
        if let Some(floor) = floor_pattern {
            obj.insert(
                "fill-extrusion-floor-pattern".into(),
                serde_json::json!(floor),
            );
            obj.insert(
                "fill-extrusion-floor-pattern-cells".into(),
                serde_json::json!([131072.0, 131072.0]),
            );
            obj.insert(
                "fill-extrusion-floor-pattern-lod".into(),
                serde_json::json!(lod),
            );
            obj.insert(
                "fill-extrusion-floor-pattern-style".into(),
                serde_json::json!([0.75, 1.8, 0.55, 0.72]),
            );
        }
        if let Some(wall) = wall_pattern {
            obj.insert(
                "fill-extrusion-wall-pattern".into(),
                serde_json::json!(wall),
            );
            obj.insert(
                "fill-extrusion-wall-pattern-cells".into(),
                serde_json::json!([65536.0, 600.0]),
            );
            obj.insert(
                "fill-extrusion-wall-pattern-lod".into(),
                serde_json::json!(lod),
            );
            obj.insert(
                "fill-extrusion-wall-pattern-style".into(),
                serde_json::json!([0.35, 1.2, 0.45, 0.55]),
            );
        }
    }
    serde_json::from_value(serde_json::json!({
        "version": 8, "projection": {"type":"globe"}, "terrain":{"source":"dem"},
        "sources": {
            "volumes":{"type":"vector","tiles":["https://zones.example/{z}/{x}/{y}.pbf"]},
            "dem":{"type":"raster-dem","tiles":["https://dem.example/{z}/{x}/{y}.png"],"encoding":"terrarium"}
        },
        "layers":[
            {"id":"bg","type":"background","paint":{"background-color":"#000000"}},
            {"id":"shelf","type":"fill-extrusion","source":"volumes","source-layer":"volumes","paint":paint}
        ]
    }))
}

#[test]
fn translucent_floor_pattern_is_visible_only_below_exposed_floor() -> Result<(), serde_json::Error>
{
    let mut style = pattern_mask_style(Some("test:grid-sdf"), None, "floor", 2133.6, [0.0, 0.0])?;
    style
        .images
        .insert("test:grid-sdf".into(), pattern_test_image(true));
    let tile = WorldTileCoords::from((512, 511, ZoomLevel::new(10)));
    let feature = serde_json::json!({
        "type":"Feature","properties":{"lower_m":396.24,"class":"test"}, "geometry":{
            "type":"Polygon","coordinates":[[[0.020,0.020],[0.068,0.020],[0.068,0.068],[0.020,0.068],[0.020,0.020]]]
        }
    });
    let mut map = futures::executor::block_on(build_globe_map_at(
        style,
        SEA_LEVEL_DEM,
        &feature,
        "volumes",
        tile,
    ));
    let below = view(&mut map, 335.28, std::f64::consts::FRAC_PI_2 + 0.17);
    let above = view(&mut map, 2500.0, 0.0);
    let top = center_pixel(&above);
    let bottom = center_pixel(&below);
    assert!(
        bottom[2] > top[2].saturating_add(35),
        "below={bottom:?} above={top:?}"
    );
    let variation = |pixels: &[u8]| {
        let red = pixels.as_chunks::<4>().0.iter().map(|[red, ..]| *red);
        red.clone()
            .max()
            .unwrap_or_default()
            .saturating_sub(red.min().unwrap_or_default())
    };
    assert!(
        variation(&below) > 12 && variation(&above) < 5,
        "pattern ranges below={} above={}",
        variation(&below),
        variation(&above)
    );
    Ok(())
}

#[test]
fn translucent_lod_sdf_and_rgba_patterns_render_and_fallback_cleanly(
) -> Result<(), serde_json::Error> {
    let mut floor_style = pattern_mask_style(
        Some("test:lod-sdf"),
        Some("test:lod-sdf"),
        "floor",
        2133.6,
        [95.0, 3.0],
    )?;
    floor_style
        .images
        .insert("test:lod-sdf".into(), pattern_test_image(true));
    let tile = WorldTileCoords::from((512, 511, ZoomLevel::new(10)));
    let feature = serde_json::json!({
        "type":"Feature","properties":{"lower_m":396.24,"class":"test"}, "geometry":{
            "type":"Polygon","coordinates":[[[0.020,0.020],[0.068,0.020],[0.068,0.068],[0.020,0.068],[0.020,0.020]]]
        }
    });
    let mut floor_map = futures::executor::block_on(build_globe_map_at(
        floor_style,
        SEA_LEVEL_DEM,
        &feature,
        "volumes",
        tile,
    ));
    let below = view(&mut floor_map, 335.28, std::f64::consts::FRAC_PI_2 + 0.17);
    let above = view(&mut floor_map, 2500.0, 0.0);
    assert!(
        center_pixel(&below)[2] > center_pixel(&above)[2].saturating_add(25),
        "below={:?} above={:?}",
        center_pixel(&below),
        center_pixel(&above)
    );

    let mut wall_style = pattern_mask_style(
        Some("test:lod-sdf"),
        Some("test:lod-sdf"),
        "walls",
        2133.6,
        [95.0, 3.0],
    )?;
    wall_style
        .images
        .insert("test:lod-sdf".into(), pattern_test_image(true));
    let mut wall_map = futures::executor::block_on(build_globe_map_at(
        wall_style,
        SEA_LEVEL_DEM,
        &feature,
        "volumes",
        tile,
    ));
    let outside = Matrix4::from_translation(Vector3::new(0.0, -3600.0, 1200.0))
        * Matrix4::from_angle_x(Rad(std::f64::consts::FRAC_PI_2));
    super::super::render_frustum(
        &mut wall_map,
        outside,
        ANCHOR,
        super::super::EyeFrustum::symmetric(Rad(1.0), 1.0, 1.5, 180_000.0),
    );
    let wall_view = read_blocking(&wall_map);
    let lit = wall_view
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[2] > 18)
        .count();
    assert!(lit > 400, "expected lit front wall pixels, got {lit}");

    // RGBA mode and missing-image fallback both render geometry cleanly without hiding it.
    let mut rgba_style = pattern_mask_style(
        Some("test:rgba"),
        Some("test:missing"),
        "floor",
        2133.6,
        [0.0, 0.0],
    )?;
    rgba_style
        .images
        .insert("test:rgba".into(), pattern_test_image(false));
    let mut rgba_map = futures::executor::block_on(build_globe_map_at(
        rgba_style,
        SEA_LEVEL_DEM,
        &feature,
        "volumes",
        tile,
    ));
    let rgba_below = view(&mut rgba_map, 335.28, std::f64::consts::FRAC_PI_2 + 0.17);
    assert!(
        center_pixel(&rgba_below)[2] > 20,
        "rgba_below={:?}",
        center_pixel(&rgba_below)
    );
    Ok(())
}

#[test]
fn translucent_wall_fades_continuously_above_the_base_band() -> Result<(), serde_json::Error> {
    let mut map = futures::executor::block_on(render_shell("fade-top", "walls", 100_000.0))?;
    let levels = [18_288.0, 40_000.0, 60_000.0, 90_000.0]
        .map(|height| center_pixel(&view(&mut map, height, std::f64::consts::FRAC_PI_2))[2]);
    let [flight_level, middle, high, end] = levels;
    assert!(
        flight_level > middle && middle > high && high > end && end < 4,
        "blue by height: {levels:?}"
    );
    Ok(())
}

#[test]
fn open_column_accumulates_color_even_inside_without_an_upper_cap() -> Result<(), serde_json::Error>
{
    let mut map = futures::executor::block_on(render_shell("open-density", "roof", 100_000.0))?;
    // The first sample inside is less than seven metres above the floor.
    let levels = [380.0, 403.0, 505.0, 2000.0, 18_288.0, 85_000.0, 110_000.0]
        .map(|height| center_pixel(&view(&mut map, height, 0.0))[2]);
    let [under, just_inside, near_base, inside, cruise, high, beyond] = levels;
    assert!(
        under < 3
            && just_inside > under
            && near_base > just_inside
            && inside > near_base
            && cruise > inside
            && high >= cruise
            && beyond.abs_diff(high) < 4,
        "blue by height: {levels:?}"
    );
    Ok(())
}

#[test]
fn finite_density_integrates_only_the_visible_part_of_the_column() -> Result<(), serde_json::Error>
{
    for height in [900.0, 4000.0] {
        let mut map = futures::executor::block_on(render_shell("density", "roof", height))?;
        let below = center_pixel(&view(&mut map, 350.0, std::f64::consts::PI))[2];
        let middle = center_pixel(&view(&mut map, (height + 396.24) * 0.5, 0.0))[2];
        let above = center_pixel(&view(&mut map, height + 300.0, 0.0))[2];
        assert!(
            below < 3 && middle > 3 && above > middle,
            "height={height} below={below} middle={middle} above={above}"
        );
    }
    Ok(())
}

#[test]
fn density_respects_holes_and_is_suppressed_at_the_horizon() -> Result<(), serde_json::Error> {
    let mut map =
        futures::executor::block_on(render_mask("open-density", "roof", 100_000.0, true))?;
    let above = view(&mut map, 6000.0, 0.0);
    let blue_peak = |pixels: &[u8]| {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|[_, _, b, _]| *b)
            .max()
            .unwrap_or_default()
    };
    assert!(center_pixel(&above)[2] < 3 && blue_peak(&above) > 25);
    let level = view(&mut map, 2000.0, std::f64::consts::FRAC_PI_2);
    assert!(blue_peak(&level) < 3);
    Ok(())
}

#[test]
fn interior_optical_depth_changes_continuously_with_eye_height() -> Result<(), serde_json::Error> {
    for (profile, top) in [("density", 4_000.0), ("open-density", 100_000.0)] {
        let mut map = futures::executor::block_on(render_shell(profile, "roof", top))?;
        let mut blue = |eye| center_pixel(&view(&mut map, eye, 0.0))[2];
        let start = blue(600.0);
        let mut last = start;
        for step in 1..=32 {
            let value = blue(600.0 + f64::from(step) * 50.0);
            assert!(
                value >= last && value - last <= 5,
                "{profile} step {step}: {last} -> {value}"
            );
            last = value;
        }
        assert!(last > start + 15, "{profile} start {start} end {last}");
    }
    Ok(())
}
