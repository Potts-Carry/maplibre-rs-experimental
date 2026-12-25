//! What decides a drape's content, as a fingerprint to compare it by.

use std::hash::{Hash, Hasher};

use crate::{coords::WorldTileCoords, terrain::drape_targets::TargetSpec};

/// What of a source tile is on the GPU right now, so a drape redraws when its own tile's
/// content arrives or leaves and not when any other tile's does.
pub(crate) trait SourceContent {
    /// Identity of the uploaded style-layer geometry, or `None` when it has no allocation.
    fn vector_layer_revision(
        &self,
        coords: WorldTileCoords,
        layer_id: crate::style::StyleLayerId,
        cached_revision: u64,
    ) -> Option<u64>;
    /// Revision of the raster binding, or `None` while no texture is uploaded.
    fn raster_revision(&self, coords: WorldTileCoords, layer: &str) -> Option<u64>;
    /// Evaluated paint fingerprint of a non-DEM raster layer (tracks zoom-ramped opacity).
    fn raster_paint_fingerprint(&self, layer: &str) -> Option<u64>;
    /// Identity of the evaluated uniforms used by a DEM-shaded layer.
    fn dem_layer_fingerprint(&self, layer: &str) -> Option<u64>;
}

/// Fingerprint of everything that decides a drape texture's content.
pub(crate) fn fingerprint(
    spec: &TargetSpec,
    content: &impl SourceContent,
    clear: wgpu::Color,
    paint_zoom: f64,
) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    spec.coords.hash(&mut hasher);
    crate::tcs::paint_zoom::drape_paint_zoom(paint_zoom)
        .to_bits()
        .hash(&mut hasher);
    for component in [clear.r, clear.g, clear.b, clear.a] {
        component.to_bits().hash(&mut hasher);
    }
    if let [shape] = spec.shapes.as_slice() {
        hash_shape_spec(shape, content, &mut hasher);
    } else if spec.shapes.len() > 1 {
        let mut shapes: Vec<&crate::terrain::drape_targets::ShapeSpec> =
            spec.shapes.iter().collect();
        shapes.sort_by_key(|shape| shape.source);
        for shape in shapes {
            hash_shape_spec(shape, content, &mut hasher);
        }
    }
    hasher.finish()
}

fn hash_shape_spec(
    shape: &crate::terrain::drape_targets::ShapeSpec,
    content: &impl SourceContent,
    hasher: &mut rustc_hash::FxHasher,
) {
    shape.source.hash(hasher);
    shape.empty_raster_source.is_some().hash(hasher);
    for layer in &shape.vector_layers {
        layer.id.hash(hasher);
        layer.index.hash(hasher);
        layer.coords.hash(hasher);
        content
            .vector_layer_revision(layer.coords, layer.id, layer.content_revision)
            .hash(hasher);
    }
    for (id, index, dem) in &shape.raster_layers {
        id.hash(hasher);
        index.hash(hasher);
        dem.hash(hasher);
        content.raster_revision(shape.source, id).hash(hasher);
        if *dem {
            content.dem_layer_fingerprint(id).hash(hasher);
        } else {
            content.raster_paint_fingerprint(id).hash(hasher);
        }
    }
}
