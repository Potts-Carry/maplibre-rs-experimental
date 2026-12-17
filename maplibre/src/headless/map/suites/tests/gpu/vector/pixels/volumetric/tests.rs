use super::*;

async fn render_shell(
    profile: &str,
    part: &str,
    height: f64,
) -> Result<HeadlessMap, serde_json::Error> {
    let style: Style = serde_json::from_value(serde_json::json!({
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
    }))?;
    let feature = serde_json::json!({
        "type":"Feature","properties":{"lower_m":396.24,"class":"test"}, "geometry":{
            "type":"Polygon","coordinates":[[[0.020,0.020],[0.068,0.020],[0.068,0.068],[0.020,0.068],[0.020,0.020]]]
        }
    });
    let tile = WorldTileCoords::from((512, 511, ZoomLevel::new(10)));
    Ok(build_globe_map_at(style, SEA_LEVEL_DEM, &feature, "volumes", tile).await)
}

fn view(map: &mut HeadlessMap, altitude: f64, pitch: f64) -> Vec<u8> {
    let camera = Matrix4::from_translation(Vector3::new(0.0, -700.0, altitude))
        * Matrix4::from_angle_x(Rad(pitch));
    render_at_anchor(map, camera, ANCHOR);
    read_blocking(map)
}

#[test]
fn translucent_grid_is_visible_only_below_the_exposed_floor() -> Result<(), serde_json::Error> {
    let mut map = futures::executor::block_on(render_shell("underside-grid", "floor", 2133.6))?;
    let below = view(&mut map, 335.28, std::f64::consts::FRAC_PI_2 + 0.17);
    let above = view(&mut map, 2500.0, 0.0);
    let top = center_pixel(&above);
    let bottom = center_pixel(&below);
    assert!(
        bottom[2] > top[2].saturating_add(45),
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
        variation(&below) > 15 && variation(&above) < 5,
        "grid ranges below={} above={}",
        variation(&below),
        variation(&above)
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
