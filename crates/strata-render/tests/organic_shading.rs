#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use strata_render::{
    f16_bits_to_f32,
    organic::{luts::*, material::*, pipelines::*},
    pipeline::{CoverageMode, PIPELINE_LAYOUTS},
};
use wgpu::{self as g, util::DeviceExt};

#[test]
fn shading_luts_exact_393216_bytes() {
    let data = generate_shading_luts_f16();
    assert_eq!(data.len(), 393216);
    assert_eq!(data, generate_shading_luts_f16());
    assert!(data
        .chunks_exact(2)
        .all(|v| f16_bits_to_f32(u16::from_le_bytes([v[0], v[1]])).is_finite()));
    let layers: Vec<_> = data.chunks_exact(128 * 128 * 8).collect();
    assert_ne!(layers[0], layers[1]);
    assert_ne!(layers[1], layers[2]);
}

#[test]
fn noise_256_exact_262144_bytes() {
    let data = generate_noise_256_rgba8();
    assert_eq!(data.len(), 262144);
    assert_eq!(data, generate_noise_256_rgba8());
    assert!(data.contains(&255) && data.contains(&0));
}

#[test]
fn material_slots_and_furnace() {
    use OrganicModel::*;
    for model in [Skin, FurBase, Card, Eye, EyeFilm] {
        let mut m = model.material();
        assert_eq!(validate_material(&m), Ok(model));
        assert_eq!(bytemuck::bytes_of(&m).len(), 256);
        for (slot, lane) in [(0, 0), (1, 3), (2, 1), (12, 0), (13, 3), (15, 2)] {
            let mut bad = m;
            bad.slots[slot][lane] += 0.5;
            assert!(validate_material(&bad).is_err());
        }
        if matches!(model, FurBase | Card) {
            let [eu, pheo, a, l] = m.slots[5];
            let ms = compute_fiber_ms(eu, pheo, a, l, m.slots[6][0]);
            assert_eq!(m.slots[13][..3], ms);
            assert!(ms[0] > ms[1] && ms[1] > ms[2] && ms[2] > 0.);
            assert!(compute_fiber_ms(2. * eu, pheo, a, l, m.slots[6][0])[0] < ms[0]);
            m.slots[8][3] = 0.;
            assert!(validate_material(&m).is_err());
        }
    }
}

#[test]
fn a2c_requires_4x_and_cutout_core_fringe_requires_1x() {
    for samples in [0, 1, 2, 4, 8] {
        for name in ["organic_card", "organic_card_dither", "organic_shell"] {
            assert_eq!(
                coverage_for(name, samples) == Ok(CoverageMode::AlphaToCoverage),
                samples == 4
            );
        }
        for name in [
            "organic_card_core",
            "organic_card_fringe",
            "organic_card_fringe_dither",
        ] {
            assert_eq!(
                coverage_for(name, samples) == Ok(CoverageMode::CutoutCoreFringe),
                samples == 1
            );
        }
    }
}

fn gpu(features: g::Features) -> (g::Device, g::Queue) {
    static INSTANCE: std::sync::OnceLock<g::Instance> = std::sync::OnceLock::new();
    let instance = INSTANCE.get_or_init(|| {
        g::Instance::new(&g::InstanceDescriptor {
            backends: if cfg!(target_os = "macos") {
                g::Backends::METAL
            } else {
                g::Backends::PRIMARY
            },
            ..Default::default()
        })
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(adapter.get_info().backend, g::Backend::Metal);
    }
    if features.contains(g::Features::TIMESTAMP_QUERY) {
        assert!(
            adapter.get_info().name.contains("Apple M4"),
            "{:?}",
            adapter.get_info()
        );
    }
    pollster::block_on(adapter.request_device(
        &g::DeviceDescriptor {
            required_features: features,
            ..Default::default()
        },
        None,
    ))
    .unwrap()
}

#[test]
fn all_organic_pipelines_compile_on_metal() {
    let (d, _q) = gpu(g::Features::empty());
    let layouts = OrganicLayouts::new(&d);
    for samples in [1, 4] {
        let set = OrganicPipelines::new(&d, &layouts, samples).unwrap();
        for &(name, _) in PIPELINE_LAYOUTS
            .iter()
            .filter(|(name, _)| name.starts_with("organic_"))
        {
            assert_eq!(
                set.pipelines.contains_key(name),
                coverage_for(name, samples).is_ok()
            );
        }
    }
}

use g::{BindingResource as Resource, BufferUsages as Usage, TextureFormat as Format};
use glam::{Mat4, Vec3};
use strata_asset::abi::{GroomVertex16B, OrganicDraw64, Vertex44B};
use strata_render::shading::{AUX, DEPTH, HDR};

fn buffer<T: bytemuck::Pod>(d: &g::Device, usage: Usage, items: &[T]) -> g::Buffer {
    d.create_buffer_init(&g::util::BufferInitDescriptor {
        label: None,
        usage,
        contents: bytemuck::cast_slice(items),
    })
}

fn bind(d: &g::Device, layout: &g::BindGroupLayout, resources: &[Resource<'_>]) -> g::BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .enumerate()
        .map(|(i, r)| g::BindGroupEntry {
            binding: i as u32,
            resource: r.clone(),
        })
        .collect();
    d.create_bind_group(&g::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

fn texture(d: &g::Device, size: [u32; 2], samples: u32, format: Format, layers: u32) -> g::Texture {
    let mut usage = g::TextureUsages::RENDER_ATTACHMENT | g::TextureUsages::TEXTURE_BINDING;
    if samples == 1 {
        usage |= g::TextureUsages::COPY_SRC;
    }
    d.create_texture(&g::TextureDescriptor {
        label: None,
        size: g::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: samples,
        dimension: g::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn view(t: &g::Texture) -> g::TextureView {
    t.create_view(&Default::default())
}

fn map(
    d: &g::Device,
    q: &g::Queue,
    size: [u32; 2],
    format: Format,
    dim: g::TextureViewDimension,
    bytes: &[u8],
) -> g::TextureView {
    let layers = if dim == g::TextureViewDimension::Cube {
        6
    } else {
        1
    };
    let t = d.create_texture_with_data(
        q,
        &g::TextureDescriptor {
            label: None,
            size: g::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: if dim == g::TextureViewDimension::D3 {
                g::TextureDimension::D3
            } else {
                g::TextureDimension::D2
            },
            format,
            usage: g::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        g::util::TextureDataOrder::LayerMajor,
        bytes,
    );
    t.create_view(&g::TextureViewDescriptor {
        dimension: Some(dim),
        ..Default::default()
    })
}

struct Materials {
    skin: OrganicMaterialBindings,
    fur: OrganicMaterialBindings,
    card: OrganicMaterialBindings,
    eye: OrganicMaterialBindings,
    film: OrganicMaterialBindings,
    world: g::BindGroup,
    shadow_world: g::BindGroup,
    shadows: g::Texture,
    spot: g::Texture,
    sampler: g::Sampler,
    env_map: g::TextureView,
    lattice: g::TextureView,
}

impl Materials {
    fn new(d: &g::Device, q: &g::Queue, l: &OrganicLayouts) -> Self {
        use g::TextureViewDimension::*;
        let sampler = d.create_sampler(&g::SamplerDescriptor {
            mag_filter: g::FilterMode::Linear,
            min_filter: g::FilterMode::Linear,
            mipmap_filter: g::FilterMode::Linear,
            ..Default::default()
        });
        let mut pigment = Vec::new();
        let mut normal = Vec::new();
        for y in 0..16 {
            for x in 0..16 {
                pigment.extend([
                    140 + x * 6,
                    88 + y * 6,
                    72 + x * 4,
                    if x % 4 == 0 { 90 } else { 245 },
                ]);
                normal.extend([88 + x * 5, 100 + y * 4]);
            }
        }
        let albedo = map(d, q, [16; 2], Format::Rgba8UnormSrgb, D2, &pigment);
        let normals = map(d, q, [16; 2], Format::Rg8Unorm, D2, &normal);
        let linear = |bytes: &[u8]| map(d, q, [1; 2], Format::Rgba8Unorm, D2, bytes);
        let orm = linear(&[235, 150, 60, 200]);
        let aux = linear(&[142, 155, 170, 224]);
        let noise = upload_noise_256(d, q);
        let env = map(
            d,
            q,
            [1; 2],
            Format::Rgba8Unorm,
            Cube,
            &[200, 210, 250, 255].repeat(6),
        );
        let luts = upload_shading_luts(d, q);
        let sh = buffer(d, Usage::UNIFORM, &[[0.64_f32, 0.7, 0.8, 0.]; 9]);
        let tex = OrganicTextures {
            albedo_alpha: &albedo,
            normal_map: &normals,
            orm_thick: &orm,
            aux_a: &aux,
            aux_b: &noise,
            surf_sampler: &sampler,
            env: &env,
            shading_luts: &luts,
            sh: &sh,
        };
        let register =
            |m: OrganicModel| OrganicMaterialBindings::new(d, l, m.material(), &tex).unwrap();
        let shadows = texture(d, [1024; 2], 1, DEPTH, 3);
        let spot = texture(d, [512; 2], 1, DEPTH, 1);
        let cmp = d.create_sampler(&g::SamplerDescriptor {
            compare: Some(g::CompareFunction::LessEqual),
            ..Default::default()
        });
        let lattice = map(d, q, [1; 2], Format::Rgba8Unorm, D3, &[128; 4]);
        let white = linear(&[255; 4]);
        use Resource::{Sampler as S, TextureView as T};
        let detail = map(
            d,
            q,
            [1; 2],
            Format::Rgba8Unorm,
            D2Array,
            &[142, 155, 170, 224],
        );
        let empty_marks = buffer(d, Usage::STORAGE, &[0u32; 16]);
        let world = bind(
            d,
            &l.world,
            &[
                T(&view(&shadows)),
                S(&cmp),
                T(&white),
                S(&sampler),
                T(&white),
                T(&lattice),
                T(&detail),
                T(&white),
                T(&white),
                T(&view(&spot)),
                empty_marks.as_entire_binding(),
                empty_marks.as_entire_binding(),
            ],
        );
        let shadow_world = bind(
            d,
            &l.world,
            &[
                T(&view(&texture(d, [1; 2], 1, DEPTH, 3))),
                S(&cmp),
                T(&white),
                S(&sampler),
                T(&white),
                T(&lattice),
                T(&detail),
                T(&white),
                T(&white),
                T(&view(&texture(d, [1; 2], 1, DEPTH, 1))),
                empty_marks.as_entire_binding(),
                empty_marks.as_entire_binding(),
            ],
        );
        Self {
            shadow_world,
            skin: register(OrganicModel::Skin),
            fur: register(OrganicModel::FurBase),
            card: register(OrganicModel::Card),
            eye: register(OrganicModel::Eye),
            film: register(OrganicModel::EyeFilm),
            world,
            shadows,
            spot,
            sampler,
            env_map: albedo,
            lattice,
        }
    }
}

#[test]
fn furred_material_owns_two_distinct_bind_groups() {
    let (d, q) = gpu(g::Features::empty());
    let layouts = OrganicLayouts::new(&d);
    let m = Materials::new(&d, &q, &layouts);
    assert_ne!(
        &m.fur.material_organic,
        m.fur.material_organic_shell.as_ref().unwrap()
    );
    assert!(m.skin.material_organic_shell.is_none());
}

fn frame(d: &g::Device, size: [u32; 2], cascade: Option<usize>) -> g::Buffer {
    let mut data = [[0_f32; 4]; 72];
    let vp =
        Mat4::from_translation(Vec3::new(0., 0., 0.5)) * Mat4::from_scale(Vec3::new(1., 1., -1.));
    for (i, m) in [
        vp,
        vp.inverse(),
        vp,
        vp,
        vp,
        Mat4::from_translation(Vec3::new(0., 0., -3.)),
    ]
    .iter()
    .enumerate()
    {
        data[i * 4..i * 4 + 4].copy_from_slice(&m.to_cols_array_2d());
    }
    if let Some(i) = cascade {
        data[24] = [3.15, 3.35, 4., i as f32];
    }
    data[25] = [0., 0., 3., 0.];
    data[26] = [0.36, 0., 0.9329523, 0.];
    data[27] = [2., 1.9, 1.75, 0.];
    data[28] = [0.6, 0.72, 0.9, 0.];
    data[29] = [0.13, 0.3, 0.68, 0.];
    data[31] = [size[0] as f32, size[1] as f32, 0.01, 100.];
    data[32] = [0., 1., 1., 0.];
    data[33] = [0.15, 0., 0., 0.];
    data[38] = [0., 0., 1., 1.];
    data[43..47].copy_from_slice(&vp.to_cols_array_2d());
    buffer(d, Usage::UNIFORM | Usage::COPY_DST, &data)
}

fn scene(
    d: &g::Device,
    l: &OrganicLayouts,
    poses: &[[[f32; 4]; 5]],
    rows: &[OrganicDraw64],
) -> g::BindGroup {
    let p = buffer(d, Usage::STORAGE, poses);
    let r = buffer(d, Usage::STORAGE, rows);
    let blank = buffer(d, Usage::STORAGE, &[0_u32; 32]);
    bind(
        d,
        &l.scene,
        &[
            p.as_entire_binding(),
            blank.as_entire_binding(),
            blank.as_entire_binding(),
            blank.as_entire_binding(),
            r.as_entire_binding(),
        ],
    )
}

fn row(index: u32, state: [f32; 4]) -> OrganicDraw64 {
    OrganicDraw64 {
        indices: [index, 0, 0, 0],
        state,
        wrinkles: [0.15; 4],
        coat: [0., 1., 1., 0.],
    }
}

fn pose(x: f32, y: f32, w: f32, h: f32) -> [[f32; 4]; 5] {
    [
        [w, 0., 0., x],
        [0., h, 0., y],
        [0., 0., h, 0.],
        [0.; 4],
        [0.; 4],
    ]
}

fn vertex(u: f32, v: f32) -> Vertex44B {
    let x = 2. * u - 1.;
    let y = 2. * v - 1.;
    Vertex44B {
        position: [x, y, 0.1 * (1. - x * x - y * y)],
        normal: Vec3::new(0.2 * x, 0.2 * y, 1.).normalize().to_array(),
        tangent: [32767, 0, 0, 32767],
        uv: [u, v],
        surface: [255, 245, 110, 200],
    }
}

fn groom(v: &Vertex44B) -> GroomVertex16B {
    GroomVertex16B {
        root_uv: [v.uv[0], 0.2],
        comb_dir: [24000, 18000],
        meta: [128, (255. * v.uv[1]) as u8, 128, 0],
    }
}

fn staging(d: &g::Device, size: u64) -> g::Buffer {
    d.create_buffer(&g::BufferDescriptor {
        label: None,
        size,
        usage: Usage::MAP_READ | Usage::COPY_DST,
        mapped_at_creation: false,
    })
}

fn read<T: bytemuck::Pod>(d: &g::Device, b: &g::Buffer) -> Vec<T> {
    b.slice(..)
        .map_async(g::MapMode::Read, |result| result.unwrap());
    d.poll(g::Maintain::Wait);
    let data = bytemuck::cast_slice(&b.slice(..).get_mapped_range()).to_vec();
    b.unmap();
    data
}

fn color<'a>(
    target: &'a g::TextureView,
    resolve_target: Option<&'a g::TextureView>,
    clear: bool,
) -> Option<g::RenderPassColorAttachment<'a>> {
    Some(g::RenderPassColorAttachment {
        view: target,
        resolve_target,
        ops: g::Operations {
            load: if clear {
                g::LoadOp::Clear(g::Color::TRANSPARENT)
            } else {
                g::LoadOp::Load
            },
            store: if resolve_target.is_some() {
                g::StoreOp::Discard
            } else {
                g::StoreOp::Store
            },
        },
    })
}

fn depth(target: &g::TextureView, clear: bool) -> Option<g::RenderPassDepthStencilAttachment<'_>> {
    Some(g::RenderPassDepthStencilAttachment {
        view: target,
        depth_ops: Some(g::Operations {
            load: if clear {
                g::LoadOp::Clear(1.)
            } else {
                g::LoadOp::Load
            },
            store: g::StoreOp::Store,
        }),
        stencil_ops: None,
    })
}

fn select(
    pass: &mut g::RenderPass<'_>,
    set: &OrganicPipelines,
    name: &str,
    material: &OrganicMaterialBindings,
) {
    pass.set_pipeline(&set.pipelines[name]);
    let group = if name == "organic_shell" {
        material.material_organic_shell.as_ref().unwrap()
    } else {
        &material.material_organic
    };
    pass.set_bind_group(1, group, &[]);
}

#[test]
fn skin_hair_eye_wetness_render_non_blank_and_differ() {
    const EDGE: u32 = 64;
    let (d, q) = gpu(g::Features::empty());
    let l = OrganicLayouts::new(&d);
    let m = Materials::new(&d, &q, &l);
    let frame = frame(&d, [EDGE; 2], None);
    let camera = bind(&d, &l.frame, &[frame.as_entire_binding()]);
    let quad = [
        vertex(0., 0.),
        vertex(1., 0.),
        vertex(0., 1.),
        vertex(0., 1.),
        vertex(1., 0.),
        vertex(1., 1.),
    ];
    let vb = buffer(&d, Usage::VERTEX, &quad);
    let gb = buffer(&d, Usage::VERTEX, &quad.each_ref().map(groom));
    let single = OrganicPipelines::new(&d, &l, 1).unwrap();
    let high = OrganicPipelines::new(&d, &l, 4).unwrap();
    let target = texture(&d, [EDGE; 2], 1, HDR, 1);
    let out = view(&target);
    let result = staging(&d, u64::from(EDGE * EDGE * 8));
    let render = |name: &str, state: [f32; 4]| {
        let card = name.starts_with("organic_card");
        let shell = name == "organic_shell";
        let msaa = shell || name == "organic_card";
        let samples = if msaa { 4 } else { 1 };
        let set = if msaa { &high } else { &single };
        let mat = match name {
            "organic_skin" => &m.skin,
            "organic_eye" => &m.eye,
            "organic_eye_film" => &m.film,
            _ if card => &m.card,
            _ => &m.fur,
        };
        let mut rows = vec![row(0, state)];
        for i in 1..=6 {
            let mut r = rows[0];
            r.indices = [0, i, 6, 0];
            rows.push(r);
        }
        let group = scene(&d, &l, &[pose(0., 0., 0.95, 0.95)], &rows);
        let depth_view = view(&texture(&d, [EDGE; 2], samples, DEPTH, 1));
        let hdr = view(&texture(&d, [EDGE; 2], samples, HDR, 1));
        let aux = view(&texture(&d, [EDGE; 2], samples, AUX, 1));
        let mut enc = d.create_command_encoder(&Default::default());
        let setup = |p: &mut g::RenderPass<'_>| {
            p.set_vertex_buffer(0, vb.slice(..));
            p.set_vertex_buffer(1, gb.slice(..));
            p.set_bind_group(0, &camera, &[]);
            p.set_bind_group(2, &group, &[]);
            p.set_bind_group(3, &m.world, &[]);
        };
        {
            let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                depth_stencil_attachment: depth(&depth_view, true),
                ..Default::default()
            });
            if !msaa || shell {
                setup(&mut p);
                select(
                    &mut p,
                    set,
                    if card { "depth_alpha" } else { "depth_prepass" },
                    mat,
                );
                p.draw(0..6, 0..1);
            }
        }
        {
            let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                color_attachments: &[
                    color(if msaa { &hdr } else { &out }, msaa.then_some(&out), true),
                    color(&aux, None, true),
                ],
                depth_stencil_attachment: depth(&depth_view, false),
                ..Default::default()
            });
            setup(&mut p);
            if shell {
                select(&mut p, set, "organic_fur_base", mat);
                p.draw(0..6, 0..1);
            }
            select(&mut p, set, name, mat);
            p.draw(0..6, if shell { 1..7 } else { 0..1 });
        }
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            g::TexelCopyBufferInfo {
                buffer: &result,
                layout: g::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(EDGE * 8),
                    rows_per_image: None,
                },
            },
            target.size(),
        );
        q.submit([enc.finish()]);
        let pixels: Vec<f32> = read::<u16>(&d, &result)
            .into_iter()
            .map(f16_bits_to_f32)
            .collect();
        assert!(pixels.iter().all(|x| x.is_finite()), "{name}");
        let energy: f32 = pixels.chunks_exact(4).map(|p| p[0] + p[1] + p[2]).sum();
        assert!(energy > 0.1, "{name} blank");
        (energy, pixels)
    };
    let dry = render("organic_skin", [0.; 4]);
    let film = render("organic_skin", [1., 0., 0., 0.]);
    let soak = render("organic_skin", [0., 1., 0., 0.]);
    let wet = render("organic_skin", [1., 1., 0., 0.]);
    assert!(soak.0 < dry.0 && wet.0 < film.0);
    assert!(film.1.iter().zip(&dry.1).any(|(a, b)| a - b > 0.01));
    let open = render("organic_eye", [0.; 4]);
    let blink = render("organic_eye", [0., 0., 1., 0.]);
    assert!(blink.0 < open.0 * 0.75);
    let mut images = vec![dry, film, soak, wet, open, blink];
    for name in [
        "organic_fur_base",
        "organic_shell",
        "organic_card",
        "organic_card_core",
        "organic_card_fringe",
        "organic_eye_film",
    ] {
        images.push(render(name, [0.; 4]));
    }
    for (i, (_, image)) in images.iter().enumerate() {
        assert!(
            images[..i].iter().all(|(_, other)| image != other),
            "duplicate image {i}"
        );
    }
}

#[test]
fn bc5_normal_xy_reconstructs_z_without_collapse() {
    let (d, q) = gpu(g::Features::empty());
    let shader = d.create_shader_module(g::ShaderModuleDescriptor {
        label: Some("BC5 XY reconstruction"),
        source: g::ShaderSource::Wgsl(
            format!(
                "{}\n{}",
                shading_source(),
                r#"
        @group(0) @binding(1) var<storage,read_write> decoded: array<vec4f>;
        @compute @workgroup_size(3) fn check_xy(@builtin(local_invocation_index) i:u32) {
            let xy = array<vec2f,3>(vec2f(0.8,0.5),vec2f(0.5,0.7),vec2f(1.,1.));
            decoded[i]=vec4f(normal_xy(xy[i]),1.);
        }"#
            )
            .into(),
        ),
    });
    let pipeline = d.create_compute_pipeline(&g::ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some("check_xy"),
        compilation_options: Default::default(),
        cache: None,
    });
    let output = buffer(&d, Usage::STORAGE | Usage::COPY_SRC, &[0_f32; 12]);
    let group = d.create_bind_group(&g::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[g::BindGroupEntry {
            binding: 1,
            resource: output.as_entire_binding(),
        }],
    });
    let result = staging(&d, 48);
    let mut enc = d.create_command_encoder(&Default::default());
    {
        let mut p = enc.begin_compute_pass(&Default::default());
        p.set_pipeline(&pipeline);
        p.set_bind_group(0, &group, &[]);
        p.dispatch_workgroups(1, 1, 1);
    }
    enc.copy_buffer_to_buffer(&output, 0, &result, 0, 48);
    q.submit([enc.finish()]);
    let n = read::<[f32; 4]>(&d, &result);
    assert!((n[0][2] - 0.8).abs() < 1e-5 && n[0][0] > 0.59 && n[0][1] == 0.);
    assert!((n[1][2] - 0.84_f32.sqrt()).abs() < 1e-5 && n[1][1] > 0.39 && n[1][0] == 0.);
    assert!(n[2][2] == 0. && n[2][0].is_finite());
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn steady_opaque_shaders_keep_early_depth() {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
        Block, Statement,
    };
    let src = shading_source();
    let module = wgsl::parse_str(&src).unwrap_or_else(|err| panic!("{}", err.emit_to_string(&src)));
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|err| panic!("{}", err.emit_to_string(&src)));
    fn kills(module: &wgpu::naga::Module, block: &Block) -> bool {
        block.iter().any(|s| match s {
            Statement::Kill => true,
            Statement::Block(b) => kills(module, b),
            Statement::If { accept, reject, .. } => kills(module, accept) || kills(module, reject),
            Statement::Switch { cases, .. } => cases.iter().any(|case| kills(module, &case.body)),
            Statement::Loop {
                body, continuing, ..
            } => kills(module, body) || kills(module, continuing),
            Statement::Call { function, .. } => kills(module, &module.functions[*function].body),
            _ => false,
        })
    }
    for name in ["organic_skin", "organic_eye", "organic_fur_base"] {
        for suffix in ["", "_dither"] {
            let e = module
                .entry_points
                .iter()
                .find(|e| e.name == format!("{name}{suffix}"))
                .unwrap();
            assert_eq!(kills(&module, &e.function.body), !suffix.is_empty());
        }
    }
}

mod budget {
    use super::*;
    use std::ops::Range;
    use strata_render::{
        deform::{
            DeformAllocation, DeformArena, DeformBatch, DeformBuffers, DeformPipeline,
            DeformQuality, PreparedDeform,
        },
        pipeline::{
            build_pipeline, ColorTargetDesc, DepthMode, LayoutId, PipelineDesc, VertexLayout,
            LAYOUT_DESCS,
        },
        shading::{create_module, POST, UI_SDF, WORLD},
        DrsGovernor, DrsGovernorConfig, DrsSample, SkinBatch48, SkinJob16B, TimerSource,
    };

    const SIZE: [u32; 2] = [2560, 1440];
    const PORTRAIT: [u32; 2] = [256, 256];

    struct Mesh {
        vertices: Vec<Vertex44B>,
        indices: Vec<u32>,
    }

    impl Mesh {
        fn patch(&mut self, grid: [u32; 2], rect: [f32; 4], z: f32) -> Range<u32> {
            let start = self.indices.len() as u32;
            let base = self.vertices.len() as u32;
            let [w, h] = grid;
            for y in 0..=h {
                for x in 0..=w {
                    let mut v = vertex(x as f32 / w as f32, y as f32 / h as f32);
                    let profile = if h == 1 {
                        1.
                    } else {
                        (1. - v.position[1] * v.position[1]).max(0.).sqrt()
                    };
                    v.position[0] = rect[0] + v.position[0] * rect[2] * profile;
                    v.position[1] = rect[1] + v.position[1] * rect[3];
                    v.position[2] += z;
                    self.vertices.push(v);
                    if x < w && y < h {
                        let i = base + x + y * (w + 1);
                        self.indices
                            .extend([i, i + 1, i + w + 1, i + w + 1, i + 1, i + w + 2]);
                    }
                }
            }
            start..self.indices.len() as u32
        }
    }

    struct Subject {
        row: u32,
        shells: Range<u32>,
        base: u64,
        groom_base: u64,
        skin: Range<u32>,
        fur: Range<u32>,
        cards: Range<u32>,
        eyes: Range<u32>,
        ribbon: Range<u32>,
    }

    struct Crowd {
        pipeline: DeformPipeline,
        jobs: PreparedDeform,
        arena: DeformArena,
        groom: g::Buffer,
        indices: g::Buffer,
        subjects: Vec<Subject>,
        scene: g::BindGroup,
    }

    impl Crowd {
        fn new(d: &g::Device, l: &OrganicLayouts) -> Self {
            let mut arena = DeformArena::new(d, DeformQuality::High);
            let mut source = Vec::new();
            let mut indices = Vec::new();
            let mut jobs = Vec::new();
            let mut batches = Vec::new();
            let mut poses = Vec::new();
            let mut rows = Vec::new();
            let mut subjects = Vec::new();
            let mut palette = Vec::new();
            for (lod, count, grid, height, shell_count) in [
                (2, 20, 8, 112., 0),
                (1, 20, 14, 224., 3),
                (0, 15, 24, 480., 6),
            ] {
                let mut mesh = Mesh {
                    vertices: Vec::new(),
                    indices: Vec::new(),
                };
                let offset = indices.len() as u32;
                let range = |r: Range<u32>| r.start + offset..r.end + offset;
                let skin_start = mesh.indices.len() as u32;
                for side in [-1., 1.] {
                    mesh.patch([grid / 3, grid], [side * 0.31, -0.55, 0.22, 0.45], 0.);
                    mesh.patch([grid / 4, grid], [side * 0.81, 0.26, 0.13, 0.36], 0.);
                }
                mesh.patch([grid, grid], [0., 0.26, 0.59, 0.36], 0.);
                mesh.patch([grid, grid / 2], [0., 0.76, 0.46, 0.14], 0.);
                let skin = range(skin_start..mesh.indices.len() as u32);
                let fur = range(mesh.patch([grid / 2, grid / 4], [0., 0.95, 0.47, 0.05], 0.));
                let cards = range(mesh.patch([grid / 2, 2], [0., 0.90, 0.47, 0.036], 0.12));
                let eyes_start = mesh.indices.len() as u32;
                for side in [-1., 1.] {
                    mesh.patch([grid / 3, grid / 4], [side * 0.2, 0.81, 0.098, 0.032], 0.12);
                }
                let eyes = range(eyes_start..mesh.indices.len() as u32);
                let film_start = mesh.indices.len() as u32;
                for side in [-1., 1.] {
                    mesh.patch([grid / 3, 1], [side * 0.2, 0.79, 0.098, 0.007], 0.22);
                }
                let ribbon = range(film_start..mesh.indices.len() as u32);
                let n = mesh.vertices.len() as u32;
                let src = source.len() as u32;
                batches.push(DeformBatch {
                    uniform: SkinBatch48 {
                        u0: [jobs.len() as u32, n, 0, src],
                        u1: [src * 2, 0, 0, 0],
                        u2: [0; 4],
                    },
                    jobs_in_batch: count,
                });
                for i in 0..count {
                    let index = poses.len() as u32;
                    let DeformAllocation::Ready(slot) = arena.allocate(index.into(), lod, n, None)
                    else {
                        panic!("arena full")
                    };
                    let mut joint = pose(0., 0., 1., 1.);
                    joint[0][3] = 0.01 * (index as f32).sin();
                    jobs.push(SkinJob16B {
                        dst_vertex_base: slot.dst_vertex_base,
                        palette_row_base: palette.len() as u32,
                        weight_vec4_base: 0,
                        flags: 0,
                    });
                    palette.extend_from_slice(&joint[..3]);
                    let x = (i as f32 + 0.5) * 2. / count as f32 - 1.;
                    let y = [-0.52, 0.14, 0.56][lod as usize];
                    poses.push(pose(
                        x,
                        y,
                        0.27 * height / SIZE[0] as f32,
                        height / SIZE[1] as f32,
                    ));
                    poses.last_mut().unwrap()[2][3] = -0.2 * lod as f32;
                    let first = rows.len() as u32;
                    let base = row(
                        index,
                        [f32::from(i % 2 == 0), f32::from(i % 4 < 2), 0.05, 0.45],
                    );
                    rows.push(base);
                    for j in 1..=shell_count {
                        rows.push(OrganicDraw64 {
                            indices: [index, j, shell_count, 0],
                            ..base
                        });
                    }
                    subjects.push(Subject {
                        row: first,
                        shells: first + 1..rows.len() as u32,
                        base: u64::from(slot.dst_vertex_base) * 44,
                        groom_base: u64::from(src) * 16,
                        skin: skin.clone(),
                        fur: fur.clone(),
                        cards: cards.clone(),
                        eyes: eyes.clone(),
                        ribbon: ribbon.clone(),
                    });
                }
                source.extend(mesh.vertices);
                indices.extend(mesh.indices);
            }
            let pipeline = DeformPipeline::new(d);
            let jobs = pipeline
                .prepare(
                    d,
                    DeformBuffers {
                        jobs: &buffer(d, Usage::STORAGE, &jobs),
                        src: &buffer(d, Usage::STORAGE, &source),
                        influences: &buffer(d, Usage::STORAGE, &vec![[0_u32, 255]; source.len()]),
                        morph_blob: &buffer(d, Usage::STORAGE, &[0_u32; 4]),
                        pal_weights: &buffer(d, Usage::STORAGE, &palette),
                    },
                    &arena,
                    &batches,
                )
                .unwrap();
            let mut portrait = pose(0., -2.65, 1.75, 3.6);
            portrait[2][2] = 1.;
            poses.push(portrait);
            rows.push(row(55, [0., 0., 0., 0.4]));
            Self {
                pipeline,
                jobs,
                arena,
                groom: buffer(
                    d,
                    Usage::VERTEX,
                    &source.iter().map(groom).collect::<Vec<_>>(),
                ),
                indices: buffer(d, Usage::INDEX, &indices),
                subjects,
                scene: scene(d, l, &poses, &rows),
            }
        }

        fn setup(&self, p: &mut g::RenderPass<'_>, camera: &g::BindGroup, world: &g::BindGroup) {
            p.set_bind_group(0, camera, &[]);
            p.set_bind_group(2, &self.scene, &[]);
            p.set_bind_group(3, world, &[]);
            p.set_index_buffer(self.indices.slice(..), g::IndexFormat::Uint32);
        }

        fn draw(
            &self,
            p: &mut g::RenderPass<'_>,
            set: &OrganicPipelines,
            m: &Materials,
            part: Part,
            range: Range<usize>,
        ) {
            let portrait = matches!(part, Part::PortraitDepth | Part::Portrait);
            let draw = |p: &mut g::RenderPass<'_>,
                        name: &str,
                        mat: &OrganicMaterialBindings,
                        section: fn(&Subject) -> Range<u32>| {
                select(p, set, name, mat);
                for s in &self.subjects[range.clone()] {
                    let index = if portrait {
                        self.subjects.last().unwrap().shells.end
                    } else {
                        s.row
                    };
                    let instances = if name == "organic_shell" {
                        s.shells.clone()
                    } else {
                        index..index + 1
                    };
                    if instances.is_empty() || (name == "organic_eye_film" && s.shells.len() < 6) {
                        continue;
                    }
                    p.set_vertex_buffer(0, self.arena.buffer().slice(s.base..));
                    if name.starts_with("organic_card") {
                        p.set_vertex_buffer(1, self.groom.slice(s.groom_base..));
                    }
                    p.draw_indexed(section(s), 0, instances);
                }
            };
            match part {
                Part::Depth | Part::Shadow | Part::PortraitDepth => {
                    let shadow = matches!(part, Part::Shadow);
                    let name = if shadow {
                        "shadow"
                    } else if portrait {
                        "depth_prepass"
                    } else {
                        "depth_inline"
                    };
                    draw(p, name, &m.skin, |s| s.skin.start..s.fur.end);
                    draw(p, name, &m.eye, |s| s.eyes.clone());
                    if shadow || portrait {
                        draw(
                            p,
                            if shadow {
                                "shadow_alpha"
                            } else {
                                "depth_alpha"
                            },
                            &m.card,
                            |s| s.cards.clone(),
                        );
                    }
                }
                Part::Opaque | Part::Detail | Part::Portrait => {
                    if !matches!(part, Part::Detail) {
                        draw(p, "organic_skin", &m.skin, |s| s.skin.clone());
                        draw(p, "organic_fur_base", &m.fur, |s| s.fur.clone());
                    }
                    if !matches!(part, Part::Opaque) {
                        draw(p, "organic_eye", &m.eye, |s| s.eyes.clone());
                        if portrait {
                            draw(p, "organic_card_core", &m.card, |s| s.cards.clone());
                            draw(p, "organic_card_fringe", &m.card, |s| s.cards.clone());
                        } else {
                            draw(p, "organic_shell", &m.fur, |s| s.fur.clone());
                            draw(p, "organic_card", &m.card, |s| s.cards.clone());
                        }
                        draw(p, "organic_eye_film", &m.film, |s| s.ribbon.clone());
                    }
                }
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Part {
        Depth,
        Shadow,
        Opaque,
        Detail,
        PortraitDepth,
        Portrait,
    }

    struct Screens {
        opaque: g::TextureView,
        detail: g::TextureView,
        layers: g::BindGroup,
        sky: g::RenderPipeline,
        extract: g::RenderPipeline,
        post: g::RenderPipeline,
        ui: g::RenderPipeline,
        sky_frame: g::BindGroup,
        clouds: g::BindGroup,
        empty: g::BindGroup,
        source: g::BindGroup,
        final_post: g::BindGroup,
        portrait: g::BindGroup,
        dashboard: g::BindGroup,
        bloom: g::TextureView,
        display: g::Texture,
        output: g::TextureView,
    }

    const DASHBOARD_QUADS: u32 = 512;
    const DISPLAY: Format = Format::Rgba8UnormSrgb;

    struct Layer {
        hdr: g::TextureView,
        aux: g::TextureView,
        z: g::TextureView,
        color: g::TextureView,
        thermal: g::TextureView,
    }

    impl Layer {
        fn new(d: &g::Device, size: [u32; 2], samples: u32) -> Self {
            let make = |n, f| view(&texture(d, size, n, f, 1));
            let hdr = make(samples, HDR);
            let aux = make(samples, AUX);
            let color = if samples == 1 {
                hdr.clone()
            } else {
                make(1, HDR)
            };
            let thermal = if samples == 1 {
                aux.clone()
            } else {
                make(1, AUX)
            };
            Self {
                hdr,
                aux,
                z: make(samples, DEPTH),
                color,
                thermal,
            }
        }
    }

    impl Screens {
        fn new(
            d: &g::Device,
            l: &OrganicLayouts,
            m: &Materials,
            q: &g::Queue,
            frame: &g::Buffer,
            main: &Layer,
            portrait: &Layer,
        ) -> Self {
            let make = |id| LAYOUT_DESCS.iter().find(|x| x.id == id).unwrap().build(d);
            let sky_layout = make(LayoutId::FrameSky);
            let clouds = make(LayoutId::SkyCloud);
            let post_layout = make(LayoutId::Post);
            let empty = make(LayoutId::Empty);
            let ui_layout = make(LayoutId::UiSdf);
            let build = |src: &str,
                         fs: &str,
                         layouts: &[&g::BindGroupLayout],
                         formats: &[Format],
                         samples: u32| {
                let layout = d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
                    label: Some(fs),
                    bind_group_layouts: layouts,
                    push_constant_ranges: &[],
                });
                let module = create_module(d, fs, src);
                let targets: Vec<_> = formats
                    .iter()
                    .map(|&format| ColorTargetDesc {
                        format,
                        blend: (fs == "fs").then_some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: g::ColorWrites::ALL,
                    })
                    .collect();
                build_pipeline(
                    d,
                    &PipelineDesc {
                        label: fs,
                        module: &module,
                        layout: &layout,
                        vertex_entry: if fs == "fs" { "vs" } else { "screen" },
                        fragment_entry: Some(fs),
                        vertex_layout: VertexLayout::None,
                        depth: DepthMode::Off,
                        depth_bias: Default::default(),
                        coverage: if fs == "fs" {
                            CoverageMode::Blend
                        } else {
                            CoverageMode::Opaque
                        },
                        sample_count: samples,
                        cull_mode: None,
                        color_targets: &targets,
                    },
                )
                .unwrap()
            };
            let sky_src = WORLD.replace("@fragment fn sky(", "fn sky(")
                + r#"
                @group(1) @binding(10) var opaque_layer: texture_2d<f32>;
                @group(1) @binding(11) var detail_layer: texture_2d<f32>;
                @fragment fn composite(i: Screen) -> Output {
                    let bg = sky(i);
                    let p = vec2i(i.pos.xy*f.landscape.w);
                    let body = textureLoad(opaque_layer,p,0);
                    let detail = textureLoad(detail_layer,p,0);
                    let base = body.rgb + (1.-body.a)*bg.color.rgb;
                    return Output(vec4f(detail.rgb+(1.-detail.a)*base,1.),bg.aux*(1.-body.a));
                }
            "#;
            let layer_layout = d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
                label: None,
                entries: &[10, 11].map(|binding| g::BindGroupLayoutEntry {
                    binding,
                    visibility: g::ShaderStages::FRAGMENT,
                    ty: g::BindingType::Texture {
                        sample_type: g::TextureSampleType::Float { filterable: true },
                        view_dimension: g::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }),
            });
            let sky = build(
                &sky_src,
                "composite",
                &[&sky_layout, &layer_layout, &empty, &clouds],
                &[HDR, AUX],
                1,
            );
            let opaque = view(&texture(d, SIZE, 1, HDR, 1));
            let detail = view(&texture(d, SIZE, 1, HDR, 1));
            let layers = d.create_bind_group(&g::BindGroupDescriptor {
                label: None,
                layout: &layer_layout,
                entries: &[
                    g::BindGroupEntry {
                        binding: 10,
                        resource: Resource::TextureView(&opaque),
                    },
                    g::BindGroupEntry {
                        binding: 11,
                        resource: Resource::TextureView(&detail),
                    },
                ],
            });
            let layouts = [&l.frame, &empty, &empty, &post_layout];
            let extract = build(POST, "extract", &layouts, &[HDR], 1);
            let post = build(POST, "post", &layouts, &[DISPLAY], 1);
            let ui = build(UI_SDF, "fs", &[&ui_layout], &[DISPLAY], 1);
            let bloom = view(&texture(d, [1280, 720], 1, HDR, 1));
            let display = texture(d, SIZE, 1, DISPLAY, 1);
            let output = view(&display);
            use Resource::{Sampler as S, TextureView as T};
            let sky_frame = bind(
                d,
                &sky_layout,
                &[frame.as_entire_binding(), T(&m.env_map), S(&m.sampler)],
            );
            let clouds = d.create_bind_group(&g::BindGroupDescriptor {
                label: None,
                layout: &clouds,
                entries: &[
                    g::BindGroupEntry {
                        binding: 3,
                        resource: S(&m.sampler),
                    },
                    g::BindGroupEntry {
                        binding: 5,
                        resource: T(&m.lattice),
                    },
                ],
            });
            let black = map(
                d,
                q,
                [1; 2],
                Format::Rgba8Unorm,
                g::TextureViewDimension::D2,
                &[0; 4],
            );
            let source = |layer: &Layer, glow: &g::TextureView| {
                bind(
                    d,
                    &post_layout,
                    &[
                        T(&layer.color),
                        T(&layer.thermal),
                        T(glow),
                        S(&m.sampler),
                        T(glow),
                        T(&black),
                    ],
                )
            };
            let mut quads = Vec::new();
            for i in 0..DASHBOARD_QUADS {
                let x = (i % 64) as f32 * 40.;
                let y = (i / 64) as f32 * 14.;
                let w = 10. + (i % 27) as f32;
                quads.extend([
                    [x, y, w, 10.],
                    [3., 1., 0., 0.],
                    [0.1, 0.45, 0.65, 0.9],
                    [0., 0., 2560., 1440.],
                    [f32::from_bits(4), 0., 0., 0.],
                ]);
            }
            let matrix = Mat4::IDENTITY.to_cols_array_2d();
            let canvas = [
                matrix[0],
                matrix[1],
                matrix[2],
                matrix[3],
                [2560., 1440., 1., 1.],
            ];
            let dashboard = bind(
                d,
                &ui_layout,
                &[
                    buffer(d, Usage::UNIFORM, &matrix).as_entire_binding(),
                    buffer(d, Usage::STORAGE, &quads).as_entire_binding(),
                    buffer(d, Usage::STORAGE, &canvas).as_entire_binding(),
                    buffer(d, Usage::STORAGE, &[0_u32; 4]).as_entire_binding(),
                ],
            );
            Self {
                sky,
                opaque,
                detail,
                layers,
                extract,
                post,
                ui,
                sky_frame,
                clouds,
                empty: bind(d, &empty, &[]),
                source: source(main, &black),
                final_post: source(main, &bloom),
                portrait: source(portrait, &black),
                dashboard,
                bloom,
                display,
                output,
            }
        }

        fn fullscreen(
            &self,
            p: &mut g::RenderPass<'_>,
            pipeline: &g::RenderPipeline,
            camera: &g::BindGroup,
            inputs: &g::BindGroup,
        ) {
            p.set_pipeline(pipeline);
            p.set_bind_group(0, camera, &[]);
            p.set_bind_group(
                1,
                if pipeline == &self.sky {
                    &self.layers
                } else {
                    &self.empty
                },
                &[],
            );
            p.set_bind_group(2, &self.empty, &[]);
            p.set_bind_group(3, inputs, &[]);
            p.draw(0..3, 0..1);
        }
    }

    const PASSES: usize = 14;
    const WARMUP: usize = 120;
    const MEASURED: usize = 1000;
    const CHUNK: usize = 16;
    const SLICE: [usize; PASSES] = [0, 1, 1, 1, 1, 1, 2, 3, 3, 3, 4, 4, 4, 5];
    const BUDGETS: [(&str, f64); 8] = [
        ("deform", 0.25),
        ("depth_shadow_opaque", 0.90),
        ("shells_cards_eyes", 0.65),
        ("env_post", 5.30),
        ("portrait", 0.15),
        ("dashboard", 0.35),
        ("ui_portrait", 0.50),
        ("whole_frame", 7.60),
    ];

    struct Benchmark {
        high: OrganicPipelines,
        single: OrganicPipelines,
        crowd: Crowd,
        materials: Materials,
        main: Layer,
        portrait: Layer,
        screens: Screens,
        frame_uniform: g::Buffer,
        camera: g::BindGroup,
        portrait_camera: g::BindGroup,
        shadows: Vec<(g::TextureView, g::BindGroup)>,
        tile: g::TextureView,
        tile_group: g::BindGroup,
        copy: g::RenderPipeline,
    }

    impl Benchmark {
        fn new(d: &g::Device, q: &g::Queue) -> Self {
            let l = OrganicLayouts::new(d);
            let high = OrganicPipelines::new(d, &l, 4).unwrap();
            let single = OrganicPipelines::new(d, &l, 1).unwrap();
            let crowd = Crowd::new(d, &l);
            let materials = Materials::new(d, q, &l);
            let main = Layer::new(d, SIZE, 4);
            let portrait = Layer::new(d, PORTRAIT, 1);
            let f = frame(d, SIZE, Some(0));
            let screens = Screens::new(d, &l, &materials, q, &f, &main, &portrait);
            let camera = bind(d, &l.frame, &[f.as_entire_binding()]);
            let portrait_camera =
                bind(d, &l.frame, &[frame(d, PORTRAIT, None).as_entire_binding()]);
            let shadows = (0..4)
                .map(|i| {
                    let target = if i == 3 {
                        view(&materials.spot)
                    } else {
                        materials.shadows.create_view(&g::TextureViewDescriptor {
                            base_array_layer: i as u32,
                            array_layer_count: Some(1),
                            dimension: Some(g::TextureViewDimension::D2),
                            ..Default::default()
                        })
                    };
                    let group = bind(d, &l.frame, &[frame(d, SIZE, Some(i)).as_entire_binding()]);
                    (target, group)
                })
                .collect();
            let tile = view(&texture(d, PORTRAIT, 1, DISPLAY, 1));
            let layout = screens.post.get_bind_group_layout(3);
            use Resource::{Sampler as S, TextureView as T};
            let tile_group = bind(
                d,
                &layout,
                &[
                    T(&tile),
                    T(&tile),
                    T(&tile),
                    S(&materials.sampler),
                    T(&tile),
                    T(&tile),
                ],
            );
            let empty = screens.post.get_bind_group_layout(1);
            let pl = d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[&l.frame, &empty, &empty, &layout],
                push_constant_ranges: &[],
            });
            let copy = build_pipeline(
                d,
                &PipelineDesc {
                    label: "portrait composite",
                    module: &create_module(d, "composite", POST),
                    vertex_entry: "screen",
                    fragment_entry: Some("copy_color"),
                    layout: &pl,
                    vertex_layout: VertexLayout::None,
                    depth: DepthMode::Off,
                    depth_bias: Default::default(),
                    coverage: CoverageMode::Opaque,
                    sample_count: 1,
                    cull_mode: None,
                    color_targets: &[ColorTargetDesc {
                        format: DISPLAY,
                        blend: None,
                        write_mask: g::ColorWrites::ALL,
                    }],
                },
            )
            .unwrap();
            Self {
                high,
                single,
                crowd,
                materials,
                main,
                portrait,
                screens,
                frame_uniform: f,
                camera,
                portrait_camera,
                shadows,
                tile,
                tile_group,
                copy,
            }
        }

        fn encode(
            &self,
            enc: &mut g::CommandEncoder,
            queries: &g::QuerySet,
            base: u32,
            scale: f32,
        ) {
            let c = &self.crowd;
            let m = &self.materials;
            let s = &self.screens;
            let main = &self.main;
            let portrait = &self.portrait;
            let ts = |pass: u32| {
                Some(g::RenderPassTimestampWrites {
                    query_set: queries,
                    beginning_of_pass_write_index: Some(base + 2 * pass),
                    end_of_pass_write_index: Some(base + 2 * pass + 1),
                })
            };
            let deform = g::ComputePassTimestampWrites {
                query_set: queries,
                beginning_of_pass_write_index: Some(base),
                end_of_pass_write_index: Some(base + 1),
            };
            assert_eq!(c.pipeline.encode_pass0(enc, Some(&c.jobs), Some(deform)), 3);
            for (i, (shadow, camera)) in self.shadows.iter().enumerate() {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("shadow"),
                    timestamp_writes: ts(i as u32 + 1),
                    depth_stencil_attachment: depth(shadow, true),
                    ..Default::default()
                });
                c.setup(&mut p, camera, &m.shadow_world);
                let casters = [40..55, 20..40, 0..20, 0..55];
                c.draw(&mut p, &self.high, m, Part::Shadow, casters[i].clone());
            }
            for (i, part) in [Part::Opaque, Part::Detail].into_iter().enumerate() {
                let mut aux = color(&main.aux, None, true).unwrap();
                aux.ops.store = g::StoreOp::Discard;
                let mut z = depth(&main.z, i == 0).unwrap();
                if i == 1 {
                    z.depth_ops.as_mut().unwrap().store = g::StoreOp::Discard;
                }
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some(if i == 0 {
                        "opaque"
                    } else {
                        "shells cards eyes"
                    }),
                    timestamp_writes: ts(5 + i as u32),
                    color_attachments: &[
                        color(
                            &main.hdr,
                            Some(if i == 0 { &s.opaque } else { &s.detail }),
                            true,
                        ),
                        Some(aux),
                    ],
                    depth_stencil_attachment: Some(z),
                    ..Default::default()
                });
                p.set_viewport(
                    0.,
                    0.,
                    SIZE[0] as f32 * scale,
                    SIZE[1] as f32 * scale,
                    0.,
                    1.,
                );
                c.setup(&mut p, &self.camera, &m.world);
                if i == 0 {
                    c.draw(&mut p, &self.high, m, Part::Depth, 0..55);
                }
                c.draw(&mut p, &self.high, m, part, 0..55);
            }
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("environment"),
                    timestamp_writes: ts(7),
                    color_attachments: &[
                        color(&main.color, None, true),
                        color(&main.thermal, None, true),
                    ],
                    ..Default::default()
                });
                s.fullscreen(&mut p, &s.sky, &s.sky_frame, &s.clouds);
            }
            for (i, (target, pipeline, group)) in [
                (&s.bloom, &s.extract, &s.source),
                (&s.output, &s.post, &s.final_post),
            ]
            .into_iter()
            .enumerate()
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("post"),
                    timestamp_writes: ts(8 + i as u32),
                    color_attachments: &[color(target, None, true)],
                    ..Default::default()
                });
                s.fullscreen(&mut p, pipeline, &self.camera, group);
            }
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("portrait depth"),
                    timestamp_writes: ts(10),
                    depth_stencil_attachment: depth(&portrait.z, true),
                    ..Default::default()
                });
                c.setup(&mut p, &self.portrait_camera, &m.world);
                c.draw(&mut p, &self.single, m, Part::PortraitDepth, 54..55);
            }
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("portrait"),
                    timestamp_writes: ts(11),
                    color_attachments: &[
                        color(&portrait.hdr, None, true),
                        color(&portrait.aux, None, true),
                    ],
                    depth_stencil_attachment: depth(&portrait.z, false),
                    ..Default::default()
                });
                c.setup(&mut p, &self.portrait_camera, &m.world);
                c.draw(&mut p, &self.single, m, Part::Portrait, 54..55);
            }
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("portrait tonemap"),
                    timestamp_writes: ts(12),
                    color_attachments: &[color(&self.tile, None, true)],
                    ..Default::default()
                });
                s.fullscreen(&mut p, &s.post, &self.portrait_camera, &s.portrait);
            }
            {
                let mut p = enc.begin_render_pass(&g::RenderPassDescriptor {
                    label: Some("dashboard"),
                    timestamp_writes: ts(13),
                    color_attachments: &[color(&s.output, None, false)],
                    ..Default::default()
                });
                p.set_viewport(16., 1168., 256., 256., 0., 1.);
                s.fullscreen(&mut p, &self.copy, &self.camera, &self.tile_group);
                p.set_viewport(0., 0., 2560., 1440., 0., 1.);
                p.set_pipeline(&s.ui);
                p.set_bind_group(0, &s.dashboard, &[]);
                p.draw(0..6, 0..DASHBOARD_QUADS);
            }
        }
    }

    fn output_digest(d: &g::Device, q: &g::Queue, texture: &g::Texture) -> String {
        let [width, height] = SIZE;
        let bytes = staging(d, u64::from(width * height * 4));
        let mut enc = d.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            g::TexelCopyBufferInfo {
                buffer: &bytes,
                layout: g::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        q.submit([enc.finish()]);
        let pixels = read::<u8>(d, &bytes);
        let sample = |x: u32, y: u32| {
            let offset = ((y * width + x) * 4) as usize;
            &pixels[offset..offset + 3]
        };
        for (count, y) in [(15, 1000), (20, 590), (20, 310)] {
            for i in 0..count {
                let x = width * (2 * i + 1) / (2 * count);
                let body = sample(x, y);
                let sky = sample(x + width / (2 * count) - 1, y);
                assert!(
                    body != sky && body.iter().any(|v| *v > 0),
                    "missing subject at {x},{y}"
                );
            }
        }
        let digest = pixels.iter().fold(0xcbf29ce484222325_u64, |hash, b| {
            (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        });
        format!("{digest:016x}")
    }

    fn host_load() -> (f64, usize) {
        let sysctl = |key: &str| {
            let output = std::process::Command::new("/usr/sbin/sysctl")
                .args(["-n", key])
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        (
            sysctl("vm.loadavg")
                .trim_start_matches(['{', ' '])
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap(),
            sysctl("hw.ncpu").trim().parse().unwrap(),
        )
    }

    fn quantile(mut data: Vec<f64>, pct: usize) -> f64 {
        data.sort_unstable_by(f64::total_cmp);
        data[(data.len() * pct).div_ceil(100) - 1]
    }

    /// On tile GPUs the next vertex stage can start before the preceding frame finishes.
    /// Charge render passes only for the time they add to the render timeline, carrying
    /// its high-water mark across frame boundaries within each submission. Compute uses
    /// its full raw span. Whole-frame latency includes all overlap and any idle gaps.
    fn measure(d: &g::Device, q: &g::Queue, bench: &Benchmark, drs: bool) -> serde_json::Value {
        let count = (CHUNK * PASSES * 2) as u32;
        let queries = d.create_query_set(&g::QuerySetDescriptor {
            label: Some("organic High"),
            ty: g::QueryType::Timestamp,
            count,
        });
        let size = u64::from(count) * 8;
        let resolve = d.create_buffer(&g::BufferDescriptor {
            label: None,
            size,
            usage: Usage::QUERY_RESOLVE | Usage::COPY_SRC,
            mapped_at_creation: false,
        });
        let map = staging(d, size);
        let ms = f64::from(q.get_timestamp_period()) / 1e6;
        assert!(ms > 0. && ms.is_finite());
        let mut governor = DrsGovernor::new(DrsGovernorConfig {
            target_frame_ms: 1000. / 120.,
            capture_lock: false,
            ..Default::default()
        })
        .unwrap();
        let mut min_scale = 1_f32;
        let mut active_scale = 1_f32;
        let mut samples = Vec::with_capacity(MEASURED);
        let mut raw = Vec::with_capacity(MEASURED);
        let mut overlaps = 0;
        for start in (0..WARMUP + MEASURED).step_by(CHUNK) {
            if active_scale != governor.scale() {
                active_scale = governor.scale();
                q.write_buffer(
                    &bench.frame_uniform,
                    38 * 16 + 12,
                    bytemuck::bytes_of(&active_scale),
                );
            }
            min_scale = min_scale.min(active_scale);
            let mut frames = Vec::new();
            for i in 0..CHUNK {
                let mut enc = d.create_command_encoder(&Default::default());
                bench.encode(
                    &mut enc,
                    &queries,
                    (i * 2 * PASSES) as u32,
                    governor.scale(),
                );
                frames.push(enc.finish());
            }
            let mut resolver = d.create_command_encoder(&Default::default());
            resolver.resolve_query_set(&queries, 0..count, &resolve, 0);
            resolver.copy_buffer_to_buffer(&resolve, 0, &map, 0, size);
            let rendered = q.submit(frames);
            d.poll(g::Maintain::WaitForSubmissionIndex(rendered));
            q.submit([resolver.finish()]);
            let ticks = read::<u64>(d, &map);
            let mut render_end = 0;
            for (i, frame) in ticks.chunks_exact(2 * PASSES).enumerate() {
                let mut slices = [0_f64; 8];
                let mut spans = [0_f64; PASSES];
                let mut end = 0;
                let mut begin = u64::MAX;
                for (j, pair) in frame.chunks_exact(2).enumerate() {
                    let (a, b) = (pair[0], pair[1]);
                    assert!(a > 0 && b > a, "invalid pass {j} timestamps {a} {b}");
                    begin = begin.min(a);
                    spans[j] = (b - a) as f64 * ms;
                    if start + i >= WARMUP && a < render_end {
                        overlaps += 1;
                    }
                    if j == 0 {
                        slices[0] = spans[0];
                    } else {
                        slices[SLICE[j]] += b.saturating_sub(render_end.max(a)) as f64 * ms;
                        render_end = render_end.max(b);
                    }
                    end = end.max(b);
                }
                slices[6] = slices[4] + slices[5];
                slices[7] = (end - begin) as f64 * ms;
                let sample = DrsSample::GpuTimestamp(slices[7] as f32);
                assert_eq!(sample.timer_source(), TimerSource::GpuBoundary);
                if drs {
                    governor.observe_frame(sample.ms(), false);
                }
                if start + i >= WARMUP {
                    samples.push(slices);
                    raw.push(spans);
                }
            }
        }
        assert_eq!(samples.len(), MEASURED);
        let (load_avg_1m, cpu_cores) = host_load();
        let mut report = serde_json::json!({
            "rgba8_fnv1a64": output_digest(d,q,&bench.screens.display),
            "timer_source": "gpu_pass_timestamps",
            "load_avg_1m": load_avg_1m,
            "cpu_cores": cpu_cores,
            "busy_host": load_avg_1m >= cpu_cores as f64*0.5,
            "warmup_frames": WARMUP,
            "measured_frames": MEASURED,
            "resolution": SIZE,
            "samples": 4,
            "mixed_lod": 40,
            "close": 15,
            "render_slices": "marginal_added_ms",
            "whole_frame": "first_start_to_last_end",
            "overlapped_passes": overlaps,
            "drs": drs,
            "min_scale": min_scale,
            "final_scale": active_scale,
            "raw_pass_order": ["deform","shadow0","shadow1","shadow2","spot","depth_opaque",
                "shells_cards_eyes","sky","bloom","post","portrait_depth","portrait","tonemap","dashboard"],
            "raw_pass_p95_ms": (0..PASSES).map(|j| quantile(raw.iter().map(|a|a[j]).collect(),95)).collect::<Vec<_>>(),
        });
        for (j, (name, _)) in BUDGETS.iter().enumerate() {
            for pct in [50, 95] {
                report[format!("{name}_p{pct}_ms")] =
                    quantile(samples.iter().map(|a| a[j]).collect(), pct).into();
            }
        }
        println!("{report}");
        report
    }

    #[test]
    #[ignore = "M4 Metal High frame budget"]
    fn organic_frame_budget_high() {
        let (d, q) = gpu(g::Features::TIMESTAMP_QUERY);
        let bench = Benchmark::new(&d, &q);
        let mut fixed = None;
        for drs in [false, true] {
            let report = measure(&d, &q, &bench, drs);
            if !drs {
                assert_eq!(report["min_scale"], 1.0);
                fixed = Some(report["rgba8_fnv1a64"].clone());
            } else if report["final_scale"] == 1.0 {
                assert_eq!(fixed.as_ref(), Some(&report["rgba8_fnv1a64"]));
            }
            for (name, limit) in BUDGETS {
                let p95 = report[format!("{name}_p95_ms")].as_f64().unwrap();
                assert!(p95 <= limit, "{name} p95 {p95} ms exceeds {limit} ms");
            }
        }
    }
}
