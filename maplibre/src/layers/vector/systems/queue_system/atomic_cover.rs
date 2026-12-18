//! Bounds coarse fallback overscaling and preserves atomic sibling readiness for unclipped 3D
//! volumes, elevated rims, and terrain overlay lines.

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{
    coords::WorldTileCoords,
    io::tile_sources::TileKind,
    render::tile_view_pattern::WgpuTileViewPattern,
    tcs::tiles::Tiles,
    vector::VectorLayerBucketComponent,
};

/// A 4096-unit tile on a 512-pixel grid has a half-pixel step at two additional zooms. Larger
/// gaps quantize curved airspaces and TFR/SFRA rings to multi-kilometre staircases.
pub(super) const MAX_SHARED_OVERSCALE: u8 = 2;

type ShapeKey = (i32, WorldTileCoords, u32);

/// Returns `true` when `source_z` is within [`MAX_SHARED_OVERSCALE`] levels of `effective_target_z`.
#[inline]
pub(super) fn within_shared_overscale(source_z: u8, effective_target_z: u8) -> bool {
    effective_target_z.saturating_sub(source_z) <= MAX_SHARED_OVERSCALE
}

/// Applies [`within_shared_overscale`] when `source_maxzoom` is known; un-capped sources (such as
/// offline/headless fixtures without an explicit ceiling) stay visible instead of vanishing.
#[inline]
pub(super) fn allows_shared_overscale(
    source_z: u8,
    target_z: u8,
    source_maxzoom: Option<u8>,
) -> bool {
    let Some(max_z) = source_maxzoom else {
        return true;
    };
    within_shared_overscale(source_z, target_z.min(max_z))
}

pub(super) fn admit_overlay_line(
    queued: &mut FxHashSet<(i32, WorldTileCoords, Option<WorldTileCoords>, u32)>,
    wrap: i32,
    coords: WorldTileCoords,
    within: Option<WorldTileCoords>,
    layer_index: u32,
) -> bool {
    queued.insert((wrap, coords, within, layer_index))
}

/// Unmasked faces cannot blend twice over one another. Keep a local parent while its children are
/// incomplete, but never let a distant fallback replace a detailed rim or volume across the view.
#[derive(Default)]
pub(super) struct UnmaskedCover {
    active: FxHashSet<ShapeKey>,
    coarse: FxHashSet<ShapeKey>,
}

impl UnmaskedCover {
    pub(super) fn clear(&mut self) {
        self.active.clear();
        self.coarse.clear();
    }

    pub(super) fn add(&mut self, key: ShapeKey) {
        if !self.active.insert(key) {
            return;
        }
        let (wrap, mut tile, layer) = key;
        let min = u8::from(tile.z).saturating_sub(MAX_SHARED_OVERSCALE);
        while let Some(parent) = tile.get_parent() {
            if u8::from(parent.z) < min && !self.coarse.insert((wrap, parent, layer)) {
                break;
            }
            tile = parent;
        }
    }

    pub(super) fn draws(&self, key: ShapeKey) -> bool {
        if self.coarse.contains(&key) {
            return false;
        }
        let (wrap, mut tile, layer) = key;
        for _ in 0..MAX_SHARED_OVERSCALE {
            let Some(parent) = tile.get_parent() else {
                break;
            };
            let ancestor = (wrap, parent, layer);
            if self.active.contains(&ancestor) && !self.coarse.contains(&ancestor) {
                return false;
            }
            tile = parent;
        }
        true
    }
}

pub(super) fn populate_cover_3d(
    cover_3d: &mut UnmaskedCover,
    tile_view_pattern: &WgpuTileViewPattern,
    buffer_pool_index: &crate::vector::resource::RingIndex,
    sets: (
        &FxHashSet<crate::style::StyleLayerId>,
        &FxHashSet<crate::style::StyleLayerId>,
        &FxHashMap<crate::style::StyleLayerId, u8>,
    ),
    style_zoom: f64,
) {
    let (unclipped_3d_layers, zero_opacity_layers, source_maxzoom_by_layer) = sets;
    if unclipped_3d_layers.is_empty() {
        return;
    }
    for view_tile in tile_view_pattern.iter() {
        let target_z = u8::from(view_tile.coords().z);
        view_tile.render_kind(TileKind::Vector, |shape| {
            let Some(layer_entries) = buffer_pool_index.get_layers(shape.coords()) else {
                return;
            };
            let source_z = u8::from(shape.coords().z);
            for layer_entry in layer_entries {
                let layer_maxzoom = source_maxzoom_by_layer
                    .get(&layer_entry.style_layer_id)
                    .copied();
                let effective_target_z =
                    layer_maxzoom.map_or(target_z, |max_z| target_z.min(max_z));
                if allows_shared_overscale(source_z, target_z, layer_maxzoom)
                    && unclipped_3d_layers.contains(&layer_entry.style_layer_id)
                    && !zero_opacity_layers.contains(&layer_entry.style_layer_id)
                    && layer_entry.style_layer.is_visible_for_tile(
                        style_zoom,
                        source_z,
                        effective_target_z,
                    )
                {
                    cover_3d.add((shape.wrap, shape.coords(), layer_entry.style_layer.index));
                }
            }
        });
    }
}

#[derive(Default)]
pub(super) struct AtomicSiblingWait {
    by_maxzoom: FxHashMap<Option<u8>, FxHashSet<(i32, WorldTileCoords)>>,
}

impl AtomicSiblingWait {
    pub(super) fn rebuild(
        &mut self,
        tiles: &Tiles,
        tile_view_pattern: &WgpuTileViewPattern,
        active_maxzooms: impl Iterator<Item = Option<u8>>,
    ) {
        self.by_maxzoom.clear();
        for maxzoom in active_maxzooms {
            if self.by_maxzoom.contains_key(&maxzoom) {
                continue;
            }
            let incomplete = collect_incomplete_parents(tiles, tile_view_pattern, maxzoom);
            self.by_maxzoom.insert(maxzoom, incomplete);
        }
    }

    #[cfg(test)]
    pub(super) fn set_for_test(
        &mut self,
        maxzoom: Option<u8>,
        set: FxHashSet<(i32, WorldTileCoords)>,
    ) {
        self.by_maxzoom.insert(maxzoom, set);
    }

    #[inline]
    pub(super) fn waits_on_sibling(
        &self,
        maxzoom: Option<u8>,
        wrap: i32,
        target: WorldTileCoords,
        source: WorldTileCoords,
    ) -> bool {
        if source.z < target.z {
            return false;
        }
        let Some(parent) = target.get_parent() else {
            return false;
        };
        self.by_maxzoom
            .get(&maxzoom)
            .is_some_and(|set| set.contains(&(wrap, parent)))
    }
}

pub(super) fn collect_incomplete_parents(
    tiles: &Tiles,
    tile_view_pattern: &WgpuTileViewPattern,
    maxzoom: Option<u8>,
) -> FxHashSet<(i32, WorldTileCoords)> {
    collect_incomplete_from_iter(
        tiles,
        maxzoom,
        tile_view_pattern.iter().map(|view_tile| {
            let target = view_tile.coords();
            let mut shapes = smallvec::SmallVec::<[(i32, WorldTileCoords); 4]>::new();
            view_tile.render_kind(TileKind::Vector, |shape| {
                shapes.push((shape.wrap, shape.coords()));
            });
            (target, shapes)
        }),
    )
}

pub(super) fn collect_incomplete_from_iter<I, S>(
    tiles: &Tiles,
    maxzoom: Option<u8>,
    entries: I,
) -> FxHashSet<(i32, WorldTileCoords)>
where
    I: IntoIterator<Item = (WorldTileCoords, S)>,
    S: IntoIterator<Item = (i32, WorldTileCoords)>,
{
    let mut incomplete = FxHashSet::default();
    for (target, shapes) in entries {
        let Some(parent) = target.get_parent() else {
            continue;
        };
        let target_z = u8::from(target.z);
        let eff_target = maxzoom.map_or(target_z, |m| target_z.min(m));
        let failed = tiles
            .query::<&VectorLayerBucketComponent>(target)
            .is_some_and(|t| t.failed);
        if failed {
            continue;
        }
        let mut has_any = false;
        let mut has_overscaled = false;
        let mut wrap = 0;
        for (w, coords) in shapes {
            has_any = true;
            wrap = w;
            if within_shared_overscale(u8::from(coords.z), eff_target) {
                has_overscaled = true;
            }
        }
        if !has_any || !has_overscaled {
            incomplete.insert((wrap, parent));
        }
    }
    incomplete
}

pub(super) fn push_stencil_clear(
    list: &mut Vec<crate::render::render_phase::LayerItem>,
    index: u32,
    style_layer: crate::style::StyleLayerId,
    coords: WorldTileCoords,
    source_shape: crate::render::tile_view_pattern::ShapeDrawData,
    mask_group: crate::render::render_phase::MaskGroup,
) {
    if list.iter().any(|item| item.style_layer == style_layer) {
        return;
    }
    list.push(crate::render::render_phase::LayerItem {
        projection: crate::render::render_phase::ProjectionBinding::View,
        draw_function: &crate::render::render_phase::DrawState::<
            crate::render::render_phase::LayerItem,
            crate::vector::render_commands::DrawExtrusionStencilClear,
        >::INSTANCE,
        index,
        generate_borders: false,
        style_layer,
        entry_slot: crate::render::render_phase::UNSET_ENTRY_SLOT,
        tile: crate::tcs::tiles::Tile { coords },
        source_shape,
        mask_group,
        draw_kind: crate::render::render_phase::LayerDrawKind::Other,
        run: None,
    });
}
