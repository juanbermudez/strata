#![cfg(feature = "native")]

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Wake, Waker};

use strata_render::{
    lifecycle::RendererLifecycle,
    quality::{
        negotiate_required_features, resolve_sample_count, select_srgb_surface_format,
        QualityPreset, RendererOptions,
    },
    readback::readback_rgba_async,
    shading::{AUX, DEPTH, HDR},
    texture::{select_variant_from_device_features, TextureVariant},
    FramePacket, GpuRecoveryState, RenderScaleConfig, UiComposition, WgpuRenderer,
};
use wgpu::{self as gpu, Features, TextureFormat as Format, TextureFormatFeatureFlags as Flags};

fn adapter() -> gpu::Adapter {
    let adapter =
        pollster::block_on(gpu::Instance::default().request_adapter(&Default::default())).unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(adapter.get_info().backend, gpu::Backend::Metal);
    adapter
}

#[test]
fn msaa_x4_on_three_formats_and_resolve_on_two() {
    let adapter = adapter();
    assert_eq!(
        [HDR, AUX, DEPTH],
        [Format::Rgba16Float, Format::Rg16Float, Format::Depth32Float]
    );
    let flags = |format| adapter.get_texture_format_features(format).flags;
    let x4 = [HDR, AUX, DEPTH]
        .into_iter()
        .all(|f| flags(f).contains(Flags::MULTISAMPLE_X4));
    let resolve = [HDR, AUX]
        .into_iter()
        .all(|f| flags(f).contains(Flags::MULTISAMPLE_RESOLVE));
    assert_eq!(
        resolve_sample_count(&adapter, 4),
        if x4 && resolve { 4 } else { 1 }
    );
    assert_eq!(resolve_sample_count(&adapter, 1), 1);
    for (preset, width, height, samples, reflections, temporal_aa) in [
        (QualityPreset::High, 2560, 1440, 4, true, false),
        (QualityPreset::Smooth, 1600, 900, 1, false, true),
    ] {
        assert_eq!(
            preset.scale_config(),
            RenderScaleConfig {
                max_internal_width: width,
                max_internal_height: height,
                scale_factor: 1.,
                msaa_samples: samples,
                planar_reflections: reflections,
                temporal_aa,
            }
        );
    }
}

#[test]
fn features_negotiated_from_device_features() {
    let bc = Features::TEXTURE_COMPRESSION_BC;
    let astc = Features::TEXTURE_COMPRESSION_ASTC;
    let base = Features::TIMESTAMP_QUERY | Features::RG11B10UFLOAT_RENDERABLE;
    let options = RendererOptions::default();
    for (available, selected) in [
        (bc | astc, bc),
        (astc, astc),
        (Features::empty(), Features::empty()),
    ] {
        assert_eq!(
            negotiate_required_features(base | available | Features::PUSH_CONSTANTS, options),
            base | selected
        );
    }
    let renderer = pollster::block_on(WgpuRenderer::new_with_options(options)).unwrap();
    let enabled = renderer.device_features();
    assert_eq!(
        enabled,
        negotiate_required_features(adapter().features(), options)
    );
    assert_eq!(
        renderer.texture_variant(),
        select_variant_from_device_features(enabled)
    );
}

#[test]
fn empty_features_route_requests_nothing() {
    let options = RendererOptions {
        force_empty_features: true,
        ..Default::default()
    };
    assert_eq!(
        negotiate_required_features(Features::all(), options),
        Features::empty()
    );
    let mut renderer = pollster::block_on(WgpuRenderer::new_with_options(options)).unwrap();
    assert_eq!(renderer.device_features(), Features::empty());
    assert_eq!(renderer.texture_variant(), TextureVariant::Raw256);
    let camera = strata_render::CameraDesc::perspective(
        glam::Vec3::Z * 2.,
        glam::Vec3::ZERO,
        0.9,
        1.,
        0.05,
        20.,
    );
    let frame = FramePacket::scene(camera);
    renderer
        .validated(|r| r.render_offscreen_rgba(&frame, 65, 65))
        .unwrap();
    let peak = renderer.telemetry().peak_tracked_bytes;
    assert!(peak > 13_631_488);
    renderer.render_offscreen_rgba(&frame, 31, 31).unwrap();
    assert!(renderer.telemetry().peak_tracked_bytes > peak);
}

#[test]
fn stale_generation_completion_dropped() {
    let mut state = RendererLifecycle::Cold;
    assert!(!state.surface_created(1));
    let first = state.begin_surface().unwrap();
    assert!(!state.adapter_ready(first));
    assert!(state.surface_created(first));
    let next = state.begin_surface().unwrap();
    assert!(!state.accept_completion(first));
    assert!(!state.surface_created(first));
    assert!(state.surface_created(next));
    assert!(!state.adapter_ready(first));
    assert!(state.adapter_ready(next));
    assert!(!state.adapter_ready(next));
    assert!(matches!(state, RendererLifecycle::RequestingDevice { gen } if gen == next));
    assert!(!state.device_ready(first));
    assert!(state.device_ready(next));
    assert!(matches!(state, RendererLifecycle::Warming { gen, .. } if gen == next));
}

#[test]
fn recovery_budget_two_attempts() {
    let renderer = pollster::block_on(WgpuRenderer::new_with_options(RendererOptions {
        force_empty_features: true,
        ..Default::default()
    }))
    .unwrap();
    let first = renderer.device_generation();
    renderer.notify_device_lost(first + 1);
    assert_eq!(renderer.recovery_state(), GpuRecoveryState::Ready);
    let retained = renderer.create_frame_target(128, 128).unwrap();
    let previous_peak = renderer.telemetry().peak_tracked_bytes;
    let mut state = RendererLifecycle::Ready {
        gen: first,
        renderer: Box::new(renderer),
    };
    state.suspend();
    assert!(!state.is_ready());
    if let RendererLifecycle::Suspended { renderer, .. } = &state {
        assert_eq!(
            renderer
                .submit_frame(&FramePacket::default(), &retained)
                .err()
                .as_deref(),
            Some("renderer suspended")
        );
    }
    state.resume();
    assert!(state.is_ready());
    for attempt in 1..=2 {
        let current = state.generation().unwrap();
        if attempt == 1 {
            state.suspend();
            state.on_loss(current);
            state.resume();
        } else {
            state.on_loss(current);
        }
        assert!(!state.accept_completion(current));
        assert!(
            matches!(state, RendererLifecycle::Recovering {gen, attempt:a, ..} if gen == current+1 && a == attempt)
        );
        pollster::block_on(state.recover_async()).unwrap();
        state.on_loss(current);
        let RendererLifecycle::Ready { renderer, gen } = &state else {
            panic!("expected restored renderer")
        };
        assert_eq!(renderer.device_generation(), *gen);
        assert_eq!(renderer.device_features(), Features::empty());
        assert_eq!(renderer.texture_variant(), TextureVariant::Raw256);
        renderer.notify_device_lost(current);
        assert_eq!(renderer.recovery_state(), GpuRecoveryState::Ready);
        assert!(renderer.telemetry().peak_tracked_bytes > previous_peak);
    }
    drop(retained);
    state.on_loss(state.generation().unwrap());
    assert!(matches!(state, RendererLifecycle::Failed { .. }));
}

#[test]
fn staging_watermark_counts_padded_rows_until_completion() {
    let renderer = WgpuRenderer::open().unwrap();
    let frame = FramePacket::triangles(&[[-1., -1., 0.], [1., -1., 0.], [0., 1., 0.]], [0.; 4]);
    let baseline = renderer.telemetry().peak_tracked_bytes;
    let capture = || {
        renderer
            .render_offscreen_rgba_async(&frame, &UiComposition::default(), 65, 3)
            .unwrap()
    };
    let first = capture();
    let second = capture();
    let peak = renderer.telemetry().peak_tracked_bytes;
    assert_eq!(peak, baseline + 65 * 3 * 4 + 2 * 512 * 3);
    let pixels = renderer.render_offscreen_rgba(&frame, 65, 3).unwrap();
    assert_eq!(pollster::block_on(first).unwrap(), pixels);
    assert_eq!(pollster::block_on(second).unwrap(), pixels);
    assert_eq!(renderer.telemetry().peak_tracked_bytes, peak + 512 * 3);
}

#[derive(Default)]
struct WakeFlag(AtomicBool);

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}

fn encode_srgb(linear: f32) -> u8 {
    let srgb = if linear <= 0.0031308 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1. / 2.4) - 0.055
    };
    (255. * srgb).round() as u8
}

#[test]
fn srgb_view_format_gray_ramp_single_encode() {
    assert_eq!(select_srgb_surface_format(&[]), None);
    let srgb = Format::Bgra8UnormSrgb;
    assert_eq!(
        select_srgb_surface_format(&[Format::Rgba8Unorm, srgb, Format::Rgba8UnormSrgb]),
        Some((srgb, vec![], srgb))
    );
    let (device, queue) =
        pollster::block_on(adapter().request_device(&Default::default(), None)).unwrap();
    let shader = device.create_shader_module(gpu::ShaderModuleDescriptor {
        label: Some("gray ramp and premultiplied edge"),
        source: gpu::ShaderSource::Wgsl(
            r#"
            @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
                let p = array(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
                return vec4f(p[i], 0., 1.);
            }
            @fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
                let gray = floor(p.x) / 256.;
                let coverage = select(1., 0.5, p.y > 1.);
                return vec4f(vec3f(gray * coverage), coverage);
            }
        "#
            .into(),
        ),
    });
    for base in [Format::Bgra8Unorm, Format::Rgba8Unorm] {
        let (format, views, target) = select_srgb_surface_format(&[base]).unwrap();
        assert_eq!(format, base);
        assert_eq!(views, [base.add_srgb_suffix()]);
        assert_eq!(target, views[0]);
        let texture = device.create_texture(&gpu::TextureDescriptor {
            label: None,
            size: gpu::Extent3d {
                width: 257,
                height: 2,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: gpu::TextureDimension::D2,
            format,
            view_formats: &views,
            usage: gpu::TextureUsages::RENDER_ATTACHMENT | gpu::TextureUsages::COPY_SRC,
        });
        let view = texture.create_view(&gpu::TextureViewDescriptor {
            format: Some(target),
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&gpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: gpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(gpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(gpu::ColorTargetState {
                    format: target,
                    blend: Some(gpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: gpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
                color_attachments: &[Some(gpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: gpu::Operations {
                        load: gpu::LoadOp::Clear(gpu::Color::TRANSPARENT),
                        store: gpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        let mut readback = readback_rgba_async(&device, &queue, &texture, 257, 2);
        let flag = Arc::new(WakeFlag::default());
        let waker = Waker::from(Arc::clone(&flag));
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut readback).poll(&mut cx).is_pending());
        device.poll(gpu::Maintain::Wait);
        assert!(flag.0.load(Ordering::Acquire));
        let bytes = pollster::block_on(readback).unwrap();
        assert_eq!(bytes.len(), 257 * 2 * 4);
        for (i, pixel) in bytes.chunks_exact(4).enumerate() {
            let coverage = if i < 257 { 1. } else { 0.5 };
            let linear = (i % 257) as f32 / 256. * coverage;
            let expected = encode_srgb(linear);
            assert!(
                pixel[..3].iter().all(|c| c.abs_diff(expected) <= 1),
                "{base:?} pixel {i} {pixel:?} expected {expected}"
            );
            assert!(pixel[3].abs_diff((coverage * 255.).round() as u8) <= 1);
        }
    }
}

#[test]
fn no_on_submitted_work_done_on_wasm() {
    fn check(dir: &Path) {
        for item in std::fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            if path.is_dir() {
                check(&path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let source = std::fs::read_to_string(&path).unwrap();
                assert!(!source.contains("on_submitted_work_done"), "{path:?}");
                for (offset, _) in source.match_indices("set_device_lost_callback") {
                    let prefix = &source[..offset];
                    let block = prefix.rsplit_once('{').unwrap().0.trim_end();
                    assert!(
                        block.ends_with(
                            r#"#[cfg(all(feature = "native", not(target_arch = "wasm32")))]"#
                        ),
                        "{path:?}"
                    );
                }
            }
        }
    }
    check(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
}
