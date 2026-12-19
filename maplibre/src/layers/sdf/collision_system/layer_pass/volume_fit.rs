//! Own-shelf 3D volume containment and cross-shelf perspective non-intrusion for polygon
//! labels (`symbol-fit-polygon`, `symbol-volume-base`, `symbol-volume-top`).

use std::hash::{Hash, Hasher};

use cgmath::{InnerSpace, Vector3};

use super::super::signatures::EpochGroup;
use crate::{
    coords::WorldTileCoords,
    render::{camera::ViewProjection, projection::ShaderProjectionData, view_state::ViewState},
    sdf::{Feature, SymbolLayerData, SymbolLayersDataComponent},
    style::{
        layer::{LayerPaint, SymbolPaint},
        Style, StyleLayerId,
    },
    tcs::world::World,
};

mod ray;
#[cfg(test)]
mod tests;

use ray::{point_in_rings, ray_hits_prism, rings_signed_area_abs, LocalFrame};

const LABEL_PAD_PX: f64 = 2.0;
const DEPTH_BIAS_M: f64 = 1.0;
const OBLIQUE_PITCH_DEG: f64 = 15.0;

#[derive(Clone, Debug)]
struct ShelfPrism {
    shelf_id: u64,
    rings: Vec<Vec<[f64; 2]>>,
    z_floor: f64,
    z_ceil: f64,
    area_m2: f64,
    screen_aabb: [f64; 4],
    eye_inside: bool,
}

/// Precomputed visible airspace shelf prisms shared across all layers inside one collision epoch.
#[derive(Clone, Debug)]
pub(in crate::layers::sdf::collision_system) struct ShelfVolumeIndex {
    frame: LocalFrame,
    viewport: [f64; 2],
    is_3d: bool,
    prisms: Vec<ShelfPrism>,
}

impl ShelfVolumeIndex {
    /// Builds an index only when at least one active epoch group enables `symbol-fit-polygon`.
    pub(in crate::layers::sdf::collision_system) fn build(
        world: &World,
        style: &Style,
        view_state: &ViewState,
        gpu_vp: ViewProjection,
        projection: &ShaderProjectionData,
        groups: &[EpochGroup],
    ) -> Option<Self> {
        let any_fit = groups
            .iter()
            .any(|g| symbol_paint(style, g.style_layer_idx).is_some_and(SymbolPaint::fit_polygon));
        if !any_fit {
            return None;
        }
        let frame = LocalFrame::from_view(view_state, gpu_vp, projection)?;
        let viewport = [view_state.width(), view_state.height()];
        let is_3d = view_state.has_external_view()
            || view_state.camera().get_pitch().0.to_degrees() >= OBLIQUE_PITCH_DEG;
        let eye = frame
            .screen_ray(
                viewport[0] * 0.5,
                viewport[1] * 0.5,
                viewport[0],
                viewport[1],
            )
            .map(|(o, _)| o);
        let zoom = view_state.style_zoom().value();
        let mut prisms = Vec::new();
        for group in groups {
            let Some(paint) =
                symbol_paint(style, group.style_layer_idx).filter(|p| p.fit_polygon())
            else {
                continue;
            };
            for &coords in &group.coords {
                let Some(layer) = symbol_layer(world, coords, &group.style_layer_id) else {
                    continue;
                };
                collect_layer_prisms(
                    world,
                    layer,
                    group.layer_id,
                    paint,
                    zoom,
                    (&frame, view_state, projection, eye),
                    &mut prisms,
                );
            }
        }
        Some(Self {
            frame,
            viewport,
            is_3d,
            prisms,
        })
    }

    /// Returns `true` when any candidate label rectangle violates shelf containment or intrusion.
    pub(in crate::layers::sdf::collision_system) fn blocks_any(
        &self,
        layer: &SymbolLayerData,
        layer_id: StyleLayerId,
        feature: &Feature,
        paint: &SymbolPaint,
        (zoom, ground_m): (f64, f32),
        rectangles: &[Option<[f64; 4]>; 2],
    ) -> bool {
        paint.fit_polygon()
            && rectangles.iter().flatten().any(|rect| {
                !self.allows_label(layer, layer_id, feature, paint, zoom, ground_m, *rect)
            })
    }

    /// Returns `true` when `rect` satisfies own-shelf containment and cross-shelf non-intrusion.
    pub(in crate::layers::sdf::collision_system) fn allows_label(
        &self,
        layer: &SymbolLayerData,
        layer_id: StyleLayerId,
        feature: &Feature,
        paint: &SymbolPaint,
        zoom: f64,
        ground_m: f32,
        rect: [f64; 4],
    ) -> bool {
        if feature.polygon.is_none() {
            return true;
        }
        let Some((z_floor, z_ceil)) = feature_volume_bounds(paint, feature, zoom, ground_m) else {
            return true;
        };
        let shelf_id = compute_shelf_id(layer_id, feature, z_floor, z_ceil);
        let padded = [
            rect[0] - LABEL_PAD_PX,
            rect[1] - LABEL_PAD_PX,
            rect[2] + LABEL_PAD_PX,
            rect[3] + LABEL_PAD_PX,
        ];
        let mut rays = Vec::with_capacity(5);
        for [sx, sy] in sample_points(padded) {
            let Some(ray) = self
                .frame
                .screen_ray(sx, sy, self.viewport[0], self.viewport[1])
            else {
                return false;
            };
            rays.push(ray);
        }
        let Some(own_area_m2) = self.own_shelf_area_if_contained(shelf_id, &rays) else {
            return false;
        };
        let Some(anchor_enu) = self.frame.tile_point_to_enu(
            layer.coords,
            [
                f64::from(feature.text_anchor.x),
                f64::from(feature.text_anchor.y),
            ],
            f64::from(ground_m),
        ) else {
            return false;
        };
        let t_anchor = rays.first().map_or(0.0, |&(origin, dir)| {
            (anchor_enu - origin).dot(dir).max(0.0)
        });
        !self.intrudes_other_shelf(shelf_id, own_area_m2, padded, t_anchor, &rays)
    }

    fn own_shelf_area_if_contained(
        &self,
        shelf_id: u64,
        rays: &[(Vector3<f64>, Vector3<f64>)],
    ) -> Option<f64> {
        let mut own_area_m2 = 0.0_f64;
        for &(origin, dir) in rays {
            let mut hit_own = false;
            for prism in &self.prisms {
                if prism.shelf_id != shelf_id {
                    continue;
                }
                own_area_m2 = own_area_m2.max(prism.area_m2);
                if ray_hits_prism(origin, dir, &prism.rings, prism.z_floor, prism.z_ceil).is_some()
                {
                    hit_own = true;
                    break;
                }
            }
            if !hit_own {
                return None;
            }
        }
        Some(own_area_m2)
    }

    fn intrudes_other_shelf(
        &self,
        shelf_id: u64,
        own_area_m2: f64,
        padded: [f64; 4],
        t_anchor: f64,
        rays: &[(Vector3<f64>, Vector3<f64>)],
    ) -> bool {
        for prism in &self.prisms {
            if prism.shelf_id == shelf_id
                || prism.eye_inside
                || !rects_overlap(padded, prism.screen_aabb)
            {
                continue;
            }
            if self.is_3d {
                let occludes = rays.iter().any(|&(origin, dir)| {
                    ray_hits_prism(origin, dir, &prism.rings, prism.z_floor, prism.z_ceil)
                        .is_some_and(|(t_enter, _)| t_enter < t_anchor - DEPTH_BIAS_M)
                });
                if occludes {
                    return true;
                }
            } else {
                let hits = rays
                    .iter()
                    .filter(|&&(origin, dir)| {
                        ray_hits_prism(origin, dir, &prism.rings, prism.z_floor, prism.z_ceil)
                            .is_some()
                    })
                    .count();
                if (hits > 0 && hits < 5) || (hits == 5 && prism.area_m2 < own_area_m2 * 0.99) {
                    return true;
                }
            }
        }
        false
    }
}

fn symbol_paint(style: &Style, idx: Option<usize>) -> Option<&SymbolPaint> {
    style.layers.get(idx?).and_then(|l| match l.paint.as_ref() {
        Some(LayerPaint::Symbol(paint)) => Some(paint),
        _ => None,
    })
}

fn symbol_layer<'a>(
    world: &'a World,
    coords: WorldTileCoords,
    style_layer_id: &str,
) -> Option<&'a SymbolLayerData> {
    world
        .tiles
        .query::<&SymbolLayersDataComponent>(coords)?
        .layers
        .iter()
        .find(|layer| layer.style_layer_id == style_layer_id)
}

fn collect_layer_prisms(
    world: &World,
    layer: &SymbolLayerData,
    layer_id: StyleLayerId,
    paint: &SymbolPaint,
    zoom: f64,
    (frame, view, projection, eye): (
        &LocalFrame,
        &ViewState,
        &ShaderProjectionData,
        Option<Vector3<f64>>,
    ),
    out: &mut Vec<ShelfPrism>,
) {
    let has_terrain = world
        .resources
        .get::<crate::terrain::coverage::TerrainCoverageIndex>()
        .is_some();
    for feature in &layer.features {
        let Some(footprint) = &feature.polygon else {
            continue;
        };
        let terrain_m = if has_terrain {
            crate::sdf::placement::elevation_at(
                world,
                layer.coords,
                [
                    f64::from(feature.text_anchor.x),
                    f64::from(feature.text_anchor.y),
                ],
            )
        } else {
            0.0
        };
        let Some((z_floor, z_ceil)) = feature_volume_bounds(paint, feature, zoom, terrain_m) else {
            continue;
        };
        if let Some(prism) = build_prism(
            layer.coords,
            layer_id,
            feature,
            &footprint.rings,
            (z_floor, z_ceil),
            (frame, view, projection, eye),
        ) {
            out.push(prism);
        }
    }
}

fn build_prism(
    coords: WorldTileCoords,
    layer_id: StyleLayerId,
    feature: &Feature,
    src_rings: &[Vec<[f32; 2]>],
    (z_floor, z_ceil): (f64, f64),
    (frame, view, projection, eye): (
        &LocalFrame,
        &ViewState,
        &ShaderProjectionData,
        Option<Vector3<f64>>,
    ),
) -> Option<ShelfPrism> {
    let mut rings = Vec::with_capacity(src_rings.len());
    let mut screen_aabb = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for ring in src_rings {
        let mut conv = Vec::with_capacity(ring.len());
        for &[tx, ty] in ring {
            let pt = [f64::from(tx), f64::from(ty)];
            if let Some(p) = frame.tile_point_to_enu(coords, pt, z_floor) {
                conv.push([p.x, p.y]);
            }
            for z in [z_floor, z_ceil] {
                if let Some(clip) = crate::sdf::placement::project(coords, pt, z, view, projection)
                    .filter(|c| c.w > 0.0)
                {
                    let sx = (clip.x / clip.w + 1.0) * 0.5 * view.width();
                    let sy = (1.0 - clip.y / clip.w) * 0.5 * view.height();
                    screen_aabb[0] = screen_aabb[0].min(sx);
                    screen_aabb[1] = screen_aabb[1].min(sy);
                    screen_aabb[2] = screen_aabb[2].max(sx);
                    screen_aabb[3] = screen_aabb[3].max(sy);
                }
            }
        }
        if conv.len() >= 3 {
            rings.push(conv);
        }
    }
    if rings.is_empty() || !screen_aabb[0].is_finite() {
        return None;
    }
    let area_m2 = rings_signed_area_abs(&rings);
    let eye_inside =
        eye.is_some_and(|e| e.z >= z_floor && e.z <= z_ceil && point_in_rings(e.x, e.y, &rings));
    Some(ShelfPrism {
        shelf_id: compute_shelf_id(layer_id, feature, z_floor, z_ceil),
        rings,
        z_floor,
        z_ceil,
        area_m2,
        screen_aabb,
        eye_inside,
    })
}

fn feature_volume_bounds(
    paint: &SymbolPaint,
    feature: &Feature,
    zoom: f64,
    terrain_m: f32,
) -> Option<(f64, f64)> {
    let base = paint.volume_bound(
        "symbol-volume-base",
        &feature.data.properties,
        zoom,
        terrain_m,
    )?;
    let top = paint.volume_bound(
        "symbol-volume-top",
        &feature.data.properties,
        zoom,
        terrain_m,
    )?;
    (base.is_finite() && top.is_finite() && top > base).then_some((f64::from(base), f64::from(top)))
}

fn compute_shelf_id(layer_id: StyleLayerId, feature: &Feature, z_floor: f64, z_ceil: f64) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    layer_id.hash(&mut hasher);
    feature.data.id.hash(&mut hasher);
    feature.str.hash(&mut hasher);
    (z_floor.round() as i64).hash(&mut hasher);
    (z_ceil.round() as i64).hash(&mut hasher);
    hasher.finish()
}

fn sample_points(rect: [f64; 4]) -> [[f64; 2]; 5] {
    let cx = 0.5 * (rect[0] + rect[2]);
    let cy = 0.5 * (rect[1] + rect[3]);
    [
        [cx, cy],
        [rect[0], rect[1]],
        [rect[2], rect[1]],
        [rect[2], rect[3]],
        [rect[0], rect[3]],
    ]
}

fn rects_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[2] >= b[0] && a[0] <= b[2] && a[3] >= b[1] && a[1] <= b[3]
}
