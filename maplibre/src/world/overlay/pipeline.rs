//! The overlay's pipeline and the buffers holding the host's mesh.

use wgpu::util::BufferInitDescriptor;

use super::{
    tracks::{collect_track_meshes, HostTracks, TrackMeshes, TrackViewKey},
    HostOverlay, OverlayMesh, OverlayVertex,
};
use crate::{
    context::MapContext,
    render::{
        eventually::Eventually, settings::Msaa, tracked_pass::TrackedRenderPass,
        upload_queue::UploadQueue, RenderResources, Renderer,
    },
    schedule::system::{SystemError, SystemResult},
    style::Style,
    tcs::world::World,
    window::PhysicalSize,
};

const SHADER: &str = include_str!(concat!(
    env!("OUT_DIR"),
    "/wgsl/engine/render/gpu/shaders/overlay.wgsl"
));

/// Share by which a vertex's or probe's reversed-Z depth is raised before it is tested against
/// the frame's depth. That brings it nearer by about `DEPTH_BIAS * (1 - distance / far)` of
/// its distance from the camera: the full share close to the camera, less towards the far
/// plane. Overlay lines are straight chords between points on the ground, a few pixels apart,
/// so over a convex slope they run a little under the drawn surface; this keeps them from
/// hiding what lies on the ground, while a ridge hides what lies behind it by far more.
pub const DEPTH_BIAS: f32 = 0.01;

/// The mesh last uploaded: its reusable buffers, capacities, index count, and revision.
struct MeshBuffers {
    vertices: wgpu::Buffer,
    vertex_capacity: u64,
    indices: wgpu::Buffer,
    index_capacity: u64,
    count: u32,
    revision: u64,
}

impl Drop for MeshBuffers {
    fn drop(&mut self) {
        self.vertices.destroy();
        self.indices.destroy();
    }
}

const MIN_OVERLAY_BUFFER_BYTES: u64 = 4096;

/// What the overlay pass draws with.
pub(crate) struct OverlayGpu {
    pipeline: wgpu::RenderPipeline,
    occluded_pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    viewport: wgpu::Buffer,
    size: Option<(u32, u32)>,
    mesh: Option<MeshBuffers>,
    occluded_mesh: Option<MeshBuffers>,
    top_mesh: Option<MeshBuffers>,
    last_track_key: Option<TrackViewKey>,
    last_overlay_rev: Option<u64>,
}

impl Drop for OverlayGpu {
    fn drop(&mut self) {
        self.mesh = None;
        self.occluded_mesh = None;
        self.top_mesh = None;
        self.viewport.destroy();
    }
}

fn overlay_viewport_binding(
    device: &wgpu::Device,
    queue: &UploadQueue,
) -> (wgpu::Buffer, wgpu::BindGroupLayout, wgpu::BindGroup) {
    let viewport = queue.create_buffer_init(
        device,
        &BufferInitDescriptor {
            label: Some("overlay viewport"),
            contents: bytemuck::cast_slice(&[1.0_f32, 1.0, DEPTH_BIAS, 0.0]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        },
    );
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("overlay"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("overlay"),
        layout: &layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: viewport.as_entire_binding(),
        }],
    });
    (viewport, layout, bind_group)
}

fn overlay_render_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
    depth_format: wgpu::TextureFormat,
    samples: u32,
    depth_compare: wgpu::CompareFunction,
    label: &str,
) -> wgpu::RenderPipeline {
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(label),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    let module =
        crate::render::resource::create_shader_module_from_wgsl(device, Some(label), SHADER);
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<OverlayVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32, 2 => Float32x4],
            })],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        // Tested against the map's reversed-Z depth buffer, never written.
        depth_stencil: Some(wgpu::DepthStencilState {
            format: depth_format,
            depth_write_enabled: Some(false),
            depth_compare: Some(depth_compare),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState {
            count: samples,
            ..Default::default()
        },
        multiview_mask: None,
        cache: None,
    })
}

impl OverlayGpu {
    fn new(
        device: &wgpu::Device,
        queue: &UploadQueue,
        format: wgpu::TextureFormat,
        depth_format: wgpu::TextureFormat,
        samples: u32,
    ) -> Self {
        let (viewport, layout, bind_group) = overlay_viewport_binding(device, queue);
        let pipeline = overlay_render_pipeline(
            device,
            &layout,
            format,
            depth_format,
            samples,
            wgpu::CompareFunction::GreaterEqual,
            "overlay",
        );
        let occluded_pipeline = overlay_render_pipeline(
            device,
            &layout,
            format,
            depth_format,
            samples,
            wgpu::CompareFunction::Less,
            "overlay_occluded",
        );
        Self {
            pipeline,
            occluded_pipeline,
            bind_group,
            viewport,
            size: None,
            mesh: None,
            occluded_mesh: None,
            top_mesh: None,
            last_track_key: None,
            last_overlay_rev: None,
        }
    }

    /// Tells the shader the render target's size when it changes.
    fn set_size(&mut self, queue: &UploadQueue, size: &PhysicalSize) {
        let wanted = (size.width(), size.height());
        if self.size == Some(wanted) {
            return;
        }
        let data = [wanted.0 as f32, wanted.1 as f32, DEPTH_BIAS, 0.0];
        queue.write_buffer(&self.viewport, 0, bytemuck::cast_slice(&data));
        self.size = Some(wanted);
    }

    /// Uploads `mesh` into a reusable [`MeshBuffers`] slot.
    fn upload_mesh_into(
        slot: &mut Option<MeshBuffers>,
        device: &wgpu::Device,
        queue: &UploadQueue,
        mesh: &OverlayMesh,
        rev: u64,
        label: &str,
    ) {
        // Whole triangles only: a trailing partial triangle would read past the mesh.
        let count = mesh.indices.len() - mesh.indices.len() % 3;
        if mesh.vertices.is_empty() || count == 0 {
            if let Some(existing) = slot.as_mut() {
                existing.count = 0;
                existing.revision = rev;
            }
            return;
        }
        let v_bytes: &[u8] = bytemuck::cast_slice(&mesh.vertices);
        let i_bytes: &[u8] = bytemuck::cast_slice(mesh.indices.get(..count).unwrap_or_default());
        let grow = |needed: usize| -> u64 {
            (needed as u64)
                .max(MIN_OVERLAY_BUFFER_BYTES)
                .checked_next_power_of_two()
                .unwrap_or(needed as u64)
        };
        let alloc = |suffix, capacity: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("{label} {suffix}")),
                size: capacity,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let buffers = match slot.as_mut() {
            Some(existing) => {
                if v_bytes.len() as u64 > existing.vertex_capacity {
                    queue.cancel_staged_buffer(&existing.vertices);
                    existing.vertices.destroy();
                    existing.vertex_capacity = grow(v_bytes.len());
                    existing.vertices = alloc(
                        "vertices",
                        existing.vertex_capacity,
                        wgpu::BufferUsages::VERTEX,
                    );
                }
                if i_bytes.len() as u64 > existing.index_capacity {
                    queue.cancel_staged_buffer(&existing.indices);
                    existing.indices.destroy();
                    existing.index_capacity = grow(i_bytes.len());
                    existing.indices = alloc(
                        "indices",
                        existing.index_capacity,
                        wgpu::BufferUsages::INDEX,
                    );
                }
                existing
            }
            None => {
                let vertex_capacity = grow(v_bytes.len());
                let index_capacity = grow(i_bytes.len());
                slot.insert(MeshBuffers {
                    vertices: alloc("vertices", vertex_capacity, wgpu::BufferUsages::VERTEX),
                    vertex_capacity,
                    indices: alloc("indices", index_capacity, wgpu::BufferUsages::INDEX),
                    index_capacity,
                    count: 0,
                    revision: 0,
                })
            }
        };
        queue.write_buffer(&buffers.vertices, 0, v_bytes);
        queue.write_buffer(&buffers.indices, 0, i_bytes);
        buffers.count = count as u32;
        buffers.revision = rev;
    }

    /// Keeps the mesh above the symbols current.
    fn sync_top(&mut self, device: &wgpu::Device, queue: &UploadQueue, host: &HostOverlay) {
        let revision = host.above_symbols_revision();
        if self.top_mesh.as_ref().map_or(0, |top| top.revision) != revision {
            let (slot, mesh) = (&mut self.top_mesh, host.above_symbols());
            Self::upload_mesh_into(slot, device, queue, mesh, revision, "overlay above symbols");
        }
    }

    pub(super) fn has_top(&self) -> bool {
        self.top_mesh.as_ref().is_some_and(|top| top.count > 0)
    }

    /// Draws the mesh above the symbols into the pass that drew them.
    pub(super) fn draw_top<'w>(&'w self, pass: &mut TrackedRenderPass<'w>) {
        if let Some(top) = self.top_mesh.as_ref().filter(|top| top.count > 0) {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, top.vertices.slice(..));
            pass.set_index_buffer(top.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..top.count, 0, 0..1);
        }
    }

    #[inline]
    pub(super) fn has_mesh(&self) -> bool {
        self.mesh.as_ref().is_some_and(|m| m.count > 0)
            || self.occluded_mesh.as_ref().is_some_and(|m| m.count > 0)
    }

    pub(super) fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if let Some(occluded) = &self.occluded_mesh
            && occluded.count > 0
        {
            pass.set_pipeline(&self.occluded_pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, occluded.vertices.slice(..));
            pass.set_index_buffer(occluded.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..occluded.count, 0, 0..1);
        }
        if let Some(mesh) = &self.mesh
            && mesh.count > 0
        {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
    }
}

/// Builds the pipeline once the render target exists, then keeps the size, host overlay, and
/// projected track meshes current.
pub(super) fn prepare_system(
    MapContext {
        world,
        style,
        view_state,
        renderer:
            Renderer {
                device,
                queue,
                resources: RenderResources { surface, .. },
                settings,
                ..
            },
        ..
    }: &mut MapContext,
) -> SystemResult {
    let surface_size = surface.size();
    let samples = if surface.is_multisampling_supported(settings.msaa) {
        settings.msaa
    } else {
        Msaa { samples: 1 }
    };
    let mut gpu_slot = world
        .resources
        .get_mut::<Eventually<OverlayGpu>>()
        .map(|slot| std::mem::replace(slot, Eventually::Uninitialized))
        .ok_or(SystemError::Dependencies)?;

    let gpu = gpu_slot.initialize(|| {
        OverlayGpu::new(
            device,
            queue,
            surface.surface_format(),
            settings.depth_texture_format,
            samples.samples,
        )
    });
    gpu.set_size(queue, &surface_size);
    if let Some(host) = world.resources.get::<HostOverlay>() {
        gpu.sync_top(device, queue, host);
    }

    let overlay_rev = world
        .resources
        .get::<HostOverlay>()
        .map(HostOverlay::revision)
        .unwrap_or(0);
    let tracks_non_empty = world
        .resources
        .get::<HostTracks>()
        .is_some_and(|t| !t.scene().is_empty());
    let track_key = tracks_non_empty.then(|| {
        let rev = world
            .resources
            .get::<HostTracks>()
            .map_or(0, HostTracks::revision);
        TrackViewKey::capture(rev, style, view_state, world, surface_size)
    });

    if gpu.last_overlay_rev != Some(overlay_rev) || gpu.last_track_key != track_key {
        let combined = build_combined_meshes(world, style, view_state, surface_size);
        let next_rev = gpu.mesh.as_ref().map_or(1, |m| m.revision.wrapping_add(1));
        OverlayGpu::upload_mesh_into(
            &mut gpu.mesh,
            device,
            queue,
            &combined.visible,
            next_rev,
            "overlay",
        );
        OverlayGpu::upload_mesh_into(
            &mut gpu.occluded_mesh,
            device,
            queue,
            &combined.occluded,
            next_rev,
            "overlay occluded",
        );
        gpu.last_overlay_rev = Some(overlay_rev);
        gpu.last_track_key = track_key;
    }

    if let Some(slot) = world.resources.get_mut::<Eventually<OverlayGpu>>() {
        *slot = gpu_slot;
    }
    Ok(())
}

fn build_combined_meshes(
    world: &World,
    style: &Style,
    view_state: &crate::render::view_state::ViewState,
    surface_size: PhysicalSize,
) -> TrackMeshes {
    let mut tracks = world
        .resources
        .get::<HostTracks>()
        .map(|t| collect_track_meshes(t, style, view_state, world, surface_size))
        .unwrap_or_default();
    let Some(host) = world.resources.get::<HostOverlay>() else {
        return tracks;
    };
    let host_mesh = host.mesh();
    if host_mesh.is_empty() {
        return tracks;
    }
    if tracks.visible.is_empty() {
        tracks.visible = host_mesh.clone();
        return tracks;
    }
    let base = tracks.visible.vertices.len() as u32;
    tracks
        .visible
        .vertices
        .extend_from_slice(&host_mesh.vertices);
    tracks
        .visible
        .indices
        .extend(host_mesh.indices.iter().map(|i| base + *i));
    tracks
}
