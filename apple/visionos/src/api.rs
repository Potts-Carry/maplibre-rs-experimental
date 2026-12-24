//! C map lifecycle and host-facing data structures.
mod chartpack;
mod diagnostics;
mod frame;
mod geojson_async;
mod metal_texture;
mod style_props;
mod terrain;
use std::{
    ffi::{c_char, c_void, CStr},
    ptr,
    time::Duration,
};

use cgmath::{Deg, Matrix4};
pub use chartpack::{
    maplibre_visionos_add_chartpack_layer, maplibre_visionos_chartpack_pending,
    maplibre_visionos_set_chartpack_opacity,
};
use diagnostics::init_logging;
pub use frame::{
    maplibre_visionos_drag_orbit, maplibre_visionos_effective_zoom,
    maplibre_visionos_get_globe_pose, maplibre_visionos_move_anchor_to_screen,
    maplibre_visionos_orbit_globe, maplibre_visionos_pan_globe, maplibre_visionos_render_frame,
    maplibre_visionos_render_globe_pose, maplibre_visionos_render_orbit,
    maplibre_visionos_screen_to_ground, maplibre_visionos_snap_globe_toward,
    maplibre_visionos_zoom_globe, MaplibreVisionOSGlobePose, MAPLIBRE_VISIONOS_SYMBOL_UP_GROUND,
    MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD,
};
pub use geojson_async::{
    maplibre_visionos_apply_prepared_geojson, maplibre_visionos_free_geojson_snapshot,
    maplibre_visionos_free_prepared_geojson, maplibre_visionos_prepare_geojson,
    maplibre_visionos_snapshot_geojson_source, MaplibreGeoJsonSnapshot, MaplibrePreparedGeoJson,
};
use maplibre::{
    coords::LatLon,
    headless::{create_headless_renderer_with_settings, map::HeadlessMap},
    io::tile_json::resolve_tile_json_sources,
    plugin::Plugin,
    render::{
        camera::EyeFrustum,
        settings::{BufferPoolSizes, RendererSettings},
        xr::{EyeTarget, XrEye, XrFrame},
    },
    style::Style,
    RenderPlugin,
};
pub use style_props::{
    maplibre_visionos_set_global_state_number, maplibre_visionos_set_layout_property,
    maplibre_visionos_set_paint_property,
};
pub use terrain::{maplibre_visionos_set_pole_elevations, maplibre_visionos_terrain_elevation};

/// The format the map renders in: the linear twin of the compositor's `bgra8Unorm_srgb`, so
/// a frame can be drawn straight into a linear view of the drawable, or copied into it.
const SURFACE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// A live map rendering into an offscreen texture.
pub struct MaplibreVisionOSMap {
    pub(crate) runtime: tokio::runtime::Runtime,
    pub(crate) map: HeadlessMap,
    width: u32,
    height: u32,
    frames: u64,
    pub(crate) opaque_environment: bool,
    pub(crate) last_opaque_environment: Option<bool>,
    pub(crate) last_orbit_camera: Option<frame::OrbitCameraKey>,
    pub(crate) last_globe_pose: Option<MaplibreVisionOSGlobePose>,
    pub(crate) last_sky_state: Option<crate::celestial::SkyStateCache>,
    pub(crate) last_frame_clock: Option<(std::time::Instant, Duration)>,
    /// Opacity and load-progress controls of chart-pack layers, by layer id.
    pub(crate) chart_layers: std::collections::HashMap<String, chartpack::Controls>,
}

impl MaplibreVisionOSMap {
    #[inline]
    pub(crate) fn record_frame_clock(&mut self, ts: Duration) {
        self.last_frame_clock = Some((std::time::Instant::now(), ts));
    }

    #[inline]
    pub(crate) fn current_clock(&self) -> Option<Duration> {
        self.last_frame_clock
            .map(|(inst, ts)| ts.saturating_add(inst.elapsed()))
    }
}

/// Where the map's scene stands in the host's world. Mirrors `MaplibreVisionOSPlacement` in
/// the header.
#[repr(C)]
pub struct MaplibreVisionOSPlacement {
    /// Latitude of the scene origin in degrees.
    pub anchor_latitude: f64,
    /// Longitude of the scene origin in degrees.
    pub anchor_longitude: f64,
    /// Altitude of the scene origin in metres above sea level.
    pub anchor_altitude_meters: f64,
    /// Column-major 4x4 matrix from the scene, metres east, north and up from the anchor, to
    /// the host's world; a rotation, a translation and one uniform scale.
    pub world_from_scene: *const f32,
    /// What the words and upright icons stand up to: one of the
    /// `MAPLIBRE_VISIONOS_SYMBOL_UP_*` values. There is no default, zero is refused.
    pub symbol_up: i32,
    /// Direction in the host's world for `MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD`; not read
    /// otherwise.
    pub symbol_up_direction: [f32; 3],
}

/// One eye of a frame. Mirrors `MaplibreVisionOSEye` in the header.
#[repr(C)]
pub struct MaplibreVisionOSEye {
    /// Column-major 4x4 matrix from eye space, x right, y up, looking along negative z, to
    /// the host's world.
    pub world_from_eye: *const f32,
    /// Tangents of the frustum's left, right, top and bottom half angles.
    pub tangents: *const f32,
    /// Near plane in the host's metres.
    pub near: f32,
    /// Far plane in the host's metres; a value that is not finite or not beyond the near
    /// plane is replaced by one far enough for the whole globe.
    pub far: f32,
    /// `id<MTLTexture>` of a `bgra8Unorm` or `bgra8Unorm_srgb` texture with the
    /// `pixelFormatView` usage the eye is drawn into, or null to draw into the map's own
    /// texture.
    pub color_texture: *const c_void,
    /// `id<MTLTexture>` of a `Depth32Float` texture the eye's depth is written to, or null.
    pub depth_texture: *const c_void,
}

/// Reads a C string argument; `None` for a null pointer or invalid UTF-8.
pub(crate) unsafe fn c_str<'a>(pointer: *const c_char) -> Option<&'a str> {
    if pointer.is_null() {
        return None;
    }
    // SAFETY: the caller passes a NUL-terminated string that outlives the call.
    unsafe { CStr::from_ptr(pointer) }.to_str().ok()
}

/// Tells the map how many bytes the process may still take before the system would kill
/// it, as `os_proc_available_memory` reports; below a reserve the map takes nothing new
/// on. Zero means the host cannot tell.
///
/// # Safety
///
/// `map` must be a map created by this library, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_available_memory(
    map: *mut MaplibreVisionOSMap,
    available_bytes: u64,
) {
    if map.is_null() {
        return;
    }
    // SAFETY: the caller upholds the map contract documented above.
    let map = unsafe { &mut *map };
    map.map
        .set_available_memory((available_bytes > 0).then_some(available_bytes));
}

/// Whether the map still needs another render frame (camera moved, dirty state, tiles or
/// terrain drapes loading, provided images pending, or any GPU chart-pack layer decoding).
///
/// # Safety
///
/// `map` must be a live map created by this library, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_needs_redraw(map: *const MaplibreVisionOSMap) -> bool {
    if map.is_null() {
        return false;
    }
    // SAFETY: the caller upholds the map contract documented above.
    let map = unsafe { &*map };
    map.map.needs_redraw_at(map.current_clock())
        || map.map.has_scheduled_retries()
        || map.map.pending_drapes() > 0
        || map.chart_layers.values().any(|c| c.pending() > 0)
}

/// Whether the map has immediately actionable work ready to render (dirty/animating state, moved
/// camera, due retry deadline, backpressure-ready deferred request, arrived worker tile results,
/// or decoded chart-pack tiles waiting for upload), excluding idle network/disk waits.
///
/// # Safety
///
/// `map` must be a live map created by this library, or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_has_ready_work(map: *const MaplibreVisionOSMap) -> bool {
    if map.is_null() {
        return false;
    }
    // SAFETY: the caller upholds the map contract documented above.
    let map = unsafe { &*map };
    map.map.has_ready_work_at(map.current_clock())
        || map.chart_layers.values().any(|c| c.has_ready_work())
}

/// Writes a line of the host's into the renderer's log, so a host's frame and memory
/// figures sit next to the renderer's own in the file a device keeps.
///
/// # Safety
///
/// `message` must be a NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_note(message: *const c_char) {
    // SAFETY: the caller upholds the string contract documented above.
    if let Some(message) = unsafe { c_str(message) } {
        tracing::info!(target: "host", "{message}");
    }
}

/// Version of the renderer library, as a static C string.
#[unsafe(no_mangle)]
pub extern "C" fn maplibre_visionos_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

/// Creates a map of `width` by `height` pixels from a style JSON, with an optional tile cache
/// directory. Returns null when the style or the renderer cannot be set up.
///
/// # Safety
///
/// `style_json` must be a NUL-terminated string; `cache_dir` may be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_create(
    style_json: *const c_char,
    width: u32,
    height: u32,
    cache_dir: *const c_char,
) -> *mut MaplibreVisionOSMap {
    // SAFETY: the caller upholds the string contract documented above.
    let (style_json, cache_dir) = unsafe { (c_str(style_json), c_str(cache_dir)) };
    init_logging(cache_dir);
    tracing::info!(width, height, cache_dir = ?cache_dir, "creating the map");
    let Some(style_json) = style_json else {
        tracing::error!("maplibre_visionos_create needs a style");
        return ptr::null_mut();
    };
    match create(style_json, width, height, cache_dir.map(str::to_string)) {
        Ok(map) => Box::into_raw(Box::new(map)),
        Err(error) => {
            tracing::error!(%error, "cannot create the map");
            ptr::null_mut()
        }
    }
}

fn create(
    style_json: &str,
    width: u32,
    height: u32,
    cache_dir: Option<String>,
) -> Result<MaplibreVisionOSMap, String> {
    let mut style: Style =
        serde_json::from_str(style_json).map_err(|error| format!("style: {error}"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("map-tile-worker")
        .enable_all()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;
    let settings = renderer_settings();
    let (kernel, renderer) = runtime
        .block_on(create_headless_renderer_with_settings(
            width, height, cache_dir, settings,
        ))
        .map_err(|error| {
            // The outer message names only the step; the causes say why a device failed.
            let mut chain = format!("renderer: {error}");
            let mut cause = std::error::Error::source(&error);
            while let Some(source) = cause {
                chain.push_str(": ");
                chain.push_str(&source.to_string());
                cause = source.source();
            }
            chain
        })?;
    runtime.block_on(resolve_tile_json_sources(
        &mut style,
        kernel.source_client(),
    ));
    let has_terrain = style.terrain.is_some();
    let mut plugins: Vec<Box<dyn Plugin<_>>> = vec![
        Box::new(diagnostics::HeapPlugin),
        Box::new(RenderPlugin),
        Box::new(maplibre::starfield::StarfieldPlugin),
        Box::new(maplibre::background::BackgroundPlugin),
        Box::new(maplibre::vector::VectorPlugin::<
            maplibre::vector::DefaultVectorTransferables,
        >::default()),
        Box::new(maplibre::sdf::SdfPlugin::<
            maplibre::vector::DefaultVectorTransferables,
        >::default()),
        Box::new(maplibre::raster::RasterPlugin::<
            maplibre::raster::DefaultRasterTransferables,
        >::default()),
        Box::new(maplibre::hillshade::HillshadePlugin),
        Box::new(maplibre::heatmap::HeatmapPlugin),
    ];
    if has_terrain {
        plugins.push(Box::new(maplibre::map::TerrainPlugin::<
            maplibre::terrain::DefaultDemTransferables,
        >::default()));
    }
    plugins.push(Box::new(maplibre::overlay::OverlayPlugin));
    let symbol_visibility = crate::symbols::visibility(&style);
    let map = {
        let _runtime = runtime.enter();
        let mut map = HeadlessMap::new(style, renderer, kernel, plugins)
            .map_err(|error| format!("map: {error:?}"))?;
        map.set_max_pitch(Deg(89.0));
        map.set_symbol_visibility(symbol_visibility);
        map.set_drape_budget(maplibre::terrain::DrapeBudget {
            per_frame: 2,
            per_eye_frame: 2,
            moving_time: std::time::Duration::from_millis(1),
        });
        map
    };
    tracing::info!(width, height, has_terrain, "map created");
    Ok(MaplibreVisionOSMap {
        runtime,
        map,
        width,
        height,
        frames: 0,
        opaque_environment: false,
        last_opaque_environment: None,
        last_orbit_camera: None,
        last_globe_pose: None,
        last_sky_state: None,
        last_frame_clock: None,
        chart_layers: std::collections::HashMap::new(),
    })
}

/// The Metal command queue (`id<MTLCommandQueue>`) the map submits its draws on, owned by the
/// map and valid while it lives. Work a host commits on it runs after the map's draws, so a
/// copy out of the map's texture needs no wait on the CPU.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_command_queue(
    map: *const MaplibreVisionOSMap,
) -> *const c_void {
    // SAFETY: the caller upholds the handle contract documented above.
    let Some(handle) = (unsafe { map.as_ref() }) else {
        return ptr::null();
    };
    // SAFETY: the map owns the queue, keeping the borrowed Metal object alive.
    unsafe { handle.map.queue().inner().as_hal::<wgpu::hal::api::Metal>() }
        .map_or(ptr::null(), |queue| ptr::from_ref(queue.as_raw()).cast())
}

/// Far clip distance as a multiple of the near one when the compositor gives none: a tenth
/// of a metre near puts the far plane a million kilometres out, where the gap between the
/// flat map's edge and the horizon is a hundredth of a pixel from any height a viewer stands.
const FAR_OVER_NEAR: f64 = 1.0e10;

/// Width in pixels of the texture the map renders into.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_width(map: *const MaplibreVisionOSMap) -> u32 {
    // SAFETY: the caller upholds the handle contract documented above.
    unsafe { map.as_ref() }.map_or(0, |map| map.width)
}

/// Height in pixels of the texture the map renders into.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_height(map: *const MaplibreVisionOSMap) -> u32 {
    // SAFETY: the caller upholds the handle contract documented above.
    unsafe { map.as_ref() }.map_or(0, |map| map.height)
}

/// Resizes the offscreen render attachments and logical viewport in-place without discarding
/// loaded tiles, GPU buffer pools, sprites, chart packs, or the Tokio runtime.
///
/// Returns `false` when `map` is null, either dimension is zero, or `pixel_ratio` is not finite
/// and positive.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_resize(
    map: *mut MaplibreVisionOSMap,
    width: u32,
    height: u32,
    pixel_ratio: f32,
) -> bool {
    // SAFETY: the caller upholds the handle contract documented above.
    let Some(handle) = (unsafe { map.as_mut() }) else {
        return false;
    };
    let Some(size) = maplibre::window::PhysicalSize::new(width, height) else {
        return false;
    };
    let ratio = f64::from(pixel_ratio);
    if !ratio.is_finite() || ratio <= 0.0 {
        return false;
    }
    let _runtime = handle.runtime.enter();
    handle.map.set_pixel_ratio(ratio.max(0.25));
    handle.map.resize(size);
    handle.width = width;
    handle.height = height;
    handle.invalidate_camera_cache();
    true
}

/// Replaces the inline GeoJSON document of a named GeoJSON source in-place without recreating
/// the map or flushing loaded raster/vector/DEM tiles.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed; `source_name`
/// and `geojson_json` must be valid NUL-terminated UTF-8 strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_geojson_source(
    map: *mut MaplibreVisionOSMap,
    source_name: *const c_char,
    geojson_json: *const c_char,
) -> bool {
    let (Some(handle), Some(source_name), Some(geojson_json)) = (
        unsafe { map.as_mut() },
        unsafe { c_str(source_name) },
        unsafe { c_str(geojson_json) },
    ) else {
        return false;
    };
    let Ok(document) = serde_json::from_str::<serde_json::Value>(geojson_json) else {
        tracing::warn!(source = %source_name, "invalid GeoJSON payload in set_geojson_source");
        return false;
    };
    let _runtime = handle.runtime.enter();
    match handle.map.set_geojson_source(source_name, document) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(source = %source_name, %error, "cannot update GeoJSON source");
            false
        }
    }
}

/// Updates a named `image` source URL and optional four-corner coordinates (`[NW, NE, SE, SW]` as
/// 8 `f64` values `[nw_lon, nw_lat, ne_lon, ne_lat, se_lon, se_lat, sw_lon, sw_lat]`) in-place.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed; `source_name`
/// and `url` must be valid NUL-terminated UTF-8 strings; `corners_lon_lat` must either be NULL
/// or point to 8 contiguous `f64` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_image_source(
    map: *mut MaplibreVisionOSMap,
    source_name: *const c_char,
    url: *const c_char,
    corners_lon_lat: *const f64,
) -> bool {
    let (Some(handle), Some(source_name), Some(url)) = (
        unsafe { map.as_mut() },
        unsafe { c_str(source_name) },
        unsafe { c_str(url) },
    ) else {
        return false;
    };
    let coords = if corners_lon_lat.is_null() {
        None
    } else {
        // SAFETY: caller guarantees `corners_lon_lat` points to 8 contiguous `f64` values.
        let raw = unsafe { std::slice::from_raw_parts(corners_lon_lat, 8) };
        if raw.iter().any(|v| !v.is_finite()) {
            return false;
        }
        Some([
            [raw[0], raw[1]],
            [raw[2], raw[3]],
            [raw[4], raw[5]],
            [raw[6], raw[7]],
        ])
    };
    let _runtime = handle.runtime.enter();
    match handle
        .map
        .mutate_style(|style| style.update_image_source(source_name, url.to_owned(), coords))
    {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(source = %source_name, %error, "cannot update image source");
            false
        }
    }
}

/// Updates `raster-opacity` on a named raster layer in-place without recreating the map.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed; `layer_id`
/// must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_layer_opacity(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    opacity: f64,
) -> bool {
    let (Some(handle), Some(layer_id)) = (unsafe { map.as_mut() }, unsafe { c_str(layer_id) })
    else {
        return false;
    };
    if !opacity.is_finite() {
        return false;
    }
    let clamped = opacity.clamp(0.0, 1.0);
    let _runtime = handle.runtime.enter();
    match handle.map.mutate_style(|style| {
        style.set_paint_property(layer_id, "raster-opacity", serde_json::json!(clamped))
    }) {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(layer = %layer_id, %error, "cannot update layer raster-opacity");
            false
        }
    }
}

/// Updates `raster-opacity` on a named raster layer to a linear zoom crossfade ramp in-place.
///
/// Falls back to constant `max_opacity` when `fade_end_zoom <= fade_start_zoom`.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed; `layer_id`
/// must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_set_layer_opacity_ramp(
    map: *mut MaplibreVisionOSMap,
    layer_id: *const c_char,
    fade_start_zoom: f64,
    fade_end_zoom: f64,
    max_opacity: f64,
) -> bool {
    let (Some(handle), Some(layer_id)) = (unsafe { map.as_mut() }, unsafe { c_str(layer_id) })
    else {
        return false;
    };
    if !max_opacity.is_finite() || !fade_start_zoom.is_finite() || !fade_end_zoom.is_finite() {
        return false;
    }
    let clamped = max_opacity.clamp(0.0, 1.0);
    let expr = if fade_end_zoom > fade_start_zoom {
        serde_json::json!([
            "interpolate",
            ["linear"],
            ["zoom"],
            fade_start_zoom,
            0.0,
            fade_end_zoom,
            clamped
        ])
    } else {
        serde_json::json!(clamped)
    };
    let _runtime = handle.runtime.enter();
    match handle
        .map
        .mutate_style(|style| style.set_paint_property(layer_id, "raster-opacity", expr))
    {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(layer = %layer_id, %error, "cannot update layer raster-opacity ramp");
            false
        }
    }
}

/// Frees a map made by [`maplibre_visionos_create`]; null is ignored.
///
/// # Safety
///
/// `map` must come from [`maplibre_visionos_create`] and not have been destroyed already.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn maplibre_visionos_destroy(map: *mut MaplibreVisionOSMap) {
    if map.is_null() {
        return;
    }
    // SAFETY: the caller upholds the handle contract documented above.
    let handle = unsafe { Box::from_raw(map) };
    let _runtime = handle.runtime.enter();
    drop(handle.map);
}

fn column_major(values: &[f32]) -> Matrix4<f64> {
    let v = |index: usize| f64::from(values[index]);
    Matrix4::new(
        v(0),
        v(1),
        v(2),
        v(3),
        v(4),
        v(5),
        v(6),
        v(7),
        v(8),
        v(9),
        v(10),
        v(11),
        v(12),
        v(13),
        v(14),
        v(15),
    )
}

fn renderer_settings() -> RendererSettings {
    // The desktop pool sizes hold close to a gigabyte on the GPU before a tile is drawn.
    // These hold a few hundred drawn tiles within the device's memory limit; a pool that
    // cannot hold the drawn tiles has the upload system reload them every frame.
    RendererSettings {
        texture_format: Some(SURFACE_FORMAT),
        terrain_drape_size: 2048,
        // The upload writes one feature entry per vertex, so the feature ring holds as many
        // entries as the vertex ring holds vertices; a smaller one would evict every frame.
        // Fills index each vertex about three times.
        buffer_pools: BufferPoolSizes {
            vertices: 8_000_000,
            indices: 24_000_000,
            feature_metadata: 8_000_000,
            layer_metadata: 10 * 1024,
        },
        symbol_pools: BufferPoolSizes {
            vertices: 2_000_000,
            indices: 4_000_000,
            feature_metadata: 2_000_000,
            layer_metadata: 10 * 1024,
        },
        tight_tile_requests: true,
        ..RendererSettings::default()
    }
}
