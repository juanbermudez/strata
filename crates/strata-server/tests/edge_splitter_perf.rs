use std::collections::BTreeSet;
use std::time::Instant;

use strata_core::Pcg32;
use strata_net::codec4::{BodyStateSample, SimulcastLayerKind, SimulcastLayerRecord};
use strata_net::wire::MAX_DATAGRAM_LEN;
use strata_net::wire_v2::{open_v2_datagram, NonceDirection, PacketNumberWindow, SessionKeys};
use strata_server::edge::{
    decode_edge_fanout_part, EdgeAoiConfig, EdgeSeatObserver, EdgeSimulcastSplitter,
};

fn body_at(x: f32, y: f32, z: f32) -> BodyStateSample {
    BodyStateSample {
        x,
        y,
        z,
        vx: 1.5,
        vz: -0.75,
        yaw: 0.3,
        pitch: 0.02,
        grounded: true,
    }
}

fn ingest_all_layers(
    splitter: &mut EdgeSimulcastSplitter,
    tick: u32,
    bodies: &[(u16, BodyStateSample, u32)],
) {
    let mut l2 = Vec::with_capacity(bodies.len());
    let mut l1 = Vec::with_capacity(bodies.len());
    let mut l0 = Vec::with_capacity(bodies.len());
    for &(id, ref sample, rel_mask) in bodies {
        l2.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L2,
            id,
            sample,
            u32::from(id),
            0,
        ));
        l1.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L1,
            id,
            sample,
            u32::from(id),
            0,
        ));
        l0.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L0,
            id,
            sample,
            u32::from(id),
            rel_mask,
        ));
    }
    splitter.ingest_layer_records(tick, &l2);
    splitter.ingest_layer_records(tick, &l1);
    splitter.ingest_layer_records(tick, &l0);
}

#[test]
fn aoi_ring_limits_and_single_datagram_guarantee() {
    let cfg = EdgeAoiConfig {
        hydrate_first_packet: false,
        ..EdgeAoiConfig::default()
    };
    assert_eq!(cfg.mid_radius_m, 300.0);
    assert_eq!(cfg.far_period, 10);
    let mut splitter = EdgeSimulcastSplitter::with_aoi_config(128, cfg);
    assert_eq!(splitter.baseline_bytes_per_seat(), 0);

    let mut bodies = Vec::new();
    for id in 0..24u16 {
        bodies.push((id, body_at(5.0 + f32::from(id) * 4.0, 1.0, 0.0), u32::MAX));
    }
    for id in 24..72u16 {
        bodies.push((
            id,
            body_at(125.0 + f32::from(id - 24) * 3.0, 1.0, 0.0),
            u32::MAX,
        ));
    }
    for id in 72..128u16 {
        bodies.push((
            id,
            body_at(380.0 + f32::from(id - 72) * 10.0, 1.0, 0.0),
            u32::MAX,
        ));
    }

    ingest_all_layers(&mut splitter, 10, &bodies);
    let keys = SessionKeys::from_psk(&[0x33u8; 32], &[0x44u8; 16], 100);
    let mut seat = EdgeSeatObserver::new(0, 100, [0.0, 1.0, 0.0], 1, keys.s2c, 2);
    let dgrams = splitter.fanout_datagrams_for_seat(&mut seat).expect("fanout");
    assert_eq!(dgrams.len(), 1);
    assert!(dgrams[0].datagram.len() <= MAX_DATAGRAM_LEN);

    let mut win = PacketNumberWindow::new();
    let mut plain = Vec::new();
    open_v2_datagram(
        &dgrams[0].datagram,
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut win,
        &mut plain,
    )
    .expect("open v2");
    let (tick, part_idx, total_parts, recs) = decode_edge_fanout_part(&plain).expect("decode");
    assert_eq!((tick, part_idx, total_parts), (10, 0, 1));

    let near_ids: Vec<u16> = recs
        .iter()
        .filter(|r| r.layer == SimulcastLayerKind::L2)
        .map(|r| r.body_id)
        .collect();
    let mid_ids: Vec<u16> = recs
        .iter()
        .filter(|r| r.layer == SimulcastLayerKind::L1)
        .map(|r| r.body_id)
        .collect();
    let far_ids: Vec<u16> = recs
        .iter()
        .filter(|r| r.layer == SimulcastLayerKind::L0)
        .map(|r| r.body_id)
        .collect();

    assert_eq!(near_ids.len(), 16);
    assert_eq!(near_ids, (0..16u16).collect::<Vec<_>>());
    assert!(mid_ids.len() <= 16);
    for &id in &mid_ids {
        assert!((24..56).contains(&id), "mid id {id} outside nearest 32");
        assert_eq!((10 + u32::from(id)) % 2, 0);
    }
    assert!(!far_ids.is_empty());
    assert!(far_ids.len() <= cfg.max_far);
    for &id in &far_ids {
        assert!((72..84).contains(&id), "far id {id} outside nearest 12");
        assert_eq!((10 + u32::from(id)) % cfg.far_period, 0);
    }
    assert_eq!(splitter.baseline_bytes_per_seat(), 0);
}

#[test]
fn subrate_cadence_staggering_and_relevance_mask() {
    let cfg = EdgeAoiConfig {
        hydrate_first_packet: false,
        ..EdgeAoiConfig::default()
    };
    let mut splitter = EdgeSimulcastSplitter::with_aoi_config(16, cfg);

    let bodies = vec![
        (1u16, body_at(30.0, 0.0, 0.0), 0b01),
        (2u16, body_at(180.0, 0.0, 0.0), 0b01),
        (3u16, body_at(190.0, 0.0, 0.0), 0b01),
        (4u16, body_at(500.0, 0.0, 0.0), 0b01),
        (5u16, body_at(520.0, 0.0, 0.0), 0b01),
        (6u16, body_at(20.0, 0.0, 0.0), 0b10),
    ];

    let keys = SessionKeys::from_psk(&[0x77u8; 32], &[0x88u8; 16], 200);
    let mut seat = EdgeSeatObserver::new(0, 200, [0.0, 0.0, 0.0], 0b01, keys.s2c, 2);
    let mut win = PacketNumberWindow::new();
    let mut plain = Vec::new();
    let mut out = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut counts = [0u32; 7];

    for tick in 1..=20u32 {
        ingest_all_layers(&mut splitter, tick, &bodies);
        let rec_count = splitter
            .fanout_for_seat_into(&mut seat, &mut out)
            .expect("fanout into");
        assert!(out.len() <= MAX_DATAGRAM_LEN);
        open_v2_datagram(
            &out,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut win,
            &mut plain,
        )
        .expect("open");
        let (dec_tick, _, _, recs) = decode_edge_fanout_part(&plain).expect("decode");
        assert_eq!(dec_tick, tick);
        assert_eq!(recs.len(), rec_count);
        for rec in recs {
            counts[usize::from(rec.body_id)] += 1;
        }
    }

    assert_eq!(counts[1], 20);
    assert_eq!(counts[2], 10);
    assert_eq!(counts[3], 10);
    assert_eq!(counts[4], 2);
    assert_eq!(counts[5], 2);
    assert_eq!(counts[6], 0);
}

#[test]
fn far_ring_not_starved_by_near_crowd() {
    let mut splitter = EdgeSimulcastSplitter::new(16);
    let mut bodies = Vec::new();
    for id in 0..10u16 {
        bodies.push((id, body_at(10.0 + f32::from(id) * 5.0, 1.0, 0.0), u32::MAX));
    }
    for id in 100..106u16 {
        bodies.push((
            id,
            body_at(580.0 + f32::from(id - 100) * 10.0, 1.0, 0.0),
            u32::MAX,
        ));
    }

    let keys = SessionKeys::from_psk(&[0x91u8; 32], &[0xA2u8; 16], 400);
    let mut seat = EdgeSeatObserver::new(0, 400, [0.0, 1.0, 0.0], 1, keys.s2c, 1);
    let mut win = PacketNumberWindow::new();
    let mut plain = Vec::new();
    let mut out = Vec::with_capacity(MAX_DATAGRAM_LEN);

    let mut far_records_after_tick1 = 0u32;
    let mut per_far_body = [0u32; 6];
    let mut distinct_far = BTreeSet::new();
    let mut window_far_records = [0u32; 30];

    for tick in 1..=300u32 {
        ingest_all_layers(&mut splitter, tick, &bodies);
        splitter
            .fanout_for_seat_into(&mut seat, &mut out)
            .expect("fanout into");
        assert!(out.len() <= MAX_DATAGRAM_LEN);
        open_v2_datagram(
            &out,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut win,
            &mut plain,
        )
        .expect("open");
        let (_, _, _, recs) = decode_edge_fanout_part(&plain).expect("decode");
        if tick >= 2 {
            let win_idx = ((tick - 1) / 10) as usize;
            for rec in recs {
                if rec.layer == SimulcastLayerKind::L0 && (100..106).contains(&rec.body_id) {
                    far_records_after_tick1 += 1;
                    per_far_body[usize::from(rec.body_id - 100)] += 1;
                    distinct_far.insert(rec.body_id);
                    window_far_records[win_idx] += 1;
                }
            }
        }
    }

    assert_eq!(distinct_far.len(), 6, "all 6 far bodies must update after tick 1");
    assert!(
        far_records_after_tick1 >= 174,
        "expected continuous 3 Hz L0 updates, got {far_records_after_tick1}"
    );
    for (idx, &count) in per_far_body.iter().enumerate() {
        assert!(
            count >= 29,
            "far body {} received only {} updates over 299 ticks",
            100 + idx,
            count
        );
    }
    for (win_idx, &wcount) in window_far_records.iter().enumerate() {
        assert!(
            wcount > 0,
            "10-tick window {win_idx} received zero far updates"
        );
    }
}

#[test]
fn fanout_round_trip_decodes_all_records_under_1200_bytes() {
    let mut splitter = EdgeSimulcastSplitter::new(16);
    let bodies: Vec<(u16, BodyStateSample, u32)> = (0..12u16)
        .map(|id| (id, body_at(15.0 + f32::from(id) * 40.0, 2.0, 5.0), u32::MAX))
        .collect();
    ingest_all_layers(&mut splitter, 42, &bodies);

    let keys = SessionKeys::from_psk(&[0x55u8; 32], &[0x66u8; 16], 300);
    let mut seats = vec![EdgeSeatObserver::new(0, 300, [0.0, 2.0, 5.0], 1, keys.s2c, 1)];
    let fanout = splitter.fanout_all(&mut seats).expect("fanout all");
    assert_eq!(fanout.len(), 1);
    assert!(fanout[0].datagram.len() <= MAX_DATAGRAM_LEN);

    let mut win = PacketNumberWindow::new();
    let mut plain = Vec::new();
    open_v2_datagram(
        &fanout[0].datagram,
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut win,
        &mut plain,
    )
    .expect("open");
    let (tick, part, total, recs) = decode_edge_fanout_part(&plain).expect("decode");
    assert_eq!((tick, part, total), (42, 0, 1));
    assert_eq!(recs.len(), fanout[0].record_count);
    let unique: BTreeSet<u16> = recs.iter().map(|r| r.body_id).collect();
    assert_eq!(unique.len(), recs.len());
}

fn percentile_f64(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
#[ignore]
fn bench_edge_splitter_128_seats_30hz_release() {
    const SEATS: usize = 128;
    const BODIES: usize = 128;
    const TICKS: u32 = 300;
    const HZ: f64 = 30.0;
    const RUNS: usize = 5;
    const BUDGET_SECS: f64 = (TICKS as f64) / HZ;

    let mut rng = Pcg32::from_seed(0x57A7_A004_E011);
    let mut base_positions = Vec::with_capacity(BODIES);
    for _ in 0..BODIES {
        let x = rng.next_f32() * 2000.0;
        let z = rng.next_f32() * 2000.0;
        let vx = (rng.next_f32() - 0.5) * 8.0;
        let vz = (rng.next_f32() - 0.5) * 8.0;
        base_positions.push((x, z, vx, vz));
    }

    let mut l2_ticks: Vec<Vec<SimulcastLayerRecord>> = Vec::with_capacity(TICKS as usize);
    let mut l1_ticks: Vec<Vec<SimulcastLayerRecord>> = Vec::with_capacity(TICKS as usize);
    let mut l0_ticks: Vec<Vec<SimulcastLayerRecord>> = Vec::with_capacity(TICKS as usize);
    for tick in 1..=TICKS {
        let t_s = f32::from((tick % 600) as u16) / 30.0;
        let mut l2 = Vec::with_capacity(BODIES);
        let mut l1 = Vec::with_capacity(BODIES);
        let mut l0 = Vec::with_capacity(BODIES);
        for (idx, &(bx, bz, vx, vz)) in base_positions.iter().enumerate() {
            let x = (bx + vx * t_s).rem_euclid(2000.0);
            let z = (bz + vz * t_s).rem_euclid(2000.0);
            let sample = BodyStateSample {
                x,
                y: 1.5,
                z,
                vx,
                vz,
                yaw: 0.25,
                pitch: 0.0,
                grounded: true,
            };
            let id = idx as u16;
            l2.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L2,
                id,
                &sample,
                0,
                0,
            ));
            l1.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L1,
                id,
                &sample,
                0,
                0,
            ));
            l0.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L0,
                id,
                &sample,
                0,
                u32::MAX,
            ));
        }
        l2_ticks.push(l2);
        l1_ticks.push(l1);
        l0_ticks.push(l0);
    }

    let mut run_cpu_pct = Vec::with_capacity(RUNS);
    let mut last_seat_kbs = Vec::with_capacity(SEATS);
    let mut global_max_dgram = 0usize;
    let mut errors = 0u64;

    for run in 0..RUNS {
        let mut splitter = EdgeSimulcastSplitter::new(SEATS);
        let mut seats: Vec<EdgeSeatObserver> = (0..SEATS)
            .map(|i| {
                let (bx, bz, _, _) = base_positions[i];
                let keys = SessionKeys::from_psk(&[0x42u8; 32], &[i as u8; 16], 1000 + i as u32);
                EdgeSeatObserver::new(i as u16, 1000 + i as u32, [bx, 1.5, bz], 1, keys.s2c, 1)
            })
            .collect();
        let mut seat_bytes = vec![0u64; SEATS];
        let mut out_buf = Vec::with_capacity(MAX_DATAGRAM_LEN);

        let started = Instant::now();
        for t_idx in 0..(TICKS as usize) {
            let tick = (t_idx as u32) + 1;
            splitter.ingest_layer_records(tick, &l2_ticks[t_idx]);
            splitter.ingest_layer_records(tick, &l1_ticks[t_idx]);
            splitter.ingest_layer_records(tick, &l0_ticks[t_idx]);

            for (s_idx, seat) in seats.iter_mut().enumerate() {
                match splitter.fanout_for_seat_into(seat, &mut out_buf) {
                    Ok(_) => {
                        let len = out_buf.len();
                        seat_bytes[s_idx] += len as u64;
                        if len > global_max_dgram {
                            global_max_dgram = len;
                        }
                    }
                    Err(_) => {
                        errors += 1;
                    }
                }
            }
        }
        let elapsed_s = started.elapsed().as_secs_f64();
        let cpu_pct = (elapsed_s / BUDGET_SECS) * 100.0;
        run_cpu_pct.push(cpu_pct);
        println!(
            "run={} elapsed_ms={:.3} cpu_pct={:.3}%",
            run + 1,
            elapsed_s * 1000.0,
            cpu_pct
        );

        last_seat_kbs = seat_bytes
            .iter()
            .map(|&b| (b as f64) / BUDGET_SECS / 1000.0)
            .collect();
    }

    let mut audit_splitter = EdgeSimulcastSplitter::new(SEATS);
    let mut audit_seats: Vec<(EdgeSeatObserver, PacketNumberWindow)> = (0..SEATS)
        .map(|i| {
            let (bx, bz, _, _) = base_positions[i];
            let keys = SessionKeys::from_psk(&[0x42u8; 32], &[i as u8; 16], 1000 + i as u32);
            (
                EdgeSeatObserver::new(i as u16, 1000 + i as u32, [bx, 1.5, bz], 1, keys.s2c, 1),
                PacketNumberWindow::new(),
            )
        })
        .collect();
    let mut audit_out = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut audit_plain = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut total_far_records = 0u64;
    let mut steady_far_records = 0u64;
    for t_idx in 0..(TICKS as usize) {
        let tick = (t_idx as u32) + 1;
        audit_splitter.ingest_layer_records(tick, &l2_ticks[t_idx]);
        audit_splitter.ingest_layer_records(tick, &l1_ticks[t_idx]);
        audit_splitter.ingest_layer_records(tick, &l0_ticks[t_idx]);
        for (seat, win) in &mut audit_seats {
            match audit_splitter.fanout_for_seat_into(seat, &mut audit_out) {
                Ok(_) => {
                    if open_v2_datagram(
                        &audit_out,
                        NonceDirection::ServerToClient,
                        &seat.tx_key,
                        win,
                        &mut audit_plain,
                    )
                    .is_ok()
                    {
                        match decode_edge_fanout_part(&audit_plain) {
                            Ok((_, _, _, recs)) => {
                                let far_n = recs
                                    .iter()
                                    .filter(|r| r.layer == SimulcastLayerKind::L0)
                                    .count() as u64;
                                total_far_records += far_n;
                                if tick >= 2 {
                                    steady_far_records += far_n;
                                }
                            }
                            Err(_) => errors += 1,
                        }
                    } else {
                        errors += 1;
                    }
                }
                Err(_) => errors += 1,
            }
        }
    }
    let far_per_seat_tick_all = (total_far_records as f64) / ((SEATS as f64) * (TICKS as f64));
    let far_per_seat_tick_steady =
        (steady_far_records as f64) / ((SEATS as f64) * ((TICKS - 1) as f64));

    run_cpu_pct.sort_by(|a, b| a.total_cmp(b));
    last_seat_kbs.sort_by(|a, b| a.total_cmp(b));
    let median_cpu = percentile_f64(&run_cpu_pct, 0.50);
    let min_cpu = run_cpu_pct[0];
    let max_cpu = run_cpu_pct[run_cpu_pct.len() - 1];
    let median_kbs = percentile_f64(&last_seat_kbs, 0.50);
    let p99_kbs = percentile_f64(&last_seat_kbs, 0.99);

    println!(
        "summary median_cpu_pct={:.3}% cpu_range=[{:.3}%, {:.3}%] median_downlink_kbs={:.3} p99_downlink_kbs={:.3} far_records_per_seat_tick={:.3} far_records_steady_per_seat_tick={:.3} max_datagram_bytes={} errors={}",
        median_cpu,
        min_cpu,
        max_cpu,
        median_kbs,
        p99_kbs,
        far_per_seat_tick_all,
        far_per_seat_tick_steady,
        global_max_dgram,
        errors
    );

    assert_eq!(errors, 0);
    assert!(global_max_dgram <= MAX_DATAGRAM_LEN);
    assert!(
        far_per_seat_tick_steady >= 1.0,
        "steady far records/seat/tick {far_per_seat_tick_steady:.3} indicates far-ring starvation"
    );
    assert!(
        median_cpu <= 5.0,
        "median CPU {median_cpu:.3}% exceeded 5.0% gate"
    );
    assert!(
        median_kbs <= 4.7,
        "median downlink {median_kbs:.3} KB/s exceeded 4.7 KB/s target"
    );
    assert!(
        p99_kbs <= 6.0,
        "p99 downlink {p99_kbs:.3} KB/s exceeded 6.0 KB/s gate"
    );
}
