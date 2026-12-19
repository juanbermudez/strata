use std::collections::{BTreeMap, VecDeque};

use strata_net::keys::MAX_SAFE_PN;
use strata_net::wire_v2::{
    check_v2_pn, next_safe_pn, open_v2_datagram, peek_v2_conn_id, seal_v2_datagram,
    DownlinkRepairHeader, GilbertElliottChannel, NonceDirection, PacketNumberWindow,
    PublicationHistory128, RepairDataPayload, RepairOutcome, RepairReqEntry, RepairReqPayload,
    SessionKeys, TapCounters32, V2Header, V2PacketKind, WireV2Error, DOWNLINK_REPAIR_HEADER_LEN,
    MAX_HISTORY_TICKS, MAX_REPAIR_REQ_ENTRIES, REPAIR_DATA_MAX_BODY_LEN, V2_ENVELOPE_OVERHEAD,
    V2_MAX_PLAINTEXT_LEN,
};

#[test]
fn conn_id_key_separation_and_replay_window_immutability_before_auth() {
    let psk = [0x3au8; 32];
    let salt = [0x91u8; 16];
    let conn_id_a = 0x51a7_c0de;
    let conn_id_b = 0x51a7_c0df;
    let keys_a = SessionKeys::from_psk(&psk, &salt, conn_id_a);
    let keys_b = SessionKeys::from_psk(&psk, &salt, conn_id_b);

    assert_ne!(keys_a.c2s, keys_a.s2c);
    assert_ne!(keys_a.c2s, keys_a.e2h);
    assert_ne!(keys_a.c2s, keys_a.h2e);
    assert_ne!(keys_a.s2c, keys_a.e2h);
    assert_ne!(keys_a.s2c, keys_a.h2e);
    assert_ne!(keys_a.e2h, keys_a.h2e);
    assert_ne!(keys_a.c2s, keys_b.c2s);
    assert_ne!(keys_a.s2c, keys_b.s2c);

    let mut rx_win = PacketNumberWindow::new();

    let mut wire = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id_a,
        1,
        NonceDirection::ClientToServer,
        &keys_a.c2s,
        b"tick-1",
        &mut wire,
    )
    .unwrap();
    assert_eq!(wire.len(), V2_ENVELOPE_OVERHEAD + 6);

    let (peek_kind, peek_conn) = peek_v2_conn_id(&wire).unwrap();
    assert_eq!(peek_kind, V2PacketKind::Input);
    assert_eq!(peek_conn, conn_id_a);

    let mut plain = Vec::new();
    let hdr = open_v2_datagram(
        &wire,
        NonceDirection::ClientToServer,
        &keys_a.c2s,
        &mut rx_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(
        hdr,
        V2Header {
            kind: V2PacketKind::Input,
            conn_id: conn_id_a,
            pn: 1
        }
    );
    assert_eq!(plain, b"tick-1");

    let mut forged_wrong_dir = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id_a,
        2,
        NonceDirection::ClientToServer,
        &keys_a.s2c,
        b"forged-dir",
        &mut forged_wrong_dir,
    )
    .unwrap();

    let mut forged_wrong_conn = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id_a,
        2,
        NonceDirection::ClientToServer,
        &keys_b.c2s,
        b"forged-conn",
        &mut forged_wrong_conn,
    )
    .unwrap();

    let win_before = rx_win.clone();
    for bad_wire in [&forged_wrong_dir, &forged_wrong_conn] {
        assert_eq!(
            open_v2_datagram(
                bad_wire,
                NonceDirection::ClientToServer,
                &keys_a.c2s,
                &mut rx_win,
                &mut plain,
            ),
            Err(WireV2Error::AuthFailed)
        );
        assert!(plain.is_empty());
        assert_eq!(rx_win, win_before);
    }

    let mut valid_pn2 = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id_a,
        2,
        NonceDirection::ClientToServer,
        &keys_a.c2s,
        b"valid-pn2",
        &mut valid_pn2,
    )
    .unwrap();

    let (_, routed_conn) = peek_v2_conn_id(&valid_pn2).unwrap();
    assert_eq!(routed_conn, conn_id_a);
    let hdr_pn2 = open_v2_datagram(
        &valid_pn2,
        NonceDirection::ClientToServer,
        &keys_a.c2s,
        &mut rx_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(hdr_pn2.conn_id, conn_id_a);
    assert_eq!(hdr_pn2.pn, 2);
    assert_eq!(plain, b"valid-pn2");
}

#[test]
fn replay_window_out_of_order_pn24_wrap_and_header_validation() {
    let keys = SessionKeys::from_psk(&[0x77u8; 32], &[0x22u8; 16], 7);
    let mut rx_win = PacketNumberWindow::new();
    let mut wire = Vec::new();
    let mut plain = Vec::new();

    for pn in [10u64, 12, 11, 8, 9] {
        seal_v2_datagram(
            V2PacketKind::Bundle,
            7,
            pn,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &pn.to_le_bytes(),
            &mut wire,
        )
        .unwrap();
        let hdr = open_v2_datagram(
            &wire,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        )
        .unwrap();
        assert_eq!(hdr.pn, pn);
        assert_eq!(plain, pn.to_le_bytes());
    }

    seal_v2_datagram(
        V2PacketKind::Bundle,
        7,
        11,
        NonceDirection::ServerToClient,
        &keys.s2c,
        b"dup",
        &mut wire,
    )
    .unwrap();
    assert_eq!(
        open_v2_datagram(
            &wire,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::ReplayOrStale)
    );

    seal_v2_datagram(
        V2PacketKind::Bundle,
        7,
        100,
        NonceDirection::ServerToClient,
        &keys.s2c,
        b"jump",
        &mut wire,
    )
    .unwrap();
    open_v2_datagram(
        &wire,
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut rx_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(rx_win.highest, 100);

    seal_v2_datagram(
        V2PacketKind::Bundle,
        7,
        36,
        NonceDirection::ServerToClient,
        &keys.s2c,
        b"stale",
        &mut wire,
    )
    .unwrap();
    assert_eq!(
        open_v2_datagram(
            &wire,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::ReplayOrStale)
    );

    let mut wrap_win = PacketNumberWindow::new();
    wrap_win.commit(0x00ff_fffd);
    for pn in [0x00ff_fffe_u64, 0x00ff_ffff, 0x0100_0000, 0x0100_0001] {
        seal_v2_datagram(
            V2PacketKind::Ack,
            7,
            pn,
            NonceDirection::ServerToClient,
            &keys.s2c,
            b"wrap",
            &mut wire,
        )
        .unwrap();
        let hdr = open_v2_datagram(
            &wire,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut wrap_win,
            &mut plain,
        )
        .unwrap();
        assert_eq!(hdr.pn, pn);
    }

    let oversize = vec![0u8; V2_MAX_PLAINTEXT_LEN + 1];
    assert_eq!(
        seal_v2_datagram(
            V2PacketKind::Layer,
            7,
            101,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &oversize,
            &mut wire,
        ),
        Err(WireV2Error::PayloadTooLarge)
    );

    seal_v2_datagram(
        V2PacketKind::Control,
        7,
        101,
        NonceDirection::ServerToClient,
        &keys.s2c,
        b"ok",
        &mut wire,
    )
    .unwrap();

    let mut bad_ver = wire.clone();
    bad_ver[0] = (1 << 4) | (V2PacketKind::Control as u8);
    assert_eq!(
        open_v2_datagram(
            &bad_ver,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::BadVersion(1))
    );

    let mut bad_kind = wire.clone();
    bad_kind[0] = (2 << 4) | 15;
    assert_eq!(
        open_v2_datagram(
            &bad_kind,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::BadKind(15))
    );

    assert_eq!(
        open_v2_datagram(
            &wire[..V2_ENVELOPE_OVERHEAD - 1],
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::Truncated)
    );
}

#[test]
fn tap_counters_survive_four_packet_drop_burst_and_nibble_wrap() {
    let mut sender_taps = TapCounters32::new();
    for _ in 0..14 {
        sender_taps.increment_tap(0);
    }
    let last_received = sender_taps;
    assert_eq!(last_received.get(0), 14);

    let dropped_packets = [
        &[0usize, 3][..],
        &[0][..],
        &[0, 3, 7][..],
        &[3][..],
    ];
    for taps in dropped_packets {
        for &slot in taps {
            sender_taps.increment_tap(slot);
        }
    }
    sender_taps.increment_tap(0);

    let wire = sender_taps.to_le_bytes();
    let decoded = TapCounters32::from_le_bytes(wire);
    let deltas = decoded.delta_since(last_received);

    assert_eq!(decoded.get(0), 2);
    assert_eq!(deltas[0], 4);
    assert_eq!(deltas[3], 3);
    assert_eq!(deltas[7], 1);
    for slot in [1, 2, 4, 5, 6] {
        assert_eq!(deltas[slot], 0);
    }
}

#[test]
fn downlink_repair_header_and_payloads_self_describing_resolution() {
    let hdr_next = DownlinkRepairHeader {
        ack_tick: 10,
        ack_mask: u32::MAX,
        parts_mask: 0b0101,
    };
    assert_eq!(hdr_next.oldest_incomplete_tick(), Some(11));

    let hdr_complete = DownlinkRepairHeader {
        ack_tick: 10,
        ack_mask: u32::MAX,
        parts_mask: u64::MAX,
    };
    assert_eq!(hdr_complete.oldest_incomplete_tick(), None);

    let hdr_zero = DownlinkRepairHeader {
        ack_tick: 0,
        ack_mask: u32::MAX,
        parts_mask: 0,
    };
    assert_eq!(hdr_zero.oldest_incomplete_tick(), Some(1));

    let ack_mask_gaps = DownlinkRepairHeader::ack_mask_from_predicate(12, 1, |t| t != 7 && t != 10);
    let hdr_gaps = DownlinkRepairHeader {
        ack_tick: 12,
        ack_mask: ack_mask_gaps,
        parts_mask: 0b0010,
    };
    assert!(hdr_gaps.acks_tick(12));
    assert!(hdr_gaps.acks_tick(11));
    assert!(!hdr_gaps.acks_tick(10));
    assert!(hdr_gaps.acks_tick(9));
    assert!(!hdr_gaps.acks_tick(7));
    assert_eq!(hdr_gaps.oldest_incomplete_tick(), Some(7));

    let mut history = PublicationHistory128::new();
    let p0 = b"t7-p0".to_vec();
    let p1 = b"t7-p1".to_vec();
    let p2 = b"t7-p2".to_vec();
    history.record_tick(7, vec![p0.clone(), p1.clone(), p2.clone()]);
    assert_eq!(
        history.request_from_header(&hdr_gaps),
        Some((7, RepairOutcome::Parts(vec![p0, p2])))
    );

    let req = RepairReqPayload {
        entries: vec![
            RepairReqEntry {
                tick: 7,
                held_parts_mask: 0b0010,
            },
            RepairReqEntry {
                tick: 10,
                held_parts_mask: 0,
            },
        ],
    };
    let mut buf = Vec::new();
    req.encode(&mut buf).unwrap();
    assert_eq!(RepairReqPayload::decode(&buf).unwrap(), req);
    assert_eq!(RepairReqPayload::decode(&[]), Err(WireV2Error::Truncated));
    assert_eq!(
        RepairReqPayload::decode(&buf[..buf.len() - 1]),
        Err(WireV2Error::Truncated)
    );
    let mut trailing = buf.clone();
    trailing.push(0);
    assert_eq!(
        RepairReqPayload::decode(&trailing),
        Err(WireV2Error::PayloadTooLarge)
    );
    let too_many_req = RepairReqPayload {
        entries: vec![
            RepairReqEntry {
                tick: 1,
                held_parts_mask: 0,
            };
            MAX_REPAIR_REQ_ENTRIES + 1
        ],
    };
    assert_eq!(
        too_many_req.encode(&mut buf),
        Err(WireV2Error::PayloadTooLarge)
    );

    let data_msg = RepairDataPayload {
        tick: 42,
        part_idx: 2,
        total_parts: 3,
        data: b"part-body".to_vec(),
    };
    data_msg.encode(&mut buf).unwrap();
    assert_eq!(RepairDataPayload::decode(&buf).unwrap(), data_msg);
    assert_eq!(
        RepairDataPayload::decode(&buf[..5]),
        Err(WireV2Error::Truncated)
    );
    let bad_idx = RepairDataPayload {
        tick: 42,
        part_idx: 3,
        total_parts: 3,
        data: Vec::new(),
    };
    assert_eq!(bad_idx.encode(&mut buf), Err(WireV2Error::BadKind(3)));
    let oversize_data = RepairDataPayload {
        tick: 42,
        part_idx: 0,
        total_parts: 1,
        data: vec![0u8; REPAIR_DATA_MAX_BODY_LEN + 1],
    };
    assert_eq!(
        oversize_data.encode(&mut buf),
        Err(WireV2Error::PayloadTooLarge)
    );
}

struct TickReceiveState {
    expected_parts: u8,
    received_mask: u64,
    parts: Vec<Option<Vec<u8>>>,
}

impl TickReceiveState {
    fn is_complete(&self) -> bool {
        let full = DownlinkRepairHeader::missing_parts_mask(self.expected_parts, 0);
        self.expected_parts > 0 && self.received_mask == full
    }
}

#[test]
fn downlink_repair_10k_ticks_under_2pct_gilbert_elliott_loss_and_expiry() {
    let psk = [0xa5u8; 32];
    let salt = [0x19u8; 16];
    let conn_id = 42;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    let mut downlink_ch = GilbertElliottChannel::burst_2pct(0x1337_cafe);
    let mut uplink_ch = GilbertElliottChannel::burst_2pct(0xdead_beef);

    let mut history = PublicationHistory128::new();
    let mut server_pn = 1u64;
    let mut client_pn = 1u64;
    let mut client_win = PacketNumberWindow::new();
    let mut server_win = PacketNumberWindow::new();

    let mut expected_shapes_by_tick: BTreeMap<u32, Vec<RepairDataPayload>> = BTreeMap::new();
    let mut received_parts: BTreeMap<u32, TickReceiveState> = BTreeMap::new();
    let mut highest_complete_contiguous = 0u32;
    let mut highest_complete_any = 0u32;
    let mut highest_seen_tick = 0u32;

    let mut total_downlink_sent = 0u64;
    let mut total_downlink_dropped = 0u64;
    let mut current_burst = 0u32;
    let mut max_burst = 0u32;
    let mut ack_repairs_served = 0u64;
    let mut req_repairs_served = 0u64;
    let mut repaired_parts_received = 0u64;

    let mut uplink_wire_queue: VecDeque<Vec<u8>> = VecDeque::new();
    let mut downlink_wire_queue: VecDeque<Vec<u8>> = VecDeque::new();
    let mut wire = Vec::new();
    let mut plain = Vec::new();

    const TOTAL_TICKS: u32 = 10_000;
    const DRAIN_TICKS: u32 = 48;

    for tick in 1..=(TOTAL_TICKS + DRAIN_TICKS) {
        if tick <= TOTAL_TICKS {
            let total_parts: u8 = ((tick % 3) + 1) as u8;
            let mut shapes = Vec::with_capacity(usize::from(total_parts));
            let mut encoded_parts = Vec::with_capacity(usize::from(total_parts));
            for part_idx in 0..total_parts {
                let mut body = Vec::with_capacity(8);
                body.extend_from_slice(&(tick ^ (u32::from(part_idx) * 31)).to_le_bytes());
                body.extend_from_slice(&((tick.wrapping_mul(17)) ^ u32::from(total_parts)).to_le_bytes());
                let shape = RepairDataPayload {
                    tick,
                    part_idx,
                    total_parts,
                    data: body,
                };
                let mut part_wire = Vec::new();
                shape.encode(&mut part_wire).unwrap();
                shapes.push(shape);
                encoded_parts.push(part_wire);
            }
            history.record_tick(tick, encoded_parts.clone());
            expected_shapes_by_tick.insert(tick, shapes);

            for part_wire in &encoded_parts {
                seal_v2_datagram(
                    V2PacketKind::Bundle,
                    conn_id,
                    server_pn,
                    NonceDirection::ServerToClient,
                    &keys.s2c,
                    part_wire,
                    &mut wire,
                )
                .unwrap();
                server_pn += 1;
                total_downlink_sent += 1;

                if downlink_ch.step_drop() {
                    total_downlink_dropped += 1;
                    current_burst += 1;
                    if current_burst > max_burst {
                        max_burst = current_burst;
                    }
                } else {
                    current_burst = 0;
                    downlink_wire_queue.push_back(wire.clone());
                }
            }
        }

        while let Some(req_wire) = uplink_wire_queue.pop_front() {
            if uplink_ch.step_drop() {
                continue;
            }
            let hdr = open_v2_datagram(
                &req_wire,
                NonceDirection::ClientToServer,
                &keys.c2s,
                &mut server_win,
                &mut plain,
            )
            .unwrap();
            assert_eq!(hdr.conn_id, conn_id);

            match hdr.kind {
                V2PacketKind::Ack => {
                    let repair_hdr = DownlinkRepairHeader::from_bytes(&plain).unwrap();
                    if let Some((req_tick, outcome)) = history.request_from_header(&repair_hdr) {
                        match outcome {
                            RepairOutcome::Parts(repair_parts) => {
                                for part_wire in repair_parts {
                                    ack_repairs_served += 1;
                                    seal_v2_datagram(
                                        V2PacketKind::RepairData,
                                        conn_id,
                                        server_pn,
                                        NonceDirection::ServerToClient,
                                        &keys.s2c,
                                        &part_wire,
                                        &mut wire,
                                    )
                                    .unwrap();
                                    server_pn += 1;
                                    if !downlink_ch.step_drop() {
                                        downlink_wire_queue.push_back(wire.clone());
                                    }
                                }
                            }
                            RepairOutcome::ExpiredNeedsKeyframe { oldest_retained } => {
                                panic!(
                                    "unexpected expiry for ack-derived tick {req_tick} (oldest {oldest_retained})"
                                );
                            }
                        }
                    }
                }
                V2PacketKind::RepairReq => {
                    let req = RepairReqPayload::decode(&plain).unwrap();
                    for entry in req.entries {
                        match history.request_from_received(entry.tick, entry.held_parts_mask) {
                            RepairOutcome::Parts(repair_parts) => {
                                for part_wire in repair_parts {
                                    req_repairs_served += 1;
                                    seal_v2_datagram(
                                        V2PacketKind::RepairData,
                                        conn_id,
                                        server_pn,
                                        NonceDirection::ServerToClient,
                                        &keys.s2c,
                                        &part_wire,
                                        &mut wire,
                                    )
                                    .unwrap();
                                    server_pn += 1;
                                    if !downlink_ch.step_drop() {
                                        downlink_wire_queue.push_back(wire.clone());
                                    }
                                }
                            }
                            RepairOutcome::ExpiredNeedsKeyframe { oldest_retained } => {
                                panic!(
                                    "unexpected expiry for req tick {} (oldest {oldest_retained})",
                                    entry.tick
                                );
                            }
                        }
                    }
                }
                other => panic!("unexpected uplink packet kind {other:?}"),
            }
        }

        while let Some(pkt_wire) = downlink_wire_queue.pop_front() {
            let hdr = open_v2_datagram(
                &pkt_wire,
                NonceDirection::ServerToClient,
                &keys.s2c,
                &mut client_win,
                &mut plain,
            )
            .unwrap();
            assert_eq!(hdr.conn_id, conn_id);
            let decoded_part = RepairDataPayload::decode(&plain).unwrap();
            if decoded_part.tick > highest_seen_tick {
                highest_seen_tick = decoded_part.tick;
            }
            let newly_inserted = ingest_repair_part(&decoded_part, &mut received_parts);
            if hdr.kind == V2PacketKind::RepairData && newly_inserted {
                repaired_parts_received += 1;
            }
            if received_parts
                .get(&decoded_part.tick)
                .is_some_and(TickReceiveState::is_complete)
                && decoded_part.tick > highest_complete_any
            {
                highest_complete_any = decoded_part.tick;
            }
        }

        while received_parts
            .get(&(highest_complete_contiguous + 1))
            .is_some_and(TickReceiveState::is_complete)
        {
            highest_complete_contiguous += 1;
        }

        let incomplete_ticks: Vec<(u32, u64)> = ((highest_complete_contiguous + 1)
            ..=highest_seen_tick)
            .filter_map(|t| match received_parts.get(&t) {
                Some(state) if state.is_complete() => None,
                Some(state) => Some((t, state.received_mask)),
                None => Some((t, 0u64)),
            })
            .collect();

        let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(
            highest_complete_any,
            1,
            |t| received_parts.get(&t).is_some_and(TickReceiveState::is_complete),
        );

        let parts_mask = if let Some(&(oldest_gap, held_mask)) = incomplete_ticks.first() {
            let probe = DownlinkRepairHeader {
                ack_tick: highest_complete_any,
                ack_mask,
                parts_mask: held_mask,
            };
            if probe.oldest_incomplete_tick() == Some(oldest_gap) {
                held_mask
            } else {
                u64::MAX
            }
        } else if tick > TOTAL_TICKS && highest_complete_contiguous < TOTAL_TICKS {
            0u64
        } else {
            u64::MAX
        };

        let ack_hdr = DownlinkRepairHeader {
            ack_tick: highest_complete_any,
            ack_mask,
            parts_mask,
        };
        if ack_hdr.oldest_incomplete_tick().is_some() {
            let mut ack_payload = [0u8; DOWNLINK_REPAIR_HEADER_LEN];
            ack_hdr.encode(&mut ack_payload).unwrap();
            let mut ack_wire = Vec::new();
            seal_v2_datagram(
                V2PacketKind::Ack,
                conn_id,
                client_pn,
                NonceDirection::ClientToServer,
                &keys.c2s,
                &ack_payload,
                &mut ack_wire,
            )
            .unwrap();
            client_pn += 1;
            uplink_wire_queue.push_back(ack_wire);
        }

        if incomplete_ticks.len() > 1 {
            let entries: Vec<RepairReqEntry> = incomplete_ticks
                .iter()
                .skip(1)
                .take(4)
                .map(|&(t, held)| RepairReqEntry {
                    tick: t,
                    held_parts_mask: held,
                })
                .collect();
            let req = RepairReqPayload { entries };
            let mut req_payload = Vec::new();
            req.encode(&mut req_payload).unwrap();
            let mut req_wire = Vec::new();
            seal_v2_datagram(
                V2PacketKind::RepairReq,
                conn_id,
                client_pn,
                NonceDirection::ClientToServer,
                &keys.c2s,
                &req_payload,
                &mut req_wire,
            )
            .unwrap();
            client_pn += 1;
            uplink_wire_queue.push_back(req_wire);
        }
    }

    let loss_rate = total_downlink_dropped as f64 / total_downlink_sent as f64;
    assert!(
        (0.012..=0.032).contains(&loss_rate),
        "expected ~2% Gilbert-Elliott loss, got {:.4}",
        loss_rate
    );
    assert!(max_burst >= 2, "expected burst drops >= 2, got {max_burst}");
    assert!(ack_repairs_served > 0);
    assert!(req_repairs_served > 0);
    assert!(repaired_parts_received > 0);
    assert_eq!(highest_complete_contiguous, TOTAL_TICKS);

    for (tick, expected_shapes) in &expected_shapes_by_tick {
        let state = received_parts
            .get(tick)
            .expect("every tick must be present");
        assert_eq!(state.expected_parts as usize, expected_shapes.len());
        for (idx, expected) in expected_shapes.iter().enumerate() {
            let actual_bytes = state.parts[idx]
                .as_ref()
                .expect("every part must be recovered");
            let actual = RepairDataPayload::decode(actual_bytes).unwrap();
            assert_eq!(&actual, expected);
        }
    }

    assert_eq!(history.retained_count(), MAX_HISTORY_TICKS);
    let expected_oldest = TOTAL_TICKS - (MAX_HISTORY_TICKS as u32) + 1;
    assert_eq!(history.oldest_tick, expected_oldest);

    let expired_req = RepairReqPayload {
        entries: vec![
            RepairReqEntry {
                tick: expected_oldest - 1,
                held_parts_mask: 0,
            },
            RepairReqEntry {
                tick: 1,
                held_parts_mask: 0,
            },
            RepairReqEntry {
                tick: expected_oldest,
                held_parts_mask: 0,
            },
        ],
    };
    let mut expired_plain = Vec::new();
    expired_req.encode(&mut expired_plain).unwrap();
    let mut expired_wire = Vec::new();
    seal_v2_datagram(
        V2PacketKind::RepairReq,
        conn_id,
        client_pn,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &expired_plain,
        &mut expired_wire,
    )
    .unwrap();
    let open_hdr = open_v2_datagram(
        &expired_wire,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &mut server_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(open_hdr.kind, V2PacketKind::RepairReq);
    let decoded_expired = RepairReqPayload::decode(&plain).unwrap();
    assert_eq!(
        history.request_from_received(
            decoded_expired.entries[0].tick,
            decoded_expired.entries[0].held_parts_mask
        ),
        RepairOutcome::ExpiredNeedsKeyframe {
            oldest_retained: expected_oldest
        }
    );
    assert_eq!(
        history.request_from_received(
            decoded_expired.entries[1].tick,
            decoded_expired.entries[1].held_parts_mask
        ),
        RepairOutcome::ExpiredNeedsKeyframe {
            oldest_retained: expected_oldest
        }
    );
    match history.request_from_received(
        decoded_expired.entries[2].tick,
        decoded_expired.entries[2].held_parts_mask,
    ) {
        RepairOutcome::Parts(parts) => {
            assert_eq!(parts.len(), expected_shapes_by_tick[&expected_oldest].len());
        }
        other => panic!("expected oldest retained tick to be served, got {other:?}"),
    }
}

fn ingest_repair_part(
    part: &RepairDataPayload,
    received: &mut BTreeMap<u32, TickReceiveState>,
) -> bool {
    let entry = received.entry(part.tick).or_insert_with(|| TickReceiveState {
        expected_parts: part.total_parts,
        received_mask: 0u64,
        parts: vec![None; usize::from(part.total_parts)],
    });
    assert_eq!(entry.expected_parts, part.total_parts);
    let bit = 1u64 << part.part_idx;
    if (entry.received_mask & bit) == 0 {
        let mut encoded = Vec::new();
        part.encode(&mut encoded).unwrap();
        entry.received_mask |= bit;
        entry.parts[usize::from(part.part_idx)] = Some(encoded);
        true
    } else {
        false
    }
}

#[test]
fn wire_v2_nonce_exhaustion_guard_rejects_past_max_safe_pn() {
    let keys = SessionKeys::from_psk(&[0x55u8; 32], &[0x66u8; 16], 9);
    let mut wire = Vec::new();
    assert_eq!(check_v2_pn(0), Err(WireV2Error::NonceExhausted));
    assert_eq!(check_v2_pn(1), Ok(()));
    assert_eq!(check_v2_pn(MAX_SAFE_PN), Ok(()));
    assert_eq!(
        check_v2_pn(MAX_SAFE_PN + 1),
        Err(WireV2Error::NonceExhausted)
    );

    let mut pn = MAX_SAFE_PN;
    assert_eq!(next_safe_pn(&mut pn), Ok(MAX_SAFE_PN));
    assert_eq!(next_safe_pn(&mut pn), Err(WireV2Error::NonceExhausted));

    assert_eq!(
        seal_v2_datagram(
            V2PacketKind::Control,
            9,
            MAX_SAFE_PN + 1,
            NonceDirection::ServerToClient,
            &keys.s2c,
            b"exhausted",
            &mut wire,
        ),
        Err(WireV2Error::NonceExhausted)
    );
}
