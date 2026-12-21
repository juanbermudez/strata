#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use bytemuck::{cast_slice, Zeroable};
use glam::{Mat4, Vec3};
use strata_asset::{LodRange48B, Vertex44B};
use strata_render::{
    deform::{DeformArena, DeformQuality},
    organic::{
        draw::{shell_rows, ORGANIC_SCENE_WGSL},
        *,
    },
    pipeline::{
        build_pipeline, ColorTargetDesc, CoverageMode, DepthMode, LayoutId, PipelineDesc,
        VertexLayout, LAYOUT_DESCS,
    },
    shading, CameraDesc, FramePacket, PoseInstance80B,
};
use wgpu::{self as g, util::DeviceExt};
use LodDrawDecision::{Crossfade, Steady};

fn instance() -> DeformInstance<'static> {
    DeformInstance {
        instance_key: u64::MAX,
        mesh: DeformMeshHandle(4),
        pose_index: 2,
        pose_generation: 9,
        palette: &[[0.0; 12]; 2],
        morph_weights: &[0.0; 8],
        organic: OrganicParams {
            water_film: 0.1,
            soak: 0.2,
            blink: 0.3,
            pupil: 0.4,
            wrinkles: [0.5, 0.6, 0.7, 0.8],
            coat_length_scale: 1.2,
            droop_scale: 0.5,
            lid_occlusion: 0.25,
        },
        lod_bias_px: 0.0,
        casts_shadow: true,
    }
}

fn time(micros: u64) -> ViewTime {
    ViewTime { micros }
}

fn portrait(edge_px: u16, tile: u8) -> ViewKind {
    ViewKind::Portrait {
        instance_key: u64::MAX,
        edge_px,
        tile,
    }
}

#[test]
fn admission_rejects_bad_slices() {
    use SubmissionError::*;
    let validate =
        |deform: &[DeformInstance<'_>], kind, watermark_ok, rigid_instance_keys: &[u64]| {
            let packet = FramePacket {
                poses: &[PoseInstance80B::default(); 3],
                ..Default::default()
            };
            let views = [ViewRequest {
                kind,
                camera: CameraDesc::perspective(Vec3::Z, Vec3::ZERO, 1.0, 1.0, 0.1, 10.0),
            }];
            let submission = SceneSubmission {
                packet: &packet,
                deform,
                views: &views,
                ui: &strata_ui::UiScene::empty(),
                view_time: time(0),
            };
            validate_submission(
                &submission,
                MeshMetaLookup {
                    mesh: |handle| {
                        (handle == DeformMeshHandle(4)).then_some(MeshMeta {
                            joint_count: 2,
                            target_count: 5,
                        })
                    },
                    rigid_instance_keys,
                    watermark_ok,
                },
            )
        };
    let check = |item| validate(&[item], ViewKind::Main, false, &[]);
    assert_eq!(check(instance()), Ok(()));
    assert_eq!(
        check(DeformInstance {
            pose_index: 3,
            ..instance()
        }),
        Err(PoseOutOfRange(3))
    );
    assert_eq!(
        check(DeformInstance {
            palette: &[[0.0; 12]; 3],
            ..instance()
        }),
        Err(PaletteLength {
            expected: 2,
            actual: 3
        })
    );
    assert_eq!(
        check(DeformInstance {
            morph_weights: &[0.0; 7],
            ..instance()
        }),
        Err(MorphWeights {
            targets: 5,
            actual: 7
        })
    );
    assert_eq!(
        check(DeformInstance {
            morph_weights: &[0.0; 9],
            ..instance()
        }),
        Ok(())
    );
    assert_eq!(
        validate(&[instance()], ViewKind::Main, false, &[u64::MAX]),
        Err(RigidOverlap(u64::MAX))
    );
    assert_eq!(
        validate(&[instance(), instance()], ViewKind::Main, false, &[]),
        Err(DuplicateInstance(u64::MAX))
    );
    let view = |edge, tile, ok| validate(&[instance()], portrait(edge, tile), ok, &[]);
    assert_eq!(view(256, 7, false), Ok(()));
    assert_eq!(view(384, 7, true), Ok(()));
    assert_eq!(view(384, 0, false), Err(PortraitWatermark));
    assert_eq!(view(512, 0, true), Err(PortraitEdge(512)));
    assert_eq!(view(256, 8, true), Err(PortraitTile(8)));
}

fn already_reserved(_: u8, _: u8) -> bool {
    panic!("unexpected reservation")
}

#[test]
fn reversal_keeps_coverage_continuous() {
    let mut state = LodState::new(0);
    state.update(time(0), &[0.0, 0.8], |_, _| true);
    let before = state.update(time(45_000), &[0.0, 1.15], already_reserved);
    let after = state.update(time(45_000), &[0.0, 1.16], already_reserved);
    assert_eq!(
        before,
        Crossfade {
            resident: 0,
            target: 1,
            t: 0.15625
        }
    );
    assert_eq!(
        after,
        Crossfade {
            resident: 1,
            target: 0,
            t: 0.84375
        }
    );
    assert_eq!(before.single_lod(), after.single_lod());
    assert_eq!(
        state.update(time(90_000), &[0.0, 1.0], already_reserved),
        Steady(0)
    );
}

#[test]
fn fade_completes_180ms_while_paused() {
    let mut state = LodState::new(1);
    let parked = &[0.0, 1.0];
    assert_eq!(
        state.update(time(0), &[0.0, 1.15], already_reserved),
        Steady(1)
    );
    assert_eq!(
        state.update(time(10), &[0.0, 1.2], |a, b| (a, b) == (1, 0)),
        Steady(1)
    );
    let mid = state.update(time(90_010), parked, already_reserved);
    assert_eq!(
        mid,
        Crossfade {
            resident: 1,
            target: 0,
            t: 0.5
        }
    );
    assert_eq!(mid.for_view(ViewKind::Mirror, None), Steady(0));
    assert_eq!(mid.for_view(portrait(256, 1), Some(3)), Steady(3));
    assert_eq!(mid.for_view(portrait(256, 1), None), Steady(0));
    assert_eq!(
        state
            .update(time(180_009), parked, already_reserved)
            .variant(),
        DrawVariant::Dither
    );
    assert_eq!(
        state.update(time(180_010), parked, already_reserved),
        Steady(0)
    );
    assert_eq!(
        state.update(time(180_011), &[0.0, 0.85], already_reserved),
        Steady(0)
    );
}

#[test]
fn zero_hole_shared_coverage() {
    for t in [0.001, 0.25, 0.5, 0.75, 0.999] {
        let decision = Crossfade {
            resident: 0,
            target: 1,
            t,
        };
        let rows: Vec<_> = build_draw_rows(&instance(), decision, 7).collect();
        assert_eq!((rows[0].0, rows[1].0), (0, 1));
        for (i, (_, row)) in rows.iter().enumerate() {
            assert_eq!(row.indices, [2, 0, 0, 7]);
            assert_eq!(row.state, [0.1, 0.2, 0.3, 0.4]);
            assert_eq!(row.wrinkles, instance().organic.wrinkles);
            assert_eq!(row.coat, [if i == 0 { -t } else { t }, 1.2, 0.5, 0.25]);
        }
        for y in 0..128 {
            for x in 0..128 {
                let xy = [x as f32 + 0.5, y as f32 + 0.5];
                assert_ne!(
                    dither_should_discard_cpu(-t, xy),
                    dither_should_discard_cpu(t, xy)
                );
            }
        }
    }
}

#[test]
fn steady_draws_discard_free() {
    let item = instance();
    for (t, expected) in [(0.0, 0), (1.0, 1)] {
        let decision = Crossfade {
            resident: 0,
            target: 1,
            t,
        };
        assert_eq!(decision.variant(), DrawVariant::Steady);
        let rows: Vec<_> = build_draw_rows(&item, decision, 0).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1.coat[0]), (expected, 0.0));
    }
    let fade = Crossfade {
        resident: 0,
        target: 1,
        t: 0.25,
    };
    for (i, (lod, row)) in shell_rows(&item, fade, 5, 6).enumerate() {
        assert_eq!(lod, 0);
        assert_eq!(row.indices, [2, i as u32 + 1, 6, 5]);
        assert_eq!(row.coat[0], 0.0);
    }
    let steady = Steady(1).variant();
    assert_eq!(steady, DrawVariant::Steady);
    assert_eq!(fade.variant(), DrawVariant::Dither);
    assert_eq!(steady.depth_pipeline(), "depth_prepass");
    assert_eq!(fade.variant().depth_pipeline(), "depth_prepass_dither");
    for body in [OpaqueBody::Skin, OpaqueBody::FurBase, OpaqueBody::Eye] {
        let color = steady.color_pipeline(body);
        let transition = fade.variant().color_pipeline(body);
        assert_eq!(transition, format!("{color}_dither"));
        for name in [color, transition] {
            assert!(strata_render::pipeline::PIPELINE_LAYOUTS
                .iter()
                .any(|(key, _)| *key == name));
        }
    }
    for entry in [steady.depth_entry(), steady.color_entry()] {
        let (_, body) = ORGANIC_SCENE_WGSL
            .split_once(&format!("fn {entry}("))
            .unwrap();
        assert!(!body.split("@fragment").next().unwrap().contains("discard"));
    }
    assert_eq!(ORGANIC_SCENE_WGSL.matches("discard;").count(), 2);
    assert!(ORGANIC_SCENE_WGSL.contains("@invariant @builtin(position)"));
}

fn gpu() -> (g::Device, g::Queue) {
    let instance = g::Instance::new(&g::InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            g::Backends::METAL
        } else {
            g::Backends::PRIMARY
        },
        ..Default::default()
    });
    let adapter =
        pollster::block_on(instance.request_adapter(&Default::default())).expect("GPU adapter");
    #[cfg(target_os = "macos")]
    assert_eq!(adapter.get_info().backend, g::Backend::Metal);
    pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap()
}

#[test]
fn reserve_both_before_fading() {
    let (device, _) = gpu();
    let mut arena = DeformArena::new(&device, DeformQuality::Smooth);
    let mut lods = [LodRange48B::zeroed(); 2];
    lods[0].vertex_count = arena.capacity_slots() - 2;
    lods[1].vertex_count = 3;
    let mut state = LodState::new(0);
    let mut update = |micros, arena: &mut DeformArena| {
        state.update(time(micros), &[0.0, 0.84], |a, b| {
            reserve_lod_pair(arena, 7, &lods, a, b)
        })
    };
    assert_eq!(update(0, &mut arena), Steady(0));
    assert!(arena.slot(7, 0).is_some());
    assert!(arena.slot(7, 1).is_none());
    assert_eq!(update(90_000, &mut arena), Steady(0));
    assert_eq!(arena.arena_full_count(), 2);
    assert!(arena.release(7, 0));
    lods[0].vertex_count -= 1;
    assert_eq!(
        state.update(time(100_000), &[0.0, 0.84], |a, b| reserve_lod_pair(
            &mut arena, 7, &lods, a, b
        )),
        Steady(0)
    );
    assert!(arena.slot(7, 0).is_some() && arena.slot(7, 1).is_some());
    assert_eq!(
        state
            .update(time(190_000), &[0.0, 0.84], already_reserved)
            .variant(),
        DrawVariant::Dither
    );
}

fn render_pair(device: &g::Device, queue: &g::Queue, order: [u32; 2]) -> Vec<u8> {
    let item = instance();
    let decision = Crossfade {
        resident: 0,
        target: 1,
        t: 0.375,
    };
    let rows: Vec<_> = build_draw_rows(&item, decision, 0)
        .map(|(_, row)| row)
        .collect();
    let mut poses = [PoseInstance80B::default(); 3];
    poses[2] = PoseInstance80B {
        row0: [1.0, 0.0, 0.0, 0.0],
        row1: [0.0, 1.0, 0.0, 0.0],
        row2: [0.0, 0.0, 1.0, 0.0],
        ..Default::default()
    };
    let vertices: Vec<_> = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]
        .into_iter()
        .flat_map(|normal| {
            [[-1.0, -1.0, 0.5], [3.0, -1.0, 0.5], [-1.0, 3.0, 0.5]].map(|position| Vertex44B {
                position,
                normal,
                ..Vertex44B::zeroed()
            })
        })
        .collect();
    let buffer = |usage, contents: &[u8]| {
        device.create_buffer_init(&g::util::BufferInitDescriptor {
            label: None,
            usage,
            contents,
        })
    };
    let camera = buffer(
        g::BufferUsages::UNIFORM,
        cast_slice(&Mat4::IDENTITY.to_cols_array()),
    );
    let poses = buffer(g::BufferUsages::STORAGE, cast_slice(&poses));
    let rows = buffer(g::BufferUsages::STORAGE, cast_slice(&rows));
    let vertices = buffer(g::BufferUsages::VERTEX, cast_slice(&vertices));
    let layout = |id| {
        LAYOUT_DESCS
            .iter()
            .find(|desc| desc.id == id)
            .unwrap()
            .build(device)
    };
    let frame = layout(LayoutId::FrameMesh);
    let empty = layout(LayoutId::Empty);
    let scene = layout(LayoutId::SceneOrganic);
    let pipeline_layout = device.create_pipeline_layout(&g::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[&frame, &empty, &scene],
        push_constant_ranges: &[],
    });
    let group = |layout, buffers: &[&g::Buffer]| {
        let entries: Vec<_> = buffers
            .iter()
            .enumerate()
            .map(|(i, b)| g::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        device.create_bind_group(&g::BindGroupDescriptor {
            label: None,
            layout,
            entries: &entries,
        })
    };
    let groups = [
        group(&frame, &[&camera]),
        group(&empty, &[]),
        group(&scene, &[&poses, &poses, &poses, &poses, &rows]),
    ];
    let module = shading::create_module(device, "organic scene", ORGANIC_SCENE_WGSL);
    let format = g::TextureFormat::Rgba8Unorm;
    let targets = [ColorTargetDesc {
        format,
        blend: None,
        write_mask: g::ColorWrites::ALL,
    }];
    let pipeline = |label, entry, write| {
        build_pipeline(
            device,
            &PipelineDesc {
                label,
                module: &module,
                vertex_entry: "vs_organic",
                fragment_entry: Some(entry),
                layout: &pipeline_layout,
                vertex_layout: VertexLayout::Mesh44,
                depth: DepthMode::Test {
                    compare: if write {
                        g::CompareFunction::Less
                    } else {
                        g::CompareFunction::Equal
                    },
                    write,
                },
                depth_bias: Default::default(),
                coverage: CoverageMode::Opaque,
                sample_count: 1,
                cull_mode: None,
                color_targets: if write { &[] } else { &targets },
            },
        )
        .unwrap()
    };
    let variant = decision.variant();
    let prepass = pipeline(variant.depth_pipeline(), variant.depth_entry(), true);
    let color = pipeline(
        variant.color_pipeline(OpaqueBody::Skin),
        variant.color_entry(),
        false,
    );
    let size = g::Extent3d {
        width: 64,
        height: 64,
        depth_or_array_layers: 1,
    };
    let texture = |format, usage| {
        device.create_texture(&g::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let output = texture(
        format,
        g::TextureUsages::RENDER_ATTACHMENT | g::TextureUsages::COPY_SRC,
    );
    let view = output.create_view(&Default::default());
    let depth = texture(shading::DEPTH, g::TextureUsages::RENDER_ATTACHMENT)
        .create_view(&Default::default());
    let attachments = [Some(g::RenderPassColorAttachment {
        view: &view,
        resolve_target: None,
        ops: g::Operations {
            load: g::LoadOp::Clear(g::Color::TRANSPARENT),
            store: g::StoreOp::Store,
        },
    })];
    let mut encoder = device.create_command_encoder(&Default::default());
    for (write, pipeline) in [(true, &prepass), (false, &color)] {
        let mut pass = encoder.begin_render_pass(&g::RenderPassDescriptor {
            color_attachments: if write { &[] } else { &attachments },
            depth_stencil_attachment: Some(g::RenderPassDepthStencilAttachment {
                view: &depth,
                stencil_ops: None,
                depth_ops: Some(g::Operations {
                    load: if write {
                        g::LoadOp::Clear(1.0)
                    } else {
                        g::LoadOp::Load
                    },
                    store: g::StoreOp::Store,
                }),
            }),
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        for (i, group) in groups.iter().enumerate() {
            pass.set_bind_group(i as u32, group, &[]);
        }
        pass.set_vertex_buffer(0, vertices.slice(..));
        for i in order {
            pass.draw(i * 3..i * 3 + 3, i..i + 1);
        }
    }
    let staging = device.create_buffer(&g::BufferDescriptor {
        label: None,
        size: 64 * 256,
        usage: g::BufferUsages::MAP_READ | g::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        g::TexelCopyBufferInfo {
            buffer: &staging,
            layout: g::TexelCopyBufferLayout {
                bytes_per_row: Some(256),
                ..Default::default()
            },
        },
        size,
    );
    queue.submit(Some(encoder.finish()));
    let (tx, rx) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(g::MapMode::Read, move |result| tx.send(result).unwrap());
    device.poll(g::Maintain::Wait);
    rx.recv().unwrap().unwrap();
    let rgba = staging.slice(..).get_mapped_range().to_vec();
    staging.unmap();
    rgba
}

#[test]
fn reversed_submission_bit_identical() {
    let (device, queue) = gpu();
    let forward = render_pair(&device, &queue, [0, 1]);
    let reversed = render_pair(&device, &queue, [1, 0]);
    assert_eq!(forward, reversed);
    let mut incoming = 0;
    for pixel in forward.chunks_exact(4) {
        assert_eq!(pixel[3], 255);
        assert_ne!(pixel[0] == 255, pixel[1] == 255);
        incoming += usize::from(pixel[1] == 255);
    }
    assert!(
        (1500..1570).contains(&incoming),
        "incoming pixels: {incoming}"
    );
}
