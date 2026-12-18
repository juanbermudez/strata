use std::collections::{BTreeMap, BTreeSet, VecDeque};

use strata_core::{Bitboard64, Pcg32, Planar8x8};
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

#[test]
fn reorder_older_datagram_does_not_corrupt_state() {
    let observer = [0.0f32, 0.0, 0.0];
    let dt_s = 1.0 / 60.0;
    let occ_old = Bitboard64::<Planar8x8>::from_bits(0xaaaa);
    let occ_new = Bitboard64::<Planar8x8>::from_bits(0x5555);
    let parts_old = 0x11u32;
    let parts_new = 0x22u32;
    let heat_old = [1u8, 2, 3, 4];
    let heat_new = [5u8, 6, 7, 8];

    let mut sender = Codec4Session::new(60);
    let mut receiver = Codec4Session::new(60);

    let mut x = 15.0f32;
    let mut z = -4.0f32;
    let mut vx = 3.5f32;
    let mut vz = 1.2f32;

    x += vx * dt_s;
    z += vz * dt_s;
    let body1 = BodyStateSample {
        x,
        y: 1.0,
        z,
        vx,
        vz,
        yaw: 0.4,
        pitch: -0.05,
        grounded: true,
    };
    let mut wire1 = Vec::new();
    sender
        .encode_tick(
            &Codec4TickInput {
                tick: 1,
                dt_s,
                observer_pos: observer,
                bodies: &[(0, body1)],
                heat_updates: &[(0, heat_old)],
                part_updates: &[(0, parts_old)],
                bursts: &[],
                occupancy: &[(1, occ_old)],
                force_resync: false,
            },
            &mut wire1,
        )
        .unwrap();

    vx += 1.5 * dt_s;
    vz -= 0.8 * dt_s;
    x += vx * dt_s;
    z += vz * dt_s;
    let body2 = BodyStateSample {
        x,
        y: 1.0,
        z,
        vx,
        vz,
        yaw: 0.9,
        pitch: 0.15,
        grounded: true,
    };
    let mut wire2 = Vec::new();
    sender
        .encode_tick(
            &Codec4TickInput {
                tick: 2,
                dt_s,
                observer_pos: observer,
                bodies: &[(0, body2)],
                heat_updates: &[(0, heat_new)],
                part_updates: &[(0, parts_new)],
                bursts: &[],
                occupancy: &[(1, occ_new)],
                force_resync: false,
            },
            &mut wire2,
        )
        .unwrap();

    let dec2 = receiver.decode_tick(dt_s, &wire2).unwrap();
    assert_eq!(dec2.tick, 2);
    assert_eq!(receiver.occupancy[&1], occ_new);
    assert_eq!(receiver.predictors[&0].part_mask, parts_new);
    assert_eq!(receiver.predictors[&0].heat_bins, heat_new);

    let dec1 = receiver.decode_tick(dt_s, &wire1).unwrap();
    assert_eq!(dec1.tick, 1);
    assert!(dec1.occupancy.is_empty());
    assert!(dec1.part_updates.is_empty());
    assert!(dec1.heat_updates.is_empty());
    assert_eq!(receiver.occupancy[&1], occ_new);
    assert_eq!(receiver.predictors[&0].part_mask, parts_new);
    assert_eq!(receiver.predictors[&0].heat_bins, heat_new);
    assert!(angle_error_rad(receiver.predictors[&0].last.yaw, body2.yaw) < 0.002);
    assert!(
        body2.position_error_m(&receiver.predictors[&0].last)
            <= epsilon_m(body2.distance_to_point(observer))
    );

    sender.on_ack(2, 0);
    sender.on_ack(1, u32::MAX);
    sender.on_ack(2, u32::MAX);

    let mut wire = Vec::new();
    let mut violations = 0u32;
    for tick in 3..=202u32 {
        let phase = (tick as f32) * dt_s;
        vx = 3.5 + 1.2 * (phase * 1.3).sin();
        vz = 1.2 - 0.9 * (phase * 0.9).cos();
        x += vx * dt_s;
        z += vz * dt_s;
        let truth = BodyStateSample {
            x,
            y: 1.0,
            z,
            vx,
            vz,
            yaw: 0.9,
            pitch: 0.15,
            grounded: true,
        };
        sender
            .encode_tick(
                &Codec4TickInput {
                    tick,
                    dt_s,
                    observer_pos: observer,
                    bodies: &[(0, truth)],
                    heat_updates: &[],
                    part_updates: &[],
                    bursts: &[],
                    occupancy: &[],
                    force_resync: false,
                },
                &mut wire,
            )
            .unwrap();
        let dec = receiver.decode_tick(dt_s, &wire).unwrap();
        assert_eq!(dec.tick, tick);
        sender.on_ack(tick, u32::MAX);

        assert_eq!(receiver.occupancy[&1], occ_new);
        assert_eq!(receiver.predictors[&0].part_mask, parts_new);
        assert_eq!(receiver.predictors[&0].heat_bins, heat_new);

        let err = truth.position_error_m(&receiver.predictors[&0].last);
        let eps = epsilon_m(truth.distance_to_point(observer));
        if err > eps {
            violations += 1;
        }
    }

    assert_eq!(violations, 0);
    assert!(sender.grounded_delta_count > 0);
}

#[test]
fn multi_body_lossy_and_reordered_rtt_converges_within_epsilon() {
    let observer = [0.0f32, 0.0, 0.0];
    let dt_s = 1.0 / 60.0;
    let total_ticks: u32 = 1_500;
    let active_loss_end: u32 = 1_450;

    for &(seed, rtt_ticks) in &[
        (0x5eed_c0de_0004_2026u64, 6u32),
        (0x1234_5678_9abc_def0u64, 6u32),
        (0xdead_beef_cafe_babeu64, 6u32),
        (0x0fed_cba9_8765_4321u64, 20u32),
    ] {
        let mut rng = Pcg32::from_seed(seed);
        let init_dists = [3.0f32, 24.0, 85.0, 190.0, 400.0];
        let mut body_states: Vec<BodyStateSample> = init_dists
            .iter()
            .enumerate()
            .map(|(i, &d)| BodyStateSample {
                x: d,
                y: 1.0 + (i as f32) * 0.5,
                z: (i as f32) * 4.0 - 8.0,
                vx: 1.5 - (i as f32) * 0.3,
                vz: 0.6 + (i as f32) * 0.2,
                yaw: -1.0 + (i as f32) * 0.4,
                pitch: 0.05 * (i as f32) - 0.1,
                grounded: true,
            })
            .collect();
        let mut body_accels = vec![(0.0f32, 0.0f32); init_dists.len()];
        let mut truth_occ: BTreeMap<u16, Bitboard64<Planar8x8>> = (0..3u16)
            .map(|s| (s, Bitboard64::<Planar8x8>::full()))
            .collect();
        let mut truth_parts: BTreeMap<u16, u32> = (0..init_dists.len() as u16)
            .map(|b| (b, 0u32))
            .collect();

        let mut sender = Codec4Session::new(60);
        let mut receiver = Codec4Session::new(60);
        let mut rx_ticks = BTreeSet::new();
        let mut highest_rx = 0u32;
        let mut ack_queue: VecDeque<(u32, u32, u32)> = VecDeque::new();
        let mut truth_history: BTreeMap<u32, Vec<(u16, BodyStateSample)>> = BTreeMap::new();
        let mut delayed_reorder: Option<(u32, Vec<u8>)> = None;

        let mut dl_bad = false;
        let mut ul_bad = false;
        let mut dl_drops = 0u32;
        let mut ack_drops = 0u32;
        let mut reorders = 0u32;
        let mut checked_body_ticks = 0u32;
        let mut epsilon_violations = 0u32;
        let mut max_ratio = 0.0f32;

        for tick in 1..=total_ticks {
            while let Some(&(deliver_at, ack_tick, ack_mask)) = ack_queue.front() {
                if deliver_at <= tick {
                    ack_queue.pop_front();
                    sender.on_ack(ack_tick, ack_mask);
                } else {
                    break;
                }
            }

            for (i, state) in body_states.iter_mut().enumerate() {
                if tick % 15 == 1 {
                    let ax = ((rng.next_u32() % 1001) as f32 / 500.0 - 1.0) * 6.0;
                    let az = ((rng.next_u32() % 1001) as f32 / 500.0 - 1.0) * 6.0;
                    body_accels[i] = (ax, az);
                }
                let (ax, az) = body_accels[i];
                state.vx = (state.vx + ax * dt_s).clamp(-12.0, 12.0);
                state.vz = (state.vz + az * dt_s).clamp(-12.0, 12.0);
                state.x += state.vx * dt_s;
                state.z += state.vz * dt_s;
                if tick % 40 == (i as u32) * 7 + 1 {
                    state.yaw = ((rng.next_u32() % 6283) as f32) / 1000.0 - core::f32::consts::PI;
                }
            }

            let mut occ_updates = Vec::new();
            if tick == 1 {
                for (&sid, &bb) in &truth_occ {
                    occ_updates.push((sid, bb));
                }
            } else if tick <= active_loss_end && tick % 23 == 0 {
                let sid = (rng.next_u32() % 3) as u16;
                let bit = 1u64 << (rng.next_u32() % 64);
                let next_bb = Bitboard64::<Planar8x8>::from_bits(truth_occ[&sid].bits ^ bit);
                truth_occ.insert(sid, next_bb);
                occ_updates.push((sid, next_bb));
            }

            let mut part_updates = Vec::new();
            if tick == 1 {
                for (&bid, &mask) in &truth_parts {
                    part_updates.push((bid, mask));
                }
            } else if tick <= active_loss_end && tick % 31 == 0 {
                let bid = (rng.next_u32() % (body_states.len() as u32)) as u16;
                let next_mask = rng.next_u32();
                truth_parts.insert(bid, next_mask);
                part_updates.push((bid, next_mask));
            }

            let body_pairs: Vec<(u16, BodyStateSample)> = body_states
                .iter()
                .enumerate()
                .map(|(i, &b)| (i as u16, b))
                .collect();
            truth_history.insert(tick, body_pairs.clone());
            if tick > 40 {
                truth_history.remove(&(tick - 40));
            }

            let mut wire = Vec::new();
            let len = sender
                .encode_tick(
                    &Codec4TickInput {
                        tick,
                        dt_s,
                        observer_pos: observer,
                        bodies: &body_pairs,
                        heat_updates: &[],
                        part_updates: &part_updates,
                        bursts: &[],
                        occupancy: &occ_updates,
                        force_resync: false,
                    },
                    &mut wire,
                )
                .unwrap();
            assert!(len <= V2_MAX_PLAINTEXT_LEN);

            let dl_dropped = if tick > 1 && tick <= active_loss_end {
                let r = rng.next_u32() % 10_000;
                if dl_bad {
                    if r < 2_500 {
                        dl_bad = false;
                    }
                } else if r < 60 {
                    dl_bad = true;
                }
                dl_bad && (rng.next_u32() % 100) < 90
            } else {
                false
            };

            let mut deliver_now: Vec<(u32, Vec<u8>)> = Vec::new();
            if dl_dropped {
                dl_drops += 1;
                if let Some(prev) = delayed_reorder.take() {
                    deliver_now.push(prev);
                }
            } else if tick > 1
                && tick <= active_loss_end
                && tick % 97 == 0
                && delayed_reorder.is_none()
            {
                delayed_reorder = Some((tick, wire));
            } else {
                deliver_now.push((tick, wire));
                if let Some(prev) = delayed_reorder.take() {
                    deliver_now.push(prev);
                    reorders += 1;
                }
            }

            for (pkt_tick, pkt_bytes) in deliver_now {
                let dec = receiver.decode_tick(dt_s, &pkt_bytes).unwrap();
                assert_eq!(dec.tick, pkt_tick);
                rx_ticks.insert(pkt_tick);
                if pkt_tick > highest_rx {
                    highest_rx = pkt_tick;
                }
                let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(highest_rx, 1, |t| {
                    rx_ticks.contains(&t)
                });

                let ul_dropped = if tick > 1 && tick <= active_loss_end {
                    let r = rng.next_u32() % 10_000;
                    if ul_bad {
                        if r < 2_500 {
                            ul_bad = false;
                        }
                    } else if r < 60 {
                        ul_bad = true;
                    }
                    ul_bad && (rng.next_u32() % 100) < 90
                } else {
                    false
                };
                if ul_dropped {
                    ack_drops += 1;
                } else {
                    ack_queue.push_back((tick + rtt_ticks, highest_rx, ack_mask));
                }

                let eval_truth = &truth_history[&highest_rx];
                for &(id, truth) in eval_truth {
                    let rx_pose = receiver.predictors[&id].last;
                    let eps = epsilon_m(truth.distance_to_point(observer));
                    let err = truth.position_error_m(&rx_pose);
                    checked_body_ticks += 1;
                    let ratio = err / eps;
                    if ratio > max_ratio {
                        max_ratio = ratio;
                    }
                    if err > eps {
                        epsilon_violations += 1;
                    }
                }
            }
        }

        assert!(dl_drops > 0, "seed {seed:#x} rtt {rtt_ticks}: no dl drops");
        assert!(ack_drops > 0, "seed {seed:#x} rtt {rtt_ticks}: no ack drops");
        assert!(reorders > 0, "seed {seed:#x} rtt {rtt_ticks}: no reorders");
        assert!(checked_body_ticks > 6_000);
        assert_eq!(
            epsilon_violations, 0,
            "seed {seed:#x} rtt {rtt_ticks}: expected 0 body-tick violations, got {epsilon_violations}/{checked_body_ticks} (max err/eps={max_ratio:.3})"
        );
        for (&sid, &want_bb) in &truth_occ {
            assert_eq!(receiver.occupancy[&sid], want_bb);
        }
        for (&bid, &want_mask) in &truth_parts {
            assert_eq!(receiver.predictors[&bid].part_mask, want_mask);
        }
    }
}

#[test]
fn aba_value_change_in_flight_resends_immediately() {
    let observer = [0.0f32, 0.0, 0.0];
    let dt_s = 1.0 / 60.0;
    let ack_delay_ticks: u32 = 8;

    let occ_a = Bitboard64::<Planar8x8>::from_bits(0x1111_2222_3333_4444);
    let occ_b = Bitboard64::<Planar8x8>::from_bits(0x9999_aaaa_bbbb_cccc);
    let parts_a = 0x0000_00aa;
    let parts_b = 0x0000_00bb;
    let heat_a = [2u8, 4, 6, 8];
    let heat_b = [9u8, 11, 13, 15];
    let aim_a = (0.3f32, -0.1f32);
    let aim_b = (1.6f32, 0.4f32);

    let mut sender = Codec4Session::new(60);
    let mut receiver = Codec4Session::new(60);
    let mut ack_queue: VecDeque<(u32, u32)> = VecDeque::new();
    let mut wire = Vec::new();

    for tick in 1..=35u32 {
        while let Some(&(deliver_at, ack_tick)) = ack_queue.front() {
            if deliver_at <= tick {
                ack_queue.pop_front();
                sender.on_ack(ack_tick, u32::MAX);
            } else {
                break;
            }
        }

        let is_b = tick == 15 || tick == 16;
        let (yaw, pitch) = if is_b { aim_b } else { aim_a };
        let body = BodyStateSample {
            x: 20.0,
            y: 1.0,
            z: 5.0,
            vx: 0.0,
            vz: 0.0,
            yaw,
            pitch,
            grounded: true,
        };

        let occ_slice: &[(u16, Bitboard64<Planar8x8>)] = match tick {
            1 => &[(5, occ_a)],
            15 => &[(5, occ_b)],
            17 => &[(5, occ_a)],
            _ => &[],
        };
        let parts_slice: &[(u16, u32)] = match tick {
            1 => &[(0, parts_a)],
            15 => &[(0, parts_b)],
            17 => &[(0, parts_a)],
            _ => &[],
        };
        let heat_slice: &[(u16, [u8; 4])] = match tick {
            1 => &[(0, heat_a)],
            15 => &[(0, heat_b)],
            17 => &[(0, heat_a)],
            _ => &[],
        };

        sender
            .encode_tick(
                &Codec4TickInput {
                    tick,
                    dt_s,
                    observer_pos: observer,
                    bodies: &[(0, body)],
                    heat_updates: heat_slice,
                    part_updates: parts_slice,
                    bursts: &[],
                    occupancy: occ_slice,
                    force_resync: false,
                },
                &mut wire,
            )
            .unwrap();

        let dec = receiver.decode_tick(dt_s, &wire).unwrap();
        assert_eq!(dec.tick, tick);
        ack_queue.push_back((tick + ack_delay_ticks, tick));

        let want_occ = if is_b { occ_b } else { occ_a };
        let want_parts = if is_b { parts_b } else { parts_a };
        let want_heat = if is_b { heat_b } else { heat_a };
        assert_eq!(
            receiver.occupancy[&5], want_occ,
            "occupancy mismatch on tick {tick}"
        );
        assert_eq!(
            receiver.predictors[&0].part_mask, want_parts,
            "parts mismatch on tick {tick}"
        );
        assert_eq!(
            receiver.predictors[&0].heat_bins, want_heat,
            "heat mismatch on tick {tick}"
        );
        assert!(
            angle_error_rad(receiver.predictors[&0].last.yaw, yaw) < 0.002,
            "yaw mismatch on tick {tick}"
        );
        assert!(
            angle_error_rad(receiver.predictors[&0].last.pitch, pitch) < 0.002,
            "pitch mismatch on tick {tick}"
        );
    }
}

#[test]
fn codec4_session_query_helpers_and_step_unobserved_tick() {
    let dt_s = 1.0 / 30.0;
    let observer = [0.0f32, 0.0, 0.0];
    let mut sender = Codec4Session::new(300);
    let mut receiver = Codec4Session::new(300);
    let mut wire = Vec::new();

    assert_eq!(sender.last_encoded_body_bytes, 0);
    assert!(!receiver.has_decoded_pose(7));
    assert_eq!(sender.acked_or_pending_aim(7), None);

    let b1 = BodyStateSample {
        x: 20.0,
        y: 1.0,
        z: -5.0,
        vx: 3.0,
        vz: 1.0,
        yaw: 0.4,
        pitch: -0.1,
        grounded: true,
    };
    let (init_err, init_g) = sender.predicted_pose_error_m(1, dt_s, 7, &b1);
    assert!(init_err.is_infinite());
    assert!(init_g);

    let burst = StraceBurst {
        origin: 7,
        seed: 0x1234,
        class: 2,
        count: 8,
        yaw: 0.4,
        pitch: -0.1,
    };
    let occ = Bitboard64::<Planar8x8>::from_bits(0x00ff_00ff_00ff_00ff);
    let total_t1 = sender
        .encode_tick(
            &Codec4TickInput {
                tick: 1,
                dt_s,
                observer_pos: observer,
                bodies: &[(7, b1)],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[burst],
                occupancy: &[(3, occ)],
                force_resync: false,
            },
            &mut wire,
        )
        .unwrap();
    assert_eq!(sender.last_encoded_body_bytes, 2 + 1 + 10 + 3);
    assert_eq!(
        total_t1,
        10 + sender.last_encoded_body_bytes + 8 + CODEC4_OCCUPANCY_ABS_LEN
    );

    let pending_aim_1 = sender.acked_or_pending_aim(7).unwrap();
    assert!(angle_error_rad(pending_aim_1.0, b1.yaw) < 0.002);
    assert!(angle_error_rad(pending_aim_1.1, b1.pitch) < 0.002);

    let b2_pred = BodyStateSample {
        x: b1.x + b1.vx * dt_s,
        y: b1.y,
        z: b1.z + b1.vz * dt_s,
        vx: b1.vx,
        vz: b1.vz,
        yaw: b1.yaw,
        pitch: b1.pitch,
        grounded: true,
    };
    let (err_pending, g_pending) = sender.predicted_pose_error_m(2, dt_s, 7, &b2_pred);
    assert!(err_pending < 0.01);
    assert!(!g_pending);

    let mut b2_air = b2_pred;
    b2_air.grounded = false;
    let (_, g_changed) = sender.predicted_pose_error_m(2, dt_s, 7, &b2_air);
    assert!(g_changed);

    receiver.decode_tick(dt_s, &wire).unwrap();
    assert!(receiver.has_decoded_pose(7));
    assert!(!receiver.has_decoded_pose(8));
    sender.on_ack(1, u32::MAX);

    let acked_aim_1 = sender.acked_or_pending_aim(7).unwrap();
    assert_eq!(acked_aim_1, pending_aim_1);

    let b2_shifted = BodyStateSample {
        x: b1.x + 1.5,
        y: 1.0,
        z: b1.z - 0.8,
        vx: 4.0,
        vz: -1.5,
        yaw: 1.25,
        pitch: 0.25,
        grounded: true,
    };
    sender
        .encode_tick(
            &Codec4TickInput {
                tick: 2,
                dt_s,
                observer_pos: observer,
                bodies: &[(7, b2_shifted)],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: false,
            },
            &mut wire,
        )
        .unwrap();
    assert_eq!(sender.last_encoded_body_bytes, wire.len() - 10);

    let pending_aim_2 = sender.acked_or_pending_aim(7).unwrap();
    assert!(angle_error_rad(pending_aim_2.0, 1.25) < 0.002);
    assert!(angle_error_rad(pending_aim_2.1, 0.25) < 0.002);

    let b3_from_pending = BodyStateSample {
        x: b2_shifted.x + b2_shifted.vx * dt_s,
        y: 1.0,
        z: b2_shifted.z + b2_shifted.vz * dt_s,
        vx: b2_shifted.vx,
        vz: b2_shifted.vz,
        yaw: 1.25,
        pitch: 0.25,
        grounded: true,
    };
    let (err_from_pending, g_from_pending) =
        sender.predicted_pose_error_m(3, dt_s, 7, &b3_from_pending);
    assert!(err_from_pending < 0.05);
    assert!(!g_from_pending);

    sender.on_ack(35, 0);
    assert_eq!(sender.acked_or_pending_aim(7), Some(acked_aim_1));
    let (err_after_drop, _) = sender.predicted_pose_error_m(3, dt_s, 7, &b3_from_pending);
    assert!(err_after_drop > 1.0);

    let mut tx_gap = Codec4Session::new(300);
    let mut rx_step = Codec4Session::new(300);
    let mut rx_empty_pkt = Codec4Session::new(300);
    let mut wire_gap = Vec::new();

    let s1 = BodyStateSample {
        x: 10.0,
        y: 1.0,
        z: 2.0,
        vx: 2.0,
        vz: 0.5,
        yaw: 0.3,
        pitch: -0.05,
        grounded: true,
    };
    tx_gap
        .encode_tick(
            &Codec4TickInput {
                tick: 1,
                dt_s,
                observer_pos: observer,
                bodies: &[(0, s1)],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: false,
            },
            &mut wire_gap,
        )
        .unwrap();
    rx_step.decode_tick(dt_s, &wire_gap).unwrap();
    rx_empty_pkt.decode_tick(dt_s, &wire_gap).unwrap();
    tx_gap.on_ack(1, u32::MAX);

    let s2 = BodyStateSample {
        x: s1.x + 2.5 * dt_s + 0.04,
        y: 1.0,
        z: s1.z + 0.8 * dt_s - 0.03,
        vx: 3.0,
        vz: 1.2,
        yaw: 0.3,
        pitch: -0.05,
        grounded: true,
    };
    tx_gap
        .encode_tick(
            &Codec4TickInput {
                tick: 2,
                dt_s,
                observer_pos: observer,
                bodies: &[(0, s2)],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: false,
            },
            &mut wire_gap,
        )
        .unwrap();
    rx_step.decode_tick(dt_s, &wire_gap).unwrap();
    rx_empty_pkt.decode_tick(dt_s, &wire_gap).unwrap();
    tx_gap.on_ack(2, u32::MAX);

    let mut wire_empty_t5 = Vec::new();
    tx_gap
        .encode_tick(
            &Codec4TickInput {
                tick: 5,
                dt_s,
                observer_pos: observer,
                bodies: &[],
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: false,
            },
            &mut wire_empty_t5,
        )
        .unwrap();
    assert_eq!(tx_gap.last_encoded_body_bytes, 0);

    rx_empty_pkt.decode_tick(dt_s, &wire_empty_t5).unwrap();
    rx_step.step_unobserved_tick(5, dt_s);
    assert_eq!(rx_step.predictors[&0].last, rx_empty_pkt.predictors[&0].last);

    let at_t5 = rx_step.predictors[&0].last;
    rx_step.step_unobserved_tick(3, dt_s);
    assert_eq!(rx_step.predictors[&0].last, at_t5);
}

#[test]
fn quantized_velocity_jitter_does_not_trigger_dash_escape() {
    let dt_s = 1.0 / 30.0;
    let observer = [0.0f32, 0.0, 0.0];
    let mut sender = Codec4Session::new(300);
    let mut receiver = Codec4Session::new(300);
    let mut wire = Vec::new();

    let mut x = 50.0f32;
    let z = 0.0f32;
    let base_vx = 3.0f32;

    for tick in 1..=20u32 {
        let vx = if tick % 2 == 0 {
            base_vx + 0.06
        } else {
            base_vx
        };
        if tick > 1 {
            x += vx * dt_s;
        }
        let sample = BodyStateSample {
            x,
            y: 1.0,
            z,
            vx,
            vz: 0.0,
            yaw: 0.5,
            pitch: 0.0,
            grounded: true,
        };
        sender
            .encode_tick(
                &Codec4TickInput {
                    tick,
                    dt_s,
                    observer_pos: observer,
                    bodies: &[(0, sample)],
                    heat_updates: &[],
                    part_updates: &[],
                    bursts: &[],
                    occupancy: &[],
                    force_resync: false,
                },
                &mut wire,
            )
            .unwrap();
        receiver.decode_tick(dt_s, &wire).unwrap();
        sender.on_ack(tick, u32::MAX);

        if tick == 1 {
            assert_eq!(sender.escape_pose_count, 1);
        } else {
            assert_eq!(sender.escape_pose_count, 1);
            assert!(
                sender.last_encoded_body_bytes < 13,
                "tick {tick} unexpectedly sent {} body bytes",
                sender.last_encoded_body_bytes
            );
        }
        let rx_pose = receiver.predictors[&0].last;
        let eps = epsilon_m(sample.distance_to_point(observer));
        assert!(sample.position_error_m(&rx_pose) <= eps);
    }
}

#[test]
fn genuine_dash_impulse_triggers_high_jerk_escape() {
    let dt_s = 1.0 / 30.0;
    let observer = [0.0f32, 0.0, 0.0];
    let mut sender = Codec4Session::new(300);
    let mut receiver = Codec4Session::new(300);
    let mut wire = Vec::new();

    let mut x = 50.0f32;
    for tick in 1..=5u32 {
        let vx = if tick < 5 { 3.0 } else { 3.75 };
        if tick > 1 {
            x += vx * dt_s;
        }
        let sample = BodyStateSample {
            x,
            y: 1.0,
            z: 0.0,
            vx,
            vz: 0.0,
            yaw: 0.5,
            pitch: 0.0,
            grounded: true,
        };
        sender
            .encode_tick(
                &Codec4TickInput {
                    tick,
                    dt_s,
                    observer_pos: observer,
                    bodies: &[(0, sample)],
                    heat_updates: &[],
                    part_updates: &[],
                    bursts: &[],
                    occupancy: &[],
                    force_resync: false,
                },
                &mut wire,
            )
            .unwrap();
        receiver.decode_tick(dt_s, &wire).unwrap();
        sender.on_ack(tick, u32::MAX);

        if tick < 5 {
            assert_eq!(sender.escape_pose_count, 1);
        } else {
            assert_eq!(sender.escape_pose_count, 2);
            assert_ne!(wire[12] & CODEC4_DIRTY_POSE, 0);
            assert_ne!(wire[12] & CODEC4_FLAG_ESCAPE, 0);
            assert_eq!(sender.last_encoded_body_bytes, 2 + 1 + 10);
        }
        let rx_pose = receiver.predictors[&0].last;
        let eps = epsilon_m(sample.distance_to_point(observer));
        assert!(sample.position_error_m(&rx_pose) <= eps);
    }
}

#[test]
fn cached_pose_error_and_aim_bit_identical_under_drops_and_turns() {
    let dt_s = 1.0 / 30.0;
    let observer = [0.0f32, 0.0, 0.0];
    let mut ref_session = Codec4Session::new(300);
    let mut cached_session = Codec4Session::new(300);
    let mut ref_wire = Vec::new();
    let mut cached_wire = Vec::new();
    let mut pending_acks: VecDeque<(u32, bool)> = VecDeque::new();
    let mut rng = Pcg32::from_seed(0xC4C4_2026);
    let mut bodies: Vec<(u16, BodyStateSample)> = (0..64u16)
        .map(|i| {
            let angle = (f32::from(i) / 64.0) * std::f32::consts::TAU;
            (
                i,
                BodyStateSample {
                    x: 15.0 * angle.cos(),
                    y: 1.0,
                    z: 15.0 * angle.sin(),
                    vx: -3.0 * angle.sin(),
                    vz: 3.0 * angle.cos(),
                    yaw: angle,
                    pitch: 0.05 * angle.sin(),
                    grounded: true,
                },
            )
        })
        .collect();
    bodies.push((
        1200u16,
        BodyStateSample {
            x: 80.0,
            y: 1.0,
            z: -40.0,
            vx: 2.5,
            vz: -1.5,
            yaw: 0.4,
            pitch: -0.1,
            grounded: true,
        },
    ));

    for tick in 1..=240u32 {
        for (idx, (body_id, b)) in bodies.iter_mut().enumerate() {
            let phase = (tick as f32) * 0.05 + (idx as f32) * 0.21;
            let turn_rate = if idx % 3 == 0 { 0.45 } else { 0.0 };
            if *body_id == 1200 || idx % 5 != 4 {
                let speed = 2.8 + 0.6 * phase.sin();
                let dir = phase * (0.2 + turn_rate);
                b.vx = speed * dir.cos();
                b.vz = speed * dir.sin();
            }
            b.x += b.vx * dt_s;
            b.z += b.vz * dt_s;
            b.yaw = (phase * 0.7).sin() * std::f32::consts::PI;
            b.pitch = (phase * 0.3).cos() * 0.4;
            b.grounded = !((tick + idx as u32) % 41 >= 18 && (tick + idx as u32) % 41 <= 24);
            b.y = if b.grounded { 1.0 } else { 2.4 };
        }

        for &(body_id, ref sample) in &bodies {
            let (ref_err, ref_g) = ref_session.predicted_pose_error_m(tick, dt_s, body_id, sample);
            let (cached_err, cached_g) =
                cached_session.predicted_pose_error_cached(tick, dt_s, body_id, sample);
            assert_eq!(
                cached_err.to_bits(),
                ref_err.to_bits(),
                "tick {tick} body {body_id} err mismatch: cached={cached_err} ref={ref_err}"
            );
            assert_eq!(cached_g, ref_g, "tick {tick} body {body_id} grounded mismatch");
            assert_eq!(
                cached_session.acked_or_pending_aim_cached(body_id),
                ref_session.acked_or_pending_aim(body_id),
                "tick {tick} body {body_id} aim mismatch"
            );
        }

        let start = ((tick as usize) * 7) % bodies.len();
        let mut encode_slice = Vec::with_capacity(20);
        for offset in 0..20 {
            let item = bodies[(start + offset * 3) % bodies.len()];
            if !encode_slice.iter().any(|&(id, _)| id == item.0) {
                encode_slice.push(item);
            }
        }
        encode_slice.sort_by_key(|&(id, _)| id);

        let r1 = ref_session.encode_tick(
            &Codec4TickInput {
                tick,
                dt_s,
                observer_pos: observer,
                bodies: &encode_slice,
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: tick % 90 == 0,
            },
            &mut ref_wire,
        );
        let r2 = cached_session.encode_tick(
            &Codec4TickInput {
                tick,
                dt_s,
                observer_pos: observer,
                bodies: &encode_slice,
                heat_updates: &[],
                part_updates: &[],
                bursts: &[],
                occupancy: &[],
                force_resync: tick % 90 == 0,
            },
            &mut cached_wire,
        );
        assert_eq!(r1.is_ok(), r2.is_ok());
        assert_eq!(ref_wire, cached_wire);

        let acked_this_tick = (rng.next_u32() % 10) != 0;
        pending_acks.push_back((tick, acked_this_tick));
        if pending_acks.len() > 2 {
            let mut mask = 0u32;
            let ack_t = pending_acks[pending_acks.len() - 1].0;
            for &(t, ok) in &pending_acks {
                if ok && t < ack_t {
                    let delta = ack_t - t;
                    if (1..=32).contains(&delta) {
                        mask |= 1u32 << (delta - 1);
                    }
                }
            }
            ref_session.on_ack(ack_t, mask);
            cached_session.on_ack(ack_t, mask);
            if pending_acks.len() > 36 {
                pending_acks.pop_front();
            }
        }
    }
}

#[test]
fn decoder_incremental_step_cache_is_bit_exact_over_long_gaps_and_turns() {
    let dt_s = 1.0 / 30.0f32;
    let observer = [0.0f32, 0.0, 0.0];
    let mut encoder = Codec4Session::new(300);
    let mut receiver_seq = Codec4Session::new(300);
    let mut receiver_late = Codec4Session::new(300);
    let mut rng = Pcg32::new(0x00C0_DEC4_0256_CAFE, 1);

    let mut bodies: Vec<(u16, BodyStateSample)> = (0..16u16)
        .map(|i| {
            let angle = (i as f32) * 0.4;
            let dist = 12.0 + (i as f32) * 45.0;
            (
                i,
                BodyStateSample {
                    x: dist * angle.cos(),
                    y: 1.0,
                    z: dist * angle.sin(),
                    vx: 3.0 * (-angle.sin()),
                    vz: 3.0 * angle.cos(),
                    yaw: angle,
                    pitch: -0.05,
                    grounded: true,
                },
            )
        })
        .collect();

    let mut wires: Vec<(u32, Vec<u8>)> = Vec::with_capacity(240);
    for tick in 1..=240u32 {
        for (idx, (_, b)) in bodies.iter_mut().enumerate() {
            let phase = (tick as f32) * 0.03 + (idx as f32) * 0.35;
            if idx % 3 == 0 {
                let dir = phase * 0.9;
                b.vx = 4.2 * dir.cos();
                b.vz = 4.2 * dir.sin();
            } else if idx % 3 == 1 && tick <= 50 {
                b.vx += 0.08 * dt_s;
                b.vz -= 0.04 * dt_s;
            } else if tick == 200 {
                b.vx += 6.0;
            }
            b.x += b.vx * dt_s;
            b.z += b.vz * dt_s;
            if tick % 5 == 0 {
                b.yaw = (phase * 0.8).sin() * std::f32::consts::PI;
                b.pitch = (phase * 0.3).cos() * 0.35;
            }
            b.grounded = !(idx % 4 == 2 && (110..=120).contains(&tick));
            b.y = if b.grounded { 1.0 } else { 2.6 };
        }

        let mut active = Vec::new();
        for &(id, b) in &bodies {
            let near_initial = tick <= 12;
            let long_silence_body = (4..8).contains(&id) && (15..200).contains(&tick);
            let aim_only_gap = (8..12).contains(&id) && (20..210).contains(&tick);
            if near_initial || (!long_silence_body && !aim_only_gap) || tick == 200 {
                active.push((id, b));
            }
        }
        if active.is_empty() {
            active.push(bodies[0]);
        }

        let mut wire = Vec::new();
        encoder
            .encode_tick(
                &Codec4TickInput {
                    tick,
                    dt_s,
                    observer_pos: observer,
                    bodies: &active,
                    heat_updates: &[],
                    part_updates: &[],
                    bursts: &[],
                    occupancy: &[],
                    force_resync: false,
                },
                &mut wire,
            )
            .unwrap();
        wires.push((tick, wire.clone()));

        if tick == 40 || tick == 95 || tick == 165 {
            receiver_seq.step_unobserved_tick(tick, dt_s);
        } else {
            let dec = receiver_seq.decode_tick(dt_s, &wire).unwrap();
            assert_eq!(dec.tick, tick);
            for &(id, truth) in &active {
                let got = receiver_seq.predictors[&id].last;
                let dist = truth.distance_to_point(observer);
                let eps = epsilon_m(dist) + 0.003;
                let err = truth.position_error_m(&got);
                assert!(err <= eps, "tick {tick} body {id} err={err:.4} > eps={eps:.4}");
            }
        }

        if (rng.next_u32() % 6) != 0 {
            encoder.on_ack(tick, u32::MAX);
        }
    }

    for (tick, wire) in &wires {
        if *tick != 180 {
            receiver_late.decode_tick(dt_s, wire).unwrap();
        }
    }
    receiver_late.decode_tick(dt_s, &wires[179].1).unwrap();
    receiver_late.step_unobserved_tick(240, dt_s);

    let mut fresh_oracle = Codec4Session::new(300);
    for (tick, wire) in &wires {
        if *tick != 180 {
            fresh_oracle.decode_tick(dt_s, wire).unwrap();
        }
    }
    fresh_oracle.decode_tick(dt_s, &wires[179].1).unwrap();
    for (&id, p) in &receiver_late.predictors {
        let q = fresh_oracle.predictors[&id];
        assert_eq!(p.last.x.to_bits(), q.last.x.to_bits(), "x mismatch body {id}");
        assert_eq!(p.last.y.to_bits(), q.last.y.to_bits(), "y mismatch body {id}");
        assert_eq!(p.last.z.to_bits(), q.last.z.to_bits(), "z mismatch body {id}");
        assert_eq!(p.last.vx.to_bits(), q.last.vx.to_bits(), "vx mismatch body {id}");
        assert_eq!(p.last.vz.to_bits(), q.last.vz.to_bits(), "vz mismatch body {id}");
        assert_eq!(p.last.yaw.to_bits(), q.last.yaw.to_bits(), "yaw mismatch body {id}");
        assert_eq!(
            p.last.pitch.to_bits(),
            q.last.pitch.to_bits(),
            "pitch mismatch body {id}"
        );
        assert_eq!(p.last.grounded, q.last.grounded, "grounded mismatch body {id}");
    }
}
