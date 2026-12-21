use ab_glyph::{Font, FontArc};
use strata_render::{f16_bits_to_f32, gpu_budget_pass, ui_scene::*, DrsSample, TimerSource};
use strata_ui::{
    scene::{UiChartSlot, UiNodeKind, UiPortraitSlot, UiSceneNode},
    UiNodeId, UiRect, UiScene,
};
use wgpu::{self as g, BufferUsages as Usage, TextureFormat as Format};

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
    if cfg!(target_os = "macos") {
        assert_eq!(adapter.get_info().backend, g::Backend::Metal)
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
fn font() -> FontArc {
    [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "C:/Windows/Fonts/arial.ttf",
    ]
    .into_iter()
    .find_map(|p| FontArc::try_from_vec(std::fs::read(p).ok()?).ok())
    .expect("test font")
}
fn target(d: &g::Device, [width, height]: [u32; 2], format: Format) -> g::Texture {
    d.create_texture(&g::TextureDescriptor {
        label: Some("dashboard"),
        size: g::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: g::TextureDimension::D2,
        format,
        usage: g::TextureUsages::RENDER_ATTACHMENT
            | g::TextureUsages::COPY_SRC
            | g::TextureUsages::TEXTURE_BINDING
            | g::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}
fn textures(d: &g::Device, q: &g::Queue, c: &UiCompiler<'_>) -> UiTextures {
    let mut lut = [[[0, 0, 255, 255]; 256]; 8];
    for (i, entry) in lut[0].iter_mut().enumerate() {
        *entry = [i as u8, 255 - i as u8, 0, 255];
    }
    let mut t = UiTextures::new(d, q, c, &lut);
    let portrait = target(d, [1024, 512], Format::Rgba8UnormSrgb);
    let mut pixels = vec![[0u8, 0, 0, 255]; 1024 * 512];
    for row in pixels.chunks_exact_mut(1024).take(256) {
        row[256..512].fill([0, 0, 255, 255]);
    }
    q.write_texture(
        portrait.as_image_copy(),
        bytemuck::cast_slice(&pixels),
        g::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4096),
            rows_per_image: None,
        },
        portrait.size(),
    );
    t.portrait = Some(portrait);
    t.heatmap = Some(heatmap_texture(d, q, [4, 1], &[-65504., 0., 1., f32::NAN]));
    t
}
fn node(id: u32, rect_px: UiRect) -> UiSceneNode {
    UiSceneNode {
        id: UiNodeId(id),
        rect_px,
        fill_rgba: [1., 0., 0., 1.],
        ..Default::default()
    }
}
fn read<T: bytemuck::Pod>(d: &g::Device, b: &g::Buffer) -> Vec<T> {
    b.slice(..).map_async(g::MapMode::Read, |r| r.unwrap());
    d.poll(g::Maintain::Wait);
    let data = bytemuck::cast_slice(&b.slice(..).get_mapped_range()).to_vec();
    b.unmap();
    data
}
fn buffer(d: &g::Device, size: u64, usage: Usage) -> g::Buffer {
    d.create_buffer(&g::BufferDescriptor {
        label: None,
        size,
        usage,
        mapped_at_creation: false,
    })
}

#[test]
fn logical_geometry_is_scaled_once_without_reordering_views() {
    let mut compiler = UiCompiler::new();
    let mut scene = UiScene {
        dpi_scale: 2.,
        ..Default::default()
    };
    for (i, kind) in [
        UiNodeKind::Panel,
        UiNodeKind::Heatmap,
        UiNodeKind::Heatmap,
        UiNodeKind::Panel,
    ]
    .into_iter()
    .enumerate()
    {
        let mut n = node(i as u32, UiRect::new(1., 2., 8., 9.));
        n.kind = kind;
        n.clip = Some(UiRect::new(1., 1., 5., 8.));
        scene.nodes.push(n);
    }
    let p = compiler.prepare(&scene, [256, 128], 2.);
    assert_eq!(size_of::<UiSdfInstance>(), 80);
    assert_eq!(size_of::<CanvasRow>(), 80);
    assert_eq!(p.instances[0].geom, [2., 4., 16., 18.]);
    assert_eq!(p.instances[0].clip, [2., 2., 12., 18.]);
    assert_eq!(p.canvases[0].size_pad, [256., 128., 1., 1.]);
    assert!(p.instances.iter().all(|s| s.tags[2] == 0));
    assert_eq!(p.runs.len(), 3);
    assert_eq!(
        p.runs[1],
        DrawRun {
            view: UiView::HeatmapR16F,
            instances: 1..3
        }
    );
}

#[test]
fn native_scene_pixels_and_attachment_hazards() {
    use UiPrimitive::*;
    let (d, q) = gpu(g::Features::empty());
    let font = font();
    let mut compiler = UiCompiler::with_font(font.clone(), 32.);
    compiler.mtsdf.bake(&font, font.glyph_id('H')).unwrap();
    assert_eq!(compiler.mtsdf.pixels().len(), 1_048_576);
    assert!(compiler
        .mtsdf
        .pixels()
        .chunks_exact(4)
        .any(|p| p[0] != p[1]));
    let mut scene = UiScene::empty();
    for (i, paint) in [
        Quad { corners: 1 },
        Line {
            width: 6.,
            round: true,
        },
        Ring { width: 6. },
        Arc {
            width: 6.,
            start: 0.,
            sweep: std::f32::consts::PI,
            round: false,
        },
        Bar { fraction: 0.5 },
        Marker,
        Heatmap {
            min: 0.,
            max: 1.,
            row: 0,
        },
        CompareBar {
            signed_fraction: -0.75,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let mut n = node(i as u32, UiRect::new(8. + 64. * i as f32, 8., 48., 48.));
        if i == 0 {
            n.border_px = 4.;
            n.border_rgba = [0., 1., 0., 1.];
            n.radius_px = 12.;
        }
        compiler.primitives.insert(n.id, paint);
        scene.nodes.push(n);
    }
    for (i, x, size) in [(10, 8., 32.), (11, 80., 128.)] {
        let mut n = node(i, UiRect::new(x, 80., 140., 164.));
        n.label = "H".into();
        compiler.primitives.insert(n.id, Text { size });
        scene.nodes.push(n);
    }
    scene.charts.push(UiChartSlot {
        rect_px: UiRect::new(240., 80., 128., 64.),
        segments: vec![[220., 96.5, 380., 96.5]],
        colors: vec![[1., 0., 0., 1.]],
        ..Default::default()
    });
    scene.portraits.push(UiPortraitSlot {
        tile: 1,
        rect_px: UiRect::new(380., 80., 120., 120.),
        corner_radius_px: 24.,
        ..Default::default()
    });
    let size = [512, 256];
    let mut plan = compiler.prepare(&scene, size, 1.);
    for kind in 0..=10 {
        assert!(plan.instances.iter().any(|s| s.tags[0] == kind))
    }
    for tier in 0..=1 {
        assert!(plan.instances.iter().any(|s| s.tags == [5, 0, 0, tier]))
    }
    let format = Format::Rgba16Float;
    let output = target(&d, size, format);
    let pipeline = UiScenePipeline::new(&d, format).unwrap();
    let mut t = textures(&d, &q, &compiler);
    let portrait = t.portrait.take();
    t.portrait = Some(output.clone());
    assert_eq!(
        pipeline.upload(&d, &mut plan, &output, &t),
        Err("cannot sample active attachment")
    );
    t.portrait = t.heatmap.clone();
    assert_eq!(
        pipeline.upload(&d, &mut plan, &output, &t),
        Err("incompatible UI sample texture")
    );
    t.portrait = portrait;
    t.reserved_bytes = 12 * 1024 * 1024;
    assert_eq!(
        pipeline.upload(&d, &mut plan, &output, &t),
        Err("UI pool exceeds 12 MiB")
    );
    t.reserved_bytes = 0;
    pipeline.upload(&d, &mut plan, &output, &t).unwrap();
    let mut e = d.create_command_encoder(&Default::default());
    plan.render(&mut e, g::LoadOp::Clear(g::Color::TRANSPARENT), None);
    let b = buffer(&d, 512 * 256 * 8, Usage::COPY_DST | Usage::MAP_READ);
    e.copy_texture_to_buffer(
        output.as_image_copy(),
        g::TexelCopyBufferInfo {
            buffer: &b,
            layout: g::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4096),
                rows_per_image: None,
            },
        },
        output.size(),
    );
    q.submit([e.finish()]);
    let pixels = read::<[u16; 4]>(&d, &b);
    assert!(pixels
        .iter()
        .flatten()
        .all(|&h| f16_bits_to_f32(h).is_finite()));
    let at = |x: usize, y: usize| pixels[y * 512 + x].map(f16_bits_to_f32);
    let red = [1., 0., 0., 1.];
    let green = [0., 1., 0., 1.];
    let clear = [0.; 4];
    for (x, y) in [
        (32, 32),
        (96, 32),
        (160, 55),
        (224, 55),
        (276, 32),
        (352, 32),
        (422, 32),
        (468, 32),
        (300, 96),
    ] {
        assert_eq!(at(x, y), red, "({x},{y})")
    }
    for (x, y) in [
        (8, 8),
        (160, 32),
        (224, 8),
        (308, 32),
        (396, 32),
        (436, 32),
        (490, 32),
        (230, 96),
        (380, 80),
    ] {
        assert_eq!(at(x, y), clear, "({x},{y})")
    }
    assert_eq!(at(10, 32), green);
    assert_eq!(at(408, 32), green);
    assert_eq!(at(440, 140), [0., 0., 1., 1.]);
    for glyph in plan.instances.iter().filter(|s| s.tags[0] == 5) {
        let [x, y, w, h] = glyph.geom.map(|v| v as usize);
        assert_eq!(at(x + w / 2, y + h / 4), clear);
        assert!((x..x + w).any(|i| at(i, y + h / 4) == red));
    }
}

fn dashboard(c: &mut UiCompiler<'_>) -> UiScene {
    use strata_ui::chart::{reduce, Reduction, SeriesView, Unit};
    let mut scene = UiScene::empty();
    let ticks: Vec<_> = (0..25000i64).collect();
    for series in 0..4 {
        let y = 64. + series as f32 * 308.;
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
        let report = reduce(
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
        assert!((200..=400).contains(&report.segments));
        let rect = UiRect::new(48., y, 660., 260.);
        let mut panel = node(series, rect);
        panel.fill_rgba = [0.02, 0.04, 0.08, 0.92];
        panel.radius_px = 12.;
        panel.border_px = 1.;
        panel.border_rgba = [0.25, 0.35, 0.55, 1.];
        scene.nodes.push(panel);
        let segments = points
            .windows(2)
            .map(|p| {
                [
                    48. + p[0][0] * 660. / 25000.,
                    y + 134. + p[0][1],
                    48. + p[1][0] * 660. / 25000.,
                    y + 134. + p[1][1],
                ]
            })
            .collect();
        scene.charts.push(UiChartSlot {
            rect_px: rect,
            segments,
            colors: vec![[0.3, 0.7, 1., 1.]],
            layer: 1,
            ..Default::default()
        });
    }
    for i in 0..32 {
        let y = 56. + i as f32 * 40.;
        let mut label = node(100 + i, UiRect::new(2020., y, 450., 26.));
        label.kind = UiNodeKind::Label;
        label.fill_rgba = [1.; 4];
        label.label = format!("Series {i:02}   {:.2} ms   Δ ± 0.02", i as f32 * 0.65);
        scene.nodes.push(label);
        let bar = node(200 + i, UiRect::new(2020., y + 23., 384., 6.));
        c.primitives.insert(
            bar.id,
            UiPrimitive::CompareBar {
                signed_fraction: (i as f32 * 0.7).sin(),
            },
        );
        scene.nodes.push(bar);
    }
    let mut heat = node(500, UiRect::new(1380., 960., 512., 320.));
    heat.kind = UiNodeKind::Heatmap;
    scene.nodes.push(heat);
    scene.portraits.push(UiPortraitSlot {
        tile: 1,
        edge_px: 256,
        rect_px: UiRect::new(1640., 64., 256., 256.),
        corner_radius_px: 24.,
        ..Default::default()
    });
    scene
}

fn host_load() -> (f64, usize) {
    let cores = std::thread::available_parallelism().unwrap().get();
    let load = if cfg!(target_os = "macos") {
        String::from_utf8(
            std::process::Command::new("/usr/sbin/sysctl")
                .args(["-n", "vm.loadavg"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
    } else {
        std::fs::read_to_string("/proc/loadavg").unwrap()
    };
    (
        load.trim_start_matches(['{', ' '])
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap(),
        cores,
    )
}

#[test]
#[ignore = "requires exclusive GPU access and pass timestamps"]
fn ui_scene_budget_1440p() {
    const WARM: usize = 120;
    const MEASURED: usize = 1000;
    const BATCH: usize = 20;
    const SIZE: [u32; 2] = [2560, 1440];
    let (d, q) = gpu(g::Features::TIMESTAMP_QUERY);
    let format = Format::Bgra8UnormSrgb;
    let output = target(&d, SIZE, format);
    let mut compiler = UiCompiler::with_font(font(), 16.);
    let scene = dashboard(&mut compiler);
    let mut plan = compiler.prepare(&scene, SIZE, 1.);
    let mut t = textures(&d, &q, &compiler);
    t.reserved_bytes = 256 * 256 * 20 + 1_600_000;
    let values: Vec<_> = (0..256 * 160)
        .map(|i| {
            if i % 131 == 0 {
                -65504.
            } else {
                (i % 256) as f32 / 255.
            }
        })
        .collect();
    t.heatmap = Some(heatmap_texture(&d, &q, [256, 160], &values));
    let pipeline = UiScenePipeline::new(&d, format).unwrap();
    pipeline.upload(&d, &mut plan, &output, &t).unwrap();
    let count = (BATCH * 2) as u32;
    let qs = d.create_query_set(&g::QuerySetDescriptor {
        label: Some("ui_scene"),
        ty: g::QueryType::Timestamp,
        count,
    });
    let bytes = u64::from(count) * 8;
    let resolve = buffer(&d, bytes, Usage::QUERY_RESOLVE | Usage::COPY_SRC);
    let staging = buffer(&d, bytes, Usage::MAP_READ | Usage::COPY_DST);
    let period_ms = f64::from(q.get_timestamp_period()) / 1e6;
    let mut samples = Vec::with_capacity(MEASURED);
    for start in (0..WARM + MEASURED).step_by(BATCH) {
        for i in 0..BATCH {
            let mut encoder = d.create_command_encoder(&Default::default());
            plan.render(
                &mut encoder,
                g::LoadOp::Load,
                Some(g::RenderPassTimestampWrites {
                    query_set: &qs,
                    beginning_of_pass_write_index: Some(2 * i as u32),
                    end_of_pass_write_index: Some(2 * i as u32 + 1),
                }),
            );
            let submitted = q.submit([encoder.finish()]);
            d.poll(g::Maintain::WaitForSubmissionIndex(submitted));
        }
        let mut resolver = d.create_command_encoder(&Default::default());
        resolver.resolve_query_set(&qs, 0..count, &resolve, 0);
        resolver.copy_buffer_to_buffer(&resolve, 0, &staging, 0, bytes);
        q.submit([resolver.finish()]);
        for (i, pair) in read::<u64>(&d, &staging).chunks_exact(2).enumerate() {
            assert!(
                pair[0] > 0 && pair[1] > pair[0],
                "invalid timestamps {pair:?}"
            );
            let ms = (pair[1] - pair[0]) as f64 * period_ms;
            assert_eq!(
                DrsSample::GpuTimestamp(ms as f32).timer_source(),
                TimerSource::GpuBoundary
            );
            if start + i >= WARM {
                samples.push(ms)
            }
        }
    }
    assert_eq!(samples.len(), MEASURED);
    samples.sort_unstable_by(f64::total_cmp);
    let p50 = samples[499];
    let p95 = samples[949];
    let (load, cores) = host_load();
    println!(
        "{}",
        serde_json::json!({
            "timer_source":"gpu_pass_timestamps","load_avg_1m":load,"cpu_cores":cores,"busy_host":load>=cores as f64*0.5,
            "resolution":SIZE,"warmup_frames":WARM,"measured_frames":MEASURED,"instances":plan.instance_count,"ui_pool_bytes":t.pool_bytes(&plan),
            "chart_segments":scene.charts.iter().map(|c|c.segments.len()).sum::<usize>(),
            "ui_scene_p50_ms":p50,"ui_scene_p95_ms":p95
        })
    );
    assert!(
        gpu_budget_pass(TimerSource::GpuBoundary, p95, 0.50),
        "{p95} ms"
    );
}
