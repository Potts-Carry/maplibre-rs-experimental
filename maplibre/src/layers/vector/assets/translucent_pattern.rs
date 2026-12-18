//! Per-layer GPU uniforms and face pattern textures for patterned translucent extrusions.

use std::hash::{Hash, Hasher};

use bytemuck::{Pod, Zeroable};
use rustc_hash::{FxHashMap, FxHashSet};

use super::pattern::premultiplied;
use crate::{
    render::upload_queue::UploadQueue,
    style::{
        layer::{FillExtrusionPaint, LayerPaint, PatternName, StyleProperty},
        Style, StyleImage, StyleLayerId,
    },
};

const DEFAULT_FLOOR_CELLS: [f32; 2] = [65_536.0, 65_536.0];
const DEFAULT_FLOOR_LOD: [f32; 2] = [0.0, 0.0];
const DEFAULT_FLOOR_STYLE: [f32; 4] = [0.85, 1.4, 0.45, 0.65];
const DEFAULT_WALL_CELLS: [f32; 2] = [65_536.0, 600.0];
const DEFAULT_WALL_LOD: [f32; 2] = [0.0, 0.0];
const DEFAULT_WALL_STYLE: [f32; 4] = [0.35, 1.1, 0.40, 0.55];

/// GPU uniform layout for per-face pattern/SDF coordinates, LOD, and shading controls.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub(crate) struct TranslucentPatternUniforms {
    /// `[cells_x, cells_y, target_px, max_octaves]` for outward floor faces.
    pub floor_coords: [f32; 4],
    /// `[base_gain, pattern_gain, highlight_tint, max_alpha]` for floor shading.
    pub floor_style: [f32; 4],
    /// `[cells_u, period_v_m, target_px, max_octaves]` for closed-top wall faces.
    pub wall_coords: [f32; 4],
    /// `[base_gain, pattern_gain, highlight_tint, max_alpha]` for wall shading.
    pub wall_style: [f32; 4],
    /// `[floor_mode, wall_mode, floor_texel_bias, wall_texel_bias]` (`0` none, `1` RGBA, `2` SDF).
    pub flags: [f32; 4],
    /// `[floor_aspect (h/w), wall_aspect (h/w), 0.0, 0.0]`.
    pub metrics: [f32; 4],
}

fn finite_2(raw: Option<[f32; 2]>, fallback: [f32; 2]) -> [f32; 2] {
    match raw {
        Some([a, b]) if a.is_finite() && b.is_finite() => [a, b],
        _ => fallback,
    }
}

fn finite_4(raw: Option<[f32; 4]>, fallback: [f32; 4]) -> [f32; 4] {
    match raw {
        Some([a, b, c, d]) if a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite() => {
            [a, b, c, d]
        }
        _ => fallback,
    }
}

fn resolved_pattern_name(value: Option<&serde_json::Value>, zoom: f64) -> Option<String> {
    let value = value?;
    StyleProperty::<PatternName>::parse(value)
        .evaluate_at_zoom(zoom)
        .map(|PatternName(name)| name)
        .filter(|name| !name.is_empty())
}

fn face_mode_and_metrics(image: Option<&StyleImage>) -> (f32, f32, f32) {
    let Some(img) = image.filter(|img| {
        img.width > 0
            && img.height > 0
            && img.data.len() == img.width as usize * img.height as usize * 4
    }) else {
        return (0.0, 0.0, 1.0);
    };
    let mode = if img.sdf { 2.0 } else { 1.0 };
    let w = img.width.max(1) as f32;
    let h = img.height.max(1) as f32;
    (mode, 0.5 / w, h / w)
}

impl TranslucentPatternUniforms {
    fn from_paint(
        paint: &FillExtrusionPaint,
        floor_image: Option<&StyleImage>,
        wall_image: Option<&StyleImage>,
    ) -> Self {
        let floor_cells = finite_2(paint.fill_extrusion_floor_pattern_cells, DEFAULT_FLOOR_CELLS);
        let floor_lod = finite_2(paint.fill_extrusion_floor_pattern_lod, DEFAULT_FLOOR_LOD);
        let floor_style = finite_4(paint.fill_extrusion_floor_pattern_style, DEFAULT_FLOOR_STYLE);
        let wall_cells = finite_2(paint.fill_extrusion_wall_pattern_cells, DEFAULT_WALL_CELLS);
        let wall_lod = finite_2(paint.fill_extrusion_wall_pattern_lod, DEFAULT_WALL_LOD);
        let wall_style = finite_4(paint.fill_extrusion_wall_pattern_style, DEFAULT_WALL_STYLE);
        let (floor_mode, floor_bias, floor_aspect) = face_mode_and_metrics(floor_image);
        let (wall_mode, wall_bias, wall_aspect) = face_mode_and_metrics(wall_image);
        Self {
            floor_coords: [floor_cells[0], floor_cells[1], floor_lod[0], floor_lod[1]],
            floor_style,
            wall_coords: [wall_cells[0], wall_cells[1], wall_lod[0], wall_lod[1]],
            wall_style,
            flags: [floor_mode, wall_mode, floor_bias, wall_bias],
            metrics: [floor_aspect, wall_aspect, 0.0, 0.0],
        }
    }
}

/// Bind group layout descriptor (`@group(1)`) for patterned translucent extrusions.
pub(crate) fn layout_entries() -> [wgpu::BindGroupLayoutEntry; 4] {
    [
        wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<
                    TranslucentPatternUniforms,
                >() as u64),
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 1,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 2,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        },
        wgpu::BindGroupLayoutEntry {
            binding: 3,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
    ]
}

struct CachedTexture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Drop for CachedTexture {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

struct LayerEntry {
    buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    floor_fp: u64,
    wall_fp: u64,
    last_uniforms: TranslucentPatternUniforms,
}

impl Drop for LayerEntry {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

fn image_fingerprint(name: &str, image: &StyleImage) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    name.hash(&mut hasher);
    (image.width, image.height, image.sdf).hash(&mut hasher);
    image.pixel_ratio.to_bits().hash(&mut hasher);
    image.data.hash(&mut hasher);
    hasher.finish()
}

fn upload_texture(
    device: &wgpu::Device,
    queue: &UploadQueue,
    label: &str,
    width: u32,
    height: u32,
    data: &[u8],
) -> CachedTexture {
    let texture = queue.create_texture_with_data(
        device,
        &wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        data,
    );
    let view = texture.create_view(&Default::default());
    CachedTexture { texture, view }
}

/// Cached per-layer GPU uniform buffers and face pattern textures for translucent extrusions.
pub(crate) struct TranslucentPatternResources {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    fallback: Option<CachedTexture>,
    textures: FxHashMap<u64, CachedTexture>,
    entries: FxHashMap<StyleLayerId, LayerEntry>,
    last_update: Option<(u64, u64)>,
    bind_group_generation: u64,
}

fn create_layer_bind_group(
    device: &wgpu::Device,
    queue: &UploadQueue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    floor_view: &wgpu::TextureView,
    wall_view: &wgpu::TextureView,
    uniforms: &TranslucentPatternUniforms,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("fill_extrusion_translucent_pattern_uniforms"),
        size: std::mem::size_of::<TranslucentPatternUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, bytemuck::bytes_of(uniforms));
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("fill_extrusion_translucent_pattern_bind_group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(floor_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(wall_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (buffer, bind_group)
}

impl TranslucentPatternResources {
    /// Creates an empty cache backed by the shared `@group(1)` translucent-pattern layout.
    pub(crate) fn new(device: &wgpu::Device, layout: wgpu::BindGroupLayout) -> Self {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("translucent_pattern_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            layout,
            sampler,
            fallback: None,
            textures: FxHashMap::default(),
            entries: FxHashMap::default(),
            last_update: None,
            bind_group_generation: crate::render::render_bundle::next_render_bundle_generation(),
        }
    }

    #[inline]
    pub(crate) fn bind_group_generation(&self) -> u64 {
        self.bind_group_generation
    }

    fn ensure_image_texture<'a>(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        name: Option<String>,
        style: &'a Style,
        active_fps: &mut FxHashSet<u64>,
    ) -> (Option<u64>, Option<&'a StyleImage>) {
        let Some(name) = name else {
            return (None, None);
        };
        let Some(image) = style.images.get(&name).filter(|img| {
            img.width > 0
                && img.height > 0
                && img.data.len() == img.width as usize * img.height as usize * 4
        }) else {
            return (None, None);
        };
        let fp = image_fingerprint(&name, image);
        active_fps.insert(fp);
        if !self.textures.contains_key(&fp) {
            let bytes = if image.sdf {
                upload_texture(
                    device,
                    queue,
                    "translucent_pattern_sdf",
                    image.width,
                    image.height,
                    &image.data,
                )
            } else {
                upload_texture(
                    device,
                    queue,
                    "translucent_pattern_rgba",
                    image.width,
                    image.height,
                    &premultiplied(&image.data),
                )
            };
            self.textures.insert(fp, bytes);
        }
        (Some(fp), Some(image))
    }

    fn sync_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        style: &Style,
        zoom: f64,
        layer_id: StyleLayerId,
        paint: &FillExtrusionPaint,
        active_fps: &mut FxHashSet<u64>,
    ) {
        let floor_name =
            resolved_pattern_name(paint.fill_extrusion_floor_pattern.as_ref(), zoom);
        let wall_name = resolved_pattern_name(paint.fill_extrusion_wall_pattern.as_ref(), zoom);
        let (floor_fp_opt, floor_img) =
            self.ensure_image_texture(device, queue, floor_name, style, active_fps);
        let (wall_fp_opt, wall_img) =
            self.ensure_image_texture(device, queue, wall_name, style, active_fps);
        let floor_fp = floor_fp_opt.unwrap_or(0);
        let wall_fp = wall_fp_opt.unwrap_or(0);
        let uniforms = TranslucentPatternUniforms::from_paint(paint, floor_img, wall_img);

        if let Some(entry) = self.entries.get_mut(&layer_id)
            && entry.floor_fp == floor_fp
            && entry.wall_fp == wall_fp
        {
            if entry.last_uniforms != uniforms {
                queue.write_buffer(&entry.buffer, 0, bytemuck::bytes_of(&uniforms));
                entry.last_uniforms = uniforms;
            }
            return;
        }

        let Some(fallback_view) = self.fallback.as_ref().map(|tex| &tex.view) else {
            return;
        };
        let floor_view = floor_fp_opt
            .and_then(|fp| self.textures.get(&fp).map(|tex| &tex.view))
            .unwrap_or(fallback_view);
        let wall_view = wall_fp_opt
            .and_then(|fp| self.textures.get(&fp).map(|tex| &tex.view))
            .unwrap_or(fallback_view);
        let (buffer, bind_group) = create_layer_bind_group(
            device,
            queue,
            &self.layout,
            &self.sampler,
            floor_view,
            wall_view,
            &uniforms,
        );
        self.entries.insert(
            layer_id,
            LayerEntry {
                buffer,
                bind_group,
                floor_fp,
                wall_fp,
                last_uniforms: uniforms,
            },
        );
        self.bind_group_generation =
            crate::render::render_bundle::next_render_bundle_generation();
    }

    /// Synchronizes uniforms and pattern textures for visible patterned translucent layers.
    pub(crate) fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &UploadQueue,
        style: &Style,
        zoom: f64,
    ) {
        let key = (style.revision(), zoom.to_bits());
        if self.last_update == Some(key) {
            return;
        }
        self.last_update = Some(key);
        if self.fallback.is_none() {
            self.fallback = Some(upload_texture(
                device,
                queue,
                "translucent_pattern_fallback",
                1,
                1,
                &[0, 0, 0, 0],
            ));
        }

        let mut active_ids = Vec::new();
        let mut active_fps = FxHashSet::default();
        for layer in &style.layers {
            let Some(LayerPaint::FillExtrusion(paint)) = layer.paint.as_ref() else {
                continue;
            };
            if layer.is_hidden() || !paint.uses_translucent_pattern() {
                continue;
            }
            let layer_id = layer.layer_id();
            active_ids.push(layer_id);
            self.sync_layer(
                device,
                queue,
                style,
                zoom,
                layer_id,
                paint,
                &mut active_fps,
            );
        }

        let before = self.entries.len();
        self.entries
            .retain(|layer_id, _| active_ids.contains(layer_id));
        if self.entries.len() != before {
            self.bind_group_generation =
                crate::render::render_bundle::next_render_bundle_generation();
        }
        self.textures.retain(|fp, _| active_fps.contains(fp));
    }

    /// Returns the `@group(1)` bind group for `layer_id`, if prepared.
    pub(crate) fn binding(&self, layer_id: StyleLayerId) -> Option<&wgpu::BindGroup> {
        self.entries.get(&layer_id).map(|entry| &entry.bind_group)
    }
}
