//! What a worker hands over for each style layer of a vector tile.

use crate::{
    coords::WorldTileCoords,
    render::ShaderVertex,
    tcs::tiles::TileComponent,
    vector::tessellation::{IndexDataType, OverAlignedVertexBuffer},
};

/// Tessellated geometry and paint for one style layer of a source tile, before GPU upload.
pub struct AvailableVectorLayerBucket {
    /// Tile-grid coordinates owning the geometry.
    pub coords: WorldTileCoords,
    /// Layer name inside the vector source tile, distinct from the style layer ID.
    pub source_layer: String,
    /// Style layer whose filter and paint produced this bucket.
    pub style_layer_id: String,
    /// Tile-space geometry with an unpadded draw-index count.
    pub buffer: OverAlignedVertexBuffer<ShaderVertex, IndexDataType>,
    /// Number of vertices contributed by each feature, in tessellation order.
    pub feature_indices: Vec<u32>,
    /// Encoded-sRGB colors with straight alpha, indexed in the same feature order.
    /// Missing entries use the layer's fallback color during upload.
    pub feature_colors: Vec<[f32; 4]>,
    /// The sort key of each feature, in the same order; empty without a sort key.
    pub feature_sort_keys: Vec<f32>,
}

/// Records a source layer without usable tessellated geometry at the requested tile.
pub struct MissingVectorLayerBucket {
    /// Tile-grid coordinates of the unavailable layer.
    pub coords: WorldTileCoords,
    /// Requested layer name inside the vector source.
    pub source_layer: String,
}

/// One worker result; an available bucket may still have empty geometry.
#[cfg_attr(
    target_pointer_width = "64",
    expect(
        clippy::large_enum_variant,
        reason = "AvailableLayer is the dominant hot-path variant; boxing adds a heap allocation per vector layer bucket"
    )
)]
pub enum VectorLayerBucket {
    /// Tessellation and paint data awaiting upload.
    AvailableLayer(AvailableVectorLayerBucket),
    /// No usable geometry was returned for the source layer.
    Missing(MissingVectorLayerBucket),
}

/// Accumulated tile buckets and completion state used to select loading fallbacks.
#[derive(Default)]
pub struct VectorLayerBucketComponent {
    /// Base processing has finished; symbol work may still hold the loading slot.
    pub done: bool,
    /// Source data was unavailable, so this tile must not replace a usable ancestor.
    pub failed: bool,
    /// Worker results, which may arrive before `done` marks base processing complete.
    pub layers: Vec<VectorLayerBucket>,
    /// The zoom the tile was last requested to be magnified to, zero when it was not.
    pub overscaled_zoom: u8,
    /// Cached `(style.revision(), pool.eviction_generation())` when all layers uploaded cleanly.
    pub uploaded_stamp: Option<(u64, u64)>,
}

impl TileComponent for VectorLayerBucketComponent {}
