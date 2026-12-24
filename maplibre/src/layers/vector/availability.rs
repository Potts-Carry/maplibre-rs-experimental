//! Which finished vector tiles a frame may draw from.

use super::{bump_arrival_epoch, content, VectorLayerBucketComponent};
use crate::{
    coords::WorldTileCoords,
    io::tile_sources::{source_max_zoom, TileKind},
    render::tile_availability::HasTile,
    style::Style,
    tcs::world::World,
};

/// The deepest zoom the style's sources have vector tiles for, `None` while one has no last zoom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DeepestVectorZoom(Option<u8>);

impl DeepestVectorZoom {
    /// Notes the deepest zoom `style`'s sources reach, so that the tiles a frame draws from are
    /// chosen again when it changes.
    pub(crate) fn follow(world: &mut World, style: &Style) {
        let deepest = Self(source_max_zoom(style, TileKind::Vector));
        let known = world.resources.get_or_init_mut::<Self>();
        if *known != deepest {
            *known = deepest;
            bump_arrival_epoch(world);
        }
    }

    /// The tile at the deepest zoom that holds all there is for the deeper `coords`.
    fn last_tile_above(world: &World, coords: WorldTileCoords) -> Option<WorldTileCoords> {
        let deepest = world.resources.get::<Self>()?.0?;
        (u8::from(coords.z) > deepest)
            .then(|| std::iter::successors(Some(coords), WorldTileCoords::get_parent))?
            .find(|above| u8::from(above.z) == deepest)
    }
}

/// A vector tile counts as available once the worker has finished it; the frame's own tiles
/// and their stand-ins are chosen from these, and uploaded from there.
///
/// One past the sources' last zoom is only until its ancestor there is finished. It was made for
/// a style without sources or with deeper ones and is not requested for the present ones, while
/// that ancestor holds all of them. Until the ancestor arrives it may hold what there is to see.
#[derive(Default)]
pub(crate) struct VectorTilesDone;

impl HasTile for VectorTilesDone {
    fn has_tile(&self, coords: WorldTileCoords, world: &World) -> bool {
        is_finished(world, coords)
            && !DeepestVectorZoom::last_tile_above(world, coords)
                .is_some_and(|last| is_finished(world, last))
    }

    fn is_in_flight(&self, coords: WorldTileCoords, world: &World) -> bool {
        world
            .tiles
            .query::<&VectorLayerBucketComponent>(coords)
            .is_some_and(|buckets| !buckets.done)
    }

    fn nearest_ancestor_candidate(
        &self,
        coords: WorldTileCoords,
        world: &World,
    ) -> Option<WorldTileCoords> {
        world
            .tiles
            .pyramid_of::<VectorLayerBucketComponent>()
            .nearest_ancestor(coords)
            .map(|(ancestor, _)| ancestor)
    }

    fn has_descendant_candidates(
        &self,
        coords: WorldTileCoords,
        max_depth: usize,
        world: &World,
    ) -> bool {
        world
            .tiles
            .pyramid_of::<VectorLayerBucketComponent>()
            .has_descendants(coords, max_depth)
    }
}

fn is_finished(world: &World, coords: WorldTileCoords) -> bool {
    world
        .tiles
        .query::<&VectorLayerBucketComponent>(coords)
        .is_some_and(|buckets| buckets.done && !buckets.failed)
        && !content::has_evicted_cpu_released_vector_layers(coords, world)
        && !crate::mesh::has_evicted_released_mesh_layers(coords, world)
}

#[cfg(test)]
mod tests;
