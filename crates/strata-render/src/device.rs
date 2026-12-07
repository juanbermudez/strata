use crate::{shading, FramePacket, RendererBackend};
use wgpu::{self as gpu, util::DeviceExt};
const FORMAT: gpu::TextureFormat = gpu::TextureFormat::Rgba8UnormSrgb;
pub struct WgpuRenderer {
    pub adapter: gpu::AdapterInfo,
    device: gpu::Device,
    queue: gpu::Queue,
    pipeline: gpu::RenderPipeline,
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
        let adapter = instance
            .request_adapter(&gpu::RequestAdapterOptions::default())
            .await
            .ok_or("no graphics adapter")?;
        let (device, queue) = adapter
            .request_device(&gpu::DeviceDescriptor::default(), None)
            .await
            .map_err(|e| e.to_string())?;
        let pipeline = make_pipeline(&device, FORMAT);
        Ok(Self {
            adapter: adapter.get_info(),
            device,
            queue,
            pipeline,
        })
    }
    pub fn open() -> Result<Self, String> {
        pollster::block_on(Self::new())
    }
}
impl RendererBackend for WgpuRenderer {
    fn render(&self, frame: &FramePacket<'_>, width: u32, height: u32) -> Result<Vec<u8>, String> {
        let limit = self.device.limits();
        if width == 0
            || height == 0
            || width > limit.max_texture_dimension_2d
            || height > limit.max_texture_dimension_2d
        {
            return Err("invalid frame dimensions".into());
        }
        if frame.vertices.is_empty() || frame.vertices.len() % 3 != 0 {
            return Err("expected complete triangles".into());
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
        let vertices = self
            .device
            .create_buffer_init(&gpu::util::BufferInitDescriptor {
                label: Some("positions"),
                contents: bytemuck::cast_slice(frame.vertices),
                usage: gpu::BufferUsages::VERTEX,
            });
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            draw(
                &self.device,
                &mut enc,
                &view,
                &self.pipeline,
                frame,
                &vertices,
            );
        }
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
        let pixels = data
            .chunks_exact(pitch as usize)
            .flat_map(|row| row[..width as usize * 4].iter().copied())
            .collect();
        drop(data);
        out.unmap();
        Ok(pixels)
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
pub struct WindowSurface {
    surface: gpu::Surface<'static>,
    device: gpu::Device,
    queue: gpu::Queue,
    pipeline: gpu::RenderPipeline,
    config: gpu::SurfaceConfiguration,
    visible: bool,
}
impl WindowSurface {
    pub fn open(
        window: impl Into<gpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let instance = gpu::Instance::new(&Default::default());
        let surface = instance.create_surface(window).map_err(|e| e.to_string())?;
        let adapter = pollster::block_on(instance.request_adapter(&gpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .ok_or("no presentation adapter")?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default(), None))
            .map_err(|e| e.to_string())?;
        let config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or("no presentation format")?;
        surface.configure(&device, &config);
        let pipeline = make_pipeline(&device, config.format);
        Ok(Self {
            surface,
            device,
            queue,
            pipeline,
            config,
            visible: width > 0 && height > 0,
        })
    }
    pub fn resize(&mut self, w: u32, h: u32) {
        self.visible = w > 0 && h > 0;
        if self.visible {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config)
        }
    }
    pub fn present(&mut self, frame: &FramePacket) -> Result<(), String> {
        if !self.visible {
            return Ok(());
        }
        let image = match self.surface.get_current_texture() {
            Ok(i) => i,
            Err(gpu::SurfaceError::Lost | gpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Err(gpu::SurfaceError::Timeout) => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let view = image.texture.create_view(&Default::default());
        let vertices = self
            .device
            .create_buffer_init(&gpu::util::BufferInitDescriptor {
                label: Some("positions"),
                contents: bytemuck::cast_slice(frame.vertices),
                usage: gpu::BufferUsages::VERTEX,
            });
        let mut enc = self.device.create_command_encoder(&Default::default());
        draw(
            &self.device,
            &mut enc,
            &view,
            &self.pipeline,
            frame,
            &vertices,
        );
        self.queue.submit(Some(enc.finish()));
        image.present();
        Ok(())
    }
}
