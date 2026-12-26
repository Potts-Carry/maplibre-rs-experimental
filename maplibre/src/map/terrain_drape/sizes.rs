//! How large the drapes of a view are, and how many of them a frame draws.

use crate::{
    coords::{TileCoords, WorldTileCoords},
    render::{
        eventually::{Eventually, Eventually::Initialized},
        projection::covering::eye_detail,
        view_state::ViewState,
    },
    style::Style,
    tcs::world::World,
    terrain::{
        drape_targets::TargetSpec,
        queue_system::{steady_cache, DrapeBudget},
        resources::{TerrainResources, TileDetail},
    },
};

/// Sizes the drapes of a placed eye by the pixels their tiles cover on screen; an orbiting
/// camera sizes them by their place in the frame's order. Returns whether drapes are held to
/// 1024 pixels, which only that order needs while the camera moves or looks far down its tiles.
pub(super) fn follow_view(
    specs: &[TargetSpec],
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    camera_moved: bool,
) -> bool {
    let (tiles, details): (Vec<WorldTileCoords>, Vec<TileDetail>) =
        eye_detail::on_screen(style, view_state, world)
            .map(|screen| {
                specs
                    .iter()
                    .filter_map(|spec| {
                        let (tile, _) = spec.coords.wrapped()?;
                        let tile = TileCoords::from((tile.x as u32, tile.y as u32, tile.z));
                        let detail = TileDetail {
                            screen_px: screen.pixels_across(tile),
                            source_px: imagery_px(spec, world),
                        };
                        Some((spec.coords, detail))
                    })
                    .unzip()
            })
            .unwrap_or_default();
    if let Some(Initialized(terrain)) = world.resources.get_mut::<Eventually<TerrainResources>>() {
        terrain.set_tile_details(&tiles, &details);
    }
    let capped = world
        .resources
        .get_or_init_mut::<steady_cache::DrapeHiResCooldown>()
        .update(
            camera_moved,
            is_steep_pitch(view_state),
            instant::Instant::now(),
        );
    capped && tiles.is_empty()
}

/// Pixels the finest imagery of a drape has along the tile's edge, or `None` when vector layers
/// are drawn into it too.
fn imagery_px(spec: &TargetSpec, world: &World) -> Option<f64> {
    if spec
        .shapes
        .iter()
        .any(|shape| !shape.vector_layers.is_empty())
    {
        return None;
    }
    let level = i32::from(u8::from(spec.coords.z));
    let finest = spec
        .shapes
        .iter()
        .flat_map(|shape| shape.raster_layers.iter().map(move |layer| (shape, layer)))
        .map(|(shape, (layer, _, _))| {
            f64::from(source_tile_px(world, layer, shape.source))
                * 2_f64.powi(i32::from(u8::from(shape.source.z)) - level)
        })
        .fold(0.0, f64::max);
    Some(finest)
}

/// Edge of an uploaded raster tile in pixels, or of a large one while it is not known.
fn source_tile_px(world: &World, layer: &str, coords: WorldTileCoords) -> u32 {
    #[cfg(feature = "raster")]
    if let Some(Initialized(raster)) = world
        .resources
        .get::<Eventually<crate::raster::resource::RasterResources>>()
        && let Some(edge_px) = raster.texture_edge_px(layer, coords)
    {
        return edge_px;
    }
    #[cfg(not(feature = "raster"))]
    let _ = (world, layer, coords);
    512
}

fn is_steep_pitch(view_state: &ViewState) -> bool {
    let pitch_deg = view_state.pose_view().map_or_else(
        || view_state.camera().get_pitch().0.to_degrees(),
        |pose| pose.pitch_degrees,
    );
    pitch_deg.abs() >= 25.0
}

/// The drapes a frame draws, and the most it draws when tiles would be blank without them.
pub(super) fn frame_budget(
    world: &World,
    view_state: &ViewState,
    camera_moved: bool,
) -> (usize, usize) {
    let budget = world
        .resources
        .get::<DrapeBudget>()
        .copied()
        .unwrap_or_default();
    let limit = if view_state.has_external_view() {
        budget.per_eye_frame
    } else {
        budget.per_frame
    };
    // A moving view draws what fits its time; the view at rest draws the rest at full pace,
    // capping settled low-pitch frames so progressive 2048px upgrades do not burst together.
    let effective = if camera_moved {
        world
            .resources
            .get::<crate::terrain::drape_timing::DrapeCost>()
            .copied()
            .unwrap_or_default()
            .drapes_within(budget.moving_time, limit)
    } else if !is_steep_pitch(view_state) {
        limit.min(2)
    } else {
        limit
    };
    (effective, limit)
}
