//! Offsets of a few metres on the globe keep their precision on the GPU, whose sine and
//! arctangent are only held to an absolute error.

#![cfg(not(target_arch = "wasm32"))]

use super::pure_globe::run_probe;
use crate::render::projection::ShaderProjectionData;

/// Stores the offsets of four points from the globe centre.
const PROBE: &str = r#"
struct Inputs {
    deltas: array<vec4<f32>, 4>,
    unused: vec4<f32>,
};

@group(0) @binding(1) var<storage, read> inputs: Inputs;
@group(0) @binding(2) var<storage, read_write> outputs: array<vec4<f32>, 4>;

@compute @workgroup_size(1)
fn probe() {
    for (var i = 0u; i < 4u; i++) {
        outputs[i] = vec4<f32>(
            unit_sphere_offset(projection.globe_center.xy, inputs.deltas[i].xy), 0.0);
    }
}
"#;

const EARTH_RADIUS_METERS: f64 = 6_371_008.8;

/// The point of the unit sphere at a Mercator position.
fn on_sphere(x: f64, y: f64) -> [f64; 3] {
    let longitude = x * std::f64::consts::TAU + std::f64::consts::PI;
    let sin_latitude = (std::f64::consts::PI - y * std::f64::consts::TAU).tanh();
    let cos_latitude = (1.0 - sin_latitude * sin_latitude).sqrt();
    [
        longitude.sin() * cos_latitude,
        sin_latitude,
        longitude.cos() * cos_latitude,
    ]
}

#[tokio::test]
async fn an_offset_of_metres_is_right_to_the_millimetre() {
    // Edwards, California, at a position f32 holds exactly.
    let centre = [f64::from(0.172_487_5_f32), f64::from(0.396_429_6_f32)];
    let tile = 1.0 / 4_194_304.0;
    let deltas = [
        [tile, 0.0],
        [-0.5 * tile, 0.0],
        [0.0, tile],
        [3.0 * tile, -2.0 * tile],
    ];
    let mut inputs: Vec<f32> = deltas
        .iter()
        .flat_map(|[x, y]| [*x as f32, *y as f32, 0.0, 0.0])
        .collect();
    inputs.extend([0.0; 4]);
    let values = run_probe(
        PROBE,
        ShaderProjectionData {
            globe_center: [centre[0] as f32, centre[1] as f32, 0.0, 0.0],
            ..ShaderProjectionData::default()
        },
        &inputs,
    )
    .await;

    let base = on_sphere(centre[0], centre[1]);
    for (delta, offset) in deltas.iter().zip(values.as_chunks::<4>().0) {
        let point = on_sphere(centre[0] + delta[0], centre[1] + delta[1]);
        let error = (0..3)
            .map(|axis| (f64::from(offset[axis]) - (point[axis] - base[axis])).powi(2))
            .sum::<f64>()
            .sqrt()
            * EARTH_RADIUS_METERS;
        assert!(
            error < 1e-3,
            "a point {delta:?} from the centre is drawn {error:.4} m away from its place"
        );
    }
}
