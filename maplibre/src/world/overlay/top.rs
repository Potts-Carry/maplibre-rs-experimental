//! Draws the host's second mesh at the end of the pass that draws the map's symbols.

use super::pipeline::OverlayGpu;
use crate::{
    render::{
        eventually::Eventually::{self, Initialized},
        tracked_pass::TrackedRenderPass,
        PassDrawHooks, PassHookPoint,
    },
    tcs::world::World,
};

/// Adds the drawing after the symbols. Hooks run in the order their plugins were added.
pub(super) fn register(world: &mut World) {
    world
        .resources
        .get_or_init_mut::<PassDrawHooks>()
        .register_conditional(PassHookPoint::TranslucentPassEnd, has_work, draw);
}

fn gpu(world: &World) -> Option<&OverlayGpu> {
    match world.resources.get::<Eventually<OverlayGpu>>() {
        Some(Initialized(gpu)) => Some(gpu),
        _ => None,
    }
}

fn has_work(world: &World) -> bool {
    gpu(world).is_some_and(OverlayGpu::has_top)
}

fn draw<'w>(pass: &mut TrackedRenderPass<'w>, world: &'w World) {
    if let Some(gpu) = gpu(world) {
        gpu.draw_top(pass);
    }
}
