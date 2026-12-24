// C ABI of the maplibre-rs renderer for the visionOS host app. Mirrors src/lib.rs.
#ifndef MAPLIBRE_VISIONOS_H
#define MAPLIBRE_VISIONOS_H

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MaplibreVisionOSMap MaplibreVisionOSMap;

// What the words and upright icons of a frame stand up to. A host has to choose, zero is
// refused. Ask what the viewer reads the words against:
// - the sheet itself, if it hangs before them to be tipped and twisted by hand: the way to the
//   top of its face, as it was before the twist and the tilt;
// - the room, if the map lies around them or stands on a table: the room's up;
// - the ground, if they are inside the full-size world.
// With the ground's up, the words of a map seen by two cameras aimed at it would stand
// differently in each.
#define MAPLIBRE_VISIONOS_SYMBOL_UP_GROUND 1  // the ground's up where the eye looks
#define MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD 2  // symbol_up_direction

// Where the map's scene stands in the host's world.
typedef struct {
    double anchor_latitude;
    double anchor_longitude;
    double anchor_altitude_meters;
    // Column-major 4x4 from the scene (metres east, north, up from the anchor) to the world:
    // a rotation, a translation and one uniform scale.
    const float *world_from_scene;
    // One of MAPLIBRE_VISIONOS_SYMBOL_UP_*.
    int32_t symbol_up;
    // Direction in the world, not in the scene, for MAPLIBRE_VISIONOS_SYMBOL_UP_TOWARD, at any
    // length but zero; not read otherwise.
    float symbol_up_direction[3];
} MaplibreVisionOSPlacement;

// One eye of a frame.
typedef struct {
    // Column-major 4x4 from eye space (x right, y up, looking along -z) to the world.
    const float *world_from_eye;
    // Tangents of the left, right, top and bottom half angles.
    const float *tangents;
    float near;
    // Not finite or not beyond near: replaced by a far plane that covers the globe.
    float far;
    // id<MTLTexture> of a bgra8Unorm or bgra8Unorm_srgb texture with the pixelFormatView
    // usage the eye is drawn into, or NULL to draw into the map's own texture.
    const void *color_texture;
    // id<MTLTexture> of a Depth32Float texture the eye's depth is written to, or NULL.
    const void *depth_texture;
} MaplibreVisionOSEye;

const char *maplibre_visionos_version(void);

MaplibreVisionOSMap *maplibre_visionos_create(const char *style_json, uint32_t width,
                                              uint32_t height, const char *cache_dir);

/** Fill the full immersive environment while preserving passthrough around a table globe. */
void maplibre_visionos_set_opaque_environment(MaplibreVisionOSMap *map, bool opaque);
/** Set physical-to-logical display pixel ratio (e.g. 2.0 on Retina displays). */
void maplibre_visionos_set_pixel_ratio(MaplibreVisionOSMap *map, double ratio);
/** Resize offscreen render attachments and logical viewport in-place without discarding
 * loaded tiles, GPU buffer pools, sprites, chart packs, or the worker runtime. */
bool maplibre_visionos_resize(MaplibreVisionOSMap *map, uint32_t width, uint32_t height,
                              float pixel_ratio);
/** Explicitly configure the planetary body's mean radius and elevation bounds in metres. */
void maplibre_visionos_set_body(MaplibreVisionOSMap *map, double radius_meters,
                                double highest_ground_meters, double lowest_ground_meters);
/** Update body-fixed Sun direction/radius, Moon disc, twilight band, and atmosphere toggle. */
void maplibre_visionos_set_sky(MaplibreVisionOSMap *map, bool has_sun,
                               const double *sun_ecef_xyz, double sun_radius_deg,
                               bool has_moon, const double *moon_ecef_xyz,
                               double moon_radius_deg, float night_brightness, bool atmosphere);
/** Replace the starfield behind the body (`star_count` tuples of 7 floats: xyz, mag, rgb). */
void maplibre_visionos_set_stars(MaplibreVisionOSMap *map, const float *packed_stars_f32,
                                 uint32_t star_count);
/** Query placed labels/icons at a pixel (y down). Returns required bytes including NUL.
 * Only writes when buffer is non-null and capacity is sufficient. */
size_t maplibre_visionos_query_symbols(const MaplibreVisionOSMap *map, double x, double y,
                                     char *buffer, size_t capacity);
/** Frame timeline: the map's own frame statistics plus the host's spans, under one frame number.
 * Spans with gpu=true are GPU execution time from timestamps; false is CPU time, including
 * command encoding. Export returns required bytes including NUL and only writes (and empties
 * the timeline) when the buffer is large enough. */
void maplibre_visionos_trace_enable(MaplibreVisionOSMap *map, uint32_t capacity);
uint64_t maplibre_visionos_last_frame(MaplibreVisionOSMap *map);
void maplibre_visionos_trace_span(MaplibreVisionOSMap *map, uint64_t frame, const char *name,
                                  bool gpu, uint64_t nanoseconds);
void maplibre_visionos_trace_presentation(MaplibreVisionOSMap *map, uint64_t frame,
                                          uint64_t deadline_nanoseconds,
                                          uint64_t completed_nanoseconds);
void maplibre_visionos_trace_device(MaplibreVisionOSMap *map, uint64_t frame,
                                    uint64_t resident_bytes, int32_t thermal_state);
size_t maplibre_visionos_trace_export(MaplibreVisionOSMap *map, char *buffer, size_t capacity);
uint32_t maplibre_visionos_width(const MaplibreVisionOSMap *map);
uint32_t maplibre_visionos_height(const MaplibreVisionOSMap *map);

// Draws every eye of a frame. Returns the id<MTLTexture> the map draws into when an eye has
// no colour texture, owned by the map and valid until the next call; NULL on failure, as when
// a placement does not say what its symbols stand up to. Depth textures are written before
// this returns. request_overscan widens each eye's frustum for tile requests; 1 for none.
// prefetch, when not NULL, is where the scene will stand when a flight in progress ends:
// the tiles that frame needs are requested now, and the levels passed on the way are not.
const void *maplibre_visionos_render_frame(MaplibreVisionOSMap *map,
                                           const MaplibreVisionOSPlacement *placement,
                                           const MaplibreVisionOSPlacement *prefetch,
                                           const MaplibreVisionOSEye *eyes, uint32_t eye_count,
                                           float request_overscan, double timestamp_seconds);

// Draws one frame from the map's orbit / free-globe camera at (latitude, longitude), zoom,
// pitch_deg, bearing_deg, and roll_deg. Returns the map's offscreen id<MTLTexture> or NULL.
const void *maplibre_visionos_render_orbit(MaplibreVisionOSMap *map, double latitude,
                                           double longitude, double zoom, double pitch_deg,
                                           double bearing_deg, double roll_deg,
                                           double timestamp_seconds);

// Effective style zoom of the last rendered frame (eye-height zoom for external 6-DoF frames,
// camera zoom for orbit frames).
double maplibre_visionos_effective_zoom(const MaplibreVisionOSMap *map);

// Raycasts logical viewport point (screen_x, screen_y) onto the globe / loaded DEM surface.
bool maplibre_visionos_screen_to_ground(const MaplibreVisionOSMap *map, double screen_x,
                                        double screen_y, double *out_latitude,
                                        double *out_longitude, double *out_elevation_meters);

// Moves the orbit camera so the 3D ground anchor lands directly under (screen_x, screen_y).
bool maplibre_visionos_move_anchor_to_screen(
    MaplibreVisionOSMap *map, double anchor_lat, double anchor_lon, double anchor_elev_m,
    double screen_x, double screen_y, double zoom, double pitch_deg, double bearing_deg,
    bool north_locked, double *out_center_lat, double *out_center_lon, double *out_bearing_deg);

// Incremental globe drag from (from_x, from_y) to (to_x, to_y), including empty-space off-limb
// drags, cross-limb hyperbolic trackball continuity, and North-Up / FreeGlobe modes.
bool maplibre_visionos_drag_orbit(MaplibreVisionOSMap *map, double from_x, double from_y,
                                  double to_x, double to_y, double zoom, double pitch_deg,
                                  double bearing_deg, bool north_locked, double *out_center_lat,
                                  double *out_center_lon, double *out_bearing_deg);

// Singularity-free SO(3) free-globe camera pose for continuous, scale-invariant globe navigation
// across +/-90 deg poles and +/-180 deg antimeridian.
typedef struct {
    double target_x;
    double target_y;
    double target_z;
    double target_elevation_meters;
    double orient_w;
    double orient_x;
    double orient_y;
    double orient_z;
    double distance_meters;
    double center_lat;
    double center_lon;
    double style_zoom;
    double pitch_deg;
    double bearing_deg;
    double equatorial_zoom;
} MaplibreVisionOSGlobePose;

// Exports the map's current free-globe SO(3) pose into `out_pose`.
bool maplibre_visionos_get_globe_pose(const MaplibreVisionOSMap *map,
                                      MaplibreVisionOSGlobePose *out_pose);

// Draws one frame directly from a singularity-free SO(3) `pose` without Euler round-tripping
// or polar Mercator zoom scaling. Returns the offscreen id<MTLTexture> or NULL.
const void *maplibre_visionos_render_globe_pose(MaplibreVisionOSMap *map,
                                                const MaplibreVisionOSGlobePose *pose,
                                                double timestamp_seconds);

// Incremental SO(3) globe pan with optional ground-anchor lock and C1-continuous limb/space
// trackball fallback.
bool maplibre_visionos_pan_globe(MaplibreVisionOSMap *map, bool has_anchor, double anchor_lat,
                                 double anchor_lon, double anchor_elev_m, double from_x,
                                 double from_y, double to_x, double to_y, bool north_locked,
                                 bool started_on_globe, MaplibreVisionOSGlobePose *out_pose,
                                 bool *out_anchor_held);

// Incremental physical-distance pinch zoom anchored around `(pixel_x, pixel_y)`.
bool maplibre_visionos_zoom_globe(MaplibreVisionOSMap *map, double pixel_x, double pixel_y,
                                  double scale_factor, double min_eq_zoom, double max_eq_zoom,
                                  double max_pitch_deg, bool north_locked,
                                  MaplibreVisionOSGlobePose *out_pose);

// Incremental bearing/pitch orbit around the live SO(3) target without pole singularity.
bool maplibre_visionos_orbit_globe(MaplibreVisionOSMap *map, double delta_bearing_deg,
                                   double delta_pitch_deg, double max_pitch_deg,
                                   MaplibreVisionOSGlobePose *out_pose);

// Smoothly steps the live SO(3) free-globe pose toward target bearing/pitch by step_fraction (0..=1).
bool maplibre_visionos_snap_globe_toward(MaplibreVisionOSMap *map, bool has_bearing,
                                         double target_bearing_deg, bool has_pitch,
                                         double target_pitch_deg, double step_fraction,
                                         double max_pitch_deg, MaplibreVisionOSGlobePose *out_pose);

// The Metal command queue (id<MTLCommandQueue>) the map draws on, owned by the map and valid
// while it lives. Work committed on it runs after the map's draws, so copies out of the map's
// texture need no wait.
const void *maplibre_visionos_command_queue(const MaplibreVisionOSMap *map);

// Terrain elevation in metres at a location from the loaded DEM tiles, and past +-85.0511 deg
// the ground the polar cap draws; NaN when unknown.
float maplibre_visionos_terrain_elevation(const MaplibreVisionOSMap *map, double latitude,
                                          double longitude);

// Ground heights in metres above the datum at 90 N and 90 S, where the polar caps close the
// globe past +-85.0511 deg; both 0 until set. Non-finite heights are ignored.
void maplibre_visionos_set_pole_elevations(MaplibreVisionOSMap *map, float north_meters,
                                           float south_meters);

// Writes a line of the host's into the renderer's log file.
void maplibre_visionos_note(const char *message);

// Bytes the process may still take before the system would kill it (os_proc_available_memory);
// below a reserve the map takes nothing new on. Zero when the host cannot tell.
void maplibre_visionos_set_available_memory(MaplibreVisionOSMap *map, uint64_t available_bytes);

// Replaces the inline GeoJSON document of a named GeoJSON source in-place without recreating
// the map or flushing loaded raster/vector/DEM tiles.
bool maplibre_visionos_set_geojson_source(MaplibreVisionOSMap *map, const char *source_name,
                                          const char *geojson_json);

typedef struct MaplibreGeoJsonSnapshot MaplibreGeoJsonSnapshot;
typedef struct MaplibrePreparedGeoJson MaplibrePreparedGeoJson;

// Captures a snapshot of a named GeoJSON source's options and document for background preparation.
MaplibreGeoJsonSnapshot *maplibre_visionos_snapshot_geojson_source(
    const MaplibreVisionOSMap *map, const char *source_name);
void maplibre_visionos_free_geojson_snapshot(MaplibreGeoJsonSnapshot *snapshot);

// Parses, indexes, and diffs `geojson_json` off-thread against `snapshot`.
MaplibrePreparedGeoJson *maplibre_visionos_prepare_geojson(
    const MaplibreGeoJsonSnapshot *snapshot, const char *geojson_json);
bool maplibre_visionos_apply_prepared_geojson(MaplibreVisionOSMap *map, const char *source_name,
                                              MaplibrePreparedGeoJson *prepared);
void maplibre_visionos_free_prepared_geojson(MaplibrePreparedGeoJson *prepared);

// Updates a named image source URL and optional 4-corner [NW, NE, SE, SW] coordinates
// (8 contiguous doubles: nw_lon, nw_lat, ne_lon, ne_lat, se_lon, se_lat, sw_lon, sw_lat) in-place.
bool maplibre_visionos_set_image_source(MaplibreVisionOSMap *map, const char *source_name,
                                        const char *url, const double *corners_lon_lat);

// Draws the chart packs (.chartpack) at `paths` (`count` entries) as one chart set in the style
// layer `layer_id`, which the style declares as {"id": layer_id, "type": "custom"} where the
// charts belong. Charts stay on their native grids and are projected on the GPU, so they follow
// the globe to the poles. Returns false if a pack cannot be opened.
bool maplibre_visionos_add_chartpack_layer(MaplibreVisionOSMap *map, const char *layer_id,
                                           const char *const *paths, size_t count);

// Tiles the last frame of a chart-pack layer still drew from a coarser stand-in; keep drawing
// while non-zero. 0 for an unknown layer.
uint32_t maplibre_visionos_chartpack_pending(const MaplibreVisionOSMap *map, const char *layer_id);

// Whether the map still needs another render frame (dirty state, moving camera, loading tiles,
// pending terrain drapes, awaited images, or chart-pack decoding). Returns false when settled.
bool maplibre_visionos_needs_redraw(const MaplibreVisionOSMap *map);

// Whether the map has immediately actionable work ready to render (dirty/animating state, moved
// camera, due retries, arrived worker results, or decoded chart-pack tiles awaiting upload),
// staying false while fetches/decodes merely wait in flight.
bool maplibre_visionos_has_ready_work(const MaplibreVisionOSMap *map);

// Sets the opacity (0.0..1.0) of a layer added by maplibre_visionos_add_chartpack_layer.
bool maplibre_visionos_set_chartpack_opacity(MaplibreVisionOSMap *map, const char *layer_id,
                                             float opacity);

// Updates raster-opacity (0.0..1.0) on a named raster layer in-place without recreating the map.
bool maplibre_visionos_set_layer_opacity(MaplibreVisionOSMap *map, const char *layer_id,
                                         double opacity);

// Updates raster-opacity on a named raster layer to a linear zoom crossfade ramp in-place.
bool maplibre_visionos_set_layer_opacity_ramp(MaplibreVisionOSMap *map, const char *layer_id,
                                              double fade_start_zoom, double fade_end_zoom,
                                              double max_opacity);

// Updates a numeric global style value. NaN restores the default.
bool maplibre_visionos_set_global_state_number(MaplibreVisionOSMap *map, const char *key,
                                              double value);

// Updates an arbitrary paint property (JSON-encoded value or expression) on a named layer in-place.
bool maplibre_visionos_set_paint_property(MaplibreVisionOSMap *map, const char *layer_id,
                                          const char *property_name, const char *value_json);

// Updates an arbitrary layout property (JSON-encoded value, e.g. "\"visible\"" or "\"none\"") in-place.
bool maplibre_visionos_set_layout_property(MaplibreVisionOSMap *map, const char *layer_id,
                                           const char *property_name, const char *value_json);

void maplibre_visionos_destroy(MaplibreVisionOSMap *map);

// Images labels name in a namespace, made by the host on request, such as road shields drawn
// from route attributes. The callback's statuses:
#define MAPLIBRE_VISIONOS_IMAGE_READY 0        // drawn into *image
#define MAPLIBRE_VISIONOS_IMAGE_ABSENT 1       // no image; the style's fallback is drawn
#define MAPLIBRE_VISIONOS_IMAGE_FAILED 2       // cannot be drawn; kept until invalidated
#define MAPLIBRE_VISIONOS_IMAGE_UNAVAILABLE 3  // not yet; asked for again later

typedef struct {
    uint32_t width;
    uint32_t height;
    // width * height * 4 straight-alpha RGBA bytes, copied by the map before it calls release.
    const uint8_t *rgba;
    // Called once with release_context after the copy, on the callback's thread, whatever the
    // callback answered; NULL when nothing needs freeing.
    void (*release)(void *release_context);
    void *release_context;
    // Image pixels per layout pixel.
    float pixel_ratio;
    // Whether anchor_x/anchor_y (image pixels from the top-left) are placed where the centre
    // would be, such as the body of a shield with a banner above it.
    bool has_anchor;
    float anchor_x;
    float anchor_y;
} MaplibreVisionOSImage;

// Draws the image named `id` (after "namespace:") for `pixel_ratio` device pixels per layout
// pixel. Called on tile worker threads, several at once, never on the thread that draws.
typedef int32_t (*MaplibreVisionOSImageCallback)(void *context, const char *id,
                                                 float pixel_ratio,
                                                 MaplibreVisionOSImage *image);

/** Make `callback` draw the images named "namespace:..." that neither sprite nor style supply.
 * `generation` names the resources they come from; `context` must outlive the map. */
bool maplibre_visionos_register_image_provider(MaplibreVisionOSMap *map, const char *namespace_,
                                               const char *generation,
                                               MaplibreVisionOSImageCallback callback,
                                               void *context);
/** Forget a namespace's images and request again the tiles that drew one; returns their count. */
size_t maplibre_visionos_invalidate_images(MaplibreVisionOSMap *map, const char *namespace_);

/** Register or replace a static RGBA8 or multi-channel SDF style image (`rgba` = `width * height * 4` bytes). */
bool maplibre_visionos_add_image(MaplibreVisionOSMap *map, const char *name, uint32_t width,
                                 uint32_t height, const uint8_t *rgba, float pixel_ratio,
                                 bool sdf);

// Non-tiled geodesic/orbital polyline rendered in OVERLAY_PASS (no MVT tiling or drape churn).
// altitude_mode: 0 = ClampToGround, 1 = ClampToDatum, 2 = AbsoluteMeters.
// interpolation: 0 = Geodesic (SLERP), 1 = Piecewise.
typedef struct {
    uint64_t id;
    const double *points_lat_lon_alt;
    uint32_t point_count;
    uint32_t altitude_mode;
    uint32_t interpolation;
    float color_rgba[4];
    float casing_rgba[4];
    float width_px;
    float casing_width_px;
    float dash_px;
    float gap_px;
    float dash_phase_px;
    int32_t z_order;
} MaplibreVisionOSTrackPolyline;

// Non-tiled waypoint or ground-track marker rendered above polylines and below map symbols.
typedef struct {
    uint64_t id;
    double latitude;
    double longitude;
    double altitude_meters;
    uint32_t altitude_mode;
    float radius_px;
    float fill_rgba[4];
    float stroke_rgba[4];
    float stroke_width_px;
    float outer_ring_radius_px;
    int32_t z_order;
} MaplibreVisionOSTrackMarker;

/** Replaces all non-tiled geodesic polylines and markers rendered in OVERLAY_PASS without
 * mutating style layers or invalidating terrain drapes. */
void maplibre_visionos_set_tracks(MaplibreVisionOSMap *map,
                                  const MaplibreVisionOSTrackPolyline *polylines,
                                  uint32_t polyline_count,
                                  const MaplibreVisionOSTrackMarker *markers,
                                  uint32_t marker_count);

/** Clears all non-tiled geodesic polylines and markers rendered in OVERLAY_PASS. */
void maplibre_visionos_clear_tracks(MaplibreVisionOSMap *map);


#ifdef __cplusplus
}
#endif

#endif
