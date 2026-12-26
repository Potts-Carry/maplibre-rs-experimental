#![allow(clippy::expect_used)]

use super::FinishedPasses;

async fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions::default())
        .await
        .ok()?;
    adapter
        .request_device(&wgpu::DeviceDescriptor::default())
        .await
        .ok()
}

/// More passes than threads, so that some wait for others.
const PASSES: u32 = 24;

/// Each pass overwrites one cell with its number and logs what the cell held before.
#[test]
fn passes_finished_elsewhere_run_in_recording_order() {
    futures::executor::block_on(async {
        let Some((device, queue)) = device().await else {
            return;
        };
        let numbers: Vec<u32> = (1..=PASSES).collect();
        let size = u64::from(PASSES) * 4;
        let source = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size,
            usage: wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        source
            .get_mapped_range_mut(..)
            .expect("mapped at creation")
            .copy_from_slice(bytemuck::cast_slice(&numbers));
        source.unmap();
        let buffer = |size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let cell = buffer(
            4,
            wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        );
        let log = buffer(
            size,
            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        );

        let mut encoder = device.create_command_encoder(&Default::default());
        let mut passes = FinishedPasses::default();
        for pass in 0..u64::from(PASSES) {
            encoder.copy_buffer_to_buffer(&cell, 0, &log, pass * 4, 4);
            encoder.copy_buffer_to_buffer(&source, pass * 4, &cell, 0, 4);
            passes.hand_over(&device, &mut encoder);
        }
        queue.submit(passes.finish(encoder));

        log.map_async(wgpu::MapMode::Read, .., |result| {
            result.expect("the log can be read")
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the passes ran");
        let logged = log.get_mapped_range(..).expect("mapped").to_vec();
        let before: Vec<u32> = (0..PASSES).collect();
        assert_eq!(bytemuck::cast_slice::<u8, u32>(&logged), before);
    });
}

/// A device without a handler of its own panics on an invalid command. That must reach the
/// frame's thread, not end one of the pool's.
#[test]
fn an_invalid_pass_is_reported_on_the_frames_thread() {
    let caught = std::panic::catch_unwind(|| {
        futures::executor::block_on(async {
            let (device, _queue) = device().await?;
            let small = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 4,
                usage: wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.clear_buffer(&small, 0, Some(64));
            let mut passes = FinishedPasses::default();
            passes.hand_over(&device, &mut encoder);
            Some(passes.finish(encoder).len())
        })
    });
    // `None` is a machine without a graphics device.
    assert!(matches!(caught, Err(_) | Ok(None)), "{caught:?}");
}
