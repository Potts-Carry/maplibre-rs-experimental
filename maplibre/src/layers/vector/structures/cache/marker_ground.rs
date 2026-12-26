//! Which drawn terrain the markers of one tile stand on.

use std::hash::{Hash, Hasher};

use crate::{coords::WorldTileCoords, terrain::coverage::TerrainCoverageIndex};

/// How two tiles lie to each other.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Contact {
    Apart,
    /// They share an edge or a corner, where the drawn ground is stitched.
    Touching,
    Overlapping,
}

/// Compares the tiles in units of the finer one's side, across the antimeridian too.
fn contact(a: WorldTileCoords, b: WorldTileCoords) -> Contact {
    let (a_zoom, b_zoom) = (u32::from(u8::from(a.z)), u32::from(u8::from(b.z)));
    let finest = a_zoom.max(b_zoom);
    let span = |start: i32, zoom: u32| {
        let side = 1_i64 << (finest - zoom);
        (i64::from(start) * side, (i64::from(start) + 1) * side)
    };
    let between = |(a_low, a_high): (i64, i64), (b_low, b_high): (i64, i64)| {
        // Positive where they overlap, zero where they touch.
        a_high.min(b_high) - a_low.max(b_low)
    };
    let world = 1_i64 << finest;
    let (a_x, b_x) = (span(a.x, a_zoom), span(b.x, b_zoom));
    let across = [-world, 0, world]
        .into_iter()
        .map(|turn| between((a_x.0 + turn, a_x.1 + turn), b_x))
        .fold(i64::MIN, i64::max);
    match across.min(between(span(a.y, a_zoom), span(b.y, b_zoom))) {
        1.. => Contact::Overlapping,
        0 => Contact::Touching,
        _ => Contact::Apart,
    }
}

/// Changes with the drawn terrain under and next to `coords`; `None` when `drawn` has none
/// under it, so that no marker of the tile is in sight.
pub(super) fn signature(drawn: &TerrainCoverageIndex, coords: WorldTileCoords) -> Option<u64> {
    let mut is_drawn = false;
    let mut signature = 0_u64;
    for rendered in drawn.rendered_tiles() {
        let contact = contact(rendered, coords);
        if contact == Contact::Apart {
            continue;
        }
        is_drawn |= contact == Contact::Overlapping;
        let mut hash = rustc_hash::FxHasher::default();
        (rendered, drawn.loaded_dem_for(rendered)).hash(&mut hash);
        // The tiles come in no fixed order.
        signature = signature.wrapping_add(hash.finish());
    }
    is_drawn.then_some(signature)
}
