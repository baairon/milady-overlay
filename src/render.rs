//! Draws a Live2D model with wgpu into an offscreen premultiplied BGRA image:
//! 4x MSAA, clipping masks, and Cubism's three blend modes. The same device
//! also draws the panel.

use crate::cubism::Model;
use std::sync::OnceLock;
use wgpu::util::DeviceExt;

const WGSL: &str = r"
struct U { xf: vec4f, mulc: vec4f, scr: vec4f, misc: vec4f };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var smp: sampler;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(2) @binding(0) var mask: texture_2d<f32>;
struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f };
@vertex fn vs(@location(0) p: vec2f, @location(1) uv: vec2f) -> V {
    var o: V;
    o.pos = vec4f(p * u.xf.xy + u.xf.zw, 0.0, 1.0);
    o.uv = vec2f(uv.x, 1.0 - uv.y);
    return o;
}
@fragment fn fs(v: V) -> @location(0) vec4f {
    let t = textureSample(tex, smp, v.uv);
    let rgb = t.rgb * u.mulc.rgb;
    var c = vec4f(rgb + u.scr.rgb * t.a - rgb * u.scr.rgb, t.a) * u.misc.x;
    if (u.misc.y > 0.5) {
        let m = textureLoad(mask, vec2i(v.pos.xy), 0).r;
        c *= select(m, 1.0 - m, u.misc.z > 0.5);
    }
    return c;
}
@fragment fn fs_mask(v: V) -> @location(0) vec4f { return textureSample(tex, smp, v.uv).aaaa; }
";

const NORMAL: usize = 0;
const ADD: usize = 1;
const MUL: usize = 2;
const MASK: usize = 3;
const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;
const MASKS: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The graphics device every window shares.
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

static GPU: OnceLock<Result<Gpu, String>> = OnceLock::new();

/// Sets the device up for windows on `display`. Without a call first, the
/// device is made for offscreen use only.
pub fn init(display: Option<Box<dyn wgpu::wgt::WgpuHasDisplayHandle>>) -> Result<&'static Gpu, String> {
    GPU.get_or_init(|| {
        let mut desc = match display {
            Some(d) => wgpu::InstanceDescriptor::new_with_display_handle(d),
            None => wgpu::InstanceDescriptor::new_without_display_handle(),
        };
        // One backend per platform: with Vulkan and OpenGL both loaded, some
        // Windows drivers crash while listing adapters. `WGPU_BACKEND` still
        // picks another.
        desc.backends = if cfg!(windows) {
            wgpu::Backends::DX12
        } else if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else {
            wgpu::Backends::VULKAN | wgpu::Backends::GL
        };
        let instance = wgpu::Instance::new(desc.with_env());
        let options =
            wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::LowPower, ..Default::default() };
        let adapter = pollster::block_on(instance.request_adapter(&options)).map_err(|e| format!("graphics: {e}"))?;
        let desc = wgpu::DeviceDescriptor { label: Some("milady"), ..Default::default() };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&desc)).map_err(|e| format!("graphics: {e}"))?;
        Ok(Gpu { instance, adapter, device, queue })
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub fn gpu() -> Result<&'static Gpu, String> {
    init(None)
}

struct Draw {
    v0: u32,
    i0: u32,
    n: u32,
    mask: Option<usize>,
}

/// Render targets, allocated in 64 pixel steps so a live resize reuses them;
/// only the top-left `w` x `h` is drawn and read back.
struct Target {
    w: u32,
    h: u32,
    cap: (u32, u32),
    msaa: Option<wgpu::TextureView>,
    resolved: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    pitch: u32,
    masks: Vec<(wgpu::TextureView, wgpu::BindGroup)>,
}

pub struct Renderer {
    gpu: &'static Gpu,
    pipelines: Vec<wgpu::RenderPipeline>,
    mask_layout: wgpu::BindGroupLayout,
    globals: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    stride: usize,
    textures: Vec<wgpu::BindGroup>,
    no_mask: wgpu::BindGroup,
    pos: wgpu::Buffer,
    uv: wgpu::Buffer,
    idx: wgpu::Buffer,
    draws: Vec<Draw>,
    mask_sets: Vec<Vec<usize>>,
    order: Vec<usize>,
    samples: u32,
    target: Option<Target>,
    /// Model-space box around the visible art: center x, center y, width, height.
    pub bounds: [f32; 4],
}

/// The mip chain of a premultiplied RGBA image, each level a 2x2 box filter
/// of the one before.
fn mips(w: u32, h: u32, px: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
    let mut levels = vec![(w, h, px.to_vec())];
    loop {
        let (w, h, src) = levels.last().unwrap();
        let (w, h) = (*w as usize, *h as usize);
        if w == 1 && h == 1 {
            return levels;
        }
        let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
        let mut dst = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            let (y0, y1) = ((2 * y).min(h - 1), (2 * y + 1).min(h - 1));
            for x in 0..nw {
                let (x0, x1) = ((2 * x).min(w - 1), (2 * x + 1).min(w - 1));
                for c in 0..4 {
                    let at = |x: usize, y: usize| src[(y * w + x) * 4 + c] as u32;
                    dst[(y * nw + x) * 4 + c] = ((at(x0, y0) + at(x1, y0) + at(x0, y1) + at(x1, y1) + 2) / 4) as u8;
                }
            }
        }
        levels.push((nw as u32, nh as u32, dst));
    }
}

fn texture_layout(device: &wgpu::Device, filterable: bool) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}

fn bind_texture(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, view: &wgpu::TextureView) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) }],
    })
}

impl Renderer {
    pub fn new(model: &Model, textures: &[(u32, u32, Vec<u8>)]) -> Result<Self, String> {
        let gpu = gpu()?;
        let device = &gpu.device;
        let samples =
            if COLOR.guaranteed_format_features(device.features()).flags.sample_count_supported(4) { 4 } else { 1 };

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let texture_layout_ = texture_layout(device, true);
        let mask_layout = texture_layout(device, false);
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&globals_layout), Some(&texture_layout_), Some(&mask_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("live2d"),
            source: wgpu::ShaderSource::Wgsl(WGSL.into()),
        });
        let attrs = [wgpu::vertex_attr_array![0 => Float32x2], wgpu::vertex_attr_array![1 => Float32x2]];
        let buffers = attrs.each_ref().map(|a| {
            Some(wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: a })
        });
        use wgpu::BlendFactor::*;
        let blends = [
            (One, OneMinusSrcAlpha, One, OneMinusSrcAlpha),
            (One, One, Zero, One),
            (Dst, OneMinusSrcAlpha, Zero, One),
            (One, One, One, One),
        ];
        let pipelines = blends
            .into_iter()
            .enumerate()
            .map(|(mode, (src, dst, src_a, dst_a))| {
                let mask = mode == MASK;
                let blend = wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: src,
                        dst_factor: dst,
                        operation: wgpu::BlendOperation::Add,
                    },
                    alpha: wgpu::BlendComponent {
                        src_factor: src_a,
                        dst_factor: dst_a,
                        operation: wgpu::BlendOperation::Add,
                    },
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: None,
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &buffers,
                    },
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState { count: if mask { 1 } else { samples }, ..Default::default() },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(if mask { "fs_mask" } else { "fs" }),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: if mask { MASKS } else { COLOR },
                            blend: Some(blend),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .collect();

        let (mut uvs, mut idx, mut draws, mut mask_sets) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::<Vec<usize>>::new());
        for i in 0..model.count {
            let masks: Vec<usize> = model.masks(i).iter().map(|&m| m as usize).collect();
            let mask = (!masks.is_empty()).then(|| match mask_sets.iter().position(|s| *s == masks) {
                Some(k) => k,
                None => {
                    mask_sets.push(masks);
                    mask_sets.len() - 1
                }
            });
            draws.push(Draw { v0: uvs.len() as u32, i0: idx.len() as u32, n: model.indices(i).len() as u32, mask });
            uvs.extend_from_slice(model.uvs(i));
            idx.extend_from_slice(model.indices(i));
        }
        let buffer = |data: &[u8], usage| {
            let contents = if data.is_empty() { &[0u8; 4][..] } else { data };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents, usage })
        };
        let vertex = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let stride = (64usize).next_multiple_of(device.limits().min_uniform_buffer_offset_alignment as usize);
        let slots = draws.len() + mask_sets.iter().map(Vec::len).sum::<usize>();
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (slots.max(1) * stride) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &globals_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniforms,
                        offset: 0,
                        size: wgpu::BufferSize::new(64),
                    }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });

        let mut bound = Vec::new();
        for (w, h, px) in textures {
            let levels = mips(*w, *h, px);
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
                mip_level_count: levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (level, (lw, lh, data)) in levels.iter().enumerate() {
                gpu.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    data,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(lw * 4), rows_per_image: None },
                    wgpu::Extent3d { width: *lw, height: *lh, depth_or_array_layers: 1 },
                );
            }
            bound.push(bind_texture(device, &texture_layout_, &tex.create_view(&Default::default())));
        }
        let blank = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: MASKS,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });

        Ok(Renderer {
            no_mask: bind_texture(device, &mask_layout, &blank.create_view(&Default::default())),
            pipelines,
            mask_layout,
            globals,
            uniforms,
            stride,
            textures: bound,
            pos: buffer(&vec![0u8; uvs.len() * 8], vertex),
            uv: buffer(bytemuck::cast_slice(&uvs), vertex),
            idx: buffer(bytemuck::cast_slice(&idx), wgpu::BufferUsages::INDEX),
            draws,
            mask_sets,
            order: (0..model.count).collect(),
            samples,
            target: None,
            bounds: framing(model.extent()),
            gpu,
        })
    }

    fn texture(
        &self,
        (w, h): (u32, u32),
        format: wgpu::TextureFormat,
        samples: u32,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    }

    pub fn resize(&mut self, w: u32, h: u32) -> Result<(), String> {
        let (w, h) = (w.max(1), h.max(1));
        if let Some(t) = &mut self.target {
            let fits = |cap: u32, n: u32| cap >= n && cap < n + 128;
            if fits(t.cap.0, w) && fits(t.cap.1, h) {
                (t.w, t.h) = (w, h);
                return Ok(());
            }
        }
        let cap = (w.div_ceil(64) * 64, h.div_ceil(64) * 64);
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        if cap.0 > max || cap.1 > max {
            return Err(format!("{w}x{h} is larger than the graphics card can draw"));
        }
        let target = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let msaa =
            (self.samples > 1).then(|| self.texture(cap, COLOR, self.samples, target).create_view(&Default::default()));
        let resolved = self.texture(cap, COLOR, 1, target | wgpu::TextureUsages::COPY_SRC);
        let masks = self
            .mask_sets
            .iter()
            .map(|_| {
                let view = self
                    .texture(cap, MASKS, 1, target | wgpu::TextureUsages::TEXTURE_BINDING)
                    .create_view(&Default::default());
                let group = bind_texture(&self.gpu.device, &self.mask_layout, &view);
                (view, group)
            })
            .collect();
        let pitch = (cap.0 * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let readback = self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (pitch * cap.1) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let view = resolved.create_view(&Default::default());
        self.target = Some(Target { w, h, cap, msaa, resolved, view, readback, pitch, masks });
        Ok(())
    }

    /// Pixels per model unit in a `w` by `h` image, with a hair of margin.
    fn zoom(&self, w: f32, h: f32) -> f32 {
        let [_, _, bw, bh] = self.bounds;
        (w / bw).min(h / bh) * 0.99
    }

    /// Raises the bottom of `bounds` to the lowest row the art paints in the
    /// model's current pose. Meshes often run past their painted pixels, and
    /// that slack would leave the art floating above the bottom of the screen.
    pub fn fit_bottom(&mut self, m: &Model) -> Result<(), String> {
        let [_, _, bw, bh] = self.bounds;
        let (w, h) = (((1024.0 * bw / bh).round() as u32).max(1), 1024);
        self.resize(w, h)?;
        let mut empty = 0;
        self.draw(m, |px, pitch, w, h| {
            let clear = |y: &usize| px[y * pitch..][..w as usize * 4].chunks(4).all(|p| p[3] <= 8);
            empty = (0..h as usize).rev().take_while(clear).count();
        })?;
        if empty < h as usize {
            let lift = empty as f32 / self.zoom(w as f32, h as f32);
            self.bounds[1] += lift / 2.0;
            self.bounds[3] -= lift;
        }
        Ok(())
    }

    /// Renders the model's current state and hands the image to `sink` as
    /// premultiplied BGRA rows: bytes, row pitch, width, height. The art is
    /// centered across, and the bottom of `bounds` sits on the image's bottom
    /// edge, so the cut where the art ends meets the edge of the screen.
    pub fn draw(&mut self, m: &Model, sink: impl FnOnce(&[u8], usize, i32, i32)) -> Result<(), String> {
        let Some(t) = &self.target else { return Ok(()) };
        let (gpu, (w, h)) = (self.gpu, (t.w as f32, t.h as f32));
        let [cx, cy, _, bh] = self.bounds;
        let k = self.zoom(w, h);
        let (sx, sy) = (2.0 * k / w, 2.0 * k / h);
        let xf = [sx, sy, -cx * sx, -1.0 - (cy - bh / 2.0) * sy];

        let mut verts = Vec::with_capacity(self.pos.size() as usize / 8);
        for i in 0..self.draws.len() {
            verts.extend_from_slice(m.positions(i));
        }
        if !verts.is_empty() {
            gpu.queue.write_buffer(&self.pos, 0, bytemuck::cast_slice(&verts));
        }
        let mut uniforms = Vec::new();
        let mut slot = |data: [[f32; 4]; 4]| {
            let offset = uniforms.len() as u32;
            uniforms.extend_from_slice(bytemuck::cast_slice(&data));
            uniforms.resize(uniforms.len() + self.stride - 64, 0);
            offset
        };
        let mask_slots: Vec<Vec<(usize, u32)>> = self
            .mask_sets
            .iter()
            .map(|set| set.iter().map(|&i| (i, slot([xf, [1.0; 4], [0.0; 4], [1.0, 0.0, 0.0, 0.0]]))).collect())
            .collect();
        self.order.sort_by_key(|&i| m.order(i));
        let mut main = Vec::new();
        for &i in &self.order {
            let d = &self.draws[i];
            if d.n == 0 || !m.visible(i) || m.opacity(i) <= 0.0 {
                continue;
            }
            let flags = m.flags(i);
            let mode = if flags & 1 != 0 {
                ADD
            } else if flags & 2 != 0 {
                MUL
            } else {
                NORMAL
            };
            let inverted = if flags & 8 != 0 { 1.0 } else { 0.0 };
            let misc = [m.opacity(i), d.mask.map_or(0.0, |_| 1.0), inverted, 0.0];
            main.push((i, mode, slot([xf, m.multiply(i), m.screen(i), misc])));
        }
        if !uniforms.is_empty() {
            gpu.queue.write_buffer(&self.uniforms, 0, &uniforms);
        }

        let mut enc = gpu.device.create_command_encoder(&Default::default());
        let attach = |view, resolve_target| wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
        };
        let draw = |pass: &mut wgpu::RenderPass, i: usize, offset: u32| {
            let d = &self.draws[i];
            pass.set_bind_group(0, &self.globals, &[offset]);
            pass.set_bind_group(1, &self.textures[m.texture(i)], &[]);
            pass.draw_indexed(d.i0..d.i0 + d.n, d.v0 as i32, 0..1);
        };
        let setup = |pass: &mut wgpu::RenderPass, mode: usize| {
            pass.set_pipeline(&self.pipelines[mode]);
            pass.set_viewport(0.0, 0.0, w, h, 0.0, 1.0);
            pass.set_vertex_buffer(0, self.pos.slice(..));
            pass.set_vertex_buffer(1, self.uv.slice(..));
            pass.set_index_buffer(self.idx.slice(..), wgpu::IndexFormat::Uint16);
            pass.set_bind_group(2, &self.no_mask, &[]);
        };
        for (slots, (view, _)) in mask_slots.iter().zip(&t.masks) {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attach(view, None))],
                ..Default::default()
            });
            setup(&mut pass, MASK);
            for &(i, offset) in slots {
                if self.draws[i].n > 0 {
                    draw(&mut pass, i, offset);
                }
            }
        }
        {
            let color = match &t.msaa {
                Some(msaa) => attach(msaa, Some(&t.view)),
                None => attach(&t.view, None),
            };
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(color)],
                ..Default::default()
            });
            setup(&mut pass, NORMAL);
            let mut current = NORMAL;
            for (i, mode, offset) in main {
                if mode != current {
                    pass.set_pipeline(&self.pipelines[mode]);
                    current = mode;
                }
                let mask = self.draws[i].mask.map_or(&self.no_mask, |k| &t.masks[k].1);
                pass.set_bind_group(2, mask, &[]);
                draw(&mut pass, i, offset);
            }
        }
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &t.resolved,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &t.readback,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(t.pitch), rows_per_image: None },
            },
            wgpu::Extent3d { width: t.w, height: t.h, depth_or_array_layers: 1 },
        );
        gpu.queue.submit([enc.finish()]);

        let slice = t.readback.slice(..(t.pitch * t.h) as u64);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("graphics: {e}"))?;
        {
            let px = slice.get_mapped_range().map_err(|e| format!("graphics: {e}"))?;
            sink(&px, t.pitch as usize, t.w as i32, t.h as i32);
        }
        t.readback.unmap();
        Ok(())
    }
}

/// Turns a min/max box into the center and size `Renderer::bounds` uses.
pub fn framing(e: [f32; 4]) -> [f32; 4] {
    [(e[0] + e[2]) / 2.0, (e[1] + e[3]) / 2.0, e[2] - e[0], e[3] - e[1]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mips_reach_one_pixel_and_average() {
        let px = [255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let levels = mips(3, 2, &px);
        assert_eq!(levels.iter().map(|l| (l.0, l.1)).collect::<Vec<_>>(), [(3, 2), (1, 1)]);
        assert_eq!(levels[1].2, [64, 0, 0, 64]);
    }

    #[test]
    fn framing_centers_a_box() {
        assert_eq!(framing([-1.0, 0.0, 3.0, 2.0]), [1.0, 1.0, 4.0, 2.0]);
    }
}
