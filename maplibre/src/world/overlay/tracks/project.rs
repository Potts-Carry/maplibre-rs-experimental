//! Geographic-to-screen projection, spherical limb clipping, and terrain elevation sampling.

use cgmath::{InnerSpace, Matrix4, Point2, Vector3, Vector4};

mod key;
mod polylines;

use key::physical_pixel_ratio;
pub(crate) use key::TrackViewKey;
use polylines::{clip_segment_2d, clip_segment_clip_space};

use super::{
    tessellate::{tessellate_scene, PolylineStyle, ProjectedMarker, ScreenPoint, TrackMeshes},
    AltitudeMode, HostTracks, TrackMarker,
};
use crate::{
    coords::{LatLon, WorldCoords, TILE_SIZE},
    projection::{
        body::Body,
        globe::{
            camera::GlobeCameraState, lat_lon_to_unit_sphere, ray_sphere_intersection,
            unit_sphere_to_lat_lon,
        },
    },
    render::view_state::ViewState,
    style::Style,
    tcs::world::World,
    terrain::sightline::DrawnTerrain,
    window::PhysicalSize,
};

const MAX_COARSE_STEP_RAD: f64 = 1.5_f64 * std::f64::consts::PI / 180.0;
const MAX_COARSE_SUBSTEPS: usize = 128;
const MAX_TERRAIN_SUBDIV_DEPTH: u8 = 14;
const MAX_CURVE_SUBDIV_DEPTH: u8 = 10;
const TARGET_TERRAIN_PX: f64 = 8.0;
const TARGET_CURVE_PX: f64 = 32.0;
const CULL_PADDING_PX: f32 = 384.0;
const EMIT_CLIP_PADDING_PX: f32 = 64.0;
const SCREEN_CULL_MARGIN_PX: f64 = 192.0;

pub(super) struct ProjectedGlobeSegment {
    pub(super) raw_s0: ScreenPoint,
    pub(super) raw_s1: ScreenPoint,
    pub(super) vis0: ScreenPoint,
    pub(super) vis1: ScreenPoint,
    pub(super) clipped_clip_space: bool,
}

enum ProjectionBackend<'a> {
    Globe {
        cam: Box<GlobeCameraState>,
        vp: Matrix4<f64>,
        eye: Vector3<f64>,
        target_dist: f64,
        core_radius: f64,
        scale_xy: (f64, f64),
        bounds: (f64, f64),
    },
    Flat {
        view_state: &'a ViewState,
        world_size: f64,
        scale_xy: (f64, f64),
        bounds: (f64, f64),
    },
}

struct Projector<'a> {
    world: &'a World,
    view_state: &'a ViewState,
    body: Body,
    terrain: Option<DrawnTerrain<'a>>,
    style_zoom: f64,
    backend: ProjectionBackend<'a>,
}

impl<'a> Projector<'a> {
    fn new(
        style: &Style,
        view_state: &'a ViewState,
        world: &'a World,
        surface: PhysicalSize,
    ) -> Self {
        let body = view_state.body();
        let terrain_index = world
            .resources
            .get::<crate::terrain::coverage::TerrainCoverageIndex>();
        let terrain = (style.terrain.is_some())
            .then_some(terrain_index)
            .flatten()
            .map(|index| DrawnTerrain {
                index,
                tiles: &world.tiles,
                body,
            });
        let sw = f64::from(surface.width().max(1));
        let sh = f64::from(surface.height().max(1));
        let scale_xy = (
            sw / view_state.width().max(1.0),
            sh / view_state.height().max(1.0),
        );
        let transition = style.projection.as_ref().map_or(0.0, |p| {
            p.projection_type
                .globe_transition(view_state.zoom().value())
        });
        let backend = if transition >= 0.5 {
            if let Ok(cam) = crate::render::projection::globe_camera_for_view(view_state) {
                let min_elev = terrain.map_or(0.0, |t| t.index.min_elevation().min(0.0));
                let eye = cam.camera_position();
                let target_dist = (cam.target() - eye).magnitude().max(1e-6);
                ProjectionBackend::Globe {
                    vp: cam.wgpu_view_projection(),
                    eye,
                    target_dist,
                    core_radius: body.unit_radius_at(min_elev) - 1e-5,
                    cam: Box::new(cam),
                    scale_xy,
                    bounds: (sw, sh),
                }
            } else {
                flat_backend(view_state, scale_xy, (sw, sh))
            }
        } else {
            flat_backend(view_state, scale_xy, (sw, sh))
        };
        Self {
            world,
            view_state,
            body,
            terrain,
            style_zoom: view_state.style_zoom().value(),
            backend,
        }
    }

    fn resolve_elevation(&self, loc: LatLon, alt_m: f64, mode: AltitudeMode) -> f64 {
        match mode {
            AltitudeMode::ClampToDatum => 0.0,
            AltitudeMode::AbsoluteMeters => {
                if alt_m.is_finite() {
                    alt_m
                } else {
                    0.0
                }
            }
            AltitudeMode::ClampToGround => self
                .terrain
                .and_then(|t| t.ground_at(loc).ok().flatten())
                .or_else(|| {
                    crate::terrain::elevation::ground_under(
                        self.world,
                        loc,
                        self.style_zoom,
                        self.body,
                    )
                })
                .unwrap_or(0.0),
        }
    }

    fn is_occluded(&self, world_pt: Vector3<f64>, mode: AltitudeMode) -> bool {
        let ProjectionBackend::Globe {
            eye, core_radius, ..
        } = &self.backend
        else {
            return false;
        };
        match mode {
            AltitudeMode::ClampToGround | AltitudeMode::ClampToDatum => {
                // Exact front-hemisphere horizon test on the sphere passing through `world_pt`,
                // avoiding false self-occlusion when low-zoom coarse terrain triangle chords sag
                // inward below the unit sphere (`|world_pt| < core_radius`).
                world_pt.dot(*eye - world_pt) < 0.0
            }
            AltitudeMode::AbsoluteMeters => {
                let to_pt = world_pt - *eye;
                let len_sq = to_pt.magnitude2();
                if len_sq < 1e-24 {
                    return false;
                }
                let len = len_sq.sqrt();
                let dir = to_pt / len;
                let effective_core = core_radius.min(world_pt.magnitude() - 1e-5).max(0.0);
                ray_sphere_intersection(*eye, dir, effective_core)
                    .is_some_and(|hit| hit.t_min > 0.0 && hit.t_min < len * (1.0 - 1e-6))
            }
        }
    }

    fn world_point(&self, unit: Vector3<f64>, alt_m: f64, mode: AltitudeMode) -> Vector3<f64> {
        let loc = unit_sphere_to_lat_lon(unit);
        let elev = self.resolve_elevation(loc, alt_m, mode);
        unit * self.body.unit_radius_at(elev)
    }

    fn marker_anchor_occluded_by_terrain(
        &self,
        world_pt: Vector3<f64>,
        unit: Vector3<f64>,
    ) -> bool {
        let (ProjectionBackend::Globe { eye, .. }, Some(terrain)) = (&self.backend, self.terrain)
        else {
            return false;
        };
        let to_pt = world_pt - *eye;
        let dist = to_pt.magnitude();
        if dist <= 1e-9 {
            return false;
        }
        let dir = to_pt / dist;
        let end = dist * (1.0 - f64::from(crate::overlay::DEPTH_BIAS) * 1.5);
        if end <= 0.0 {
            return false;
        }
        terrain
            .follow(*eye, dir, (0.0, end), |loc| {
                (lat_lon_to_unit_sphere(loc) - unit).magnitude2() < 1e-12
            })
            .ground
            .is_some()
    }

    fn project_clip_globe(&self, world_pt: Vector3<f64>) -> Option<Vector4<f64>> {
        let ProjectionBackend::Globe { vp, .. } = &self.backend else {
            return None;
        };
        let clip = (*vp) * world_pt.extend(1.0);
        if [clip.x, clip.y, clip.z, clip.w]
            .iter()
            .all(|v| v.is_finite())
        {
            Some(clip)
        } else {
            None
        }
    }

    fn clip_to_screen(&self, clip: Vector4<f64>, width_scale: f32) -> Option<ScreenPoint> {
        let ProjectionBackend::Globe { cam, scale_xy, .. } = &self.backend else {
            return None;
        };
        if clip.w <= 1e-7 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        if !(-1e-4..=1.0 + 1e-4).contains(&ndc.z) {
            return None;
        }
        let logical = cam.ndc_to_pixel(Point2::new(ndc.x, ndc.y));
        Some(ScreenPoint {
            pos: [
                (logical.x * scale_xy.0) as f32,
                (logical.y * scale_xy.1) as f32,
            ],
            depth: (ndc.z as f32).clamp(0.0, 1.0),
            width_scale,
        })
    }

    fn width_scale_for_world(&self, world_pt: Vector3<f64>) -> f32 {
        let ProjectionBackend::Globe {
            eye, target_dist, ..
        } = &self.backend
        else {
            return 1.0;
        };
        let dist = (world_pt - *eye).magnitude().max(1e-6);
        ((*target_dist / dist).clamp(0.68, 1.08)) as f32
    }

    #[inline]
    fn screen_rect(&self, pad: f32) -> (f32, f32, f32, f32) {
        let (w, h) = match self.backend {
            ProjectionBackend::Globe { bounds, .. } | ProjectionBackend::Flat { bounds, .. } => {
                bounds
            }
        };
        (-pad, w as f32 + pad, -pad, h as f32 + pad)
    }

    fn inside_padded_screen(&self, pt: ScreenPoint) -> bool {
        let (w, h) = match self.backend {
            ProjectionBackend::Globe { bounds, .. } | ProjectionBackend::Flat { bounds, .. } => {
                bounds
            }
        };
        let x = f64::from(pt.pos[0]);
        let y = f64::from(pt.pos[1]);
        x >= -SCREEN_CULL_MARGIN_PX
            && x <= w + SCREEN_CULL_MARGIN_PX
            && y >= -SCREEN_CULL_MARGIN_PX
            && y <= h + SCREEN_CULL_MARGIN_PX
    }

    pub(super) fn project_segment_globe(
        &self,
        p0: Vector3<f64>,
        p1: Vector3<f64>,
    ) -> Option<ProjectedGlobeSegment> {
        let ws0 = self.width_scale_for_world(p0);
        let ws1 = self.width_scale_for_world(p1);
        let c0 = self.project_clip_globe(p0)?;
        let c1 = self.project_clip_globe(p1)?;
        let clipped = clip_segment_clip_space(c0, ws0, c1, ws1)?;
        let raw_s0 = self.clip_to_screen(clipped.c0, clipped.ws0)?;
        let raw_s1 = self.clip_to_screen(clipped.c1, clipped.ws1)?;
        let (vis0, vis1) = clip_segment_2d(raw_s0, raw_s1, self.screen_rect(CULL_PADDING_PX))?;
        Some(ProjectedGlobeSegment {
            raw_s0,
            raw_s1,
            vis0,
            vis1,
            clipped_clip_space: clipped.clipped,
        })
    }

    fn project_point_flat(
        &self,
        lat: f64,
        lon: f64,
        alt_m: f64,
        mode: AltitudeMode,
        wrap_shift_world_px: f64,
    ) -> Option<ScreenPoint> {
        let ProjectionBackend::Flat {
            view_state,
            scale_xy,
            ..
        } = &self.backend
        else {
            return None;
        };
        let loc = LatLon::new(lat.clamp(-85.051_128, 85.051_128), lon);
        let elev = self.resolve_elevation(loc, alt_m, mode);
        let wc = WorldCoords::from_lat_lon(loc, self.view_state.zoom());
        let clip = view_state.view_projection().project(Vector4::new(
            wc.x + wrap_shift_world_px,
            wc.y,
            elev,
            1.0,
        ));
        if clip.w <= 1e-7
            || ![clip.x, clip.y, clip.z, clip.w]
                .iter()
                .all(|v| v.is_finite())
        {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        let px = (ndc.x * 0.5 + 0.5) * view_state.width() * scale_xy.0;
        let py = (-ndc.y * 0.5 + 0.5) * view_state.height() * scale_xy.1;
        Some(ScreenPoint {
            pos: [px as f32, py as f32],
            depth: 1.0,
            width_scale: 1.0,
        })
    }

    fn project_marker(&self, m: &TrackMarker, pixel_ratio: f32) -> Option<ProjectedMarker> {
        let [lat, lon, alt] = m.position;
        if !lat.is_finite() || !lon.is_finite() {
            return None;
        }
        let mut ridge_occluded = false;
        let screen = match self.backend {
            ProjectionBackend::Globe { .. } => {
                let unit = lat_lon_to_unit_sphere(LatLon::new(lat, lon));
                let wp = self.world_point(unit, alt, m.altitude_mode);
                if self.is_occluded(wp, m.altitude_mode) {
                    return None;
                }
                ridge_occluded = self.marker_anchor_occluded_by_terrain(wp, unit);
                if ridge_occluded && m.altitude_mode == AltitudeMode::AbsoluteMeters {
                    return None;
                }
                let clip = self.project_clip_globe(wp)?;
                self.clip_to_screen(clip, 1.0)?
            }
            ProjectionBackend::Flat { .. } => {
                self.project_point_flat(lat, lon, alt, m.altitude_mode, 0.0)?
            }
        };
        if !self.inside_padded_screen(screen) {
            return None;
        }
        let alpha_scale = if ridge_occluded {
            super::tessellate::OCCLUDED_ALPHA_FACTOR
        } else {
            1.0
        };
        let mut fill_color = m.fill_color;
        let mut stroke_color = m.stroke_color;
        fill_color[3] *= alpha_scale;
        stroke_color[3] *= alpha_scale;
        Some(ProjectedMarker {
            center: screen.pos,
            // Billboard markers span screen pixels around their ground anchor rather than lying
            // on the ground plane, so testing each edge vertex at the anchor's depth would clip
            // their lower half into foreground terrain on tilted 3D views.
            depth: 1.0,
            radius_px: m.radius_px * pixel_ratio,
            fill_color,
            stroke_color,
            stroke_width_px: m.stroke_width_px * pixel_ratio,
            outer_ring_radius_px: m.outer_ring_radius_px * pixel_ratio,
            z_order: m.z_order,
        })
    }
}

fn flat_backend<'a>(
    view_state: &'a ViewState,
    scale_xy: (f64, f64),
    bounds: (f64, f64),
) -> ProjectionBackend<'a> {
    let world_size = TILE_SIZE * 2.0_f64.powf(view_state.zoom().value());
    ProjectionBackend::Flat {
        view_state,
        world_size,
        scale_xy,
        bounds,
    }
}

/// Projects and tessellates `tracks` into [`TrackMeshes`] at physical pixel resolution.
pub(crate) fn collect_track_meshes(
    tracks: &HostTracks,
    style: &Style,
    view_state: &ViewState,
    world: &World,
    surface: PhysicalSize,
) -> TrackMeshes {
    let scene = tracks.scene();
    if scene.is_empty() {
        return TrackMeshes::default();
    }
    let ratio = physical_pixel_ratio(world, view_state, surface);
    let projector = Projector::new(style, view_state, world, surface);
    let mut strips = Vec::with_capacity(scene.polylines.len());
    for poly in &scene.polylines {
        let chains = projector.project_polyline(poly);
        if !chains.is_empty() {
            strips.push((
                PolylineStyle {
                    z_order: poly.z_order,
                    emit_occluded: poly.altitude_mode == AltitudeMode::ClampToGround,
                    core_color: poly.color,
                    casing_color: poly.casing_color,
                    core_width_px: poly.width_px * ratio,
                    casing_width_px: poly.casing_width_px * ratio,
                    dash_px: [poly.dash_px[0] * ratio, poly.dash_px[1] * ratio],
                    dash_phase_px: poly.dash_phase_px * ratio,
                },
                chains,
            ));
        }
    }
    let mut markers = Vec::with_capacity(scene.markers.len());
    for marker in &scene.markers {
        if let Some(projected) = projector.project_marker(marker, ratio) {
            markers.push(projected);
        }
    }
    tessellate_scene(&mut strips, &mut markers)
}
