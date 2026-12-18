use std::collections::{BTreeMap, BTreeSet};

use strata_core::{Bitboard64, Planar8x8};
use strata_net::codec4::{
    angle_error_rad, decode_burst, decode_burst_8b, decode_escape_pose, decode_occupancy_abs,
    decode_simulcast_slice, decode_strace1, encode_burst, encode_burst_8b, encode_escape_pose,
    encode_occupancy_abs, encode_simulcast_slice, encode_strace1, epsilon_m, pack_heat_bins_16,
    pack_part_damage, unpack_heat_bins_16, unpack_part_damage, BodyStateSample, Codec4Datagram,
    Codec4Error, Codec4Session, Codec4TickInput, SimulcastLayerKind, SimulcastLayerRecord,
    StraceBodySample, StraceBurst, StraceFile, StraceHeader, StraceOccupancy, StracePartDamage,
    StraceTick, CODEC4_DIRTY_AIM, CODEC4_DIRTY_POSE, CODEC4_FLAG_ESCAPE, CODEC4_FLAG_GROUNDED,
    CODEC4_LAYER_MASK, CODEC4_LAYER_SHIFT, CODEC4_OCCUPANCY_ABS_LEN, SIMULCAST_L0_RECORD_LEN,
    SIMULCAST_RECORD_LEN,
};
use strata_net::wire_v2::{DownlinkRepairHeader, V2_MAX_PLAINTEXT_LEN};

#[test]
fn strace1_roundtrip_and_malformed_rejection() {
    let file = StraceFile {
        header: StraceHeader {
            tick_rate: 60,
            body_count: 2,
        },
        ticks: vec![
            StraceTick {
                tick: 1,
                bodies: vec![
                    StraceBodySample {
                        x: 12.5,
                        y: 1.25,
                        z: -44.75,
                        vx: 3.5,
                        vz: -1.25,
                        yaw: 0.75,
                        pitch: -0.15,
                        grounded: 1,
                    },
                    StraceBodySample {
                        x: -200.0,
                        y: 4.5,
                        z: 180.25,
                        vx: 0.0,
                        vz: 5.0,
                        yaw: -1.8,
                        pitch: 0.25,
                        grounded: 0,
                    },
                ],
                part_damage: vec![StracePartDamage {
                    body: 1,
                    mask: 0x0a55_1234,
                }],
                bursts: vec![StraceBurst {
                    origin: 0,
                    seed: 0xdead_beef,
                    class: 3,
                    count: 12,
                    yaw: 1.2,
                    pitch: -0.05,
                }],
                occupancy: vec![StraceOccupancy {
                    structure: 77,
                    bits: 0xffff_00ff_55aa_00ff,
                }],
            },
            StraceTick {
                tick: 2,
                bodies: vec![
                    StraceBodySample {
                        x: 12.56,
                        y: 1.25,
                        z: -44.77,
                        vx: 3.5,
                        vz: -1.25,
                        yaw: 0.76,
                        pitch: -0.14,
                        grounded: 1,
                    },
                    StraceBodySample {
                        x: -200.0,
                        y: 4.4,
                        z: 180.33,
                        vx: 0.0,
                        vz: 5.0,
                        yaw: -1.8,
                        pitch: 0.25,
                        grounded: 0,
                    },
                ],
                part_damage: vec![],
                bursts: vec![],
                occupancy: vec![],
            },
        ],
    };

    let bytes = encode_strace1(&file);
    let decoded = decode_strace1(&bytes).unwrap();
    assert_eq!(decoded, file);

    let mut bad_magic = bytes.clone();
    bad_magic[0] = b'X';
    assert_eq!(decode_strace1(&bad_magic), Err(Codec4Error::BadMagic));

    assert_eq!(
        decode_strace1(&bytes[..bytes.len() - 3]),
        Err(Codec4Error::Truncated)
    );

    let mut bad_float = bytes.clone();
    bad_float[20..24].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
    assert_eq!(decode_strace1(&bad_float), Err(Codec4Error::InvalidField));

    let mut bad_grounded = bytes.clone();
    bad_grounded[20 + 28] = 2;
    assert_eq!(
        decode_strace1(&bad_grounded),
        Err(Codec4Error::InvalidField)
    );

    let mut bad_body_idx = file.clone();
    bad_body_idx.ticks[0].part_damage[0].body = 2;
    let bad_idx_bytes = encode_strace1(&bad_body_idx);
    assert_eq!(
        decode_strace1(&bad_idx_bytes),
        Err(Codec4Error::InvalidField)
    );

    let mut zero_rate = file;
    zero_rate.header.tick_rate = 0;
    assert_eq!(
        decode_strace1(&encode_strace1(&zero_rate)),
        Err(Codec4Error::InvalidField)
    );
}

#[test]
fn adaptive_clock1_epsilon_accuracy_and_resync_convergence() {
    assert!((epsilon_m(0.5) - 0.005).abs() < 1e-6);
    assert!((epsilon_m(10.0) - 0.005).abs() < 1e-6);
    assert!((epsilon_m(100.0) - 0.050).abs() < 1e-6);
    assert!((epsilon_m(240.0) - 0.120).abs() < 1e-6);
    assert!((epsilon_m(500.0) - 0.120).abs() < 1e-6);

    let observer = [0.0f32, 0.0, 0.0];
    let distances = [10.0f32, 50.0, 120.0, 240.0, 400.0];

    let mut sender = Codec4Session::new(30);
    let mut receiver = Codec4Session::new(30);
    let dt_s = 1.0 / 30.0;
    let mut wire = Vec::new();
    let mut updates_per_body = vec![0u32; distances.len()];

    for tick in 1..=90u32 {
        let t = tick as f32 * dt_s;
        let mut bodies = Vec::with_capacity(distances.len());
        for (idx, &d) in distances.iter().enumerate() {
            let phase = t * 1.5 + idx as f32;
            let x = d + 4.0 * t + 0.25 * phase.sin();
            let vx = 4.0 + 0.25 * 1.5 * phase.cos();
            let z = -1.5 * t + 0.20 * (t * 0.9).cos();
            let vz = -1.5 - 0.20 * 0.9 * (t * 0.9).sin();
            let yaw = 0.5 + idx as f32 * 0.2;
            let pitch = -0.1;
            bodies.push((
                idx as u16,
                BodyStateSample {
                    x,
                    y: 1.5,
                    z,
                    vx,
                    vz,
                    yaw,
                    pitch,
                    grounded: true,
                },
            ));
        }

        let input = Codec4TickInput {
            tick,
            dt_s,
            observer_pos: observer,
            bodies: &bodies,
            heat_updates: &[],
            part_updates: &[],
            bursts: &[],
            occupancy: &[],
            force_resync: tick == 90,
        };
        let encoded_len = sender.encode_tick(&input, &mut wire).unwrap();
        assert!(encoded_len <= V2_MAX_PLAINTEXT_LEN);

        let decoded = receiver.decode_tick(dt_s, &wire).unwrap();
        assert_eq!(decoded.tick, tick);
        sender.on_ack(decoded.tick, u32::MAX);

        for &(id, _) in &decoded.bodies {
            updates_per_body[usize::from(id)] += 1;
        }

        for &(id, truth) in &bodies {
            let rx_state = receiver.predictors[&id].last;
            let tx_state = sender.predictors[&id].last;
            assert_eq!(rx_state, tx_state);

            let d = truth.distance_to_point(observer);
            let allowed = epsilon_m(d);
            let err = truth.position_error_m(&rx_state);
            assert!(
                err <= allowed,
                "tick {tick} body {id} at {d:.1}m error {err:.5}m > allowed {allowed:.5}m"
            );
        }
    }

    assert!(sender.grounded_delta_count > 0);
    assert!(sender.escape_pose_count > 0);
    assert!(
        updates_per_body[0] > updates_per_body[3],
        "near body (10m) should update more often than far body (240m): {:?}",
        updates_per_body
    );

    for idx in 0..distances.len() {
        let id = idx as u16;
        assert_eq!(receiver.predictors[&id], sender.predictors[&id]);
    }
}

#[test]
fn lossy_drop_recovery_without_force_resync() {
    let observer = [0.0f32, 0.0, 0.0];
    let dt_s = 1.0 / 30.0;
    let occ_init = Bitboard64::<Planar8x8>::from_bits(0x00ff_0000_0000_ffff);
    let occ_tick10 = Bitboard64::<Planar8x8>::from_bits(0x00ff_0000_0000_0000);
    let occ_tick25 = Bitboard64::<Planar8x8>::from_bits(0x00aa_0055_0000_0000);
    let parts_tick10 = pack_part_damage([0, 1, 2, 3, 1, 0, 2, 1, 0, 0, 3, 1, 2], 7);
    let parts_tick25 = pack_part_damage([1, 2, 3, 3, 2, 1, 2, 1, 1, 0, 3, 2, 3], 14);

    let mut sender = Codec4Session::new(45);
    let mut receiver = Codec4Session::new(45);
    let mut received_ticks = BTreeSet::new();
    let mut highest_rx = 0u32;
    let mut wire = Vec::new();

    let mut x = 10.0f32;
    let mut z = 0.0f32;
    let mut vx = 2.0f32;
    let mut vz = 0.5f32;
    let dropped_ticks: BTreeSet<u32> = [2, 10, 25, 26, 27].into_iter().collect();

    for tick in 1..=60u32 {
        if tick == 10 {
            vx = 7.0;
            vz = -2.5;
        } else if tick >= 20 {
            vx = 4.0 + 0.5 * ((tick as f32) * 0.1).sin();
            vz = -1.0 + 0.4 * ((tick as f32) * 0.12).cos();
        }
        x += vx * dt_s;
        z += vz * dt_s;

        let truth = BodyStateSample {
            x,
            y: 1.0,
            z,
            vx,
            vz,
            yaw: 0.4,
            pitch: -0.05,
            grounded: true,
        };
        let occ_slice: &[(u16, Bitboard64<Planar8x8>)] = match tick {
            1 => &[(19, occ_init)],
            10 => &[(19, occ_tick10)],
            25 => &[(19, occ_tick25)],
            _ => &[],
        };
        let parts_slice: &[(u16, u32)] = match tick {
            10 => &[(0, parts_tick10)],
            25 => &[(0, parts_tick25)],
            _ => &[],
        };

        let input = Codec4TickInput {
            tick,
            dt_s,
            observer_pos: observer,
            bodies: &[(0, truth)],
            heat_updates: &[],
            part_updates: parts_slice,
            bursts: &[],
            occupancy: occ_slice,
            force_resync: false,
        };
        sender.encode_tick(&input, &mut wire).unwrap();

        if dropped_ticks.contains(&tick) {
            continue;
        }

        let decoded = receiver.decode_tick(dt_s, &wire).unwrap();
        assert_eq!(decoded.tick, tick);
        received_ticks.insert(tick);
        if tick > highest_rx {
            highest_rx = tick;
        }
        let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(highest_rx, 1, |t| {
            received_ticks.contains(&t)
        });
        sender.on_ack(highest_rx, ack_mask);

        let rx_pose = receiver.predictors[&0].last;
        let eps = epsilon_m(truth.distance_to_point(observer));
        let err = truth.position_error_m(&rx_pose);
        assert!(
            err <= eps,
            "tick {tick}: lossy recovery err={err:.5}m > eps={eps:.5}m"
        );
        if (11..25).contains(&tick) {
            assert_eq!(receiver.occupancy[&19], occ_tick10);
            assert_eq!(receiver.predictors[&0].part_mask, parts_tick10);
        }
        if tick >= 28 {
            assert_eq!(receiver.occupancy[&19], occ_tick25);
            assert_eq!(receiver.predictors[&0].part_mask, parts_tick25);
        }
    }
    assert!(sender.grounded_delta_count > 0);

    let mut no_ack_tx = Codec4Session::new(30);
    let mut no_ack_rx = Codec4Session::new(30);
    let mut x2 = 12.0f32;
    let mut vx2 = 2.0f32;
    for tick in 1..=30u32 {
        if tick == 10 {
            vx2 = 6.5;
        }
        x2 += vx2 * dt_s;
        let truth = BodyStateSample {
            x: x2,
            y: 0.0,
            z: 0.0,
            vx: vx2,
            vz: 0.0,
            yaw: 0.2,
            pitch: 0.0,
            grounded: true,
        };
        let occ_slice: &[(u16, Bitboard64<Planar8x8>)] = match tick {
            1 => &[(19, occ_init)],
            10 => &[(19, occ_tick10)],
            _ => &[],
        };
        let input = Codec4TickInput {
            tick,
            dt_s,
            observer_pos: observer,
            bodies: &[(0, truth)],
            heat_updates: &[],
            part_updates: &[],
            bursts: &[],
            occupancy: occ_slice,
            force_resync: false,
        };
        no_ack_tx.encode_tick(&input, &mut wire).unwrap();
        if tick == 2 || tick == 10 {
            continue;
        }
        no_ack_rx.decode_tick(dt_s, &wire).unwrap();
        let rx_pose = no_ack_rx.predictors[&0].last;
        let eps = epsilon_m(truth.distance_to_point(observer));
        let err = truth.position_error_m(&rx_pose);
        assert!(err <= eps, "no-ack tick {tick}: err={err:.5}m > eps={eps:.5}m");
        if tick >= 11 {
            assert_eq!(no_ack_rx.occupancy[&19], occ_tick10);
        }
    }
}

#[test]
fn strace1_decoded_codec4_roundtrip_under_lossy_acks() {
    let tick_rate = 30u32;
    let dt_s = 1.0 / (tick_rate as f32);
    let observer = [0.0f32, 0.0, 0.0];

    let mut ticks = Vec::new();
    let mut truth_parts: BTreeMap<u16, u32> = BTreeMap::new();
    let mut truth_occ: BTreeMap<u16, Bitboard64<Planar8x8>> = BTreeMap::new();

    let mut b0_x = 12.0f32;
    let mut b0_z = -3.0f32;
    let mut b0_vx = 3.0f32;
    let mut b0_vz = 1.0f32;

    for tick in 1..=60u32 {
        let t = (tick as f32) * dt_s;
        if tick == 15 {
            b0_vx = 10.5;
            b0_vz = -3.0;
        } else if tick == 35 {
            b0_vx = 2.0;
            b0_vz = 2.5;
        }
        b0_x += b0_vx * dt_s;
        b0_z += b0_vz * dt_s;

        let b0 = StraceBodySample {
            x: b0_x,
            y: 1.0,
            z: b0_z,
            vx: b0_vx,
            vz: b0_vz,
            yaw: 0.3 + 0.05 * t,
            pitch: -0.05,
            grounded: 1,
        };
        let b1 = StraceBodySample {
            x: 80.0 + 3.0 * t + 0.4 * (t * 1.1).sin(),
            y: 2.0,
            z: -20.0 + 1.5 * t,
            vx: 3.0 + 0.4 * 1.1 * (t * 1.1).cos(),
            vz: 1.5,
            yaw: -0.9 + 0.02 * t,
            pitch: 0.1,
            grounded: 1,
        };
        let airborne = (20..=30).contains(&tick);
        let jump_phase = if airborne {
            ((tick - 20) as f32) / 10.0
        } else {
            0.0
        };
        let b2 = StraceBodySample {
            x: 38.0 + 2.5 * t,
            y: if airborne {
                1.5 + 4.0 * jump_phase * (1.0 - jump_phase)
            } else {
                1.5
            },
            z: 14.0 - 1.2 * t,
            vx: 2.5,
            vz: -1.2,
            yaw: 1.4,
            pitch: if airborne { -0.25 } else { 0.0 },
            grounded: u8::from(!airborne),
        };
        let b3 = StraceBodySample {
            x: 260.0 + 2.0 * t,
            y: 0.5,
            z: -90.0 + 0.8 * t,
            vx: 2.0,
            vz: 0.8,
            yaw: -2.1,
            pitch: 0.05,
            grounded: 1,
        };

        let mut part_damage = Vec::new();
        if tick == 14 {
            let m = pack_part_damage([0, 1, 1, 2, 0, 0, 1, 0, 0, 0, 0, 0, 1], 1);
            part_damage.push(StracePartDamage { body: 0, mask: m });
        } else if tick == 22 {
            let m = pack_part_damage([1, 2, 2, 3, 1, 0, 2, 1, 0, 0, 1, 1, 2], 2);
            part_damage.push(StracePartDamage { body: 2, mask: m });
        }

        let mut bursts = Vec::new();
        if tick == 18 || tick == 41 {
            bursts.push(StraceBurst {
                origin: 0,
                seed: 0x1020_3000 + tick,
                class: 4,
                count: 16,
                yaw: 0.65,
                pitch: -0.08,
            });
        }

        let mut occupancy = Vec::new();
        if tick == 1 {
            occupancy.push(StraceOccupancy {
                structure: 7,
                bits: u64::MAX,
            });
        } else if tick == 22 {
            occupancy.push(StraceOccupancy {
                structure: 7,
                bits: 0xffff_ff00_00ff_ffff,
            });
        } else if tick == 45 {
            occupancy.push(StraceOccupancy {
                structure: 7,
                bits: 0xff00_ff00_00ff_00ff,
            });
        }

        ticks.push(StraceTick {
            tick,
            bodies: vec![b0, b1, b2, b3],
            part_damage,
            bursts,
            occupancy,
        });
    }

    let file = StraceFile {
        header: StraceHeader {
            tick_rate,
            body_count: 4,
        },
        ticks,
    };
    let encoded_trace = encode_strace1(&file);
    let decoded_trace = decode_strace1(&encoded_trace).unwrap();
    assert_eq!(decoded_trace, file);

    let mut sender = Codec4Session::new(25);
    let mut receiver = Codec4Session::new(25);
    let mut rx_ticks = BTreeSet::new();
    let mut highest_rx = 0u32;
    let mut wire = Vec::new();

    for frame in &decoded_trace.ticks {
        for dmg in &frame.part_damage {
            truth_parts.insert(dmg.body, dmg.mask);
        }
        for occ in &frame.occupancy {
            truth_occ.insert(occ.structure, Bitboard64::<Planar8x8>::from_bits(occ.bits));
        }

        let body_pairs: Vec<(u16, BodyStateSample)> = frame
            .bodies
            .iter()
            .enumerate()
            .map(|(i, &b)| (i as u16, BodyStateSample::from(b)))
            .collect();
        let part_pairs: Vec<(u16, u32)> = frame
            .part_damage
            .iter()
            .map(|d| (d.body, d.mask))
            .collect();
        let occ_pairs: Vec<(u16, Bitboard64<Planar8x8>)> = frame
            .occupancy
            .iter()
            .map(|o| (o.structure, Bitboard64::<Planar8x8>::from_bits(o.bits)))
            .collect();

        let input = Codec4TickInput {
            tick: frame.tick,
            dt_s,
            observer_pos: observer,
            bodies: &body_pairs,
            heat_updates: &[],
            part_updates: &part_pairs,
            bursts: &frame.bursts,
            occupancy: &occ_pairs,
            force_resync: false,
        };
        let len = sender.encode_tick(&input, &mut wire).unwrap();
        assert!(len <= V2_MAX_PLAINTEXT_LEN);

        let drop_pkt = (frame.tick % 11 == 3) || frame.tick == 22 || frame.tick == 23;
        if drop_pkt {
            continue;
        }

        let dec = receiver.decode_tick(dt_s, &wire).unwrap();
        assert_eq!(dec.tick, frame.tick);
        rx_ticks.insert(frame.tick);
        if frame.tick > highest_rx {
            highest_rx = frame.tick;
        }
        let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(highest_rx, 1, |t| {
            rx_ticks.contains(&t)
        });
        sender.on_ack(highest_rx, ack_mask);

        for &(id, truth) in &body_pairs {
            let rx_pose = receiver.predictors[&id].last;
            let eps = epsilon_m(truth.distance_to_point(observer));
            let err = truth.position_error_m(&rx_pose);
            assert!(
                err <= eps,
                "STRACE1 tick {} body {id} err={err:.5}m > eps={eps:.5}m",
                frame.tick
            );
        }

        assert_eq!(dec.bursts.len(), frame.bursts.len());
        for (got, want) in dec.bursts.iter().zip(frame.bursts.iter()) {
            assert_eq!(got.origin, want.origin);
            assert_eq!(got.seed, want.seed);
            assert_eq!(got.class, want.class);
            assert_eq!(got.count, want.count);
            assert!(angle_error_rad(got.yaw, want.yaw) < 0.002);
            assert!((got.pitch - want.pitch).abs() < 0.002);
        }

        for (&body_id, &want_mask) in &truth_parts {
            assert_eq!(receiver.predictors[&body_id].part_mask, want_mask);
        }
        for (&sid, &want_bb) in &truth_occ {
            assert_eq!(receiver.occupancy[&sid], want_bb);
        }
    }
    assert!(sender.grounded_delta_count > 0);
}

#[test]
fn clock2_clock3_clock4_plan_wire_layout_and_decode() {
    let heat4 = [0u8, 5, 11, 15];
    assert_eq!(unpack_heat_bins_16(pack_heat_bins_16(heat4)), heat4);

    let part_states = [0u8, 1, 2, 3, 0, 2, 1, 3, 2, 0, 1, 3, 2];
    let packed_parts = pack_part_damage(part_states, 45);
    let (unpacked_states, unpacked_seq) = unpack_part_damage(packed_parts);
    assert_eq!(unpacked_states, part_states);
    assert_eq!(unpacked_seq, 45);

    let edge_body = BodyStateSample {
        x: -1040.124,
        y: 12.345,
        z: 1041.876,
        vx: -18.4,
        vz: 19.2,
        yaw: 2.35,
        pitch: 0.0,
        grounded: false,
    };
    let esc_bytes = encode_escape_pose(&edge_body);
    assert_eq!(esc_bytes.len(), 10);
    let esc_dec = decode_escape_pose(&esc_bytes, false);
    assert!((esc_dec.x - edge_body.x).abs() <= 0.001 + 1e-5);
    assert!((esc_dec.z - edge_body.z).abs() <= 0.001 + 1e-5);
    assert!((esc_dec.y - edge_body.y).abs() <= 0.0025 + 1e-5);
    assert!((esc_dec.vx - edge_body.vx).abs() <= 0.08 + 1e-4);
    assert!((esc_dec.vz - edge_body.vz).abs() <= 0.08 + 1e-4);
    assert!(angle_error_rad(esc_dec.yaw, edge_body.yaw) <= 0.015);
    assert!(edge_body.position_error_m(&esc_dec) <= 0.003);

    let compact_burst = StraceBurst {
        origin: 511,
        seed: 0xBEEF,
        class: 7,
        count: 24,
        yaw: 1.25,
        pitch: -0.35,
    };
    let raw8 = encode_burst_8b(&compact_burst);
    assert_eq!(raw8.len(), 8);
    let dec8 = decode_burst_8b(&raw8);
    assert_eq!(dec8.origin, compact_burst.origin);
    assert_eq!(dec8.seed, compact_burst.seed);
    assert_eq!(dec8.class, compact_burst.class);
    assert_eq!(dec8.count, compact_burst.count);
    assert!(angle_error_rad(dec8.yaw, compact_burst.yaw) < 0.002);
    assert!((dec8.pitch - compact_burst.pitch).abs() < 0.002);

    let wide_burst = StraceBurst {
        origin: 1200,
        seed: 0xCAFE_BABE,
        class: 22,
        count: 90,
        yaw: -2.4,
        pitch: 0.72,
    };
    let mut burst_buf = Vec::new();
    encode_burst(&compact_burst, &mut burst_buf);
    assert_eq!(burst_buf.len(), 8);
    let (dec_c, used_c) = decode_burst(&burst_buf).unwrap();
    assert_eq!(used_c, 8);
    assert_eq!(dec_c.seed, compact_burst.seed);

    burst_buf.clear();
    encode_burst(&wide_burst, &mut burst_buf);
    let (dec_w, used_w) = decode_burst(&burst_buf).unwrap();
    assert_eq!(used_w, burst_buf.len());
    assert_eq!(dec_w.origin, wide_burst.origin);
    assert_eq!(dec_w.seed, wide_burst.seed);
    assert_eq!(dec_w.class, wide_burst.class);
    assert_eq!(dec_w.count, wide_burst.count);
    assert!(angle_error_rad(dec_w.yaw, wide_burst.yaw) < 0.002);
    assert!((dec_w.pitch - wide_burst.pitch).abs() < 0.002);

    let mut occ_blast = Bitboard64::<Planar8x8>::full();
    let _ = occ_blast.blast_circle(3, 3, 2);
    let mut occ_buf = Vec::new();
    encode_occupancy_abs(19, occ_blast, &mut occ_buf);
    assert_eq!(occ_buf.len(), CODEC4_OCCUPANCY_ABS_LEN);
    let (sid, decoded_bb, consumed) = decode_occupancy_abs(&occ_buf).unwrap();
    assert_eq!(sid, 19);
    assert_eq!(decoded_bb, occ_blast);
    assert_eq!(consumed, CODEC4_OCCUPANCY_ABS_LEN);

    let mut sender = Codec4Session::new(60);
    let mut receiver = Codec4Session::new(60);
    let body = BodyStateSample {
        x: 15.0,
        y: 2.0,
        z: -8.0,
        vx: 0.0,
        vz: 0.0,
        yaw: 0.5,
        pitch: 0.1,
        grounded: true,
    };
    let mut wire = Vec::new();
    let input = Codec4TickInput {
        tick: 1,
        dt_s: 1.0 / 30.0,
        observer_pos: [0.0, 0.0, 0.0],
        bodies: &[(4, body)],
        heat_updates: &[(4, [1, 7, 11, 15])],
        part_updates: &[(4, packed_parts)],
        bursts: &[compact_burst, wide_burst],
        occupancy: &[(19, occ_blast)],
        force_resync: false,
    };
    sender.encode_tick(&input, &mut wire).unwrap();
    let header_byte = wire[12];
    assert_eq!(
        (header_byte & CODEC4_LAYER_MASK) >> CODEC4_LAYER_SHIFT,
        SimulcastLayerKind::L2 as u8
    );
    assert_ne!(header_byte & CODEC4_FLAG_GROUNDED, 0);
    assert_ne!(header_byte & CODEC4_FLAG_ESCAPE, 0);

    let frame = receiver.decode_tick(1.0 / 30.0, &wire).unwrap();
    sender.on_ack(frame.tick, u32::MAX);
    assert_eq!(frame.heat_updates, vec![(4, [1, 7, 11, 15])]);
    assert_eq!(frame.part_updates, vec![(4, packed_parts)]);
    assert_eq!(frame.bursts.len(), 2);
    assert_eq!(frame.bursts[0].seed, compact_burst.seed);
    assert_eq!(frame.bursts[1].seed, wide_burst.seed);
    assert_eq!(frame.occupancy, vec![(19, occ_blast)]);
    assert_eq!(receiver.predictors[&4].heat_bins, [1, 7, 11, 15]);
    assert_eq!(receiver.predictors[&4].part_mask, packed_parts);
    assert_eq!(receiver.occupancy[&19], occ_blast);

    let mut body_aim_only = body;
    body_aim_only.yaw = 0.85;
    let input2 = Codec4TickInput {
        tick: 2,
        dt_s: 1.0 / 30.0,
        observer_pos: [0.0, 0.0, 0.0],
        bodies: &[(4, body_aim_only)],
        heat_updates: &[],
        part_updates: &[],
        bursts: &[],
        occupancy: &[],
        force_resync: false,
    };
    sender.encode_tick(&input2, &mut wire).unwrap();
    let aim_hdr = wire[12];
    assert_eq!(aim_hdr & CODEC4_DIRTY_POSE, 0);
    assert_eq!(aim_hdr & CODEC4_FLAG_ESCAPE, 0);
    assert_ne!(aim_hdr & CODEC4_DIRTY_AIM, 0);
    receiver.decode_tick(1.0 / 30.0, &wire).unwrap();
    assert!(angle_error_rad(receiver.predictors[&4].last.yaw, 0.85) < 0.002);
}

#[test]
fn simulcast_layers_and_datagram_fit_within_mtu() {
    assert_eq!(SimulcastLayerKind::L2.record_len(), SIMULCAST_RECORD_LEN);
    assert_eq!(SimulcastLayerKind::L1.record_len(), SIMULCAST_RECORD_LEN);
    assert_eq!(SimulcastLayerKind::L0.record_len(), SIMULCAST_L0_RECORD_LEN);

    let mut records_l2 = Vec::new();
    let mut records_l1 = Vec::new();
    let mut records_l0 = Vec::new();

    for i in 0..78u16 {
        let body = BodyStateSample {
            x: -500.0 + f32::from(i) * 12.5,
            y: 3.25 + (f32::from(i) * 0.1),
            z: 450.0 - f32::from(i) * 11.2,
            vx: 2.0,
            vz: -1.0,
            yaw: -1.5 + f32::from(i) * 0.03,
            pitch: 0.1,
            grounded: true,
        };
        let part_damage = pack_part_damage(
            [
                (i & 3) as u8,
                ((i + 1) & 3) as u8,
                ((i + 2) & 3) as u8,
                3,
                0,
                1,
                2,
                3,
                0,
                1,
                2,
                3,
                1,
            ],
            (i & 0x3f) as u8,
        );
        let rel_mask = 0x55aa_0000u32 ^ u32::from(i);
        records_l2.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L2,
            i,
            &body,
            part_damage,
            rel_mask,
        ));
        records_l1.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L1,
            i,
            &body,
            part_damage,
            rel_mask,
        ));
        if i < 61 {
            records_l0.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L0,
                i,
                &body,
                part_damage,
                rel_mask,
            ));
        }
    }

    let mut wire = Vec::new();
    for (kind, recs) in [
        (SimulcastLayerKind::L2, &records_l2),
        (SimulcastLayerKind::L1, &records_l1),
        (SimulcastLayerKind::L0, &records_l0),
    ] {
        let len = encode_simulcast_slice(kind, 999, recs, &mut wire).unwrap();
        assert!(len <= V2_MAX_PLAINTEXT_LEN);
        let (dec_kind, dec_tick, dec_recs) = decode_simulcast_slice(&wire).unwrap();
        assert_eq!(dec_kind, kind);
        assert_eq!(dec_tick, 999);
        assert_eq!(dec_recs, *recs);
        if kind == SimulcastLayerKind::L0 {
            assert_eq!(dec_recs[5].relevance_mask, 0x55aa_0000u32 ^ 5);
        } else {
            assert_eq!(dec_recs[5].relevance_mask, 0);
        }

        let sample_orig = BodyStateSample {
            x: -500.0,
            y: 3.25,
            z: 450.0,
            vx: 0.0,
            vz: 0.0,
            yaw: -1.5,
            pitch: 0.1,
            grounded: true,
        };
        let reconstructed = dec_recs[0].to_body();
        let err = sample_orig.position_error_m(&reconstructed);
        assert!(
            err <= kind.quantum_m(),
            "layer {kind:?} err={err:.5}m > quantum={:.5}m",
            kind.quantum_m()
        );
    }

    let too_many_l2: Vec<SimulcastLayerRecord> = (0..79u16)
        .map(|i| {
            SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L2,
                i,
                &BodyStateSample::default(),
                0,
                0,
            )
        })
        .collect();
    assert_eq!(
        encode_simulcast_slice(SimulcastLayerKind::L2, 1, &too_many_l2, &mut wire),
        Err(Codec4Error::BufferTooSmall)
    );

    let too_many_l0: Vec<SimulcastLayerRecord> = (0..62u16)
        .map(|i| {
            SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L0,
                i,
                &BodyStateSample::default(),
                0,
                1,
            )
        })
        .collect();
    assert_eq!(
        encode_simulcast_slice(SimulcastLayerKind::L0, 1, &too_many_l0, &mut wire),
        Err(Codec4Error::BufferTooSmall)
    );

    let datagram = Codec4Datagram {
        bodies: vec![(
            1,
            BodyStateSample {
                x: 42.125,
                y: 2.5,
                z: -19.75,
                vx: 4.5,
                vz: -2.2,
                yaw: 0.9,
                pitch: -0.2,
                grounded: true,
            },
        )],
        occupancy: vec![(5, Bitboard64::<Planar8x8>::from_bits(0x00ff_ff00_00ff_00ff))],
    };
    datagram.encode(&mut wire).unwrap();
    assert!(wire.len() <= V2_MAX_PLAINTEXT_LEN);
    let dec_dg = Codec4Datagram::decode(&wire).unwrap();
    assert_eq!(dec_dg.occupancy, datagram.occupancy);
    assert_eq!(dec_dg.bodies.len(), 1);
    assert!(dec_dg.bodies[0].1.position_error_m(&datagram.bodies[0].1) < 0.005);
}
