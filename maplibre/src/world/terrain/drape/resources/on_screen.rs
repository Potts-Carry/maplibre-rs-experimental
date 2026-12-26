//! Drape resolutions that follow the pixels a tile covers on screen.

use rustc_hash::FxHashMap;

use super::{resize::DrapeTier, TerrainResources, MIN_DRAPE_SIZE};
use crate::coords::WorldTileCoords;

/// Edge in pixels above which only the tiles that need it most get their resolution.
const LARGE_PX: u32 = 1024;
/// Tiles of a view that may ask for more than [`LARGE_PX`].
const MOST_LARGE: usize = if cfg!(target_arch = "wasm32") { 6 } else { 12 };

/// What decides the resolution of a tile's drape.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileDetail {
    /// Screen pixels the tile's edge spans at its nearest point.
    pub(crate) screen_px: f64,
    /// Pixels its imagery has along the edge; `None` when vector layers, which have no pixels
    /// of their own, are drawn into the drape.
    pub(crate) source_px: Option<f64>,
}

impl TileDetail {
    /// The next power of two that enlarges the drape by no more than half an octave on screen,
    /// and holds no more pixels than its imagery.
    fn edge_px(self, largest: u32) -> u32 {
        let wanted = self.screen_px * std::f64::consts::FRAC_1_SQRT_2;
        let wanted = self.source_px.map_or(wanted, |source| wanted.min(source));
        // The cast saturates, so that no distance makes the power of two overflow.
        let least = (wanted.ceil() as u32).min(largest);
        least
            .next_power_of_two()
            .min(largest)
            .max(MIN_DRAPE_SIZE.min(largest))
    }
}

/// The drape edge each tile of a view wants.
pub(super) fn edges(details: &[TileDetail], largest: u32) -> Vec<u32> {
    let mut edges: Vec<u32> = details
        .iter()
        .map(|detail| detail.edge_px(largest))
        .collect();
    let mut large: Vec<(f64, &mut u32)> = details
        .iter()
        .map(|detail| detail.screen_px)
        .zip(&mut edges)
        .filter(|(_, edge)| **edge > LARGE_PX)
        .collect();
    large.sort_by(|left, right| right.0.total_cmp(&left.0));
    for (_, edge) in large.into_iter().skip(MOST_LARGE) {
        *edge = LARGE_PX;
    }
    edges
}

/// Edge in pixels a drape of `tier` is drawn at, for a tile that wants `wanted` where that is
/// known. It is never above what the tile wants, so that it never exceeds [`most_edge`].
pub(super) fn tier_edge(wanted: Option<u32>, drape_size: u32, tier: DrapeTier) -> u32 {
    let by_rank = super::drapes::tier_drape_size_for(
        drape_size,
        tier.rank,
        (tier.prefetch, tier.tight_memory, tier.steep_pitch),
    );
    match wanted {
        None => by_rank,
        Some(edge) if tier.tight_memory || tier.prefetch => edge.min(by_rank),
        Some(edge) if tier.steep_pitch => edge.min(1024),
        Some(edge) => edge,
    }
}

/// The largest edge a drape keeps. Drapes sized by their tile's pixels shrink again once they
/// are more than twice as large as wanted, so that a flight leaves no trail of large ones.
fn most_edge(wanted: Option<u32>, drape_size: u32) -> u32 {
    wanted.map_or(drape_size, |edge| edge.saturating_mul(2).min(drape_size))
}

impl TerrainResources {
    /// Sets the detail of the active view's tiles. Without tiles, drapes are sized by their
    /// place in the frame's order.
    pub(crate) fn set_tile_details(&mut self, tiles: &[WorldTileCoords], details: &[TileDetail]) {
        let edges = edges(details, self.drape_size);
        self.on_screen_edges.clear();
        self.on_screen_edges
            .extend(tiles.iter().copied().zip(edges));
    }

    /// The edge the tile's drape wants for the pixels it covers, when those are known.
    pub(crate) fn on_screen_edge_px(&self, coords: WorldTileCoords) -> Option<u32> {
        self.on_screen_edges.get(&coords).copied()
    }

    /// The largest edge the tile's drape keeps.
    pub(super) fn most_edge_px(&self, coords: WorldTileCoords) -> u32 {
        most_edge(self.on_screen_edge_px(coords), self.drape_size)
    }
}

/// Drape edges by tile, for the active view.
pub(super) type OnScreenEdges = FxHashMap<WorldTileCoords, u32>;

#[cfg(test)]
mod tests {
    use super::{edges, most_edge, tier_edge, DrapeTier, TileDetail, MOST_LARGE};

    fn vector(screen_px: f64) -> TileDetail {
        TileDetail {
            screen_px,
            source_px: None,
        }
    }

    #[test]
    fn a_drape_follows_the_pixels_of_its_tile_and_not_its_place() {
        let tiles = [40.0, 300.0, 700.0, 1400.0, 1500.0, 9000.0].map(vector);
        assert_eq!(edges(&tiles, 2048), [256, 256, 512, 1024, 2048, 2048]);
    }

    #[test]
    fn a_drape_stays_within_the_size_of_the_map() {
        assert_eq!(edges(&[0.0, f64::INFINITY].map(vector), 1024), [256, 1024]);
        assert_eq!(edges(&[vector(9000.0)], 128), [128]);
    }

    #[test]
    fn a_drape_holds_no_more_pixels_than_its_imagery() {
        let imagery = |source_px| TileDetail {
            screen_px: 9000.0,
            source_px: Some(source_px),
        };
        let tiles = [32.0, 512.0, 1024.0, 4096.0].map(imagery);
        assert_eq!(edges(&tiles, 2048), [256, 512, 1024, 2048]);
    }

    #[test]
    fn a_drape_drawn_for_any_tier_is_one_its_tile_keeps() {
        for wanted in [None, Some(256), Some(512), Some(1024), Some(2048)] {
            for rank in [0, 4, 8, 14, 18, 36] {
                for flags in 0..8 {
                    let tier = DrapeTier {
                        rank,
                        prefetch: flags & 1 != 0,
                        tight_memory: flags & 2 != 0,
                        steep_pitch: flags & 4 != 0,
                    };
                    let drawn = tier_edge(wanted, 2048, tier);
                    assert!(
                        drawn <= most_edge(wanted, 2048),
                        "{drawn} px for {wanted:?} at {rank}, {flags}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_memory_never_enlarges_a_drape() {
        let tight = DrapeTier {
            rank: 0,
            prefetch: false,
            tight_memory: true,
            steep_pitch: false,
        };
        assert_eq!(tier_edge(Some(256), 2048, tight), 256);
        assert_eq!(tier_edge(Some(2048), 2048, tight), 1024);
        assert_eq!(tier_edge(None, 2048, tight), 1024);
    }

    #[test]
    fn only_the_tiles_that_need_it_most_get_the_largest_drapes() {
        let tiles: Vec<_> = (0..40)
            .map(|tile| vector(2000.0 + f64::from(tile)))
            .collect();
        let edges = edges(&tiles, 2048);
        assert!(edges
            .iter()
            .rev()
            .take(MOST_LARGE)
            .all(|edge| *edge == 2048));
        assert!(edges
            .iter()
            .rev()
            .skip(MOST_LARGE)
            .all(|edge| *edge == 1024));
    }
}
