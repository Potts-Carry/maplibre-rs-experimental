//! Finds the data and the paint of a symbol style layer.

use crate::{
    coords::WorldTileCoords,
    sdf::{SymbolLayerData, SymbolLayersDataComponent},
    style::{
        layer::{LayerPaint, SymbolPaint},
        Style,
    },
    tcs::world::World,
};

pub(super) fn resolve_layer<'a>(
    world: &'a World,
    coords: WorldTileCoords,
    style_layer_id: &str,
) -> Option<&'a SymbolLayerData> {
    world
        .tiles
        .query::<&SymbolLayersDataComponent>(coords)?
        .layers
        .iter()
        .find(|layer| layer.style_layer_id == style_layer_id)
}

pub(super) fn resolve_paint_by_idx(style: &Style, idx: Option<usize>) -> Option<&SymbolPaint> {
    style.layers.get(idx?).and_then(|l| match l.paint.as_ref() {
        Some(LayerPaint::Symbol(paint)) => Some(paint),
        _ => None,
    })
}
