//! Finishes command encoders on threads of their own while the frame records its next passes.
//!
//! wgpu checks and encodes recorded commands when an encoder is finished. That takes longer
//! than recording them, and the passes of a frame do not depend on each other there.
//!
//! Error scopes of wgpu belong to one thread. An error in a pass that was finished here
//! reaches the device's error handler, not a scope that is open on the frame's thread.

#![deny(missing_docs)]

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
#[cfg(not(target_arch = "wasm32"))]
mod threads;

/// The encoders of a frame that are done recording, in the order they are submitted.
#[derive(Default)]
pub(crate) struct FinishedPasses {
    #[cfg(not(target_arch = "wasm32"))]
    handed_over: Option<threads::Batch>,
}

impl FinishedPasses {
    /// Has the commands recorded in `encoder` finished elsewhere and starts it anew. Without
    /// threads to spare, the encoder goes on recording.
    pub(crate) fn hand_over(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(pool) = threads::pool() {
            let next = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let recorded = std::mem::replace(encoder, next);
            self.handed_over
                .get_or_insert_with(threads::Batch::default)
                .add(pool, recorded);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (self, device, encoder);
    }

    /// Finishes `last` and waits for the others: every command buffer in recording order.
    pub(crate) fn finish(self, last: wgpu::CommandEncoder) -> Vec<wgpu::CommandBuffer> {
        let last = last.finish();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut buffers = self
                .handed_over
                .map_or_else(Vec::new, threads::Batch::finished);
            buffers.push(last);
            buffers
        }
        #[cfg(target_arch = "wasm32")]
        vec![last]
    }
}
