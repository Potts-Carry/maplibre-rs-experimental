//! The order in which the height tiles of a set of tiles are asked for.

use rustc_hash::FxHashSet;

use super::{dem_ancestor_coords, missing_dem_fallback};
use crate::{
    coords::WorldTileCoords,
    tcs::tiles::Tiles,
    terrain::{dem::dem_tile_coords, DemTileComponent},
};

pub(super) fn append_ordered_into(
    tiles: impl Iterator<Item = WorldTileCoords>,
    loaded: &Tiles,
    (minzoom, maxzoom): (u8, u8),
    (seen, fine, remaining, out): (
        &mut FxHashSet<WorldTileCoords>,
        &mut Vec<WorldTileCoords>,
        &mut Vec<WorldTileCoords>,
        &mut Vec<WorldTileCoords>,
    ),
) {
    seen.clear();
    fine.clear();
    remaining.clear();
    for coords in tiles {
        if let Some(dem_coords) = dem_tile_coords(coords, minzoom, maxzoom)
            && seen.insert(dem_coords)
        {
            fine.push(dem_coords);
        }
    }
    let ancestor_start = out.len();
    for &coords in fine.iter() {
        let already_loaded = matches!(
            loaded.query::<&DemTileComponent>(coords),
            Some(DemTileComponent::Loaded(_))
        );
        if !already_loaded
            && let Some(parent) = dem_ancestor_coords(coords, minzoom)
            && seen.insert(parent)
        {
            if out.len() - ancestor_start < 4 {
                out.push(parent);
            } else {
                remaining.push(parent);
            }
        }
    }
    out.extend_from_slice(fine);
    out.extend_from_slice(remaining);
    out.extend(
        fine.iter()
            .copied()
            .filter_map(|coords| missing_dem_fallback(loaded, coords, minzoom)),
    );
}
