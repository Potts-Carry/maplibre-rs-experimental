use super::*;
#[test]
fn bridge_spans_valley_and_tunnel_stays_under_hill() {
    assert_eq!(
        profile(StructureKind::Bridge, 100.0, 120.0, 0.0, 0.5, 6.0),
        110.5
    );
    assert_eq!(
        profile(StructureKind::Tunnel, 100.0, 120.0, 500.0, 0.5, 6.0),
        110.1
    );
    assert_eq!(
        profile(StructureKind::Bridge, 100.0, 120.0, 100.0, 0.0, 6.0),
        100.5
    );
    assert_eq!(
        profile(StructureKind::Tunnel, 100.0, 120.0, 120.0, 1.0, 6.0),
        120.1
    );
}
#[test]
fn inferred_flat_crossings_have_clearance_without_treating_osm_layer_as_height() {
    assert_eq!(profile(StructureKind::Bridge, 0.0, 0.0, 0.0, 0.5, 6.0), 6.5);
    assert_eq!(
        profile(StructureKind::Tunnel, 0.0, 0.0, 0.0, 0.5, 6.0),
        -5.9
    );
}
#[test]
fn geometry_uses_absolute_deck_elevation_when_supplied() {
    let mut vertices: Vec<_> = [0.0, 1.0, 2.0]
        .into_iter()
        .map(|distance| {
            let mut v = ShaderVertex::new([distance, 0.0], [0.0, 1.0]);
            v.distance = distance;
            v
        })
        .collect();
    elevate_span(
        &mut vertices,
        StructureKind::Bridge,
        6.0,
        Some(250.0),
        &|_| Some(0.0),
    );
    assert!(vertices.iter().all(|v| v.elevation == 250.0));
}

#[test]
fn extrusion_and_elevated_line_respect_msl_and_agl_datums_over_sloped_ground() {
    use crate::vector::tessellation::pack_extrusion_code;

    let make_pair = |base: f32, height: f32, base_d: ElevationDatum, height_d: ElevationDatum| {
        let code = pack_extrusion_code(0.0, 0, ElevationDatum::pack_pair(base_d, height_d));
        [100.0_f32, 900.0].map(|x| {
            let mut v = ShaderVertex::new([x, 0.0], [0.0, 0.0]);
            v.distance = base;
            v.elevation = height;
            v.corner_code = code;
            v
        })
    };

    // Pure MSL stays completely independent of terrain height.
    let mut msl = make_pair(300.0, 1200.0, ElevationDatum::Msl, ElevationDatum::Msl);
    elevate_span(&mut msl, StructureKind::Extrusion, 6.0, None, &|p| {
        Some(f64::from(p[0]))
    });
    assert_eq!(msl[0].distance, 300.0);
    assert_eq!(msl[1].elevation, 1200.0);

    // Surface/AGL floor + MSL ceiling clamps where sloped terrain rises above the MSL ceiling.
    let mut mixed = make_pair(0.0, 500.0, ElevationDatum::VertexAgl, ElevationDatum::Msl);
    elevate_span(&mut mixed, StructureKind::Extrusion, 6.0, None, &|p| {
        Some(f64::from(p[0]))
    });
    assert_eq!((mixed[0].distance, mixed[0].elevation), (100.0, 500.0));
    assert_eq!((mixed[1].distance, mixed[1].elevation), (900.0, 900.0));

    // ElevatedLine with VertexAgl follows per-vertex ground, while Msl stays fixed.
    let mut agl_line = [100.0_f32, 400.0].map(|x| {
        let mut v = ShaderVertex::new([x, 0.0], [0.0, 1.0]);
        v.elevation = 200.0;
        v.corner_code = f32::from(ElevationDatum::VertexAgl.code());
        v
    });
    elevate_span(
        &mut agl_line,
        StructureKind::ElevatedLine,
        6.0,
        None,
        &|p| Some(f64::from(p[0])),
    );
    assert_eq!(agl_line[0].elevation, 300.0);
    assert_eq!(agl_line[1].elevation, 600.0);
}

#[cfg(test)]
fn seed_flat_dem(elev_m: f64) -> crate::terrain::LoadedDem {
    let enc = ((elev_m + 32768.0).clamp(0.0, 65535.0) * 256.0).round() as u32;
    let px = [(enc >> 16) as u8, (enc >> 8) as u8, enc as u8, 255];
    let mut img = image::RgbaImage::new(4, 4);
    for p in img.pixels_mut() {
        *p = image::Rgba(px);
    }
    crate::terrain::LoadedDem::new(
        crate::terrain::DemTile::from_image(&img, [256.0, 1.0, 1.0 / 256.0, 32768.0]).expect("dem"),
    )
}

#[test]
fn incremental_structure_cache_marks_only_affected_tiles_dirty() {
    use crate::{
        coords::ZoomLevel,
        style::Style,
        tcs::world::World,
        vector::{
            tessellation::OverAlignedVertexBuffer, AvailableVectorLayerBucket, VectorLayerBucket,
            VectorLayerBucketComponent,
        },
    };

    let tile_a = WorldTileCoords {
        x: 2,
        y: 3,
        z: ZoomLevel::new(4),
    };
    let tile_b = WorldTileCoords {
        x: 10,
        y: 12,
        z: ZoomLevel::new(4),
    };
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {
            "dem": { "type": "raster-dem", "encoding": "terrarium", "tileSize": 256, "minzoom": 0, "maxzoom": 14, "tiles": ["https://dem.test/{z}/{x}/{y}.png"] },
            "air": { "type": "vector", "tiles": ["https://air.test/{z}/{x}/{y}.pbf"] }
        },
        "terrain": { "source": "dem", "exaggeration": 1.0 },
        "layers": [{ "id": "airspace", "type": "fill-extrusion", "source": "air", "source-layer": "airspace" }]
    }))
    .expect("style");
    let _ = style.revision();

    let mut world = World::default();
    let agl_code = crate::vector::tessellation::pack_extrusion_code(
        0.0,
        0,
        ElevationDatum::pack_pair(ElevationDatum::VertexAgl, ElevationDatum::Msl),
    );
    for (coords, elev) in [(tile_a, 120.0), (tile_b, 300.0)] {
        let mut v = ShaderVertex::new([2048.0, 2048.0], [0.0, 0.0]);
        v.corner_code = agl_code;
        v.elevation = 500.0;
        let bucket = AvailableVectorLayerBucket {
            coords,
            source_layer: "airspace".to_string(),
            style_layer_id: "airspace".to_string(),
            buffer: OverAlignedVertexBuffer::from_iters([v], [0_u32], 1),
            feature_indices: vec![1],
            feature_colors: Vec::new(),
            feature_sort_keys: Vec::new(),
        };
        let mut comp = VectorLayerBucketComponent {
            done: true,
            ..Default::default()
        };
        comp.layers.push(VectorLayerBucket::AvailableLayer(bucket));
        world.tiles.spawn_mut(coords).expect("vec").insert(comp);
        world.tiles.spawn_mut(coords).expect("dem").insert(
            crate::terrain::DemTileComponent::Loaded(seed_flat_dem(elev)),
        );
    }
    crate::vector::bump_arrival_epoch(&mut world);
    crate::terrain::bump_dem_arrival_epoch(&mut world);

    let f1 = for_frame(&mut world, &style, &[tile_a]);
    assert_eq!(
        (
            f1.dirty.len(),
            f1.dirty[0].0,
            f1.dirty[0].2.vertices[0].distance
        ),
        (1, tile_a, 120.0)
    );

    let f2 = for_frame(&mut world, &style, &[tile_a, tile_b]);
    assert_eq!(
        (
            f2.all.len(),
            f2.dirty.len(),
            f2.dirty[0].0,
            f2.dirty[0].2.vertices[0].distance
        ),
        (2, 1, tile_b, 300.0)
    );

    let f3 = for_frame(&mut world, &style, &[tile_a, tile_b]);
    assert_eq!((f3.all.len(), f3.dirty.len()), (2, 0));

    let mut updated = seed_flat_dem(450.0);
    updated.revision = 9;
    *world
        .tiles
        .query_mut::<&mut crate::terrain::DemTileComponent>(tile_b)
        .expect("dem b") = crate::terrain::DemTileComponent::Loaded(updated);
    crate::terrain::bump_dem_arrival_epoch(&mut world);
    let f4 = for_frame(&mut world, &style, &[tile_a, tile_b]);
    assert_eq!(
        (
            f4.dirty.len(),
            f4.dirty[0].0,
            f4.dirty[0].2.vertices[0].distance
        ),
        (1, tile_b, 450.0)
    );
}

mod dense;
mod markers;
mod metadata;
mod pacing;
mod tfr;

fn terrace_vertices(
    line: bool,
    roof: bool,
    clearance: f64,
) -> Result<Vec<ShaderVertex>, Box<dyn std::error::Error>> {
    use geozero::{ColumnValue, FeatureProcessor, GeomProcessor, PropertyProcessor};
    use serde_json::json;

    use crate::{
        style::layer::{LayerPaint, StyleLayer},
        vector::tessellation::{ExtrusionOptions, ZeroTessellator},
    };

    let layer: StyleLayer = serde_json::from_value(if line {
        json!({"id":"rim","type":"line","paint":{
            "line-elevation": if roof { 2000 } else { 500 },
            "line-elevation-datum":"msl", "line-elevation-min-agl":["get","min_agl"]
        }})
    } else {
        json!({"id":"terrace","type":"fill-extrusion","paint":{
            "fill-extrusion-translucent":true,
            "fill-extrusion-base":500,"fill-extrusion-height":2000,
            "fill-extrusion-base-datum":"msl","fill-extrusion-height-datum":"msl",
            "fill-extrusion-base-min-agl": if roof { json!(-1) } else { json!(["get","min_agl"]) },
            "fill-extrusion-height-min-agl": if roof { json!(["get","min_agl"]) } else { json!(-1) }
        }})
    })?;
    let mut tess =
        ZeroTessellator::<IndexDataType>::default().with_globe_subdivision(32, false, false, false);
    match layer.paint {
        Some(LayerPaint::FillExtrusion(p)) => {
            assert!(p.may_use_vertex_agl());
            tess = tess.with_extrusion(ExtrusionOptions::for_paint(&p, 1.0));
        }
        Some(LayerPaint::Line(p)) => {
            assert!(p.may_use_vertex_agl());
            tess.line_elevation = LineElevationOptions::for_paint(&p, 10.0);
        }
        _ => return Err("layer has no 3D paint".into()),
    }
    tess.feature_begin(0)?;
    tess.property(0, "min_agl", &ColumnValue::Double(clearance))?;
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
fn terrain_clearance_lifts_only_the_constrained_surface_and_its_rim(
) -> Result<(), Box<dyn std::error::Error>> {
    for roof in [true, false] {
        for line in [true, false] {
            let kind = if line {
                StructureKind::ElevatedLine
            } else {
                StructureKind::Extrusion
            };
            let fixed = terrace_vertices(line, roof, -1.0)?;
            let mut vertices = terrace_vertices(line, roof, 250.0)?;
            assert!(!vertices.is_empty());
            assert!(is_pure_msl_bucket(kind, &fixed));
            assert!(!is_pure_msl_bucket(kind, &vertices));
            let mut unloaded = vertices.clone();
            elevate_span(&mut unloaded, kind, 0.0, None, &|_| None);
            assert!(vertices
                .iter()
                .zip(unloaded)
                .all(|(a, b)| a.elevation == b.elevation && a.distance == b.distance));
            elevate_span(&mut vertices, kind, 0.0, None, &|p| Some(f64::from(p[0])));
            let mut low = false;
            let mut high = false;
            for v in vertices {
                let target = v.position[0] + 250.;
                let plane = if roof { 2000.0 } else { 500.0 };
                let actual = if line || roof {
                    v.elevation
                } else {
                    v.distance
                };
                assert_eq!(actual, target.max(plane));
                low |= target < plane;
                high |= target > plane;
                if !line {
                    assert!(v.elevation >= v.distance);
                    if roof {
                        assert_eq!(v.distance, 500.)
                    }
                }
            }
            assert!(low && high);
        }
    }
    Ok(())
}
