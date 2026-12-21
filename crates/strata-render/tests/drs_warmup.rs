use strata_render::{
    drs::*,
    warmup::{register_boot_pipeline, WarmupProgress, WarmupQueue, BOOT_CRITICAL_PIPELINES},
};

#[test]
fn drs_proxy_steps_at_the_floor_and_restores_in_reverse() {
    use QualityStepState::*;
    let mut governor = DrsGovernor::new(DrsGovernorConfig {
        drop_step: 0.5,
        ..Default::default()
    })
    .unwrap();
    let mut expected = Full;
    for next in [ReducedShells, ReducedPortraitRate, ReducedSecondaryEffects] {
        for frame in 1..=30 {
            let d = governor.observe_sample(DrsSample::Proxy(40.0), false);
            assert_eq!(d.scale_factor, 0.5);
            assert_eq!(d.timer_source, TimerSource::Proxy);
            assert!(!d.counts_for_gpu_budget);
            assert_eq!(d.quality, if frame == 30 { next } else { expected });
        }
        expected = next;
    }
    for next in [ReducedPortraitRate, ReducedShells, Full] {
        for frame in 1..=120 {
            let d = governor.observe_sample(DrsSample::Proxy(8.0), false);
            assert!(!d.counts_for_gpu_budget);
            assert_eq!(d.quality, if frame == 120 { next } else { expected });
        }
        expected = next;
    }
    assert_eq!(governor.scale(), 1.0);
}

#[test]
fn drs_gpu_samples_require_consecutive_frames_and_respect_capture() {
    let mut governor = DrsGovernor::new(DrsGovernorConfig::default()).unwrap();
    let slow = DrsSample::GpuTimestamp(40.0);
    for _ in 0..35 {
        assert_eq!(
            governor.observe_sample(slow, false).quality,
            QualityStepState::Full
        );
    }
    governor.observe_sample(DrsSample::GpuTimestamp(8.0), false);
    for _ in 0..29 {
        assert_eq!(
            governor.observe_sample(slow, false).quality,
            QualityStepState::Full
        );
    }
    let capture = governor.observe_sample(slow, true);
    assert_eq!(capture.scale_factor, 1.0);
    assert_eq!(capture.quality, QualityStepState::Full);
    let d = governor.observe_sample(slow, false);
    assert_eq!(d.quality, QualityStepState::ReducedShells);
    assert_eq!(d.timer_source, TimerSource::GpuBoundary);
    assert!(d.counts_for_gpu_budget);
    for _ in 0..119 {
        governor.observe_sample(DrsSample::GpuTimestamp(8.0), false);
    }
    governor.observe_sample(slow, false);
    assert_eq!(
        governor
            .observe_sample(DrsSample::GpuTimestamp(8.0), false)
            .quality,
        QualityStepState::ReducedShells
    );
}

#[test]
fn drs_tbdr_union_handles_gaps_nesting_and_out_of_order_starts() {
    let mut ring = GpuTimestampRing::new();
    let mut spikes = FrameSpikeRing::default();
    let passes = [
        ("late", 8_000_000, 11_000_000),
        ("early", 1_000_000, 4_000_000),
        ("bridge", 3_000_000, 9_000_000),
        ("nested", 2_000_000, 10_000_000),
        ("adjacent", 11_000_000, 12_000_000),
        ("empty", 4_000_000, 4_000_000),
        ("cover", 0, 13_000_000),
        ("duplicate", 0, 13_000_000),
    ];
    ring.record_slot(2, &passes, TimerSource::GpuBoundary, 13.0, 0, &mut spikes)
        .unwrap();
    assert_eq!(
        ring.last_passes
            .iter()
            .map(|p| (p.raw_span_ms, p.marginal_added_ms, p.overlapped))
            .collect::<Vec<_>>(),
        [
            (3.0, 3.0, false),
            (3.0, 3.0, false),
            (6.0, 4.0, true),
            (8.0, 0.0, true),
            (1.0, 1.0, false),
            (0.0, 0.0, false),
            (13.0, 2.0, true),
            (13.0, 0.0, true),
        ]
    );
    assert_eq!(
        ring.last_passes
            .iter()
            .map(|p| p.marginal_added_ms)
            .sum::<f64>(),
        13.0
    );
    assert_eq!(ring.last_union_ms, 13.0);
    assert!(ring.gpu_budget_pass(13.0));
    assert!(spikes.entries().is_empty());
    ring.record_slot(0, &passes[..2], TimerSource::Proxy, 7.0, 1, &mut spikes)
        .unwrap();
    assert_eq!(ring.last_union_ms, 6.0);
    assert!(!ring.gpu_budget_pass(7.0));
    assert_eq!(ring.slot_passes(2).unwrap().len(), 8);
    assert_eq!(ring.slot_passes(0).unwrap().len(), 2);
    assert!(ring
        .record_slot(3, &passes, TimerSource::GpuBoundary, 20.0, 2, &mut spikes)
        .is_err());
    assert!(ring
        .record_slot(
            1,
            &[passes[0]; 9],
            TimerSource::GpuBoundary,
            20.0,
            2,
            &mut spikes
        )
        .is_err());
    assert!(ring
        .record_slot(
            1,
            &[("bad", 3, 2)],
            TimerSource::GpuBoundary,
            20.0,
            2,
            &mut spikes
        )
        .is_err());
    assert!(!ring.gpu_budget_pass(20.0));
    assert_eq!(ring.slots_filled, 2);
}

#[test]
fn drs_spikes_evict_oldest_and_charge_only_uncovered_time() {
    let mut ring = GpuTimestampRing::new();
    let mut spikes = FrameSpikeRing::default();
    let passes = [("first", 0, 5_000_000), ("second", 0, 7_000_000)];
    for frame in 0..100 {
        ring.record_slot(
            frame as usize % 3,
            &passes,
            TimerSource::GpuBoundary,
            6.0,
            frame,
            &mut spikes,
        )
        .unwrap();
    }
    assert_eq!(spikes.capacity(), 32);
    assert_eq!(spikes.entries().len(), 32);
    for (i, spike) in spikes.entries().iter().enumerate() {
        assert_eq!(spike.frame_index, i as u64 + 68);
        assert_eq!(spike.frame_ms, 7.0);
        assert_eq!(spike.over_budget_ms, 1.0);
        assert_eq!(spike.top_pass_name, "first");
        assert_eq!(spike.top_pass_ms, 5.0);
    }
    assert_eq!(FrameSpikeRing::new(100).capacity(), 32);
}

#[test]
fn drs_gpu_gates_fail_closed() {
    let metadata = BenchEnvMetadata {
        load_avg_1m: 1.0,
        cpu_cores: 8,
        busy_host: false,
        aa_noise_pct: -2.0,
        rgba8_fnv1a64: fnv1a64(b"hello"),
        timer_source: TimerSource::GpuBoundary,
    };
    assert_eq!(metadata.rgba8_fnv1a64, 0xa430_d846_80aa_bd0b);
    assert!(metadata.is_valid_gpu_gate());
    assert!(gpu_budget_pass(TimerSource::GpuBoundary, 7.6, 7.6));
    assert!(!gpu_budget_pass(TimerSource::GpuBoundary, 7.61, 7.6));
    for timer_source in [
        TimerSource::Proxy,
        TimerSource::CpuWait,
        TimerSource::Missing,
    ] {
        assert!(!BenchEnvMetadata {
            timer_source,
            ..metadata
        }
        .is_valid_gpu_gate());
        assert!(!gpu_budget_pass(timer_source, 1.0, 7.6));
    }
    assert!(!BenchEnvMetadata {
        busy_host: true,
        ..metadata
    }
    .is_valid_gpu_gate());
    for aa_noise_pct in [-2.01, 2.01, f64::NAN] {
        assert!(!BenchEnvMetadata {
            aa_noise_pct,
            ..metadata
        }
        .is_valid_gpu_gate());
    }
}

#[test]
fn drs_warmup_prioritizes_boot_and_bounds_optional_batches() {
    let mut queue = WarmupQueue::new();
    let expected = [
        "deform",
        "depth_prepass",
        "pbr_opaque",
        "organic_skin",
        "organic_fur_base",
        "organic_card",
        "organic_card_core",
        "ui_scene",
    ];
    assert_eq!(BOOT_CRITICAL_PIPELINES, expected);
    register_boot_pipeline(&mut queue, "extra", 8);
    register_boot_pipeline(&mut queue, "extra", 0);
    for (priority, name) in ["post", "fx", "blur", "bloom"].into_iter().enumerate() {
        queue.register_optional_pipeline(name, priority as u8);
    }
    assert_eq!(
        queue.progress(),
        WarmupProgress {
            ready_boot: 0,
            total_boot: 9,
            ready_optional: 0,
            total_optional: 4
        }
    );
    for name in expected.into_iter().chain(["extra"]) {
        assert!(!queue.progress().boot_complete());
        assert!(queue.step_optional_warmup(2).is_empty());
        assert_eq!(queue.step_boot_warmup(), Some(name));
    }
    assert!(queue.progress().boot_complete());
    assert_eq!(queue.step_boot_warmup(), None);
    let mut step = |budget| {
        queue
            .step_optional_warmup(budget)
            .iter()
            .map(|e| e.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(step(0), ["post"]);
    assert_eq!(step(9), ["fx", "blur"]);
    assert_eq!(step(1), ["bloom"]);
    assert!(step(2).is_empty());
    assert_eq!(queue.progress().ready_optional, 4);
}

#[cfg(feature = "native")]
#[test]
fn drs_bundle_replay_invalidates_on_each_key_change_and_uses_pass_boundaries() {
    use strata_render::bundles::{BundleInvalidationKey, EnvBundleCache};

    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let required_features = adapter.features() & wgpu::Features::TIMESTAMP_QUERY;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            required_features,
            ..Default::default()
        },
        None,
    ))
    .unwrap();
    let queries = GpuTimestampQueries::new(&device);
    assert_eq!(queries.is_some(), !required_features.is_empty());
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let mut encoder = device.create_command_encoder(&Default::default());
    drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: None,
        timestamp_writes: queries.as_ref().and_then(|q| q.compute_writes(2, 0)),
    }));
    let mut cache = EnvBundleCache::new();
    let initial = BundleInvalidationKey {
        surface_size: [1, 1],
        device_gen: 0,
        scene_gen: 0,
    };
    let resized = BundleInvalidationKey {
        surface_size: [2, 1],
        ..initial
    };
    let recovered = BundleInvalidationKey {
        device_gen: 1,
        ..resized
    };
    let changed = BundleInvalidationKey {
        scene_gen: 1,
        ..recovered
    };
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations::default(),
            })],
            timestamp_writes: queries.as_ref().and_then(|q| q.render_writes(2, 1)),
            ..Default::default()
        });
        for key in [initial, resized, recovered, changed] {
            assert!(cache.needs_rerecord(key));
            assert!(!cache.replay(&mut pass));
            let bundle = device
                .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    color_formats: &[Some(format)],
                    sample_count: 1,
                    ..Default::default()
                })
                .finish(&Default::default());
            cache.store(key, bundle);
            assert!(!cache.needs_rerecord(key));
            assert!(cache.replay(&mut pass));
        }
    }
    assert_eq!(cache.generation(), 3);
    if let Some(queries) = queries {
        assert!(queries.render_writes(3, 0).is_none());
        assert!(queries.compute_writes(0, 8).is_none());
        let last = queries.render_writes(2, 7).unwrap();
        assert_eq!(last.beginning_of_pass_write_index, Some(46));
        assert_eq!(last.end_of_pass_write_index, Some(47));
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 32,
            usage: wgpu::BufferUsages::QUERY_RESOLVE,
            mapped_at_creation: false,
        });
        queries.resolve_slot(&mut encoder, 2, 2, &buffer).unwrap();
    }
    let submission = queue.submit([encoder.finish()]);
    device.poll(wgpu::Maintain::WaitForSubmissionIndex(submission));
}
