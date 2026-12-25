#![allow(clippy::expect_used)]

use super::{
    super::{for_frame, staging::FRAME_VERTICES},
    pacing::setup_world,
    seed_flat_dem,
};
use crate::{
    coords::WorldTileCoords,
    render::ShaderVertex,
    style::layer::ElevationDatum,
    tcs::world::World,
    terrain::DemTileComponent,
    vector::{
        tessellation::{pack_extrusion_code, OverAlignedVertexBuffer},
        AvailableVectorLayerBucket, VectorLayerBucket, VectorLayerBucketComponent,
    },
};

const LAYER: &str = "inspected-airspace";
const DENSE: usize = FRAME_VERTICES + 26_000;

/// Buildings of `feature` vertices each, `10 + n` metres high for the `n`th, of which every
/// third has its heights above sea level and the others above the ground at their centre.
fn set_buildings(world: &mut World, coords: WorldTileCoords, vertices: usize, feature: usize) {
    let code = |datum| pack_extrusion_code(0.0, 0, ElevationDatum::pack_pair(datum, datum));
    let (agl, msl) = (code(ElevationDatum::CentroidAgl), code(ElevationDatum::Msl));
    let built = (0..vertices).map(|index| {
        let building = index / feature;
        let mut vertex = ShaderVertex::new([(building % 4096) as f32, 2048.0], [0.0, 0.0]);
        vertex.corner_code = if building % 3 == 2 { msl } else { agl };
        vertex.elevation = 10.0 + building as f32;
        vertex
    });
    let bucket = AvailableVectorLayerBucket {
        coords,
        source_layer: String::new(),
        style_layer_id: LAYER.to_string(),
        buffer: OverAlignedVertexBuffer::from_iters(built, 0..3, 3),
        feature_indices: (0..vertices.div_ceil(feature))
            .map(|building| (vertices - building * feature).min(feature) as u32)
            .collect(),
        feature_colors: Vec::new(),
        feature_sort_keys: Vec::new(),
    };
    world
        .tiles
        .query_mut::<&mut VectorLayerBucketComponent>(coords)
        .expect("tile")
        .layers = vec![VectorLayerBucket::AvailableLayer(bucket)];
    crate::vector::bump_arrival_epoch(world);
}

fn set_ground(world: &mut World, coords: WorldTileCoords, metres: f64, revision: u32) {
    let mut dem = seed_flat_dem(metres);
    dem.revision = revision;
    *world
        .tiles
        .query_mut::<&mut DemTileComponent>(coords)
        .expect("dem") = DemTileComponent::Loaded(dem);
    crate::terrain::bump_dem_arrival_epoch(world);
}

/// Asserts that every building stands on ground of `metres`, or on sea level as its datum says.
fn assert_stands(vertices: &[ShaderVertex], feature: usize, metres: f32) {
    for (index, vertex) in vertices.iter().enumerate() {
        let building = index / feature;
        let ground = if building % 3 == 2 { 0.0 } else { metres };
        assert_eq!(
            (vertex.distance, vertex.elevation),
            (ground, ground + 10.0 + building as f32),
            "building {building}"
        );
    }
}

#[test]
fn a_tile_larger_than_a_frame_is_prepared_over_frames_and_shown_whole() {
    let (mut world, style, [dense, ..]) = setup_world();
    set_buildings(&mut world, dense, DENSE, 80);

    let first = for_frame(&mut world, &style, &[dense]);
    assert!(first.deferred && first.all.is_empty() && first.dirty.is_empty());
    assert_eq!(first.deferred_geometry, [(dense, LAYER.to_string())]);

    let second = for_frame(&mut world, &style, &[dense]);
    assert!(!second.deferred && second.deferred_geometry.is_empty());
    assert_eq!((second.all.len(), second.dirty.len()), (1, 1));
    assert_eq!(second.all[0].2.vertices.len(), DENSE);
    assert_stands(&second.all[0].2.vertices, 80, 100.0);

    let settled = for_frame(&mut world, &style, &[dense]);
    assert!(!settled.deferred && settled.dirty.is_empty());
    assert_eq!(settled.all.len(), 1);
}

#[test]
fn new_ground_under_a_dense_tile_replaces_its_buffer_when_all_of_it_is_ready() {
    let (mut world, style, [dense, ..]) = setup_world();
    set_buildings(&mut world, dense, DENSE, 80);
    for_frame(&mut world, &style, &[dense]);
    for_frame(&mut world, &style, &[dense]);

    set_ground(&mut world, dense, 220.0, 5);
    let waiting = for_frame(&mut world, &style, &[dense]);
    assert!(waiting.deferred && waiting.deferred_geometry.is_empty() && waiting.dirty.is_empty());
    assert_stands(&waiting.all[0].2.vertices, 80, 100.0);

    // Ground that changes again before the work is done leaves none of the old in it.
    set_ground(&mut world, dense, 340.0, 6);
    let frames: Vec<_> = (0..4)
        .map(|_| for_frame(&mut world, &style, &[dense]))
        .collect();
    let done = frames.iter().position(|frame| !frame.deferred);
    assert_eq!(done, Some(2));
    for frame in &frames[..2] {
        assert_stands(&frame.all[0].2.vertices, 80, 100.0);
    }
    assert_eq!(frames[2].dirty.len(), 1);
    assert_stands(&frames[2].all[0].2.vertices, 80, 340.0);
    assert!(frames[3].dirty.is_empty());
}

#[test]
fn tiles_that_exceed_a_frame_together_are_all_prepared_in_either_order() {
    let (mut world, style, [a, b, _]) = setup_world();
    let half = FRAME_VERTICES / 2 + 10_000;
    for order in [[a, b], [b, a]] {
        for coords in order {
            set_buildings(&mut world, coords, half, 80);
        }
        crate::vector::structures::purge_cached_layers(&mut world, a, &[LAYER.to_string()]);
        crate::vector::structures::purge_cached_layers(&mut world, b, &[LAYER.to_string()]);
        let first = for_frame(&mut world, &style, &order);
        assert_eq!(first.deferred_geometry, [(order[1], LAYER.to_string())]);
        let second = for_frame(&mut world, &style, &order);
        assert!(!second.deferred);
        assert_eq!(second.dirty.len(), 1, "the first tile's buffer is reused");
        assert_eq!([second.all[0].0, second.all[1].0], order);
        for (_, _, buffer) in second.all.iter() {
            assert_stands(&buffer.vertices, 80, 100.0);
        }
    }
}

#[test]
fn a_feature_larger_than_a_frame_is_prepared_at_once() {
    let (mut world, style, [dense, ..]) = setup_world();
    set_buildings(&mut world, dense, DENSE, DENSE);
    let frame = for_frame(&mut world, &style, &[dense]);
    assert!(!frame.deferred);
    assert_stands(&frame.all[0].2.vertices, DENSE, 100.0);
}

#[test]
fn ground_that_keeps_changing_under_a_dense_tile_does_not_hold_up_the_others() {
    let (mut world, style, tiles) = setup_world();
    let [restless, dense, small] = tiles;
    set_buildings(&mut world, restless, DENSE, 80);
    set_buildings(&mut world, dense, DENSE, 80);
    set_buildings(&mut world, small, 800, 80);
    let mut done = Vec::new();
    for revision in 0..8 {
        set_ground(
            &mut world,
            restless,
            200.0 + f64::from(revision),
            10 + revision,
        );
        let frame = for_frame(&mut world, &style, &tiles);
        done.extend(frame.dirty.iter().map(|(coords, ..)| *coords));
    }
    assert!(done.contains(&small), "{done:?}");
    for _ in 0..8 {
        if !for_frame(&mut world, &style, &tiles).deferred {
            let all = for_frame(&mut world, &style, &tiles).all;
            assert_eq!(all.len(), 3);
            return;
        }
    }
    unreachable!("the tiles settle once the ground does");
}
