//! Reference-render detail-promotion guard, coverage checks, and batch eye target setup.

use cgmath::Matrix4;

use crate::{
    headless::map::HeadlessMap,
    render::{
        camera::EyeFrustum,
        eye_covering::ReferenceDetailMode,
        view_state::ViewStatePadding,
        xr::{EyeTarget, XrEye},
    },
};

pub(super) struct ReferenceModeGuard<'a> {
    pub(super) map: &'a mut HeadlessMap,
    previous: Option<ReferenceDetailMode>,
}

impl<'a> ReferenceModeGuard<'a> {
    pub(super) fn enter(map: &'a mut HeadlessMap) -> Self {
        let previous = map
            .map_context
            .world
            .resources
            .get::<ReferenceDetailMode>()
            .copied();
        map.map_context
            .world
            .resources
            .insert(ReferenceDetailMode(true));
        Self { map, previous }
    }
}

impl Drop for ReferenceModeGuard<'_> {
    fn drop(&mut self) {
        match self.previous {
            Some(prev) => {
                self.map.map_context.world.resources.insert(prev);
            }
            None => {
                self.map
                    .map_context
                    .world
                    .resources
                    .remove::<ReferenceDetailMode>();
            }
        }
    }
}

fn tile_center_mercator(coords: crate::coords::WorldTileCoords) -> Option<(f64, f64)> {
    let scale = 2_f64.powi(i32::from(u8::from(coords.z)));
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    Some((
        (f64::from(coords.x) + 0.5) / scale,
        (f64::from(coords.y) + 0.5) / scale,
    ))
}

pub(super) fn reference_missing_tiles(map: &mut HeadlessMap) -> usize {
    let mut missing = 0usize;
    #[cfg(feature = "raster")]
    if let Ok(regions) = crate::render::eye_covering::raster_source_regions(
        &map.map_context.style,
        &map.map_context.view_state,
        &map.map_context.world,
        ViewStatePadding::Tight,
    ) {
        let resources = map
            .map_context
            .world
            .resources
            .get::<crate::render::eventually::Eventually<crate::raster::resource::RasterResources>>(
            )
            .and_then(|res| match res {
                crate::render::eventually::Eventually::Initialized(res) => Some(res),
                crate::render::eventually::Eventually::Uninitialized => None,
            });
        for (source, tiles) in regions {
            for coords in tiles {
                if !resources.is_some_and(|res| res.covers_tile(&source, coords)) {
                    missing += 1;
                }
            }
        }
    }
    if let Some(dem) = crate::terrain::source::dem_source(&map.map_context.style) {
        let region = crate::terrain::coverage::take_or_compute_tight_terrain_region(
            &map.map_context.style,
            &map.map_context.view_state,
            &mut map.map_context.world,
            dem.tile_size,
        )
        .ok()
        .flatten();
        if let Some(region) = region {
            let index = map
                .map_context
                .world
                .resources
                .get::<crate::terrain::coverage::TerrainCoverageIndex>();
            for coords in region.iter() {
                let Some((mx, my)) = tile_center_mercator(coords) else {
                    continue;
                };
                if !index.is_some_and(|idx| idx.rendered_tile_at(mx, my).is_some()) {
                    missing += 1;
                }
            }
        }
    }
    missing
}

pub(super) fn build_batch_eyes(
    world_from_eyes: &[Matrix4<f64>],
    frustum: EyeFrustum,
    color_array: &wgpu::Texture,
    depth_array: &wgpu::Texture,
) -> Vec<XrEye> {
    world_from_eyes
        .iter()
        .enumerate()
        .map(|(index, &world_from_eye)| {
            let view_desc = wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2),
                base_array_layer: index as u32,
                array_layer_count: Some(1),
                ..Default::default()
            };
            XrEye {
                world_from_eye,
                frustum,
                target: EyeTarget {
                    color: Some(color_array.create_view(&view_desc)),
                    depth: Some(depth_array.create_view(&view_desc)),
                },
            }
        })
        .collect()
}
