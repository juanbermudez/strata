use super::*;
use crate::{
    geometry::{MeshBuilder, Vertex44B},
    ibl::PanoramaSource,
};
use image::{imageops, Rgba, RgbaImage};

pub(super) struct TerrainLayersGpu {
    pub binding: g::BindGroup,
}

pub(super) struct Mesh {
    pub vb: g::Buffer,
    pub ib: g::Buffer,
    pub count: u32,
    pub material: MaterialHandle,
    pub source: Mutex<MeshBuilder>,
    pub(super) revision: Mutex<Option<u64>>,
    pub terrain_layers_desc: Option<(TerrainLayersDesc, TerrainMacroParams)>,
    pub terrain_layers_gpu: Option<TerrainLayersGpu>,
}

pub(super) enum TextureData {
    Rgba8 {
        levels: Vec<RgbaImage>,
        srgb: bool,
    },
    Hdr {
        width: u32,
        height: u32,
        pixels: Vec<[f32; 4]>,
    },
}

pub(super) struct Texture {
    pub texture: g::Texture,
    pub view: g::TextureView,
    pub data: TextureData,
    pub ui_style: UiSurfaceParams,
    pub backdrop: Option<TextureHandle>,
    /// Registered through `register_response_texture`: immutable, independent-channel mips.
    pub response: bool,
}

impl Texture {
    pub(super) fn is_hdr(&self) -> bool {
        matches!(self.data, TextureData::Hdr { .. })
    }

    pub(super) fn dimensions(&self) -> (u32, u32) {
        match &self.data {
            TextureData::Rgba8 { levels, .. } => levels
                .first()
                .map_or((1, 1), RgbaImage::dimensions),
            TextureData::Hdr { width, height, .. } => (*width, *height),
        }
    }

    pub(super) fn panorama_source(&self) -> PanoramaSource<'_> {
        match &self.data {
            TextureData::Rgba8 { levels, .. } => PanoramaSource::Sdr(&levels[0]),
            TextureData::Hdr {
                width,
                height,
                pixels,
            } => PanoramaSource::Hdr {
                width: *width,
                height: *height,
                pixels,
            },
        }
    }

    fn base_rgba8(&self) -> Option<&RgbaImage> {
        match &self.data {
            TextureData::Rgba8 { levels, .. } => levels.first(),
            TextureData::Hdr { .. } => None,
        }
    }

    fn write_base(&self, q: &g::Queue) {
        if let TextureData::Rgba8 { levels, .. } = &self.data {
            let src = &levels[0];
            q.write_texture(
                self.texture.as_image_copy(),
                src,
                g::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(src.width() * 4),
                    rows_per_image: Some(src.height()),
                },
                self.texture.size(),
            );
        }
    }
}

#[repr(C, align(16))]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(super) struct Mat {
    color: [f32; 4],
    factors: [f32; 4],
    emission: [f32; 4],
    maps: [f32; 4],
    atlas: [f32; 4],
    detail: [f32; 4],
    water: [f32; 4],
    natural: [f32; 4],
    top_cover: [f32; 4],
    water_flow: [f32; 4],
    water_bed: [f32; 4],
    /// Linear substrate RGB and roughness.
    substrate: [f32; 4],
    /// Metallic, damage scale, wear scale, thermal gain.
    response: [f32; 4],
    /// Linear HDR flash RGB and mode (0 legacy, 1 surface response).
    response_emission: [f32; 4],
}

impl Mat {
    #[cfg(test)]
    pub(super) fn response_lanes(&self) -> [[f32; 4]; 3] {
        [self.substrate, self.response, self.response_emission]
    }
}

pub(super) struct Material {
    pub binding: g::BindGroup,
    pub desc: MaterialDesc,
    pub response: Option<SurfaceResponseDesc>,
}

pub(super) const SHADOW_MAP_SIZE: u32 = 1024;
pub(super) const SHADOW_CASCADES: u32 = 3;

pub(super) struct Layouts {
    pub frame: g::BindGroupLayout,
    pub material: g::BindGroupLayout,
    pub terrain_layers: g::BindGroupLayout,
    pub decal_atlas: g::BindGroupLayout,
    pub pyro: g::BindGroupLayout,
    pub scene: g::BindGroupLayout,
    pub world: g::BindGroupLayout,
    pub depth_1x: g::BindGroupLayout,
    pub depth_msaa: g::BindGroupLayout,
    pub post: g::BindGroupLayout,
    pub empty: g::BindGroupLayout,
}

impl Layouts {
    pub fn new(d: &g::Device) -> Self {
        let tex = sampled(g::TextureViewDimension::D2, false);
        let tex_arr = sampled(g::TextureViewDimension::D2Array, false);
        let samp = g::BindingType::Sampler(g::SamplerBindingType::Filtering);
        Self {
            frame: layout(d, &[buffer(false), tex, samp]),
            material: layout(
                d,
                &[
                    buffer(false),
                    tex,
                    tex,
                    tex,
                    tex,
                    tex,
                    samp,
                    sampled(g::TextureViewDimension::Cube, false),
                    tex,
                    buffer(false),
                ],
            ),
            terrain_layers: layout(
                d,
                &[
                    buffer(false),
                    tex_arr,
                    tex_arr,
                    tex_arr,
                    tex_arr,
                    tex,
                    samp,
                    sampled(g::TextureViewDimension::Cube, false),
                    tex,
                    buffer(false),
                ],
            ),
            decal_atlas: layout(
                d,
                &[
                    buffer(true),
                    tex,
                    tex,
                    tex,
                    tex,
                    buffer(false),
                    samp,
                    sampled(g::TextureViewDimension::Cube, false),
                    tex,
                    buffer(false),
                ],
            ),
            pyro: layout(d, &[buffer(false), tex, tex, tex, tex, tex, samp]),
            scene: layout(d, &[buffer(true); 4]),
            world: layout(
                d,
                &[
                    sampled(g::TextureViewDimension::D2Array, true),
                    g::BindingType::Sampler(g::SamplerBindingType::Comparison),
                    tex,
                    samp,
                    tex,
                    sampled(g::TextureViewDimension::D3, false),
                    tex,
                    tex,
                    tex,
                    sampled(g::TextureViewDimension::D2, true),
                ],
            ),
            depth_1x: layout(d, &[sampled(g::TextureViewDimension::D2, true)]),
            depth_msaa: layout(
                d,
                &[g::BindingType::Texture {
                    sample_type: g::TextureSampleType::Depth,
                    view_dimension: g::TextureViewDimension::D2,
                    multisampled: true,
                }],
            ),
            post: layout(d, &[tex, tex, tex, samp, tex, tex]),
            empty: layout(d, &[]),
        }
    }
}

// One wrapped cell on each axis lets the clamp sampler interpolate across the seam.
pub(super) fn noise_volume(d: &g::Device, q: &g::Queue) -> g::TextureView {
    const PERIOD: u32 = 64;
    const EDGE: u32 = PERIOD + 1;
    let mut bytes = Vec::with_capacity(EDGE.pow(3) as usize);
    for z in 0..EDGE {
        for y in 0..EDGE {
            for x in 0..EDGE {
                let hash = (x % PERIOD).wrapping_mul(1597334677)
                    ^ (y % PERIOD).wrapping_mul(3812015801)
                    ^ (z % PERIOD).wrapping_mul(2798796415);
                let hash = (hash ^ (hash >> 16)).wrapping_mul(2246822519);
                bytes.push(((hash ^ (hash >> 13)) >> 24) as u8);
            }
        }
    }
    let size = g::Extent3d {
        width: EDGE,
        height: EDGE,
        depth_or_array_layers: EDGE,
    };
    let tex = d.create_texture(&g::TextureDescriptor {
        label: Some("value noise lattice"),
        size,
        dimension: g::TextureDimension::D3,
        format: g::TextureFormat::R8Unorm,
        mip_level_count: 1,
        sample_count: 1,
        usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    q.write_texture(
        tex.as_image_copy(),
        &bytes,
        g::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(EDGE),
            rows_per_image: Some(EDGE),
        },
        size,
    );
    tex.create_view(&Default::default())
}

pub(super) fn image_target(
    d: &g::Device,
    label: &str,
    size: [u32; 2],
    format: g::TextureFormat,
    samples: u32,
    mips: u32,
    layers: u32,
) -> g::Texture {
    let mut usage = g::TextureUsages::RENDER_ATTACHMENT;
    if format == DEPTH {
        usage |= g::TextureUsages::TEXTURE_BINDING;
    }
    if samples == 1 {
        usage |= g::TextureUsages::TEXTURE_BINDING
            | g::TextureUsages::COPY_SRC
            | g::TextureUsages::COPY_DST;
    }
    d.create_texture(&g::TextureDescriptor {
        label: Some(label),
        size: g::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: layers,
        },
        dimension: g::TextureDimension::D2,
        format,
        mip_level_count: mips,
        sample_count: samples,
        usage,
        view_formats: &[],
    })
}

pub(super) fn subview(t: &g::Texture, mip: u32, layer: u32) -> g::TextureView {
    t.create_view(&g::TextureViewDescriptor {
        dimension: Some(g::TextureViewDimension::D2),
        base_mip_level: mip,
        mip_level_count: Some(1),
        base_array_layer: layer,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

pub(super) struct Layer {
    pub hdr: g::TextureView,
    pub hdr_tex: g::Texture,
    pub hdr_copy: g::Texture,
    pub hdr_copy_view: g::TextureView,
    pub aux: g::TextureView,
    pub depth: g::TextureView,
    pub msaa: Option<[g::TextureView; 2]>,
    pub frozen: g::TextureView,
}

impl Layer {
    pub fn new(d: &g::Device, size: [u32; 2], samples: u32) -> Self {
        let scene_hdr = crate::shading::scene_hdr(d);
        let make = |label, format, s| image_target(d, label, size, format, s, 1, 1);
        let view = |label, format, s| make(label, format, s).create_view(&Default::default());
        let hdr_tex = make("radiance", scene_hdr, 1);
        let hdr_copy = make("radiance snapshot", scene_hdr, 1);
        let aux_tex = make("heat and ssr", AUX, 1);
        let aux_copy = make("opaque depth snapshot", AUX, 1);
        Self {
            hdr: hdr_tex.create_view(&Default::default()),
            hdr_copy_view: hdr_copy.create_view(&Default::default()),
            hdr_tex,
            hdr_copy,
            aux: aux_tex.create_view(&Default::default()),
            frozen: aux_copy.create_view(&Default::default()),
            depth: view("depth", DEPTH, samples),
            msaa: (samples > 1).then(|| {
                [
                    view("radiance MSAA", scene_hdr, samples),
                    view("thermal MSAA", AUX, samples),
                ]
            }),
        }
    }

    pub fn colors(
        &self,
        load: g::LoadOp<g::Color>,
        resolve: bool,
        discard_msaa: bool,
    ) -> [Option<g::RenderPassColorAttachment<'_>>; 2] {
        std::array::from_fn(|j| {
            let resolved = [&self.hdr, &self.aux][j];
            Some(g::RenderPassColorAttachment {
                view: self.msaa.as_ref().map_or(resolved, |m| &m[j]),
                resolve_target: self.msaa.as_ref().filter(|_| resolve).map(|_| resolved),
                ops: g::Operations {
                    load,
                    store: if self.msaa.is_some() && discard_msaa {
                        g::StoreOp::Discard
                    } else {
                        g::StoreOp::Store
                    },
                },
            })
        })
    }

    pub fn freeze_hdr(&self, e: &mut g::CommandEncoder) {
        e.copy_texture_to_texture(
            self.hdr_tex.as_image_copy(),
            self.hdr_copy.as_image_copy(),
            self.hdr_tex.size(),
        );
    }
}

pub(super) struct Targets {
    pub size: [u32; 2],
    pub samples: u32,
    pub main: Layer,
    pub mirror: Option<Layer>,
    pub near: g::TextureView,
    pub half_gbuf: g::TextureView,
    pub ao_raw: g::TextureView,
    pub ao_temp: g::TextureView,
    pub ao_blurred: g::TextureView,
    pub volumetric: g::TextureView,
    pub vol_local: g::TextureView,
    pub ssr: g::TextureView,
    pub bloom: g::Texture,
    pub bloom_up: g::Texture,
    pub glare: g::TextureView,
    pub exterior: g::TextureView,
    pub scene_composed: Option<g::TextureView>,
    pub spot_shadow: g::TextureView,
    pub shadow_array: g::TextureView,
    pub shadow_layers: [g::TextureView; 3],
}

impl Targets {
    pub fn new(d: &g::Device, size: [u32; 2], samples: u32, planar_reflections: bool) -> Self {
        let half = size.map(|n| n.div_ceil(2));
        let levels = 4.min(half[0].max(half[1]).ilog2() + 1);
        let view = |label, size, fmt| {
            image_target(d, label, size, fmt, 1, 1, 1).create_view(&Default::default())
        };
        let shadow_tex = image_target(
            d,
            "sun shadow csm",
            [SHADOW_MAP_SIZE, SHADOW_MAP_SIZE],
            DEPTH,
            1,
            1,
            SHADOW_CASCADES,
        );
        let shadow_array = shadow_tex.create_view(&g::TextureViewDescriptor {
            dimension: Some(g::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let shadow_layers = [
            subview(&shadow_tex, 0, 0),
            subview(&shadow_tex, 0, 1),
            subview(&shadow_tex, 0, 2),
        ];
        Self {
            size,
            samples,
            main: Layer::new(d, size, samples),
            mirror: planar_reflections.then(|| Layer::new(d, half, 1)),
            near: view("near field depth", size, DEPTH),
            half_gbuf: view("half depth normal", half, HDR),
            ao_raw: view("gtao contact raw", half, g::TextureFormat::Rgba8Unorm),
            ao_temp: view("gtao blur temp", half, g::TextureFormat::Rgba8Unorm),
            ao_blurred: view("gtao contact blurred", half, g::TextureFormat::Rgba8Unorm),
            volumetric: view("half media ratios", half, HDR),
            vol_local: view("half local inscatter", half, HDR),
            ssr: view("half ssr", half, HDR),
            glare: view("filtered glare", half, HDR),
            bloom: image_target(d, "bloom pyramid", half, HDR, 1, levels, 1),
            bloom_up: image_target(d, "bloom upsample pyramid", half, HDR, 1, levels, 1),
            exterior: view("frozen exterior", size, FORMAT),
            scene_composed: None,
            spot_shadow: view("spotlight shadow", [512, 512], DEPTH),
            shadow_array,
            shadow_layers,
        }
    }

    pub fn ensure_mirror(&mut self, d: &g::Device) -> &Layer {
        if self.mirror.is_none() {
            let half = self.size.map(|n| n.div_ceil(2));
            self.mirror = Some(Layer::new(d, half, 1));
        }
        self.mirror.as_ref().unwrap()
    }

    pub fn ensure_scene_composed(&mut self, d: &g::Device) -> &g::TextureView {
        if self.scene_composed.is_none() {
            self.scene_composed = Some(
                image_target(d, "composed scene", self.size, FORMAT, 1, 1, 1)
                    .create_view(&Default::default()),
            );
        }
        self.scene_composed.as_ref().unwrap()
    }
}

/// Lazily allocated float targets for transmission diagnostic frames only.
pub(super) struct DiagTargets {
    pub scene: [u32; 2],
    pub surface: [u32; 2],
    pub comp: g::Texture,
    pub comp_view: g::TextureView,
    pub frozen: g::Texture,
    pub frozen_view: g::TextureView,
    pub depth: g::TextureView,
    /// Separate native-size target when the scene is scaled; otherwise `comp` is native.
    pub native: Option<(g::Texture, g::TextureView)>,
}

impl DiagTargets {
    pub fn new(d: &g::Device, scene: [u32; 2], surface: [u32; 2]) -> Self {
        let make = |label, size, format| image_target(d, label, size, format, 1, 1, 1);
        let comp = make("diagnostic composition", scene, HDR);
        let frozen = make("diagnostic frozen exterior", scene, HDR);
        let native = (scene != surface).then(|| {
            let t = make("diagnostic native", surface, HDR);
            let v = t.create_view(&Default::default());
            (t, v)
        });
        Self {
            scene,
            surface,
            comp_view: comp.create_view(&Default::default()),
            comp,
            frozen_view: frozen.create_view(&Default::default()),
            frozen,
            depth: make("diagnostic near depth", scene, DEPTH).create_view(&Default::default()),
            native,
        }
    }
}

pub(super) struct Environment {
    pub cube: g::Texture,
    pub cube_view: g::TextureView,
    pub brdf: g::TextureView,
    pub sh: g::Buffer,
    pub ambient_dc: Vec3,
    pub sky_horizontal: Vec3,
    pub key: Option<[u32; 24]>,
}

impl Environment {
    pub fn new(d: &g::Device) -> Self {
        let cube = image_target(d, "prefiltered radiance", [128, 128], HDR, 1, 6, 6);
        Self {
            cube_view: cube.create_view(&g::TextureViewDescriptor {
                dimension: Some(g::TextureViewDimension::Cube),
                ..Default::default()
            }),
            cube,
            brdf: image_target(d, "split sum integral", [128, 128], HDR, 1, 1, 1)
                .create_view(&Default::default()),
            sh: d.create_buffer(&g::BufferDescriptor {
                label: Some("diffuse irradiance"),
                size: 144,
                usage: g::BufferUsages::UNIFORM | g::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            ambient_dc: Vec3::ZERO,
            sky_horizontal: Vec3::ZERO,
            key: None,
        }
    }
}

pub(super) fn mesh_buffer(
    d: &g::Device,
    mesh: MeshBuilder,
    material: MaterialHandle,
) -> Result<Mesh, String> {
    mesh.validate()?;
    let vb = upload(
        d,
        "vertices",
        &mesh.vertices,
        g::BufferUsages::VERTEX | g::BufferUsages::COPY_DST,
    );
    let ib = upload(d, "indices", &mesh.indices, g::BufferUsages::INDEX);
    Ok(Mesh {
        vb,
        ib,
        count: mesh.indices.len() as u32,
        material,
        source: Mutex::new(mesh),
        revision: Mutex::new(None),
        terrain_layers_desc: None,
        terrain_layers_gpu: None,
    })
}

#[derive(Clone, Copy)]
enum MipMode {
    Srgb,
    Linear,
    Normal,
}

fn downsample_rgba(src: &RgbaImage, mode: MipMode) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    let dw = (sw / 2).max(1);
    let dh = (sh / 2).max(1);
    let srgb_to_lin = |u: u8| -> f32 {
        let s = f32::from(u) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let lin_to_srgb = |l: f32| -> u8 {
        let l = l.clamp(0.0, 1.0);
        let s = if l <= 0.003_130_8 {
            12.92 * l
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        };
        (s * 255.0).round().clamp(0.0, 255.0) as u8
    };
    RgbaImage::from_fn(dw, dh, |x, y| {
        let sx0 = (x * 2).min(sw - 1);
        let sy0 = (y * 2).min(sh - 1);
        let sx1 = (sx0 + 1).min(sw - 1);
        let sy1 = (sy0 + 1).min(sh - 1);
        let p00 = src.get_pixel(sx0, sy0).0;
        let p10 = src.get_pixel(sx1, sy0).0;
        let p01 = src.get_pixel(sx0, sy1).0;
        let p11 = src.get_pixel(sx1, sy1).0;
        match mode {
            MipMode::Srgb => {
                let mut rgb = [0u8; 3];
                for c in 0..3 {
                    let avg = 0.25
                        * (srgb_to_lin(p00[c])
                            + srgb_to_lin(p10[c])
                            + srgb_to_lin(p01[c])
                            + srgb_to_lin(p11[c]));
                    rgb[c] = lin_to_srgb(avg);
                }
                let a = ((u16::from(p00[3])
                    + u16::from(p10[3])
                    + u16::from(p01[3])
                    + u16::from(p11[3])
                    + 2)
                    / 4) as u8;
                Rgba([rgb[0], rgb[1], rgb[2], a])
            }
            MipMode::Linear => Rgba(std::array::from_fn(|c| {
                ((u16::from(p00[c])
                    + u16::from(p10[c])
                    + u16::from(p01[c])
                    + u16::from(p11[c])
                    + 2)
                    / 4) as u8
            })),
            MipMode::Normal => {
                let mut acc = Vec3::ZERO;
                for p in [p00, p10, p01, p11] {
                    let v = Vec3::new(
                        f32::from(p[0]) / 255.0 * 2.0 - 1.0,
                        f32::from(p[1]) / 255.0 * 2.0 - 1.0,
                        f32::from(p[2]) / 255.0 * 2.0 - 1.0,
                    );
                    acc += v;
                }
                let n = acc.normalize_or(Vec3::Z);
                Rgba([
                    ((n.x * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8,
                    ((n.y * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8,
                    ((n.z * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8,
                    255,
                ])
            }
        }
    })
}

/// Full mip chain down to 1x1 where each destination texel integrates its exact source
/// rectangle (area-weighted box, odd edges included). Channels stay independent: RGB is
/// averaged in linear light for sRGB input, alpha is always averaged directly.
pub(super) fn response_mip_chain(base: RgbaImage, srgb: bool) -> Vec<RgbaImage> {
    let mut levels = vec![base];
    while levels.last().unwrap().dimensions() != (1, 1) {
        let next = box_downsample(levels.last().unwrap(), srgb);
        levels.push(next);
    }
    levels
}

/// Source texels and integer overlap weights (in units of 1/dst source texels) for one
/// destination texel. The weights for a destination texel sum to `src`.
fn box_taps(src: u32, dst: u32, i: u32) -> impl Iterator<Item = (u32, u64)> {
    let (lo, hi) = (u64::from(i) * u64::from(src), u64::from(i + 1) * u64::from(src));
    let dst = u64::from(dst);
    ((lo / dst) as u32..hi.div_ceil(dst) as u32).filter_map(move |j| {
        let overlap = hi.min((u64::from(j) + 1) * dst) - lo.max(u64::from(j) * dst);
        (overlap > 0).then_some((j, overlap))
    })
}

fn srgb_decode(u: u8) -> f64 {
    let s = f64::from(u) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb_encode(l: f64) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let s = if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).floor().clamp(0.0, 255.0) as u8
}

fn box_downsample(src: &RgbaImage, srgb: bool) -> RgbaImage {
    let (sw, sh) = src.dimensions();
    let (dw, dh) = ((sw / 2).max(1), (sh / 2).max(1));
    let total = u64::from(sw) * u64::from(sh);
    RgbaImage::from_fn(dw, dh, |x, y| {
        let mut sums = [0u64; 4];
        let mut lin = [0f64; 3];
        for (sy, wy) in box_taps(sh, dh, y) {
            for (sx, wx) in box_taps(sw, dw, x) {
                let w = wx * wy;
                let p = src.get_pixel(sx, sy).0;
                for c in 0..4 {
                    sums[c] += w * u64::from(p[c]);
                }
                if srgb {
                    for c in 0..3 {
                        lin[c] += w as f64 * srgb_decode(p[c]);
                    }
                }
            }
        }
        // Round to nearest, ties up, in exact integer arithmetic.
        let round = |sum: u64| ((2 * sum + total) / (2 * total)).min(255) as u8;
        let mut out = sums.map(round);
        if srgb {
            for c in 0..3 {
                out[c] = srgb_encode(lin[c] / total as f64);
            }
        }
        Rgba(out)
    })
}

fn build_layer_array(
    d: &g::Device,
    q: &g::Queue,
    label: &str,
    sources: [Option<&RgbaImage>; 3],
    fallback: [u8; 4],
    format: g::TextureFormat,
    mode: MipMode,
) -> Result<g::TextureView, String> {
    let limit = d.limits().max_texture_dimension_2d.min(2048);
    let mut w = 1u32;
    let mut h = 1u32;
    for img in sources.into_iter().flatten() {
        w = w.max(img.width());
        h = h.max(img.height());
    }
    w = w.min(limit).max(1);
    h = h.min(limit).max(1);
    let mip_levels = w.max(h).checked_ilog2().unwrap_or(0) + 1;

    let tex = d.create_texture(&g::TextureDescriptor {
        label: Some(label),
        size: g::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 3,
        },
        mip_level_count: mip_levels,
        sample_count: 1,
        dimension: g::TextureDimension::D2,
        format,
        usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    for (layer, src_opt) in sources.into_iter().enumerate() {
        let mut current = match src_opt {
            Some(img) if img.dimensions() == (w, h) => img.clone(),
            Some(img) => imageops::resize(img, w, h, imageops::FilterType::Triangle),
            None => RgbaImage::from_pixel(w, h, Rgba(fallback)),
        };
        for mip in 0..mip_levels {
            q.write_texture(
                g::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: mip,
                    origin: g::Origin3d {
                        x: 0,
                        y: 0,
                        z: layer as u32,
                    },
                    aspect: g::TextureAspect::All,
                },
                &current,
                g::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(current.width() * 4),
                    rows_per_image: Some(current.height()),
                },
                g::Extent3d {
                    width: current.width(),
                    height: current.height(),
                    depth_or_array_layers: 1,
                },
            );
            if mip + 1 < mip_levels {
                current = downsample_rgba(&current, mode);
            }
        }
    }

    Ok(tex.create_view(&g::TextureViewDescriptor {
        dimension: Some(g::TextureViewDimension::D2Array),
        ..Default::default()
    }))
}

impl Graph {
    pub(crate) fn register_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        src: RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.register_mips(d, q, vec![src], srgb)
    }

    pub(crate) fn register_mips(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        levels: Vec<RgbaImage>,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        let texture = Self::make_texture(d, q, levels, srgb)?;
        let id = TextureHandle(self.textures.len());
        self.textures.push(texture);
        Ok(id)
    }

    pub(crate) fn register_hdr_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        bytes: &[u8],
    ) -> Result<TextureHandle, String> {
        self.register_hdr_texture_scaled(d, q, bytes, [1.0, 1.0, 1.0])
    }

    pub(crate) fn register_hdr_texture_scaled(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        bytes: &[u8],
        rgb_scale: [f32; 3],
    ) -> Result<TextureHandle, String> {
        let (width, height, mut pixels) = crate::ibl::decode_radiance_hdr(bytes)?;
        if rgb_scale != [1.0, 1.0, 1.0] {
            for px in &mut pixels {
                px[0] *= rgb_scale[0];
                px[1] *= rgb_scale[1];
                px[2] *= rgb_scale[2];
            }
        }
        self.register_hdr_pixels(d, q, width, height, pixels)
    }

    pub(crate) fn register_hdr_pixels(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        width: u32,
        height: u32,
        pixels: Vec<[f32; 4]>,
    ) -> Result<TextureHandle, String> {
        let limit = d.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || pixels.len() != (width as usize) * (height as usize)
        {
            return Err("invalid HDR texture dimensions".into());
        }
        let half_pixels = crate::ibl::encode_rgba16f(&pixels);
        let size = g::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = d.create_texture(&g::TextureDescriptor {
            label: Some("linear HDR environment"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format: HDR,
            usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        q.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&half_pixels),
            g::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            size,
        );
        let id = TextureHandle(self.textures.len());
        self.textures.push(Texture {
            view: texture.create_view(&Default::default()),
            texture,
            data: TextureData::Hdr {
                width,
                height,
                pixels,
            },
            ui_style: UiSurfaceParams::default(),
            backdrop: None,
            response: false,
        });
        Ok(id)
    }

    pub(crate) fn update_hdr_pixels(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        id: TextureHandle,
        width: u32,
        height: u32,
        pixels: Vec<[f32; 4]>,
    ) -> Result<(), String> {
        let limit = d.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || pixels.len() != (width as usize) * (height as usize)
        {
            return Err("invalid HDR texture dimensions".into());
        }
        let slot = self.textures.get_mut(id.0).ok_or("unknown texture handle")?;
        if slot.response {
            return Err("surface response textures are immutable".into());
        }
        let half_pixels = crate::ibl::encode_rgba16f(&pixels);
        let size = g::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        if let TextureData::Hdr {
            width: cur_w,
            height: cur_h,
            pixels: cur_pixels,
        } = &mut slot.data
        {
            if *cur_w == width && *cur_h == height {
                q.write_texture(
                    slot.texture.as_image_copy(),
                    bytemuck::cast_slice(&half_pixels),
                    g::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(width * 8),
                        rows_per_image: Some(height),
                    },
                    size,
                );
                *cur_pixels = pixels;
                self.invalidate_panorama(id);
                return Ok(());
            }
        }
        let style = slot.ui_style;
        let backdrop = slot.backdrop;
        let texture = d.create_texture(&g::TextureDescriptor {
            label: Some("linear HDR environment"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format: HDR,
            usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        q.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(&half_pixels),
            g::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 8),
                rows_per_image: Some(height),
            },
            size,
        );
        *slot = Texture {
            view: texture.create_view(&Default::default()),
            texture,
            data: TextureData::Hdr {
                width,
                height,
                pixels,
            },
            ui_style: style,
            backdrop,
            response: false,
        };
        self.invalidate_panorama(id);
        Ok(())
    }

    pub(crate) fn set_sky_backdrop(
        &mut self,
        sky_panorama: TextureHandle,
        backdrop: Option<TextureHandle>,
    ) -> Result<(), String> {
        if sky_panorama.0 >= self.textures.len() {
            return Err("unknown sky panorama texture".into());
        }
        if let Some(b) = backdrop {
            if b.0 >= self.textures.len() {
                return Err("unknown sky backdrop texture".into());
            }
        }
        self.textures[sky_panorama.0].backdrop = backdrop;
        Ok(())
    }

    pub(crate) fn set_micro_detail_atlas(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        normal_atlas: TextureHandle,
        rough_atlas: TextureHandle,
    ) -> Result<(), String> {
        let source = |h: TextureHandle| {
            self.textures
                .get(h.0)
                .and_then(Texture::base_rgba8)
                .ok_or("micro-detail requires RGBA8 source maps")
        };
        let normal = source(normal_atlas)?;
        let rough = source(rough_atlas)?;
        let w = normal.width().max(rough.width());
        let h = normal.height().max(rough.height());
        let resize =
            |image: &RgbaImage| imageops::resize(image, w, h, imageops::FilterType::Triangle);
        let mut packed = resize(normal);
        for (n, r) in packed.pixels_mut().zip(resize(rough).pixels()) {
            n[3] = r[0];
        }
        let mut levels = vec![packed];
        while levels.last().unwrap().dimensions() != (1, 1) {
            levels.push(downsample_rgba(levels.last().unwrap(), MipMode::Linear));
        }
        self.packed_detail = Self::make_texture(d, q, levels, false)?.view;
        self.detail_atlas = Some((normal_atlas, rough_atlas));
        Ok(())
    }

    pub(crate) fn set_decal_atlas(
        &mut self,
        albedo: TextureHandle,
        normal: TextureHandle,
        arm: TextureHandle,
        emissive: TextureHandle,
    ) -> Result<(), String> {
        for h in [albedo, normal, arm, emissive] {
            if h.0 >= self.textures.len() {
                return Err("unknown decal atlas texture".into());
            }
        }
        self.decal_atlas = Some([albedo, normal, arm, emissive]);
        Ok(())
    }

    pub(crate) fn set_pyro_flipbooks(
        &mut self,
        d: &g::Device,
        set: PyroFlipbookSet,
    ) -> Result<(), String> {
        if set.grid_cols == 0 || set.grid_rows == 0 {
            return Err("pyro flipbook grid dimensions must be non-zero".into());
        }
        for h in [
            set.explo_rlt,
            set.explo_bbf,
            set.explo_fire,
            set.smoke_rlt,
            set.smoke_bbf,
        ] {
            if h.0 >= self.textures.len() {
                return Err("unknown pyro flipbook texture".into());
            }
        }
        let u = upload(
            d,
            "pyro params",
            &[[set.grid_cols as f32, set.grid_rows as f32, 0.0, 0.0]],
            g::BufferUsages::UNIFORM,
        );
        self.pyro_binding = bind(
            d,
            &self.layouts.pyro,
            &[
                u.as_entire_binding(),
                view(&self.textures[set.explo_rlt.0].view),
                view(&self.textures[set.explo_bbf.0].view),
                view(&self.textures[set.explo_fire.0].view),
                view(&self.textures[set.smoke_rlt.0].view),
                view(&self.textures[set.smoke_bbf.0].view),
                g::BindingResource::Sampler(&self.clamp),
            ],
        );
        self.pyro_flipbooks = Some(set);
        Ok(())
    }

    pub(crate) fn set_terrain_layers(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        mesh_id: MeshHandle,
        layers: Option<TerrainLayersDesc>,
        variation: TerrainMacroParams,
    ) -> Result<(), String> {
        let base_material_idx = self
            .meshes
            .get(mesh_id.0)
            .ok_or("unknown terrain mesh")?
            .material
            .0;
        let Some(desc) = layers else {
            self.meshes[mesh_id.0].terrain_layers_desc = None;
            self.meshes[mesh_id.0].terrain_layers_gpu = None;
            return Ok(());
        };

        let fetch_rgba8 = |h: Option<TextureHandle>| -> Result<Option<&RgbaImage>, String> {
            let Some(handle) = h else {
                return Ok(None);
            };
            let tex = self
                .textures
                .get(handle.0)
                .ok_or("unknown terrain layer texture")?;
            let img = tex
                .base_rgba8()
                .ok_or("terrain layer maps must be RGBA8 textures")?;
            Ok(Some(img))
        };

        let albedos = [
            fetch_rgba8(desc.layers[0].albedo)?,
            fetch_rgba8(desc.layers[1].albedo)?,
            fetch_rgba8(desc.layers[2].albedo)?,
        ];
        let normals = [
            fetch_rgba8(desc.layers[0].normal)?,
            fetch_rgba8(desc.layers[1].normal)?,
            fetch_rgba8(desc.layers[2].normal)?,
        ];
        let arms = [
            fetch_rgba8(desc.layers[0].arm)?,
            fetch_rgba8(desc.layers[1].arm)?,
            fetch_rgba8(desc.layers[2].arm)?,
        ];
        let heights = [
            fetch_rgba8(desc.layers[0].height)?,
            fetch_rgba8(desc.layers[1].height)?,
            fetch_rgba8(desc.layers[2].height)?,
        ];
        if let Some(splat) = desc.splat_mask {
            if splat.0 >= self.textures.len() {
                return Err("unknown terrain splat mask texture".into());
            }
        }

        let albedo_view = build_layer_array(
            d,
            q,
            "terrain layer albedo",
            albedos,
            [128, 128, 128, 255],
            FORMAT,
            MipMode::Srgb,
        )?;
        let normal_view = build_layer_array(
            d,
            q,
            "terrain layer normal",
            normals,
            [128, 128, 255, 255],
            g::TextureFormat::Rgba8Unorm,
            MipMode::Normal,
        )?;
        let arm_view = build_layer_array(
            d,
            q,
            "terrain layer arm",
            arms,
            [255, 166, 0, 255],
            g::TextureFormat::Rgba8Unorm,
            MipMode::Linear,
        )?;
        let height_view = build_layer_array(
            d,
            q,
            "terrain layer height",
            heights,
            [128, 128, 128, 255],
            g::TextureFormat::Rgba8Unorm,
            MipMode::Linear,
        )?;

        let base_mat = self.materials[base_material_idx].desc;
        let scale_or = |s: f32| if s > 0.0 { s } else { 0.25 };
        let uniform_data = [
            [
                scale_or(desc.layers[0].uv_scale),
                scale_or(desc.layers[1].uv_scale),
                scale_or(desc.layers[2].uv_scale),
                base_mat.normal_scale.max(0.01),
            ],
            [
                desc.pom_strength.max(0.0),
                desc.puddle_level.clamp(0.0, 1.0),
                if desc.blend_depth > 0.0 {
                    desc.blend_depth
                } else {
                    0.14
                },
                f32::from(desc.splat_mask.is_some()),
            ],
            desc.splat_bounds,
            [1.0, 1.0, 1.0, base_mat.heat],
            [
                variation.macro_uv_ratio,
                variation.macro_distance[0],
                variation.macro_distance[1],
                variation.weight_breakup,
            ],
            Vec3::from(variation.macro_tints[0])
                .extend(variation.macro_variation)
                .into(),
            Vec3::from(variation.macro_tints[1]).extend(0.).into(),
        ];
        let u = upload(d, "terrain layer constants", &uniform_data, g::BufferUsages::UNIFORM);
        let splat_view = &self.textures[desc.splat_mask.map_or(0, |h| h.0)].view;
        let env = self.environment.get_mut().unwrap();
        let binding = bind(
            d,
            &self.layouts.terrain_layers,
            &[
                u.as_entire_binding(),
                view(&albedo_view),
                view(&normal_view),
                view(&arm_view),
                view(&height_view),
                view(splat_view),
                g::BindingResource::Sampler(&self.repeat),
                view(&env.cube_view),
                view(&env.brdf),
                env.sh.as_entire_binding(),
            ],
        );

        let mesh = &mut self.meshes[mesh_id.0];
        mesh.terrain_layers_desc = Some((desc, variation));
        mesh.terrain_layers_gpu = Some(TerrainLayersGpu { binding });
        Ok(())
    }

    fn make_texture(
        d: &g::Device,
        q: &g::Queue,
        levels: Vec<RgbaImage>,
        srgb: bool,
    ) -> Result<Texture, String> {
        let (w, h) = levels.first().ok_or("empty mip chain")?.dimensions();
        if levels.len() > 32
            || levels.len() as u32 > w.max(h).checked_ilog2().unwrap_or(0) + 1
            || levels
                .iter()
                .enumerate()
                .any(|(i, level)| level.dimensions() != ((w >> i).max(1), (h >> i).max(1)))
        {
            return Err("invalid mip dimensions".into());
        }

        let limit = d.limits().max_texture_dimension_2d;
        if w == 0 || h == 0 || w > limit || h > limit {
            return Err("invalid texture dimensions".into());
        }
        let texture = d.create_texture(&g::TextureDescriptor {
            label: Some("material texture"),
            size: g::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: levels.len() as u32,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format: if srgb {
                FORMAT
            } else {
                g::TextureFormat::Rgba8Unorm
            },
            usage: g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (i, src) in levels.iter().enumerate() {
            q.write_texture(
                g::TexelCopyTextureInfo {
                    mip_level: i as u32,
                    ..texture.as_image_copy()
                },
                src,
                g::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(src.width() * 4),
                    rows_per_image: Some(src.height()),
                },
                g::Extent3d {
                    width: src.width(),
                    height: src.height(),
                    depth_or_array_layers: 1,
                },
            );
        }
        Ok(Texture {
            view: texture.create_view(&Default::default()),
            texture,
            data: TextureData::Rgba8 { levels, srgb },
            ui_style: UiSurfaceParams::default(),
            backdrop: None,
            response: false,
        })
    }

    fn replace_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        id: TextureHandle,
        image: RgbaImage,
    ) -> Result<(), String> {
        if self.textures[id.0].response {
            return Err("surface response textures are immutable".into());
        }
        let style = self.textures[id.0].ui_style;
        let backdrop = self.textures[id.0].backdrop;
        let mut replacement = Self::make_texture(d, q, vec![image], true)?;
        replacement.ui_style = style;
        replacement.backdrop = backdrop;
        self.textures[id.0] = replacement;
        // Material bind groups capture a view of the previous allocation.
        for i in 0..self.materials.len() {
            let (m, response) = (self.materials[i].desc, self.materials[i].response);
            if [m.albedo, m.normal, m.metal_rough, m.occlusion, m.emissive].contains(&Some(id)) {
                self.materials[i] = self.make_material(d, m, response)?;
            }
        }
        Ok(())
    }

    pub(crate) fn ui_image(
        d: &g::Device,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<RgbaImage, String> {
        let limit = d.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || u64::from(width) * u64::from(height) * 4 != pixels.len() as u64
        {
            return Err("invalid UI texture dimensions or byte length".into());
        }
        let mut image = RgbaImage::new(width, height);
        encode_ui_rgba(pixels, &mut image);
        Ok(image)
    }

    pub(crate) fn update_ui_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        handle: TextureHandle,
        width: u32,
        height: u32,
        premul_rgba: &[u8],
    ) -> Result<(), String> {
        let t = self.textures.get_mut(handle.0).ok_or("unknown texture")?;
        if t.response {
            return Err("surface response textures are immutable".into());
        }
        let same_size = match &mut t.data {
            TextureData::Rgba8 { levels, srgb } if *srgb && levels.len() == 1 => {
                if levels[0].dimensions() == (width, height) {
                    if premul_rgba.len() != levels[0].len() {
                        return Err("invalid UI texture byte length".into());
                    }
                    // Reuse pre-allocated recovery buffer in place without reallocating Vec<u8>.
                    encode_ui_rgba(premul_rgba, &mut levels[0]);
                    true
                } else {
                    false
                }
            }
            _ => return Err("UI updates require a single-level sRGB texture".into()),
        };
        if same_size {
            t.write_base(q);
        } else {
            let image = Self::ui_image(d, width, height, premul_rgba)?;
            self.replace_texture(d, q, handle, image)?;
        }
        self.invalidate_panorama(handle);
        self.refresh_detail(d, q, handle)
    }

    pub(crate) fn set_ui_texture_style(
        &mut self,
        handle: TextureHandle,
        style: UiSurfaceStyle,
    ) -> Result<(), String> {
        self.set_ui_texture_style_params(handle, style.default_params())
    }

    pub(crate) fn set_ui_texture_style_params(
        &mut self,
        handle: TextureHandle,
        params: UiSurfaceParams,
    ) -> Result<(), String> {
        let t = self.textures.get_mut(handle.0).ok_or("unknown texture")?;
        t.ui_style = params;
        Ok(())
    }

    pub(crate) fn ui_texture_style(&self, handle: TextureHandle) -> Result<UiSurfaceStyle, String> {
        self.textures
            .get(handle.0)
            .map(|t| t.ui_style.style)
            .ok_or_else(|| "unknown texture".into())
    }

    pub(crate) fn update_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        id: TextureHandle,
        src: RgbaImage,
    ) -> Result<(), String> {
        let t = self.textures.get_mut(id.0).ok_or("unknown texture")?;
        if t.response {
            return Err("surface response textures are immutable".into());
        }
        match &mut t.data {
            TextureData::Rgba8 { levels, .. }
                if levels.len() == 1 && levels[0].dimensions() == src.dimensions() =>
            {
                levels[0].as_mut().copy_from_slice(src.as_raw());
            }
            _ => return Err("texture update dimensions differ".into()),
        }
        t.write_base(q);
        self.invalidate_panorama(id);
        self.refresh_detail(d, q, id)
    }

    fn refresh_detail(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        changed: TextureHandle,
    ) -> Result<(), String> {
        if let Some((n, r)) = self.detail_atlas {
            if changed == n || changed == r {
                self.set_micro_detail_atlas(d, q, n, r)?;
            }
        }
        Ok(())
    }

    fn invalidate_panorama(&mut self, id: TextureHandle) {
        let env = self.environment.get_mut().unwrap();
        if env.key.as_ref().and_then(|k| k.first()).copied() == Some(id.0 as u32 + 1) {
            env.key = None;
        }
    }

    pub(crate) fn register_material(
        &mut self,
        d: &g::Device,
        desc: MaterialDesc,
    ) -> Result<MaterialHandle, String> {
        self.push_material(d, desc, None)
    }

    /// Mode 1 registration: `desc.emissive` must name a response texture.
    pub(crate) fn register_material_with_response(
        &mut self,
        d: &g::Device,
        desc: MaterialDesc,
        response: SurfaceResponseDesc,
    ) -> Result<MaterialHandle, String> {
        if desc.surface_kind != SurfaceKind::Standard {
            return Err("surface response requires a standard surface".into());
        }
        let mask = desc
            .emissive
            .ok_or("surface response requires an emissive response mask")?;
        match self.textures.get(mask.0) {
            None => return Err("unknown surface response texture".into()),
            Some(t) if !t.response => {
                return Err("emissive map was not registered as a response texture".into())
            }
            Some(_) => {}
        }
        response.validate()?;
        self.push_material(d, desc, Some(response))
    }

    pub(crate) fn push_material(
        &mut self,
        d: &g::Device,
        desc: MaterialDesc,
        response: Option<SurfaceResponseDesc>,
    ) -> Result<MaterialHandle, String> {
        let material = self.make_material(d, desc, response)?;
        let id = MaterialHandle(self.materials.len());
        self.materials.push(material);
        Ok(id)
    }

    /// Validate and register an independent-channel response texture with a full box-filtered
    /// mip chain. RGB follows `srgb`; alpha is always linear coverage.
    pub(crate) fn register_response_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        image: RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        let (w, h) = image.dimensions();
        let limit = d.limits().max_texture_dimension_2d;
        if w == 0 || h == 0 || w > limit || h > limit {
            return Err("invalid response texture dimensions".into());
        }
        let levels = response_mip_chain(image, srgb);
        let handle = self.register_mips(d, q, levels, srgb)?;
        self.textures[handle.0].response = true;
        Ok(handle)
    }

    pub(super) fn material_uniform(
        desc: &MaterialDesc,
        response: Option<&SurfaceResponseDesc>,
    ) -> Mat {
        let (substrate, response_lanes, response_emission) = match response {
            None => ([0.; 4], [0.; 4], [0.; 4]),
            Some(r) => (
                Vec3::from(r.substrate_rgb)
                    .extend(r.substrate_roughness)
                    .into(),
                [r.substrate_metallic, r.damage_scale, r.wear_scale, r.thermal_gain],
                Vec3::from(r.flash_rgb).extend(1.).into(),
            ),
        };
        Mat {
            color: desc.color,
            factors: [
                desc.roughness,
                desc.metallic,
                desc.heat,
                desc.triplanar_scale,
            ],
            emission: desc.emission.extend(desc.surface_kind as u32 as f32).into(),
            maps: [
                desc.normal_scale,
                desc.occlusion_strength,
                desc.map_layout as u32 as f32,
                desc.alpha_cutoff.clamp(0., 0.99),
            ],
            atlas: desc.flank_atlas.unwrap_or_default(),
            detail: [
                desc.detail_scale,
                desc.detail_strength,
                desc.subsurface,
                f32::from(desc.detail_slot & 3),
            ],
            water: desc.water_params,
            natural: [
                desc.ground_blend_height,
                desc.instance_variation,
                desc.wind_response[0],
                desc.wind_response[1],
            ],
            top_cover: desc.top_cover,
            water_flow: desc.water_flow,
            water_bed: Vec3::from(desc.water_bed).extend(0.).into(),
            substrate,
            response: response_lanes,
            response_emission,
        }
    }

    fn make_material(
        &mut self,
        d: &g::Device,
        desc: MaterialDesc,
        response: Option<SurfaceResponseDesc>,
    ) -> Result<Material, String> {
        let data = Self::material_uniform(&desc, response.as_ref());
        let u = upload(d, "surface constants", &[data], g::BufferUsages::UNIFORM);
        let mut items = vec![u.as_entire_binding()];
        for (map, fallback) in [
            (desc.albedo, 0),
            (desc.normal, 1),
            (desc.metal_rough, 0),
            (desc.occlusion, 0),
            (desc.emissive, 0),
        ] {
            items.push(view(
                &self
                    .textures
                    .get(map.map_or(fallback, |v| v.0))
                    .ok_or("unknown material texture")?
                    .view,
            ));
        }
        items.push(g::BindingResource::Sampler(&self.repeat));
        let env = self.environment.get_mut().unwrap();
        items.extend([
            view(&env.cube_view),
            view(&env.brdf),
            env.sh.as_entire_binding(),
        ]);
        Ok(Material {
            binding: bind(d, &self.layouts.material, &items),
            desc,
            response,
        })
    }

    pub(crate) fn register_mesh(
        &mut self,
        d: &g::Device,
        mesh: MeshBuilder,
        material: MaterialHandle,
    ) -> Result<MeshHandle, String> {
        if material.0 >= self.materials.len() {
            return Err("unknown material".into());
        }
        let m = mesh_buffer(d, mesh, material)?;
        let id = MeshHandle(self.meshes.len());
        self.meshes.push(m);
        Ok(id)
    }

    pub(crate) fn update_vertices(
        &mut self,
        q: &g::Queue,
        id: MeshHandle,
        first: usize,
        verts: &[Vertex44B],
    ) -> Result<(), String> {
        let mesh = self.meshes.get_mut(id.0).ok_or("unknown mesh")?;
        let end = first.checked_add(verts.len()).ok_or("invalid patch")?;
        let dst = mesh
            .source
            .get_mut()
            .unwrap()
            .vertices
            .get_mut(first..end)
            .ok_or("vertex patch outside mesh")?;
        q.write_buffer(&mesh.vb, (first * 44) as u64, bytemuck::cast_slice(verts));
        dst.copy_from_slice(verts);
        Ok(())
    }
}

impl Mesh {
    pub(super) fn patch(&self, q: &g::Queue, patch: &TerrainPatch) -> Result<(), String> {
        let mut revision = self.revision.lock().unwrap();
        if revision.is_some_and(|r| patch.revision <= r) {
            return Ok(());
        }
        let [x, y] = patch.origin;
        let w = patch.grid_width;
        let mut mesh = self.source.lock().unwrap();
        if patch.width == 0
            || w == 0
            || mesh.vertices.len() % w != 0
            || patch.vertices.is_empty()
            || patch.vertices.len() % patch.width != 0
            || x.checked_add(patch.width).is_none_or(|v| v > w)
            || y.checked_add(patch.vertices.len() / patch.width)
                .is_none_or(|v| v > mesh.vertices.len() / w)
        {
            return Err("invalid terrain update rectangle".into());
        }
        for (row, vertices) in patch.vertices.chunks_exact(patch.width).enumerate() {
            let first = (y + row) * w + x;
            mesh.vertices[first..first + patch.width].copy_from_slice(vertices);
            q.write_buffer(
                &self.vb,
                (first * 44) as u64,
                bytemuck::cast_slice(vertices),
            );
        }
        *revision = Some(patch.revision);
        Ok(())
    }
}
