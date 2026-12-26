use super::super::HeadlessMap;
use crate::overlay::{DepthProbe, HostOverlay, HostTracks, OverlayMesh, ProbeResults, TrackScene};

impl HeadlessMap {
    /// Asks which of `probes` lie in sight; see [`HostOverlay::set_probes`](crate::overlay::HostOverlay::set_probes).
    pub fn set_depth_probes(&mut self, probes: Vec<DepthProbe>) -> u64 {
        let request = self
            .map_context
            .world
            .resources
            .get_or_init_mut::<HostOverlay>()
            .set_probes(probes);
        crate::render::frame_signals::mark_dirty(&mut self.map_context.world);
        request
    }

    /// The latest answered depth probes, once; see
    /// [`HostOverlay::take_answers`](crate::overlay::HostOverlay::take_answers).
    pub fn depth_probe_results(&mut self) -> Option<ProbeResults> {
        self.map_context
            .world
            .resources
            .get_mut::<HostOverlay>()?
            .take_answers()
    }

    /// Replaces the triangles drawn over the map from the next frame on; see
    /// [`overlay`](crate::overlay). Drawn only when the map has the
    /// [`OverlayPlugin`](crate::overlay::OverlayPlugin).
    pub fn set_overlay(&mut self, mesh: OverlayMesh) {
        self.map_context
            .world
            .resources
            .get_or_init_mut::<HostOverlay>()
            .set(mesh);
        crate::render::frame_signals::mark_dirty(&mut self.map_context.world);
    }

    /// Replaces the triangles drawn above the map's symbols from the next frame on; see
    /// [`HostOverlay::set_above_symbols`](crate::overlay::HostOverlay::set_above_symbols).
    pub fn set_overlay_above_symbols(&mut self, mesh: OverlayMesh) {
        self.map_context
            .world
            .resources
            .get_or_init_mut::<HostOverlay>()
            .set_above_symbols(mesh);
        crate::render::frame_signals::mark_dirty(&mut self.map_context.world);
    }

    /// Replaces the non-tiled geodesic polylines and waypoint/nadir markers drawn in
    /// [`OVERLAY_PASS`](crate::overlay::OVERLAY_PASS). Does not modify `Style` or invalidate
    /// terrain drapes, and only marks the map dirty when `scene` changed.
    pub fn set_tracks(&mut self, scene: TrackScene) {
        let changed = self
            .map_context
            .world
            .resources
            .get_or_init_mut::<HostTracks>()
            .set(scene);
        if changed {
            crate::render::frame_signals::mark_dirty(&mut self.map_context.world);
        }
    }

    /// Clears all host track polylines and markers rendered in `OVERLAY_PASS`.
    pub fn clear_tracks(&mut self) {
        if let Some(tracks) = self.map_context.world.resources.get_mut::<HostTracks>() {
            if tracks.clear() {
                crate::render::frame_signals::mark_dirty(&mut self.map_context.world);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn style_revision(&self) -> u64 {
        self.map_context.style.revision()
    }
}
