//! Drapes planned ahead: of the requests of their frame, and of the view itself.
#[cfg(feature = "headless")]
use crate::schedule::system::SystemError;
use crate::{
    coords::WorldTileCoords,
    render::{eventually::Eventually, view_state::ViewState},
    style::Style,
    tcs::world::World,
    terrain::resources::TerrainResources,
};

/// The tiles `view_state` will drape, planned ahead of the requests of the same frame. What is
/// drawn into them is selected when the view is drawn, with the history of its covering.
#[cfg(feature = "headless")]
pub(crate) fn planned_drape_tiles(
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
) -> Result<Vec<WorldTileCoords>, SystemError> {
    let Some(dem) = crate::terrain::source::dem_source(style) else {
        return Ok(Vec::new());
    };
    let Some(region) = super::frame_terrain_region(style, view_state, world, dem.tile_size)? else {
        return Ok(Vec::new());
    };
    let (mut tiles, uniform_globe, _) =
        super::select_frame_drape_tiles(style, view_state, world, &region);
    if !uniform_globe && !super::arrives_over_standin(view_state) {
        let ahead = without_drape(world, &tiles, requested_ahead(world));
        tiles.extend(ahead);
    }
    tiles.retain(|coords| coords.build_quad_key().is_some());
    Ok(tiles)
}

fn requested_ahead(world: &World) -> Vec<WorldTileCoords> {
    world
        .resources
        .get::<crate::terrain::request_system::DrapePrefetchRequests>()
        .map(|requests| requests.0.clone())
        .unwrap_or_default()
}

/// Those of `prefetch_tiles` that are not in `tiles` and hold no drape that is shown.
fn without_drape(
    world: &World,
    tiles: &[WorldTileCoords],
    prefetch_tiles: Vec<WorldTileCoords>,
) -> Vec<WorldTileCoords> {
    let draped: rustc_hash::FxHashSet<WorldTileCoords> = tiles.iter().copied().collect();
    let held =
        |coords: &WorldTileCoords| match world.resources.get::<Eventually<TerrainResources>>() {
            Some(Eventually::Initialized(terrain)) => terrain.holds_shown_drape(*coords),
            _ => false,
        };
    prefetch_tiles
        .into_iter()
        .filter(|coords| !draped.contains(coords) && !held(coords))
        .collect()
}

/// The tiles draped ahead of the view, and the raster tiles drawn into them.
pub(super) type PrefetchPlan = (
    Vec<WorldTileCoords>,
    crate::render::eye_covering::RasterCoverings,
);

fn cached_loose_raster_regions(
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
) -> Option<crate::render::eye_covering::RasterCoverings> {
    let host_frame = crate::render::frame_signals::host_frame_in_progress(world);
    let terrain_key = crate::render::eye_covering::terrain_index_key(world);
    if let Some(cached) = world
        .resources
        .get::<crate::render::eye_covering::FrameLooseCovering>()
        .filter(|cache| cache.host_frame == host_frame)
        .and_then(|cache| cache.raster_regions.as_ref())
        .filter(|(_, padding, cached_terrain)| {
            *padding == crate::render::view_state::ViewStatePadding::Loose
                && *cached_terrain == terrain_key
        })
        .map(|(regions, _, _)| regions.clone())
    {
        return Some(cached);
    }
    let vp_bits = crate::render::eye_covering::frame_view_proj_bits(world, style, view_state);
    let cache_key = (vp_bits, terrain_key, style.drape_revision());
    if let Some(cached) = world
        .resources
        .get::<super::super::spec_cache::DrapePrepareCache>()
        .and_then(|cache| cache.get_loose_raster(cache_key))
    {
        return Some(cached);
    }
    let loose_raster = crate::render::eye_covering::raster_source_regions(
        style,
        view_state,
        world,
        crate::render::view_state::ViewStatePadding::Loose,
    )
    .ok()?;
    Some(
        world
            .resources
            .get_or_init_mut::<super::super::spec_cache::DrapePrepareCache>()
            .commit_loose_raster(cache_key, loose_raster),
    )
}

/// The tiles to drape ahead of the view that hold no drape yet, unless `skip` is set.
pub(super) fn plan_prefetch_drapes(
    style: &Style,
    view_state: &ViewState,
    world: &mut World,
    tiles: &[WorldTileCoords],
    skip: bool,
) -> (Vec<WorldTileCoords>, Option<PrefetchPlan>) {
    if skip {
        return (Vec::new(), None);
    }
    let prefetch_tiles = requested_ahead(world);
    if prefetch_tiles.is_empty() {
        return (Vec::new(), None);
    }
    let Some(loose_raster) = cached_loose_raster_regions(style, view_state, world) else {
        return (Vec::new(), None);
    };
    let fresh_prefetch = without_drape(world, tiles, prefetch_tiles);
    let plan = Some((fresh_prefetch.clone(), loose_raster));
    (fresh_prefetch, plan)
}
