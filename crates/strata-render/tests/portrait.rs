#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use strata_asset::abi::Vertex44B;
use strata_render::{
    gpu_budget_pass,
    organic::{
        luts::{upload_noise_256, upload_shading_luts},
        material::{OrganicMaterialBindings, OrganicModel, OrganicTextures},
        pipelines::{OrganicLayouts, OrganicPipelines},
    },
    portrait::*,
    readback::readback_rgba_async,
    ui_scene::{heatmap_texture, UiCompiler, UiScenePipeline, UiScenePlan, UiTextures, UiView},
    GroomVertex16B, OrganicDraw64, TimerSource,
};
use strata_ui::{
    scene::{UiChartSlot, UiNodeKind, UiPortraitSlot, UiSceneNode},
    UiRect, UiScene,
};
use wgpu::{
    self as g, util::DeviceExt, BindingResource as Resource, BufferUsages as Usage,
    TextureFormat as Format,
};

#[test]
fn exact_pool_limits_and_tiles() {
    assert_eq!(UI_POOL_WATERMARK_MAX_BYTES, 12_582_912);
    assert_eq!(PORTRAIT_ATLAS_BYTES, 2_097_152);
    for (edge, rtt, base, headroom) in [
        (256, 1_310_720, 10_250_752, 2_332_160),
        (384, 2_949_120, 11_889_152, 693_760),
    ] {
        assert_eq!(portrait_bytes(edge), rtt);
        assert_eq!(UI_FIXED_BYTES + rtt, base);
        assert!(can_allocate_portrait_edge(edge, headroom));
        assert!(!can_allocate_portrait_edge(edge, headroom + 1));
        assert!(!can_allocate_portrait_edge(edge, u64::MAX));
    }
    for edge in [0, 128, 255, 257, 320, 512, u16::MAX] {
        assert!(!can_allocate_portrait_edge(edge, 0));
    }
    assert_eq!(tile_uv_rect(0).unwrap(), [0., 0., 0.25, 0.5]);
    assert_eq!(tile_uv_rect(1).unwrap(), [0.25, 0., 0.5, 0.5]);
    assert_eq!(tile_uv_rect(7).unwrap(), [0.75, 0.5, 1., 1.]);
    assert!(tile_uv_rect(8).is_err());
    assert!(tile_uv_rect(255).is_err());
}

fn gpu(features: g::Features) -> (g::Device, g::Queue) {
    let instance = g::Instance::new(&g::InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            g::Backends::METAL
        } else {
            g::Backends::PRIMARY
        },
        ..Default::default()
    });
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    if features.contains(g::Features::TIMESTAMP_QUERY) {
        let info = adapter.get_info();
        assert_eq!(info.backend, g::Backend::Metal);
        assert!(info.name.contains("Apple M4"), "{info:?}");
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

fn buffer<T: bytemuck::Pod>(d: &g::Device, usage: Usage, items: &[T]) -> g::Buffer {
    d.create_buffer_init(&g::util::BufferInitDescriptor {
        label: None,
        usage,
        contents: bytemuck::cast_slice(items),
    })
}

fn bind(d: &g::Device, layout: &g::BindGroupLayout, items: &[Resource<'_>]) -> g::BindGroup {
    let entries: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(i, resource)| g::BindGroupEntry {
            binding: i as u32,
            resource: resource.clone(),
        })
        .collect();
    d.create_bind_group(&g::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

fn texture(
    [width, height]: [u32; 2],
    format: Format,
    usage: g::TextureUsages,
) -> g::TextureDescriptor<'static> {
    g::TextureDescriptor {
        label: None,
        size: g::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        dimension: g::TextureDimension::D2,
        format,
        mip_level_count: 1,
        sample_count: 1,
        usage,
        view_formats: &[],
    }
}

/// An indexed curved card with a solid center, translucent fringe and cutout corners.
struct Subject {
    pipelines: OrganicPipelines,
    frames: [g::BindGroup; 2],
    world: g::BindGroup,
    scene: g::BindGroup,
    material: g::BindGroup,
    vertices: g::Buffer,
    groom: g::Buffer,
    indices: g::Buffer,
}

impl Subject {
    fn new(d: &g::Device, q: &g::Queue, edge: u16) -> Self {
        use g::TextureViewDimension::{Cube, D2, D3};
        use Resource::{Sampler as S, TextureView as T};
        let l = OrganicLayouts::new(d);
        let pipelines = OrganicPipelines::new(d, &l, 1).unwrap();
        let sampler = d.create_sampler(&g::SamplerDescriptor {
            min_filter: g::FilterMode::Linear,
            mag_filter: g::FilterMode::Linear,
            ..Default::default()
        });
        let comparison = d.create_sampler(&g::SamplerDescriptor {
            compare: Some(g::CompareFunction::LessEqual),
            ..Default::default()
        });
        let sampled = |dim, size, format, data: &[u8]| {
            let mut desc = texture(size, format, g::TextureUsages::TEXTURE_BINDING);
            if dim == D3 {
                desc.dimension = g::TextureDimension::D3;
            }
            if dim == Cube {
                desc.size.depth_or_array_layers = 6;
            }
            d.create_texture_with_data(q, &desc, g::util::TextureDataOrder::LayerMajor, data)
                .create_view(&g::TextureViewDescriptor {
                    dimension: Some(dim),
                    ..Default::default()
                })
        };
        let mut pixels = Vec::new();
        for y in 0..64 {
            for x in 0..64 {
                let r = (x as f32 - 31.5).hypot(y as f32 - 31.5);
                let alpha = if r < 23. {
                    255
                } else if r < 29. {
                    96
                } else {
                    0
                };
                pixels.extend([165, 150, 138, alpha]);
            }
        }
        let albedo = sampled(D2, [64; 2], Format::Rgba8UnormSrgb, &pixels);
        let neutral = sampled(D2, [1; 2], Format::Rgba8Unorm, &[128, 128, 128, 255]);
        let detail = sampled(
            g::TextureViewDimension::D2Array,
            [1; 2],
            Format::Rgba8Unorm,
            &[128, 128, 128, 255],
        );
        let empty_marks = buffer(d, Usage::STORAGE, &[0u32; 16]);
        let env = sampled(Cube, [1; 2], Format::Rgba8Unorm, &[210; 24]);
        let lattice = sampled(D3, [1; 2], Format::Rgba8Unorm, &[128; 4]);
        let material = OrganicMaterialBindings::new(
            d,
            &l,
            OrganicModel::Card.material(),
            &OrganicTextures {
                albedo_alpha: &albedo,
                normal_map: &neutral,
                orm_thick: &neutral,
                aux_a: &neutral,
                aux_b: &upload_noise_256(d, q),
                surf_sampler: &sampler,
                env: &env,
                shading_luts: &upload_shading_luts(d, q),
                sh: &buffer(d, Usage::UNIFORM, &[[0.3_f32; 4]; 9]),
            },
        )
        .unwrap()
        .material_organic;
        let shadow = |layers| {
            let mut desc = texture(
                [1; 2],
                Format::Depth32Float,
                g::TextureUsages::TEXTURE_BINDING,
            );
            desc.size.depth_or_array_layers = layers;
            d.create_texture(&desc).create_view(&Default::default())
        };
        let world = bind(
            d,
            &l.world,
            &[
                T(&shadow(3)),
                S(&comparison),
                T(&neutral),
                S(&sampler),
                T(&neutral),
                T(&lattice),
                T(&detail),
                T(&neutral),
                T(&neutral),
                T(&shadow(1)),
                empty_marks.as_entire_binding(),
                empty_marks.as_entire_binding(),
            ],
        );
        let frames = [[4., 0.3, 0.1, 0.], [0.1, 0.3, 4., 0.]].map(|light| {
            let mut frame = [[0_f32; 4]; 72];
            frame[..4].copy_from_slice(&glam::Mat4::IDENTITY.to_cols_array_2d());
            frame[20..24].copy_from_slice(
                &glam::Mat4::from_translation(glam::Vec3::NEG_Z * 3.).to_cols_array_2d(),
            );
            frame[25] = [0., 0., 3., 0.];
            frame[26] = [0.6, 0., 0.8, 0.];
            frame[27] = light;
            frame[31] = [edge as f32, edge as f32, 0.01, 100.];
            frame[38][2] = 1.;
            bind(
                d,
                &l.frame,
                &[buffer(d, Usage::UNIFORM, &frame).as_entire_binding()],
            )
        });
        let pose = [
            [1_f32, 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0.; 4],
            [0.; 4],
        ];
        let row = OrganicDraw64 {
            indices: [0; 4],
            state: [0.; 4],
            wrinkles: [0.; 4],
            coat: [0., 1., 1., 0.],
        };
        let blank = buffer(d, Usage::STORAGE, &[0_u32; 32]);
        let scene = bind(
            d,
            &l.scene,
            &[
                buffer(d, Usage::STORAGE, &pose).as_entire_binding(),
                blank.as_entire_binding(),
                blank.as_entire_binding(),
                blank.as_entire_binding(),
                buffer(d, Usage::STORAGE, &[row]).as_entire_binding(),
            ],
        );
        let mut vertices = Vec::new();
        let mut groom = Vec::new();
        let mut indices = Vec::new();
        for j in 0..=32 {
            for i in 0..=32 {
                let uv = [i as f32 / 32., j as f32 / 32.];
                let [x, y] = uv.map(|t| t * 2. - 1.);
                vertices.push(Vertex44B {
                    position: [x, y, 0.5 - 0.1 * (x * x + y * y)],
                    normal: glam::Vec3::new(0.2 * x, 0.2 * y, 1.).normalize().to_array(),
                    tangent: [32767, 0, 0, 32767],
                    uv,
                    surface: [255; 4],
                });
                groom.push(GroomVertex16B {
                    root_uv: uv,
                    comb_dir: [24000, 18000],
                    meta: [128, 128, 128, 0],
                });
                if i < 32 && j < 32 {
                    let k: u32 = j * 33 + i;
                    indices.extend([k, k + 1, k + 33, k + 33, k + 1, k + 34]);
                }
            }
        }
        Self {
            pipelines,
            frames,
            world,
            scene,
            material,
            vertices: buffer(d, Usage::VERTEX, &vertices),
            groom: buffer(d, Usage::VERTEX, &groom),
            indices: buffer(d, Usage::INDEX, &indices),
        }
    }

    fn render(
        &self,
        target: &PortraitTarget,
        encoder: &mut g::CommandEncoder,
        tile: u8,
        writes: [Option<g::RenderPassTimestampWrites<'_>>; 3],
    ) -> Result<(), String> {
        let draw = PortraitDraw {
            surface: PortraitSurface::Card(self.groom.slice(..)),
            material: &self.material,
            vertices: self.vertices.slice(..),
            indices: self.indices.slice(..),
            index_count: (self.indices.size() / 4) as u32,
            row: 0,
        };
        target.render_and_resolve_tile(
            encoder,
            tile,
            &PortraitScene {
                pipelines: &self.pipelines,
                frame: &self.frames[usize::from(tile % 2)],
                scene: &self.scene,
                world: &self.world,
                draws: &[draw],
            },
            writes,
        )
    }
}

fn tiles(edge: u16) -> UiScene {
    let mut scene = UiScene::empty();
    for tile in 0..8 {
        scene.portraits.push(UiPortraitSlot {
            tile,
            edge_px: edge,
            rect_px: UiRect::new(
                f32::from(tile % 4) * 256.,
                f32::from(tile / 4) * 256.,
                256.,
                256.,
            ),
            ..Default::default()
        });
    }
    scene
}

fn ui(
    d: &g::Device,
    q: &g::Queue,
    edge: u16,
    size: [u32; 2],
    scene: &UiScene,
    compiler: &mut UiCompiler<'_>,
    staging: u64,
) -> (PortraitTarget, UiScenePlan, g::Texture) {
    let mut plan = compiler.prepare(scene, size, 1.);
    let mut textures = UiTextures::new(d, q, compiler, &[[[170, 180, 230, 255]; 256]; 8]);
    if plan.runs.iter().any(|r| r.view == UiView::HeatmapR16F) {
        textures.heatmap = Some(heatmap_texture(d, q, [64; 2], &[0.5; 4096]));
    }
    let extra = (plan.instances.len() + plan.canvases.len()) as u64 * 80
        + 64
        + 8192
        + 2
        + if textures.heatmap.is_some() { 8192 } else { 0 };
    if edge == 384 {
        assert!(
            PortraitTarget::for_ui(d, edge, &mut textures, compiler, &plan, 693_761 - extra)
                .is_err()
        );
        assert!(textures.portrait.is_none());
        assert_eq!(textures.reserved_bytes, 0);
    }
    let target = PortraitTarget::for_ui(d, edge, &mut textures, compiler, &plan, staging).unwrap();
    assert_eq!(
        target.atlas.tracked_bytes,
        UI_FIXED_BYTES + portrait_bytes(edge) + extra + staging
    );
    assert_eq!(textures.pool_bytes(&plan), target.atlas.tracked_bytes);
    let atlas = target.tile_atlas();
    assert_eq!([atlas.width(), atlas.height()], [1024, 512]);
    assert_eq!(atlas.sample_count(), 1);
    assert_eq!(atlas.format(), Format::Rgba8UnormSrgb);
    assert_eq!(
        atlas.usage(),
        g::TextureUsages::TEXTURE_BINDING | g::TextureUsages::COPY_DST
    );
    assert_eq!(textures.portrait.as_ref(), Some(atlas));
    let output = d.create_texture(&texture(
        size,
        Format::Bgra8UnormSrgb,
        g::TextureUsages::RENDER_ATTACHMENT | g::TextureUsages::COPY_SRC,
    ));
    let pipeline = UiScenePipeline::new(d, output.format()).unwrap();
    pipeline.upload(d, &mut plan, &output, &textures).unwrap();
    (target, plan, output)
}

#[test]
fn real_tiles_sampled_by_pass_seven() {
    let (d, q) = gpu(g::Features::empty());
    d.push_error_scope(g::ErrorFilter::Validation);
    assert!(PortraitTarget::new(&d, 320, 0).is_err());
    for edge in [256, 384] {
        let subject = Subject::new(&d, &q, edge);
        let (target, plan, output) = ui(
            &d,
            &q,
            edge,
            [1024, 512],
            &tiles(edge),
            &mut UiCompiler::new(),
            0,
        );
        for tile in [0, 1, 7] {
            let mut encoder = d.create_command_encoder(&Default::default());
            assert!(subject
                .render(&target, &mut encoder, 8, [None, None, None])
                .is_err());
            subject
                .render(&target, &mut encoder, tile, [None, None, None])
                .unwrap();
            plan.render(&mut encoder, g::LoadOp::Clear(g::Color::TRANSPARENT), None);
            q.submit([encoder.finish()]);
        }
        let future = readback_rgba_async(&d, &q, &output, 1024, 512);
        d.poll(g::Maintain::Wait);
        let pixels = pollster::block_on(future).unwrap();
        let at = |x: usize, y: usize| {
            let offset = (y * 1024 + x) * 4;
            &pixels[offset..offset + 4]
        };
        let red = at(128, 128);
        let blue = at(384, 128);
        assert!(red[0] > red[2] && red[3] == 255, "{red:?}");
        assert!(blue[2] > blue[0] && blue[3] == 255, "{blue:?}");
        assert_eq!(at(896, 384), blue);
        assert!((94..=98).contains(&at(232, 128)[3]));
        assert_eq!(at(6, 6), [0; 4]);
        assert_eq!(at(640, 128), [0; 4]);
    }
    if let Some(error) = pollster::block_on(d.pop_error_scope()) {
        panic!("{error}");
    }
}

fn dashboard() -> UiScene {
    use strata_ui::chart::{reduce, Reduction, SeriesView, Unit};
    let mut scene = UiScene::empty();
    let ticks: Vec<i64> = (0..25_000).collect();
    for series in 0..4 {
        let values: Vec<_> = ticks
            .iter()
            .map(|&tick| {
                let t = tick as f32;
                (t * 0.002 + series as f32).sin() * 65.
                    + (t * 0.043).cos() * 14.
                    + (t * 0.38).sin() * 4.
            })
            .collect();
        let mut points = Vec::new();
        reduce(
            &SeriesView {
                ticks: &ticks,
                values: &values,
                valid: None,
                origin: 0,
                unit: Unit::Scalar,
            },
            [0, 25000],
            100,
            Reduction::ExtremaRuns,
            &mut points,
        );
        let y = 64. + series as f32 * 308.;
        let rect_px = UiRect::new(48., y, 660., 260.);
        scene.nodes.push(UiSceneNode {
            rect_px,
            fill_rgba: [0.02, 0.04, 0.08, 0.92],
            radius_px: 12.,
            border_px: 1.,
            border_rgba: [0.25, 0.35, 0.55, 1.],
            ..Default::default()
        });
        scene.charts.push(UiChartSlot {
            rect_px,
            layer: 1,
            segments: points
                .windows(2)
                .map(|pair| {
                    [
                        48. + pair[0][0] * 660. / 25000.,
                        y + 134. + pair[0][1],
                        48. + pair[1][0] * 660. / 25000.,
                        y + 134. + pair[1][1],
                    ]
                })
                .collect(),
            colors: vec![[0.3, 0.7, 1., 1.]],
            ..Default::default()
        });
    }
    for i in 0..32 {
        let y = 56. + i as f32 * 40.;
        scene.nodes.push(UiSceneNode {
            kind: UiNodeKind::Label,
            label: format!("Series {i:02}   {:.2} ms   Δ ± 0.02", i as f32 * 0.65),
            rect_px: UiRect::new(2020., y, 450., 26.),
            fill_rgba: [1.; 4],
            ..Default::default()
        });
        scene.nodes.push(UiSceneNode {
            rect_px: UiRect::new(2020., y + 23., 384., 6.),
            fill_rgba: [0.25, 0.35, 0.55, 1.],
            ..Default::default()
        });
    }
    scene.nodes.push(UiSceneNode {
        kind: UiNodeKind::Heatmap,
        rect_px: UiRect::new(1380., 960., 512., 320.),
        fill_rgba: [1.; 4],
        ..Default::default()
    });
    scene.portraits.push(UiPortraitSlot {
        tile: 1,
        edge_px: 256,
        rect_px: UiRect::new(1640., 64., 256., 256.),
        corner_radius_px: 24.,
        ..Default::default()
    });
    scene
}

/// Drain each frame before encoding the next. Batch only the readbacks.
/// The pass union charges concurrent Metal stages once. The separate elapsed
/// span also includes the atlas blit and all gaps between render passes.
#[test]
#[ignore = "requires exclusive M4 Metal access and pass-boundary timestamps"]
fn portrait_budget_high() {
    const WARM: usize = 120;
    const MEASURED: usize = 1000;
    const SIZE: [u32; 2] = [2560, 1440];
    const BATCH: usize = 40;
    const COUNT: usize = BATCH * 8;
    const BYTES: u64 = COUNT as u64 * 8;
    let (d, q) = gpu(g::Features::TIMESTAMP_QUERY);
    let subject = Subject::new(&d, &q, 256);
    let font = ab_glyph::FontArc::try_from_vec(
        std::fs::read("/System/Library/Fonts/Supplemental/Arial.ttf").unwrap(),
    )
    .unwrap();
    let mut compiler = UiCompiler::with_font(font, 16.);
    let scene = dashboard();
    let (target, plan, _output) = ui(&d, &q, 256, SIZE, &scene, &mut compiler, 2 * BYTES);
    assert!(plan.instance_count > 1000);
    assert!(plan.runs.iter().any(|r| r.view == UiView::PortraitAtlas));
    let queries = d.create_query_set(&g::QuerySetDescriptor {
        label: Some("portrait and UI"),
        ty: g::QueryType::Timestamp,
        count: COUNT as u32,
    });
    let writes = |index| {
        Some(g::RenderPassTimestampWrites {
            query_set: &queries,
            beginning_of_pass_write_index: Some(index),
            end_of_pass_write_index: Some(index + 1),
        })
    };
    let resolve = buffer(&d, Usage::QUERY_RESOLVE | Usage::COPY_SRC, &[0_u64; COUNT]);
    let staging = buffer(&d, Usage::MAP_READ | Usage::COPY_DST, &[0_u64; COUNT]);
    let period_ns = f64::from(q.get_timestamp_period());
    let mut timings = strata_render::GpuTimestampRing::new();
    let mut spikes = strata_render::FrameSpikeRing::new(32);
    let mut portraits = Vec::with_capacity(MEASURED);
    let mut combined = Vec::with_capacity(MEASURED);
    let mut spans = Vec::with_capacity(MEASURED);
    for first in (0..WARM + MEASURED).step_by(BATCH) {
        for i in 0..BATCH as u32 {
            let mut encoder = d.create_command_encoder(&Default::default());
            let base = 8 * i;
            subject
                .render(
                    &target,
                    &mut encoder,
                    1,
                    [writes(base), writes(base + 2), writes(base + 4)],
                )
                .unwrap();
            plan.render(&mut encoder, g::LoadOp::Load, writes(base + 6));
            q.submit([encoder.finish()]);
            while !d.poll(g::Maintain::Poll).is_queue_empty() {
                std::hint::spin_loop();
            }
        }
        let mut resolver = d.create_command_encoder(&Default::default());
        resolver.resolve_query_set(&queries, 0..COUNT as u32, &resolve, 0);
        resolver.copy_buffer_to_buffer(&resolve, 0, &staging, 0, BYTES);

        q.submit([resolver.finish()]);
        let slice = staging.slice(..);
        slice.map_async(g::MapMode::Read, |r| r.unwrap());
        d.poll(g::Maintain::Wait);
        let data = slice.get_mapped_range();

        for (i, passes) in bytemuck::cast_slice::<_, [[u64; 2]; 4]>(&data)
            .iter()
            .enumerate()
        {
            let mut intervals = [
                ("depth", 0, 0),
                ("core/fringe", 0, 0),
                ("tonemap", 0, 0),
                ("UI", 0, 0),
            ];
            for ((_, begin, finish), &[start, end]) in intervals.iter_mut().zip(passes) {
                assert!(start > 0 && end > start, "invalid GPU pass {start}..{end}");
                *begin = (start as f64 * period_ns).round() as u64;
                *finish = (end as f64 * period_ns).round() as u64;
            }
            timings
                .record_slot(
                    0,
                    &intervals,
                    TimerSource::GpuBoundary,
                    0.50,
                    (first + i) as u64,
                    &mut spikes,
                )
                .unwrap();
            if first + i >= WARM {
                portraits.push(
                    timings.last_passes[..3]
                        .iter()
                        .map(|pass| pass.marginal_added_ms)
                        .sum(),
                );
                combined.push(timings.last_union_ms);
                spans.push((intervals[3].2 - intervals[0].1) as f64 / 1e6);
            }
        }
        drop(data);
        staging.unmap();
    }
    let percentiles = |mut samples: Vec<f64>| {
        assert_eq!(samples.len(), MEASURED);
        samples.sort_unstable_by(f64::total_cmp);
        [samples[499], samples[949]]
    };
    let [p50, p95] = percentiles(portraits);
    let [both50, both95] = percentiles(combined);
    let [span50, span95] = percentiles(spans);
    let cpu_cores = std::thread::available_parallelism().unwrap().get();
    let load = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .unwrap();
    let load_avg_1m: f64 = std::str::from_utf8(&load.stdout)
        .unwrap()
        .trim_start_matches('{')
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    println!(
        "{}",
        serde_json::json!({
            "timer_source":"gpu_pass_timestamps","load_avg_1m":load_avg_1m,"cpu_cores":cpu_cores,
            "busy_host":load_avg_1m>=cpu_cores as f64*0.5,"watermark_bytes":target.atlas.tracked_bytes,
            "duration":"gpu_pass_union","depth_to_ui_span_p50_ms":span50,"depth_to_ui_span_p95_ms":span95,
            "resolution":SIZE,"warmup_frames":WARM,"measured_frames":MEASURED,"instances":plan.instance_count,
            "portrait_p50_ms":p50,"portrait_p95_ms":p95,"ui_plus_portrait_p50_ms":both50,"ui_plus_portrait_p95_ms":both95
        })
    );
    assert!(
        gpu_budget_pass(TimerSource::GpuBoundary, p95, 0.15),
        "{p95} ms"
    );
    assert!(
        gpu_budget_pass(TimerSource::GpuBoundary, both95, 0.50),
        "{both95} ms"
    );
}
