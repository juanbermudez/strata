use super::*;
use crate::geometry::{MeshBuilder, Vertex44B};
pub(super) struct Mesh {
    pub vb: g::Buffer,
    pub ib: g::Buffer,
    pub count: u32,
    pub material: MaterialHandle,
    pub source: Mutex<MeshBuilder>,
    pub(super) revision: Mutex<Option<u64>>,
}
pub(super) struct Texture {
    pub texture: g::Texture,
    pub view: g::TextureView,
    pub levels: Vec<image::RgbaImage>,
    pub srgb: bool,
    pub ui_style: UiSurfaceParams,
}
pub(super) struct Material {
    pub binding: g::BindGroup,
    pub desc: MaterialDesc,
}
pub(super) struct Layouts {
    pub frame: g::BindGroupLayout,
    pub material: g::BindGroupLayout,
    pub scene: g::BindGroupLayout,
    pub world: g::BindGroupLayout,
    pub post: g::BindGroupLayout,
    pub empty: g::BindGroupLayout,
}
impl Layouts {
    pub fn new(d: &g::Device) -> Self {
        let tex = sampled(g::TextureViewDimension::D2, false);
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
            scene: layout(d, &[buffer(true); 4]),
            world: layout(
                d,
                &[
                    sampled(g::TextureViewDimension::D2, true),
                    g::BindingType::Sampler(g::SamplerBindingType::Comparison),
                    tex,
                    samp,
                    tex,
                    sampled(g::TextureViewDimension::D3, false),
                ],
            ),
            post: layout(d, &[tex, tex, tex, samp, tex]),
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
    if format == HDR {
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
    pub aux: g::TextureView,
    pub depth: g::TextureView,
    pub msaa: Option<[g::TextureView; 2]>,
    pub aux_copy: g::Texture,
    pub frozen: g::TextureView,
    pub aux_tex: g::Texture,
}
impl Layer {
    pub fn new(d: &g::Device, size: [u32; 2], samples: u32) -> Self {
        let make = |label, format, s| image_target(d, label, size, format, s, 1, 1);
        let view = |label, format, s| make(label, format, s).create_view(&Default::default());
        let aux_tex = make("heat and view depth", HDR, 1);
        let aux_copy = make("opaque depth snapshot", HDR, 1);
        Self {
            hdr: view("radiance", HDR, 1),
            aux: aux_tex.create_view(&Default::default()),
            frozen: aux_copy.create_view(&Default::default()),
            aux_copy,
            aux_tex,
            depth: view("depth", DEPTH, samples),
            msaa: (samples > 1).then(|| {
                [
                    view("radiance MSAA", HDR, samples),
                    view("thermal MSAA", HDR, samples),
                ]
            }),
        }
    }
    pub fn colors(
        &self,
        load: g::LoadOp<g::Color>,
        final_pass: bool,
    ) -> [Option<g::RenderPassColorAttachment<'_>>; 2] {
        std::array::from_fn(|j| {
            let resolved = [&self.hdr, &self.aux][j];
            Some(g::RenderPassColorAttachment {
                view: self.msaa.as_ref().map_or(resolved, |m| &m[j]),
                resolve_target: self.msaa.as_ref().filter(|_| final_pass).map(|_| resolved),
                ops: g::Operations {
                    load,
                    // Only the final resolved images are sampled after this pass.
                    store: if self.msaa.is_some() && final_pass {
                        g::StoreOp::Discard
                    } else {
                        g::StoreOp::Store
                    },
                },
            })
        })
    }
    pub fn freeze(&self, e: &mut g::CommandEncoder) {
        e.copy_texture_to_texture(
            self.aux_tex.as_image_copy(),
            self.aux_copy.as_image_copy(),
            self.aux_tex.size(),
        );
    }
}
pub(super) struct Targets {
    pub size: [u32; 2],
    pub main: Layer,
    pub mirror: Layer,
    pub near: g::TextureView,
    pub bloom: g::Texture,
    pub glare: g::TextureView,
    pub exterior: g::TextureView,
    pub shadow: g::TextureView,
}
impl Targets {
    pub fn new(d: &g::Device, size: [u32; 2], samples: u32) -> Self {
        let half = size.map(|n| n.div_ceil(2));
        let levels = 4.min(half[0].max(half[1]).ilog2() + 1);
        let view = |label, size, fmt| {
            image_target(d, label, size, fmt, 1, 1, 1).create_view(&Default::default())
        };
        Self {
            size,
            main: Layer::new(d, size, samples),
            mirror: Layer::new(d, half, 1),
            near: view("near field depth", size, DEPTH),
            glare: view("filtered glare", half, HDR),
            bloom: image_target(d, "bloom pyramid", half, HDR, 1, levels, 1),
            exterior: view("frozen exterior", size, FORMAT),
            shadow: view("sun shadow", [2048, 2048], DEPTH),
        }
    }
}
pub(super) struct Environment {
    pub cube: g::Texture,
    pub cube_view: g::TextureView,
    pub brdf: g::TextureView,
    pub sh: g::Buffer,
    pub key: Option<[u32; 13]>,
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
    })
}
impl Graph {
    pub(crate) fn register_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        src: image::RgbaImage,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        self.register_mips(d, q, vec![src], srgb)
    }
    pub(crate) fn register_mips(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        levels: Vec<image::RgbaImage>,
        srgb: bool,
    ) -> Result<TextureHandle, String> {
        let texture = Self::make_texture(d, q, levels, srgb)?;
        let id = TextureHandle(self.textures.len());
        self.textures.push(texture);
        Ok(id)
    }
    fn make_texture(
        d: &g::Device,
        q: &g::Queue,
        levels: Vec<image::RgbaImage>,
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
            levels,
            srgb,
            ui_style: UiSurfaceParams::default(),
        })
    }
    fn replace_texture(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        id: TextureHandle,
        image: image::RgbaImage,
    ) -> Result<(), String> {
        let style = self.textures[id.0].ui_style;
        let mut replacement = Self::make_texture(d, q, vec![image], true)?;
        replacement.ui_style = style;
        self.textures[id.0] = replacement;
        // Material bind groups capture a view of the previous allocation.
        for i in 0..self.materials.len() {
            let m = self.materials[i].desc;
            if [m.albedo, m.normal, m.metal_rough, m.occlusion, m.emissive].contains(&Some(id)) {
                self.materials[i] = self.make_material(d, m)?;
            }
        }
        Ok(())
    }
    pub(crate) fn ui_image(
        d: &g::Device,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<image::RgbaImage, String> {
        let limit = d.limits().max_texture_dimension_2d;
        if width == 0
            || height == 0
            || width > limit
            || height > limit
            || u64::from(width) * u64::from(height) * 4 != pixels.len() as u64
        {
            return Err("invalid UI texture dimensions or byte length".into());
        }
        let mut image = image::RgbaImage::new(width, height);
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
        if !t.srgb || t.levels.len() != 1 {
            return Err("UI updates require a single-level sRGB texture".into());
        }
        if t.levels[0].dimensions() == (width, height) {
            if premul_rgba.len() != t.levels[0].len() {
                return Err("invalid UI texture byte length".into());
            }
            encode_ui_rgba(premul_rgba, &mut t.levels[0]);
            t.write_base(q);
        } else {
            let image = Self::ui_image(d, width, height, premul_rgba)?;
            self.replace_texture(d, q, handle, image)?;
        }
        self.invalidate_panorama(handle);
        Ok(())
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
        q: &g::Queue,
        id: TextureHandle,
        src: image::RgbaImage,
    ) -> Result<(), String> {
        let t = self.textures.get_mut(id.0).ok_or("unknown texture")?;
        if t.levels.len() != 1 || t.levels[0].dimensions() != src.dimensions() {
            return Err("texture update dimensions differ".into());
        }
        t.levels[0] = src;
        t.write_base(q);
        self.invalidate_panorama(id);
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
        let material = self.make_material(d, desc)?;
        let id = MaterialHandle(self.materials.len());
        self.materials.push(material);
        Ok(id)
    }
    fn make_material(&mut self, d: &g::Device, desc: MaterialDesc) -> Result<Material, String> {
        let data = [
            desc.color,
            [
                desc.roughness,
                desc.metallic,
                desc.heat,
                desc.triplanar_scale,
            ],
            desc.emission.extend(0.).into(),
            [
                desc.normal_scale,
                desc.occlusion_strength,
                desc.map_layout as u32 as f32,
                0.,
            ],
            desc.flank_atlas.unwrap_or_default(),
        ];
        let u = upload(d, "surface constants", &data, g::BufferUsages::UNIFORM);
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

impl Texture {
    fn write_base(&self, q: &g::Queue) {
        let src = &self.levels[0];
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
