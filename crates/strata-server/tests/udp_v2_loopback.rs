use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use strata_net::codec4::{
    BodyStateSample, Codec4Session, SimulcastLayerKind, SimulcastLayerRecord,
};
use strata_net::wire::{CompactInput8B, MAX_DATAGRAM_LEN};
use strata_net::wire_v2::{
    open_v2_datagram, seal_v2_datagram, DownlinkRepairHeader, NonceDirection, PacketNumberWindow,
    RepairDataPayload, RepairReqEntry, RepairReqPayload, SessionKeys, V2PacketKind,
};
use strata_server::edge::{
    decode_edge_fanout_payload, EdgeError, EdgeSeatObserver, EdgeSimulcastSplitter,
    SealedInputBatch,
};
use strata_server::encoder_pool::{EncoderPool, EncoderRecipient};
use strata_server::gateway::{
    parse_upgrade_request, upgrade_response, WEBSOCKET_SUBPROTOCOL, WEBSOCKET_SUBPROTOCOL_V2,
};
use strata_server::udp_v2::{
    tx_worker_for_room, RepairDampingConfig, RoomPartitionRelay, RoomPartitionRelayConfig,
    UdpV2Config, UdpV2Transport, DEFAULT_TX_WORKERS, MAX_PEER_PENDING_REPAIRS,
};
use strata_world::scene::{
    CharacterDoc, ColliderDoc, ComponentSet, EntityRecord, ShapeKind, TransformDoc,
};
use strata_world::world::DT;
use strata_world::{BodyIntent, SceneDoc, TickInputs, World};

fn bind_loopback_client() -> UdpSocket {
    let sock = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind client");
    sock.set_read_timeout(Some(Duration::from_millis(500)))
        .expect("timeout");
    sock
}

fn wait_poll_for(
    transport: &mut UdpV2Transport,
    out: &mut Vec<strata_server::udp_v2::ReceivedDatagram>,
    min_received: u64,
) -> strata_server::udp_v2::RecvPollStats {
    let mut total = strata_server::udp_v2::RecvPollStats::default();
    for _ in 0..40 {
        let stats = transport.poll_recv(out).expect("poll");
        total.received += stats.received;
        total.accepted += stats.accepted;
        total.auth_failed += stats.auth_failed;
        total.unknown_conn += stats.unknown_conn;
        total.replay_rejected += stats.replay_rejected;
        total.bad_format += stats.bad_format;
        total.migrations += stats.migrations;
        total.repair_requests += stats.repair_requests;
        total.repairs_queued += stats.repairs_queued;
        total.repairs_damped += stats.repairs_damped;
        total.repair_queue_drops += stats.repair_queue_drops;
        total.keyframes_needed += stats.keyframes_needed;
        total.budget_hit |= stats.budget_hit;
        if total.received >= min_received {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    total
}

#[test]
fn udp_v2_sockbuf_readback_budget_nat_migration_repair_and_partial_send_failure() {
    let config = UdpV2Config {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        recv_budget: 3,
        so_rcvbuf: 512 * 1024,
        so_sndbuf: 512 * 1024,
    };
    let (mut server, readback) = UdpV2Transport::bind(config).expect("bind server");
    assert_eq!(readback.requested_rcvbuf, 512 * 1024);
    assert_eq!(readback.requested_sndbuf, 512 * 1024);
    assert!(readback.actual_rcvbuf > 0);
    assert!(readback.actual_sndbuf > 0);
    let server_addr = server.local_addr().expect("server addr");

    let psk = [0x5Au8; 32];
    let salt = [0xA5u8; 16];
    let conn_id = 0x1020_3040u32;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    let client_a = bind_loopback_client();
    let client_b = bind_loopback_client();
    let addr_a = client_a.local_addr().expect("addr a");
    let addr_b = client_b.local_addr().expect("addr b");
    server.register_peer(conn_id, addr_a, keys.clone());

    let mut dgram = Vec::new();
    for pn in 1u64..=5 {
        let payload = [pn as u8; 12];
        seal_v2_datagram(
            V2PacketKind::Input,
            conn_id,
            pn,
            NonceDirection::ClientToServer,
            &keys.c2s,
            &payload,
            &mut dgram,
        )
        .expect("seal");
        client_a.send_to(&dgram, server_addr).expect("send");
    }
    std::thread::sleep(Duration::from_millis(20));

    let mut received = Vec::new();
    let first_poll = server.poll_recv(&mut received).expect("first poll");
    assert_eq!(first_poll.received, 3);
    assert_eq!(first_poll.accepted, 3);
    assert!(first_poll.budget_hit);

    let second_poll = wait_poll_for(&mut server, &mut received, 2);
    assert_eq!(second_poll.accepted, 2);
    assert!(!second_poll.budget_hit);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_a);

    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        6,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"forged-nat",
        &mut dgram,
    )
    .expect("seal forged");
    let last_idx = dgram.len() - 1;
    dgram[last_idx] ^= 0xFF;
    client_b.send_to(&dgram, server_addr).expect("send forged");

    let forged_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(forged_stats.auth_failed, 1);
    assert_eq!(forged_stats.migrations, 0);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_a);

    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        6,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"valid-nat",
        &mut dgram,
    )
    .expect("seal valid nat");
    client_b.send_to(&dgram, server_addr).expect("send valid nat");

    let mig_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(mig_stats.accepted, 1);
    assert_eq!(mig_stats.migrations, 1);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_b);

    let parts = vec![
        vec![0x11u8; 64],
        vec![0x22u8; 72],
        vec![0x33u8; 80],
        vec![0x44u8; 88],
    ];
    server.record_publication(10, parts.clone());

    let req = RepairReqPayload {
        entries: vec![RepairReqEntry {
            tick: 10,
            held_parts_mask: 0b0101,
        }],
    };
    let mut req_plain = Vec::new();
    req.encode(&mut req_plain).expect("encode repair req");
    seal_v2_datagram(
        V2PacketKind::RepairReq,
        conn_id,
        7,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &req_plain,
        &mut dgram,
    )
    .expect("seal repair req");
    client_b.send_to(&dgram, server_addr).expect("send repair req");

    let repair_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(repair_stats.repair_requests, 1);
    assert_eq!(repair_stats.repairs_queued, 2);

    let repair_outcomes = server.flush_repairs();
    assert_eq!(repair_outcomes.len(), 2);
    assert!(repair_outcomes.iter().all(|o| o.err.is_none()));

    let mut client_rx_window = PacketNumberWindow::new();
    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 16];
    let mut plain_out = Vec::new();
    let mut recovered = Vec::new();
    for _ in 0..2 {
        let (n, _) = client_b.recv_from(&mut recv_buf).expect("recv repair");
        assert!(n <= MAX_DATAGRAM_LEN);
        let hdr = open_v2_datagram(
            &recv_buf[..n],
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut client_rx_window,
            &mut plain_out,
        )
        .expect("open repair");
        assert_eq!(hdr.kind, V2PacketKind::RepairData);
        let decoded = RepairDataPayload::decode(&plain_out).expect("decode repair");
        recovered.push(decoded);
    }
    assert_eq!(recovered[0].tick, 10);
    assert_eq!(recovered[0].part_idx, 1);
    assert_eq!(recovered[0].total_parts, 4);
    assert_eq!(recovered[0].data, parts[1]);
    assert_eq!(recovered[1].tick, 10);
    assert_eq!(recovered[1].part_idx, 3);
    assert_eq!(recovered[1].total_parts, 4);
    assert_eq!(recovered[1].data, parts[3]);

    let ack_hdr = DownlinkRepairHeader {
        ack_tick: 11,
        ack_mask: !1u32,
        parts_mask: 0b1110,
    };
    seal_v2_datagram(
        V2PacketKind::Ack,
        conn_id,
        8,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &ack_hdr.to_bytes(),
        &mut dgram,
    )
    .expect("seal ack");
    client_b.send_to(&dgram, server_addr).expect("send ack");
    let ack_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(ack_stats.repairs_queued, 1);
    let ack_flush = server.flush_repairs();
    assert_eq!(ack_flush.len(), 1);
    let (n, _) = client_b.recv_from(&mut recv_buf).expect("recv ack repair");
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut client_rx_window,
        &mut plain_out,
    )
    .expect("open ack repair");
    assert_eq!(hdr.kind, V2PacketKind::RepairData);
    let decoded = RepairDataPayload::decode(&plain_out).expect("decode ack repair");
    assert_eq!(decoded.part_idx, 0);
    assert_eq!(decoded.data, parts[0]);

    let peer_good_1 = bind_loopback_client();
    let peer_good_2 = bind_loopback_client();
    let keys_1 = SessionKeys::from_psk(&psk, &salt, 101);
    let keys_bad = SessionKeys::from_psk(&psk, &salt, 102);
    let keys_2 = SessionKeys::from_psk(&psk, &salt, 103);
    server.register_peer(101, peer_good_1.local_addr().expect("g1"), keys_1.clone());
    let bad_addr: SocketAddr = "[::1]:12345".parse().expect("ipv6 addr");
    server.register_peer(102, bad_addr, keys_bad);
    server.register_peer(103, peer_good_2.local_addr().expect("g2"), keys_2.clone());

    let batch_outcomes = server.send_peer_batch(&[
        (101, V2PacketKind::Control, b"ok-first"),
        (102, V2PacketKind::Control, b"must-fail"),
        (103, V2PacketKind::Control, b"ok-third"),
    ]);
    assert_eq!(batch_outcomes.len(), 3);
    assert_eq!(batch_outcomes[0].conn_id, 101);
    assert!(batch_outcomes[0].err.is_none());
    assert!(batch_outcomes[0].bytes_sent > 0);
    assert_eq!(batch_outcomes[1].conn_id, 102);
    assert!(batch_outcomes[1].err.is_some());
    assert_eq!(batch_outcomes[2].conn_id, 103);
    assert!(batch_outcomes[2].err.is_none());
    assert!(batch_outcomes[2].bytes_sent > 0);

    let (n1, _) = peer_good_1.recv_from(&mut recv_buf).expect("recv g1");
    let mut win1 = PacketNumberWindow::new();
    let mut p1 = Vec::new();
    open_v2_datagram(
        &recv_buf[..n1],
        NonceDirection::ServerToClient,
        &keys_1.s2c,
        &mut win1,
        &mut p1,
    )
    .expect("open g1");
    assert_eq!(p1, b"ok-first");

    let (n2, _) = peer_good_2.recv_from(&mut recv_buf).expect("recv g2");
    let mut win2 = PacketNumberWindow::new();
    let mut p2 = Vec::new();
    open_v2_datagram(
        &recv_buf[..n2],
        NonceDirection::ServerToClient,
        &keys_2.s2c,
        &mut win2,
        &mut p2,
    )
    .expect("open g2");
    assert_eq!(p2, b"ok-third");
}

fn build_multi_walker_world(count: usize) -> World {
    let mut doc = SceneDoc::new("encoder_pool_field");
    doc.entities.insert(
        "ground".into(),
        EntityRecord {
            parent: None,
            tags: Vec::new(),
            components: ComponentSet {
                transform: Some(TransformDoc {
                    pos: [0.0, -0.5, 0.0],
                    rot: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                }),
                collider: Some(ColliderDoc {
                    shape: ShapeKind::Box,
                    half_extents: [1000.0, 0.5, 1000.0],
                    radius: 0.0,
                    half_height: 0.0,
                    solid: true,
                }),
                ..ComponentSet::default()
            },
        },
    );
    for idx in 0..count {
        let ring = idx % 3;
        let radius = match ring {
            0 => 20.0 + (idx as f32) * 1.2,
            1 => 150.0 + (idx as f32) * 2.5,
            _ => 420.0 + (idx as f32) * 4.0,
        };
        let angle = (idx as f32) * 0.41;
        let x = radius * angle.cos();
        let z = radius * angle.sin();
        doc.entities.insert(
            format!("walker_{idx:03}"),
            EntityRecord {
                parent: None,
                tags: Vec::new(),
                components: ComponentSet {
                    transform: Some(TransformDoc {
                        pos: [x, 0.9001, z],
                        rot: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    }),
                    collider: Some(ColliderDoc {
                        shape: ShapeKind::Capsule,
                        half_extents: [0.0, 0.0, 0.0],
                        radius: 0.3,
                        half_height: 0.9,
                        solid: true,
                    }),
                    character: Some(CharacterDoc {
                        move_speed: 4.0,
                        jump_speed: 5.0,
                        gravity: 9.81,
                        radius: 0.3,
                        half_height: 0.9,
                        step_height: 0.3,
                    }),
                    ..ComponentSet::default()
                },
            },
        );
    }
    let mut world = World::from_scene(&doc).expect("world");
    let mut inputs = TickInputs::new();
    for idx in 0..count {
        let key = format!("walker_{idx:03}");
        let entity = world.entity_by_key(&key).expect("walker");
        inputs = inputs.with_body_intent(
            entity,
            BodyIntent {
                move_xz: [1.5, -0.5],
                aim_yaw_pitch: [0.3, 0.05],
                jump: false,
                buttons: 1,
            },
        );
    }
    for _ in 0..3 {
        world.step(&inputs).expect("step");
    }
    world
}

#[test]
fn encoder_pool_inline_vs_two_workers_zero_snapshot_clones_and_mtu_bound() {
    let world = build_multi_walker_world(64);
    let snap = Arc::new(world.snapshot());

    let psk = [0x33u8; 32];
    let salt = [0x77u8; 16];

    for workers in [2usize, 3usize] {
        let pool_inline = EncoderPool::new(0);
        let pool_workers = EncoderPool::new(workers);
        assert_eq!(pool_inline.worker_count(), 0);
        assert_eq!(pool_workers.worker_count(), workers);

        let mut recipient_keys = Vec::new();
        for i in 0..8u32 {
            let conn_id = 1000 + i;
            let keys = SessionKeys::from_psk(&psk, &salt, conn_id);
            let obs = [(i as f32) * 15.0, 1.0, -(i as f32) * 10.0];
            pool_inline.register_recipient(EncoderRecipient::new(conn_id, obs, keys.s2c));
            pool_workers.register_recipient(EncoderRecipient::new(conn_id, obs, keys.s2c));
            recipient_keys.push((conn_id, keys.s2c));
        }

        let mut worker_dgrams = Vec::new();
        for tick in 1u32..=6 {
            let a = pool_inline.encode_tick(Arc::clone(&snap), tick, DT);
            let b = pool_workers.encode_tick(Arc::clone(&snap), tick, DT);
            assert_eq!(a, b);
            assert_eq!(a.len(), 8);
            assert_eq!(pool_inline.snapshot_handoffs_last_tick(), 0);
            assert_eq!(pool_workers.snapshot_handoffs_last_tick(), workers as u64);
            assert_eq!(pool_inline.snapshot_clone_count(), 0);
            assert_eq!(pool_workers.snapshot_clone_count(), 0);
            worker_dgrams.push(b);
        }

        assert_eq!(Arc::strong_count(&snap), 1);

        for (slot, &(conn_id, key)) in recipient_keys.iter().enumerate() {
            let mut rx_window = PacketNumberWindow::new();
            let mut decoder = Codec4Session::default();
            let mut plain = Vec::new();
            for tick_batch in &worker_dgrams {
                let item = &tick_batch[slot];
                assert_eq!(item.conn_id, conn_id);
                assert!(item.datagram.len() <= MAX_DATAGRAM_LEN);
                let hdr = open_v2_datagram(
                    &item.datagram,
                    NonceDirection::ServerToClient,
                    &key,
                    &mut rx_window,
                    &mut plain,
                )
                .expect("open encoded");
                assert_eq!(hdr.kind, V2PacketKind::Bundle);
                let frame = decoder.decode_tick(DT, &plain).expect("decode codec4");
                assert_eq!(frame.tick, item.tick);
            }
        }
    }
}

#[test]
fn edge_sealed_input_batch_rejects_100_of_100_forged_and_simulcast_splitter_fanout() {
    let edge_key = [0xC3u8; 32];
    let inputs = vec![
        (
            0u16,
            CompactInput8B {
                buttons: 0x0015,
                axes: [12, -8, 64, 0],
                sequence: 42,
            },
        ),
        (
            1u16,
            CompactInput8B {
                buttons: 0x0002,
                axes: [-40, 0, 100, 1],
                sequence: 43,
            },
        ),
        (
            2u16,
            CompactInput8B {
                buttons: 0x0100,
                axes: [0, 5, -30, 0],
                sequence: 44,
            },
        ),
    ];

    let sealed = SealedInputBatch::seal(777, &inputs, &edge_key).expect("seal");
    let opened = sealed.verify_and_open(&edge_key).expect("verify");
    assert_eq!(opened, inputs.as_slice());

    let mut encoded = Vec::new();
    sealed.encode(&mut encoded).expect("encode");
    let roundtrip = SealedInputBatch::decode(&encoded).expect("decode");
    assert_eq!(roundtrip, sealed);
    assert_eq!(roundtrip.verify_and_open(&edge_key).expect("rt"), inputs.as_slice());

    let mut rejected = 0usize;
    for case in 0..100usize {
        let mut forged = sealed.clone();
        match case % 5 {
            0 => {
                forged.tick = forged.tick.wrapping_add((case as u32) + 1);
            }
            1 => {
                let idx = case % forged.inputs.len();
                forged.inputs[idx].1.buttons ^= (1u16) << (case % 16);
            }
            2 => {
                forged.inputs.swap(0, 1);
            }
            3 => {
                forged.tag[case % 16] ^= 1u8 << ((case / 16) % 8);
            }
            _ => {
                let idx = case % forged.inputs.len();
                forged.inputs[idx].0 = forged.inputs[idx].0.wrapping_add(10);
            }
        }
        let check = if case == 99 {
            let mut wrong_key = edge_key;
            wrong_key[0] ^= 1;
            sealed.verify_and_open(&wrong_key)
        } else {
            forged.verify_and_open(&edge_key)
        };
        assert_eq!(check, Err(EdgeError::ForgedBatch));
        rejected += 1;
    }
    assert_eq!(rejected, 100);

    let mut splitter = EdgeSimulcastSplitter::new(128);
    assert_eq!(splitter.baseline_bytes_per_seat(), 0);

    let near_body = BodyStateSample {
        x: 10.0,
        y: 1.0,
        z: 5.0,
        vx: 1.0,
        vz: 0.0,
        yaw: 0.2,
        pitch: 0.0,
        grounded: true,
    };
    let mid_body = BodyStateSample {
        x: 140.0,
        y: 1.0,
        z: 0.0,
        vx: 0.0,
        vz: 2.0,
        yaw: -0.5,
        pitch: 0.1,
        grounded: true,
    };
    let far_body = BodyStateSample {
        x: 320.0,
        y: 1.0,
        z: 0.0,
        vx: 0.0,
        vz: 0.0,
        yaw: 1.0,
        pitch: 0.0,
        grounded: true,
    };
    let hidden_body = BodyStateSample {
        x: 20.0,
        y: 1.0,
        z: 0.0,
        vx: 0.0,
        vz: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        grounded: true,
    };

    splitter.ingest_layer_records(
        55,
        &[
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, 1, &near_body, 0x11, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L1, 1, &near_body, 0x11, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 1, &near_body, 0x11, 0b11),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, 2, &mid_body, 0x22, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L1, 2, &mid_body, 0x22, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 2, &mid_body, 0x22, 0b11),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L1, 3, &far_body, 0x33, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 3, &far_body, 0x33, 0b11),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, 4, &hidden_body, 0x44, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 4, &hidden_body, 0x44, 0b10),
        ],
    );

    let key0 = [0x11u8; 32];
    let key1 = [0x22u8; 32];
    let mut seats = vec![
        EdgeSeatObserver::new(0, 500, [0.0, 1.0, 0.0], 0b01, key0, 1),
        EdgeSeatObserver::new(1, 501, [150.0, 1.0, 0.0], 0b10, key1, 1),
    ];

    let fanout = splitter.fanout_all(&mut seats).expect("fanout");
    assert_eq!(fanout.len(), 2);
    assert_eq!(seats[0].next_pn(), 2);
    assert_eq!(seats[1].next_pn(), 2);

    let mut win0 = PacketNumberWindow::new();
    let mut plain0 = Vec::new();
    assert!(fanout[0].datagram.len() <= MAX_DATAGRAM_LEN);
    let hdr0 = open_v2_datagram(
        &fanout[0].datagram,
        NonceDirection::ServerToClient,
        &key0,
        &mut win0,
        &mut plain0,
    )
    .expect("open seat 0");
    assert_eq!(hdr0.kind, V2PacketKind::Layer);
    let (tick0, recs0) = decode_edge_fanout_payload(&plain0).expect("decode seat 0");
    assert_eq!(tick0, 55);
    assert_eq!(recs0.len(), 3);
    assert_eq!(recs0[0].body_id, 1);
    assert_eq!(recs0[0].layer, SimulcastLayerKind::L2);
    assert_eq!(recs0[1].body_id, 2);
    assert_eq!(recs0[1].layer, SimulcastLayerKind::L1);
    assert_eq!(recs0[2].body_id, 3);
    assert_eq!(recs0[2].layer, SimulcastLayerKind::L0);

    let mut win1 = PacketNumberWindow::new();
    let mut plain1 = Vec::new();
    assert!(fanout[1].datagram.len() <= MAX_DATAGRAM_LEN);
    open_v2_datagram(
        &fanout[1].datagram,
        NonceDirection::ServerToClient,
        &key1,
        &mut win1,
        &mut plain1,
    )
    .expect("open seat 1");
    let (tick1, recs1) = decode_edge_fanout_payload(&plain1).expect("decode seat 1");
    assert_eq!(tick1, 55);
    assert_eq!(recs1.len(), 4);
    assert!(recs1.iter().any(|r| r.body_id == 4));
    assert_eq!(
        recs1.iter().find(|r| r.body_id == 2).expect("b2").layer,
        SimulcastLayerKind::L2
    );
}

#[test]
fn edge_simulcast_splitter_advances_nonce_across_consecutive_ticks() {
    let mut splitter = EdgeSimulcastSplitter::new(16);
    let body = BodyStateSample {
        x: 15.0,
        y: 1.0,
        z: 0.0,
        vx: 1.0,
        vz: 0.0,
        yaw: 0.1,
        pitch: 0.0,
        grounded: true,
    };

    let key0 = [0x31u8; 32];
    let key1 = [0x42u8; 32];
    let mut seats = vec![
        EdgeSeatObserver::new(0, 600, [0.0, 1.0, 0.0], 0b01, key0, 1),
        EdgeSeatObserver::new(1, 601, [50.0, 1.0, 0.0], 0b10, key1, 10),
    ];

    splitter.ingest_layer_records(
        55,
        &[
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, 1, &body, 0x11, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 1, &body, 0x11, 0b11),
        ],
    );
    let fanout_55 = splitter.fanout_all(&mut seats).expect("fanout 55");
    assert_eq!(seats[0].next_pn(), 2);
    assert_eq!(seats[1].next_pn(), 11);

    let moved_body = BodyStateSample { x: 16.0, ..body };
    splitter.ingest_layer_records(
        56,
        &[
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, 1, &moved_body, 0x12, 0),
            SimulcastLayerRecord::from_body(SimulcastLayerKind::L0, 1, &moved_body, 0x12, 0b11),
        ],
    );
    let fanout_56 = splitter.fanout_all(&mut seats).expect("fanout 56");
    assert_eq!(seats[0].next_pn(), 3);
    assert_eq!(seats[1].next_pn(), 12);

    for (idx, key) in [key0, key1].iter().enumerate() {
        let mut window = PacketNumberWindow::new();
        let mut plain1 = Vec::new();
        let mut plain2 = Vec::new();
        let hdr1 = open_v2_datagram(
            &fanout_55[idx].datagram,
            NonceDirection::ServerToClient,
            key,
            &mut window,
            &mut plain1,
        )
        .expect("open tick 55");
        let hdr2 = open_v2_datagram(
            &fanout_56[idx].datagram,
            NonceDirection::ServerToClient,
            key,
            &mut window,
            &mut plain2,
        )
        .expect("open tick 56");
        assert!(hdr1.pn < hdr2.pn);
        let (tick1, _) = decode_edge_fanout_payload(&plain1).expect("decode 55");
        let (tick2, _) = decode_edge_fanout_payload(&plain2).expect("decode 56");
        assert_eq!(tick1, 55);
        assert_eq!(tick2, 56);
    }
}

#[test]
fn udp_v2_repair_req_deduplicates_and_caps_peer_pending_queue() {
    let (mut server, _) = UdpV2Transport::bind_with_damping(
        UdpV2Config::default(),
        RepairDampingConfig::unbounded(),
    )
    .expect("bind server");
    let server_addr = server.local_addr().expect("server addr");

    let psk = [0x91u8; 32];
    let salt = [0x24u8; 16];
    let conn_id = 0x55AA_0001u32;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    let client = bind_loopback_client();
    let client_addr = client.local_addr().expect("client addr");
    server.register_peer(conn_id, client_addr, keys.clone());

    let parts = vec![
        vec![0x11u8; 48],
        vec![0x22u8; 48],
        vec![0x33u8; 48],
        vec![0x44u8; 48],
    ];
    server.record_publication(10, parts.clone());

    let dup_req = RepairReqPayload {
        entries: vec![
            RepairReqEntry {
                tick: 10,
                held_parts_mask: 0b0101,
            };
            97
        ],
    };
    let mut req_plain = Vec::new();
    let mut dgram = Vec::new();
    dup_req.encode(&mut req_plain).expect("encode dup req");
    seal_v2_datagram(
        V2PacketKind::RepairReq,
        conn_id,
        1,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &req_plain,
        &mut dgram,
    )
    .expect("seal dup req");
    client.send_to(&dgram, server_addr).expect("send dup req");

    let mut received = Vec::new();
    let dup_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(dup_stats.repair_requests, 1);
    assert_eq!(dup_stats.repairs_queued, 2);
    assert_eq!(dup_stats.repair_queue_drops, 0);
    let peer = server.peer(conn_id).expect("peer");
    assert!(peer.pending_repairs.len() <= 2);
    assert_eq!(peer.pending_repairs.len(), 2);

    let _ = server.flush_repairs();

    for tick in 20u32..60u32 {
        server.record_publication(tick, parts.clone());
    }

    let mut next_client_pn = 2u64;
    let mut total_drops = 0u64;
    for chunk_start in [20u32, 36u32, 52u32] {
        let entries: Vec<RepairReqEntry> = (chunk_start..chunk_start + 16)
            .filter(|&t| t < 60)
            .map(|tick| RepairReqEntry {
                tick,
                held_parts_mask: 0,
            })
            .collect();
        let req = RepairReqPayload { entries };
        req.encode(&mut req_plain).expect("encode cap req");
        seal_v2_datagram(
            V2PacketKind::RepairReq,
            conn_id,
            next_client_pn,
            NonceDirection::ClientToServer,
            &keys.c2s,
            &req_plain,
            &mut dgram,
        )
        .expect("seal cap req");
        next_client_pn += 1;
        client.send_to(&dgram, server_addr).expect("send cap req");
        let stats = wait_poll_for(&mut server, &mut received, 1);
        total_drops += stats.repair_queue_drops;
    }

    let peer = server.peer(conn_id).expect("peer");
    assert_eq!(peer.pending_repairs.len(), MAX_PEER_PENDING_REPAIRS);
    assert!(total_drops > 0);
    assert_eq!(peer.next_tx_pn, 1 + 2 + MAX_PEER_PENDING_REPAIRS as u64);
}

#[test]
fn udp_v2_nat_migration_is_monotonic_against_reordered_old_addr() {
    let (mut server, _) = UdpV2Transport::bind(UdpV2Config::default()).expect("bind server");
    let server_addr = server.local_addr().expect("server addr");

    let psk = [0x6Bu8; 32];
    let salt = [0xB6u8; 16];
    let conn_id = 0x7788_99AAu32;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    let client_a = bind_loopback_client();
    let client_b = bind_loopback_client();
    let addr_a = client_a.local_addr().expect("addr a");
    let addr_b = client_b.local_addr().expect("addr b");
    server.register_peer(conn_id, addr_a, keys.clone());

    let mut dgram = Vec::new();
    let mut received = Vec::new();

    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        10,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"pn-10",
        &mut dgram,
    )
    .expect("seal 10");
    client_a.send_to(&dgram, server_addr).expect("send 10");
    let s10 = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(s10.accepted, 1);
    assert_eq!(s10.migrations, 0);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_a);
    assert!(!received.last().expect("r10").migrated);

    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        12,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"pn-12",
        &mut dgram,
    )
    .expect("seal 12");
    client_b.send_to(&dgram, server_addr).expect("send 12");
    let s12 = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(s12.accepted, 1);
    assert_eq!(s12.migrations, 1);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_b);
    assert!(received.last().expect("r12").migrated);

    seal_v2_datagram(
        V2PacketKind::Input,
        conn_id,
        11,
        NonceDirection::ClientToServer,
        &keys.c2s,
        b"pn-11-stale",
        &mut dgram,
    )
    .expect("seal 11");
    client_a.send_to(&dgram, server_addr).expect("send 11");
    let s11 = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(s11.accepted, 1);
    assert_eq!(s11.migrations, 0);
    assert_eq!(server.peer(conn_id).expect("peer").addr, addr_b);
    assert!(!received.last().expect("r11").migrated);
}

#[test]
fn udp_v2_repair_damping_throttles_bursts_while_allowing_recovery() {
    let (mut server, _) = UdpV2Transport::bind(UdpV2Config::default()).expect("bind server");
    let server_addr = server.local_addr().expect("server addr");
    let damping = server.repair_damping();
    assert_eq!(damping.max_repairs_per_peer_per_tick, 8);
    assert_eq!(damping.dedupe_window_ticks, 4);

    let psk = [0x3Cu8; 32];
    let salt = [0x71u8; 16];
    let conn_id = 0x9900_0001u32;
    let keys = SessionKeys::from_psk(&psk, &salt, conn_id);

    let client = bind_loopback_client();
    let client_addr = client.local_addr().expect("client addr");
    server.register_peer(conn_id, client_addr, keys.clone());

    let parts = vec![
        vec![0x10u8; 32],
        vec![0x20u8; 32],
        vec![0x30u8; 32],
        vec![0x40u8; 32],
    ];
    for tick in 1u32..=10 {
        server.record_publication(tick, parts.clone());
    }

    let mut req_plain = Vec::new();
    let mut dgram = Vec::new();
    let mut received = Vec::new();

    let single_req = RepairReqPayload {
        entries: vec![RepairReqEntry {
            tick: 10,
            held_parts_mask: 0b1100,
        }],
    };
    single_req.encode(&mut req_plain).expect("encode single");
    for pn in 1u64..=8 {
        seal_v2_datagram(
            V2PacketKind::RepairReq,
            conn_id,
            pn,
            NonceDirection::ClientToServer,
            &keys.c2s,
            &req_plain,
            &mut dgram,
        )
        .expect("seal dup burst");
        client.send_to(&dgram, server_addr).expect("send dup burst");
    }

    let burst_stats = wait_poll_for(&mut server, &mut received, 8);
    assert_eq!(burst_stats.repairs_queued, 2);
    assert_eq!(burst_stats.repairs_damped, 14);
    let _ = server.flush_repairs();

    let flood_req = RepairReqPayload {
        entries: (1u32..=8)
            .map(|tick| RepairReqEntry {
                tick,
                held_parts_mask: 0,
            })
            .collect(),
    };
    flood_req.encode(&mut req_plain).expect("encode flood");
    seal_v2_datagram(
        V2PacketKind::RepairReq,
        conn_id,
        9,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &req_plain,
        &mut dgram,
    )
    .expect("seal flood");
    client.send_to(&dgram, server_addr).expect("send flood");

    let flood_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(flood_stats.repairs_queued, 6);
    assert_eq!(flood_stats.repairs_damped, 26);
    let _ = server.flush_repairs();

    for _ in 0..damping.dedupe_window_ticks {
        server.advance_server_tick();
    }
    single_req
        .encode(&mut req_plain)
        .expect("encode post-window single");
    seal_v2_datagram(
        V2PacketKind::RepairReq,
        conn_id,
        10,
        NonceDirection::ClientToServer,
        &keys.c2s,
        &req_plain,
        &mut dgram,
    )
    .expect("seal retry");
    client.send_to(&dgram, server_addr).expect("send retry");

    let retry_stats = wait_poll_for(&mut server, &mut received, 1);
    assert_eq!(retry_stats.repairs_queued, 2);
    assert_eq!(retry_stats.repairs_damped, 0);
}

#[test]
fn room_partition_relay_1_rx_4_tx_fanout_and_repair_damping() {
    let config = RoomPartitionRelayConfig {
        tx_workers: DEFAULT_TX_WORKERS,
        ..RoomPartitionRelayConfig::default()
    };
    let mut relay = RoomPartitionRelay::start(config).expect("start relay");
    assert_eq!(relay.tx_worker_count(), 4);
    let relay_addr = relay.local_addr();

    let psk = [0x88u8; 32];
    let salt = [0x22u8; 16];
    let mut clients = Vec::new();
    for room_id in 0u64..8u64 {
        assert_eq!(relay.worker_for_room(room_id), tx_worker_for_room(room_id, 4));
        let conn_id = 4000 + room_id as u32;
        let keys = SessionKeys::from_psk(&psk, &salt, conn_id);
        let sock = bind_loopback_client();
        let addr = sock.local_addr().expect("client addr");
        relay
            .register_peer(room_id, conn_id, addr, keys.clone())
            .expect("register peer");
        clients.push((room_id, conn_id, sock, keys));
    }

    for &(room_id, _, _, _) in &clients {
        let payload = format!("room-{room_id}-tick-1").into_bytes();
        relay
            .fanout_room(room_id, V2PacketKind::Bundle, payload)
            .expect("fanout room");
    }

    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 16];
    let mut plain = Vec::new();
    for (room_id, conn_id, sock, keys) in &clients {
        let (n, _) = sock.recv_from(&mut recv_buf).expect("recv fanout");
        let mut win = PacketNumberWindow::new();
        let hdr = open_v2_datagram(
            &recv_buf[..n],
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut win,
            &mut plain,
        )
        .expect("open fanout");
        assert_eq!(hdr.conn_id, *conn_id);
        assert_eq!(hdr.kind, V2PacketKind::Bundle);
        assert_eq!(plain, format!("room-{room_id}-tick-1").into_bytes());
    }

    let parts = vec![vec![0xABu8; 40], vec![0xCDu8; 40]];
    relay
        .record_publication(3, 20, parts.clone())
        .expect("record publication");

    let req = RepairReqPayload {
        entries: vec![RepairReqEntry {
            tick: 20,
            held_parts_mask: 0b01,
        }],
    };
    let mut req_plain = Vec::new();
    req.encode(&mut req_plain).expect("encode req");
    let mut wire = Vec::new();
    let (_, conn_id_r3, sock_r3, keys_r3) = &clients[3];
    for pn in 1u64..=5 {
        seal_v2_datagram(
            V2PacketKind::RepairReq,
            *conn_id_r3,
            pn,
            NonceDirection::ClientToServer,
            &keys_r3.c2s,
            &req_plain,
            &mut wire,
        )
        .expect("seal repair req");
        sock_r3.send_to(&wire, relay_addr).expect("send repair req");
    }

    let (n, _) = sock_r3.recv_from(&mut recv_buf).expect("recv repair");
    let mut repair_win = PacketNumberWindow::new();
    let repair_hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys_r3.s2c,
        &mut repair_win,
        &mut plain,
    )
    .expect("open repair");
    assert_eq!(repair_hdr.kind, V2PacketKind::RepairData);
    let repair_data = RepairDataPayload::decode(&plain).expect("decode repair");
    assert_eq!(repair_data.tick, 20);
    assert_eq!(repair_data.part_idx, 1);
    assert_eq!(repair_data.data, parts[1]);

    let mut stats = relay.stats();
    for _ in 0..40 {
        stats = relay.stats();
        if stats.rx_accepted >= 5 && stats.repairs_damped >= 4 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(stats.rx_accepted, 5);
    assert_eq!(stats.repairs_queued, 1);
    assert_eq!(stats.repairs_damped, 4);
    assert_eq!(stats.tx_packets_per_worker.len(), 4);
    for worker_idx in 0..4 {
        assert!(
            stats.tx_packets_per_worker[worker_idx] >= 2,
            "worker {worker_idx} should have served >= 2 packets, got {}",
            stats.tx_packets_per_worker[worker_idx]
        );
    }

    let mut drained = Vec::new();
    let count = relay.drain_received(&mut drained);
    assert_eq!(count, 5);
    assert!(drained.iter().all(|item| item.room_id == 3));

    relay.stop();
}

#[test]
fn room_partition_relay_cross_worker_move_removes_old_fanout_and_preserves_nonce() {
    let config = RoomPartitionRelayConfig {
        tx_workers: DEFAULT_TX_WORKERS,
        ..RoomPartitionRelayConfig::default()
    };
    let mut relay = RoomPartitionRelay::start(config).expect("start relay");

    let room_a = 0u64;
    let room_b = 1u64;
    let room_c = 5u64;
    assert_ne!(relay.worker_for_room(room_a), relay.worker_for_room(room_b));
    assert_eq!(relay.worker_for_room(room_b), relay.worker_for_room(room_c));

    let psk = [0x44u8; 32];
    let salt = [0x99u8; 16];
    let moved_conn_id = 5100u32;
    let sentinel_conn_id = 5101u32;
    let keys = SessionKeys::from_psk(&psk, &salt, moved_conn_id);
    let sentinel_keys = SessionKeys::from_psk(&psk, &salt, sentinel_conn_id);

    let moved_sock = bind_loopback_client();
    let sentinel_sock = bind_loopback_client();
    let moved_addr = moved_sock.local_addr().expect("moved addr");
    let sentinel_addr = sentinel_sock.local_addr().expect("sentinel addr");

    relay
        .register_peer(room_a, moved_conn_id, moved_addr, keys.clone())
        .expect("register moved in room_a");
    relay
        .register_peer(room_a, sentinel_conn_id, sentinel_addr, sentinel_keys.clone())
        .expect("register sentinel in room_a");

    relay
        .fanout_room(room_a, V2PacketKind::Bundle, b"room-a-initial".to_vec())
        .expect("fanout room_a initial");

    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 16];
    let mut plain = Vec::new();
    let mut moved_win = PacketNumberWindow::new();
    let mut sentinel_win = PacketNumberWindow::new();

    let (n, _) = moved_sock.recv_from(&mut recv_buf).expect("moved recv initial");
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut moved_win,
        &mut plain,
    )
    .expect("open moved initial");
    assert_eq!(hdr.pn, 1);
    assert_eq!(plain, b"room-a-initial");

    let (n, _) = sentinel_sock
        .recv_from(&mut recv_buf)
        .expect("sentinel recv initial");
    open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &sentinel_keys.s2c,
        &mut sentinel_win,
        &mut plain,
    )
    .expect("open sentinel initial");
    assert_eq!(plain, b"room-a-initial");

    relay
        .register_peer(room_b, moved_conn_id, moved_addr, keys.clone())
        .expect("move peer to room_b on different worker");

    relay
        .fanout_room(room_a, V2PacketKind::Bundle, b"room-a-after-move".to_vec())
        .expect("fanout room_a after move");
    let (n, _) = sentinel_sock
        .recv_from(&mut recv_buf)
        .expect("sentinel recv after move");
    open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &sentinel_keys.s2c,
        &mut sentinel_win,
        &mut plain,
    )
    .expect("open sentinel after move");
    assert_eq!(plain, b"room-a-after-move");

    relay
        .fanout_room(room_b, V2PacketKind::Bundle, b"room-b-after-move".to_vec())
        .expect("fanout room_b");
    let (n, _) = moved_sock.recv_from(&mut recv_buf).expect("moved recv room_b");
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut moved_win,
        &mut plain,
    )
    .expect("open moved room_b");
    assert_eq!(hdr.pn, 2);
    assert_eq!(plain, b"room-b-after-move");

    moved_sock
        .set_read_timeout(Some(Duration::from_millis(50)))
        .expect("short timeout");
    assert!(
        moved_sock.recv_from(&mut recv_buf).is_err(),
        "moved peer must not receive stale fanout from old room"
    );
    moved_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .expect("restore timeout");

    let stats_after_move = relay.stats();
    assert_eq!(
        stats_after_move.tx_packets_per_worker[relay.worker_for_room(room_a)],
        3
    );
    assert_eq!(
        stats_after_move.tx_packets_per_worker[relay.worker_for_room(room_b)],
        1
    );

    relay
        .register_peer(room_c, moved_conn_id, moved_addr, keys.clone())
        .expect("re-register same worker with same keys");
    relay
        .fanout_room(room_c, V2PacketKind::Bundle, b"room-c-same-key".to_vec())
        .expect("fanout room_c");
    let (n, _) = moved_sock.recv_from(&mut recv_buf).expect("moved recv room_c");
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut moved_win,
        &mut plain,
    )
    .expect("open moved room_c");
    assert_eq!(hdr.pn, 3);
    assert_eq!(plain, b"room-c-same-key");

    let new_salt = [0xAAu8; 16];
    let new_keys = SessionKeys::from_psk(&psk, &new_salt, moved_conn_id);
    assert_ne!(new_keys, keys);
    relay
        .register_peer(room_c, moved_conn_id, moved_addr, new_keys.clone())
        .expect("re-register with new keys");
    relay
        .fanout_room(room_c, V2PacketKind::Bundle, b"room-c-rekeyed".to_vec())
        .expect("fanout room_c rekeyed");
    let (n, _) = moved_sock
        .recv_from(&mut recv_buf)
        .expect("moved recv rekeyed");
    let mut new_win = PacketNumberWindow::new();
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &new_keys.s2c,
        &mut new_win,
        &mut plain,
    )
    .expect("open moved rekeyed");
    assert_eq!(hdr.pn, 1);
    assert_eq!(plain, b"room-c-rekeyed");

    relay.stop();
}

#[test]
fn gateway_websocket_subprotocol_negotiates_v2_and_v1() {
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let make_req = |proto_header: Option<&str>| -> String {
        let proto = proto_header
            .map(|v| format!("Sec-WebSocket-Protocol: {v}\r\n"))
            .unwrap_or_default();
        format!(
            "GET /relay?ticket=t-42 HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n{proto}Sec-WebSocket-Version: 13\r\n\r\n"
        )
    };

    let req_v2 = make_req(Some(WEBSOCKET_SUBPROTOCOL_V2));
    let (parsed_v2, _) = parse_upgrade_request(req_v2.as_bytes(), 4096)
        .expect("parse v2")
        .expect("complete v2");
    assert!(parsed_v2.wants_subprotocol);
    assert_eq!(
        parsed_v2.negotiated_subprotocol,
        Some(WEBSOCKET_SUBPROTOCOL_V2)
    );
    let resp_v2 = upgrade_response(&parsed_v2);
    assert!(resp_v2.contains(&format!(
        "Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL_V2}\r\n"
    )));

    let req_both = make_req(Some("strata.wire.v1, strata.wire.v2"));
    let (parsed_both, _) = parse_upgrade_request(req_both.as_bytes(), 4096)
        .expect("parse both")
        .expect("complete both");
    assert!(parsed_both.wants_subprotocol);
    assert_eq!(
        parsed_both.negotiated_subprotocol,
        Some(WEBSOCKET_SUBPROTOCOL_V2)
    );
    let resp_both = upgrade_response(&parsed_both);
    assert!(resp_both.contains(&format!(
        "Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL_V2}\r\n"
    )));

    let req_v1 = make_req(Some(WEBSOCKET_SUBPROTOCOL));
    let (parsed_v1, _) = parse_upgrade_request(req_v1.as_bytes(), 4096)
        .expect("parse v1")
        .expect("complete v1");
    assert!(parsed_v1.wants_subprotocol);
    assert_eq!(
        parsed_v1.negotiated_subprotocol,
        Some(WEBSOCKET_SUBPROTOCOL)
    );
    let resp_v1 = upgrade_response(&parsed_v1);
    assert!(resp_v1.contains(&format!(
        "Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL}\r\n"
    )));

    let req_none = make_req(None);
    let (parsed_none, _) = parse_upgrade_request(req_none.as_bytes(), 4096)
        .expect("parse none")
        .expect("complete none");
    assert!(!parsed_none.wants_subprotocol);
    assert_eq!(parsed_none.negotiated_subprotocol, None);
    let resp_none = upgrade_response(&parsed_none);
    assert!(!resp_none.contains("Sec-WebSocket-Protocol:"));
}
