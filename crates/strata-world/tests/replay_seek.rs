//! Seek correctness and 20-minute performance tests for `ReplayTape`.

mod common;

use std::time::Instant;

use common::course;
use strata_world::{
    replay::SeekStats, ExternalEvent, ReplayError, ReplayTape, SceneDoc, TickInputs, World,
};

fn build_inputs(t: u64, jump: u16) -> TickInputs {
    let dir = if (t / 120) % 2 == 0 { 1.0 } else { -1.0 };
    let mut i = TickInputs::new().with_axes([dir, 0.0, 0.0]);
    if t % 90 == 15 {
        i = i.press(jump);
    }
    if t % 300 == 50 {
        i = i.event(ExternalEvent {
            channel: "decision".into(),
            target: Some("actor".into()),
            payload_i64: (t / 300) as i64,
            label: "tick".into(),
            payload_bytes: Vec::new(),
        });
    }
    i
}

fn record_tape(ticks: u64, keyframe_every: u64) -> (ReplayTape, Vec<u64>) {
    let doc = course(-0.3, false);
    record_tape_from_doc(&doc, ticks, keyframe_every)
}

fn record_tape_from_doc(doc: &SceneDoc, ticks: u64, keyframe_every: u64) -> (ReplayTape, Vec<u64>) {
    let mut world = World::from_scene(doc).expect("world");
    let jump = world.action_id("jump").expect("jump action");
    let mut tape = ReplayTape::start(&world, keyframe_every);
    let mut hashes = Vec::with_capacity(ticks as usize + 1);
    hashes.push(world.state_hash());
    for t in 0..ticks {
        let i = build_inputs(t, jump);
        world.step(&i).expect("step");
        tape.record(&i, &world);
        hashes.push(world.state_hash());
    }
    tape.finish(&world);
    (tape, hashes)
}

#[test]
fn seek_edge_ticks_and_out_of_range() {
    let (empty, empty_hashes) = record_tape(0, 10);
    assert_eq!(empty.end_tick(), 0);
    assert_eq!(empty.keyframe_interval(), 10);
    assert_eq!(empty.keyframe_count(), 1);
    assert_eq!(empty.keyframe_ticks(), vec![0]);
    assert_eq!(empty.nearest_keyframe_tick(0), Some(0));
    assert_eq!(empty.nearest_keyframe_tick(1), None);
    let (w0, s0) = empty.seek_with_stats(0).expect("empty seek 0");
    assert_eq!(w0.state_hash(), empty_hashes[0]);
    assert_eq!(
        s0,
        SeekStats {
            target_tick: 0,
            keyframe_tick: 0,
            keyframe_index: 0,
            replayed_ticks: 0,
        }
    );
    assert_eq!(
        empty.seek_with_stats(1).unwrap_err(),
        ReplayError::TickOutOfRange { tick: 1, end: 0 }
    );
    assert_eq!(
        empty.seek(1).unwrap_err(),
        ReplayError::TickOutOfRange { tick: 1, end: 0 }
    );

    let (aligned, aligned_hashes) = record_tape(100, 25);
    assert_eq!(aligned.keyframe_ticks(), vec![0, 25, 50, 75, 100]);
    assert_eq!(aligned.keyframe_count(), 5);
    assert_eq!(aligned.nearest_keyframe_tick(100), Some(100));
    assert_eq!(aligned.nearest_keyframe_tick(101), None);
    let (wend, send) = aligned.seek_with_stats(100).expect("aligned end");
    assert_eq!(wend.state_hash(), aligned_hashes[100]);
    assert_eq!(send.replayed_ticks, 0);
    assert_eq!(send.keyframe_tick, 100);
    assert_eq!(send.keyframe_index, 4);

    let (tape, hashes) = record_tape(137, 50);
    assert_eq!(tape.keyframe_interval(), 50);
    assert_eq!(tape.keyframe_ticks(), vec![0, 50, 100, 137]);
    assert_eq!(tape.keyframe_count(), 4);

    let probes = [
        (0, 0, 0, 0),
        (49, 0, 0, 49),
        (50, 50, 1, 0),
        (99, 50, 1, 49),
        (100, 100, 2, 0),
        (136, 100, 2, 36),
        (137, 137, 3, 0),
    ];
    for (tick, kf_tick, kf_idx, replayed) in probes {
        assert_eq!(tape.nearest_keyframe_tick(tick), Some(kf_tick));
        let (w, stats) = tape.seek_with_stats(tick).expect("seek_with_stats");
        assert_eq!(w.tick(), tick);
        assert_eq!(w.state_hash(), hashes[tick as usize]);
        assert_eq!(
            tape.seek(tick).expect("seek").state_hash(),
            hashes[tick as usize]
        );
        assert_eq!(
            stats,
            SeekStats {
                target_tick: tick,
                keyframe_tick: kf_tick,
                keyframe_index: kf_idx,
                replayed_ticks: replayed,
            }
        );
    }

    assert_eq!(tape.nearest_keyframe_tick(138), None);
    assert_eq!(
        tape.seek_with_stats(138).unwrap_err(),
        ReplayError::TickOutOfRange {
            tick: 138,
            end: 137
        }
    );
}

#[test]
fn seek_with_stats_matches_binary_search_nearest_keyframe() {
    let (tape, hashes) = record_tape(185, 30);
    let kf_ticks = tape.keyframe_ticks();
    assert_eq!(kf_ticks, vec![0, 30, 60, 90, 120, 150, 180, 185]);
    assert_eq!(tape.keyframe_count(), kf_ticks.len());

    for tick in 0..=tape.end_tick() {
        let expected_idx = kf_ticks
            .iter()
            .rposition(|&kf| kf <= tick)
            .expect("keyframe at or before tick");
        let expected_kf = kf_ticks[expected_idx];
        assert_eq!(tape.nearest_keyframe_tick(tick), Some(expected_kf));
        let (w, stats) = tape.seek_with_stats(tick).expect("seek_with_stats");
        assert_eq!(w.state_hash(), hashes[tick as usize]);
        assert_eq!(stats.target_tick, tick);
        assert_eq!(stats.keyframe_tick, expected_kf);
        assert_eq!(stats.keyframe_index, expected_idx);
        assert_eq!(stats.replayed_ticks, tick - expected_kf);
    }
}

#[test]
fn seek_from_forward_fast_path_and_backward_restore_match_seek() {
    let (mut tape, hashes) = record_tape(260, 100);
    let (mut world, _) = tape.seek_with_stats(120).expect("initial seek");
    assert_eq!(world.tick(), 120);

    let same = tape.seek_from(&mut world, 120).expect("same tick");
    assert_eq!(
        same,
        SeekStats {
            target_tick: 120,
            keyframe_tick: 120,
            keyframe_index: 1,
            replayed_ticks: 0,
        }
    );
    assert_eq!(world.state_hash(), hashes[120]);

    let fwd_fast = tape.seek_from(&mut world, 175).expect("forward fast path");
    assert_eq!(
        fwd_fast,
        SeekStats {
            target_tick: 175,
            keyframe_tick: 120,
            keyframe_index: 1,
            replayed_ticks: 55,
        }
    );
    assert_eq!(world.state_hash(), hashes[175]);

    let fwd_cross = tape.seek_from(&mut world, 240).expect("forward across kf");
    assert_eq!(
        fwd_cross,
        SeekStats {
            target_tick: 240,
            keyframe_tick: 200,
            keyframe_index: 2,
            replayed_ticks: 40,
        }
    );
    assert_eq!(world.state_hash(), hashes[240]);

    let backward = tape.seek_from(&mut world, 150).expect("backward seek");
    assert_eq!(
        backward,
        SeekStats {
            target_tick: 150,
            keyframe_tick: 100,
            keyframe_index: 1,
            replayed_ticks: 50,
        }
    );
    assert_eq!(world.state_hash(), hashes[150]);

    let err = tape.seek_from(&mut world, 261).unwrap_err();
    assert_eq!(
        err,
        ReplayError::TickOutOfRange {
            tick: 261,
            end: 260
        }
    );
    assert_eq!(world.tick(), 150);
    assert_eq!(world.state_hash(), hashes[150]);

    let mut foreign = World::from_scene(&course(0.4, true)).expect("foreign world");
    let jump = foreign.action_id("jump").expect("jump");
    for t in 0..150 {
        foreign.step(&build_inputs(t, jump)).expect("foreign step");
    }
    assert_eq!(foreign.tick(), 150);
    assert_ne!(foreign.state_hash(), hashes[150]);
    let repaired = tape
        .seek_from(&mut foreign, 175)
        .expect("repair from foreign");
    assert_eq!(
        repaired,
        SeekStats {
            target_tick: 175,
            keyframe_tick: 100,
            keyframe_index: 1,
            replayed_ticks: 75,
        }
    );
    assert_eq!(foreign.state_hash(), hashes[175]);

    let mut foreign_same_tick =
        World::from_scene(&course(0.4, true)).expect("foreign world same tick");
    let jump_same = foreign_same_tick.action_id("jump").expect("jump");
    for t in 0..150 {
        foreign_same_tick
            .step(&build_inputs(t, jump_same))
            .expect("foreign step");
    }
    assert_eq!(foreign_same_tick.tick(), 150);
    assert_ne!(foreign_same_tick.state_hash(), hashes[150]);
    let repaired_same = tape
        .seek_from(&mut foreign_same_tick, 150)
        .expect("repair same tick");
    assert_eq!(
        repaired_same,
        SeekStats {
            target_tick: 150,
            keyframe_tick: 100,
            keyframe_index: 1,
            replayed_ticks: 50,
        }
    );
    assert_eq!(foreign_same_tick.state_hash(), hashes[150]);

    let (mut ok_world, _) = tape.seek_with_stats(120).expect("seek 120");
    tape.frame_mut(135).expect("frame 135").axes[0] *= -1.0;
    let desync = tape.seek_from(&mut ok_world, 150).unwrap_err();
    assert!(
        matches!(desync, ReplayError::Desync { tick: 136, .. }),
        "expected desync at 136, got {desync:?}"
    );
}

#[test]
fn seek_detects_tampered_frame_desync() {
    let (mut tape, hashes) = record_tape(220, 100);
    assert_eq!(
        tape.seek(200).expect("before tamper").state_hash(),
        hashes[200]
    );

    let frame = tape.frame_mut(142).expect("frame 142");
    frame.axes[0] = -frame.axes[0];

    let err_seek = tape.seek(180).unwrap_err();
    let err_stats = tape.seek_with_stats(180).unwrap_err();
    assert!(
        matches!(err_seek, ReplayError::Desync { tick: 143, .. }),
        "expected desync at 143, got {err_seek:?}"
    );
    assert_eq!(err_seek, err_stats);

    let (mut w, _) = tape.seek_with_stats(120).expect("seek 120");
    let err_from = tape.seek_from(&mut w, 180).unwrap_err();
    assert_eq!(err_from, err_seek);
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

#[test]
#[ignore]
fn bench_seek_20_min_replay_under_250ms() {
    const TOTAL_TICKS: u64 = 72_000;
    const KEYFRAME_EVERY: u64 = 600;

    let (tape, hashes) = record_tape(TOTAL_TICKS, KEYFRAME_EVERY);
    assert_eq!(tape.end_tick(), TOTAL_TICKS);
    assert_eq!(tape.keyframe_count(), 121);

    let mut targets = Vec::with_capacity(50);
    targets.extend_from_slice(&[
        0, 1, 599, 600, 1_199, 12_599, 24_599, 35_999, 36_000, 36_599, 48_599, 60_599, 71_399,
        71_400, 71_999, 72_000,
    ]);
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    while targets.len() < 50 {
        targets.push(xorshift64(&mut rng) % (TOTAL_TICKS + 1));
    }
    assert_eq!(targets.len(), 50);

    let mut samples_ms = Vec::with_capacity(targets.len());
    for &tick in &targets {
        let start = Instant::now();
        let (world, stats) = tape.seek_with_stats(tick).expect("seek_with_stats");
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0;
        assert_eq!(world.tick(), tick);
        assert_eq!(world.state_hash(), hashes[tick as usize]);
        assert_eq!(stats.target_tick, tick);
        assert_eq!(stats.replayed_ticks, tick - stats.keyframe_tick);
        assert!(stats.replayed_ticks < KEYFRAME_EVERY);
        samples_ms.push(elapsed_ms);
    }

    samples_ms.sort_by(f64::total_cmp);
    let p50 = samples_ms[samples_ms.len() * 50 / 100];
    let p99 = samples_ms[(samples_ms.len() * 99 / 100).min(samples_ms.len() - 1)];
    let max = *samples_ms.last().expect("samples");
    println!(
        "20-min replay seek ({} ticks, kf {}, {} seeks): p50={:.3} ms p99={:.3} ms max={:.3} ms",
        TOTAL_TICKS,
        KEYFRAME_EVERY,
        samples_ms.len(),
        p50,
        p99,
        max
    );
    assert!(
        max <= 250.0,
        "max seek latency {max:.3} ms exceeded 250.0 ms"
    );
}
