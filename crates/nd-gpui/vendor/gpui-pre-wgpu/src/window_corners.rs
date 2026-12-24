//! Rounds the corners of a finished frame: a client-decorated window clips everything it drew,
//! embedder textures and backdrops included, which no element's own radius can.

use gpui::{DevicePixels, Size};
use std::{num::NonZeroU64, sync::Arc};

use crate::wgpu_renderer::SharedPipelines;

pub(crate) const SHADER: &str = r#"
struct Params {
    frame: vec2<f32>,
    drawable: vec2<f32>,
    radius: f32,
}
@group(0) @binding(0) var<uniform> params: Params;

// A square over each corner of the drawable, two triangles each.
@vertex
fn vs(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let vertex = index % 6u;
    let unit = vec2<f32>(
        f32(vertex == 1u || vertex == 4u || vertex == 5u),
        f32(vertex == 2u || vertex == 3u || vertex == 5u),
    );
    let corner = vec2<f32>(f32((index / 6u) & 1u), f32(index / 12u));
    let side = ceil(params.radius);
    let at = corner * (params.drawable - side) + unit * side;
    let ndc = at / params.frame * 2.0 - 1.0;
    return vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let half_size = params.drawable * 0.5;
    let from_centre = abs(position.xy - half_size) - (half_size - params.radius);
    let distance = length(max(from_centre, vec2<f32>(0.0))) - params.radius;
    return vec4<f32>(clamp(0.5 - distance, 0.0, 1.0));
}
"#;

const PARAMS_SIZE: u64 = 32;

pub(crate) struct CornersPipeline {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

pub(crate) struct WindowCorners {
    pipeline: Arc<CornersPipeline>,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl CornersPipeline {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("window_corners_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(PARAMS_SIZE),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("window_corners_pipeline_layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("window_corners_shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        // The frame is premultiplied, so its colour and alpha both scale by the coverage.
        let keep_covered = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::SrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("window_corners"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: keep_covered,
                        alpha: keep_covered,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { layout, pipeline }
    }
}

impl WindowCorners {
    pub(crate) fn new(device: &wgpu::Device, format: wgpu::TextureFormat, shared: &SharedPipelines) -> Self {
        let pipeline = shared.window_corners.get(format, || CornersPipeline::new(device, format));
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("window_corners_params"),
            size: PARAMS_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("window_corners_bind_group"),
            layout: &pipeline.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: params.as_entire_binding(),
            }],
        });
        Self {
            pipeline,
            params,
            bind_group,
        }
    }

    /// Rounds the corners of `drawable`, the top left of a frame of `frame`, by `radius`. Last in
    /// the frame's pass: it scales down what is already there.
    pub(crate) fn draw(
        &self,
        queue: &wgpu::Queue,
        pass: &mut wgpu::RenderPass<'_>,
        frame: Size<DevicePixels>,
        drawable: Size<DevicePixels>,
        radius: f32,
    ) {
        let pair = |size: Size<DevicePixels>| [size.width.0 as f32, size.height.0 as f32];
        let ([fw, fh], [dw, dh]) = (pair(frame), pair(drawable));
        let params = [fw, fh, dw, dh, radius.min(dw / 2.).min(dh / 2.), 0., 0., 0.];
        queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&params));
        pass.set_pipeline(&self.pipeline.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..24, 0..1);
    }
}
