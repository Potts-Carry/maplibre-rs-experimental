#![allow(clippy::expect_used)]

use geozero::{ColumnValue, FeatureProcessor, GeomProcessor, PropertyProcessor};
use serde_json::{json, Value};

use super::super::{elevate_span, StructureKind};
use crate::{
    render::ShaderVertex,
    style::layer::{LayerPaint, StyleLayer, StyleProperty},
    vector::tessellation::{
        ExtrusionOptions, IndexDataType, LineElevationOptions, ZeroTessellator,
    },
};

fn source_datum(side: &str) -> Value {
    json!([
        "coalesce",
        ["get", format!("source_{side}_datum")],
        ["get", format!("{side}_datum")],
        "msl"
    ])
}

fn placement(datum: Value) -> Value {
    json!(["match", datum, ["sfc", "agl"], "agl", "msl"])
}

fn tfr_layers() -> (StyleLayer, StyleLayer) {
    let class = json!(["coalesce", ["get", "class"], ["get", "class_code"], ""]);
    let transition = json!([
        "all",
        ["==", class, "E"],
        ["==", ["get", "display_upper_datum"], "agl"],
        ["has", "display_upper_m"]
    ]);
    let top = json!([
        "case",
        transition,
        ["get", "display_upper_m"],
        [
            "coalesce",
            ["get", "upper_m"],
            ["*", ["get", "upper_ft"], 0.3048]
        ]
    ]);
    let top_datum = json!(["case", transition, "agl", placement(source_datum("upper"))]);
    let min_agl = |key: &str| json!(["case", ["has", key], ["*", ["get", key], 0.3048], -1]);
    let volume: StyleLayer = serde_json::from_value(json!({
        "id": "graphic-tfr-volume",
        "type": "fill-extrusion",
        "paint": {
            "fill-extrusion-translucent": true,
            "fill-extrusion-part": ["coalesce", ["get", "part"], "full"],
            "fill-extrusion-base": ["coalesce", ["get", "lower_m"], ["*", ["get", "lower_ft"], 0.3048], 0],
            "fill-extrusion-height": top,
            "fill-extrusion-base-datum": placement(source_datum("lower")),
            "fill-extrusion-height-datum": top_datum,
            "fill-extrusion-base-min-agl": min_agl("lower_min_agl_ft"),
            "fill-extrusion-height-min-agl": min_agl("upper_min_agl_ft"),
            "fill-extrusion-color": "#ff453a",
            "fill-extrusion-opacity": 0.25
        }
    }))
    .expect("volume layer");
    let upper_rim: StyleLayer = serde_json::from_value(json!({
        "id": "graphic-tfr-upper",
        "type": "line",
        "paint": {
            "line-color": "#ff453a",
            "line-width": 3.0,
            "line-elevation": top,
            "line-elevation-datum": top_datum,
            "line-elevation-min-agl": min_agl("upper_min_agl_ft")
        }
    }))
    .expect("upper rim layer");
    (volume, upper_rim)
}

fn tessellate_tfr(
    layer: &StyleLayer,
    upper_ft: i64,
    upper_datum: &str,
) -> Result<Vec<ShaderVertex>, Box<dyn std::error::Error>> {
    let line = layer.type_ == "line";
    let mut tess =
        ZeroTessellator::<IndexDataType>::default().with_globe_subdivision(32, false, false, false);
    match &layer.paint {
        Some(LayerPaint::FillExtrusion(p)) => {
            assert!(p.may_use_vertex_agl());
            assert!(!matches!(
                p.fill_extrusion_base_datum,
                Some(StyleProperty::Unsupported(_))
            ));
            assert!(!matches!(
                p.fill_extrusion_height_datum,
                Some(StyleProperty::Unsupported(_))
            ));
            assert!(!matches!(
                p.fill_extrusion_height,
                Some(StyleProperty::Unsupported(_))
            ));
            tess = tess.with_extrusion(ExtrusionOptions::for_paint(p, 1.0));
        }
        Some(LayerPaint::Line(p)) => {
            assert!(!matches!(
                p.line_elevation,
                Some(StyleProperty::Unsupported(_))
            ));
            assert!(!matches!(
                p.line_elevation_datum,
                Some(StyleProperty::Unsupported(_))
            ));
            tess.line_elevation = LineElevationOptions::for_paint(p, 10.0);
        }
        _ => return Err("unexpected layer paint".into()),
    }
    tess.feature_begin(0)?;
    tess.property(0, "class", &ColumnValue::String("TFR"))?;
    tess.property(1, "tfr_status", &ColumnValue::String("ACTIVE"))?;
    tess.property(2, "lower_ft", &ColumnValue::Long(0))?;
    tess.property(3, "lower_datum", &ColumnValue::String("sfc"))?;
    tess.property(4, "upper_ft", &ColumnValue::Long(upper_ft))?;
    tess.property(5, "upper_datum", &ColumnValue::String(upper_datum))?;
    tess.geometry_begin()?;
    if !line {
        tess.polygon_begin(true, 1, 0)?;
    }
    tess.linestring_begin(line, 5, 0)?;
    for (i, (x, y)) in [
        (100., 100.),
        (2200., 100.),
        (2200., 500.),
        (100., 500.),
        (100., 100.),
    ]
    .into_iter()
    .enumerate()
    {
        tess.xy(x, y, i)?;
    }
    tess.linestring_end(line, 0)?;
    if !line {
        tess.polygon_end(true, 0)?;
    }
    tess.feature_end(0)?;
    Ok(tess.into_raw_buffers().0)
}

#[test]
fn tfr_msl_and_fl_ceilings_stay_flat_while_sfc_floor_and_agl_ceiling_follow_terrain(
) -> Result<(), Box<dyn std::error::Error>> {
    let (volume, upper_rim) = tfr_layers();
    let slope = |p: [f32; 2]| Some(f64::from(p[0]) * 0.5);
    for (upper_ft, datum, flat_top) in [
        (17_999_i64, "msl", true),
        (18_000_i64, "fl", true),
        (4_999_i64, "agl", false),
    ] {
        let expected_m = upper_ft as f32 * 0.3048;
        let mut vol_verts = tessellate_tfr(&volume, upper_ft, datum)?;
        elevate_span(&mut vol_verts, StructureKind::Extrusion, 0.0, None, &slope);
        let mut min_base = f32::MAX;
        let mut max_base = f32::MIN;
        for v in &vol_verts {
            let ground = v.position[0] * 0.5;
            assert!((v.distance - ground).abs() < 0.01);
            min_base = min_base.min(v.distance);
            max_base = max_base.max(v.distance);
            let target_top = if flat_top {
                expected_m
            } else {
                ground + expected_m
            };
            assert!(
                (v.elevation - target_top).abs() < 0.02,
                "volume top mismatch for {datum}: got {}, expected {target_top}",
                v.elevation
            );
        }
        assert!(max_base - min_base > 900.0);

        let mut rim_verts = tessellate_tfr(&upper_rim, upper_ft, datum)?;
        elevate_span(
            &mut rim_verts,
            StructureKind::ElevatedLine,
            0.0,
            None,
            &slope,
        );
        for v in &rim_verts {
            let ground = v.position[0] * 0.5;
            let target_top = if flat_top {
                expected_m
            } else {
                ground + expected_m
            };
            assert!(
                (v.elevation - target_top).abs() < 0.02,
                "rim top mismatch for {datum}: got {}, expected {target_top}",
                v.elevation
            );
        }
    }
    Ok(())
}
