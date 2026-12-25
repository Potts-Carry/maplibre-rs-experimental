//! Prepares the vertices of one bucket on the terrain, over several frames when it is larger
//! than a frame may prepare.

use super::{
    elevate_span, number, AvailableVectorLayerBucket, DemSampleContext, IndexDataType,
    OverAlignedVertexBuffer, ShaderVertex, StructureKind, StyleLayer,
};
use crate::coords::WorldTileCoords;

/// Most vertices prepared in one frame. Only a single feature larger than this exceeds it.
pub(super) const FRAME_VERTICES: usize = 524_288;

/// A copy of a bucket whose features are prepared up to a cursor. It is published only once
/// every feature is, so no frame shows some buildings of a tile on the ground and others not.
pub(super) struct StagedBuffer {
    buffer: OverAlignedVertexBuffer<ShaderVertex, IndexDataType>,
    next_feature: usize,
    next_vertex: usize,
}

impl StagedBuffer {
    pub(super) fn new(bucket: &AvailableVectorLayerBucket) -> Self {
        Self {
            buffer: OverAlignedVertexBuffer::from_iters(
                bucket.buffer.vertices.iter().copied(),
                bucket.buffer.indices.iter().copied(),
                bucket.buffer.usable_indices,
            ),
            next_feature: 0,
            next_vertex: 0,
        }
    }

    pub(super) fn into_buffer(self) -> OverAlignedVertexBuffer<ShaderVertex, IndexDataType> {
        self.buffer
    }

    /// Prepares whole features of `bucket` while they fit `allowance`, which it reduces, and
    /// returns whether all are done. A feature larger than any frame's allowance is prepared by
    /// a frame that has prepared nothing else yet.
    pub(super) fn advance(
        &mut self,
        coords: WorldTileCoords,
        bucket: &AvailableVectorLayerBucket,
        (layer, kind): (&StyleLayer, StructureKind),
        ctx: &DemSampleContext<'_, '_>,
        allowance: &mut usize,
    ) -> bool {
        let clearance = number(layer, "maplibre-rs:structure-clearance-meters")
            .unwrap_or(6.0)
            .clamp(0.0, 100.0);
        let absolute = number(layer, "maplibre-rs:structure-elevation-meters");
        let sample = ground_sampler(coords, kind, ctx);
        while let Some(count) = bucket.feature_indices.get(self.next_feature) {
            let start = self.next_vertex;
            let end = (start + *count as usize).min(self.buffer.vertices.len());
            let size = end - start;
            if size > *allowance && *allowance < FRAME_VERTICES {
                return false;
            }
            if let Some(feature) = self.buffer.vertices.get_mut(start..end) {
                elevate_span(feature, kind, clearance, absolute, &sample);
            }
            *allowance = allowance.saturating_sub(size);
            self.next_feature += 1;
            self.next_vertex = end;
        }
        true
    }
}

/// Ground height in metres under a position in tile units.
fn ground_sampler<'a>(
    coords: WorldTileCoords,
    kind: StructureKind,
    ctx: &'a DemSampleContext<'_, '_>,
) -> impl Fn([f32; 2]) -> Option<f64> + 'a {
    let inv_scale = 0.5_f64.powi(i32::from(u8::from(coords.z)));
    let tile_x = f64::from(coords.x);
    let tile_y = f64::from(coords.y);
    let inv_extent = 1.0 / 4096.0;
    move |position| {
        let x = (tile_x + f64::from(position[0]) * inv_extent) * inv_scale;
        let y = (tile_y + f64::from(position[1]) * inv_extent) * inv_scale;
        match kind {
            StructureKind::Marker => ctx
                .drawn
                .and_then(|drawn| drawn.elevation_at(ctx.tiles, x, y))
                .or_else(|| ctx.lookup.finest(x, y)),
            _ => ctx.lookup.finest(x, y),
        }
    }
}
