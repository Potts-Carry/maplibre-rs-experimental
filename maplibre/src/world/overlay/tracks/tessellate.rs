//! Screen-space miter/bevel ribbon and marker tessellation into [`TrackMeshes`].

mod shapes;

use shapes::{emit_half_cap, emit_marker};

use crate::overlay::{OverlayMesh, OverlayVertex};

pub(super) const OCCLUDED_ALPHA_FACTOR: f32 = 0.34;
const MAX_MITER_RATIO: f32 = 2.0;

/// Visible (`GreaterEqual` depth) and occluded-ridge (`Less` depth) overlay meshes.
#[derive(Clone, Debug, Default)]
pub(crate) struct TrackMeshes {
    pub(crate) visible: OverlayMesh,
    pub(crate) occluded: OverlayMesh,
}

/// Pre-projected screen-space vertex along a polyline strip.
#[derive(Clone, Copy, Debug)]
pub(super) struct ScreenPoint {
    pub(super) pos: [f32; 2],
    pub(super) depth: f32,
    pub(super) width_scale: f32,
}

/// Draw style for one polyline ribbon pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct PolylineStyle {
    pub(super) z_order: i32,
    pub(super) emit_occluded: bool,
    pub(super) core_color: [f32; 4],
    pub(super) casing_color: [f32; 4],
    pub(super) core_width_px: f32,
    pub(super) casing_width_px: f32,
    pub(super) dash_px: [f32; 2],
    pub(super) dash_phase_px: f32,
}

/// Pre-projected screen-space marker ready for disc/ring tessellation.
#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectedMarker {
    pub(super) center: [f32; 2],
    pub(super) depth: f32,
    pub(super) radius_px: f32,
    pub(super) fill_color: [f32; 4],
    pub(super) stroke_color: [f32; 4],
    pub(super) stroke_width_px: f32,
    pub(super) outer_ring_radius_px: f32,
    pub(super) z_order: i32,
}

/// Converts straight-alpha RGBA `[r, g, b, a]` to premultiplied RGBA matching `OVERLAY_PASS`.
#[inline]
pub(super) fn premultiply(rgba: [f32; 4]) -> [f32; 4] {
    let a = rgba[3].clamp(0.0, 1.0);
    [rgba[0] * a, rgba[1] * a, rgba[2] * a, a]
}

/// Emits casings, cores, markers into `visible` and terrain-occluded ghost cores into `occluded`.
pub(super) fn tessellate_scene(
    strips: &mut [(PolylineStyle, Vec<Vec<ScreenPoint>>)],
    markers: &mut [ProjectedMarker],
) -> TrackMeshes {
    let mut visible = OverlayMesh::default();
    let mut occluded = OverlayMesh::default();
    strips.sort_by_key(|(style, _)| style.z_order);

    for (style, chains) in strips.iter() {
        let cw = style.casing_width_px;
        if cw > style.core_width_px && style.casing_color[3] > 0.001 {
            let color = premultiply(style.casing_color);
            for chain in chains {
                emit_ribbon_chain(
                    &mut visible,
                    chain,
                    cw,
                    color,
                    style.dash_px,
                    style.dash_phase_px,
                );
            }
        }
    }
    for (style, chains) in strips.iter() {
        if style.core_width_px > 0.05 && style.core_color[3] > 0.001 {
            let color = premultiply(style.core_color);
            let occ_color = premultiply([
                style.core_color[0],
                style.core_color[1],
                style.core_color[2],
                style.core_color[3] * OCCLUDED_ALPHA_FACTOR,
            ]);
            for chain in chains {
                emit_ribbon_chain(
                    &mut visible,
                    chain,
                    style.core_width_px,
                    color,
                    style.dash_px,
                    style.dash_phase_px,
                );
                if style.emit_occluded && occ_color[3] > 0.001 {
                    emit_ribbon_chain(
                        &mut occluded,
                        chain,
                        style.core_width_px,
                        occ_color,
                        style.dash_px,
                        style.dash_phase_px,
                    );
                }
            }
        }
    }

    markers.sort_by_key(|m| m.z_order);
    for marker in markers.iter() {
        emit_marker(&mut visible, *marker);
    }
    TrackMeshes { visible, occluded }
}

fn emit_ribbon_chain(
    mesh: &mut OverlayMesh,
    chain: &[ScreenPoint],
    width_px: f32,
    color: [f32; 4],
    dash_px: [f32; 2],
    dash_phase_px: f32,
) {
    if chain.len() < 2 || width_px <= 0.05 {
        return;
    }
    let half_w = width_px * 0.5;
    let period = dash_px[0] + dash_px[1];
    if dash_px[0] > 0.5 && dash_px[1] > 0.5 && period > 1.0 {
        emit_dashed_chain(
            mesh,
            chain,
            half_w,
            color,
            dash_px[0],
            period,
            dash_phase_px,
        );
        return;
    }
    emit_solid_chain(mesh, chain, half_w, color);
}

#[inline]
fn unit_dir_and_normal(a: ScreenPoint, b: ScreenPoint) -> Option<([f32; 2], [f32; 2])> {
    let dx = b.pos[0] - a.pos[0];
    let dy = b.pos[1] - a.pos[1];
    let len = dx.hypot(dy);
    if len < 0.05 {
        return None;
    }
    let dir = [dx / len, dy / len];
    let normal = [-dir[1], dir[0]];
    Some((dir, normal))
}

#[inline]
fn push_strip_pair(
    mesh: &mut OverlayMesh,
    pt: ScreenPoint,
    left_offset: [f32; 2],
    right_offset: [f32; 2],
    color: [f32; 4],
) -> (u32, u32) {
    let left_idx = mesh.vertices.len() as u32;
    mesh.vertices.push(OverlayVertex {
        position: [pt.pos[0] + left_offset[0], pt.pos[1] + left_offset[1]],
        depth: pt.depth,
        color,
    });
    let right_idx = mesh.vertices.len() as u32;
    mesh.vertices.push(OverlayVertex {
        position: [pt.pos[0] + right_offset[0], pt.pos[1] + right_offset[1]],
        depth: pt.depth,
        color,
    });
    (left_idx, right_idx)
}

#[inline]
fn push_strip_quad(mesh: &mut OverlayMesh, prev: (u32, u32), next: (u32, u32)) {
    mesh.indices
        .extend_from_slice(&[prev.0, prev.1, next.1, prev.0, next.1, next.0]);
}

fn filter_distinct_chain(chain: &[ScreenPoint]) -> Vec<ScreenPoint> {
    let mut clean: Vec<ScreenPoint> = Vec::with_capacity(chain.len());
    for &pt in chain {
        if let Some(&last) = clean.last() {
            if (pt.pos[0] - last.pos[0]).hypot(pt.pos[1] - last.pos[1]) < 0.1 {
                continue;
            }
        }
        clean.push(pt);
    }
    clean
}

fn emit_solid_chain(
    mesh: &mut OverlayMesh,
    chain: &[ScreenPoint],
    base_half_w: f32,
    color: [f32; 4],
) {
    let clean = filter_distinct_chain(chain);
    let (Some(&first), Some(&second)) = (clean.first(), clean.get(1)) else {
        return;
    };
    let Some((first_dir, first_n)) = unit_dir_and_normal(first, second) else {
        return;
    };
    emit_half_cap(
        mesh,
        first,
        [-first_dir[0], -first_dir[1]],
        base_half_w * first.width_scale,
        color,
    );
    let hw0 = base_half_w * first.width_scale;
    let mut prev_pair = push_strip_pair(
        mesh,
        first,
        [first_n[0] * hw0, first_n[1] * hw0],
        [-first_n[0] * hw0, -first_n[1] * hw0],
        color,
    );

    for window in clean.windows(3) {
        let (Some(&p_prev), Some(&p_cur), Some(&p_next)) =
            (window.first(), window.get(1), window.get(2))
        else {
            continue;
        };
        prev_pair = emit_join_step(mesh, prev_pair, p_prev, p_cur, p_next, base_half_w, color);
    }

    if let (Some(&penult), Some(&last)) = (
        clean.len().checked_sub(2).and_then(|i| clean.get(i)),
        clean.last(),
    ) {
        if let Some((last_dir, last_n)) = unit_dir_and_normal(penult, last) {
            let hwn = base_half_w * last.width_scale;
            let end_pair = push_strip_pair(
                mesh,
                last,
                [last_n[0] * hwn, last_n[1] * hwn],
                [-last_n[0] * hwn, -last_n[1] * hwn],
                color,
            );
            push_strip_quad(mesh, prev_pair, end_pair);
            emit_half_cap(mesh, last, last_dir, hwn, color);
        }
    }
}

fn emit_join_step(
    mesh: &mut OverlayMesh,
    prev_pair: (u32, u32),
    p_prev: ScreenPoint,
    p_cur: ScreenPoint,
    p_next: ScreenPoint,
    base_half_w: f32,
    color: [f32; 4],
) -> (u32, u32) {
    let Some((d_in, n_in)) = unit_dir_and_normal(p_prev, p_cur) else {
        return prev_pair;
    };
    let Some((d_out, n_out)) = unit_dir_and_normal(p_cur, p_next) else {
        return prev_pair;
    };
    let hw = base_half_w * p_cur.width_scale;
    let sum = [n_in[0] + n_out[0], n_in[1] + n_out[1]];
    let sum_len = sum[0].hypot(sum[1]);
    if sum_len > 1e-4 {
        let miter = [sum[0] / sum_len, sum[1] / sum_len];
        let denom = miter[0] * n_out[0] + miter[1] * n_out[1];
        if denom > (1.0 / MAX_MITER_RATIO) {
            let ext = hw / denom;
            let cur_pair = push_strip_pair(
                mesh,
                p_cur,
                [miter[0] * ext, miter[1] * ext],
                [-miter[0] * ext, -miter[1] * ext],
                color,
            );
            push_strip_quad(mesh, prev_pair, cur_pair);
            return cur_pair;
        }
    }

    let pair_in = push_strip_pair(
        mesh,
        p_cur,
        [n_in[0] * hw, n_in[1] * hw],
        [-n_in[0] * hw, -n_in[1] * hw],
        color,
    );
    push_strip_quad(mesh, prev_pair, pair_in);
    let pair_out = push_strip_pair(
        mesh,
        p_cur,
        [n_out[0] * hw, n_out[1] * hw],
        [-n_out[0] * hw, -n_out[1] * hw],
        color,
    );
    let center_idx = mesh.vertices.len() as u32;
    mesh.vertices.push(OverlayVertex {
        position: p_cur.pos,
        depth: p_cur.depth,
        color,
    });
    let cross = d_in[0] * d_out[1] - d_in[1] * d_out[0];
    if cross > 0.0 {
        mesh.indices
            .extend_from_slice(&[center_idx, pair_in.1, pair_out.1]);
    } else {
        mesh.indices
            .extend_from_slice(&[center_idx, pair_out.0, pair_in.0]);
    }
    pair_out
}

fn emit_dashed_chain(
    mesh: &mut OverlayMesh,
    chain: &[ScreenPoint],
    base_half_w: f32,
    color: [f32; 4],
    dash_len: f32,
    period: f32,
    phase: f32,
) {
    let mut dist = phase.rem_euclid(period);
    for pair in chain.windows(2) {
        let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) else {
            continue;
        };
        let Some((dir, normal)) = unit_dir_and_normal(a, b) else {
            continue;
        };
        let seg_len = (b.pos[0] - a.pos[0]).hypot(b.pos[1] - a.pos[1]);
        let mut cursor = 0.0_f32;
        while cursor < seg_len {
            let phase_here = (dist + cursor).rem_euclid(period);
            if phase_here < dash_len {
                let end_c = (cursor + (dash_len - phase_here)).min(seg_len);
                let p0 = lerp_screen(a, b, cursor / seg_len);
                let p1 = lerp_screen(a, b, end_c / seg_len);
                let hw0 = base_half_w * p0.width_scale;
                let hw1 = base_half_w * p1.width_scale;
                let pair0 = push_strip_pair(
                    mesh,
                    p0,
                    [normal[0] * hw0, normal[1] * hw0],
                    [-normal[0] * hw0, -normal[1] * hw0],
                    color,
                );
                let pair1 = push_strip_pair(
                    mesh,
                    p1,
                    [normal[0] * hw1, normal[1] * hw1],
                    [-normal[0] * hw1, -normal[1] * hw1],
                    color,
                );
                push_strip_quad(mesh, pair0, pair1);
                emit_half_cap(mesh, p0, [-dir[0], -dir[1]], hw0, color);
                emit_half_cap(mesh, p1, dir, hw1, color);
                cursor = end_c;
            } else {
                let skip = (period - phase_here).max(0.05);
                cursor += skip;
            }
        }
        dist += seg_len;
    }
}

#[inline]
fn lerp_screen(a: ScreenPoint, b: ScreenPoint, t: f32) -> ScreenPoint {
    ScreenPoint {
        pos: [
            a.pos[0] + (b.pos[0] - a.pos[0]) * t,
            a.pos[1] + (b.pos[1] - a.pos[1]) * t,
        ],
        depth: a.depth + (b.depth - a.depth) * t,
        width_scale: a.width_scale + (b.width_scale - a.width_scale) * t,
    }
}
