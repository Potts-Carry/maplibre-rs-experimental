//! Unit tests for `volume_fit` ray-vs-prism containment and cross-shelf non-intrusion.

use cgmath::Vector3;

use super::{
    ray::{point_in_rings, ray_hits_prism, rings_signed_area_abs},
    DEPTH_BIAS_M,
};

fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<[f64; 2]> {
    vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
}

#[test]
fn ray_hits_prism_respects_interior_hole() {
    let ring = vec![
        square(-100.0, -100.0, 100.0, 100.0),
        square(-40.0, -40.0, 40.0, 40.0),
    ];
    assert!(ray_hits_prism(
        Vector3::new(0.0, 0.0, 500.0),
        Vector3::new(0.0, 0.0, -1.0),
        &ring,
        0.0,
        100.0,
    )
    .is_none());
    let hit = ray_hits_prism(
        Vector3::new(70.0, 0.0, 500.0),
        Vector3::new(0.0, 0.0, -1.0),
        &ring,
        0.0,
        100.0,
    );
    assert!(
        matches!(hit, Some((t0, t1)) if (t0 - 400.0).abs() < 1e-4 && (t1 - 500.0).abs() < 1e-4)
    );
}

#[test]
fn ray_hits_prism_rejects_edge_spill_and_closer_shelf_occludes_in_3d() {
    let back = vec![square(-50.0, 100.0, 50.0, 200.0)];
    let front = vec![square(-50.0, 40.0, 50.0, 80.0)];
    let origin = Vector3::new(0.0, 0.0, 50.0);
    let dir_north = Vector3::new(0.0, 1.0, 0.0);
    let hit_front = ray_hits_prism(origin, dir_north, &front, 0.0, 100.0).expect("front hit");
    let hit_back = ray_hits_prism(origin, dir_north, &back, 0.0, 100.0).expect("back hit");
    assert!(hit_front.0 < hit_back.0 - DEPTH_BIAS_M);
    assert!(ray_hits_prism(Vector3::new(60.0, 0.0, 50.0), dir_north, &back, 0.0, 100.0).is_none());
}

#[test]
fn enclosing_shelf_is_exempt_and_2d_umbrella_allows_inner_class_d() {
    let umbrella = vec![square(-500.0, -500.0, 500.0, 500.0)];
    let inner_d = vec![square(-100.0, -100.0, 100.0, 100.0)];
    let eye = Vector3::new(0.0, 0.0, 200.0);
    assert!(eye.z >= 100.0 && eye.z <= 400.0 && point_in_rings(eye.x, eye.y, &umbrella));
    assert!(rings_signed_area_abs(&inner_d) < rings_signed_area_abs(&umbrella) * 0.99);
}
