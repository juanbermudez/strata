use crate::{
    geometry::{MeshBuilder, Vertex44B},
    graph::{Counts, Graph, FORMAT},
    shading, *,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Instant,
};
use wgpu::{self as gpu, util::DeviceExt};
#[derive(Clone, Debug, Default)]
pub struct RenderTelemetry {
    pub draw_calls: u32,
    pub triangle_count: u64,
    /// Wall time through submit (presentation) or completed readback (offscreen).
    pub frame_ms: f64,
    pub msaa_samples: u32,
    pub adapter_name: String,
    pub backend_name: String,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GpuRecoveryState {
    Ready,
    Lost,
    Exhausted,
}
pub struct FrameTarget {
    view: gpu::TextureView,
    size: [u32; 2],
}

pub struct FrameFence(gpu::SubmissionIndex);

pub struct WgpuRenderer {
    pub adapter: gpu::AdapterInfo,
    instance: gpu::Instance,
    physical: gpu::Adapter,
    device: gpu::Device,
    queue: gpu::Queue,
    pipeline: gpu::RenderPipeline,
    graph: Graph,
    surface: Option<Presentation>,
    lost: Arc<AtomicBool>,
    attempts: u8,
    stats: Mutex<RenderTelemetry>,
    submission: Mutex<()>,
}
fn sample_count(a: &gpu::Adapter) -> u32 {
    let hdr = a.get_texture_format_features(shading::HDR);
    let depth = a.get_texture_format_features(shading::DEPTH);
    if hdr.flags.sample_count_supported(4)
        && depth.flags.sample_count_supported(4)
        && hdr
            .flags
            .contains(gpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
    {
        4
    } else {
        1
    }
}
fn on_loss(d: &gpu::Device) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    d.set_device_lost_callback(move |_, _| f.store(true, Ordering::Release));
    flag
}
impl WgpuRenderer {
    pub async fn new() -> Result<Self, String> {
        let instance = gpu::Instance::new(&gpu::InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                gpu::Backends::METAL
            } else {
                gpu::Backends::PRIMARY
            },
            ..Default::default()
        });
        let physical = instance
            .request_adapter(&gpu::RequestAdapterOptions::default())
            .await
            .ok_or("no graphics adapter")?;
        let (device, queue) = physical
            .request_device(&Default::default(), None)
            .await
            .map_err(|e| e.to_string())?;
        let lost = on_loss(&device);
        let samples = sample_count(&physical);
        let pipeline = make_pipeline(&device, FORMAT);
        let graph = Graph::new(&device, &queue, samples);
        Ok(Self {
            adapter: physical.get_info(),
            instance,
            physical,
            device,
            queue,
            pipeline,
            graph,
            surface: None,
            lost,
            attempts: 0,
            stats: Default::default(),
            submission: Default::default(),
        })
    }
    pub fn open() -> Result<Self, String> {
        pollster::block_on(Self::new())
    }
    pub fn telemetry(&self) -> RenderTelemetry {
        self.stats.lock().unwrap().clone()
    }
    fn record(&self, start: Instant, counts: Counts) {
        *self.stats.lock().unwrap() = RenderTelemetry {
            draw_calls: counts.calls,
            triangle_count: counts.triangles,
            frame_ms: start.elapsed().as_secs_f64() * 1000.,
            msaa_samples: self.graph.samples,
            adapter_name: self.adapter.name.clone(),
            backend_name: format!("{:?}", self.adapter.backend),
        };
    }
    pub fn recovery_state(&self) -> GpuRecoveryState {
        if !self.lost.load(Ordering::Acquire) {
            GpuRecoveryState::Ready
        } else if self.attempts >= 2 {
            GpuRecoveryState::Exhausted
        } else {
            GpuRecoveryState::Lost
        }
    }
    pub fn recover(&mut self) -> Result<(), String> {
        match self.recovery_state() {
            GpuRecoveryState::Ready => return Ok(()),
            GpuRecoveryState::Exhausted => return Err("device recovery exhausted".into()),
            _ => {}
        }
        self.attempts += 1;
        let (d, q) = pollster::block_on(self.physical.request_device(&Default::default(), None))
            .map_err(|e| e.to_string())?;
        let graph = self.graph.restore(&d, &q, sample_count(&self.physical))?;
        let pipeline = make_pipeline(&d, FORMAT);
        if let Some(s) = self.surface.as_mut() {
            s.rebuild(&d);
        }
        self.lost = on_loss(&d);
        self.device = d;
        self.queue = q;
        self.graph = graph;
        self.pipeline = pipeline;
        Ok(())
    }
    pub fn register_texture(
        &mut self,
        image: image::RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.graph
            .register_texture(&self.device, &self.queue, image, srgb)
    }
    /// Upload tightly packed RGBA8 with premultiplied sRGB channels, as produced by tiny-skia.
    pub fn upload_ui_rgba_texture(
        &mut self,
        width: u32,
        height: u32,
        premul_rgba: &[u8],
    ) -> Result<TextureHandle, String> {
        let image = Graph::ui_image(&self.device, width, height, premul_rgba)?;
        self.register_texture(image, true)
    }

    /// Refresh a single-level sRGB texture from rasterizer bytes. Same-size updates
    /// reuse the texture and its CPU recovery copy. A resize preserves the handle.
    pub fn update_rgba_texture(
        &mut self,
        handle: TextureHandle,
        width: u32,
        height: u32,
        premul_rgba: &[u8],
    ) -> Result<(), String> {
        self.graph.update_ui_texture(
            &self.device,
            &self.queue,
            handle,
            width,
            height,
            premul_rgba,
        )
    }

    /// Configure the GPU surface shading style (`Standard`, `CrtPhosphor`,
    /// `HolographicGlass`, `MetallicBezel`) for a registered UI or display texture.
    pub fn set_ui_texture_style(
        &mut self,
        handle: TextureHandle,
        style: UiSurfaceStyle,
    ) -> Result<(), String> {
        self.graph.set_ui_texture_style(handle, style)
    }

    /// Configure custom GPU UI surface style parameters for a registered texture.
    pub fn set_ui_texture_style_params(
        &mut self,
        handle: TextureHandle,
        params: UiSurfaceParams,
    ) -> Result<(), String> {
        self.graph.set_ui_texture_style_params(handle, params)
    }

    /// Query the active [`UiSurfaceStyle`] assigned to a registered texture.
    pub fn ui_texture_style(&self, handle: TextureHandle) -> Result<UiSurfaceStyle, String> {
        self.graph.ui_texture_style(handle)
    }

    pub fn register_atlas(
        &mut self,
        atlas: geometry::HeroAtlas,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.graph
            .register_mips(&self.device, &self.queue, atlas.levels, srgb)
    }
    pub fn update_texture(
        &mut self,
        id: TextureHandle,
        image: image::RgbaImage,
    ) -> Result<(), String> {
        self.graph.update_texture(&self.queue, id, image)
    }
    pub fn register_material(&mut self, m: MaterialDesc) -> Result<MaterialHandle, String> {
        self.graph.register_material(&self.device, m)
    }
    pub fn register_mesh(
        &mut self,
        mesh: MeshBuilder,
        material: MaterialHandle,
    ) -> Result<MeshHandle, String> {
        self.graph.register_mesh(&self.device, mesh, material)
    }
    /// Upload a contiguous dirty span. Grid clients include the one-cell normal halo.
    pub fn update_vertices(
        &mut self,
        id: MeshHandle,
        first: usize,
        vertices: &[Vertex44B],
    ) -> Result<(), String> {
        self.graph.update_vertices(&self.queue, id, first, vertices)
    }
    pub fn register_glb(&mut self, bytes: &[u8]) -> Result<Vec<MeshHandle>, String> {
        self.register_scene(geometry::load_glb_bytes(bytes)?)
    }

    pub fn register_scene(
        &mut self,
        scene: geometry::ImportedScene,
    ) -> Result<Vec<MeshHandle>, String> {
        let mut handles = std::collections::HashMap::new();
        let mut mats = Vec::new();
        for m in scene.materials {
            let mut maps = [None; 5];
            for (j, i) in m.maps.into_iter().enumerate() {
                if let Some(i) = i {
                    let srgb = j == 0 || j == 4;
                    let key = (i, srgb);
                    let h = match handles.entry(key) {
                        std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                        std::collections::hash_map::Entry::Vacant(e) => {
                            *e.insert(self.register_texture(scene.images[i].clone(), srgb)?)
                        }
                    };
                    maps[j] = Some(h);
                }
            }
            mats.push(self.register_material(MaterialDesc {
                color: m.base_color,
                metallic: m.metallic,
                roughness: m.roughness,
                emission: m.emission.into(),
                albedo: maps[0],
                normal: maps[1],
                metal_rough: maps[2],
                occlusion: maps[3],
                emissive: maps[4],
                normal_scale: m.normal_scale,
                occlusion_strength: m.occlusion_strength,
                ..Default::default()
            })?);
        }
        let mut result = Vec::new();
        let mut default = None;
        for p in scene.primitives {
            let mat = if let Some(i) = p.material {
                mats[i]
            } else if let Some(m) = default {
                m
            } else {
                let m = self.register_material(MaterialDesc {
                    color: [1.; 4],
                    metallic: 1.,
                    roughness: 1.,
                    ..Default::default()
                })?;
                default = Some(m);
                m
            };
            result.push(self.register_mesh(p.mesh, mat)?);
        }
        Ok(result)
    }
    fn encode(
        &self,
        enc: &mut gpu::CommandEncoder,
        f: &FramePacket,
        size: [u32; 2],
        out: &gpu::TextureView,
    ) -> Result<Counts, String> {
        if let Some(c) = f.camera_desc {
            return self
                .graph
                .encode(&self.device, &self.queue, enc, f, c, size, out);
        }
        if f.vertices.is_empty() || f.vertices.len() % 3 != 0 {
            return Err("expected complete triangles".into());
        }
        let verts = self
            .device
            .create_buffer_init(&gpu::util::BufferInitDescriptor {
                label: Some("positions"),
                contents: bytemuck::cast_slice(f.vertices),
                usage: gpu::BufferUsages::VERTEX,
            });
        draw(&self.device, enc, out, &self.pipeline, f, &verts);
        Ok(Counts {
            calls: 1,
            triangles: (f.vertices.len() / 3 * f.poses.len().max(1)) as u64,
        })
    }
    /// Run a batch with wgpu validation errors returned to the caller.
    pub fn validated<T>(
        &mut self,
        operation: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        self.device.push_error_scope(gpu::ErrorFilter::Validation);
        let result = operation(self);
        if let Some(error) = pollster::block_on(self.device.pop_error_scope()) {
            return Err(error.to_string());
        }
        result
    }

    /// Allocate a reusable full-resolution output for rendering without CPU readback.
    pub fn create_frame_target(&self, width: u32, height: u32) -> Result<FrameTarget, String> {
        let max = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            return Err("invalid frame dimensions".into());
        }
        let texture = self.device.create_texture(&gpu::TextureDescriptor {
            label: Some("frame output"),
            size: gpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: gpu::TextureDimension::D2,
            format: FORMAT,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        Ok(FrameTarget {
            view: texture.create_view(&Default::default()),
            size: [width, height],
        })
    }

    pub fn submit_frame(
        &self,
        frame: &FramePacket,
        target: &FrameTarget,
    ) -> Result<FrameFence, String> {
        let _serial = self.submission.lock().unwrap();
        let start = Instant::now();
        if self.recovery_state() != GpuRecoveryState::Ready {
            return Err("device lost; call recover".into());
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        let counts = self.encode(&mut enc, frame, target.size, &target.view)?;
        let fence = FrameFence(self.queue.submit(Some(enc.finish())));
        self.record(start, counts);
        Ok(fence)
    }

    pub fn wait_frame(&self, fence: FrameFence) {
        self.device
            .poll(gpu::Maintain::WaitForSubmissionIndex(fence.0));
    }

    pub fn render_offscreen_rgba(
        &self,
        frame: &FramePacket,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        let _serial = self.submission.lock().unwrap();
        let start = Instant::now();
        let limit = self.device.limits();
        if self.recovery_state() != GpuRecoveryState::Ready {
            return Err("device lost; call recover".into());
        }
        if width == 0
            || height == 0
            || width > limit.max_texture_dimension_2d
            || height > limit.max_texture_dimension_2d
        {
            return Err("invalid frame dimensions".into());
        }
        let size = gpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let pitch = (width * 4).next_multiple_of(gpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer_size = u64::from(pitch) * u64::from(height);
        if buffer_size > limit.max_buffer_size {
            return Err("frame exceeds device readback limit".into());
        }
        let texture = self.device.create_texture(&gpu::TextureDescriptor {
            label: Some("color"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: gpu::TextureDimension::D2,
            format: FORMAT,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let out = self.device.create_buffer(&gpu::BufferDescriptor {
            label: Some("readback"),
            size: buffer_size,
            usage: gpu::BufferUsages::MAP_READ | gpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        let counts = self.encode(&mut enc, frame, [width, height], &view)?;
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            gpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: gpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(height),
                },
            },
            size,
        );
        self.queue.submit(Some(enc.finish()));
        let slice = out.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(gpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(gpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let data = slice.get_mapped_range();
        let row_bytes = width as usize * 4;
        let mut pixels = Vec::with_capacity(row_bytes * height as usize);
        for padded_row in data.chunks_exact(pitch as usize) {
            pixels.extend_from_slice(&padded_row[..row_bytes]);
        }
        drop(data);
        out.unmap();
        self.record(start, counts);
        Ok(pixels)
    }
    pub fn attach_surface(
        &mut self,
        window: impl Into<gpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let surface = self
            .instance
            .create_surface(window)
            .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&self.physical);
        let mut config = surface
            .get_default_config(&self.physical, width.max(1), height.max(1))
            .ok_or("incompatible presentation adapter")?;
        config.format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .ok_or("no sRGB presentation format")?;
        self.surface = Some(Presentation::new(
            &self.device,
            surface,
            config,
            width > 0 && height > 0,
        ));
        Ok(())
    }
    pub fn detach_surface(&mut self) {
        self.surface = None;
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if let Some(s) = &mut self.surface {
            s.visible = w > 0 && h > 0;
            if s.visible {
                s.config.width = w.min(self.device.limits().max_texture_dimension_2d);
                s.config.height = h.min(self.device.limits().max_texture_dimension_2d);
                s.rebuild(&self.device);
            }
        }
    }
    pub fn present_frame(&mut self, f: &FramePacket) -> Result<(), String> {
        self.present_frame_packet(f)
    }

    /// Present the same composed frame graph used by offscreen readback.
    pub fn present_frame_packet(&mut self, f: &FramePacket) -> Result<(), String> {
        self.recover()?;
        let start = Instant::now();
        let s = self.surface.as_ref().ok_or("surface not attached")?;
        if !s.visible {
            return Ok(());
        }
        let image = match s.surface.get_current_texture() {
            Ok(i) => i,
            Err(gpu::SurfaceError::Lost | gpu::SurfaceError::Outdated) => {
                s.surface.configure(&self.device, &s.config);
                return Ok(());
            }
            Err(gpu::SurfaceError::Timeout) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let mut enc = self.device.create_command_encoder(&Default::default());
        let dest = image.texture.create_view(&Default::default());
        let mut counts = self.encode(
            &mut enc,
            f,
            [s.config.width, s.config.height],
            &s.intermediate,
        )?;
        {
            let mut p = enc.begin_render_pass(&gpu::RenderPassDescriptor {
                label: Some("present"),
                color_attachments: &[Some(gpu::RenderPassColorAttachment {
                    view: &dest,
                    resolve_target: None,
                    ops: gpu::Operations {
                        load: gpu::LoadOp::Clear(gpu::Color::BLACK),
                        store: gpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            p.set_pipeline(&s.blit);
            p.set_bind_group(0, &s.group, &[]);
            p.draw(0..6, 0..1);
        }
        counts.calls += 1;
        counts.triangles += 2;
        self.queue.submit(Some(enc.finish()));
        image.present();
        self.record(start, counts);
        Ok(())
    }
}
impl RendererBackend for WgpuRenderer {
    fn render(&self, f: &FramePacket, w: u32, h: u32) -> Result<Vec<u8>, String> {
        self.render_offscreen_rgba(f, w, h)
    }
}
struct Presentation {
    surface: gpu::Surface<'static>,
    config: gpu::SurfaceConfiguration,
    visible: bool,
    intermediate: gpu::TextureView,
    blit: gpu::RenderPipeline,
    group: gpu::BindGroup,
}
impl Presentation {
    fn resources(
        d: &gpu::Device,
        c: &gpu::SurfaceConfiguration,
    ) -> (gpu::TextureView, gpu::RenderPipeline, gpu::BindGroup) {
        let intermediate = d
            .create_texture(&gpu::TextureDescriptor {
                label: Some("composed frame"),
                size: gpu::Extent3d {
                    width: c.width,
                    height: c.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: gpu::TextureDimension::D2,
                format: FORMAT,
                usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let l = shading::layout(
            d,
            &[
                shading::buffer(false),
                shading::sampled(gpu::TextureViewDimension::D2, false),
                gpu::BindingType::Sampler(gpu::SamplerBindingType::Filtering),
            ],
        );
        let p = shading::Pipeline {
            vertex: "vs",
            fragment: Some("fs"),
            targets: &[c.format],
            samples: 1,
            depth: None,
            cull: None,
            blend: None,
        }
        .build(
            d,
            &shading::pipeline_layout(d, &[&l]),
            &shading::module(d, shading::UI),
        );
        let mut data = [0.0f32; 28];
        data[..16].copy_from_slice(&glam::Mat4::IDENTITY.to_cols_array());
        data[16..20].copy_from_slice(&[1.0; 4]);
        data[24..28].copy_from_slice(&[c.width as f32, c.height as f32, 0.0, 0.0]);
        let u = d.create_buffer_init(&gpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(&data),
            usage: gpu::BufferUsages::UNIFORM,
        });
        let group = shading::bind(
            d,
            &l,
            &[
                u.as_entire_binding(),
                gpu::BindingResource::TextureView(&intermediate),
                gpu::BindingResource::Sampler(&d.create_sampler(&Default::default())),
            ],
        );
        (intermediate, p, group)
    }
    fn new(
        d: &gpu::Device,
        surface: gpu::Surface<'static>,
        config: gpu::SurfaceConfiguration,
        visible: bool,
    ) -> Self {
        surface.configure(d, &config);
        let (intermediate, blit, group) = Self::resources(d, &config);
        Self {
            surface,
            config,
            visible,
            intermediate,
            blit,
            group,
        }
    }
    fn rebuild(&mut self, d: &gpu::Device) {
        self.surface.configure(d, &self.config);
        (self.intermediate, self.blit, self.group) = Self::resources(d, &self.config);
    }
}
pub struct WindowSurface {
    pub renderer: WgpuRenderer,
}
impl WindowSurface {
    pub fn open(
        window: impl Into<gpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let mut renderer = WgpuRenderer::open()?;
        renderer.attach_surface(window, width, height)?;
        Ok(Self { renderer })
    }
    pub fn resize(&mut self, w: u32, h: u32) {
        self.renderer.resize(w, h)
    }
    pub fn present(&mut self, f: &FramePacket) -> Result<(), String> {
        self.renderer.present_frame(f)
    }
}
fn make_pipeline(device: &gpu::Device, format: gpu::TextureFormat) -> gpu::RenderPipeline {
    let shader = device.create_shader_module(gpu::ShaderModuleDescriptor {
        label: Some("flat"),
        source: gpu::ShaderSource::Wgsl(shading::FLAT.into()),
    });
    device.create_render_pipeline(&gpu::RenderPipelineDescriptor {
        label: Some("triangle list"),
        layout: None,
        vertex: gpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[gpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: gpu::VertexStepMode::Vertex,
                attributes: &gpu::vertex_attr_array![0=>Float32x3],
            }],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(gpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview: None,
        cache: None,
    })
}
fn draw(
    device: &gpu::Device,
    enc: &mut gpu::CommandEncoder,
    view: &gpu::TextureView,
    pipeline: &gpu::RenderPipeline,
    frame: &FramePacket,
    vertices: &gpu::Buffer,
) {
    let identity = [strata_core::PoseInstance80B {
        row0: [1., 0., 0., 0.],
        row1: [0., 1., 0., 0.],
        row2: [0., 0., 1., 0.],
        ..Default::default()
    }];
    let poses = if frame.poses.is_empty() {
        &identity[..]
    } else {
        frame.poses
    };
    let binding = |slot, usage, data: &[u8]| {
        let buffer = device.create_buffer_init(&gpu::util::BufferInitDescriptor {
            label: None,
            contents: data,
            usage,
        });
        device.create_bind_group(&gpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(slot),
            entries: &[gpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        })
    };
    let camera = binding(
        0,
        gpu::BufferUsages::UNIFORM,
        bytemuck::cast_slice(&frame.camera.to_cols_array()),
    );
    let material = device.create_bind_group(&gpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[],
    });
    let instances = binding(2, gpu::BufferUsages::STORAGE, bytemuck::cast_slice(poses));
    let [r, g, b, a] = frame.clear;
    let mut pass = enc.begin_render_pass(&gpu::RenderPassDescriptor {
        label: Some("opaque"),
        color_attachments: &[Some(gpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: gpu::Operations {
                load: gpu::LoadOp::Clear(gpu::Color { r, g, b, a }),
                store: gpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &camera, &[]);
    pass.set_bind_group(1, &material, &[]);
    pass.set_bind_group(2, &instances, &[]);
    pass.set_vertex_buffer(0, vertices.slice(..));
    pass.draw(0..frame.vertices.len() as u32, 0..poses.len() as u32);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lost_device_restores_registered_geometry() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let mat = gpu.register_material(MaterialDesc::default()).unwrap();
        let mut builder = MeshBuilder::default();
        builder.add_icosphere(0.8, 1);
        let mesh = gpu.register_mesh(builder, mat).unwrap();
        let camera =
            CameraDesc::perspective(glam::Vec3::Z * 3., glam::Vec3::ZERO, 0.85, 1., 0.1, 12.);
        let mut packet = FramePacket::scene(camera);
        let poses = [PoseInstance80B {
            row0: [1., 0., 0., 0.],
            row1: [0., 1., 0., 0.],
            row2: [0., 0., 1., 0.],
            ..Default::default()
        }];
        let ranges = [(mesh, 0, 1)];
        packet.poses = &poses;
        packet.mesh_ranges = &ranges;
        let expected = gpu.render_offscreen_rgba(&packet, 43, 43).unwrap();
        gpu.device.destroy();
        gpu.device.poll(gpu::Maintain::Wait);
        assert_eq!(gpu.recovery_state(), GpuRecoveryState::Lost);
        gpu.recover().unwrap();
        assert_eq!(gpu.recovery_state(), GpuRecoveryState::Ready);
        assert_eq!(
            gpu.render_offscreen_rgba(&packet, 43, 43).unwrap(),
            expected
        );
    }
}
