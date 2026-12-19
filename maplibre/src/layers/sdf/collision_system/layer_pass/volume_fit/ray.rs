//! Local ENU projection frame and exact 3D ray-vs-prism intersection math.

use cgmath::{InnerSpace, Matrix4, SquareMatrix, Vector3, Vector4};

use crate::{
    coords::{WorldTileCoords, EXTENT},
    render::{camera::ViewProjection, projection::ShaderProjectionData, view_state::ViewState},
    sdf::placement::canonical_tile,
};

#[derive(Clone, Debug)]
pub(super) enum LocalFrame {
    Flat {
        inv_world_vp: Matrix4<f64>,
        center_wx: f64,
        center_wy: f64,
        m_per_world: f64,
        world_scale: f64,
    },
    Globe {
        inv_main: Matrix4<f64>,
        origin_unit: Vector3<f64>,
        east: Vector3<f64>,
        north: Vector3<f64>,
        radius_m: f64,
    },
}

impl LocalFrame {
    pub(super) fn from_view(
        view: &ViewState,
        gpu_vp: ViewProjection,
        projection: &ShaderProjectionData,
    ) -> Option<Self> {
        let radius_m = f64::from(projection.radius_meters).max(1.0);
        if projection.transition > 0.0 {
            let main = Matrix4::<f32>::from(projection.main_matrix).cast::<f64>()?;
            let inv_main = main.invert()?;
            let origin_unit = globe_reference_unit(view, inv_main)?;
            let world_up = Vector3::new(0.0, 0.0, 1.0);
            let east_raw = world_up.cross(origin_unit);
            let east = if east_raw.magnitude2() > 1e-10 {
                east_raw.normalize()
            } else {
                Vector3::new(1.0, 0.0, 0.0)
            };
            let north = origin_unit.cross(east).normalize();
            return Some(Self::Globe {
                inv_main,
                origin_unit,
                east,
                north,
                radius_m,
            });
        }
        let coords = view.camera().position();
        let world_scale = 512.0 * 2_f64.powf(view.zoom().value());
        let center_wx = coords.x / world_scale;
        let center_wy = coords.y / world_scale;
        let merc_y = 0.5 - center_wy;
        let lat_rad =
            2.0 * (merc_y * std::f64::consts::TAU).exp().atan() - std::f64::consts::FRAC_PI_2;
        let m_per_world = (std::f64::consts::TAU * radius_m * lat_rad.cos().abs()).max(1.0);
        let inv_world_vp = gpu_vp.0.invert()?;
        Some(Self::Flat {
            inv_world_vp,
            center_wx,
            center_wy,
            m_per_world,
            world_scale,
        })
    }

    pub(super) fn tile_point_to_enu(
        &self,
        coords: WorldTileCoords,
        [tx, ty]: [f64; 2],
        z_m: f64,
    ) -> Option<Vector3<f64>> {
        match *self {
            Self::Flat {
                center_wx,
                center_wy,
                m_per_world,
                ..
            } => {
                let scale = 2_f64.powi(i32::from(u8::from(coords.z)));
                let wx = (f64::from(coords.x) + tx / EXTENT) / scale;
                let wy = (f64::from(coords.y) + ty / EXTENT) / scale;
                Some(Vector3::new(
                    (wx - center_wx) * m_per_world,
                    -(wy - center_wy) * m_per_world,
                    z_m,
                ))
            }
            Self::Globe {
                origin_unit,
                east,
                north,
                radius_m,
                ..
            } => {
                let tile = canonical_tile(coords)?;
                let unit = crate::projection::globe::project_tile_coordinates_to_unit_sphere(
                    tile.x,
                    tile.y,
                    u8::from(tile.z),
                    tx,
                    ty,
                );
                let delta = unit - origin_unit;
                Some(Vector3::new(
                    delta.dot(east) * radius_m,
                    delta.dot(north) * radius_m,
                    z_m,
                ))
            }
        }
    }

    pub(super) fn screen_ray(
        &self,
        sx: f64,
        sy: f64,
        width: f64,
        height: f64,
    ) -> Option<(Vector3<f64>, Vector3<f64>)> {
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let ndc_x = (sx / width) * 2.0 - 1.0;
        let ndc_y = 1.0 - (sy / height) * 2.0;
        let (p0, w0) = self.unproject_ndc(ndc_x, ndc_y, 0.001)?;
        let (p1, w1) = self.unproject_ndc(ndc_x, ndc_y, 0.99)?;
        let (origin, far) = if w0 <= w1 { (p0, p1) } else { (p1, p0) };
        let dir = far - origin;
        let len = dir.magnitude();
        if !len.is_finite() || len <= 1e-9 {
            return None;
        }
        Some((origin, dir / len))
    }

    fn unproject_ndc(&self, ndc_x: f64, ndc_y: f64, ndc_z: f64) -> Option<(Vector3<f64>, f64)> {
        match *self {
            Self::Flat {
                inv_world_vp,
                center_wx,
                center_wy,
                m_per_world,
                world_scale,
            } => {
                let p = inv_world_vp * Vector4::new(ndc_x, ndc_y, ndc_z, 1.0);
                if p.w.abs() <= 1e-12 || !p.w.is_finite() {
                    return None;
                }
                let wx = (p.x / p.w) / world_scale;
                let wy = (p.y / p.w) / world_scale;
                Some((
                    Vector3::new(
                        (wx - center_wx) * m_per_world,
                        -(wy - center_wy) * m_per_world,
                        p.z / p.w,
                    ),
                    1.0 / p.w,
                ))
            }
            Self::Globe {
                inv_main,
                origin_unit,
                east,
                north,
                radius_m,
            } => {
                let p = inv_main * Vector4::new(ndc_x, ndc_y, ndc_z, 1.0);
                if p.w.abs() <= 1e-12 || !p.w.is_finite() {
                    return None;
                }
                let v = Vector3::new(p.x / p.w, p.y / p.w, p.z / p.w);
                let mag = v.magnitude();
                if !mag.is_finite() || mag <= 1e-9 {
                    return None;
                }
                let delta = v / mag - origin_unit;
                Some((
                    Vector3::new(
                        delta.dot(east) * radius_m,
                        delta.dot(north) * radius_m,
                        (mag - 1.0) * radius_m,
                    ),
                    1.0 / p.w,
                ))
            }
        }
    }
}

fn globe_reference_unit(view: &ViewState, inv_main: Matrix4<f64>) -> Option<Vector3<f64>> {
    if let Some(eye) = view.external_globe_eye() {
        let mag = eye.position.magnitude();
        if mag.is_finite() && mag > 1e-9 {
            return Some(eye.position / mag);
        }
    }
    let p = inv_main * Vector4::new(0.0, 0.0, 0.5, 1.0);
    if p.w.abs() <= 1e-12 || !p.w.is_finite() {
        return None;
    }
    let v = Vector3::new(p.x / p.w, p.y / p.w, p.z / p.w);
    let mag = v.magnitude();
    (mag.is_finite() && mag > 1e-9).then_some(v / mag)
}

pub(super) fn rings_signed_area_abs(rings: &[Vec<[f64; 2]>]) -> f64 {
    let ring_area = |ring: &[[f64; 2]]| -> f64 {
        let Some(mut prev) = ring.last().copied() else {
            return 0.0;
        };
        let mut sum = 0.0;
        for &cur in ring {
            sum += prev[0] * cur[1] - cur[0] * prev[1];
            prev = cur;
        }
        0.5 * sum.abs()
    };
    let mut iter = rings.iter();
    let outer = iter.next().map_or(0.0, |r| ring_area(r));
    let holes: f64 = iter.map(|r| ring_area(r)).sum();
    (outer - holes).max(0.0)
}

pub(super) fn point_in_rings(x: f64, y: f64, rings: &[Vec<[f64; 2]>]) -> bool {
    let mut inside = false;
    for ring in rings {
        let Some(mut b) = ring.last().copied() else {
            continue;
        };
        for &a in ring {
            if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
                inside = !inside;
            }
            b = a;
        }
    }
    inside
}

/// Exact 3D ray-vs-vertical-prism intersection returning `(t_enter, t_exit)` for `t_exit >= 0`.
pub(super) fn ray_hits_prism(
    origin: Vector3<f64>,
    dir: Vector3<f64>,
    rings: &[Vec<[f64; 2]>],
    z_floor: f64,
    z_ceil: f64,
) -> Option<(f64, f64)> {
    let (tz_min, tz_max) = if dir.z.abs() <= 1e-9 {
        if origin.z >= z_floor && origin.z <= z_ceil {
            (f64::NEG_INFINITY, f64::INFINITY)
        } else {
            return None;
        }
    } else {
        let t0 = (z_floor - origin.z) / dir.z;
        let t1 = (z_ceil - origin.z) / dir.z;
        (t0.min(t1), t0.max(t1))
    };
    if tz_max < 0.0 {
        return None;
    }
    if dir.x * dir.x + dir.y * dir.y <= 1e-12 {
        return point_in_rings(origin.x, origin.y, rings).then_some((tz_min.max(0.0), tz_max));
    }
    let mut ts = Vec::new();
    for ring in rings {
        let Some(mut a) = ring.last().copied() else {
            continue;
        };
        for &b in ring {
            let (ex, ey) = (b[0] - a[0], b[1] - a[1]);
            let denom = dir.x * ey - dir.y * ex;
            if denom.abs() > 1e-12 {
                let (qx, qy) = (a[0] - origin.x, a[1] - origin.y);
                let t = (qx * ey - qy * ex) / denom;
                let u = (qx * dir.y - qy * dir.x) / denom;
                if (0.0..=1.0).contains(&u) && t.is_finite() {
                    ts.push(t);
                }
            }
            a = b;
        }
    }
    ts.sort_by(f64::total_cmp);
    ts.dedup_by(|a, b| (*a - *b).abs() <= 1e-9);
    let mut bounds = Vec::with_capacity(ts.len() + 2);
    bounds.push(tz_min);
    bounds.extend(ts.into_iter().filter(|&t| t > tz_min && t < tz_max));
    bounds.push(tz_max);
    for pair in bounds.windows(2) {
        let (t0, t1) = (pair[0], pair[1]);
        if t1 < 0.0 || t1 - t0 <= 1e-9 {
            continue;
        }
        let tm = if t0.is_finite() && t1.is_finite() {
            0.5 * (t0 + t1)
        } else if t0.is_finite() {
            t0 + 1.0
        } else if t1.is_finite() {
            t1 - 1.0
        } else {
            0.0
        };
        if point_in_rings(origin.x + dir.x * tm, origin.y + dir.y * tm, rings) {
            return Some((t0.max(0.0), t1));
        }
    }
    None
}
