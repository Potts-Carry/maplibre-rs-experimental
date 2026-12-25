//! Filter layers before cloning their expression trees for tile workers.

use std::collections::{BTreeMap, BTreeSet};

use super::{resolve_layer_source, SourceLayerGroup, SourceType, Style, StyleLayer, TileKind};
use crate::style::source::GEOJSON_LAYER;

pub(crate) fn matching_groups(
    style: &Style,
    kind: TileKind,
    include: impl Fn(&StyleLayer, Option<&str>) -> bool,
) -> Vec<SourceLayerGroup> {
    let mut groups: BTreeMap<Option<&str>, SourceLayerGroup> = BTreeMap::new();
    for layer in style
        .layers
        .iter()
        .filter(|l| kind.accepts_layer(l) && !l.is_hidden())
    {
        let name = layer.source.as_deref();
        if let Some(group) = groups.get_mut(&name) {
            if include(layer, name) {
                push_layer(group, layer);
            }
            continue;
        }
        let Some((key, source, declared)) = resolve_layer_source(style, kind, layer) else {
            continue;
        };
        if !include(layer, key.as_deref()) {
            continue;
        }
        // Unresolvable declarations use the default group and its zoom range.
        let declared = key.as_ref().and(declared);
        let group = groups
            .entry(key.as_ref().and(name))
            .or_insert_with(|| SourceLayerGroup {
                source_name: key,
                source,
                layers: Vec::new(),
                min_zoom: declared.and_then(|s| kind.min_zoom_of(s)),
                max_zoom: declared.and_then(|s| kind.max_zoom_of(s)),
                bounds: declared.and_then(|s| kind.bounds_of(s)),
            });
        push_layer(group, layer);
    }
    groups.into_values().collect()
}

/// The names of the sources that [`matching_groups`] groups the layers by, or `None` if some
/// layers draw the crate's default source, which has none.
pub(crate) fn source_names(style: &Style, kind: TileKind) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    for layer in style
        .layers
        .iter()
        .filter(|layer| kind.accepts_layer(layer) && !layer.is_hidden())
    {
        if layer
            .source
            .as_ref()
            .is_some_and(|name| names.contains(name))
        {
            continue;
        }
        if let Some((name, _, _)) = resolve_layer_source(style, kind, layer) {
            names.insert(name?);
        }
    }
    Some(names.into_iter().collect())
}

fn push_layer(group: &mut SourceLayerGroup, layer: &StyleLayer) {
    let mut layer = layer.clone();
    if matches!(group.source, SourceType::GeoJson(_)) && layer.source_layer.is_none() {
        layer.source_layer = Some(GEOJSON_LAYER.to_owned());
    }
    group.layers.push(layer);
}
