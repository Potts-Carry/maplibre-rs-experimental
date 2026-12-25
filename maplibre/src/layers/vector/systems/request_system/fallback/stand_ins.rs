//! Tiles that are drawn in the place of others stay requested, so that what they show of a
//! source is as new as its data.

use rustc_hash::FxHashSet;

use crate::{
    coords::WorldTileCoords,
    io::tile_sources::{clamp_to_max_zoom, source_max_zoom, TileKind},
    render::tile_view_pattern::{cover, HasTile},
    style::Style,
    tcs::world::World,
    vector::VectorTilesDone,
};

/// How many zoom levels coarser a tile may be to be kept current. Its grid is as many times
/// coarser on the screen: up to here a point is drawn at most two pixels beside its place, and
/// farther up live data would be drawn where it is not.
const COARSEST: u8 = 4;

/// The finished tiles that are drawn in the place of others.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::layers::vector::systems::request_system) struct StandIns {
    /// Few, each for several tiles at once.
    pub(in crate::layers::vector::systems::request_system) coarser: Vec<WorldTileCoords>,
    /// Up to all that were in view before the map zoomed out, so they come after the tiles of
    /// the view.
    pub(in crate::layers::vector::systems::request_system) finer: Vec<WorldTileCoords>,
}

/// The finished tiles that are drawn in the place of those of `targets` that are not.
pub(in crate::layers::vector::systems::request_system) fn stand_ins(
    style: &Style,
    world: &World,
    targets: impl Iterator<Item = WorldTileCoords>,
) -> StandIns {
    let max_zoom = source_max_zoom(style, TileKind::Vector);
    let mut seen = FxHashSet::default();
    let mut found = StandIns::default();
    for coords in targets {
        let Some((coords, _)) = coords.wrapped() else {
            continue;
        };
        let target = clamp_to_max_zoom(coords, max_zoom);
        if !seen.insert(target) || VectorTilesDone.has_tile(target, world) {
            continue;
        }
        let drawn = cover(&VectorTilesDone, target, world, usize::MAX);
        for tile in drawn.map_or_else(Vec::new, |tiles| tiles.into_vec()) {
            let levels = u8::from(target.z).saturating_sub(u8::from(tile.z));
            if levels > COARSEST || !seen.insert(tile) {
                continue;
            }
            if levels > 0 {
                found.coarser.push(tile);
            } else {
                found.finer.push(tile);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
