mod damage;
mod decals;
mod imprint;
pub(crate) mod ledger;
mod passes;
mod resources;
mod temporal;
pub(crate) mod ui_sdf;
use crate::{
    geometry::{MeshBuilder, Vertex44B},
    fog_volumes::FogVolumes,
    gpu_particles::{particle_slab, ParticleDrawGroups, ParticleSystem, PyroViews, PARTICLE_SLABS},
    shading::*,
    *,
};
use glam::{Mat4, Vec2, Vec3, Vec4};
use ledger::LayoutId;
use resources::*;
use std::sync::Mutex;
pub(crate) use ui_sdf::UiSource;
use ui_sdf::{UiPlan, UiSdfGpu, UiSdfPass};
use wgpu::{self as g, util::DeviceExt};
pub(crate) const FORMAT: g::TextureFormat = g::TextureFormat::Rgba8UnormSrgb;
fn view(v: &g::TextureView) -> g::BindingResource<'_> {
    g::BindingResource::TextureView(v)
}
fn upload<T: bytemuck::Pod>(
    d: &g::Device,
    label: &str,
    values: &[T],
    usage: g::BufferUsages,
) -> g::Buffer {
    d.create_buffer_init(&g::util::BufferInitDescriptor {
        label: Some(label),
        usage,
        contents: bytemuck::cast_slice(values),
    })
}

fn solid_rgba8_view(d: &g::Device, q: &g::Queue, label: &str, pixel: [u8; 4]) -> g::TextureView {
    let tex = d.create_texture(&g::TextureDescriptor {
        label: Some(label),
        size: g::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: g::TextureDimension::D2,
        format: g::TextureFormat::Rgba8Unorm,
        usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    q.write_texture(
        tex.as_image_copy(),
        &pixel,
        g::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4),
            rows_per_image: Some(1),
        },
        g::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    tex.create_view(&Default::default())
}

fn upload_rgba8_view(
    d: &g::Device,
    q: &g::Queue,
    label: &str,
    img: &Pixels,
) -> g::TextureView {
    let (w, h) = img.dimensions();
    let size = g::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    let tex = d.create_texture(&g::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: g::TextureDimension::D2,
        format: g::TextureFormat::Rgba8Unorm,
        usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    q.write_texture(
        tex.as_image_copy(),
        img.as_bytes(),
        g::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        size,
    );
    tex.create_view(&Default::default())
}

fn solid_float_view(d: &g::Device, q: &g::Queue, label: &str, pixel: [f32; 4]) -> g::TextureView {
    let size = g::Extent3d {
        width: 1,
        height: 1,
        depth_or_array_layers: 1,
    };
    let tex = d.create_texture(&g::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: g::TextureDimension::D2,
        format: HDR,
        usage: g::TextureUsages::RENDER_ATTACHMENT
            | g::TextureUsages::TEXTURE_BINDING
            | g::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let init = crate::ibl::encode_rgba16f(&[pixel]);
    q.write_texture(
        tex.as_image_copy(),
        bytemuck::cast_slice(&init),
        g::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: Some(1),
        },
        size,
    );
    tex.create_view(&Default::default())
}

#[derive(Default)]
struct ExposureState {
    parity: usize,
    last_time: Option<f32>,
    mode: Option<OpticsMode>,
}

#[derive(Default)]
struct SceneBuffers {
    slots: [Option<g::Buffer>; 4],
    lengths: [usize; 4],
    group: Option<g::BindGroup>,
}

struct WorldPipes {
    depth_prepass: g::RenderPipeline,
    depth_prepass_cutout: g::RenderPipeline,
    sky: g::RenderPipeline,
    mesh: g::RenderPipeline,
    mesh_cutout: g::RenderPipeline,
    terrain: g::RenderPipeline,
    terrain_layered: g::RenderPipeline,
    volumetric_upsample: g::RenderPipeline,
    fx: g::RenderPipeline,
    cone: g::RenderPipeline,
    front: g::RenderPipeline,
    back: g::RenderPipeline,
}

#[derive(Clone)]
struct OutputPipes {
    format: g::TextureFormat,
    cabin: g::RenderPipeline,
    canopy: g::RenderPipeline,
    post: g::RenderPipeline,
    copy: g::RenderPipeline,
    upscale: g::RenderPipeline,
    display: g::RenderPipeline,
    ui: g::RenderPipeline,
}

impl OutputPipes {
    fn new(
        d: &g::Device,
        l: &Layouts,
        world: &g::ShaderModule,
        post: &g::ShaderModule,
        quad: &g::ShaderModule,
        format: g::TextureFormat,
    ) -> Self {
        let wl = l.pipeline(d, "pbr_opaque");
        let pl = l.pipeline(d, "post");
        let single = l.pipeline(d, "ui");
        let target = [format];
        let fullscreen = |fs| {
            Pipeline {
                vertex: "screen",
                fragment: Some(fs),
                targets: &target,
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &pl, post)
        };
        let qp = |depth| {
            Pipeline {
                vertex: "vs",
                fragment: Some("fs"),
                targets: &target,
                samples: 1,
                depth,
                cull: None,
                blend: Some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            }
            .build(d, &single, quad)
        };
        Self {
            format,
            cabin: Pipeline {
                vertex: "mesh",
                fragment: Some("cabin"),
                targets: &target,
                samples: 1,
                depth: Some(true),
                cull: None,
                blend: None,
            }
            .build(d, &wl, world),
            canopy: Pipeline {
                vertex: "mesh",
                fragment: Some("canopy"),
                targets: &target,
                samples: 1,
                depth: Some(false),
                cull: None,
                blend: None,
            }
            .build(d, &wl, world),
            post: fullscreen("post"),
            copy: fullscreen("copy_color"),
            upscale: fullscreen("upscale"),
            display: qp(Some(false)),
            ui: qp(None),
        }
    }
}

struct Modules {
    world: g::ShaderModule,
    fx: g::ShaderModule,
    terrain_layered: g::ShaderModule,
    volumetric: g::ShaderModule,
    depth_downsample_1x: g::ShaderModule,
    depth_downsample_msaa: g::ShaderModule,
    gtao: g::ShaderModule,
    ssr: g::ShaderModule,
    post: g::ShaderModule,
    ibl: g::ShaderModule,
    ui: g::ShaderModule,
}

impl Modules {
    fn new(d: &g::Device) -> Self {
        Self {
            world: module(d, WORLD),
            fx: module(d, FX),
            terrain_layered: module(d, TERRAIN_LAYERED),
            volumetric: module(d, VOLUMETRIC),
            depth_downsample_1x: module(d, DEPTH_DOWNSAMPLE_1X),
            depth_downsample_msaa: module(d, DEPTH_DOWNSAMPLE_MSAA),
            gtao: module(d, GTAO),
            ssr: module(d, SSR),
            post: module(d, POST),
            ibl: module(d, IBL),
            ui: module(d, UI),
        }
    }
}

struct Pipes {
    main: WorldPipes,
    mirror: WorldPipes,
    nearest: g::RenderPipeline,
    nearest_1x: g::RenderPipeline,
    depth_downsample: g::RenderPipeline,
    gtao_contact: g::RenderPipeline,
    gtao_blur_h: g::RenderPipeline,
    gtao_blur_v: g::RenderPipeline,
    volumetric_raymarch: g::RenderPipeline,
    ssr: g::RenderPipeline,
    ssr_composite: g::RenderPipeline,
    shadow: g::RenderPipeline,
    shadow_cutout: g::RenderPipeline,
    cabin_hdr: g::RenderPipeline,
    glare: g::RenderPipeline,
    extract: g::RenderPipeline,
    down: g::RenderPipeline,
    bloom_upsample: g::RenderPipeline,
    adapt_exposure: g::RenderPipeline,
    prefilter: g::RenderPipeline,
    integrate: g::RenderPipeline,
    srgb_out: OutputPipes,
}

impl Pipes {
    fn new(d: &g::Device, l: &Layouts, m: &Modules, samples: u32) -> Self {
        let wl = l.pipeline(d, "pbr_opaque");
        let sky_layout = l.pipeline(d, "sky");
        let tl = l.pipeline(d, "terrain_layered");
        let fl = l.pipeline(d, "fx");
        let vl = l.pipeline(d, "volumetric_raymarch");
        let pl = l.pipeline(d, "post");
        let scene_hdr = crate::shading::scene_hdr(d);
        let pair = [scene_hdr, AUX];
        let build = |vs, fs, targets: &[g::TextureFormat], samples, depth, cull, blend| {
            Pipeline {
                vertex: vs,
                fragment: fs,
                targets,
                samples,
                depth,
                cull,
                blend,
            }
            .build(d, &wl, &m.world)
        };
        let build_fx = |vs, fs, targets: &[g::TextureFormat], samples, depth, cull, blend| {
            Pipeline {
                vertex: vs,
                fragment: fs,
                targets,
                samples,
                depth,
                cull,
                blend,
            }
            .build(d, &fl, &m.fx)
        };
        let vol_blend = g::BlendState {
            color: g::BlendComponent {
                src_factor: g::BlendFactor::One,
                dst_factor: g::BlendFactor::One,
                operation: g::BlendOperation::Add,
            },
            alpha: g::BlendComponent {
                src_factor: g::BlendFactor::Zero,
                dst_factor: g::BlendFactor::One,
                operation: g::BlendOperation::Add,
            },
        };
        let pass = |s, mirror| {
            let f = if mirror {
                g::Face::Back
            } else {
                g::Face::Front
            };
            let b = if mirror {
                g::Face::Front
            } else {
                g::Face::Back
            };
            let fx = |cull| {
                build_fx(
                    "fx_vertex",
                    Some("fx"),
                    &pair,
                    s,
                    Some(false),
                    cull,
                    Some(g::BlendState::ALPHA_BLENDING),
                )
            };
            let opaque_fs = if mirror { "pbr_mirror" } else { "pbr_opaque" };
            let cutout_fs = if mirror { "pbr_mirror" } else { "pbr_opaque" };
            let write_depth = mirror;
            WorldPipes {
                depth_prepass: build("mesh", None, &[], s, Some(true), Some(b), None),
                depth_prepass_cutout: build(
                    "mesh_wind",
                    Some("depth_alpha_fs"),
                    &[],
                    s,
                    Some(true),
                    None,
                    None,
                ),
                sky: Pipeline {
                    vertex: "screen",
                    fragment: Some("sky"),
                    targets: &pair,
                    samples: s,
                    depth: Some(false),
                    cull: None,
                    blend: None,
                }
                .build(d, &sky_layout, &m.world),
                mesh: build(
                    "mesh",
                    Some(opaque_fs),
                    &pair,
                    s,
                    Some(write_depth),
                    Some(b),
                    None,
                ),
                mesh_cutout: build(
                    "mesh_wind",
                    Some(cutout_fs),
                    &pair,
                    s,
                    Some(write_depth),
                    None,
                    None,
                ),
                terrain: build(
                    "terrain_vs",
                    Some("terrain"),
                    &pair,
                    s,
                    Some(write_depth),
                    Some(b),
                    None,
                ),
                terrain_layered: Pipeline {
                    vertex: "terrain_vs",
                    fragment: Some("terrain_layered"),
                    targets: &pair,
                    samples: s,
                    depth: Some(write_depth),
                    cull: Some(b),
                    blend: None,
                }
                .build(d, &tl, &m.terrain_layered),
                volumetric_upsample: Pipeline {
                    vertex: "screen",
                    fragment: Some("volumetric_upsample"),
                    targets: &pair,
                    samples: s,
                    depth: Some(false),
                    cull: None,
                    blend: Some(vol_blend),
                }
                .build(d, &pl, &m.ssr),
                fx: fx(None),
                cone: build_fx(
                    "fx_vertex",
                    Some("cone_volume"),
                    &pair,
                    s,
                    Some(false),
                    Some(f),
                    Some(g::BlendState::ALPHA_BLENDING),
                ),
                front: fx(Some(b)),
                back: fx(Some(f)),
            }
        };
        let fullscreen_hdr = |fs| {
            Pipeline {
                vertex: "screen",
                fragment: Some(fs),
                targets: &[HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &pl, &m.post)
        };
        let fullscreen_gtao = |fs| {
            Pipeline {
                vertex: "screen",
                fragment: Some(fs),
                targets: &[g::TextureFormat::Rgba8Unorm],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &pl, &m.gtao)
        };
        let dl_1x = l.pipeline(d, "depth_downsample_1x");
        let nearest_1x = Pipeline {
            vertex: "screen",
            fragment: Some("nearest_depth"),
            targets: &[AUX],
            samples: 1,
            depth: None,
            cull: None,
            blend: None,
        }
        .build(d, &dl_1x, &m.depth_downsample_1x);
        let (depth_downsample, nearest) = if samples > 1 {
            let dl_msaa = l.pipeline(d, "depth_downsample_msaa");
            let ds = Pipeline {
                vertex: "screen",
                fragment: Some("depth_downsample"),
                targets: &[HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &dl_msaa, &m.depth_downsample_msaa);
            let nd = Pipeline {
                vertex: "screen",
                fragment: Some("nearest_depth"),
                targets: &[AUX],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &dl_msaa, &m.depth_downsample_msaa);
            (ds, nd)
        } else {
            let ds = Pipeline {
                vertex: "screen",
                fragment: Some("depth_downsample"),
                targets: &[HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &dl_1x, &m.depth_downsample_1x);
            let nd = Pipeline {
                vertex: "screen",
                fragment: Some("nearest_depth"),
                targets: &[AUX],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &dl_1x, &m.depth_downsample_1x);
            (ds, nd)
        };
        let single = l.pipeline(d, "ibl");
        let bake = |fs| {
            Pipeline {
                vertex: "screen",
                fragment: Some(fs),
                targets: &[HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &single, &m.ibl)
        };
        Self {
            nearest,
            nearest_1x,
            depth_downsample,
            gtao_contact: fullscreen_gtao("gtao_contact"),
            gtao_blur_h: fullscreen_gtao("gtao_blur_h"),
            gtao_blur_v: fullscreen_gtao("gtao_blur_v"),
            volumetric_raymarch: Pipeline {
                vertex: "screen",
                fragment: Some("volumetric_raymarch"),
                targets: &[HDR, HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &vl, &m.volumetric),
            ssr: Pipeline {
                vertex: "screen",
                fragment: Some("ssr_pass"),
                targets: &[HDR],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &pl, &m.ssr),
            ssr_composite: Pipeline {
                vertex: "screen",
                fragment: Some("ssr_composite"),
                targets: &[scene_hdr],
                samples: 1,
                depth: None,
                cull: None,
                blend: Some(g::BlendState::ALPHA_BLENDING),
            }
            .build(d, &pl, &m.ssr),
            main: pass(samples, false),
            mirror: pass(1, true),
            shadow: build(
                "shadow_vertex",
                None,
                &[],
                1,
                Some(true),
                Some(g::Face::Back),
                None,
            ),
            shadow_cutout: build(
                "shadow_alpha_vertex_wind",
                Some("shadow_alpha_fs"),
                &[],
                1,
                Some(true),
                None,
                None,
            ),
            cabin_hdr: build(
                "mesh",
                Some("cabin_hdr"),
                &[scene_hdr],
                1,
                Some(true),
                None,
                None,
            ),
            glare: fullscreen_hdr("glare_filter"),
            extract: fullscreen_hdr("extract"),
            down: fullscreen_hdr("down"),
            bloom_upsample: fullscreen_hdr("bloom_upsample"),
            adapt_exposure: fullscreen_hdr("adapt_exposure"),
            prefilter: bake("prefilter"),
            integrate: bake("integrate"),
            srgb_out: OutputPipes::new(d, l, &m.world, &m.post, &m.ui, FORMAT),
        }
    }
}

/// Builds the pipelines used by the scene renderer on a caller-provided device.
pub fn build_boot_pipelines(d: &g::Device, q: &g::Queue, sample_count: u32) {
    let graph = Graph::new(d, q, sample_count);
    let _diagnostic_canopy = graph.diagnostic_canopy(d);
    let mut ui = graph.ui_gpu.lock().unwrap();
    let _native = ui.pipeline(d, FORMAT, UiSdfPass::Native);
    let _display = ui.pipeline(d, FORMAT, UiSdfPass::Display);
    let _glow = ui.pipeline(d, HDR, UiSdfPass::Glow);
}

#[derive(Default, Clone, Copy)]
pub(crate) struct Counts {
    pub calls: u32,
    pub triangles: u64,
    pub deform_dispatches: u32,
    pub deform_arena_full: u32,
}

impl Counts {
    fn draw(&mut self, p: &mut g::RenderPass, m: &Mesh, first: u32, count: u32) {
        if count == 0 {
            return;
        }
        p.set_vertex_buffer(0, m.vb.slice(..));
        p.set_index_buffer(m.ib.slice(..), g::IndexFormat::Uint32);
        p.draw_indexed(0..m.count, 0, first..first + count);
        self.calls += 1;
        self.triangles += u64::from(m.count / 3) * u64::from(count);
    }
    fn simple(&mut self, p: &mut g::RenderPass, vertices: u32) {
        p.draw(0..vertices, 0..1);
        self.calls += 1;
        self.triangles += u64::from(vertices / 3);
    }
}

#[derive(Clone)]
struct FrameGroups {
    uniform: g::Buffer,
    mesh_group: g::BindGroup,
    sky_group: g::BindGroup,
}

struct FrameBinding {
    texture: g::TextureView,
    equirect: bool,
    uniform: g::Buffer,
    groups: FrameGroups,
    bytes: Vec<u8>,
}

pub(crate) struct Graph {
    bindings: Mutex<Vec<Option<FrameBinding>>>,
    effects: Mutex<Vec<EffectRaw>>,
    uploads: [Mutex<SceneBuffers>; 3],
    decals: decals::DecalGrid,
    damage: Mutex<damage::DamageCache>,
    layouts: Layouts,
    modules: Modules,
    p: Pipes,
    output_cache: Mutex<Vec<OutputPipes>>,
    ui_plan: Mutex<UiPlan>,
    ui_gpu: Mutex<UiSdfGpu>,
    diag_targets: Mutex<Option<DiagTargets>>,
    diag_canopy: Mutex<Option<g::RenderPipeline>>,
    clamp: g::Sampler,
    repeat: g::Sampler,
    equirect: g::Sampler,
    cmp: g::Sampler,
    empty: g::BindGroup,
    meshes: Vec<Mesh>,
    materials: Vec<Material>,
    textures: Vec<Texture>,
    detail_atlas: Option<(TextureHandle, TextureHandle)>,
    decal_atlas: Option<[TextureHandle; 4]>,
    pyro_flipbooks: Option<PyroFlipbookSet>,
    pyro_binding: g::BindGroup,
    pyro_views: PyroViews,
    particles: Mutex<Option<ParticleSystem>>,
    fog_volumes: Mutex<Option<FogVolumes>>,
    /// What the fog grid holds when no cloud is alive.
    clear_fog: g::TextureView,
    packed_detail: g::TextureView,
    default_ground: g::TextureView,
    default_ratios: g::TextureView,
    black_tex: g::TextureView,
    white_ao: g::TextureView,
    exposure_views: [g::TextureView; 2],
    exposure_state: Mutex<ExposureState>,
    environment: Mutex<Environment>,
    targets: Mutex<Option<Targets>>,
    temporal: Mutex<Option<temporal::Temporal>>,
    /// Blend each frame with the ones before it. Only for scenes drawn with one sample.
    pub temporal_aa: bool,
    lattice: g::TextureView,
    sky_cloud: g::BindGroup,
    dummy_depth: g::TextureView,
    dummy_spot_depth: g::TextureView,
    quad: Mesh,
    sphere: Mesh,
    cone: Mesh,
    pub samples: u32,
}

impl Graph {
    pub fn new(d: &g::Device, q: &g::Queue, samples: u32) -> Self {
        let layouts = Layouts::new(d);
        let modules = Modules::new(d);
        let p = Pipes::new(d, &layouts, &modules, samples);
        let sampler = |u_mode, v_mode| {
            d.create_sampler(&g::SamplerDescriptor {
                address_mode_u: u_mode,
                address_mode_v: v_mode,
                mag_filter: g::FilterMode::Linear,
                min_filter: g::FilterMode::Linear,
                anisotropy_clamp: if v_mode == g::AddressMode::Repeat {
                    8
                } else {
                    1
                },
                mipmap_filter: g::FilterMode::Linear,
                ..Default::default()
            })
        };
        let clamp = sampler(g::AddressMode::ClampToEdge, g::AddressMode::ClampToEdge);
        let repeat = sampler(g::AddressMode::Repeat, g::AddressMode::Repeat);
        let equirect = sampler(g::AddressMode::Repeat, g::AddressMode::ClampToEdge);
        let empty = bind(d, &layouts.empty, &[]);
        let lattice = noise_volume(d, q);
        let clear_fog = clear_fog_view(d, q);
        let sky_cloud = d.create_bind_group(&g::BindGroupDescriptor {
            label: Some("sky cloud"),
            layout: &layouts.sky_cloud,
            entries: &[
                g::BindGroupEntry {
                    binding: 3,
                    resource: g::BindingResource::Sampler(&clamp),
                },
                g::BindGroupEntry {
                    binding: 5,
                    resource: view(&lattice),
                },
            ],
        });
        let mut sphere = MeshBuilder::default();
        sphere.add_icosphere(1., 3);
        let mut geo = MeshBuilder::default();
        for face in sphere.indices.chunks_exact(3) {
            for (j, &idx) in face.iter().enumerate() {
                let mut v = sphere.vertices[idx as usize];
                v.uv = [[1., 0.], [0., 1.], [0., 0.]][j];
                geo.indices.push(geo.vertices.len() as u32);
                geo.vertices.push(v);
            }
        }
        let mut cone = MeshBuilder::default();
        cone.add_cone(1., 1., 32);
        let quad = MeshBuilder {
            vertices: [[-1., -1.], [1., -1.], [1., 1.], [-1., 1.]]
                .map(|xy| {
                    let p = Vec2::from(xy);
                    Vertex44B::new(p.extend(0.), Vec3::Z, p * 0.5 + 0.5)
                })
                .to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let m = |mesh| mesh_buffer(d, mesh, MaterialHandle(0)).unwrap();

        let packed_detail =
            resources::detail_array(d, q, None, None).expect("default surface maps");
        let black_tex = solid_rgba8_view(d, q, "black fallback", [0, 0, 0, 255]);
        let white_ao = solid_rgba8_view(d, q, "white ao contact", [255, 255, 255, 255]);

        let fallback_pyro = crate::pyro::generate_fallback_pixels();
        let pyro_u = upload(
            d,
            "fallback pyro params",
            &[[
                crate::pyro::FALLBACK_PYRO_COLS as f32,
                crate::pyro::FALLBACK_PYRO_ROWS as f32,
                0.0,
                0.0,
            ]],
            g::BufferUsages::UNIFORM,
        );
        let pyro_explo_rlt =
            upload_rgba8_view(d, q, "fallback explo rlt", &fallback_pyro.explo_rlt);
        let pyro_explo_bbf =
            upload_rgba8_view(d, q, "fallback explo bbf", &fallback_pyro.explo_bbf);
        let pyro_explo_fire =
            upload_rgba8_view(d, q, "fallback explo fire", &fallback_pyro.explo_fire);
        let pyro_smoke_rlt =
            upload_rgba8_view(d, q, "fallback smoke rlt", &fallback_pyro.smoke_rlt);
        let pyro_smoke_bbf =
            upload_rgba8_view(d, q, "fallback smoke bbf", &fallback_pyro.smoke_bbf);
        let pyro_binding = bind(
            d,
            &layouts.pyro,
            &[
                pyro_u.as_entire_binding(),
                view(&pyro_explo_rlt),
                view(&pyro_explo_bbf),
                view(&pyro_explo_fire),
                view(&pyro_smoke_rlt),
                view(&pyro_smoke_bbf),
                g::BindingResource::Sampler(&clamp),
            ],
        );

        let exposure_views = [
            solid_float_view(d, q, "exposure state 0", [1., -2.47, 0., 1.]),
            solid_float_view(d, q, "exposure state 1", [1., -2.47, 0., 1.]),
        ];
        let dummy_depth_tex =
            image_target(d, "empty csm depth", [1, 1], DEPTH, 1, 1, SHADOW_CASCADES);
        let dummy_depth = dummy_depth_tex.create_view(&g::TextureViewDescriptor {
            dimension: Some(g::TextureViewDimension::D2Array),
            ..Default::default()
        });

        let mut g = Self {
            uploads: Default::default(),
            bindings: Default::default(),
            effects: Default::default(),
            decals: decals::DecalGrid::new(d),
            damage: Mutex::default(),
            layouts,
            modules,
            p,
            output_cache: Default::default(),
            ui_plan: Default::default(),
            ui_gpu: Mutex::new(UiSdfGpu::new(d)),
            diag_targets: Mutex::new(None),
            diag_canopy: Mutex::new(None),
            empty,
            clamp,
            repeat,
            equirect,
            cmp: d.create_sampler(&g::SamplerDescriptor {
                compare: Some(g::CompareFunction::LessEqual),
                min_filter: g::FilterMode::Linear,
                mag_filter: g::FilterMode::Linear,
                ..Default::default()
            }),
            meshes: vec![],
            materials: vec![],
            textures: vec![],
            detail_atlas: None,
            decal_atlas: None,
            pyro_flipbooks: None,
            pyro_binding,
            pyro_views: PyroViews {
                params: pyro_u,
                sheets: [
                    pyro_explo_rlt,
                    pyro_explo_bbf,
                    pyro_explo_fire,
                    pyro_smoke_rlt,
                    pyro_smoke_bbf,
                ],
            },
            particles: Mutex::new(None),
            fog_volumes: Mutex::new(None),
            clear_fog,
            packed_detail,
            default_ground: solid_float_view(d, q, "default ground", [-10000., 1., 0., 1.]),
            default_ratios: solid_rgba8_view(d, q, "unit visibility", [255, 255, 0, 255]),
            black_tex,
            white_ao,
            exposure_views,
            exposure_state: Mutex::new(ExposureState::default()),
            environment: Mutex::new(Environment::new(d)),
            targets: Mutex::new(None),
            temporal: Mutex::new(None),
            temporal_aa: false,
            lattice,
            sky_cloud,
            dummy_depth,
            dummy_spot_depth: subview(&dummy_depth_tex, 0, 0),
            sphere: m(geo),
            quad: m(quad),
            cone: m(cone),
            samples,
        };
        for rgba in [[255; 4], [128, 128, 255, 255]] {
            g.register_texture(
                d,
                q,
                Pixels::from_pixel(1, 1, rgba),
                false,
            )
            .unwrap();
        }
        g.register_material(d, Default::default()).unwrap();
        g
    }

    pub(crate) fn set_samples(&mut self, d: &g::Device, samples: u32) {
        if self.samples == samples {
            return;
        }
        self.samples = samples;
        self.p = Pipes::new(d, &self.layouts, &self.modules, samples);
        *self.targets.get_mut().unwrap() = None;
        *self.particles.get_mut().unwrap() = None;
        *self.fog_volumes.get_mut().unwrap() = None;
    }

    fn output_pipes(&self, d: &g::Device, format: g::TextureFormat) -> OutputPipes {
        if format == FORMAT {
            return self.p.srgb_out.clone();
        }
        let mut cache = self.output_cache.lock().unwrap();
        if let Some(found) = cache.iter().find(|p| p.format == format) {
            return found.clone();
        }
        let built = OutputPipes::new(
            d,
            &self.layouts,
            &self.modules.world,
            &self.modules.post,
            &self.modules.ui,
            format,
        );
        cache.push(built.clone());
        built
    }

    /// Canopy with its reflected-glint driver fixed, built on the first diagnostic frame.
    fn diagnostic_canopy(&self, d: &g::Device) -> g::RenderPipeline {
        self.diag_canopy
            .lock()
            .unwrap()
            .get_or_insert_with(|| {
                let l = &self.layouts;
                let wl = l.pipeline(d, "pbr_opaque");
                Pipeline {
                    vertex: "mesh",
                    fragment: Some("canopy_diagnostic"),
                    targets: &[HDR],
                    samples: 1,
                    depth: Some(false),
                    cull: None,
                    blend: None,
                }
                .build(d, &wl, &self.modules.world)
            })
            .clone()
    }

    pub(crate) fn restore(
        &self,
        d: &g::Device,
        q: &g::Queue,
        samples: u32,
    ) -> Result<Self, String> {
        let mut g = Self::new(d, q, samples);
        for t in &self.textures[2..] {
            let h = match &t.data {
                TextureData::Rgba8 { levels, srgb } => {
                    g.register_mips(d, q, levels.clone(), *srgb)?
                }
                TextureData::Hdr {
                    width,
                    height,
                    pixels,
                } => g.register_hdr_pixels(d, q, *width, *height, pixels.clone())?,
            };
            g.textures[h.0].ui_style = t.ui_style;
            g.textures[h.0].backdrop = t.backdrop;
            g.textures[h.0].response = t.response;
        }
        if let Some((norm, rough)) = self.detail_atlas {
            g.set_micro_detail_atlas(d, q, norm, rough)?;
        }
        if let Some([albedo, normal, arm, emissive]) = self.decal_atlas {
            g.set_decal_atlas(d, q, [albedo, normal, arm, emissive])?;
        }
        if let Some(pyro) = self.pyro_flipbooks {
            g.set_pyro_flipbooks(d, pyro)?;
        }
        for m in &self.materials[1..] {
            g.push_material(d, m.desc, m.response)?;
        }
        for m in &self.meshes {
            let h = g.register_mesh(d, m.source.lock().unwrap().clone(), m.material)?;
            *g.meshes[h.0].revision.get_mut().unwrap() = *m.revision.lock().unwrap();
            g.meshes[h.0].shadow = m.shadow;
            if let Some((layers, variation)) = m.terrain_layers_desc {
                g.set_terrain_layers(d, q, h, Some(layers), variation)?;
            }
        }
        Ok(g)
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
struct SpotUniform {
    vp: [f32; 16],
    origin_range: [f32; 4],
    dir_cos: [f32; 4],
    color_int: [f32; 4],
    params: [f32; 4],
}

fn primary_spotlight(lights: &[SpotlightDesc]) -> Option<usize> {
    lights.iter().position(|s| {
        s.length > 0.5
            && s.end_radius > 0.
            && s.direction.try_normalize().is_some()
            && (s.intensity > 0.01 || s.density > 0.001)
    })
}

impl SpotlightDesc {
    fn cone_cosines(&self) -> (f32, f32) {
        let ratio = if self.inner_cone_ratio > 0. {
            self.inner_cone_ratio.min(1.)
        } else {
            0.40
        };
        let outer = self.end_radius.atan2(self.length);
        (
            (self.end_radius * ratio).atan2(self.length).cos(),
            outer.cos(),
        )
    }

    fn shadow_uniform(&self) -> SpotUniform {
        let dir = self.direction.normalize();
        let up = if dir.y.abs() > 0.95 { Vec3::X } else { Vec3::Y };
        let (inner, outer) = self.cone_cosines();
        let fov =
            (2.24 * self.end_radius.atan2(self.length)).clamp(0.001, std::f32::consts::PI - 0.001);
        let near = (self.length * 0.012).clamp(0.45, 0.75);
        let vp = Mat4::perspective_rh(fov, 1., near, self.length * 1.12)
            * Mat4::look_to_rh(self.origin, dir, up);
        SpotUniform {
            vp: vp.to_cols_array(),
            origin_range: self.origin.extend(self.length).into(),
            dir_cos: dir.extend(outer).into(),
            color_int: self.color.extend(self.intensity.max(0.)).into(),
            params: [inner, self.density.max(0.), self.end_radius, 1.],
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
struct Uniform {
    vp: [f32; 16],
    inv_vp: [f32; 16],
    shadow0: [f32; 16],
    shadow1: [f32; 16],
    shadow2: [f32; 16],
    view: [f32; 16],
    shadow_splits: [f32; 4],
    eye: [f32; 4],
    sun_dir: [f32; 4],
    sun: [f32; 4],
    horizon: [f32; 4],
    zenith: [f32; 4],
    weather: [f32; 4],
    viewport: [f32; 4],
    optics: [f32; 4],
    lens: [f32; 4],
    misc: [f32; 4],
    extra: [f32; 4],
    stage3: [f32; 4],
    stage3b: [f32; 4],
    landscape: [f32; 4],
    backdrop_tint_exp: [f32; 4],
    backdrop_params: [f32; 4],
    celestial_dir_rad: [f32; 4],
    celestial_col_str: [f32; 4],
    spot: SpotUniform,
    haze: [f32; 4],
    mist: [f32; 4],
    phase: [f32; 4],
    media_ambient: [f32; 4],
    ground_field: [f32; 4],
    ground_tint: [f32; 4],
    ground_bounce: [f32; 4],
    sky_occluder: [f32; 4],
    cloud: [f32; 4],
    wind: [f32; 4],
    grade: [f32; 4],
    shadow_tint: [f32; 4],
    highlight_tint: [f32; 4],
    canopy: [f32; 4],
}

/// Stabilized 3-cascade directional shadow map matrices and split depths.
#[derive(Clone, Copy, Debug)]
pub struct ShadowCascades {
    pub matrices: [Mat4; 3],
    pub splits: [f32; 3],
    pub radii: [f32; 3],
    pub map_size: u32,
}

/// Compute 3 tight camera-frustum cascades (`near..26m`, `26..105m`, `105..420m`, clamped to `far`)
/// with rotation-invariant bounding spheres and exact light-space texel snapping to eliminate
/// shadow shimmering when the camera moves or rotates.
pub fn compute_shadow_cascades(camera: CameraDesc, lighting: LightingParams) -> ShadowCascades {
    let dir = lighting.direction.normalize_or(Vec3::Y);
    let up = if dir.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y };
    let rotation = Mat4::look_at_rh(Vec3::ZERO, -dir, up);
    let inv_view = camera.view.inverse();

    let near = camera.near.max(0.01);
    let far = camera.far.max(near + 1.0);
    let max_dist = 420.0_f32.max(lighting.shadow_extent).min(far);
    let s0 = 26.0_f32.min(max_dist).max(near + 0.5);
    let s1 = 105.0_f32.min(max_dist).max(s0);
    let s2 = max_dist.max(s1);

    let ndc_corners = [
        Vec4::new(-1.0, -1.0, 1.0, 1.0),
        Vec4::new(1.0, -1.0, 1.0, 1.0),
        Vec4::new(1.0, 1.0, 1.0, 1.0),
        Vec4::new(-1.0, 1.0, 1.0, 1.0),
    ];
    let unit_rays: [Vec3; 4] = ndc_corners.map(|c| {
        let v = camera.inv_proj * c;
        let p = v.truncate() / v.w;
        p / (-p.z).max(0.0001)
    });

    let ranges = [
        (near, s0),
        ((s0 * 0.85).max(near), s1),
        ((s1 * 0.85).max(near), s2),
    ];

    let mut matrices = [Mat4::IDENTITY; 3];
    let mut radii = [1.0f32; 3];

    for k in 0..3 {
        let (z_n, z_f) = ranges[k];
        let mut corners_vs = [Vec3::ZERO; 8];
        for i in 0..4 {
            corners_vs[i] = unit_rays[i] * z_n;
            corners_vs[i + 4] = unit_rays[i] * z_f;
        }
        let center_vs: Vec3 = corners_vs.iter().copied().sum::<Vec3>() / 8.0;
        let raw_radius = corners_vs
            .iter()
            .map(|c| c.distance(center_vs))
            .fold(0.0_f32, f32::max);
        let radius = ((raw_radius * 16.0).ceil() / 16.0).max(1.0);
        radii[k] = radius;

        let center_ws = inv_view.transform_point3(center_vs);
        let center_ls = rotation.transform_point3(center_ws);
        let texel = (2.0 * radius) / SHADOW_MAP_SIZE as f32;
        let z_half = (radius * 2.5).max(80.0);
        let snap = Vec3::new(
            (center_ls.x / texel).floor() * texel,
            (center_ls.y / texel).floor() * texel,
            center_ls.z + z_half,
        );
        matrices[k] = Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.05, z_half * 2.0)
            * Mat4::from_translation(-snap)
            * rotation;
    }

    ShadowCascades {
        matrices,
        splits: [s0, s1, s2],
        radii,
        map_size: SHADOW_MAP_SIZE,
    }
}

impl Uniform {
    #[allow(clippy::too_many_arguments)]
    fn new(
        f: &FramePacket,
        c: CameraDesc,
        size: [u32; 2],
        cascades: ShadowCascades,
        mode: f32,
        pano_mode: f32,
        plate_aspect: f32,
        planar_reflections: bool,
        dt_sec: f32,
        bloom_levels: u32,
        has_scene_hdr_copy: bool,
    ) -> Self {
        let mirror = Mat4::from_translation(Vec3::Y * 2. * f.sky.water_y)
            * Mat4::from_scale(Vec3::new(1., -1., 1.));
        let view = if mode == 1. { c.view * mirror } else { c.view };
        let eye = if mode == 1. {
            mirror.transform_point3(c.eye_pos)
        } else {
            c.eye_pos
        };
        let s = f.sky;
        let w = s.weather;
        let o = f.optics;
        let media = s.resolved_media();
        let cloud = s.cloud_shadow;
        let wind = Vec2::from(s.wind.direction).normalize_or(Vec2::X);
        let grade = o.grade;
        let g = f.ground_field;
        Self {
            haze: Vec3::from(media.haze_extinction)
                .extend(media.scatter_albedo)
                .into(),
            mist: [
                media.mist_extinction,
                media.mist_falloff_height,
                media.mist_start_distance,
                media.mist_ramp_distance,
            ],
            phase: [
                media.phase_forward_g,
                media.phase_back_g,
                media.phase_forward_weight,
                media.mist_patchiness,
            ],
            media_ambient: [0.; 4],
            ground_bounce: [0.; 4],
            ground_field: g.map_or([0.; 4], |g| {
                [g.origin[0], g.origin[1], 1. / g.size[0], 1. / g.size[1]]
            }),
            ground_tint: g.map_or([0., 0., 0., s.water_y], |g| {
                Vec3::from(g.mean_albedo).extend(g.eye_ground_height).into()
            }),
            sky_occluder: g.map_or([0.; 4], |g| {
                Vec3::from(g.occluder_scatter)
                    .extend(g.occluder_height)
                    .into()
            }),
            cloud: [
                cloud.strength,
                cloud.coverage,
                cloud.feature_size_m,
                cloud.altitude_m,
            ],
            wind: [wind.x, wind.y, s.wind.gust, s.wind.speed * s.time],
            grade: [
                grade.contrast,
                grade.saturation,
                grade.sharpen,
                (grade != GradeParams::default()) as u32 as f32,
            ],
            shadow_tint: Vec3::from(grade.shadow_tint).extend(grade.grain.clamp(0., 1.)).into(),
            highlight_tint: Vec3::from(grade.highlight_tint).extend(0.).into(),
            canopy: [
                f.lighting.canopy.saturation,
                f.lighting.canopy.energy,
                0.0,
                0.0,
            ],
            vp: (c.proj * view).to_cols_array(),
            inv_vp: (view.inverse() * c.inv_proj).to_cols_array(),
            shadow0: cascades.matrices[0].to_cols_array(),
            shadow1: cascades.matrices[1].to_cols_array(),
            shadow2: cascades.matrices[2].to_cols_array(),
            view: view.to_cols_array(),
            shadow_splits: [
                cascades.splits[0],
                cascades.splits[1],
                cascades.splits[2],
                0.0,
            ],
            eye: eye.extend(s.time).into(),
            sun_dir: f
                .lighting
                .direction
                .normalize_or(Vec3::Y)
                .extend(w.rain_intensity.clamp(0., 1.))
                .into(),
            sun: f.lighting.sun.extend(s.aerial_activity).into(),
            horizon: s.horizon.extend(s.water_y).into(),
            zenith: s.zenith.extend(pano_mode).into(),
            weather: [
                w.mode as u32 as f32,
                w.density,
                w.wetness,
                f.terrain.map_or(w.wetness, |t| t.wetness.max(w.wetness)),
            ],
            viewport: [size[0] as f32, size[1] as f32, c.near, c.far],
            optics: [o.mode as u32 as f32, o.exposure, o.auto_gain, o.nuc_wipe],
            lens: [o.vignette, o.bloom, o.anamorphic, o.aberration],
            misc: [
                mode,
                c.canopy_glass.canopy_wiper_angle.unwrap_or(-4.),
                c.canopy_glass.canopy_scratches,
                f.cockpit.as_ref().map_or(0., |c| c.canopy_rain),
            ],
            extra: [
                if planar_reflections { 1.0 } else { 0.0 },
                if f.debug_albedo { 1.0 } else { 0.0 },
                f.terrain_pom_strength.unwrap_or(-1.0),
                f.terrain_puddle_level.unwrap_or(-1.0),
            ],
            stage3: [
                o.tonemap as u32 as f32,
                o.auto_exposure.max(0.0),
                o.gtao_strength.max(0.0),
                o.volumetric_fog.max(0.0),
            ],
            stage3b: [
                o.ssr_strength.max(0.0),
                dt_sec,
                bloom_levels as f32,
                if has_scene_hdr_copy { 1.0 } else { 0.0 },
            ],
            celestial_dir_rad: s
                .celestial_direction
                .normalize_or(Vec3::Y)
                .extend(s.celestial_radius.clamp(0.005, 0.25))
                .into(),
            celestial_col_str: s
                .celestial_color
                .extend(s.celestial_strength.clamp(0., 5.))
                .into(),
            spot: primary_spotlight(f.spotlights)
                .filter(|_| mode != 2.)
                .map_or_else(bytemuck::Zeroable::zeroed, |i| {
                    f.spotlights[i].shadow_uniform()
                }),
            landscape: [
                s.ridge_strength.clamp(0., 1.),
                s.panorama_horizon_crop.clamp(0., 1.),
                s.ambient_scale.clamp(0., 2.),
                s.wind.speed,
            ],
            backdrop_tint_exp: [
                s.backdrop_tint.x.max(0.),
                s.backdrop_tint.y.max(0.),
                s.backdrop_tint.z.max(0.),
                s.backdrop_exposure.clamp(0., 8.),
            ],
            backdrop_params: [
                s.backdrop_parallax.clamp(-0.01, 0.01),
                plate_aspect.clamp(0.25, 8.0),
                s.backdrop_horizon.clamp(0.05, 0.95),
                0.,
            ],
        }
    }
}

type EffectRaw = [[f32; 4]; 5];
fn effect_data(a: &mut Vec<EffectRaw>, f: &FramePacket, c: CameraDesc) {
    a.clear();
    for s in f.shields {
        a.push([
            s.center.extend(s.radius).into(),
            s.hit_direction.normalize_or(Vec3::Y).extend(0.).into(),
            s.color.extend(1.).into(),
            [0., s.ground_y, s.hit_age, 0.],
            [0.; 4],
        ]);
    }
    let primary = primary_spotlight(f.spotlights);
    for (i, s) in f.spotlights.iter().enumerate() {
        if s.density <= 0.
            || s.length <= 0.
            || s.end_radius <= 0.
            || s.direction.try_normalize().is_none()
        {
            continue;
        }
        let (inner, outer) = s.cone_cosines();
        a.push([
            s.origin.extend(s.end_radius).into(),
            s.direction.extend(s.length).into(),
            s.color.extend(s.density).into(),
            [1., inner, outer, (primary == Some(i)) as u8 as f32],
            [0.; 4],
        ]);
    }
    for s in f.fx_billboards {
        a.push([
            s.center.extend(s.radius).into(),
            s.velocity.extend(0.).into(),
            s.color.extend(s.opacity).into(),
            [
                match s.kind {
                    ParticleKind::ThrusterPlume => 14.,
                    ParticleKind::MuzzleFlare => 15.,
                    ParticleKind::ShockDisc => HEAT_HAZE,
                    k => 2. + k as u32 as f32,
                },
                s.age,
                s.rotation,
                match s.kind {
                    ParticleKind::Smoke | ParticleKind::ColdMist | ParticleKind::Blast => {
                        0.11 * s.rotation.sin()
                    }
                    _ => 0.,
                },
            ],
            [0.; 4],
        ]);
    }
    for s in f.fx_beams {
        if let BeamKind::PressureFront(p) = s.kind {
            a.push([
                s.start.extend((s.end - s.start).length()).into(),
                (s.end - s.start).normalize_or(Vec3::Y).extend(p.half_angle.cos()).into(),
                s.color.extend(s.width).into(),
                [PRESSURE_FRONT, p.age, p.cell, 0.],
                [p.refraction, p.glow, p.vapor, 0.],
            ]);
            continue;
        }
        let defaults = |tag| (tag, Vec3::ONE, 1., f.sky.time * 18.);
        let (tag, core, fraction, phase) = match s.kind {
            BeamKind::Tracer => defaults(9.),
            BeamKind::Plasma => defaults(10.),
            BeamKind::Spark => (11., Vec3::ZERO, 0., 0.),
            BeamKind::SparkArc { bend } => (11., bend, 0., 0.),
            BeamKind::Rain => defaults(12.),
            BeamKind::ShockRing => defaults(13.),
            BeamKind::PressureFront(_) => continue,
            BeamKind::LayeredPlasma {
                core_color,
                core_fraction,
                phase,
            } => (10., core_color, core_fraction, phase),
        };
        a.push([
            s.start.extend(s.width).into(),
            s.end.extend(0.).into(),
            s.color.extend(1.).into(),
            [tag, phase, 0., 0.],
            core.extend(fraction).into(),
        ]);
    }
    let default_drops = match f.sky.weather.mode {
        WeatherMode::Rain => 72,
        WeatherMode::Storm => 160,
        _ => 0,
    };
    let drops =
        default_drops.max((160. * f.sky.weather.rain_intensity.clamp(0., 1.)).ceil() as u32);
    for i in 0..drops {
        let hash = |salt: u32| {
            let mut n = i.wrapping_mul(0x85ebca6b) ^ salt;
            n = (n ^ (n >> 16)).wrapping_mul(0xc2b2ae35);
            (n ^ (n >> 13)) as f32 / u32::MAX as f32
        };
        let wind = if matches!(f.sky.weather.mode, WeatherMode::Storm) {
            3.2
        } else {
            1.1
        };
        let velocity = Vec3::new(wind, -12., 0.7);
        let span = Vec3::new(18., 10., 18.);
        let phase =
            Vec3::new(hash(1), hash(117), hash(493)) * span + velocity * f.sky.time - c.eye_pos;
        let pos = c.eye_pos + phase.rem_euclid(span) - span * 0.5;
        a.push([
            pos.extend(0.006).into(),
            (pos + velocity * 0.021).extend(0.).into(),
            [0.38, 0.52, 0.62, 0.25],
            [12., 0., 0., 0.],
            [0.; 4],
        ]);
    }
    a.sort_by(|a, b| effect_depth(b, c).total_cmp(&effect_depth(a, c)));
}

const HEAT_HAZE: f32 = 16.;
const PRESSURE_FRONT: f32 = 17.;
/// Whether the effect bends a copy of the scene behind it.
fn bends_view(e: &EffectRaw) -> bool {
    matches!(e[3][0], HEAT_HAZE | PRESSURE_FRONT)
}

/// View depth to sort by. Heat haze bends a copy of the opaque scene, so it goes first or
/// it would paint over every other effect.
fn effect_depth(e: &EffectRaw, c: CameraDesc) -> f32 {
    if bends_view(e) {
        return f32::INFINITY;
    }
    -c.view.transform_point3(Vec3::from_slice(&e[0])).z
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod uniform_tests {
    use super::*;
    use g::naga::{
        front::wgsl,
        proc::{Alignment, Layouter},
    };

    #[test]
    fn sampled_images_fit_webgpu_stage_budget() {
        use g::naga::{
            valid::{Capabilities, ValidationFlags, Validator},
            TypeInner,
        };
        for source in [
            WORLD,
            FX,
            TERRAIN_LAYERED,
            VOLUMETRIC,
            DEPTH_DOWNSAMPLE_1X,
            DEPTH_DOWNSAMPLE_MSAA,
            GTAO,
            SSR,
            POST,
            IBL,
            UI,
            UI_SDF,
            FLAT,
            crate::gpu_particles::PARTICLE_SIM,
            crate::gpu_particles::PARTICLE_DRAW,
            crate::fog_volumes::FOG_VOLUMES,
        ] {
            let module = wgsl::parse_str(source).unwrap();
            let info = Validator::new(ValidationFlags::all(), Capabilities::all())
                .validate(&module)
                .unwrap();
            for (idx, ep) in module.entry_points.iter().enumerate() {
                let usage = info.get_entry_point(idx);
                let count = module
                    .global_variables
                    .iter()
                    .filter(|(id, v)| {
                        !usage[*id].is_empty()
                            && matches!(module.types[v.ty].inner, TypeInner::Image { .. })
                    })
                    .count();
                assert!(count <= 16, "{} uses {count} sampled textures", ep.name);
            }
        }
    }

    fn wgsl_members(module: &g::naga::Module, name: &str) -> (Vec<(String, u32)>, u32) {
        let (_, ty) = module
            .types
            .iter()
            .find(|(_, t)| t.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("missing WGSL struct {name}"));
        let g::naga::TypeInner::Struct { members, span } = &ty.inner else {
            panic!("{name} is not a struct");
        };
        let fields = members
            .iter()
            .map(|m| (m.name.clone().unwrap_or_default(), m.offset))
            .collect();
        (fields, *span)
    }

    fn global_array_stride(module: &g::naga::Module, global: &str) -> u32 {
        let (_, var) = module
            .global_variables
            .iter()
            .find(|(_, v)| v.name.as_deref() == Some(global))
            .unwrap();
        match module.types[var.ty].inner {
            g::naga::TypeInner::Array { stride, .. } => stride,
            ref other => panic!("{global} is not an array: {other:?}"),
        }
    }

    fn offsets(fields: &[(String, u32)]) -> Vec<(&str, u32)> {
        fields.iter().map(|(n, o)| (n.as_str(), *o)).collect()
    }

    #[test]
    fn pose_abi_is_frozen_and_round_trips_metadata() {
        use core::mem::offset_of;
        assert_eq!(size_of::<PoseInstance80B>(), 80);
        assert_eq!(align_of::<PoseInstance80B>(), 16);
        assert_eq!(
            [
                offset_of!(PoseInstance80B, row0),
                offset_of!(PoseInstance80B, row1),
                offset_of!(PoseInstance80B, row2),
                offset_of!(PoseInstance80B, meta0),
                offset_of!(PoseInstance80B, meta1),
            ],
            [0, 16, 32, 48, 64]
        );
        let module = wgsl::parse_str(WORLD).unwrap();
        let (fields, span) = wgsl_members(&module, "Pose");
        assert_eq!(
            offsets(&fields),
            [("r0", 0), ("r1", 16), ("r2", 32), ("m0", 48), ("m1", 64)]
        );
        assert_eq!(span, 80);
        assert_eq!(global_array_stride(&module, "poses"), 80);
        let pose = PoseInstance80B {
            meta0: [11., 0.25, 0.5, 0.75],
            meta1: [0.125, 3., 4097., 0.875],
            ..Default::default()
        };
        let bytes = bytemuck::bytes_of(&pose);
        let lanes: Vec<f32> = bytes[48..80]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(lanes, [11., 0.25, 0.5, 0.75, 0.125, 3., 4097., 0.875]);
        let back: PoseInstance80B = bytemuck::pod_read_unaligned(bytes);
        assert_eq!(back.meta0, pose.meta0);
        assert_eq!(back.meta1, pose.meta1);
    }

    #[test]
    fn material_response_lanes_extend_the_legacy_176_bytes() {
        let module = wgsl::parse_str(WORLD).unwrap();
        let (fields, span) = wgsl_members(&module, "Mat");
        assert_eq!(span, 288 + 80 * crate::MAX_FINISHES as u32);
        let tail = &offsets(&fields)[fields.len() - 9..];
        assert_eq!(
            tail,
            [
                ("water_bed", 160),
                ("substrate", 176),
                ("response", 192),
                ("response_emission", 208),
                ("coat_primer", 224),
                ("coat_metal", 240),
                ("coat_dust", 256),
                ("coat_mix", 272),
                ("finishes", 288)
            ]
        );
        let desc = MaterialDesc {
            color: [0.3, 0.4, 0.5, 1.],
            roughness: 0.7,
            ..Default::default()
        };
        let response = SurfaceResponseDesc {
            substrate_rgb: [0.1, 0.2, 0.3],
            substrate_roughness: 0.25,
            substrate_metallic: 0.9,
            damage_scale: 0.6,
            wear_scale: 0.4,
            thermal_gain: 2.5,
            flash_rgb: [7., 8., 9.],
        };
        let legacy = Graph::material_uniform(&desc, None);
        let enabled = Graph::material_uniform(&desc, Some(&response));
        let (lb, eb) = (bytemuck::bytes_of(&legacy), bytemuck::bytes_of(&enabled));
        assert_eq!(lb.len(), 288 + 80 * crate::MAX_FINISHES);
        assert_eq!(lb[..176], eb[..176]);
        assert!(lb[176..].iter().all(|&b| b == 0));
        assert!(eb[224..].iter().all(|&b| b == 0), "no coat unless a material asks for one");
        let tail: Vec<f32> = eb[176..224]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(
            tail,
            [0.1, 0.2, 0.3, 0.25, 0.9, 0.6, 0.4, 2.5, 7., 8., 9., 1.]
        );
        assert_eq!(enabled.response_lanes()[2][3], 1.);
        let neutral = SurfaceResponseDesc {
            substrate_rgb: [0.; 3],
            substrate_roughness: 0.045,
            substrate_metallic: 0.,
            damage_scale: 0.,
            wear_scale: 0.,
            thermal_gain: 0.,
            flash_rgb: [0.; 3],
        };
        assert_eq!(
            Graph::material_uniform(&desc, Some(&neutral)).response_lanes()[2],
            [0., 0., 0., 1.]
        );
    }

    #[test]
    fn surface_response_validation_ranges() {
        let ok = SurfaceResponseDesc {
            substrate_rgb: [1.; 3],
            substrate_roughness: 1.,
            substrate_metallic: 1.,
            damage_scale: 1.,
            wear_scale: 1.,
            thermal_gain: 65504.,
            flash_rgb: [65504.; 3],
        };
        assert!(ok.validate().is_ok());
        let bad = [
            SurfaceResponseDesc {
                substrate_rgb: [1.01, 0., 0.],
                ..ok
            },
            SurfaceResponseDesc {
                substrate_roughness: 0.04,
                ..ok
            },
            SurfaceResponseDesc {
                substrate_metallic: f32::NAN,
                ..ok
            },
            SurfaceResponseDesc {
                damage_scale: -0.1,
                ..ok
            },
            SurfaceResponseDesc {
                wear_scale: f32::INFINITY,
                ..ok
            },
            SurfaceResponseDesc {
                thermal_gain: 65505.,
                ..ok
            },
            SurfaceResponseDesc {
                flash_rgb: [0., -1., 0.],
                ..ok
            },
        ];
        for b in bad {
            assert!(b.validate().is_err(), "{b:?}");
        }
    }

    #[test]
    fn ui_sdf_records_match_shader_layout_and_bind_no_images() {
        use g::naga::valid::{Capabilities, ValidationFlags, Validator};
        let module = wgsl::parse_str(UI_SDF).unwrap();
        let info = Validator::new(ValidationFlags::all(), Capabilities::all())
            .validate(&module)
            .unwrap();
        let (fields, span) = wgsl_members(&module, "Inst");
        assert_eq!(
            offsets(&fields),
            [
                ("geom", 0),
                ("param", 16),
                ("color", 32),
                ("clip", 48),
                ("tags", 64)
            ]
        );
        assert_eq!(span as usize, size_of::<ui_sdf::UiSdfInstance>());
        assert_eq!(global_array_stride(&module, "insts"), 80);
        let (fields, span) = wgsl_members(&module, "Canvas");
        assert_eq!(offsets(&fields), [("mvp", 0), ("size_pad", 64)]);
        assert_eq!(span as usize, size_of::<ui_sdf::CanvasRow>());
        assert_eq!(global_array_stride(&module, "canvases"), 80);
        for (idx, _) in module.entry_points.iter().enumerate() {
            let usage = info.get_entry_point(idx);
            let images = module
                .global_variables
                .iter()
                .filter(|(id, v)| {
                    !usage[*id].is_empty()
                        && matches!(
                            module.types[v.ty].inner,
                            g::naga::TypeInner::Image { .. } | g::naga::TypeInner::Sampler { .. }
                        )
                })
                .count();
            assert_eq!(images, 0);
        }
    }

    #[test]
    fn response_mips_keep_channels_independent() {
        let mut img = Pixels::new(2, 2);
        img.put_pixel(0, 0, [255, 255, 255, 0]);
        img.put_pixel(1, 0, [255, 255, 255, 0]);
        img.put_pixel(0, 1, [0, 0, 0, 255]);
        img.put_pixel(1, 1, [0, 0, 0, 255]);
        for (srgb, red) in [(true, 188), (false, 128)] {
            let levels = resources::response_mip_chain(img.clone(), srgb);
            assert_eq!(levels.len(), 2);
            assert_eq!(levels[0], img, "base RGB at alpha zero is never cleared");
            assert_eq!(
                levels[1].get_pixel(0, 0),
                [red, red, red, 128],
                "srgb={srgb}"
            );
        }
        let mut row = Pixels::new(3, 1);
        row.put_pixel(2, 0, [0, 0, 0, 255]);
        let levels = resources::response_mip_chain(row, false);
        assert_eq!(levels.len(), 2);
        assert_eq!(levels[1].get_pixel(0, 0)[3], 85);
        let mut odd = Pixels::new(5, 3);
        odd.put_pixel(2, 1, [0, 0, 0, 255]);
        let levels = resources::response_mip_chain(odd, false);
        let dims: Vec<_> = levels.iter().map(|l| l.dimensions()).collect();
        assert_eq!(dims, [(5, 3), (2, 1), (1, 1)]);
        assert_eq!(levels[1].get_pixel(0, 0)[3], 17);
        assert_eq!(levels[1].get_pixel(1, 0)[3], 17);
        assert_eq!(levels[2].get_pixel(0, 0)[3], 17);
    }

    #[test]
    fn legacy_ui_upload_keeps_its_unassociating_conversion() {
        let src = [128u8, 64, 0, 128, 10, 20, 30, 255, 9, 9, 9, 0];
        let mut out = [0u8; 12];
        crate::encode_ui_rgba(&src, &mut out);
        let expected = |premul: u8, alpha: u8| {
            let s = f32::from(premul) / f32::from(alpha);
            let lin = if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            } * f32::from(alpha)
                / 255.;
            let e = if lin <= 0.003_130_8 {
                12.92 * lin
            } else {
                1.055 * lin.powf(1. / 2.4) - 0.055
            };
            (e * 255.).round() as u8
        };
        assert_eq!(out[..4], [expected(128, 128), expected(64, 128), 0, 128]);
        assert_eq!(out[4..8], [10, 20, 30, 255]);
        assert_eq!(out[8..], [0, 0, 0, 0]);
    }

    #[test]
    fn rust_uniforms_match_shader_layout() {
        let module = wgsl::parse_str(WORLD).unwrap();
        let mut layouts = Layouter::default();
        layouts.update(module.to_ctx()).unwrap();
        for (name, size, alignment) in [
            ("Frame", size_of::<Uniform>(), align_of::<Uniform>()),
            ("Mat", size_of::<Mat>(), align_of::<Mat>()),
        ] {
            let (ty, _) = module
                .types
                .iter()
                .find(|(_, t)| t.name.as_deref() == Some(name))
                .unwrap();
            assert_eq!(layouts[ty].size as usize, size);
            assert_eq!(layouts[ty].alignment, Alignment::SIXTEEN);
            assert_eq!(alignment, 16);
        }
    }
}
