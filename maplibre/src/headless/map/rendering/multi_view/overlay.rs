//! What a host draws over the map in a view slot, and what it asks about its depth.

use super::{HeadlessMap, MultiViewError, ViewSlotId};
use crate::overlay::{DepthProbe, OverlayMesh, ProbeResults};

impl HeadlessMap {
    /// Replaces the host [`OverlayMesh`] drawn inside `slot`, under the map's symbols
    /// (`OverlayPlugin` required).
    pub fn set_view_slot_overlay(
        &mut self,
        slot: ViewSlotId,
        mesh: OverlayMesh,
    ) -> Result<(), MultiViewError> {
        self.slot_mut(slot)?.overlay.set(mesh);
        Ok(())
    }

    /// Replaces the host [`OverlayMesh`] drawn inside `slot` above the map's symbols; see
    /// [`HostOverlay::set_above_symbols`](crate::overlay::HostOverlay::set_above_symbols)
    /// (`OverlayPlugin` required).
    pub fn set_view_slot_overlay_above_symbols(
        &mut self,
        slot: ViewSlotId,
        mesh: OverlayMesh,
    ) -> Result<(), MultiViewError> {
        self.slot_mut(slot)?.overlay.set_above_symbols(mesh);
        Ok(())
    }

    /// Submits [`DepthProbe`]s to be tested against `slot`'s depth buffer (`OverlayPlugin` required).
    pub fn set_view_slot_depth_probes(
        &mut self,
        slot: ViewSlotId,
        probes: Vec<DepthProbe>,
    ) -> Result<u64, MultiViewError> {
        Ok(self.slot_mut(slot)?.overlay.set_probes(probes))
    }

    /// Takes the latest completed [`ProbeResults`] for `slot`, if ready.
    pub fn take_view_slot_depth_probe_results(
        &mut self,
        slot: ViewSlotId,
    ) -> Result<Option<ProbeResults>, MultiViewError> {
        Ok(self.slot_mut(slot)?.overlay.take_answers())
    }
}
