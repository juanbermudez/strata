use strata_core::{Bitboard64, Planar8x8};
use strata_net::codec4::{
    angle_error_rad, decode_burst, decode_burst_8b, decode_occupancy_delta, decode_simulcast_slice,
    decode_strace1, encode_burst, encode_burst_8b, encode_occupancy_delta, encode_simulcast_slice,
    encode_strace1, epsilon_m, pack_heat_bins_16, pack_heat_bins_20, unpack_heat_bins_16,
    unpack_heat_bins_20, BodyStateSample, Codec4Datagram, Codec4Error, Codec4Session,
    Codec4TickInput, SimulcastLayerKind, SimulcastLayerRecord, StraceBodySample, StraceBurst,
    StraceFile, StraceHeader, StraceOccupancy, StracePartDamage, StraceTick,
};
use strata_net::wire_v2::V2_MAX_PLAINTEXT_LEN;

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
        for &(id, _) in &decoded.bodies {
            updates_per_body[usize::from(id)] += 1;
        }

        for &(id, truth) in &bodies {
            let rx_state = receiver.predictors[&id].last;
            let tx_state = sender.predictors[&id].last;
            assert_eq!(rx_state, tx_state);

            let d = truth.distance_to_point(observer);
            let allowed = epsilon_m(d) + 0.006;
            let err = truth.position_error_m(&rx_state);
            assert!(
                err <= allowed,
                "tick {tick} body {id} at {d:.1}m error {err:.4}m > allowed {allowed:.4}m"
            );
        }
    }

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
fn clock2_clock3_clock4_lossless_decode() {
    let heat4 = [0u8, 5, 11, 15];
    assert_eq!(unpack_heat_bins_16(pack_heat_bins_16(heat4)), heat4);

    let heat5 = [0u8, 9, 21, 31];
    assert_eq!(unpack_heat_bins_20(pack_heat_bins_20(heat5)), heat5);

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

    let mut occ_prev = Bitboard64::<Planar8x8>::full();
    let mut occ_next = occ_prev;
    occ_next.clear(3, 4);
    let mut delta_buf = Vec::new();
    encode_occupancy_delta(19, occ_prev, occ_next, &mut delta_buf);
    assert_eq!(delta_buf.len(), 4);
    let (sid, consumed) = decode_occupancy_delta(&delta_buf, &mut occ_prev).unwrap();
    assert_eq!(sid, 19);
    assert_eq!(consumed, 4);
    assert_eq!(occ_prev, occ_next);

    let mut occ_blast = occ_next;
    let _ = occ_blast.blast_circle(3, 3, 2);
    delta_buf.clear();
    encode_occupancy_delta(19, occ_next, occ_blast, &mut delta_buf);
    let mut rx_occ = occ_next;
    let (_, consumed_blast) = decode_occupancy_delta(&delta_buf, &mut rx_occ).unwrap();
    assert_eq!(consumed_blast, delta_buf.len());
    assert_eq!(rx_occ, occ_blast);

    let mut sender = Codec4Session::new(60);
    let mut receiver = Codec4Session::new(60);
    let body = BodyStateSample {
        x: 15.0,
        y: 2.0,
        z: -8.0,
        vx: 1.0,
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
        heat_updates: &[(4, [1, 7, 19, 31])],
        part_updates: &[(4, 0x1357_9BDF)],
        bursts: &[compact_burst, wide_burst],
        occupancy: &[(19, occ_blast)],
        force_resync: false,
    };
    sender.encode_tick(&input, &mut wire).unwrap();
    let frame = receiver.decode_tick(1.0 / 30.0, &wire).unwrap();
    assert_eq!(frame.heat_updates, vec![(4, [1, 7, 19, 31])]);
    assert_eq!(frame.part_updates, vec![(4, 0x1357_9BDF)]);
    assert_eq!(frame.bursts.len(), 2);
    assert_eq!(frame.bursts[0].seed, compact_burst.seed);
    assert_eq!(frame.bursts[1].seed, wide_burst.seed);
    assert_eq!(frame.occupancy_deltas, vec![(19, occ_blast)]);
    assert_eq!(receiver.predictors[&4].heat_bins, [1, 7, 19, 31]);
    assert_eq!(receiver.predictors[&4].part_mask, 0x1357_9BDF);
    assert_eq!(receiver.occupancy[&19], occ_blast);
}

#[test]
fn simulcast_layers_and_datagram_fit_within_mtu() {
    let mut records_l2 = Vec::new();
    let mut records_l1 = Vec::new();
    let mut records_l0 = Vec::new();

    for i in 0..80u16 {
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
        let summary = i.wrapping_mul(37);
        records_l2.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L2,
            i,
            &body,
            summary,
        ));
        records_l1.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L1,
            i,
            &body,
            summary,
        ));
        records_l0.push(SimulcastLayerRecord::from_body(
            SimulcastLayerKind::L0,
            i,
            &body,
            summary,
        ));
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
        assert!(err <= kind.quantum_m() + 0.005);
    }

    let too_many: Vec<SimulcastLayerRecord> = (0..100u16)
        .map(|i| {
            SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L2,
                i,
                &BodyStateSample::default(),
                i,
            )
        })
        .collect();
    assert_eq!(
        encode_simulcast_slice(SimulcastLayerKind::L2, 1, &too_many, &mut wire),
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
