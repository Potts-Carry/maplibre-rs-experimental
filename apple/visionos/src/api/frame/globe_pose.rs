//! Singularity-free `SO(3)` free-globe camera ABI (`GlobePose` pan, pinch, orbit, and render).

use cgmath::{Deg, InnerSpace, Matrix3, Point2, Quaternion, Rad, Vector3};
use maplibre::{
    coords::LatLon,
    headless::map::HeadlessMap,
    projection::globe::{
        camera::GlobeCameraState,
        interaction::{pan_camera_by_pixels, pan_surface_location},
        lat_lon_to_unit_sphere, scale, unit_sphere_to_lat_lon,
    },
    render::view_state::{GlobePose, NavigationMode, ViewState},
};

use super::*;

const MERCATOR_LAT_LIMIT: f64 = 85.051_128_779_806_59;
const INNER_DISK_HORIZON_FRAC: f64 = 0.90;

/// Singularity-free `SO(3)` free-globe camera pose shared across the C ABI.
/// Mirrors `MaplibreVisionOSGlobePose` in `maplibre_visionos.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaplibreVisionOSGlobePose {
    pub target_x: f64,
    pub target_y: f64,
    pub target_z: f64,
    pub target_elevation_meters: f64,
    pub orient_w: f64,
    pub orient_x: f64,
    pub orient_y: f64,
    pub orient_z: f64,
    pub distance_meters: f64,
    pub center_lat: f64,
    pub center_lon: f64,
    pub style_zoom: f64,
    pub pitch_deg: f64,
    pub bearing_deg: f64,
    pub equatorial_zoom: f64,
}

impl MaplibreVisionOSGlobePose {
    fn to_globe_pose(self) -> GlobePose {
        GlobePose {
            target: [self.target_x, self.target_y, self.target_z],
            target_elevation_meters: self.target_elevation_meters,
            orientation: [self.orient_w, self.orient_x, self.orient_y, self.orient_z],
            distance_meters: self.distance_meters,
        }
    }

    pub(crate) fn exact_eq(&self, other: &Self) -> bool {
        let eq = |a: f64, b: f64| super::norm_f64_bits(a) == super::norm_f64_bits(b);
        eq(self.target_x, other.target_x)
            && eq(self.target_y, other.target_y)
            && eq(self.target_z, other.target_z)
            && eq(self.target_elevation_meters, other.target_elevation_meters)
            && eq(self.orient_w, other.orient_w)
            && eq(self.orient_x, other.orient_x)
            && eq(self.orient_y, other.orient_y)
            && eq(self.orient_z, other.orient_z)
            && eq(self.distance_meters, other.distance_meters)
    }
}

pub(super) fn export_pose(view_state: &ViewState) -> Option<MaplibreVisionOSGlobePose> {
    let pose = view_state.globe_pose()?;
    let pv = view_state.pose_view()?;
    let equatorial_zoom = scale::style_zoom(pv.radius_pixels, 0.0);
    Some(MaplibreVisionOSGlobePose {
        target_x: pose.target[0],
        target_y: pose.target[1],
        target_z: pose.target[2],
        target_elevation_meters: pose.target_elevation_meters,
        orient_w: pose.orientation[0],
        orient_x: pose.orientation[1],
        orient_y: pose.orientation[2],
        orient_z: pose.orientation[3],
        distance_meters: pose.distance_meters,
        center_lat: pv.center.latitude,
        center_lon: pv.center.longitude,
        style_zoom: pv.style_zoom,
        pitch_deg: pv.pitch_degrees,
        bearing_deg: pv.bearing_degrees,
        equatorial_zoom,
    })
}

fn ensure_free_globe(map: &mut HeadlessMap) {
    map.clear_external_view();
    map.set_navigation_mode(NavigationMode::FreeGlobe).ok();
}

fn inside_inner_disk(camera: &GlobeCameraState, px: Point2<f64>) -> bool {
    let origin = camera.camera_position();
    let distance = origin.magnitude();
    if distance <= 1.0 {
        return camera.is_point_on_map_surface(px);
    }
    let up = origin / distance;
    let Some(dir) = camera.ray_direction_from_pixel(px) else {
        return false;
    };
    let forward = -dir.dot(up);
    let lateral = dir + up * forward;
    let lateral_len = lateral.magnitude();
    if lateral_len < 1e-12 {
        return forward > 0.0;
    }
    let angle = lateral_len.atan2(forward);
    let horizon_angle = (1.0 / distance).asin();
    angle < horizon_angle * INNER_DISK_HORIZON_FRAC
}

fn apply_so3_turn(map: &mut HeadlessMap, from_unit: Vector3<f64>, to_unit: Vector3<f64>) -> bool {
    let Some(pose) = map.view_state().globe_pose() else {
        return false;
    };
    let from_n = from_unit.magnitude2();
    let to_n = to_unit.magnitude2();
    if from_n < 1e-24 || to_n < 1e-24 {
        return false;
    }
    let from = from_unit / from_n.sqrt();
    let to = to_unit / to_n.sqrt();
    if (from - to).magnitude2() < 1e-24 {
        return true;
    }
    let turn = Quaternion::from_arc(from, to, None);
    let target = (turn * Vector3::from(pose.target)).normalize();
    let orient = Quaternion::new(
        pose.orientation[0],
        pose.orientation[1],
        pose.orientation[2],
        pose.orientation[3],
    );
    let next_orient = (orient * turn.conjugate()).normalize();
    let next_pose = GlobePose {
        target: target.into(),
        target_elevation_meters: pose.target_elevation_meters,
        orientation: [
            next_orient.s,
            next_orient.v.x,
            next_orient.v.y,
            next_orient.v.z,
        ],
        distance_meters: pose.distance_meters,
    };
    map.restore_globe_pose(next_pose).is_ok()
}

fn pose_from_north_locked_center(
    center: LatLon,
    pitch_deg: f64,
    roll_deg: f64,
    distance_meters: f64,
    target_elevation_meters: f64,
) -> GlobePose {
    let clamped = LatLon::new(
        center
            .latitude
            .clamp(-MERCATOR_LAT_LIMIT, MERCATOR_LAT_LIMIT),
        center.longitude,
    );
    let rot = Matrix3::from_angle_z(Deg(roll_deg))
        * Matrix3::from_angle_x(Deg(-pitch_deg))
        * Matrix3::from_angle_x(Deg(clamped.latitude))
        * Matrix3::from_angle_y(Deg(-clamped.longitude));
    let q = Quaternion::from(rot).normalize();
    GlobePose {
        target: lat_lon_to_unit_sphere(clamped).into(),
        target_elevation_meters,
        orientation: [q.s, q.v.x, q.v.y, q.v.z],
        distance_meters,
    }
}

fn try_anchor_pan_free(
    map: &mut HeadlessMap,
    anchor: LatLon,
    anchor_elev_m: f64,
    to_px: Point2<f64>,
) -> bool {
    let Ok(init_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    if !inside_inner_disk(&init_cam, to_px) || init_cam.is_location_occluded(anchor) {
        return false;
    }
    let Some(saved) = map.view_state().globe_pose() else {
        return false;
    };
    let anchor_unit = lat_lon_to_unit_sphere(anchor);
    for _ in 0..6 {
        let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
            break;
        };
        if cam.is_location_occluded(anchor) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let projected = cam.location_to_screen(anchor, anchor_elev_m);
        if (projected.x - to_px.x).hypot(projected.y - to_px.y) < 0.05 {
            break;
        }
        let Some(under) = cam
            .screen_point_to_location_at(to_px, anchor_elev_m)
            .or_else(|| cam.screen_point_to_location(to_px))
        else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
    }
    let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        map.restore_globe_pose(saved).ok();
        return false;
    };
    let end_px = end_cam.location_to_screen(anchor, anchor_elev_m);
    if end_cam.is_location_occluded(anchor) || (end_px.x - to_px.x).hypot(end_px.y - to_px.y) > 4.0
    {
        map.restore_globe_pose(saved).ok();
        return false;
    }
    true
}

fn try_anchor_pan_north_locked(
    map: &mut HeadlessMap,
    anchor: LatLon,
    anchor_elev_m: f64,
    to_px: Point2<f64>,
    (saved_dist, saved_elev, saved_pitch, saved_roll): (f64, f64, f64, f64),
) -> bool {
    let Ok(init_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        return false;
    };
    let Some(init_pv) = map.view_state().pose_view() else {
        return false;
    };
    if init_pv.center.latitude.abs() >= 72.0
        || !inside_inner_disk(&init_cam, to_px)
        || init_cam.is_location_occluded(anchor)
    {
        return false;
    }
    let Some(saved) = map.view_state().globe_pose() else {
        return false;
    };
    let anchor_unit = lat_lon_to_unit_sphere(anchor);
    for _ in 0..6 {
        let Ok(cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
            break;
        };
        if cam.is_location_occluded(anchor) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let projected = cam.location_to_screen(anchor, anchor_elev_m);
        if (projected.x - to_px.x).hypot(projected.y - to_px.y) < 0.05 {
            break;
        }
        let Some(under) = cam
            .screen_point_to_location_at(to_px, anchor_elev_m)
            .or_else(|| cam.screen_point_to_location(to_px))
        else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let Some(next_pv) = map.view_state().pose_view() else {
            map.restore_globe_pose(saved).ok();
            return false;
        };
        let bearing_jump = next_pv.bearing_degrees.rem_euclid(360.0);
        if next_pv.center.latitude.abs() >= 72.0 || (90.0..=270.0).contains(&bearing_jump) {
            map.restore_globe_pose(saved).ok();
            return false;
        }
        let aligned = pose_from_north_locked_center(
            next_pv.center,
            saved_pitch,
            saved_roll,
            saved_dist,
            saved_elev,
        );
        if map.restore_globe_pose(aligned).is_err() {
            map.restore_globe_pose(saved).ok();
            return false;
        }
    }
    let Ok(end_cam) = maplibre::render::projection::globe_camera_for_view(map.view_state()) else {
        map.restore_globe_pose(saved).ok();
        return false;
    };
    let end_px = end_cam.location_to_screen(anchor, anchor_elev_m);
    if end_cam.is_location_occluded(anchor) || (end_px.x - to_px.x).hypot(end_px.y - to_px.y) > 4.0
    {
        map.restore_globe_pose(saved).ok();
        return false;
    }
    true
}

/// `anchor` is the ground point held under the finger and its elevation in metres, when the
/// drag started on one.
pub(super) fn pan_globe_impl(
    map: &mut HeadlessMap,
    anchor: Option<(LatLon, f64)>,
    from_px: Point2<f64>,
    to_px: Point2<f64>,
    north_locked: bool,
    started_on_globe: bool,
) -> Option<(MaplibreVisionOSGlobePose, bool)> {
    ensure_free_globe(map);
    if !north_locked {
        if let Some((anchor, anchor_elev_m)) = anchor
            && try_anchor_pan_free(map, anchor, anchor_elev_m, to_px)
        {
            return export_pose(map.view_state()).map(|p| (p, true));
        }
        let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
        let ok = if started_on_globe {
            let (Some(grabbed), Some(under)) = (
                pan_surface_location(&cam, from_px),
                pan_surface_location(&cam, to_px),
            ) else {
                return None;
            };
            apply_so3_turn(
                map,
                lat_lon_to_unit_sphere(under),
                lat_lon_to_unit_sphere(grabbed),
            )
        } else {
            let center_px =
                cam.location_to_screen(cam.center(), map.view_state().center_elevation());
            let target_px = center_px + (to_px - from_px);
            let (Some(grabbed), Some(under)) = (
                pan_surface_location(&cam, center_px),
                pan_surface_location(&cam, target_px),
            ) else {
                return None;
            };
            apply_so3_turn(
                map,
                lat_lon_to_unit_sphere(under),
                lat_lon_to_unit_sphere(grabbed),
            )
        };
        return ok
            .then(|| export_pose(map.view_state()).map(|p| (p, false)))
            .flatten();
    }

    let saved_pose = map.view_state().globe_pose()?;
    let saved_pv = map.view_state().pose_view()?;
    let locked_params = (
        saved_pose.distance_meters,
        saved_pose.target_elevation_meters,
        saved_pv.pitch_degrees,
        saved_pv.roll_degrees,
    );
    if let Some((anchor, anchor_elev_m)) = anchor
        && try_anchor_pan_north_locked(map, anchor, anchor_elev_m, to_px, locked_params)
    {
        return export_pose(map.view_state()).map(|p| (p, true));
    }
    let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;
    let center_px = cam.location_to_screen(cam.center(), map.view_state().center_elevation());
    let update = pan_camera_by_pixels(&cam, to_px, center_px, to_px - from_px)?;
    let next = pose_from_north_locked_center(
        update.center,
        saved_pv.pitch_degrees,
        saved_pv.roll_degrees,
        saved_pose.distance_meters,
        saved_pose.target_elevation_meters,
    );
    map.restore_globe_pose(next).ok()?;
    export_pose(map.view_state()).map(|p| (p, false))
}

pub(super) fn zoom_globe_impl(
    map: &mut HeadlessMap,
    pixel: Point2<f64>,
    scale_factor: f64,
    (min_eq_zoom, max_eq_zoom): (f64, f64),
    max_pitch_deg: f64,
    north_locked: bool,
) -> Option<MaplibreVisionOSGlobePose> {
    ensure_free_globe(map);
    let pose = map.view_state().globe_pose()?;
    let pv = map.view_state().pose_view()?;
    let cam = maplibre::render::projection::globe_camera_for_view(map.view_state()).ok()?;

    let anchor_elev = map.view_state().center_elevation();
    let origin = cam.camera_position();
    let dist_radii = origin.magnitude();
    let can_anchor = if dist_radii > 1.0 {
        let up = origin / dist_radii;
        cam.ray_direction_from_pixel(pixel).is_some_and(|dir| {
            let forward = -dir.dot(up);
            let lateral = (dir + up * forward).magnitude();
            lateral.atan2(forward) < (1.0 / dist_radii).asin() * 0.95
        })
    } else {
        true
    };
    let anchor = can_anchor
        .then(|| {
            cam.screen_point_to_location_at(pixel, anchor_elev)
                .or_else(|| cam.screen_point_to_location(pixel))
        })
        .flatten();

    let vs = map.view_state();
    let camera_to_center = vs.height() * 0.5 / (vs.field_of_view().0 * 0.5).tan();
    let body_r = vs.body().radius_meters;
    let min_dist = camera_to_center / scale::radius_pixels(max_eq_zoom, 0.0) * body_r;
    let max_dist = camera_to_center / scale::radius_pixels(min_eq_zoom, 0.0) * body_r;
    let (lo_dist, hi_dist) = (min_dist.min(max_dist), min_dist.max(max_dist));
    let next_dist = (pose.distance_meters / scale_factor.max(1e-4)).clamp(lo_dist, hi_dist);

    let mut scaled_pose = GlobePose {
        distance_meters: next_dist,
        ..pose
    };
    if north_locked {
        let clamped_pitch = pv.pitch_degrees.min(max_pitch_deg.clamp(0.0, 89.0));
        scaled_pose = pose_from_north_locked_center(
            pv.center,
            clamped_pitch,
            pv.roll_degrees,
            next_dist,
            pose.target_elevation_meters,
        );
    }
    if map.restore_globe_pose(scaled_pose).is_err() {
        return export_pose(map.view_state());
    }
    if !north_locked && pv.pitch_degrees > max_pitch_deg.clamp(0.0, 89.0) {
        let dp = max_pitch_deg.clamp(0.0, 89.0) - pv.pitch_degrees;
        map.orbit_globe_pose(scaled_pose, Rad(0.0), Rad(dp.to_radians()))
            .ok();
    }

    if let Some(anchor_loc) = anchor {
        let should_pin = !north_locked || pv.center.latitude.abs() < 84.5;
        if should_pin {
            let anchor_unit = lat_lon_to_unit_sphere(anchor_loc);
            let before_pin = map.view_state().globe_pose();
            let post_pv = map.view_state().pose_view();
            for _ in 0..6 {
                let Ok(cur_cam) =
                    maplibre::render::projection::globe_camera_for_view(map.view_state())
                else {
                    break;
                };
                let proj = cur_cam.location_to_screen(anchor_loc, anchor_elev);
                if (proj.x - pixel.x).hypot(proj.y - pixel.y) < 0.05 {
                    break;
                }
                let Some(under) = cur_cam
                    .screen_point_to_location_at(pixel, anchor_elev)
                    .or_else(|| cur_cam.screen_point_to_location(pixel))
                else {
                    break;
                };
                if !apply_so3_turn(map, lat_lon_to_unit_sphere(under), anchor_unit) {
                    break;
                }
                if north_locked
                    && let (Some(npv), Some(opv)) = (map.view_state().pose_view(), post_pv)
                    && let Some(cur_p) = map.view_state().globe_pose()
                {
                    let cur_p = pose_from_north_locked_center(
                        npv.center,
                        opv.pitch_degrees,
                        opv.roll_degrees,
                        next_dist,
                        cur_p.target_elevation_meters,
                    );
                    map.restore_globe_pose(cur_p).ok();
                }
            }
            if let Ok(end_cam) =
                maplibre::render::projection::globe_camera_for_view(map.view_state())
                && end_cam.is_location_occluded(anchor_loc)
                && let Some(prev) = before_pin
            {
                map.restore_globe_pose(prev).ok();
            }
        }
    }
    let _ = unit_sphere_to_lat_lon;
    export_pose(map.view_state())
}

pub(super) fn orbit_globe_impl(
    map: &mut HeadlessMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
) -> Option<MaplibreVisionOSGlobePose> {
    ensure_free_globe(map);
    let pose = map.view_state().globe_pose()?;
    let pv = map.view_state().pose_view()?;
    let max_pitch = max_pitch_deg.clamp(0.0, 89.0);
    let target_pitch = (pv.pitch_degrees + delta_pitch_deg).clamp(0.0, max_pitch);
    let actual_dp = target_pitch - pv.pitch_degrees;
    map.orbit_globe_pose(
        pose,
        Rad(delta_bearing_deg.to_radians()),
        Rad(actual_dp.to_radians()),
    )
    .ok()?;
    export_pose(map.view_state())
}

/// Exports the map's current free-globe `SO(3)` pose into `out_pose`.
///
/// # Safety
///
/// `map` and `out_pose` must be valid aligned pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_get_globe_pose(
    map: *const MaplibreVisionOSMap,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_ref() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    let Some(exported) = export_pose(handle.map.view_state()) else {
        return false;
    };
    *out = exported;
    true
}

/// Draws one frame directly from a singularity-free `SO(3)` `pose` and returns the map's
/// offscreen `id<MTLTexture>`, owned by the map and valid until the next draw call.
///
/// # Safety
///
/// `map` and `pose` must be valid aligned pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_render_globe_pose(
    map: *mut MaplibreVisionOSMap,
    pose: *const MaplibreVisionOSGlobePose,
    timestamp_seconds: f64,
) -> *const c_void {
    let (Some(handle), Some(in_pose)) = (unsafe { map.as_mut() }, unsafe { pose.as_ref() }) else {
        return ptr::null();
    };
    handle.sync_opaque_environment_if_changed();
    if handle
        .last_globe_pose
        .as_ref()
        .is_none_or(|prev| !prev.exact_eq(in_pose))
    {
        handle.map.clear_external_view();
        handle
            .map
            .set_navigation_mode(NavigationMode::FreeGlobe)
            .ok();
        if let Err(error) = handle.map.restore_globe_pose(in_pose.to_globe_pose()) {
            tracing::error!(%error, "restore_globe_pose failed");
            return ptr::null();
        }
        handle.last_globe_pose = Some(*in_pose);
        handle.last_orbit_camera = None;
    }
    let frame_timestamp = Duration::from_secs_f64(timestamp_seconds.max(0.0));
    handle.record_frame_clock(frame_timestamp);
    handle.map.frame_input_mut().timestamp = frame_timestamp;
    {
        let _runtime = handle.runtime.enter();
        if let Err(error) = handle.map.run_frame() {
            tracing::error!(%error, "globe_pose frame failed");
            return ptr::null();
        }
    }
    handle.frames = handle.frames.wrapping_add(1);
    if let Err(error) = handle.map.device().poll(wgpu::PollType::Poll) {
        tracing::error!(%error, "GPU polling failed");
        return ptr::null();
    }
    let Some(texture) = handle.map.head_texture() else {
        return ptr::null();
    };
    unsafe { texture.as_hal::<wgpu::hal::api::Metal>() }.map_or(ptr::null(), |texture| {
        ptr::from_ref(texture.raw_handle()).cast()
    })
}

/// Incremental `SO(3)` globe pan with optional ground-anchor lock and `C^1`-continuous limb/space
/// trackball fallback.
///
/// # Safety
///
/// `map`, `out_pose`, and `out_anchor_held` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_pan_globe(
    map: *mut MaplibreVisionOSMap,
    has_anchor: bool,
    anchor_lat: f64,
    anchor_lon: f64,
    anchor_elev_m: f64,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
    north_locked: bool,
    started_on_globe: bool,
    out_pose: *mut MaplibreVisionOSGlobePose,
    out_anchor_held: *mut bool,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some((pose, anchor_held)) = pan_globe_impl(
        &mut handle.map,
        has_anchor.then_some((LatLon::new(anchor_lat, anchor_lon), anchor_elev_m)),
        Point2::new(from_x, from_y),
        Point2::new(to_x, to_y),
        north_locked,
        started_on_globe,
    ) else {
        return false;
    };
    *out = pose;
    if let Some(held) = unsafe { out_anchor_held.as_mut() } {
        *held = anchor_held;
    }
    true
}

/// Incremental physical-distance pinch zoom anchored around `(pixel_x, pixel_y)`.
///
/// # Safety
///
/// `map` and `out_pose` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_zoom_globe(
    map: *mut MaplibreVisionOSMap,
    pixel_x: f64,
    pixel_y: f64,
    scale_factor: f64,
    min_eq_zoom: f64,
    max_eq_zoom: f64,
    max_pitch_deg: f64,
    north_locked: bool,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = zoom_globe_impl(
        &mut handle.map,
        Point2::new(pixel_x, pixel_y),
        scale_factor,
        (min_eq_zoom, max_eq_zoom),
        max_pitch_deg,
        north_locked,
    ) else {
        return false;
    };
    *out = pose;
    true
}

/// Incremental bearing/pitch orbit around the live `SO(3)` target without pole singularity.
///
/// # Safety
///
/// `map` and `out_pose` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_orbit_globe(
    map: *mut MaplibreVisionOSMap,
    delta_bearing_deg: f64,
    delta_pitch_deg: f64,
    max_pitch_deg: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = orbit_globe_impl(
        &mut handle.map,
        delta_bearing_deg,
        delta_pitch_deg,
        max_pitch_deg,
    ) else {
        return false;
    };
    *out = pose;
    true
}

pub(super) fn shortest_signed_angle_deg(from: f64, to: f64) -> f64 {
    let diff = (to - from) % 360.0;
    ((diff + 540.0) % 360.0) - 180.0
}

pub(super) fn snap_globe_toward_impl(
    map: &mut HeadlessMap,
    target_bearing_deg: Option<f64>,
    target_pitch_deg: Option<f64>,
    step_fraction: f64,
    max_pitch_deg: f64,
) -> Option<MaplibreVisionOSGlobePose> {
    if !step_fraction.is_finite() || !max_pitch_deg.is_finite() {
        return None;
    }
    ensure_free_globe(map);
    let alpha = step_fraction.clamp(0.0, 1.0);
    let pv = map.view_state().pose_view()?;
    let delta_bearing = match target_bearing_deg {
        Some(target) if target.is_finite() => {
            shortest_signed_angle_deg(pv.bearing_degrees, target) * alpha
        }
        _ => 0.0,
    };
    let delta_pitch = match target_pitch_deg {
        Some(target) if target.is_finite() => {
            let clamped = target.clamp(0.0, max_pitch_deg.max(0.0));
            (clamped - pv.pitch_degrees) * alpha
        }
        _ => 0.0,
    };
    orbit_globe_impl(map, delta_bearing, delta_pitch, max_pitch_deg)
}

/// Smoothly steps the live `SO(3)` free-globe camera toward `target_bearing_deg` (shortest signed arc)
/// and/or `target_pitch_deg` by `step_fraction` (`0.0..=1.0`), preserving `GlobePose` continuity.
///
/// # Safety
///
/// `map` and `out_pose` must be valid writable pointers or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_snap_globe_toward(
    map: *mut MaplibreVisionOSMap,
    has_bearing: bool,
    target_bearing_deg: f64,
    has_pitch: bool,
    target_pitch_deg: f64,
    step_fraction: f64,
    max_pitch_deg: f64,
    out_pose: *mut MaplibreVisionOSGlobePose,
) -> bool {
    let (Some(handle), Some(out)) = (unsafe { map.as_mut() }, unsafe { out_pose.as_mut() }) else {
        return false;
    };
    handle.invalidate_camera_cache();
    let Some(pose) = snap_globe_toward_impl(
        &mut handle.map,
        has_bearing.then_some(target_bearing_deg),
        has_pitch.then_some(target_pitch_deg),
        step_fraction,
        max_pitch_deg,
    ) else {
        return false;
    };
    *out = pose;
    true
}

#[cfg(test)]
mod tests;
