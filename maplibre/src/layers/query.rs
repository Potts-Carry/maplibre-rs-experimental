//! Features under a screen point or box, as GL JS `queryRenderedFeatures`.
//!
//! Symbols come from the latest placement pass. Fill, line, circle, heatmap and extrusion features
//! come from the geometry index each worker builds for a tile and are evaluated against the live
//! style across flat Mercator, 3D terrain, and 3D globe / transition projections.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    render::{resolved_view::ResolvedFrameView, view_state::ViewState},
    sdf::query::{
        query_rendered_symbols_with_elevation, QueryError, QueryGeometry, QueryOptions,
        RenderedSymbol,
    },
    style::Style,
    tcs::world::World,
};

mod circle;
mod collect;
mod extrusion;
mod globe;
mod ground;
mod occlusion;
mod order;
mod overzoomed;
mod surface;
mod tiles;

use order::{in_drawing_order, Candidate};

pub use crate::style::feature_state::QueriedFeatureId;

fn source_promote_property<'a>(
    style: &'a Style,
    source: Option<&str>,
    source_layer: &str,
) -> Option<&'a str> {
    let promote = match style.sources.get(source?)? {
        crate::style::source::Source::Vector(v) => v.promote_id.as_ref()?,
        crate::style::source::Source::GeoJson(g) => g.promote_id.as_ref()?,
        _ => return None,
    };
    promote.property_for(Some(source_layer))
}

/// A feature drawn by a style layer, in the shape of GL JS `MapGeoJSONFeature`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QueriedFeature {
    /// Style layer id.
    pub layer: String,
    /// Style source id.
    pub source: Option<String>,
    /// Layer inside the source.
    pub source_layer: String,
    /// The feature's id (numeric or string, respecting `promoteId`).
    pub id: Option<QueriedFeatureId>,
    /// The feature's attributes.
    pub properties: BTreeMap<String, serde_json::Value>,
    /// Runtime `feature-state` entries currently assigned to this feature.
    pub state: BTreeMap<String, serde_json::Value>,
    /// `Point` for a symbol, `Polygon` for a fill and `LineString` for a line.
    pub geometry_type: &'static str,
    /// The rendered text of a symbol.
    pub text: Option<String>,
}

impl From<RenderedSymbol> for QueriedFeature {
    fn from(symbol: RenderedSymbol) -> Self {
        Self {
            layer: symbol.layer,
            source: symbol.source,
            source_layer: symbol.source_layer,
            id: symbol.id.map(QueriedFeatureId::Number),
            properties: symbol.properties,
            state: symbol.state,
            geometry_type: symbol.geometry_type.name(),
            text: Some(symbol.text),
        }
    }
}

pub(crate) use crate::style::feature_state::extract_source_properties as source_properties;

/// Features under `geometry`, topmost style layer first, across flat Mercator, 3D terrain, and
/// 3D globe / Mercator-to-globe transition views.
///
/// Symbols use their screen placement; vector layers use the per-tile [`crate::io::geometry_index::GeometryIndex`]
/// and resolve surface intersections through [`ResolvedFrameView`](crate::render::ResolvedFrameView). A point in the sky or beyond
/// the globe limb returns nothing.
pub fn query_rendered_features(
    world: &World,
    style: &Style,
    view_state: &ViewState,
    geometry: QueryGeometry,
    options: &QueryOptions,
) -> Result<Vec<QueriedFeature>, QueryError> {
    crate::tcs::geometry_index::register_mvt_materializer(
        crate::io::vector_tile::index_mvt_bytes_rescaled,
    );
    let symbols = query_rendered_symbols_with_elevation(world, style, geometry, options)?;
    let terrain_view = ResolvedFrameView::get_or_resolve(world, style, view_state)
        .ok()
        .and_then(|resolved| {
            let terrain_index = surface::resolve_terrain_index(world, style, &resolved)?;
            (!terrain_index.is_empty()).then_some((resolved, terrain_index))
        });
    let mut found: Vec<(u32, Option<f64>, QueriedFeature)> = symbols
        .into_iter()
        .filter(|(_, mercator, elevation)| {
            let Some((resolved, terrain_index)) = &terrain_view else {
                return true;
            };
            let world_pt = [
                mercator[0] * resolved.world_size,
                mercator[1] * resolved.world_size,
            ];
            let Some(projected) = resolved.project_world_point(world_pt, *elevation) else {
                return false;
            };
            let ctx = occlusion::OcclusionContext {
                view_state,
                world,
                resolved,
                terrain_index: Some(terrain_index.as_ref()),
            };
            !occlusion::is_standing_point_occluded(ctx, &projected)
        })
        .map(|(symbol, _, _)| {
            let index = style
                .layers
                .iter()
                .find(|layer| layer.id == symbol.layer)
                .map_or(0, |layer| layer.index);
            let mut feature = QueriedFeature::from(symbol);
            if let Some(prop) =
                source_promote_property(style, feature.source.as_deref(), &feature.source_layer)
            {
                feature.id = feature
                    .properties
                    .get(prop)
                    .and_then(QueriedFeatureId::from_json);
            }
            (index, None, feature)
        })
        .collect();
    found.extend(collect::vector_features(
        world, style, view_state, geometry, options,
    )?);
    Ok(in_drawing_order(found))
}

fn project_with_resolved(
    world: &World,
    resolved: &ResolvedFrameView,
    terrain_index: Option<&crate::terrain::coverage::TerrainCoverageIndex>,
    loc: crate::coords::LatLon,
    elevation_meters: Option<f64>,
) -> Option<[f64; 2]> {
    if !loc.latitude.is_finite() || !loc.longitude.is_finite() {
        return None;
    }
    let world_pt = surface::lat_lon_to_world(loc, resolved.world_size);
    let elevation = match elevation_meters {
        Some(elev) if elev.is_finite() => elev,
        Some(_) => return None,
        None => surface::sample_ground_elevation(world, resolved, terrain_index, world_pt),
    };
    let projected = resolved.project_world_point(world_pt, elevation)?;
    (projected.window[0].is_finite() && projected.window[1].is_finite()).then_some(projected.window)
}

/// Projects geographic `loc` (at explicit `elevation_meters` or sampled ground) to CSS pixels.
pub fn project_lat_lon(
    world: &World,
    style: &Style,
    view_state: &ViewState,
    loc: crate::coords::LatLon,
    elevation_meters: Option<f64>,
) -> Option<[f64; 2]> {
    let resolved = ResolvedFrameView::get_or_resolve(world, style, view_state).ok()?;
    let terrain_index = surface::resolve_terrain_index(world, style, &resolved);
    project_with_resolved(
        world,
        &resolved,
        terrain_index.as_deref(),
        loc,
        elevation_meters,
    )
}

/// Batch-projects geographic locations into CSS pixels while resolving the view/terrain once.
pub fn project_lat_lons(
    world: &World,
    style: &Style,
    view_state: &ViewState,
    locs: &[crate::coords::LatLon],
    elevation_meters: Option<f64>,
) -> Vec<Option<[f64; 2]>> {
    let Ok(resolved) = ResolvedFrameView::get_or_resolve(world, style, view_state) else {
        return vec![None; locs.len()];
    };
    let terrain_index = surface::resolve_terrain_index(world, style, &resolved);
    locs.iter()
        .map(|&loc| {
            project_with_resolved(
                world,
                &resolved,
                terrain_index.as_deref(),
                loc,
                elevation_meters,
            )
        })
        .collect()
}

/// Unprojects CSS-pixel `pixel` onto the rendered ground surface (Mercator, terrain, or globe).
pub fn unproject_pixel(
    world: &World,
    style: &Style,
    view_state: &ViewState,
    pixel: [f64; 2],
) -> Option<crate::coords::LatLon> {
    if !pixel[0].is_finite() || !pixel[1].is_finite() {
        return None;
    }
    let resolved = ResolvedFrameView::get_or_resolve(world, style, view_state).ok()?;
    let terrain_index = surface::resolve_terrain_index(world, style, &resolved);
    let world_pt = surface::unproject_screen_pixel(
        world,
        view_state,
        &resolved,
        terrain_index.as_deref(),
        pixel,
    )?;
    let ws = resolved.world_size;
    if !ws.is_finite() || ws <= 0.0 {
        return None;
    }
    let mx = (world_pt[0] / ws).rem_euclid(1.0);
    let my = (world_pt[1] / ws).clamp(0.0, 1.0);
    let loc = crate::coords::LatLon::from_mercator(cgmath::Point2::new(mx, my));
    let lon = (loc.longitude + 180.0).rem_euclid(360.0) - 180.0;
    Some(crate::coords::LatLon::new(loc.latitude, lon))
}

impl crate::context::MapContext {
    /// Features under a point or box, topmost first; see [`query_rendered_features`].
    pub fn query_rendered_features(
        &self,
        geometry: QueryGeometry,
        options: &QueryOptions,
    ) -> Result<Vec<QueriedFeature>, QueryError> {
        query_rendered_features(
            &self.world,
            &self.style,
            &self.view_state,
            geometry,
            options,
        )
    }

    /// Projects geographic `loc` into CSS pixels; see [`project_lat_lon`].
    pub fn project_lat_lon(
        &self,
        loc: crate::coords::LatLon,
        elevation_meters: Option<f64>,
    ) -> Option<[f64; 2]> {
        project_lat_lon(
            &self.world,
            &self.style,
            &self.view_state,
            loc,
            elevation_meters,
        )
    }

    /// Batch-projects geographic locations into CSS pixels; see [`project_lat_lons`].
    pub fn project_lat_lons(
        &self,
        locs: &[crate::coords::LatLon],
        elevation_meters: Option<f64>,
    ) -> Vec<Option<[f64; 2]>> {
        project_lat_lons(
            &self.world,
            &self.style,
            &self.view_state,
            locs,
            elevation_meters,
        )
    }

    /// Unprojects CSS pixels onto the ground surface; see [`unproject_pixel`].
    pub fn unproject_pixel(&self, pixel: [f64; 2]) -> Option<crate::coords::LatLon> {
        unproject_pixel(&self.world, &self.style, &self.view_state, pixel)
    }
}

#[cfg(test)]
mod tests;
