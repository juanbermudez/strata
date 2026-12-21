use crate::{
    geometry::{MeshBuilder, Vertex44B},
    graph::{Counts, Graph, UiSource, FORMAT},
    shading, *,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
#[cfg(not(all(target_arch = "wasm32", feature = "web")))]
use std::time::Instant;
#[cfg(all(target_arch = "wasm32", feature = "web"))]
use web_time::Instant;
use wgpu::{self as gpu, util::DeviceExt};

/// Controls decoupled internal 3D scene resolution, MSAA sample count, and optional
/// planar reflections relative to native display presentation resolution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderScaleConfig {
    pub max_internal_width: u32,
    pub max_internal_height: u32,
    pub scale_factor: f32,
    pub msaa_samples: u32,
    pub planar_reflections: bool,
}

impl Default for RenderScaleConfig {
    fn default() -> Self {
        Self {
            max_internal_width: 1920,
            max_internal_height: 1200,
            scale_factor: 1.0,
            msaa_samples: 1,
            planar_reflections: false,
        }
    }
}

impl RenderScaleConfig {
    /// Compute the internal 3D scene dimensions from native presentation dimensions,
    /// clamping proportionally to `max_internal_width × max_internal_height` while
    /// preserving the exact aspect ratio.
    pub fn compute_scene_size(&self, surface_size: [u32; 2]) -> [u32; 2] {
        let sw = surface_size[0].max(1);
        let sh = surface_size[1].max(1);
        let factor = if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            f64::from(self.scale_factor.clamp(0.1, 4.0))
        } else {
            1.0
        };
        let mut w = f64::from(sw) * factor;
        let mut h = f64::from(sh) * factor;

        let mut clamp_scale = 1.0f64;
        if self.max_internal_width > 0 && w > f64::from(self.max_internal_width) {
            clamp_scale = clamp_scale.min(f64::from(self.max_internal_width) / w);
        }
        if self.max_internal_height > 0 && h > f64::from(self.max_internal_height) {
            clamp_scale = clamp_scale.min(f64::from(self.max_internal_height) / h);
        }
        w *= clamp_scale;
        h *= clamp_scale;

        let mut out_w = (w.round() as u32).max(1);
        let mut out_h = (h.round() as u32).max(1);
        if self.max_internal_width > 0 {
            out_w = out_w.min(self.max_internal_width);
        }
        if self.max_internal_height > 0 {
            out_h = out_h.min(self.max_internal_height);
        }
        [out_w, out_h]
    }
}

#[derive(Clone, Debug, Default)]
pub struct RenderTelemetry {
    pub draw_calls: u32,
    pub triangle_count: u64,
    /// Wall time through submit (presentation) or completed readback (offscreen).
    pub frame_ms: f64,
    pub msaa_samples: u32,
    pub scene_size: [u32; 2],
    pub surface_size: [u32; 2],
    pub adapter_name: String,
    pub backend_name: String,
    pub deform_dispatches: u32,
    pub deform_arena_full: u32,
    pub peak_tracked_bytes: u64,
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

pub struct FrameFence(#[cfg(feature = "native")] gpu::SubmissionIndex);

/// A submitted linear RGBA16F capture. Mapped rows include copy alignment padding.
pub struct LinearFrameReadback {
    pub buffer: gpu::Buffer,
    pub bytes_per_row: u32,
}

pub struct WgpuRenderer {
    pub adapter: gpu::AdapterInfo,
    instance: gpu::Instance,
    physical: gpu::Adapter,
    device: gpu::Device,
    queue: gpu::Queue,
    pipeline: gpu::RenderPipeline,
    graph: Graph,
    scale_config: RenderScaleConfig,
    surface: Option<Presentation>,
    lost: Arc<AtomicBool>,
    attempts: u8,
    stats: Mutex<RenderTelemetry>,
    submission: Mutex<()>,
}
fn resolve_sample_count(a: &gpu::Adapter, requested: u32) -> u32 {
    if requested <= 1 {
        return 1;
    }
    let hdr = a.get_texture_format_features(shading::HDR);
    let aux = a.get_texture_format_features(shading::AUX);
    let depth = a.get_texture_format_features(shading::DEPTH);
    if hdr.flags.sample_count_supported(4)
        && aux.flags.sample_count_supported(4)
        && depth.flags.sample_count_supported(4)
        && hdr
            .flags
            .contains(gpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
        && aux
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
        let required_features = physical.features()
            & (gpu::Features::RG11B10UFLOAT_RENDERABLE | gpu::Features::TIMESTAMP_QUERY);
        let (device, queue) = physical
            .request_device(
                &gpu::DeviceDescriptor {
                    required_features,
                    ..Default::default()
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
        let lost = on_loss(&device);
        let scale_config = RenderScaleConfig::default();
        let samples = resolve_sample_count(&physical, scale_config.msaa_samples);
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
            scale_config,
            surface: None,
            lost,
            attempts: 0,
            stats: Default::default(),
            submission: Default::default(),
        })
    }
    #[cfg(feature = "native")]
    pub fn open() -> Result<Self, String> {
        pollster::block_on(Self::new())
    }
    pub fn set_render_scale_config(&mut self, cfg: RenderScaleConfig) {
        self.scale_config = cfg;
        let samples = resolve_sample_count(&self.physical, cfg.msaa_samples);
        self.graph.set_samples(&self.device, samples);
    }
    pub fn render_scale_config(&self) -> RenderScaleConfig {
        self.scale_config
    }
    pub fn telemetry(&self) -> RenderTelemetry {
        self.stats.lock().unwrap().clone()
    }
    fn record(&self, start: Instant, counts: Counts, scene_size: [u32; 2], surface_size: [u32; 2]) {
        *self.stats.lock().unwrap() = RenderTelemetry {
            draw_calls: counts.calls,
            triangle_count: counts.triangles,
            frame_ms: start.elapsed().as_secs_f64() * 1000.,
            msaa_samples: self.graph.samples,
            scene_size,
            surface_size,
            adapter_name: self.adapter.name.clone(),
            backend_name: format!("{:?}", self.adapter.backend),
            deform_dispatches: counts.deform_dispatches,
            deform_arena_full: counts.deform_arena_full,
            peak_tracked_bytes: 0,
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
    #[cfg(feature = "native")]
    pub fn recover(&mut self) -> Result<(), String> {
        pollster::block_on(self.recover_async())
    }

    pub async fn recover_async(&mut self) -> Result<(), String> {
        match self.recovery_state() {
            GpuRecoveryState::Ready => return Ok(()),
            GpuRecoveryState::Exhausted => return Err("device recovery exhausted".into()),
            _ => {}
        }
        self.attempts += 1;
        let required_features = self.physical.features()
            & (gpu::Features::RG11B10UFLOAT_RENDERABLE | gpu::Features::TIMESTAMP_QUERY);
        let (d, q) = self
            .physical
            .request_device(
                &gpu::DeviceDescriptor {
                    required_features,
                    ..Default::default()
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
        let samples = resolve_sample_count(&self.physical, self.scale_config.msaa_samples);
        let graph = self.graph.restore(&d, &q, samples)?;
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
    /// Register a linear, filterable RGBA16F field. Signed heights survive device recovery.
    pub fn register_float_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[f32],
    ) -> Result<TextureHandle, String> {
        let limit = self.device.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || u64::from(width) * u64::from(height) * 4 != rgba.len() as u64
        {
            return Err("invalid float texture dimensions or component count".into());
        }
        if rgba.iter().any(|x| !x.is_finite() || x.abs() > 65504.) {
            return Err("invalid RGBA16F components".into());
        }
        self.graph.register_hdr_pixels(
            &self.device,
            &self.queue,
            width,
            height,
            bytemuck::cast_slice(rgba).to_vec(),
        )
    }

    /// Refresh an existing linear RGBA16F texture in place without leaking handles.
    /// Same-size updates reuse the GPU texture and update the CPU recovery copy.
    pub fn update_float_texture(
        &mut self,
        handle: TextureHandle,
        width: u32,
        height: u32,
        rgba: &[f32],
    ) -> Result<(), String> {
        let limit = self.device.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || u64::from(width) * u64::from(height) * 4 != rgba.len() as u64
        {
            return Err("invalid float texture dimensions or component count".into());
        }
        if rgba.iter().any(|x| !x.is_finite() || x.abs() > 65504.) {
            return Err("invalid RGBA16F components".into());
        }
        self.graph.update_hdr_pixels(
            &self.device,
            &self.queue,
            handle,
            width,
            height,
            bytemuck::cast_slice(rgba).to_vec(),
        )
    }

    #[cfg(feature = "image-codecs")]
    pub fn register_texture(
        &mut self,
        image: image::RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.register_pixels(image.into(), srgb)
    }

    pub fn register_pixels(&mut self, pixels: Pixels, srgb: bool) -> Result<TextureHandle, String> {
        self.graph
            .register_texture(&self.device, &self.queue, pixels, srgb)
    }

    pub fn register_pixel_mips(
        &mut self,
        levels: Vec<Pixels>,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.graph
            .register_mips(&self.device, &self.queue, levels, srgb)
    }

    /// Decode a 32-bit Radiance RGBE `.hdr` panorama and upload it to the GPU as
    /// linear `Rgba16Float` without 8-bit SDR clipping.
    pub fn register_hdr_texture(&mut self, bytes: &[u8]) -> Result<TextureHandle, String> {
        self.graph
            .register_hdr_texture(&self.device, &self.queue, bytes)
    }

    /// Decode a 32-bit Radiance RGBE `.hdr` panorama, apply linear RGB exposure/tint scaling,
    /// and upload it to the GPU as linear `Rgba16Float`.
    pub fn register_hdr_texture_scaled(
        &mut self,
        bytes: &[u8],
        rgb_scale: [f32; 3],
    ) -> Result<TextureHandle, String> {
        self.graph
            .register_hdr_texture_scaled(&self.device, &self.queue, bytes, rgb_scale)
    }

    /// Attach or clear a 2D scenic backdrop vista plate paired with an HDR/SDR sky panorama.
    /// The paired sky panorama continues driving diffuse SH and specular cubemap IBL while
    /// the scenic backdrop plate renders cleanly in the visual sky pass. Preserved across
    /// GPU device recovery.
    pub fn set_sky_backdrop(
        &mut self,
        sky_panorama: TextureHandle,
        backdrop: Option<TextureHandle>,
    ) -> Result<(), String> {
        self.graph.set_sky_backdrop(sky_panorama, backdrop)
    }

    /// Bind a global 2×2 tileable micro-detail normal & roughness atlas used by
    /// PBR materials with `detail_strength > 0.0` (Reoriented Normal Mapping).
    pub fn set_micro_detail_atlas(
        &mut self,
        normal_atlas: TextureHandle,
        rough_atlas: TextureHandle,
    ) -> Result<(), String> {
        self.graph
            .set_micro_detail_atlas(&self.device, &self.queue, normal_atlas, rough_atlas)
    }

    /// Attach or clear 3-layer height-map blended PBR terrain maps, Parallax Occlusion
    /// Mapping (POM), and wet puddle cavity pooling for a registered terrain mesh.
    pub fn set_terrain_layers(
        &mut self,
        mesh: MeshHandle,
        layers: Option<TerrainLayersDesc>,
    ) -> Result<(), String> {
        self.set_terrain_layers_with_macro(mesh, layers, TerrainMacroParams::default())
    }

    /// Configure layer maps and macro variation in a single upload.
    pub fn set_terrain_layers_with_macro(
        &mut self,
        mesh: MeshHandle,
        layers: Option<TerrainLayersDesc>,
        variation: TerrainMacroParams,
    ) -> Result<(), String> {
        self.graph
            .set_terrain_layers(&self.device, &self.queue, mesh, layers, variation)
    }

    /// Bind a 4×2 (8-slot) projected decal atlas (albedo, tangent normal, ARM, emissive).
    /// Preserved automatically across GPU device recovery.
    pub fn set_decal_atlas(
        &mut self,
        albedo: TextureHandle,
        normal: TextureHandle,
        arm: TextureHandle,
        emissive: TextureHandle,
    ) -> Result<(), String> {
        self.graph.set_decal_atlas(albedo, normal, arm, emissive)
    }

    /// Bind custom 6-point directional lightmap (`RLT` + `BBF`) and blackbody emission (`Fire`)
    /// flipbooks for explosions and smoke plumes. Preserved automatically across device recovery.
    pub fn set_pyro_flipbooks(&mut self, set: PyroFlipbookSet) -> Result<(), String> {
        self.graph.set_pyro_flipbooks(&self.device, set)
    }

    /// Upload tightly packed RGBA8 with premultiplied sRGB channels, as produced by tiny-skia.
    pub fn upload_ui_rgba_texture(
        &mut self,
        width: u32,
        height: u32,
        premul_rgba: &[u8],
    ) -> Result<TextureHandle, String> {
        let image = Graph::ui_image(&self.device, width, height, premul_rgba)?;
        self.register_pixels(image, true)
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

    #[cfg(feature = "image-codecs")]
    pub fn register_atlas(
        &mut self,
        atlas: geometry::HeroAtlas,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.register_pixel_mips(atlas.levels.into_iter().map(Pixels::from).collect(), srgb)
    }
    #[cfg(feature = "image-codecs")]
    pub fn update_texture(
        &mut self,
        id: TextureHandle,
        image: image::RgbaImage,
    ) -> Result<(), String> {
        self.update_pixels(id, image.into())
    }
    pub fn update_pixels(&mut self, id: TextureHandle, pixels: Pixels) -> Result<(), String> {
        self.graph
            .update_texture(&self.device, &self.queue, id, pixels)
    }
    pub fn register_material(&mut self, m: MaterialDesc) -> Result<MaterialHandle, String> {
        self.graph.register_material(&self.device, m)
    }

    /// Register an immutable response texture: straight RGB (`srgb` describes RGB only) plus
    /// linear susceptibility in alpha, with a full independent-channel box mip chain.
    #[cfg(feature = "image-codecs")]
    pub fn register_response_texture(
        &mut self,
        image: image::RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.register_response_pixels(image.into(), srgb)
    }

    /// Register raw RGBA8 response pixels and generate independent-channel mips.
    pub fn register_response_pixels(
        &mut self,
        pixels: Pixels,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.graph
            .register_response_texture(&self.device, &self.queue, pixels, srgb)
    }

    /// Register a material whose `emissive` response texture and pose damage/wear reveal an
    /// authored substrate (mode 1). `desc.emissive` must come from `register_response_texture`.
    pub fn register_material_with_response(
        &mut self,
        desc: MaterialDesc,
        response: SurfaceResponseDesc,
    ) -> Result<MaterialHandle, String> {
        self.graph
            .register_material_with_response(&self.device, desc, response)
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
    #[cfg(all(feature = "gltf-import", feature = "image-codecs"))]
    pub fn register_glb(&mut self, bytes: &[u8]) -> Result<Vec<MeshHandle>, String> {
        self.register_scene(geometry::load_glb_bytes(bytes)?)
    }

    #[cfg(all(feature = "gltf-import", feature = "image-codecs"))]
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
                alpha_cutoff: m.alpha_cutoff,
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
    #[allow(clippy::too_many_arguments)]
    fn encode(
        &self,
        enc: &mut gpu::CommandEncoder,
        f: &FramePacket,
        ui: &UiComposition,
        surface_size: [u32; 2],
        out: &gpu::TextureView,
        out_format: gpu::TextureFormat,
        flat_pipe: &gpu::RenderPipeline,
    ) -> Result<(Counts, [u32; 2]), String> {
        // Resolve the single UI source once, before any GPU write.
        let source = UiSource::resolve(f.ui, ui)?;
        if let Some(c) = f.camera_desc {
            let scene_size = self.scale_config.compute_scene_size(surface_size);
            let counts = self.graph.encode(
                &self.device,
                &self.queue,
                enc,
                f,
                c,
                scene_size,
                surface_size,
                out,
                out_format,
                self.scale_config.planar_reflections,
                source,
            )?;
            return Ok((counts, scene_size));
        }
        if !source.is_empty() {
            return Err("UI composition requires a scene camera".into());
        }
        if f.diagnostic_exterior.is_some() {
            return Err("diagnostic exterior requires a scene camera".into());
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
        draw(&self.device, enc, out, flat_pipe, f, &verts);
        Ok((
            Counts {
                calls: 1,
                triangles: (f.vertices.len() / 3 * f.poses.len().max(1)) as u64,
                ..Default::default()
            },
            surface_size,
        ))
    }
    /// Run a batch with wgpu validation errors returned to the caller.
    #[cfg(feature = "native")]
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
        self.submit_frame_with_ui(frame, &UiComposition::default(), target)
    }

    /// Submit with an explicit borrowed UI composition (mutually exclusive with `frame.ui`).
    pub fn submit_frame_with_ui(
        &self,
        frame: &FramePacket<'_>,
        ui: &UiComposition<'_>,
        target: &FrameTarget,
    ) -> Result<FrameFence, String> {
        let _serial = self.submission.lock().unwrap();
        let start = Instant::now();
        if self.recovery_state() != GpuRecoveryState::Ready {
            return Err("device lost; call recover".into());
        }
        let mut enc = self.device.create_command_encoder(&Default::default());
        let (counts, scene_size) = self.encode(
            &mut enc,
            frame,
            ui,
            target.size,
            &target.view,
            FORMAT,
            &self.pipeline,
        )?;
        let _submission = self.queue.submit(Some(enc.finish()));
        let fence = FrameFence(
            #[cfg(feature = "native")]
            _submission,
        );
        self.record(start, counts, scene_size, target.size);
        Ok(fence)
    }

    #[cfg(feature = "native")]
    pub fn wait_frame(&self, fence: FrameFence) {
        self.device
            .poll(gpu::Maintain::WaitForSubmissionIndex(fence.0));
    }

    #[cfg(feature = "native")]
    pub fn render_offscreen_rgba(
        &self,
        frame: &FramePacket,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        self.render_offscreen_rgba_with_ui(frame, &UiComposition::default(), width, height)
    }

    /// Offscreen sRGB readback with an explicit borrowed UI composition.
    #[cfg(feature = "native")]
    pub fn render_offscreen_rgba_with_ui(
        &self,
        frame: &FramePacket<'_>,
        ui: &UiComposition<'_>,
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
        let surface_size = [width, height];
        let (counts, scene_size) = self.encode(
            &mut enc,
            frame,
            ui,
            surface_size,
            &view,
            FORMAT,
            &self.pipeline,
        )?;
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
        self.record(start, counts, scene_size, surface_size);
        Ok(pixels)
    }
    /// Benchmark `warmup + frames` offscreen encodes, recording GPU frame
    /// duration via render-pass timestamps when available or a per-submission
    /// GPU completion wait otherwise.
    #[cfg(feature = "native")]
    pub fn benchmark_frame_gpu_ms(
        &self,
        frame: &FramePacket<'_>,
        width: u32,
        height: u32,
        warmup: usize,
        frames: usize,
    ) -> Result<(Vec<f64>, &'static str, RenderTelemetry), String> {
        let _serial = self.submission.lock().unwrap();
        let target = self.create_frame_target(width, height)?;
        let has_ts = self
            .device
            .features()
            .contains(gpu::Features::TIMESTAMP_QUERY);
        let period_ns = f64::from(self.queue.get_timestamp_period());
        let ts = has_ts.then(|| {
            let marker_shader = self.device.create_shader_module(gpu::ShaderModuleDescriptor {
                label: Some("rigid_ab_ts_marker"),
                source: gpu::ShaderSource::Wgsl(
                    "@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f { let p = array(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.)); return vec4f(p[i], 0., 1.); } @fragment fn fs() -> @location(0) vec4f { return vec4f(1.); }".into(),
                ),
            });
            let marker_pipeline = self
                .device
                .create_render_pipeline(&gpu::RenderPipelineDescriptor {
                    label: Some("rigid_ab_ts_marker"),
                    layout: None,
                    vertex: gpu::VertexState {
                        module: &marker_shader,
                        entry_point: Some("vs"),
                        buffers: &[],
                        compilation_options: Default::default(),
                    },
                    fragment: Some(gpu::FragmentState {
                        module: &marker_shader,
                        entry_point: Some("fs"),
                        compilation_options: Default::default(),
                        targets: &[Some(gpu::TextureFormat::Rgba8Unorm.into())],
                    }),
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    multiview: None,
                    cache: None,
                });
            let marker = self
                .device
                .create_texture(&gpu::TextureDescriptor {
                    label: Some("rigid_ab_ts_marker"),
                    size: gpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: gpu::TextureDimension::D2,
                    format: gpu::TextureFormat::Rgba8Unorm,
                    usage: gpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&Default::default());
            let query_set = self.device.create_query_set(&gpu::QuerySetDescriptor {
                label: Some("rigid_ab_ts"),
                ty: gpu::QueryType::Timestamp,
                count: 2,
            });
            let resolve_buf = self.device.create_buffer(&gpu::BufferDescriptor {
                label: Some("rigid_ab_ts_resolve"),
                size: 16,
                usage: gpu::BufferUsages::QUERY_RESOLVE | gpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let readback_buf = self.device.create_buffer(&gpu::BufferDescriptor {
                label: Some("rigid_ab_ts_readback"),
                size: 16,
                usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            (
                marker,
                marker_pipeline,
                query_set,
                resolve_buf,
                readback_buf,
            )
        });
        let mut last_counts = Counts::default();
        let mut last_scene = [0u32; 2];
        let mut samples = Vec::with_capacity(frames);
        let surface_size = [width, height];
        for i in 0..(warmup + frames) {
            let start = Instant::now();
            let mut enc = self.device.create_command_encoder(&Default::default());
            if let Some((marker, marker_pipeline, qs, _, _)) = &ts {
                timestamp_marker(&mut enc, marker, marker_pipeline, qs, None, Some(0));
            }
            let (counts, scene_size) = self.encode(
                &mut enc,
                frame,
                &UiComposition::default(),
                surface_size,
                &target.view,
                FORMAT,
                &self.pipeline,
            )?;
            if let Some((marker, marker_pipeline, qs, _, _)) = &ts {
                timestamp_marker(&mut enc, marker, marker_pipeline, qs, Some(1), None);
            }
            let sub = self.queue.submit(Some(enc.finish()));
            last_counts = counts;
            last_scene = scene_size;
            if let Some((_, _, qs, rb, rd)) = &ts {
                self.device.poll(gpu::Maintain::WaitForSubmissionIndex(sub));
                let mut resolve_enc = self.device.create_command_encoder(&Default::default());
                resolve_enc.resolve_query_set(qs, 0..2, rb, 0);
                resolve_enc.copy_buffer_to_buffer(rb, 0, rd, 0, 16);
                let resolve_sub = self.queue.submit(Some(resolve_enc.finish()));
                let slice = rd.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(gpu::MapMode::Read, move |r| {
                    let _ = tx.send(r);
                });
                self.device
                    .poll(gpu::Maintain::WaitForSubmissionIndex(resolve_sub));
                rx.recv()
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                let raw = slice.get_mapped_range();
                let t0 = u64::from_le_bytes(raw[0..8].try_into().unwrap());
                let t1 = u64::from_le_bytes(raw[8..16].try_into().unwrap());
                drop(raw);
                rd.unmap();
                if i >= warmup {
                    if t0 == 0 || t1 <= t0 {
                        return Err(format!("invalid GPU timestamps: {t0}, {t1}"));
                    }
                    let delta = (t1 - t0) as f64;
                    samples.push((delta * period_ns) / 1_000_000.0);
                }
            } else {
                self.device.poll(gpu::Maintain::WaitForSubmissionIndex(sub));
                if i >= warmup {
                    samples.push(start.elapsed().as_secs_f64() * 1000.0);
                }
            }
        }
        self.record(Instant::now(), last_counts, last_scene, surface_size);
        let source = if has_ts {
            "gpu_pass_timestamps"
        } else {
            "cpu_submit_wait"
        };
        Ok((samples, source, self.telemetry()))
    }
    /// Submit a linear RGBA16F diagnostic capture for asynchronous buffer mapping.
    pub fn submit_linear_frame_readback(
        &self,
        frame: &FramePacket<'_>,
        width: u32,
        height: u32,
    ) -> Result<LinearFrameReadback, String> {
        let _serial = self.submission.lock().unwrap();
        let start = Instant::now();
        let (readback, counts, scene_size) = self.encode_linear_readback(frame, width, height)?;
        self.record(start, counts, scene_size, [width, height]);
        Ok(readback)
    }

    fn encode_linear_readback(
        &self,
        frame: &FramePacket<'_>,
        width: u32,
        height: u32,
    ) -> Result<(LinearFrameReadback, Counts, [u32; 2]), String> {
        if frame.diagnostic_exterior.is_none() {
            return Err("linear float readback requires a diagnostic exterior".into());
        }
        let camera = frame
            .camera_desc
            .ok_or("diagnostic exterior requires a scene camera")?;
        let no_explicit = UiComposition::default();
        let source = UiSource::resolve(frame.ui, &no_explicit)?;
        if self.recovery_state() != GpuRecoveryState::Ready {
            return Err("device lost; call recover".into());
        }
        let limit = self.device.limits();
        if width == 0
            || height == 0
            || width > limit.max_texture_dimension_2d
            || height > limit.max_texture_dimension_2d
        {
            return Err("invalid frame dimensions".into());
        }
        let pitch = (8 * width).next_multiple_of(gpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer_size = u64::from(pitch) * u64::from(height);
        if buffer_size > limit.max_buffer_size {
            return Err("frame exceeds device readback limit".into());
        }
        let surface_size = [width, height];
        let scene_size = self.scale_config.compute_scene_size(surface_size);
        let buffer = self.device.create_buffer(&gpu::BufferDescriptor {
            label: Some("linear readback"),
            size: buffer_size,
            usage: gpu::BufferUsages::MAP_READ | gpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        let (counts, texture) = self.graph.encode_linear(
            &self.device,
            &self.queue,
            &mut enc,
            frame,
            camera,
            scene_size,
            surface_size,
            source,
        )?;
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            gpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: gpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: Some(height),
                },
            },
            gpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(enc.finish()));
        Ok((
            LinearFrameReadback {
                buffer,
                bytes_per_row: pitch,
            },
            counts,
            scene_size,
        ))
    }

    /// Linear float capture of a transmission diagnostic frame (`frame.diagnostic_exterior`
    /// must be `Some`): native-size RGBA, top-left row-major, values above 1 retained.
    #[cfg(feature = "native")]
    pub fn render_offscreen_linear_rgba16f(
        &self,
        frame: &FramePacket<'_>,
        width: u32,
        height: u32,
    ) -> Result<Vec<[f32; 4]>, String> {
        let _serial = self.submission.lock().unwrap();
        let start = Instant::now();
        let (readback, counts, scene_size) = self.encode_linear_readback(frame, width, height)?;
        let slice = readback.buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(gpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device.poll(gpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let data = slice.get_mapped_range();
        let row_bytes = width as usize * 8;
        let mut pixels = Vec::with_capacity(width as usize * height as usize);
        for padded_row in data.chunks_exact(readback.bytes_per_row as usize) {
            for texel in padded_row[..row_bytes].chunks_exact(8) {
                pixels.push(std::array::from_fn(|c| {
                    f16_to_f32(u16::from_le_bytes([texel[2 * c], texel[2 * c + 1]]))
                }));
            }
        }
        drop(data);
        readback.buffer.unmap();
        self.record(start, counts, scene_size, [width, height]);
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
        // Prefer low-latency tear-free presentation to avoid 60 -> 30 FPS FIFO cliffs.
        config.present_mode = if caps.present_modes.contains(&gpu::PresentMode::Mailbox) {
            gpu::PresentMode::Mailbox
        } else if caps.present_modes.contains(&gpu::PresentMode::FifoRelaxed) {
            gpu::PresentMode::FifoRelaxed
        } else {
            gpu::PresentMode::Fifo
        };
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
                s.configure(&self.device);
            }
        }
    }
    pub fn present_frame(&mut self, f: &FramePacket) -> Result<(), String> {
        self.present_frame_packet(f)
    }

    /// Present the same composed frame graph used by offscreen readback directly
    /// to the native presentation swapchain without redundant intermediate blits.
    pub fn present_frame_packet(&mut self, f: &FramePacket) -> Result<(), String> {
        self.present_frame_packet_with_ui(f, &UiComposition::default())
    }

    /// Present with an explicit borrowed UI composition (mutually exclusive with `frame.ui`).
    pub fn present_frame_packet_with_ui(
        &mut self,
        f: &FramePacket<'_>,
        ui: &UiComposition<'_>,
    ) -> Result<(), String> {
        #[cfg(feature = "native")]
        self.recover()?;
        #[cfg(not(feature = "native"))]
        if self.recovery_state() != GpuRecoveryState::Ready {
            return Err("device lost; call recover_async".into());
        }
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
        let surface_size = [s.config.width, s.config.height];
        let (counts, scene_size) = self.encode(
            &mut enc,
            f,
            ui,
            surface_size,
            &dest,
            s.config.format,
            &s.flat_pipeline,
        )?;
        self.queue.submit(Some(enc.finish()));
        image.present();
        self.record(start, counts, scene_size, surface_size);
        Ok(())
    }

    pub fn register_deform_mesh(
        &mut self,
        _mesh: &strata_asset::Str2Mesh,
    ) -> Result<crate::organic::DeformMeshHandle, String> {
        Err("register_deform_mesh unimplemented".into())
    }

    pub fn present_scene(
        &mut self,
        submission: &crate::organic::SceneSubmission<'_>,
    ) -> Result<(), String> {
        let _ = (
            submission.deform,
            submission.views,
            submission.ui,
            submission.view_time,
        );
        self.present_frame_packet_with_ui(submission.packet, &UiComposition::default())
    }
}
#[cfg(feature = "native")]
impl RendererBackend for WgpuRenderer {
    fn render(&self, f: &FramePacket, w: u32, h: u32) -> Result<Vec<u8>, String> {
        self.render_offscreen_rgba(f, w, h)
    }
}
struct Presentation {
    surface: gpu::Surface<'static>,
    config: gpu::SurfaceConfiguration,
    visible: bool,
    flat_pipeline: gpu::RenderPipeline,
}
impl Presentation {
    fn new(
        d: &gpu::Device,
        surface: gpu::Surface<'static>,
        config: gpu::SurfaceConfiguration,
        visible: bool,
    ) -> Self {
        surface.configure(d, &config);
        let flat_pipeline = make_pipeline(d, config.format);
        Self {
            surface,
            config,
            visible,
            flat_pipeline,
        }
    }
    fn configure(&self, d: &gpu::Device) {
        self.surface.configure(d, &self.config);
    }
    fn rebuild(&mut self, d: &gpu::Device) {
        self.surface.configure(d, &self.config);
        self.flat_pipeline = make_pipeline(d, self.config.format);
    }
}
pub struct WindowSurface {
    pub renderer: WgpuRenderer,
}
impl WindowSurface {
    #[cfg(feature = "native")]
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
/// IEEE binary16 to f32, including subnormals, infinities and NaN.
#[cfg(feature = "native")]
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10) & 0x1f;
    let frac = f32::from(h & 0x3ff);
    sign * match exp {
        0 => frac * (2.0f32).powi(-24),
        31 if frac == 0. => f32::INFINITY,
        31 => f32::NAN,
        e => (1.0 + frac / 1024.0) * (2.0f32).powi(i32::from(e) - 15),
    }
}

#[cfg(feature = "native")]
fn timestamp_marker(
    encoder: &mut gpu::CommandEncoder,
    view: &gpu::TextureView,
    pipeline: &gpu::RenderPipeline,
    query_set: &gpu::QuerySet,
    beginning_of_pass_write_index: Option<u32>,
    end_of_pass_write_index: Option<u32>,
) {
    let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
        label: Some("frame timestamp marker"),
        color_attachments: &[Some(gpu::RenderPassColorAttachment {
            view,
            resolve_target: None,
            ops: gpu::Operations {
                load: gpu::LoadOp::Clear(gpu::Color::BLACK),
                store: gpu::StoreOp::Store,
            },
        })],
        timestamp_writes: Some(gpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index,
            end_of_pass_write_index,
        }),
        ..Default::default()
    });
    pass.set_pipeline(pipeline);
    pass.draw(0..3, 0..1);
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
    fn render_scale_config_preserves_aspect_ratio_and_clamps_retina() {
        let cfg = RenderScaleConfig::default();
        assert_eq!(cfg.msaa_samples, 1);
        assert!(!cfg.planar_reflections);
        assert_eq!(cfg.compute_scene_size([3456, 2234]), [1856, 1200]);
        assert_eq!(cfg.compute_scene_size([1280, 720]), [1280, 720]);
        assert_eq!(cfg.compute_scene_size([1920, 1080]), [1920, 1080]);
        assert_eq!(cfg.compute_scene_size([1920, 1200]), [1920, 1200]);

        let half = RenderScaleConfig {
            scale_factor: 0.5,
            ..Default::default()
        };
        assert_eq!(half.compute_scene_size([1920, 1080]), [960, 540]);
    }

    #[test]
    #[cfg(all(feature = "native", feature = "image-codecs"))]
    fn lost_device_restores_registered_geometry() {
        let mut gpu = WgpuRenderer::open().unwrap();
        assert_eq!(
            gpu.device.limits().max_sampled_textures_per_shader_stage,
            16
        );
        let image = |rgba| image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba));
        let normal = gpu
            .register_texture(image([128, 128, 255, 255]), false)
            .unwrap();
        let rough = gpu.register_texture(image([128; 4]), false).unwrap();
        gpu.set_micro_detail_atlas(normal, rough).unwrap();
        let field = gpu
            .register_float_texture(1, 1, &[-1., 0.4, 0., 1.])
            .unwrap();
        let mat = gpu
            .register_material(MaterialDesc {
                detail_strength: 1.,
                ground_blend_height: 1.,
                ..Default::default()
            })
            .unwrap();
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
        packet.ground_field = Some(GroundFieldDesc {
            texture: field,
            origin: [-1.; 2],
            size: [2.; 2],
            mean_albedo: [0.2; 3],
            occluder_height: 4.,
            occluder_scatter: [0.1; 3],
            eye_ground_height: -1.,
        });
        let before = gpu.render_offscreen_rgba(&packet, 43, 43).unwrap();
        gpu.update_texture(normal, image([210, 80, 200, 255]))
            .unwrap();
        let changed_normal = gpu.render_offscreen_rgba(&packet, 43, 43).unwrap();
        assert_ne!(before, changed_normal);
        gpu.update_texture(rough, image([0; 4])).unwrap();
        let expected = gpu.render_offscreen_rgba(&packet, 43, 43).unwrap();
        assert_ne!(expected, changed_normal);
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

    #[test]
    #[cfg(all(feature = "native", feature = "image-codecs"))]
    fn lost_device_restores_decal_atlas_and_pyro_flipbooks() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let tex_a = gpu
            .register_texture(
                image::RgbaImage::from_pixel(16, 8, image::Rgba([220, 40, 20, 240])),
                true,
            )
            .unwrap();
        let tex_n = gpu
            .register_texture(
                image::RgbaImage::from_pixel(16, 8, image::Rgba([128, 128, 255, 255])),
                false,
            )
            .unwrap();
        let tex_arm = gpu
            .register_texture(
                image::RgbaImage::from_pixel(16, 8, image::Rgba([240, 180, 0, 255])),
                false,
            )
            .unwrap();
        let tex_em = gpu
            .register_texture(
                image::RgbaImage::from_pixel(16, 8, image::Rgba([255, 120, 20, 255])),
                true,
            )
            .unwrap();
        gpu.set_decal_atlas(tex_a, tex_n, tex_arm, tex_em).unwrap();
        gpu.set_pyro_flipbooks(PyroFlipbookSet {
            explo_rlt: tex_arm,
            explo_bbf: tex_n,
            explo_fire: tex_em,
            smoke_rlt: tex_arm,
            smoke_bbf: tex_n,
            grid_cols: 4,
            grid_rows: 4,
        })
        .unwrap();

        let mat = gpu.register_material(MaterialDesc::default()).unwrap();
        let mut floor = MeshBuilder::default();
        floor.add_beveled_box(glam::Vec3::new(4.0, 0.2, 4.0), 0.02);
        let mesh = gpu.register_mesh(floor, mat).unwrap();
        let camera = CameraDesc::perspective(
            glam::Vec3::new(0.0, 2.5, 4.0),
            glam::Vec3::ZERO,
            0.75,
            1.0,
            0.1,
            20.0,
        );
        let poses = [PoseInstance80B {
            row0: [1., 0., 0., 0.],
            row1: [0., 1., 0., 0.],
            row2: [0., 0., 1., 0.],
            ..Default::default()
        }];
        let ranges = [(mesh, 0, 1)];
        let decals = [DecalDesc {
            position: [0.0, 0.2, 0.0],
            half_extents: [1.0, 0.4, 1.0],
            yaw: 0.2,
            slot: 0,
            opacity: 0.9,
            emissive_gain: 2.0,
        }];
        let fx = [BillboardFx3D {
            rotation: 0.0,
            center: glam::Vec3::new(0.0, 0.8, 0.0),
            velocity: glam::Vec3::Y,
            radius: 0.7,
            color: glam::Vec3::ONE,
            opacity: 0.9,
            age: 0.2,
            kind: ParticleKind::Blast,
        }];
        let mut packet = FramePacket::scene(camera);
        packet.poses = &poses;
        packet.mesh_ranges = &ranges;
        packet.decals = &decals;
        packet.fx_billboards = &fx;

        let expected = gpu.render_offscreen_rgba(&packet, 64, 64).unwrap();
        gpu.device.destroy();
        gpu.device.poll(gpu::Maintain::Wait);
        assert_eq!(gpu.recovery_state(), GpuRecoveryState::Lost);
        gpu.recover().unwrap();
        assert_eq!(
            gpu.render_offscreen_rgba(&packet, 64, 64).unwrap(),
            expected
        );
    }

    #[test]
    #[cfg(all(feature = "native", feature = "image-codecs"))]
    fn lost_device_restores_response_materials_and_ordered_ui() {
        let mut gpu = WgpuRenderer::open().unwrap();
        let mask = gpu
            .register_response_texture(
                image::RgbaImage::from_fn(32, 32, |x, _| {
                    image::Rgba([40, 10, 0, if x < 16 { 0 } else { 255 }])
                }),
                false,
            )
            .unwrap();
        let mat = gpu
            .register_material_with_response(
                MaterialDesc {
                    color: [0.6, 0.2, 0.1, 1.],
                    emissive: Some(mask),
                    ..Default::default()
                },
                SurfaceResponseDesc {
                    substrate_rgb: [0.1, 0.3, 0.5],
                    substrate_roughness: 0.3,
                    substrate_metallic: 0.8,
                    damage_scale: 1.,
                    wear_scale: 1.,
                    thermal_gain: 2.,
                    flash_rgb: [0.5, 0.4, 0.3],
                },
            )
            .unwrap();
        let mut builder = MeshBuilder::default();
        builder.add_beveled_box(glam::Vec3::new(1., 1., 0.1), 0.02);
        let mesh = gpu.register_mesh(builder, mat).unwrap();
        let glyph = gpu
            .upload_ui_rgba_texture(1, 1, &[200, 100, 50, 255])
            .unwrap();
        let camera =
            CameraDesc::perspective(glam::Vec3::Z * 3., glam::Vec3::ZERO, 0.85, 1., 0.1, 12.);
        let poses = [PoseInstance80B {
            row0: [1., 0., 0., 0.],
            row1: [0., 1., 0., 0.],
            row2: [0., 0., 1., 0.],
            meta0: [0., 0.7, 0.3, 0.5],
            meta1: [0.4, 0., 0., 0.],
        }];
        let ranges = [(mesh, 0, 1)];
        let paint = |rgba| UiPaint { rgba, clip: None };
        let mut list = UiDisplayList::default();
        let shapes = list
            .push_commands(&[
                UiSdfCmd::Quad {
                    rect: [4., 4., 20., 12.],
                    radius: 3.,
                    paint: paint([0.2, 0., 0., 0.5]),
                },
                UiSdfCmd::Ring {
                    center: [40., 40.],
                    radius: 10.,
                    width: 3.,
                    paint: paint([0., 0.4, 0., 0.4]),
                },
            ])
            .unwrap();
        list.push_screen(UiScreenOp::Shapes(shapes.clone()))
            .unwrap();
        list.push_screen(UiScreenOp::Overlay(UiOverlayQuad::new(
            [0.5, 0.5, 0.2, 0.2],
            glyph,
            [0.5; 4],
        )))
        .unwrap();
        list.push_screen(UiScreenOp::Shapes(shapes)).unwrap();
        let mut packet = FramePacket::scene(camera);
        packet.poses = &poses;
        packet.mesh_ranges = &ranges;
        packet.ui = Some(&list);
        let expected = gpu.render_offscreen_rgba(&packet, 64, 64).unwrap();
        gpu.device.destroy();
        gpu.device.poll(gpu::Maintain::Wait);
        assert_eq!(gpu.recovery_state(), GpuRecoveryState::Lost);
        gpu.recover().unwrap();
        assert_eq!(
            gpu.render_offscreen_rgba(&packet, 64, 64).unwrap(),
            expected
        );
    }
}
