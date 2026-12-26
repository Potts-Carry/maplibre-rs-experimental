//! The detail an eye placed near the ground can see, by its distance to each tile.

use super::elevation::nadir_ground_elevation;
use crate::{
    projection::globe::{camera::GlobeCameraState, covering_tiles::lod::LodContext},
    render::{resolved_view::ResolvedFrameView, view_state::ViewState},
    style::Style,
    tcs::world::World,
};

/// Whether the host places the eye itself, often near the ground and looking toward the horizon
/// or distant mountains, instead of orbiting a map center.
pub(super) fn is_placed(view_state: &ViewState) -> bool {
    view_state.pose_view().is_some() || view_state.has_external_view()
}

/// The detail rule of a placed eye over the globe, `level_offset` levels finer than the screen.
pub(super) fn over_globe(
    camera: &GlobeCameraState,
    style: &Style,
    view_state: &ViewState,
    world: &World,
    level_offset: f64,
) -> LodContext {
    let focal = view_state.external_lod_focal_pixels().unwrap_or_else(|| {
        0.5 * view_state.height() / (0.5 * camera.field_of_view_degrees()).to_radians().tan()
    });
    LodContext::screen_resolution_focal(
        camera,
        focal,
        level_offset,
        nadir_ground_elevation(style, world, camera),
    )
}

/// The detail the screen shows of each tile, for a placed eye; `None` for an orbiting camera.
/// It depends on where the eye is, not on where it looks.
pub(crate) fn on_screen(
    style: &Style,
    view_state: &ViewState,
    world: &World,
) -> Option<LodContext> {
    if !is_placed(view_state) {
        return None;
    }
    let resolved = world
        .resources
        .get::<ResolvedFrameView>()
        .filter(|resolved| resolved.matches(style, view_state))?;
    match resolved.globe_camera() {
        Some(camera) => Some(over_globe(camera, style, view_state, world, 0.0)),
        None => view_state.eye_lod_context(view_state.zoom().value()),
    }
}
