use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use strata_net::wire_v2::{
    open_v2_datagram, peek_v2_conn_id, seal_v2_datagram, DownlinkRepairHeader,
    GilbertElliottChannel, NonceDirection, PacketNumberWindow, PublicationHistory128,
    RepairOutcome, SessionKeys, TapCounters32, V2Header, V2PacketKind, WireV2Error,
    DOWNLINK_REPAIR_HEADER_LEN, MAX_HISTORY_TICKS, V2_ENVELOPE_OVERHEAD, V2_MAX_PLAINTEXT_LEN,
};

#[test]
fn nat_migration_rebinds_only_on_authenticated_conn_id() {
    let psk = [0x3au8; 32];
    let salt = [0x91u8; 16];
    let conn_id = 0x51a7_c0de;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    assert_ne!(keys.c2s, keys.s2c);
    assert_ne!(keys.c2s, keys.e2h);
    assert_ne!(keys.c2s, keys.h2e);
    assert_ne!(keys.s2c, keys.e2h);
    assert_ne!(keys.s2c, keys.h2e);
    assert_ne!(keys.e2h, keys.h2e);

    let mut bound_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10)), 40001);
    let mut rx_win = PacketNumberWindow::new();

    let mut wire = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        1,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"tick-1",
        &mut wire,
    )
    .unwrap();
    assert_eq!(wire.len(), V2_ENVELOPE_OVERHEAD + 6);

    let (peek_kind, peek_conn) = peek_v2_conn_id(&wire).unwrap();
    assert_eq!(peek_kind, V2PacketKind::Input);
    assert_eq!(peek_conn, conn_id);

    let mut plain = Vec::new();
    let hdr = open_v2_datagram(
        &wire,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &mut rx_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(
        hdr,
        V2Header {
            kind: V2PacketKind::Input,
            conn_id,
            pn: 1
        }
    );
    assert_eq!(plain, b"tick-1");

    let attacker_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99)), 55555);
    let mut forged = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        2,
        NonceDirection::ClientToServer,
        &keys.s2c,
        b"forged",
        &mut forged,
    )
    .unwrap();

    let win_before = rx_win.clone();
    assert_eq!(
        open_v2_datagram(
            &forged,
            NonceDirection::ClientToServer,
            &keys.c2s,
            &mut rx_win,
            &mut plain,
        ),
        Err(WireV2Error::AuthFailed)
    );
    assert!(plain.is_empty());
    assert_eq!(rx_win, win_before);
    assert_ne!(bound_addr, attacker_addr);

    let migrated_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 10)), 52123);
    let mut migrated_wire = Vec::new();
    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        2,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"after-nat-rebind",
        &mut migrated_wire,
    )
    .unwrap();

    let (_, routed_conn) = peek_v2_conn_id(&migrated_wire).unwrap();
    assert_eq!(routed_conn, conn_id);
    let migrated_hdr = open_v2_datagram(
        &migrated_wire,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &mut rx_win,
        &mut plain,
    )
    .unwrap();
    assert_eq!(migrated_hdr.conn_id, conn_id);
    assert_eq!(migrated_hdr.pn, 2);
    assert_eq!(plain, b"after-nat-rebind");
    bound_addr = migrated_addr;
    assert_eq!(bound_addr.port(), 52123);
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

struct TickReceiveState {
    expected_parts: u8,
    received_mask: u64,
    parts: Vec<Option<Vec<u8>>>,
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

    let mut expected_parts_by_tick: BTreeMap<u32, Vec<Vec<u8>>> = BTreeMap::new();
    let mut received_parts: BTreeMap<u32, TickReceiveState> = BTreeMap::new();
    let mut complete_ticks = 0u32;
    let mut highest_complete_tick = 0u32;

    let mut total_downlink_sent = 0u64;
    let mut total_downlink_dropped = 0u64;
    let mut current_burst = 0u32;
    let mut max_burst = 0u32;
    let mut repair_requests_sent = 0u64;
    let mut repaired_parts_received = 0u64;

    let mut in_flight_repair_reqs: VecDeque<(u32, Vec<u8>)> = VecDeque::new();
    let mut wire = Vec::new();
    let mut plain = Vec::new();

    const TOTAL_TICKS: u32 = 10_000;
    const DRAIN_TICKS: u32 = 32;

    for tick in 1..=(TOTAL_TICKS + DRAIN_TICKS) {
        if tick <= TOTAL_TICKS {
            let part_count: u8 = ((tick % 3) + 1) as u8;
            let mut parts = Vec::with_capacity(usize::from(part_count));
            for part_idx in 0..part_count {
                let mut payload = Vec::with_capacity(12);
                payload.extend_from_slice(&tick.to_le_bytes());
                payload.push(part_idx);
                payload.push(part_count);
                payload.extend_from_slice(&(tick ^ (u32::from(part_idx) * 31)).to_le_bytes());
                parts.push(payload);
            }
            history.record_tick(tick, parts.clone());
            expected_parts_by_tick.insert(tick, parts.clone());
            received_parts.entry(tick).or_insert_with(|| TickReceiveState {
                expected_parts: part_count,
                received_mask: 0u64,
                parts: vec![None; usize::from(part_count)],
            });

            for part_payload in &parts {
                seal_v2_datagram(
                    V2PacketKind::Bundle,
                    conn_id,
                    server_pn,
                    NonceDirection::ServerToClient,
                    &keys.s2c,
                    part_payload,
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
                    open_v2_datagram(
                        &wire,
                        NonceDirection::ServerToClient,
                        &keys.s2c,
                        &mut client_win,
                        &mut plain,
                    )
                    .unwrap();
                    ingest_part(&plain, &mut received_parts);
                }
            }
        }

        while let Some((req_tick, req_wire)) = in_flight_repair_reqs.pop_front() {
            if !uplink_ch.step_drop() {
                open_v2_datagram(
                    &req_wire,
                    NonceDirection::ClientToServer,
                    &keys.c2s,
                    &mut server_win,
                    &mut plain,
                )
                .unwrap();
                let repair_hdr = DownlinkRepairHeader::from_bytes(&plain).unwrap();
                let outcome = history.request(req_tick, repair_hdr.parts_mask);
                match outcome {
                    RepairOutcome::Parts(repair_parts) => {
                        for part_payload in repair_parts {
                            seal_v2_datagram(
                                V2PacketKind::RepairData,
                                conn_id,
                                server_pn,
                                NonceDirection::ServerToClient,
                                &keys.s2c,
                                &part_payload,
                                &mut wire,
                            )
                            .unwrap();
                            server_pn += 1;
                            if !downlink_ch.step_drop() {
                                open_v2_datagram(
                                    &wire,
                                    NonceDirection::ServerToClient,
                                    &keys.s2c,
                                    &mut client_win,
                                    &mut plain,
                                )
                                .unwrap();
                                if ingest_part(&plain, &mut received_parts) {
                                    repaired_parts_received += 1;
                                }
                            }
                        }
                    }
                    RepairOutcome::ExpiredNeedsKeyframe { oldest_retained } => {
                        panic!("unexpected expiry for tick {req_tick} (oldest {oldest_retained})");
                    }
                }
            }
        }

        while let Some(state) = received_parts.get(&(highest_complete_tick + 1)) {
            let full = DownlinkRepairHeader::missing_parts_mask(state.expected_parts, 0);
            if state.received_mask == full {
                highest_complete_tick += 1;
                complete_ticks += 1;
            } else {
                break;
            }
        }

        let latest_published = tick.min(TOTAL_TICKS);
        let mut ack_mask = 0u32;
        for k in 0..32u32 {
            if let Some(check_tick) = highest_complete_tick.checked_sub(1 + k) {
                if check_tick >= 1 {
                    ack_mask |= 1u32 << k;
                }
            }
        }

        let mut queued = 0usize;
        for target_tick in (highest_complete_tick + 1)..=latest_published {
            if let Some(state) = received_parts.get(&target_tick) {
                let missing = DownlinkRepairHeader::missing_parts_mask(
                    state.expected_parts,
                    state.received_mask,
                );
                if missing != 0 {
                    let repair_hdr = DownlinkRepairHeader {
                        ack_tick: highest_complete_tick,
                        ack_mask,
                        parts_mask: missing,
                    };
                    let mut req_payload = [0u8; DOWNLINK_REPAIR_HEADER_LEN];
                    repair_hdr.encode(&mut req_payload).unwrap();
                    let decoded_hdr = DownlinkRepairHeader::from_bytes(&req_payload).unwrap();
                    assert_eq!(decoded_hdr, repair_hdr);
                    if highest_complete_tick > 1 {
                        assert!(decoded_hdr.acks_tick(highest_complete_tick));
                        assert!(decoded_hdr.acks_tick(highest_complete_tick - 1));
                    }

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
                    in_flight_repair_reqs.push_back((target_tick, req_wire));
                    repair_requests_sent += 1;
                    queued += 1;
                    if queued >= 4 {
                        break;
                    }
                }
            }
        }
    }

    let loss_rate = total_downlink_dropped as f64 / total_downlink_sent as f64;
    assert!(
        (0.012..=0.032).contains(&loss_rate),
        "expected ~2% Gilbert-Elliott loss, got {:.4}",
        loss_rate
    );
    assert!(max_burst >= 2, "expected burst drops >= 2, got {max_burst}");
    assert!(repair_requests_sent > 0);
    assert!(repaired_parts_received > 0);
    assert_eq!(complete_ticks, TOTAL_TICKS);
    assert_eq!(highest_complete_tick, TOTAL_TICKS);

    for (tick, expected) in &expected_parts_by_tick {
        let state = &received_parts[tick];
        let assembled: Vec<Vec<u8>> = state
            .parts
            .iter()
            .map(|p| p.clone().expect("every part must be recovered"))
            .collect();
        assert_eq!(&assembled, expected);
    }

    assert_eq!(history.retained_count(), MAX_HISTORY_TICKS);
    let expected_oldest = TOTAL_TICKS - (MAX_HISTORY_TICKS as u32) + 1;
    assert_eq!(history.oldest_tick, expected_oldest);

    assert_eq!(
        history.request(expected_oldest - 1, 1),
        RepairOutcome::ExpiredNeedsKeyframe {
            oldest_retained: expected_oldest
        }
    );
    assert_eq!(
        history.request(1, 1),
        RepairOutcome::ExpiredNeedsKeyframe {
            oldest_retained: expected_oldest
        }
    );
    match history.request(expected_oldest, 1) {
        RepairOutcome::Parts(parts) => assert_eq!(parts.len(), 1),
        other => panic!("expected oldest retained tick to be served, got {other:?}"),
    }
}

fn ingest_part(payload: &[u8], received: &mut BTreeMap<u32, TickReceiveState>) -> bool {
    let tick = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let part_idx = payload[4];
    let part_count = payload[5];
    let entry = received.entry(tick).or_insert_with(|| TickReceiveState {
        expected_parts: part_count,
        received_mask: 0u64,
        parts: vec![None; usize::from(part_count)],
    });
    let bit = 1u64 << part_idx;
    if (entry.received_mask & bit) == 0 {
        entry.received_mask |= bit;
        entry.parts[usize::from(part_idx)] = Some(payload.to_vec());
        true
    } else {
        false
    }
}
