//! GPU uniform structs and viewpoint LOD metrics for patterned translucent extrusions.

use bytemuck::{Pod, Zeroable};

use crate::style::{
    layer::{FillExtrusionPaint, PatternName, StyleProperty},
    StyleImage,
};

const DEFAULT_FLOOR_CELLS: [f32; 2] = [65_536.0, 65_536.0];
const DEFAULT_FLOOR_LOD: [f32; 2] = [0.0, 0.0];
const DEFAULT_FLOOR_STYLE: [f32; 4] = [0.85, 1.4, 0.45, 0.65];
const DEFAULT_WALL_CELLS: [f32; 2] = [65_536.0, 600.0];
const DEFAULT_WALL_LOD: [f32; 2] = [0.0, 0.0];
const DEFAULT_WALL_STYLE: [f32; 4] = [0.35, 1.1, 0.40, 0.55];

/// GPU uniform layout for per-face pattern/SDF coordinates, LOD, and shading controls.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct TranslucentPatternUniforms {
    /// `[cells_x, cells_y, target_px, max_octaves]` for outward floor faces.
    pub floor_coords: [f32; 4],
    /// `[base_gain, pattern_gain, highlight_tint, max_alpha]` for floor shading.
    pub floor_style: [f32; 4],
    /// `[cells_u, period_v_m, target_px, max_octaves]` for closed-top wall faces.
    pub wall_coords: [f32; 4],
    /// `[base_gain, pattern_gain, highlight_tint, max_alpha]` for wall shading.
    pub wall_style: [f32; 4],
    /// `[floor_mode, wall_mode, floor_texel_bias, wall_texel_bias]` (`0` none, `1` RGBA, `2` SDF).
    pub flags: [f32; 4],
    /// `[floor_aspect (h/w), wall_aspect (h/w), 0.0, 0.0]`.
    pub metrics: [f32; 4],
    /// `[eye_alt_m, focal_px, view_dist_m, meters_per_world_x]` for viewpoint LOD.
    pub view: [f32; 4],
    /// `[own_merc_x, own_merc_y, own_alt_m, meters_per_merc]` for soft air-wall proximity.
    pub barrier_origin: [f32; 4],
    /// `[ve_mps, vn_mps, vu_mps, enabled]` for soft air-wall velocity closing factor.
    pub barrier_vel: [f32; 4],
    /// `[stop_h_m, warn_h_m, stop_v_m, warn_v_m]` for soft air-wall fade envelope.
    pub barrier_env: [f32; 4],
}

/// Quantized camera/projection metrics fed into translucent pattern uniforms for single-octave LOD.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct TranslucentPatternView(pub(crate) [f32; 4]);

impl TranslucentPatternView {
    /// Extracts quantized `[eye_alt_m, focal_px, view_dist_m, meters_per_world_x]` from `view_state`.
    pub(crate) fn from_view_state(view_state: &crate::render::view_state::ViewState) -> Self {
        let eye_z = view_state.eye_position().z;
        let eye_alt_m = if eye_z.is_finite() {
            eye_z.clamp(-10_000.0, 50_000_000.0).round() as f32
        } else {
            0.0
        };
        let focal_raw = view_state
            .external_lod_focal_pixels()
            .unwrap_or_else(|| view_state.camera_to_center_distance());
        let focal_px = if focal_raw.is_finite() {
            focal_raw.clamp(64.0, 32_768.0).round() as f32
        } else {
            1024.0
        };
        let ppm = view_state.pixels_per_meter().max(1e-9);
        let dist_raw = f64::from(focal_px) / ppm;
        let view_dist_m = if dist_raw.is_finite() {
            dist_raw.clamp(50.0, 50_000_000.0).round() as f32
        } else {
            1_000.0
        };
        let world_size = crate::coords::TILE_SIZE * 2.0_f64.powf(view_state.zoom().value());
        let mpw_raw = ((world_size / ppm) / 1000.0).round() * 1000.0;
        let meters_per_world_x = if mpw_raw.is_finite() {
            mpw_raw.clamp(1_000.0, 100_000_000.0) as f32
        } else {
            40_075_000.0
        };
        Self([eye_alt_m, focal_px, view_dist_m, meters_per_world_x])
    }

    pub(super) fn cache_key(self) -> [u32; 4] {
        self.0.map(f32::to_bits)
    }
}

fn finite_2(raw: Option<[f32; 2]>, fallback: [f32; 2]) -> [f32; 2] {
    match raw {
        Some([a, b]) if a.is_finite() && b.is_finite() => [a, b],
        _ => fallback,
    }
}

fn finite_4(raw: Option<[f32; 4]>, fallback: [f32; 4]) -> [f32; 4] {
    match raw {
        Some([a, b, c, d]) if a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite() => {
            [a, b, c, d]
        }
        _ => fallback,
    }
}

pub(super) fn resolved_pattern_name(
    value: Option<&serde_json::Value>,
    zoom: f64,
) -> Option<String> {
    let value = value?;
    StyleProperty::<PatternName>::parse(value)
        .evaluate_at_zoom(zoom)
        .map(|PatternName(name)| name)
        .filter(|name| !name.is_empty())
}

fn face_mode_and_metrics(image: Option<&StyleImage>) -> (f32, f32, f32) {
    let Some(img) = image.filter(|img| {
        img.width > 0
            && img.height > 0
            && img.data.len() == img.width as usize * img.height as usize * 4
    }) else {
        return (0.0, 0.0, 1.0);
    };
    let mode = if img.sdf { 2.0 } else { 1.0 };
    let w = img.width.max(1) as f32;
    let h = img.height.max(1) as f32;
    (mode, 0.5 / w, h / w)
}

fn global_state_f32(style: &crate::style::Style, key: &str) -> Option<f32> {
    let val = style.global_state_value(key).as_f64()?;
    val.is_finite().then_some(val as f32)
}

fn barrier_uniforms_from_style(style: &crate::style::Style) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let (Some(mx), Some(my), Some(alt), Some(mpm)) = (
        global_state_f32(style, "airspace-barrier-merc-x"),
        global_state_f32(style, "airspace-barrier-merc-y"),
        global_state_f32(style, "airspace-barrier-alt-m"),
        global_state_f32(style, "airspace-barrier-mpm"),
    ) else {
        return ([0.0; 4], [0.0; 4], [0.0; 4]);
    };
    let stop_h = global_state_f32(style, "airspace-barrier-stop-h").unwrap_or(0.0);
    let warn_h = global_state_f32(style, "airspace-barrier-warn-h").unwrap_or(0.0);
    let stop_v = global_state_f32(style, "airspace-barrier-stop-v").unwrap_or(0.0);
    let warn_v = global_state_f32(style, "airspace-barrier-warn-v").unwrap_or(0.0);
    if mpm <= 0.0 || warn_h <= 0.0 {
        return ([0.0; 4], [0.0; 4], [0.0; 4]);
    }
    let ve = global_state_f32(style, "airspace-barrier-ve").unwrap_or(0.0);
    let vn = global_state_f32(style, "airspace-barrier-vn").unwrap_or(0.0);
    let vu = global_state_f32(style, "airspace-barrier-vu").unwrap_or(0.0);
    (
        [mx, my, alt, mpm],
        [ve, vn, vu, 1.0],
        [
            stop_h.max(0.0),
            warn_h.max(stop_h + 1.0),
            stop_v.max(0.0),
            warn_v.max(stop_v + 1.0),
        ],
    )
}

impl TranslucentPatternUniforms {
    pub(super) fn from_paint(
        paint: &FillExtrusionPaint,
        floor_image: Option<&StyleImage>,
        wall_image: Option<&StyleImage>,
        view: TranslucentPatternView,
        style: &crate::style::Style,
    ) -> Self {
        let floor_cells = finite_2(
            paint.fill_extrusion_floor_pattern_cells,
            DEFAULT_FLOOR_CELLS,
        );
        let floor_lod = finite_2(paint.fill_extrusion_floor_pattern_lod, DEFAULT_FLOOR_LOD);
        let floor_style = finite_4(
            paint.fill_extrusion_floor_pattern_style,
            DEFAULT_FLOOR_STYLE,
        );
        let wall_cells = finite_2(paint.fill_extrusion_wall_pattern_cells, DEFAULT_WALL_CELLS);
        let wall_lod = finite_2(paint.fill_extrusion_wall_pattern_lod, DEFAULT_WALL_LOD);
        let wall_style = finite_4(paint.fill_extrusion_wall_pattern_style, DEFAULT_WALL_STYLE);
        let (floor_mode, floor_bias, floor_aspect) = face_mode_and_metrics(floor_image);
        let (wall_mode, wall_bias, wall_aspect) = face_mode_and_metrics(wall_image);
        let (barrier_origin, barrier_vel, barrier_env) = barrier_uniforms_from_style(style);
        Self {
            floor_coords: [floor_cells[0], floor_cells[1], floor_lod[0], floor_lod[1]],
            floor_style,
            wall_coords: [wall_cells[0], wall_cells[1], wall_lod[0], wall_lod[1]],
            wall_style,
            flags: [floor_mode, wall_mode, floor_bias, wall_bias],
            metrics: [floor_aspect, wall_aspect, 0.0, 0.0],
            view: view.0,
            barrier_origin,
            barrier_vel,
            barrier_env,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{TranslucentPatternUniforms, TranslucentPatternView};
    use crate::style::{layer::FillExtrusionPaint, Style};

    #[test]
    fn pattern_uniforms_store_view_metrics() {
        let view = TranslucentPatternView([335.0, 1100.0, 2200.0, 40_000_000.0]);
        let style = Style::default();
        let u = TranslucentPatternUniforms::from_paint(
            &FillExtrusionPaint::default(),
            None,
            None,
            view,
            &style,
        );
        assert_eq!(u.view, [335.0, 1100.0, 2200.0, 40_000_000.0]);
        assert_eq!(u.barrier_vel[3], 0.0);
        assert_eq!(std::mem::size_of::<TranslucentPatternUniforms>(), 160);
    }

    #[test]
    fn barrier_uniforms_read_global_state() {
        let view = TranslucentPatternView([335.0, 1100.0, 2200.0, 40_000_000.0]);
        let mut style = Style::default();
        style.set_global_state("airspace-barrier-merc-x", json!(0.294));
        style.set_global_state("airspace-barrier-merc-y", json!(0.376));
        style.set_global_state("airspace-barrier-alt-m", json!(450.0));
        style.set_global_state("airspace-barrier-mpm", json!(30_000_000.0));
        style.set_global_state("airspace-barrier-ve", json!(50.0));
        style.set_global_state("airspace-barrier-vn", json!(-10.0));
        style.set_global_state("airspace-barrier-vu", json!(2.0));
        style.set_global_state("airspace-barrier-stop-h", json!(400.0));
        style.set_global_state("airspace-barrier-warn-h", json!(1800.0));
        style.set_global_state("airspace-barrier-stop-v", json!(60.0));
        style.set_global_state("airspace-barrier-warn-v", json!(250.0));
        let u = TranslucentPatternUniforms::from_paint(
            &FillExtrusionPaint::default(),
            None,
            None,
            view,
            &style,
        );
        assert_eq!(u.barrier_vel[3], 1.0);
        assert_eq!(u.barrier_origin[3], 30_000_000.0);
        assert_eq!(u.barrier_env, [400.0, 1800.0, 60.0, 250.0]);
    }
}
