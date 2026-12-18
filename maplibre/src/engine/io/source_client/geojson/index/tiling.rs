//! Vector-tile cutting and empty-tile fast-skip for [`GeoJsonIndex`].

use geozero::mvt::{Message, Tile};
use rstar::AABB;

use super::{
    super::cluster::Clustered,
    line_metrics, simplify, GeoJsonIndex, Geometry, IndexedFeature, Point, TileEncoder, TileWindow,
    EXTENT,
};
use crate::coords::WorldTileCoords;

impl GeoJsonIndex {
    /// Vector tile bytes when `coords` holds at least one encoded feature, else `None`.
    pub fn tile_if_non_empty(&self, coords: WorldTileCoords) -> Option<Vec<u8>> {
        if self.features.is_empty() && self.clustered.is_none() {
            return None;
        }
        let zoom = u32::from(u8::from(coords.z));
        let TileWindow {
            tiles,
            west,
            north,
            bounds,
        } = TileWindow::of(coords);
        let window = AABB::from_corners([bounds[0], bounds[1]], [bounds[2], bounds[3]]);
        let mut hits: Vec<u32> = self
            .tree
            .locate_in_envelope_intersecting(&window)
            .map(|entry| entry.feature)
            .collect();
        if hits.is_empty() && self.clustered.is_none() {
            return None;
        }
        hits.sort_unstable();
        let mut encoder = TileEncoder::default();
        let to_tile = |point: &Point| -> (i32, i32) {
            (
                ((point[0] - west) * tiles * f64::from(EXTENT)).round() as i32,
                ((point[1] - north) * tiles * f64::from(EXTENT)).round() as i32,
            )
        };
        let sq_tol = simplify::squared_world_tolerance(self.tolerance, zoom);
        self.encode_hits(&hits, bounds, sq_tol, &to_tile, &mut encoder);
        self.encode_clusters(zoom, bounds, &to_tile, &mut encoder);
        if encoder.is_empty() {
            return None;
        }
        Some(
            Tile {
                layers: vec![encoder.finish()],
            }
            .encode_to_vec(),
        )
    }

    fn encode_hits(
        &self,
        hits: &[u32],
        bounds: [f64; 4],
        sq_tol: f64,
        to_tile: &impl Fn(&Point) -> (i32, i32),
        encoder: &mut TileEncoder,
    ) {
        for &index in hits {
            let Some(feature) = self.features.get(index as usize) else {
                continue;
            };
            if self.line_metrics && feature.is_line_string {
                for (line_idx, line) in feature.geometry.lines.iter().enumerate() {
                    let line_weights = feature
                        .weights
                        .lines
                        .get(line_idx)
                        .map_or(&[][..], Vec::as_slice);
                    let simplified = simplify::filter_by_importance(line, line_weights, sq_tol);
                    for run in line_metrics::clip_line_with_metrics(&simplified, bounds) {
                        encoder.metric_line(
                            feature,
                            &run.points,
                            run.start_fraction,
                            run.end_fraction,
                            to_tile,
                        );
                    }
                }
            } else {
                let clipped = feature
                    .geometry
                    .simplified_within(&feature.weights, sq_tol, bounds);
                encoder.feature(feature, &clipped, to_tile);
            }
        }
    }

    fn encode_clusters(
        &self,
        zoom: u32,
        bounds: [f64; 4],
        to_tile: &impl Fn(&Point) -> (i32, i32),
        encoder: &mut TileEncoder,
    ) {
        let Some((points, clusters)) = &self.clustered else {
            return;
        };
        for item in clusters.within(zoom.min(24) as u8, bounds) {
            let Some(feature) = (match item {
                Clustered::Point(index, _) => points.get(index).cloned(),
                Clustered::Cluster(position, id, properties) => Some(IndexedFeature {
                    id: Some(id),
                    geometry: Geometry {
                        points: vec![position],
                        ..Geometry::default()
                    },
                    weights: simplify::GeometryWeights::default(),
                    is_line_string: false,
                    properties,
                }),
            }) else {
                continue;
            };
            encoder.feature(&feature, &feature.geometry, to_tile);
        }
    }
}
