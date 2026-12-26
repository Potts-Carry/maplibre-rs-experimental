//! Which drapes a frame draws at another resolution, out of what its budget leaves.

use crate::{
    render::memory_budget::MemoryBudget,
    terrain::{
        drape_cache::DrapeState,
        drape_targets::TargetSpec,
        resources::{DrapeTier, TerrainResources},
    },
};

/// Edge in pixels above which a frame draws only so many drapes.
const HI_RES_ABOVE_PX: u32 = 1024;

/// The resolution changes of one frame.
pub(super) struct Resizes {
    memory: MemoryBudget,
    cap_to_1024: bool,
    /// Drapes above [`HI_RES_ABOVE_PX`] the frame may still draw.
    hi_res_left: usize,
}

impl Resizes {
    pub(super) fn new(memory: MemoryBudget, cap_to_1024: bool, hi_res_left: usize) -> Self {
        Self {
            memory,
            cap_to_1024,
            hi_res_left,
        }
    }

    fn tier(&self, rank: usize, prefetch: bool) -> DrapeTier {
        DrapeTier {
            rank,
            prefetch,
            tight_memory: self.memory.is_tight(),
            steep_pitch: self.cap_to_1024,
        }
    }

    fn take_allowance(&mut self, edge_px: u32) -> bool {
        if edge_px <= HI_RES_ABOVE_PX {
            return true;
        }
        let allowed = self.hi_res_left > 0;
        self.hi_res_left = self.hi_res_left.saturating_sub(1);
        allowed
    }

    /// Marks up to `budget` of the drapes that wait for another resolution to be drawn, nearest
    /// first, among those prepared `ahead` of the view or those it shows, and counts them.
    pub(super) fn choose(
        &mut self,
        (specs, states, prefetch): (&[TargetSpec], &[DrapeState], &[bool]),
        ahead: bool,
        budget: usize,
        redraw: &mut [bool],
        terrain: &TerrainResources,
    ) -> usize {
        let mut chosen = 0;
        for (rank, (((spec, state), &is_prefetch), slot)) in specs
            .iter()
            .zip(states)
            .zip(prefetch)
            .zip(redraw)
            .enumerate()
        {
            if chosen >= budget {
                break;
            }
            if *state == DrapeState::Resize
                && is_prefetch == ahead
                && self
                    .take_allowance(terrain.tier_edge_px(spec.coords, self.tier(rank, is_prefetch)))
            {
                *slot = true;
                chosen += 1;
            }
        }
        chosen
    }

    /// Gives the drapes drawn this frame textures of the resolution their tiles want. A tile
    /// drawn for its changed content takes the new resolution along, unless that would be one
    /// full-size drape too many. Returns whether such a tile is left for a later frame.
    pub(super) fn apply(
        &mut self,
        specs: &[TargetSpec],
        (prints, states): (&[u64], &[DrapeState]),
        (prefetch, redraw): (&[bool], &[bool]),
        terrain: &mut TerrainResources,
        device: &wgpu::Device,
    ) -> bool {
        let mut waiting = false;
        for (rank, ((((spec, print), state), &is_prefetch), drawn)) in specs
            .iter()
            .zip(prints)
            .zip(states)
            .zip(prefetch)
            .zip(redraw)
            .enumerate()
        {
            let tier = self.tier(rank, is_prefetch);
            let resized = match state {
                _ if !drawn => false,
                DrapeState::Resize => true,
                DrapeState::Changed => !terrain.drape_fits(spec.coords, tier),
                DrapeState::New | DrapeState::Unchanged | DrapeState::Withheld => false,
            };
            if !resized {
                continue;
            }
            if *state == DrapeState::Changed
                && !self.take_allowance(terrain.tier_edge_px(spec.coords, tier))
            {
                waiting = true;
                continue;
            }
            let keep_spare = !self.memory.is_tight()
                && self
                    .memory
                    .allows_drape_texture(terrain.drape_texture_total());
            terrain.resize_drape(device, spec.coords, *print, tier, keep_spare);
        }
        waiting
    }
}
