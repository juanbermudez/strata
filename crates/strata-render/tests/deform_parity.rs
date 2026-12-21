#![cfg(feature = "native")]

use bytemuck::{cast_slice, pod_read_unaligned, Pod, Zeroable};
use glam::Vec3;
use strata_asset::{
    deform_ref::{deform_lod, DeformInput},
    LodRange48B, MorphDelta16B, MorphTargetScale16B, SkinInfluence12B, SkinInfluence8B, Str2Mesh,
    Vertex44B, LOD_FLAG_MORPHS, SKIN_JOB_FLAG_INFLUENCE_12B, SKIN_JOB_FLAG_MORPHS,
};
use strata_render::{
    deform::{
        deform_draw_offsets, groom_draw_offsets, should_dispatch, DeformAllocation, DeformArena,
        DeformBatch, DeformBuffers, DeformDrawOffsets, DeformPipeline, DeformQuality, DeformSlot,
        DEFORM_ARENA_SMOOTH_SLOTS,
    },
    pipeline::VertexLayout,
    RenderTelemetry, SkinBatch48, SkinJob16B,
};
use wgpu::{self as gpu, util::DeviceExt};

fn gpu(required_features: gpu::Features) -> (gpu::Device, gpu::Queue) {
    let instance = gpu::Instance::new(&gpu::InstanceDescriptor {
        backends: if cfg!(target_os = "macos") {
            gpu::Backends::METAL
        } else {
            gpu::Backends::PRIMARY
        },
        ..Default::default()
    });
    let adapter =
        pollster::block_on(instance.request_adapter(&gpu::RequestAdapterOptions::default()))
            .expect("deform tests require a GPU adapter");
    assert!(
        adapter.features().contains(required_features),
        "adapter lacks required GPU features: {required_features:?}"
    );
    pollster::block_on(adapter.request_device(
        &gpu::DeviceDescriptor {
            required_features,
            ..Default::default()
        },
        None,
    ))
    .unwrap()
}

fn buffer(device: &gpu::Device, label: &str, size: u64, usage: gpu::BufferUsages) -> gpu::Buffer {
    device.create_buffer(&gpu::BufferDescriptor {
        label: Some(label),
        size,
        usage,
        mapped_at_creation: false,
    })
}

fn storage(device: &gpu::Device, label: &str, values: &[impl Pod]) -> gpu::Buffer {
    device.create_buffer_init(&gpu::util::BufferInitDescriptor {
        label: Some(label),
        contents: cast_slice(values),
        usage: gpu::BufferUsages::STORAGE,
    })
}

fn readback<T: Pod>(
    device: &gpu::Device,
    submission: gpu::SubmissionIndex,
    staging: &gpu::Buffer,
) -> Vec<T> {
    let slice = staging.slice(..);
    let (send, recv) = std::sync::mpsc::channel();
    slice.map_async(gpu::MapMode::Read, move |result| send.send(result).unwrap());
    device.poll(gpu::Maintain::WaitForSubmissionIndex(submission));
    recv.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range();
    let values = mapped
        .chunks_exact(size_of::<T>())
        .map(pod_read_unaligned)
        .collect();
    drop(mapped);
    staging.unmap();
    values
}

fn diagonal([x, y, z]: [f32; 3], [tx, ty, tz]: [f32; 3]) -> [f32; 12] {
    [x, 0.0, 0.0, tx, 0.0, y, 0.0, ty, 0.0, 0.0, z, tz]
}

fn vertex(index: u32, count: u32) -> Vertex44B {
    Vertex44B {
        position: [0.25, 2.0 * index as f32 / (count - 1) as f32, -0.5],
        normal: [0.0, 0.0, 1.0],
        tangent: [32767, 0, 0, 32767],
        uv: [0.125, 0.625],
        surface: [0, 32, 128, 255],
    }
}

fn influence(joints: [u8; 4], wide: bool) -> Vec<u32> {
    if wide {
        let influence = SkinInfluence12B {
            words: [u32::from_le_bytes(joints), 43690 | (21845 << 16), 0],
        };
        influence.words.to_vec()
    } else {
        let influence = SkinInfluence8B {
            joints,
            weights: [170, 85, 0, 0],
        };
        cast_slice(&[influence]).to_vec()
    }
}

fn mesh(count: u32, morph_count: u32, wide: bool, regular_only: bool, scale: f32) -> Str2Mesh {
    let vertices = (0..count).map(|index| vertex(index, count)).collect();
    let influences = (0..count)
        .flat_map(|index| {
            let joints = if index == 0 && !regular_only {
                [0, 1, 0, 0]
            } else {
                [2, 1, 0, 0]
            };
            influence(joints, wide)
        })
        .collect();
    Str2Mesh {
        vertices,
        influences,
        influence_words: if wide { 3 } else { 2 },
        spans: (0..=morph_count).collect(),
        deltas: vec![
            MorphDelta16B {
                id_dpx: 32767 << 16,
                dpy_dpz: 16384 << 16,
                dnx_dny: 16384 << 16,
                dnz_reserved: 0,
            };
            morph_count as usize
        ],
        scales: vec![MorphTargetScale16B {
            pos_scale: [scale, 0.5, 0.25],
            nrm_scale: scale,
        }],
        lods: vec![LodRange48B {
            vertex_count: count,
            morph_vertex_count: morph_count,
            delta_count: morph_count,
            flags: LOD_FLAG_MORPHS,
            ..LodRange48B::zeroed()
        }],
        ..Default::default()
    }
}

struct Pages {
    src: Vec<Vertex44B>,
    influences: Vec<u32>,
    morph_blob: Vec<u32>,
    pal_weights: Vec<[f32; 4]>,
    jobs: Vec<SkinJob16B>,
}

impl Pages {
    fn new() -> Self {
        Self {
            src: vec![vertex(0, 2)],
            influences: vec![u32::MAX; 4],
            morph_blob: vec![u32::MAX],
            pal_weights: vec![[0.0; 4]; 33 * 3],
            jobs: Vec::new(),
        }
    }

    fn batch(&mut self, mesh: &Str2Mesh, joint_count: u32) -> SkinBatch48 {
        let lod = mesh.lods[0];
        let src_base = self.src.len() as u32;
        self.src.extend_from_slice(&mesh.vertices);
        let influence_base = self.influences.len() as u32;
        self.influences.extend_from_slice(&mesh.influences);
        let span_base = self.morph_blob.len() as u32;
        self.morph_blob.extend_from_slice(&mesh.spans);
        let delta_base = self.morph_blob.len() as u32;
        self.morph_blob.extend_from_slice(cast_slice(&mesh.deltas));
        let scale_base = self.morph_blob.len() as u32;
        self.morph_blob.extend_from_slice(cast_slice(&mesh.scales));
        SkinBatch48 {
            u0: [
                self.jobs.len() as u32,
                lod.vertex_count,
                lod.morph_vertex_count,
                src_base,
            ],
            u1: [influence_base, span_base, delta_base, scale_base],
            u2: [mesh.scales.len() as u32, joint_count, lod.delta_count, 0],
        }
    }

    fn job(&mut self, slot: DeformSlot, palette: &[[f32; 12]], weight_vec4_base: u32, wide: bool) {
        let palette_row_base = self.pal_weights.len() as u32;
        self.pal_weights.extend_from_slice(cast_slice(palette));
        self.jobs.push(SkinJob16B {
            dst_vertex_base: slot.dst_vertex_base,
            palette_row_base,
            weight_vec4_base,
            flags: SKIN_JOB_FLAG_MORPHS | if wide { SKIN_JOB_FLAG_INFLUENCE_12B } else { 0 },
        });
    }

    fn upload(&self, device: &gpu::Device) -> GpuPages {
        GpuPages {
            src: storage(device, "deform source", &self.src),
            influences: storage(device, "deform influences", &self.influences),
            morph_blob: storage(device, "deform morphs", &self.morph_blob),
            pal_weights: storage(device, "deform palette and weights", &self.pal_weights),
            jobs: storage(device, "deform jobs", &self.jobs),
        }
    }
}

struct GpuPages {
    src: gpu::Buffer,
    influences: gpu::Buffer,
    morph_blob: gpu::Buffer,
    pal_weights: gpu::Buffer,
    jobs: gpu::Buffer,
}

impl GpuPages {
    fn bindings(&self) -> DeformBuffers<'_> {
        DeformBuffers {
            src: &self.src,
            influences: &self.influences,
            morph_blob: &self.morph_blob,
            pal_weights: &self.pal_weights,
            jobs: &self.jobs,
        }
    }
}

fn allocate(arena: &mut DeformArena, key: u64, lod: u8, count: u32) -> DeformSlot {
    let DeformAllocation::Ready(slot) = arena.allocate(key, lod, count, None) else {
        panic!("allocation failed for instance {key}, LOD {lod}");
    };
    slot
}

#[test]
fn deform_matches_cpu_oracle() {
    let (device, queue) = gpu(gpu::Features::empty());
    let mut arena = DeformArena::new(&device, DeformQuality::Smooth);
    let pipeline = DeformPipeline::new(&device);
    let mut pages = Pages::new();
    let subject_family_a = mesh(67, 3, false, false, 1.25);
    let subject_family_b = mesh(19, 7, true, false, 2.5);
    let palette_a = [
        diagonal([0.0, 1.0, 1.0], [0.0; 3]),
        diagonal([1.0, -2.0, 1.0], [0.0; 3]),
        diagonal([1.5, 2.0, 0.5], [0.1, 0.3, -0.2]),
    ];
    let palette_b = [
        diagonal([0.75, 1.2, 1.0], [0.3, 0.0, 0.0]),
        diagonal([1.1, 0.9, 0.5], [0.0, -0.2, 0.0]),
        [1.5, 0.3, 0.0, 0.1, 0.0, 2.0, 0.0, 0.3, 0.4, 0.0, 0.5, -0.2],
    ];
    let mut batches = Vec::new();
    let mut expected = Vec::new();
    allocate(&mut arena, 0, 0, 7);

    for (key, mesh, palette, weight) in [
        (1, &subject_family_a, &palette_a, [0.5, 0.0, 0.0, 0.0]),
        (2, &subject_family_b, &palette_b, [-0.25, 0.0, 0.0, 0.0]),
    ] {
        let uniform = pages.batch(mesh, palette.len() as u32);
        let slot = allocate(&mut arena, key, 0, uniform.u0[1]);
        pages.pal_weights[key as usize] = weight;
        pages.job(slot, palette, key as u32, mesh.influence_words == 3);
        batches.push(DeformBatch {
            uniform,
            jobs_in_batch: 1,
        });
        let mut cpu = Vec::new();
        let report = deform_lod(
            &DeformInput {
                mesh: mesh.view(),
                lod: 0,
                palette,
                morph_weights: &weight,
            },
            &mut cpu,
        )
        .unwrap();
        assert!(report.rest_fallback.is_empty());
        if key == 1 {
            assert_eq!(report.singular_blend, [0]);
        } else {
            assert!(report.singular_blend.is_empty());
        }
        expected.push((slot.dst_vertex_base as usize, cpu));
    }
    assert_eq!(pages.jobs[0].palette_row_base, 99);
    assert_eq!(pages.jobs[0].weight_vec4_base, 1);

    let uploaded = pages.upload(&device);
    let prepared = pipeline.prepare(&device, uploaded.bindings(), &arena, &batches);
    let size = (7 + 67 + 19) * size_of::<Vertex44B>() as u64;
    let staging = buffer(
        &device,
        "deform parity readback",
        size,
        gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
    );
    let mut encoder = device.create_command_encoder(&Default::default());
    assert_eq!(
        pipeline.encode_pass0(&mut encoder, prepared.as_ref(), None),
        2
    );
    encoder.copy_buffer_to_buffer(arena.buffer(), 0, &staging, 0, size);
    let gpu: Vec<Vertex44B> = readback(&device, queue.submit([encoder.finish()]), &staging);

    let mut max_position_mm = 0.0_f32;
    let mut min_normal_dot = f32::INFINITY;
    for (start, cpu) in &expected {
        for (gpu, cpu) in gpu[*start..*start + cpu.len()].iter().zip(cpu) {
            let position_mm = Vec3::from(gpu.position).distance(Vec3::from(cpu.position)) * 1_000.0;
            let normal_dot = Vec3::from(gpu.normal).dot(Vec3::from(cpu.normal));
            assert!(position_mm.is_finite());
            assert!(normal_dot > 0.0, "normal dot: {normal_dot}");
            max_position_mm = max_position_mm.max(position_mm);
            min_normal_dot = min_normal_dot.min(normal_dot);
            assert_eq!(gpu.uv.map(f32::to_bits), cpu.uv.map(f32::to_bits));
            assert_eq!(gpu.surface, cpu.surface);
        }
    }
    let rig_height_m = 2.0;
    assert!(max_position_mm <= 0.05 * rig_height_m);
    let first = expected[0].0;
    let t23 = |vertex: Vertex44B| {
        let [_, _, z, sign] = vertex.tangent;
        bytemuck::cast::<_, u32>([z, sign])
    };
    let gpu_t23 = t23(gpu[first]);
    let cpu_t23 = t23(expected[0].1[0]);
    assert_eq!(gpu_t23, cpu_t23);
    assert_eq!(gpu_t23, 0x8001_0000);
    println!(
        "max_position_error_mm={max_position_mm:.9} max_position_error_mm_per_m={:.9} min_normal_dot={min_normal_dot:.9} singular_t23_gpu={gpu_t23:#010x} singular_t23_cpu={cpu_t23:#010x}",
        max_position_mm / rig_height_m
    );
}

#[test]
fn paused_pose_fills_new_lod_once_and_rigid_frame_skips() {
    let (device, queue) = gpu(gpu::Features::empty());
    let mut arena = DeformArena::new(&device, DeformQuality::Smooth);
    let pipeline = DeformPipeline::new(&device);
    let resident = allocate(&mut arena, 4, 0, 8);
    let lod = 1;
    let pose_generation = 0;
    let slot = allocate(&mut arena, 4, lod, 8);
    assert_ne!(resident.dst_vertex_base, slot.dst_vertex_base);
    let mut pages = Pages::new();
    let mesh = mesh(8, 1, false, true, 1.0);
    let palette = [diagonal([1.0; 3], [0.0; 3]); 3];
    let uniform = pages.batch(&mesh, palette.len() as u32);
    pages.job(slot, &palette, 1, false);
    let uploaded = pages.upload(&device);

    for expected in [1, 0] {
        let slot = arena.slot(4, lod).unwrap();
        let prepared = pipeline.prepare(
            &device,
            uploaded.bindings(),
            &arena,
            &[DeformBatch {
                uniform,
                jobs_in_batch: u32::from(should_dispatch(slot, pose_generation)),
            }],
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        assert_eq!(
            pipeline.encode_pass0(&mut encoder, prepared.as_ref(), None),
            expected
        );
        if expected == 1 {
            assert!(arena.slot(4, lod).unwrap().newly_allocated);
            queue.submit([encoder.finish()]);
            arena.mark_dispatched(4, lod, pose_generation);
        }
    }
    assert!(should_dispatch(
        arena.slot(4, lod).unwrap(),
        pose_generation + 1
    ));

    let empty = pipeline.prepare(&device, uploaded.bindings(), &arena, &[]);
    assert!(empty.is_none());
    let mut encoder = device.create_command_encoder(&Default::default());
    assert_eq!(pipeline.encode_pass0(&mut encoder, empty.as_ref(), None), 0);
}

#[test]
fn arena_holds_resident_lod_and_coalesces_freed_ranges() {
    let (device, _) = gpu(gpu::Features::empty());
    let mut arena = DeformArena::new(&device, DeformQuality::Smooth);
    assert_eq!(arena.capacity_slots(), DEFORM_ARENA_SMOOTH_SLOTS);
    assert_eq!(arena.buffer().size(), 5_280_000);
    allocate(&mut arena, 1, 0, 3);
    allocate(&mut arena, 2, 0, 5);
    let remaining = arena.capacity_slots() - 8;
    let visible = allocate(&mut arena, 3, 0, remaining);
    arena.mark_dispatched(3, 0, 23);
    let resident = arena.slot(3, 0).unwrap();
    assert_eq!(visible.dst_vertex_base, resident.dst_vertex_base);

    assert_eq!(
        arena.allocate(3, 1, 9, Some(0)),
        DeformAllocation::Full {
            resident: Some(resident)
        }
    );
    assert_eq!(arena.arena_full_count(), 1);
    let mut telemetry = RenderTelemetry::default();
    arena.record_telemetry(&mut telemetry);
    assert_eq!(telemetry.deform_arena_full, 1);
    assert_eq!(arena.slot(3, 0), Some(resident));
    assert_eq!(arena.slot(3, 1), None);

    assert!(arena.release(1, 0));
    assert!(arena.release(2, 0));
    assert!(!arena.release(2, 0));
    assert_eq!(allocate(&mut arena, 4, 0, 8).dst_vertex_base, 0);
    assert_eq!(arena.slot(3, 0), Some(resident));
}

#[test]
fn groom_draw_binds_arena_without_shifting_second_stream() {
    let dst_vertex_base = 17;
    let groom = groom_draw_offsets(dst_vertex_base);
    assert_eq!(groom.arena_byte_offset, 44 * u64::from(dst_vertex_base));
    assert_eq!(groom.base_vertex, 0);
    assert_eq!(
        deform_draw_offsets(VertexLayout::Mesh44PlusGroom16, dst_vertex_base),
        Some(groom)
    );
    assert_eq!(
        deform_draw_offsets(VertexLayout::Mesh44, dst_vertex_base),
        Some(DeformDrawOffsets {
            arena_byte_offset: 0,
            base_vertex: 17,
        })
    );
}

#[cfg(target_os = "macos")]
fn host_load() -> (f64, usize) {
    use std::process::Command;

    let sysctl = |name| {
        let output = Command::new("/usr/sbin/sysctl")
            .args(["-n", name])
            .output()
            .unwrap();
        assert!(output.status.success(), "sysctl {name} failed");
        String::from_utf8(output.stdout).unwrap()
    };
    let load = sysctl("vm.loadavg")
        .trim_start_matches(['{', ' '])
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let cores = sysctl("hw.ncpu").trim().parse().unwrap();
    (load, cores)
}

#[test]
#[ignore = "240,000-slot Metal GPU budget"]
#[cfg(target_os = "macos")]
fn deform_budget_high() {
    use strata_render::deform::DEFORM_ARENA_HIGH_SLOTS;

    const WARMUP_FRAMES: usize = 120;
    const MEASURED_FRAMES: usize = 1_000;

    let (device, queue) = gpu(gpu::Features::TIMESTAMP_QUERY);
    let pipeline = DeformPipeline::new(&device);
    let mut arena = DeformArena::new(&device, DeformQuality::High);
    assert_eq!(arena.capacity_slots(), DEFORM_ARENA_HIGH_SLOTS);
    assert_eq!(arena.buffer().size(), 10_560_000);

    let mut pages = Pages::new();
    let mut batches = Vec::new();
    let mut key = 0;
    let mut next_slot = 0;
    for (lod, vertex_count, jobs_in_batch, wide) in [
        (2, 2_000, 20, false),
        (1, 4_000, 20, false),
        (0, 7_500, 16, true),
    ] {
        let mesh = mesh(vertex_count, vertex_count / 8, wide, true, 0.125);
        let uniform = pages.batch(&mesh, 3);
        for _ in 0..jobs_in_batch {
            let slot = allocate(&mut arena, key, lod, vertex_count);
            assert_eq!(slot.dst_vertex_base, next_slot);
            next_slot += slot.vertex_count;
            let shift = key as f32 * 0.01;
            let palette = [
                diagonal([1.0; 3], [0.0; 3]),
                diagonal([1.125, 0.875, 1.0], [0.0, shift, 0.0]),
                diagonal([0.75, 1.0, 1.25], [shift, 0.0, 0.0]),
            ];
            let weight_base = pages.pal_weights.len() as u32;
            pages.pal_weights.push([0.25 + shift, 0.0, 0.0, 0.0]);
            pages.job(slot, &palette, weight_base, wide);
            key += 1;
        }
        batches.push(DeformBatch {
            uniform,
            jobs_in_batch,
        });
    }
    assert_eq!(next_slot, DEFORM_ARENA_HIGH_SLOTS);
    let uploaded = pages.upload(&device);
    let prepared = pipeline.prepare(&device, uploaded.bindings(), &arena, &batches);

    let total_frames = WARMUP_FRAMES + MEASURED_FRAMES;
    let query_count = (2 * total_frames) as u32;
    let byte_len = u64::from(query_count) * 8;
    let query_set = device.create_query_set(&gpu::QuerySetDescriptor {
        label: Some("deform pass timestamps"),
        ty: gpu::QueryType::Timestamp,
        count: query_count,
    });
    let resolve = buffer(
        &device,
        "deform timestamp resolve",
        byte_len,
        gpu::BufferUsages::QUERY_RESOLVE | gpu::BufferUsages::COPY_SRC,
    );
    let staging = buffer(
        &device,
        "deform timestamp readback",
        byte_len,
        gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
    );
    let period_ns = f64::from(queue.get_timestamp_period());
    assert!(period_ns.is_finite() && period_ns > 0.0);
    const CHUNK_FRAMES: usize = 16;
    let mut prewarm_prev = None;
    for _ in 0..16 {
        let mut encoder = device.create_command_encoder(&Default::default());
        for _ in 0..CHUNK_FRAMES {
            assert_eq!(
                pipeline.encode_pass0(&mut encoder, prepared.as_ref(), None),
                3
            );
        }
        let sub = queue.submit([encoder.finish()]);
        if let Some(prev) = prewarm_prev.replace(sub) {
            device.poll(gpu::Maintain::WaitForSubmissionIndex(prev));
        }
    }
    if let Some(last) = prewarm_prev {
        device.poll(gpu::Maintain::WaitForSubmissionIndex(last));
    }
    let mut prev_sub = None;
    for chunk_start in (0..total_frames).step_by(CHUNK_FRAMES) {
        let chunk_end = (chunk_start + CHUNK_FRAMES).min(total_frames);
        let mut encoder = device.create_command_encoder(&Default::default());
        for frame in chunk_start..chunk_end {
            let timestamps = gpu::ComputePassTimestampWrites {
                query_set: &query_set,
                beginning_of_pass_write_index: Some((2 * frame) as u32),
                end_of_pass_write_index: Some((2 * frame + 1) as u32),
            };
            assert_eq!(
                pipeline.encode_pass0(&mut encoder, prepared.as_ref(), Some(timestamps)),
                3
            );
        }
        let sub = queue.submit([encoder.finish()]);
        if let Some(prev) = prev_sub.replace(sub) {
            device.poll(gpu::Maintain::WaitForSubmissionIndex(prev));
        }
    }
    if let Some(last) = prev_sub {
        device.poll(gpu::Maintain::WaitForSubmissionIndex(last));
    }
    let mut resolve_enc = device.create_command_encoder(&Default::default());
    resolve_enc.resolve_query_set(&query_set, 0..query_count, &resolve, 0);
    resolve_enc.copy_buffer_to_buffer(&resolve, 0, &staging, 0, byte_len);
    let ticks: Vec<u64> = readback(&device, queue.submit([resolve_enc.finish()]), &staging);
    assert_eq!(ticks.len(), query_count as usize);
    let mut samples = Vec::with_capacity(MEASURED_FRAMES);
    for frame in WARMUP_FRAMES..total_frames {
        let t0 = ticks[2 * frame];
        let t1 = ticks[2 * frame + 1];
        assert!(
            t0 != 0 && t1 > t0,
            "invalid GPU timestamps at frame {frame}: {t0}, {t1}"
        );
        samples.push((t1 - t0) as f64 * period_ns / 1_000_000.0);
    }
    samples.sort_unstable_by(f64::total_cmp);
    let min_ms = samples[0];
    let p50_ms = samples[(MEASURED_FRAMES * 50).div_ceil(100) - 1];
    let p90_ms = samples[(MEASURED_FRAMES * 90).div_ceil(100) - 1];
    let p95_ms = samples[(MEASURED_FRAMES * 95).div_ceil(100) - 1];
    let p99_ms = samples[(MEASURED_FRAMES * 99).div_ceil(100) - 1];
    let max_ms = samples[MEASURED_FRAMES - 1];
    let (load_avg_1m, cpu_cores) = host_load();
    println!(
        "{}",
        serde_json::json!({
            "timer_source": "gpu_pass_timestamps",
            "slots": next_slot,
            "warmup_frames": WARMUP_FRAMES,
            "measured_frames": MEASURED_FRAMES,
            "min_ms": min_ms,
            "p50_ms": p50_ms,
            "p90_ms": p90_ms,
            "p95_ms": p95_ms,
            "p99_ms": p99_ms,
            "max_ms": max_ms,
            "load_avg_1m": load_avg_1m,
            "cpu_cores": cpu_cores,
            "busy_host": load_avg_1m >= cpu_cores as f64 * 0.5,
        })
    );
    assert!(
        p95_ms <= 0.25,
        "Metal deform p95 {p95_ms:.6} ms exceeds 0.25 ms"
    );
}
