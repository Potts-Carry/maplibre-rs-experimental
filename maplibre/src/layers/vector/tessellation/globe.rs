//! Projection grids shared by vector tiles and inline GeoJSON.

use super::{IndexDataType, ZeroTessellator};
use crate::{
    coords::{WorldTileCoords, ZOOM_BOUNDS},
    projection::globe::subdivision::granularity_for_zoom,
    style::layer::FillExtrusionPaint,
};

impl ZeroTessellator<IndexDataType> {
    pub(crate) fn with_projection_grid(
        self,
        coords: WorldTileCoords,
        globe: bool,
        granularity: u32,
    ) -> Self {
        if !globe {
            return self;
        }
        let zoom = u8::from(coords.z);
        let bound = ZOOM_BOUNDS
            .get(usize::from(zoom))
            .copied()
            .unwrap_or_else(|| 1_u32 << zoom.min(30));
        self.with_globe_subdivision(
            granularity,
            zoom == 0,
            coords.y == 0,
            i64::from(coords.y) == i64::from(bound) - 1,
        )
    }

    pub(crate) fn with_extrusion_grid(
        self,
        coords: WorldTileCoords,
        globe: bool,
        paint: &FillExtrusionPaint,
    ) -> Self {
        let terrain = paint.may_use_vertex_agl();
        if globe {
            // Density is integrated at the base even for a high MSL roof.
            // Coarse chords bury a near-surface mask inside the sphere.
            let zoom = u8::from(coords.z);
            let grid = if paint.is_interior_mask() {
                granularity_for_zoom(512, 32, zoom).min(128)
            } else {
                granularity_for_zoom(128, if terrain { 32 } else { 2 }, zoom)
            };
            self.with_projection_grid(coords, true, grid)
        } else if terrain {
            self.with_globe_subdivision(32, false, false, false)
        } else {
            self
        }
    }
}
