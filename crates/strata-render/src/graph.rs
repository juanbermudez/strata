mod passes;
mod resources;
use crate::{
    geometry::{MeshBuilder, Vertex44B},
    shading::*,
    *,
};
use glam::{Mat4, Vec2, Vec3};
use resources::*;
use std::sync::Mutex;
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

#[derive(Default)]
struct SceneBuffers {
    slots: [Option<g::Buffer>; 4],
    lengths: [usize; 4],
    group: Option<g::BindGroup>,
}
struct WorldPipes {
    sky: g::RenderPipeline,
    mesh: g::RenderPipeline,
    terrain: g::RenderPipeline,
    fx: g::RenderPipeline,
    cone: g::RenderPipeline,
    front: g::RenderPipeline,
    back: g::RenderPipeline,
}
struct Pipes {
    main: WorldPipes,
    mirror: WorldPipes,
    nearest: Option<g::RenderPipeline>,
    shadow: g::RenderPipeline,
    cabin: g::RenderPipeline,
    cabin_hdr: g::RenderPipeline,
    canopy: g::RenderPipeline,
    glare: g::RenderPipeline,
    extract: g::RenderPipeline,
    down: g::RenderPipeline,
    post: g::RenderPipeline,
    copy: g::RenderPipeline,
    display: g::RenderPipeline,
    ui: g::RenderPipeline,
    prefilter: g::RenderPipeline,
    integrate: g::RenderPipeline,
}
impl Pipes {
    fn new(d: &g::Device, l: &Layouts, samples: u32) -> Self {
        let world = module(d, WORLD);
        let wl = pipeline_layout(d, &[&l.frame, &l.material, &l.scene, &l.world]);
        let pair = [HDR, HDR];
        let srgb = [FORMAT];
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
            .build(d, &wl, &world)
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
                build(
                    "fx_vertex",
                    Some("fx"),
                    &pair,
                    s,
                    Some(false),
                    cull,
                    Some(g::BlendState::ALPHA_BLENDING),
                )
            };
            WorldPipes {
                sky: build("screen", Some("sky"), &pair, s, Some(false), None, None),
                mesh: build("mesh", Some("pbr"), &pair, s, Some(true), Some(b), None),
                terrain: build("mesh", Some("terrain"), &pair, s, Some(true), Some(b), None),
                fx: fx(None),
                cone: build(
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
        let pl = pipeline_layout(d, &[&l.frame, &l.empty, &l.empty, &l.post]);
        let post = module(d, POST);
        let fullscreen = |fs, fmt| {
            Pipeline {
                vertex: "screen",
                fragment: Some(fs),
                targets: &[fmt],
                samples: 1,
                depth: None,
                cull: None,
                blend: None,
            }
            .build(d, &pl, &post)
        };
        let single = pipeline_layout(d, &[&l.frame]);
        let ibl = module(d, IBL);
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
            .build(d, &single, &ibl)
        };
        let quad = module(d, UI);
        let qp = |depth| {
            Pipeline {
                vertex: "vs",
                fragment: Some("fs"),
                targets: &srgb,
                samples: 1,
                depth,
                cull: None,
                blend: Some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            }
            .build(d, &single, &quad)
        };
        Self {
            nearest: (samples > 1).then(|| {
                let msaa = layout(
                    d,
                    &[g::BindingType::Texture {
                        sample_type: g::TextureSampleType::Float { filterable: false },
                        view_dimension: g::TextureViewDimension::D2,
                        multisampled: true,
                    }],
                );
                Pipeline {
                    vertex: "screen",
                    fragment: Some("nearest"),
                    targets: &[HDR],
                    samples: 1,
                    depth: None,
                    cull: None,
                    blend: None,
                }
                .build(
                    d,
                    &pipeline_layout(d, &[&msaa]),
                    &module(d, include_str!("wgsl/resolve_depth.wgsl")),
                )
            }),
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
            cabin: build("mesh", Some("cabin"), &srgb, 1, Some(true), None, None),
            cabin_hdr: build("mesh", Some("cabin_hdr"), &[HDR], 1, Some(true), None, None),
            canopy: build("mesh", Some("canopy"), &srgb, 1, Some(false), None, None),
            glare: fullscreen("glare_filter", HDR),
            extract: fullscreen("extract", HDR),
            down: fullscreen("down", HDR),
            post: fullscreen("post", FORMAT),
            copy: fullscreen("copy_color", FORMAT),
            display: qp(Some(true)),
            ui: qp(None),
            prefilter: bake("prefilter"),
            integrate: bake("integrate"),
        }
    }
}
#[derive(Default, Clone, Copy)]
pub(crate) struct Counts {
    pub calls: u32,
    pub triangles: u64,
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
struct FrameBinding {
    texture: g::TextureView,
    uniform: g::Buffer,
    group: g::BindGroup,
    bytes: Vec<u8>,
}

pub(crate) struct Graph {
    bindings: Mutex<Vec<Option<FrameBinding>>>,
    effects: Mutex<Vec<EffectRaw>>,
    uploads: [Mutex<SceneBuffers>; 3],
    layouts: Layouts,
    p: Pipes,
    clamp: g::Sampler,
    repeat: g::Sampler,
    cmp: g::Sampler,
    empty: g::BindGroup,
    meshes: Vec<Mesh>,
    materials: Vec<Material>,
    textures: Vec<Texture>,
    environment: Mutex<Environment>,
    targets: Mutex<Option<Targets>>,
    lattice: g::TextureView,
    dummy_depth: g::TextureView,
    quad: Mesh,
    sphere: Mesh,
    cone: Mesh,
    pub samples: u32,
}
impl Graph {
    pub fn new(d: &g::Device, q: &g::Queue, samples: u32) -> Self {
        let layouts = Layouts::new(d);
        let p = Pipes::new(d, &layouts, samples);
        let sampler = |mode| {
            d.create_sampler(&g::SamplerDescriptor {
                address_mode_u: mode,
                address_mode_v: mode,
                mag_filter: g::FilterMode::Linear,
                min_filter: g::FilterMode::Linear,
                mipmap_filter: g::FilterMode::Linear,
                ..Default::default()
            })
        };
        let empty = bind(d, &layouts.empty, &[]);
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
        let mut g = Self {
            uploads: Default::default(),
            bindings: Default::default(),
            effects: Default::default(),
            layouts,
            p,
            empty,
            clamp: sampler(g::AddressMode::ClampToEdge),
            repeat: sampler(g::AddressMode::Repeat),
            cmp: d.create_sampler(&g::SamplerDescriptor {
                compare: Some(g::CompareFunction::LessEqual),
                min_filter: g::FilterMode::Linear,
                mag_filter: g::FilterMode::Linear,
                ..Default::default()
            }),
            meshes: vec![],
            materials: vec![],
            textures: vec![],
            environment: Mutex::new(Environment::new(d)),
            targets: Mutex::new(None),
            lattice: noise_volume(d, q),
            dummy_depth: image_target(d, "empty depth", [1, 1], DEPTH, 1, 1, 1)
                .create_view(&Default::default()),
            sphere: m(geo),
            quad: m(quad),
            cone: m(cone),
            samples,
        };
        for rgba in [[255; 4], [128, 128, 255, 255]] {
            g.register_texture(
                d,
                q,
                image::RgbaImage::from_pixel(1, 1, image::Rgba(rgba)),
                false,
            )
            .unwrap();
        }
        g.register_material(d, Default::default()).unwrap();
        g
    }
    pub(crate) fn restore(
        &self,
        d: &g::Device,
        q: &g::Queue,
        samples: u32,
    ) -> Result<Self, String> {
        let mut g = Self::new(d, q, samples);
        for t in &self.textures[2..] {
            let h = g.register_mips(d, q, t.levels.clone(), t.srgb)?;
            g.textures[h.0].ui_style = t.ui_style;
        }
        for m in &self.materials[1..] {
            g.register_material(d, m.desc)?;
        }
        for m in &self.meshes {
            let h = g.register_mesh(d, m.source.lock().unwrap().clone(), m.material)?;
            *g.meshes[h.0].revision.get_mut().unwrap() = *m.revision.lock().unwrap();
        }
        Ok(g)
    }
}
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
struct Uniform {
    vp: [f32; 16],
    inv_vp: [f32; 16],
    shadow: [f32; 16],
    view: [f32; 16],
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
}
fn shadow_matrix(camera: CameraDesc, lighting: LightingParams) -> Mat4 {
    let radius = lighting.shadow_extent.max(1.);
    let dir = lighting.direction.normalize_or(Vec3::Y);
    let up = if dir.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y };
    let rotation = Mat4::look_at_rh(Vec3::ZERO, -dir, up);
    let center = rotation
        .transform_point3(camera.eye_pos - camera.view.inverse().z_axis.truncate() * radius * 0.53);
    let texel = 2. * radius / 2048.;
    let snap = Vec3::new(
        (center.x / texel).round() * texel,
        (center.y / texel).round() * texel,
        center.z + radius * 2.,
    );
    Mat4::orthographic_rh(-radius, radius, -radius, radius, 0.01, radius * 4.)
        * Mat4::from_translation(-snap)
        * rotation
}
impl Uniform {
    fn new(f: &FramePacket, c: CameraDesc, size: [u32; 2], shadow: Mat4, mode: f32) -> Self {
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
        let density = match w.mode {
            WeatherMode::Clear => 0.,
            WeatherMode::Haze => 0.014,
            WeatherMode::Rain => 0.009,
            WeatherMode::Storm => 0.024,
        };
        Self {
            vp: (c.proj * view).to_cols_array(),
            inv_vp: (view.inverse() * c.inv_proj).to_cols_array(),
            view: view.to_cols_array(),
            shadow: shadow.to_cols_array(),
            eye: eye.extend(s.time).into(),
            sun_dir: f
                .lighting
                .direction
                .normalize_or(Vec3::Y)
                .extend(w.rain_intensity.clamp(0., 1.))
                .into(),
            sun: f.lighting.sun.extend(s.aerial_activity).into(),
            horizon: s.horizon.extend(s.water_y).into(),
            zenith: s.zenith.extend(f32::from(s.panorama.is_some())).into(),
            weather: [
                w.mode as u32 as f32,
                w.density + density,
                w.wetness,
                // Weather can also wet an otherwise dry terrain surface.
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
    for s in f.spotlights {
        a.push([
            s.origin.extend(s.end_radius).into(),
            s.direction.extend(s.length).into(),
            s.color.extend(s.density).into(),
            [1., 0., 0., 0.],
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
                    ParticleKind::ShockDisc => 16.,
                    k => 2. + k as u32 as f32,
                },
                s.age,
                0.,
                0.,
            ],
            [0.; 4],
        ]);
    }
    for s in f.fx_beams {
        let defaults = |tag| (tag, Vec3::ONE, 1., f.sky.time * 18.);
        let (tag, core, fraction, phase) = match s.kind {
            BeamKind::Tracer => defaults(9.),
            BeamKind::Plasma => defaults(10.),
            BeamKind::Spark => (11., Vec3::ZERO, 0., 0.),
            BeamKind::SparkArc { bend } => (11., bend, 0., 0.),
            BeamKind::Rain => defaults(12.),
            BeamKind::ShockRing => defaults(13.),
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
        // Wrap a deterministic field around the camera as it crosses cells.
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
    a.sort_by(|a, b| {
        let z = |e: &EffectRaw| c.view.transform_point3(Vec3::from_slice(&e[0])).z;
        z(a).total_cmp(&z(b))
    });
}
