#![allow(clippy::expect_used)]

use super::{super::for_frame, seed_flat_dem};
use crate::{
    coords::{WorldTileCoords, ZoomLevel},
    render::{memory_budget::FrameUploads, ShaderVertex},
    style::{layer::ElevationDatum, Style},
    tcs::world::World,
    vector::{
        content::{purge_vector_layers, LayerReplacements},
        tessellation::{pack_extrusion_code, OverAlignedVertexBuffer},
        AvailableVectorLayerBucket, VectorLayerBucket, VectorLayerBucketComponent,
    },
};

fn tile(x: i32, y: i32) -> WorldTileCoords {
    WorldTileCoords {
        x,
        y,
        z: ZoomLevel::new(4),
    }
}

fn bucket(coords: WorldTileCoords, vertex_count: usize, height: f32) -> AvailableVectorLayerBucket {
    let agl_code = pack_extrusion_code(
        0.0,
        0,
        ElevationDatum::pack_pair(ElevationDatum::VertexAgl, ElevationDatum::Msl),
    );
    let vertices: Vec<_> = (0..vertex_count)
        .map(|i| {
            let mut v = ShaderVertex::new([1024.0 + (i as f32) * 128.0, 2048.0], [0.0, 0.0]);
            v.corner_code = agl_code;
            v.elevation = height;
            v
        })
        .collect();
    let indices: Vec<_> = (0..vertex_count as u32).collect();
    AvailableVectorLayerBucket {
        coords,
        source_layer: String::new(),
        style_layer_id: "inspected-airspace".to_string(),
        buffer: OverAlignedVertexBuffer::from_iters(vertices, indices, vertex_count as u32),
        feature_indices: vec![vertex_count as u32],
        feature_colors: Vec::new(),
        feature_sort_keys: Vec::new(),
    }
}

pub(super) fn setup_world() -> (World, Style, [WorldTileCoords; 3]) {
    let style: Style = serde_json::from_value(serde_json::json!({
        "version": 8,
        "sources": {
            "dem": { "type": "raster-dem", "encoding": "terrarium", "tileSize": 256, "minzoom": 0, "maxzoom": 14, "tiles": ["https://dem.test/{z}/{x}/{y}.png"] },
            "pick": { "type": "geojson", "data": { "type": "FeatureCollection", "features": [] } }
        },
        "terrain": { "source": "dem", "exaggeration": 1.0 },
        "layers": [{ "id": "inspected-airspace", "type": "fill-extrusion", "source": "pick" }]
    }))
    .expect("style");
    let _ = style.revision();
    let tiles = [tile(1, 1), tile(2, 1), tile(3, 1)];
    let mut world = World::default();
    for coords in tiles {
        let mut comp = VectorLayerBucketComponent {
            done: true,
            ..Default::default()
        };
        comp.layers
            .push(VectorLayerBucket::AvailableLayer(bucket(coords, 1, 500.0)));
        world.tiles.spawn_mut(coords).expect("vec").insert(comp);
        world.tiles.spawn_mut(coords).expect("dem").insert(
            crate::terrain::DemTileComponent::Loaded(seed_flat_dem(100.0)),
        );
    }
    crate::vector::bump_arrival_epoch(&mut world);
    crate::terrain::bump_dem_arrival_epoch(&mut world);
    (world, style, tiles)
}

#[test]
fn paced_replacement_with_changed_geometry_defers_instead_of_returning_stale_buffer() {
    let (mut world, style, tiles) = setup_world();
    let warm = for_frame(&mut world, &style, &tiles);
    assert_eq!(
        (warm.all.len(), warm.deferred, warm.deferred_geometry.len()),
        (3, false, 0)
    );

    // Stage R-6604A -> R-6604B replacements with a different vertex count on all 3 tiles.
    for (idx, coords) in tiles.iter().enumerate() {
        let mut pending = LayerReplacements {
            revision: (idx + 1) as u64,
            ..Default::default()
        };
        pending.vector.push(bucket(*coords, 3, 900.0));
        world
            .tiles
            .spawn_mut(*coords)
            .expect("pending")
            .insert(pending);
    }
    crate::vector::bump_arrival_epoch(&mut world);
    world
        .resources
        .get_or_init_mut::<FrameUploads>()
        .set_moving(true);

    let f1 = for_frame(&mut world, &style, &tiles);
    assert!(f1.deferred);
    assert_eq!(
        f1.deferred_geometry,
        vec![(tiles[2], "inspected-airspace".to_string())]
    );
    assert_eq!(f1.all.len(), 2);
    assert!(f1
        .all
        .iter()
        .all(|(c, _, b)| *c != tiles[2] && b.vertices.len() == 3));

    let f2 = for_frame(&mut world, &style, &tiles);
    assert!((!f2.deferred && f2.deferred_geometry.is_empty()));
    assert_eq!(f2.all.len(), 3);
    assert!(f2
        .all
        .iter()
        .all(|(_, _, b)| b.vertices.len() == 3 && b.vertices[0].distance == 100.0));

    // DEM-only change under pacing still safely keeps existing compatible buffer for next-frame update.
    for coords in tiles {
        let mut updated = seed_flat_dem(220.0);
        updated.revision = 5;
        *world
            .tiles
            .query_mut::<&mut crate::terrain::DemTileComponent>(coords)
            .expect("dem") = crate::terrain::DemTileComponent::Loaded(updated);
    }
    crate::terrain::bump_dem_arrival_epoch(&mut world);
    let f3 = for_frame(&mut world, &style, &tiles);
    assert!(f3.deferred && f3.deferred_geometry.is_empty());
    assert_eq!(f3.all.len(), 3);

    let f4 = for_frame(&mut world, &style, &tiles);
    assert!(!f4.deferred);
    assert_eq!(f4.all[2].2.vertices[0].distance, 220.0);

    // Purging a vector layer also clears its stale CachedProfiles entry.
    purge_vector_layers(&mut world, tiles[0], &["inspected-airspace".to_string()]);
    let f5 = for_frame(&mut world, &style, &tiles);
    assert_eq!(f5.all.len(), 2);
    assert!(f5.all.iter().all(|(c, _, _)| *c != tiles[0]));
}
