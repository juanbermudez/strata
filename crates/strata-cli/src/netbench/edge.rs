use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use strata_net::wire::{
    peek_header, split_datagrams, CompactInput8B, PacketKind, RedundantInputDatagram, RoomEpoch,
    RoomId, SeatId, Tick, MAX_DATAGRAM_LEN,
};
use strata_net::wire_v2::{
    open_v2_datagram, peek_v2_conn_id, seal_v2_datagram, DownlinkRepairHeader, NonceDirection,
    PacketNumberWindow, PublicationHistory128, RepairDataPayload, RepairOutcome, RepairReqPayload,
    SessionKeys, V2PacketKind, WireV2Error, REPAIR_DATA_MAX_BODY_LEN,
};
use strata_server::edge::{EdgeSeatObserver, EdgeSimulcastSplitter, SealedInputBatch};
use strata_server::relay::{InputRelay, RelayLimits};
use strata_server::{ServerConfig, ShardDrainState};

use crate::{
    configure_udp_buffers, decode_oracle_packet, derive_edge_key, derive_run_salt,
    encode_control_pong, load_psk, parse_next_arg, parse_socket_addr, parse_u32, parse_u64,
    parse_u8, parse_usize, NetbenchReport, OraclePayload, StatsMs, CLIENT_CONN_ID_BASE,
    FORGED_BATCH_ACK_MAGIC, FORGED_BATCH_REQ_MAGIC, HOST_BATCH_MAGIC, HOST_EDGE_CONN_ID,
    INPUT_MAGIC, ORACLE_MAGIC,
};

const RELAY_ROOMS: usize = 250;
const RELAY_SEATS_PER_ROOM: usize = 20;
const RELAY_SUBSLICES: usize = 25;
const RELAY_TX_WORKERS: usize = 4;
const RELAY_REPAIR_FLUSH_PER_SLICE_PER_WORKER: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeMode {
    Simulcast,
    Relay,
}

#[derive(Clone, Debug)]
struct EdgeArgs {
    client_bind: SocketAddr,
    host_bind: SocketAddr,
    max_seats: usize,
    mode: EdgeMode,
    wire_version: u8,
    no_repair: bool,
    psk_file: Option<String>,
    duration_s: u64,
    warmup_s: u64,
    so_rcvbuf: usize,
    so_sndbuf: usize,
    side: String,
    scenario: String,
    run_index: u32,
    report: Option<String>,
}

fn parse_args(args: &[String]) -> Result<EdgeArgs, String> {
    let mut client_bind: SocketAddr = "127.0.0.1:27015"
        .parse()
        .map_err(|e| format!("default client-bind: {e}"))?;
    let mut host_bind: SocketAddr = "127.0.0.1:27017"
        .parse()
        .map_err(|e| format!("default host-bind: {e}"))?;
    let mut max_seats = 5120usize;
    let mut mode = EdgeMode::Simulcast;
    let mut wire_version = 2u8;
    let mut no_repair = false;
    let mut psk_file: Option<String> = None;
    let mut duration_s = 120u64;
    let mut warmup_s = 10u64;
    let mut so_rcvbuf = 4 * 1024 * 1024usize;
    let mut so_sndbuf = 4 * 1024 * 1024usize;
    let mut side_opt: Option<String> = None;
    let mut scenario_opt: Option<String> = None;
    let mut run_index = 1u32;
    let mut report: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--client-bind" => {
                let v = parse_next_arg(args, &mut idx, "--client-bind")?;
                client_bind = parse_socket_addr(v, "--client-bind")?;
            }
            "--host-bind" => {
                let v = parse_next_arg(args, &mut idx, "--host-bind")?;
                host_bind = parse_socket_addr(v, "--host-bind")?;
            }
            "--max-seats" => {
                let v = parse_next_arg(args, &mut idx, "--max-seats")?;
                max_seats = parse_usize(v, "--max-seats")?;
            }
            "--mode" => {
                let v = parse_next_arg(args, &mut idx, "--mode")?;
                mode = match v {
                    "simulcast" => EdgeMode::Simulcast,
                    "relay" => EdgeMode::Relay,
                    other => return Err(format!("invalid --mode '{other}'")),
                };
            }
            "--wire-version" => {
                let v = parse_next_arg(args, &mut idx, "--wire-version")?;
                wire_version = parse_u8(v, "--wire-version")?;
            }
            "--no-repair" => {
                no_repair = true;
            }
            "--psk-file" => {
                psk_file = Some(parse_next_arg(args, &mut idx, "--psk-file")?.to_string());
            }
            "--duration-s" => {
                let v = parse_next_arg(args, &mut idx, "--duration-s")?;
                duration_s = parse_u64(v, "--duration-s")?;
            }
            "--warmup-s" => {
                let v = parse_next_arg(args, &mut idx, "--warmup-s")?;
                warmup_s = parse_u64(v, "--warmup-s")?;
            }
            "--so-rcvbuf" => {
                let v = parse_next_arg(args, &mut idx, "--so-rcvbuf")?;
                so_rcvbuf = parse_usize(v, "--so-rcvbuf")?;
            }
            "--so-sndbuf" => {
                let v = parse_next_arg(args, &mut idx, "--so-sndbuf")?;
                so_sndbuf = parse_usize(v, "--so-sndbuf")?;
            }
            "--side" => {
                side_opt = Some(parse_next_arg(args, &mut idx, "--side")?.to_string());
            }
            "--scenario" => {
                scenario_opt = Some(parse_next_arg(args, &mut idx, "--scenario")?.to_string());
            }
            "--run-index" => {
                let v = parse_next_arg(args, &mut idx, "--run-index")?;
                run_index = parse_u32(v, "--run-index")?;
            }
            "--report" => {
                report = Some(parse_next_arg(args, &mut idx, "--report")?.to_string());
            }
            other => return Err(format!("unknown edge flag '{other}'")),
        }
        idx += 1;
    }

    if wire_version != 1 && wire_version != 2 {
        return Err("--wire-version must be 1 or 2".to_string());
    }
    let scenario = scenario_opt.unwrap_or_else(|| match mode {
        EdgeMode::Simulcast => String::from("a128-edge"),
        EdgeMode::Relay => String::from("a5000-relay"),
    });
    let side = side_opt.unwrap_or_else(|| {
        if wire_version == 1 || no_repair {
            String::from("A")
        } else {
            String::from("B")
        }
    });

    Ok(EdgeArgs {
        client_bind,
        host_bind,
        max_seats,
        mode,
        wire_version,
        no_repair,
        psk_file,
        duration_s,
        warmup_s,
        so_rcvbuf,
        so_sndbuf,
        side,
        scenario,
        run_index,
        report,
    })
}

fn parse_client_input(payload: &[u8]) -> Option<(u64, CompactInput8B)> {
    if payload.len() < 16 || payload[0..4] != INPUT_MAGIC {
        return None;
    }
    let send_us = u64::from_le_bytes([
        payload[8],
        payload[9],
        payload[10],
        payload[11],
        payload[12],
        payload[13],
        payload[14],
        payload[15],
    ]);
    let raw = &payload[16..];
    if let Ok(redundant) = RedundantInputDatagram::decode(raw) {
        return Some((send_us, redundant.samples[0]));
    }
    if raw.len() >= 8 {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(&raw[..8]);
        return Some((send_us, CompactInput8B::from_bytes(arr)));
    }
    None
}

struct SimulcastClientPeer {
    addr: SocketAddr,
    keys: SessionKeys,
    rx_window: PacketNumberWindow,
    observer: EdgeSeatObserver,
    last_send_us: Option<(u64, Instant)>,
    latest_input: Option<CompactInput8B>,
    pending_repairs: Vec<Vec<u8>>,
    control_pn: u64,
}

struct RepairTarget<'a> {
    conn_id: u32,
    tx_key: &'a [u8; 32],
    next_pn: &'a mut u64,
    pending_repairs: &'a mut Vec<Vec<u8>>,
}

fn queue_repairs_from_outcome(
    history: &PublicationHistory128,
    tick: u32,
    held_parts_mask: u64,
    outcome: RepairOutcome,
    target: RepairTarget<'_>,
) -> u64 {
    let RepairOutcome::Parts(parts) = outcome else {
        return 0;
    };
    let Some(total_parts) = history.part_count(tick) else {
        return 0;
    };
    let missing_mask = DownlinkRepairHeader::missing_parts_mask(total_parts, held_parts_mask);
    let mut part_iter = parts.into_iter();
    let mut encoded = Vec::new();
    let mut queued = 0u64;
    for part_idx in 0..total_parts {
        if ((missing_mask >> part_idx) & 1) == 0 {
            continue;
        }
        let Some(data) = part_iter.next() else {
            break;
        };
        if data.len() > REPAIR_DATA_MAX_BODY_LEN || target.pending_repairs.len() >= 64 {
            break;
        }
        let msg = RepairDataPayload {
            tick,
            part_idx,
            total_parts,
            data,
        };
        if msg.encode(&mut encoded).is_ok() {
            let mut dgram = Vec::new();
            if seal_v2_datagram(
                V2PacketKind::RepairData,
                target.conn_id,
                *target.next_pn,
                NonceDirection::HostToEdge,
                target.tx_key,
                &encoded,
                &mut dgram,
            )
            .is_ok()
                && dgram.len() <= MAX_DATAGRAM_LEN
            {
                *target.next_pn = target.next_pn.saturating_add(1);
                target.pending_repairs.push(dgram);
                queued += 1;
            }
        }
    }
    queued
}

struct FanoutAccounting<'a> {
    in_measure: bool,
    encode_s: &'a mut f64,
    send_s: &'a mut f64,
    client_tx_bytes: &'a mut u64,
    client_tx_dgrams: &'a mut u64,
    send_errors: &'a mut u64,
    max_datagram_bytes: &'a mut usize,
}

fn fanout_all_peers(
    splitter: &EdgeSimulcastSplitter,
    client_sock: &UdpSocket,
    peers: &mut BTreeMap<u32, SimulcastClientPeer>,
    acct: &mut FanoutAccounting<'_>,
) {
    let limit = if splitter.max_seats > 0 {
        splitter.max_seats
    } else {
        peers.len()
    };
    for peer in peers.values_mut().take(limit) {
        let t_enc = Instant::now();
        let fanout_res = splitter.fanout_datagrams_for_seat(&mut peer.observer);
        if acct.in_measure {
            *acct.encode_s += t_enc.elapsed().as_secs_f64();
        }
        if let Ok(datagrams) = fanout_res {
            for fanout in datagrams {
                if fanout.datagram.len() > *acct.max_datagram_bytes {
                    *acct.max_datagram_bytes = fanout.datagram.len();
                }
                let t_snd = Instant::now();
                match client_sock.send_to(&fanout.datagram, peer.addr) {
                    Ok(sent_n) => {
                        if acct.in_measure {
                            *acct.client_tx_bytes += sent_n as u64;
                            *acct.client_tx_dgrams += 1;
                        }
                    }
                    Err(_) => {
                        *acct.send_errors += 1;
                    }
                }
                if acct.in_measure {
                    *acct.send_s += t_snd.elapsed().as_secs_f64();
                }
            }
        }
    }
}

fn run_simulcast(cfg: &EdgeArgs, psk: &[u8; 32]) -> Result<NetbenchReport, String> {
    let salt = derive_run_salt(psk);
    let edge_key = derive_edge_key(psk);
    let host_link_keys = SessionKeys::from_psk(psk, &salt, HOST_EDGE_CONN_ID);

    let client_sock = UdpSocket::bind(cfg.client_bind)
        .map_err(|e| format!("failed to bind edge client socket {}: {e}", cfg.client_bind))?;
    client_sock
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking client socket: {e}"))?;
    let (act_rcv, act_snd) = configure_udp_buffers(&client_sock, cfg.so_rcvbuf, cfg.so_sndbuf);

    let host_sock = UdpSocket::bind(cfg.host_bind)
        .map_err(|e| format!("failed to bind edge host socket {}: {e}", cfg.host_bind))?;
    host_sock
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking host socket: {e}"))?;
    let _ = configure_udp_buffers(&host_sock, cfg.so_rcvbuf, cfg.so_sndbuf);

    let mut splitter = EdgeSimulcastSplitter::new(cfg.max_seats);
    let mut history = PublicationHistory128::new();
    let mut peer_last_repair_sent: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut peers: BTreeMap<u32, SimulcastClientPeer> = BTreeMap::new();
    let mut host_addr: Option<SocketAddr> = None;
    let mut host_rx_window = PacketNumberWindow::new();
    let mut host_tx_pn = 1u64;
    let mut latest_keyframe: Option<Vec<u8>> = None;
    let mut latest_oracle: Option<OraclePayload> = None;
    let mut oracle_seq = 0u64;
    let mut last_sent_oracle_seq = 0u64;
    let mut last_fanned_tick = 0u32;
    let mut slices_tick = 0u32;
    let mut slices_first_seen_net_tick: u32 = 0;

    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 64];
    let mut plain_buf = Vec::new();
    let mut current_tick_slices: Vec<Vec<u8>> = Vec::new();

    let tick_dt = Duration::from_secs_f64(1.0 / 30.0);
    let run_start = Instant::now();
    let warmup_dur = Duration::from_secs(cfg.warmup_s);
    let total_dur = Duration::from_secs(cfg.duration_s);
    let mut next_tick_at = run_start;
    let mut net_tick = 0u32;

    let mut tick_samples_ms: Vec<f64> = Vec::new();
    let mut busy_s = 0.0f64;
    let mut decode_s = 0.0f64;
    let mut encode_s = 0.0f64;
    let mut seal_s = 0.0f64;
    let mut send_s = 0.0f64;
    let mut client_tx_bytes = 0u64;
    let mut client_rx_bytes = 0u64;
    let mut client_tx_dgrams = 0u64;
    let mut client_rx_dgrams = 0u64;
    let mut edge_to_host_bytes = 0u64;
    let mut host_to_edge_bytes = 0u64;
    let mut send_errors = 0u64;
    let mut recv_errors = 0u64;
    let mut tamper_rejected = 0u64;
    let mut forged_batches_rejected = 0u64;
    let mut repairs_served = 0u64;
    let mut max_datagram_bytes = 0usize;
    let mut ticks_published_post = 0u64;

    while run_start.elapsed() < total_dur {
        let now = Instant::now();
        if now < next_tick_at {
            let sleep_for = next_tick_at.saturating_duration_since(now);
            if sleep_for > Duration::from_micros(400) {
                std::thread::sleep((sleep_for - Duration::from_micros(200)).min(Duration::from_micros(500)));
            }
            continue;
        }
        next_tick_at += tick_dt;
        if next_tick_at + tick_dt * 4 < Instant::now() {
            next_tick_at = Instant::now() + tick_dt;
        }

        let in_measure = run_start.elapsed() >= warmup_dur;
        let t_tick = Instant::now();
        net_tick = net_tick.saturating_add(1);

        let t_ingest = Instant::now();
        for _ in 0..512 {
            match host_sock.recv_from(&mut recv_buf) {
                Ok((n, from)) => {
                    match open_v2_datagram(
                        &recv_buf[..n],
                        NonceDirection::HostToEdge,
                        &host_link_keys.h2e,
                        &mut host_rx_window,
                        &mut plain_buf,
                    ) {
                        Ok(hdr) => {
                            host_addr = Some(from);
                            let is_oracle = hdr.kind == V2PacketKind::Control
                                && plain_buf.len() >= 4
                                && plain_buf[0..4] == ORACLE_MAGIC;
                            if in_measure && !is_oracle {
                                host_to_edge_bytes += n as u64;
                            }
                            match hdr.kind {
                                V2PacketKind::Layer => {
                                    if plain_buf.len() >= 6 {
                                        let incoming_tick = u32::from_le_bytes([
                                            plain_buf[2],
                                            plain_buf[3],
                                            plain_buf[4],
                                            plain_buf[5],
                                        ]);
                                        let prev_tick = splitter.current_tick();
                                        if prev_tick != 0
                                            && incoming_tick != prev_tick
                                            && prev_tick != last_fanned_tick
                                        {
                                            if !current_tick_slices.is_empty() && !cfg.no_repair {
                                                history.record_tick(
                                                    prev_tick,
                                                    current_tick_slices.clone(),
                                                );
                                            }
                                            let mut acct = FanoutAccounting {
                                                in_measure,
                                                encode_s: &mut encode_s,
                                                send_s: &mut send_s,
                                                client_tx_bytes: &mut client_tx_bytes,
                                                client_tx_dgrams: &mut client_tx_dgrams,
                                                send_errors: &mut send_errors,
                                                max_datagram_bytes: &mut max_datagram_bytes,
                                            };
                                            fanout_all_peers(
                                                &splitter,
                                                &client_sock,
                                                &mut peers,
                                                &mut acct,
                                            );
                                            last_fanned_tick = prev_tick;
                                            if in_measure {
                                                ticks_published_post += 1;
                                            }
                                        }
                                    }
                                    if splitter.ingest_layer_slice(&plain_buf).is_ok() {
                                        let cur_t = splitter.current_tick();
                                        if cur_t != slices_tick {
                                            current_tick_slices.clear();
                                            slices_tick = cur_t;
                                            slices_first_seen_net_tick = net_tick;
                                        }
                                        current_tick_slices.push(plain_buf.clone());
                                    }
                                }
                                V2PacketKind::Keyframe => {
                                    latest_keyframe = Some(plain_buf.clone());
                                }
                                V2PacketKind::Control => {
                                    if is_oracle {
                                        if let Some(parsed) = decode_oracle_packet(&plain_buf) {
                                            latest_oracle = Some(parsed);
                                            oracle_seq = oracle_seq.saturating_add(1);
                                        }
                                    } else if plain_buf.len() >= 9
                                        && plain_buf[0..4] == FORGED_BATCH_ACK_MAGIC
                                    {
                                        let origin_conn = u32::from_le_bytes([
                                            plain_buf[4],
                                            plain_buf[5],
                                            plain_buf[6],
                                            plain_buf[7],
                                        ]);
                                        let rejected_flag = plain_buf[8];
                                        if rejected_flag != 0 {
                                            forged_batches_rejected += 1;
                                        }
                                        if let Some(peer) = peers.get_mut(&origin_conn) {
                                            let mut fwd = Vec::with_capacity(5);
                                            fwd.extend_from_slice(&FORGED_BATCH_ACK_MAGIC);
                                            fwd.push(rejected_flag);
                                            let mut out_d = Vec::new();
                                            let pn = peer.control_pn;
                                            if seal_v2_datagram(
                                                V2PacketKind::Control,
                                                origin_conn,
                                                pn,
                                                NonceDirection::HostToEdge,
                                                &peer.keys.h2e,
                                                &fwd,
                                                &mut out_d,
                                            )
                                            .is_ok()
                                            {
                                                peer.control_pn = peer.control_pn.saturating_add(1);
                                                let _ = client_sock.send_to(&out_d, peer.addr);
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        Err(WireV2Error::AuthFailed) => {
                            tamper_rejected += 1;
                        }
                        Err(_) => {}
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    recv_errors += 1;
                    break;
                }
            }
        }

        for _ in 0..4096 {
            match client_sock.recv_from(&mut recv_buf) {
                Ok((n, from)) => {
                    if in_measure {
                        client_rx_bytes += n as u64;
                        client_rx_dgrams += 1;
                    }
                    let Ok((_, conn_id)) = peek_v2_conn_id(&recv_buf[..n]) else {
                        continue;
                    };
                    let hdr = if let Some(peer) = peers.get_mut(&conn_id) {
                        let rx_key = peer.keys.c2s;
                        match open_v2_datagram(
                            &recv_buf[..n],
                            NonceDirection::ClientToServer,
                            &rx_key,
                            &mut peer.rx_window,
                            &mut plain_buf,
                        ) {
                            Ok(h) => {
                                peer.addr = from;
                                h
                            }
                            Err(WireV2Error::AuthFailed) => {
                                tamper_rejected += 1;
                                continue;
                            }
                            Err(_) => continue,
                        }
                    } else if peers.len() < cfg.max_seats {
                        let keys = SessionKeys::from_psk(psk, &salt, conn_id);
                        let mut rx_window = PacketNumberWindow::new();
                        match open_v2_datagram(
                            &recv_buf[..n],
                            NonceDirection::ClientToServer,
                            &keys.c2s,
                            &mut rx_window,
                            &mut plain_buf,
                        ) {
                            Ok(h) => {
                                let seat_id = (conn_id.saturating_sub(CLIENT_CONN_ID_BASE) as usize
                                    % cfg.max_seats.max(1))
                                    as u16;
                                let angle = (seat_id as f32) * 0.618_033_9 * std::f32::consts::TAU;
                                let radius = 40.0 + (seat_id % 3) as f32 * 140.0;
                                let obs_pos = [radius * angle.cos(), 1.0, radius * angle.sin()];
                                let observer = EdgeSeatObserver::new(
                                    seat_id,
                                    conn_id,
                                    obs_pos,
                                    1u32 << (seat_id % 32),
                                    keys.s2c,
                                    1,
                                );
                                peers.insert(
                                    conn_id,
                                    SimulcastClientPeer {
                                        addr: from,
                                        keys,
                                        rx_window,
                                        observer,
                                        last_send_us: None,
                                        latest_input: None,
                                        pending_repairs: Vec::new(),
                                        control_pn: 1,
                                    },
                                );
                                h
                            }
                            Err(WireV2Error::AuthFailed) => {
                                tamper_rejected += 1;
                                continue;
                            }
                            Err(_) => continue,
                        }
                    } else {
                        continue;
                    };

                    let Some(peer) = peers.get_mut(&conn_id) else {
                        continue;
                    };
                    match hdr.kind {
                        V2PacketKind::Input => {
                            if let Some((send_us, sample)) = parse_client_input(&plain_buf) {
                                peer.last_send_us = Some((send_us, Instant::now()));
                                peer.latest_input = Some(sample);
                            }
                        }
                        V2PacketKind::Ack => {
                            if !cfg.no_repair {
                                if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&plain_buf) {
                                    if let Some((rtick, outcome)) =
                                        history.request_from_header(&ack_hdr)
                                    {
                                        let recent = peer_last_repair_sent
                                            .get(&(conn_id, rtick))
                                            .is_some_and(|&s| net_tick.saturating_sub(s) < 4);
                                        if !recent {
                                            let tx_k = peer.keys.h2e;
                                            let queued = queue_repairs_from_outcome(
                                                &history,
                                                rtick,
                                                ack_hdr.parts_mask,
                                                outcome,
                                                RepairTarget {
                                                    conn_id,
                                                    tx_key: &tx_k,
                                                    next_pn: &mut peer.control_pn,
                                                    pending_repairs: &mut peer.pending_repairs,
                                                },
                                            );
                                            if queued > 0 {
                                                peer_last_repair_sent
                                                    .insert((conn_id, rtick), net_tick);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        V2PacketKind::RepairReq => {
                            if !cfg.no_repair {
                                if let Ok(req) = RepairReqPayload::decode(&plain_buf) {
                                    let tx_k = peer.keys.h2e;
                                    for entry in req.entries.into_iter().take(8) {
                                        let recent = peer_last_repair_sent
                                            .get(&(conn_id, entry.tick))
                                            .is_some_and(|&s| net_tick.saturating_sub(s) < 4);
                                        if recent {
                                            continue;
                                        }
                                        let outcome = history.request_from_received(
                                            entry.tick,
                                            entry.held_parts_mask,
                                        );
                                        let queued = queue_repairs_from_outcome(
                                            &history,
                                            entry.tick,
                                            entry.held_parts_mask,
                                            outcome,
                                            RepairTarget {
                                                conn_id,
                                                tx_key: &tx_k,
                                                next_pn: &mut peer.control_pn,
                                                pending_repairs: &mut peer.pending_repairs,
                                            },
                                        );
                                        if queued > 0 {
                                            peer_last_repair_sent
                                                .insert((conn_id, entry.tick), net_tick);
                                        }
                                    }
                                }
                            }
                        }
                        V2PacketKind::Control => {
                            if plain_buf.len() >= 4 && plain_buf[0..4] == FORGED_BATCH_REQ_MAGIC {
                                if let Some(h_addr) = host_addr {
                                    let mut fwd = Vec::with_capacity(4 + plain_buf.len());
                                    fwd.extend_from_slice(&FORGED_BATCH_REQ_MAGIC);
                                    fwd.extend_from_slice(&conn_id.to_le_bytes());
                                    fwd.extend_from_slice(&plain_buf[4..]);
                                    let mut sealed = Vec::new();
                                    if seal_v2_datagram(
                                        V2PacketKind::Control,
                                        HOST_EDGE_CONN_ID,
                                        host_tx_pn,
                                        NonceDirection::EdgeToHost,
                                        &host_link_keys.e2h,
                                        &fwd,
                                        &mut sealed,
                                    )
                                    .is_ok()
                                    {
                                        host_tx_pn = host_tx_pn.saturating_add(1);
                                        let _ = host_sock.send_to(&sealed, h_addr);
                                    }
                                } else {
                                    let accepted = SealedInputBatch::decode(&plain_buf[4..])
                                        .and_then(|b| b.verify_and_open(&edge_key).map(|_| ()))
                                        .is_ok();
                                    if !accepted {
                                        forged_batches_rejected += 1;
                                    }
                                    let mut ack_msg = Vec::with_capacity(5);
                                    ack_msg.extend_from_slice(&FORGED_BATCH_ACK_MAGIC);
                                    ack_msg.push(u8::from(!accepted));
                                    let mut out_d = Vec::new();
                                    let pn = peer.control_pn;
                                    if seal_v2_datagram(
                                        V2PacketKind::Control,
                                        conn_id,
                                        pn,
                                        NonceDirection::HostToEdge,
                                        &peer.keys.h2e,
                                        &ack_msg,
                                        &mut out_d,
                                    )
                                    .is_ok()
                                    {
                                        peer.control_pn = peer.control_pn.saturating_add(1);
                                        let _ = client_sock.send_to(&out_d, peer.addr);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    recv_errors += 1;
                    break;
                }
            }
        }
        if in_measure {
            decode_s += t_ingest.elapsed().as_secs_f64();
        }

        if let Some(h_addr) = host_addr {
            let mut batch_inputs: Vec<(u16, CompactInput8B)> = Vec::new();
            for peer in peers.values_mut() {
                if let Some(sample) = peer.latest_input.take() {
                    batch_inputs.push((peer.observer.seat_id, sample));
                }
            }
            for chunk in batch_inputs.chunks(110) {
                let t_seal = Instant::now();
                let mut sealed_dgram: Option<Vec<u8>> = None;
                if let Ok(sealed_batch) = SealedInputBatch::seal(net_tick, chunk, &edge_key) {
                    let mut encoded = Vec::new();
                    if sealed_batch.encode(&mut encoded).is_ok() {
                        let mut payload = Vec::with_capacity(4 + encoded.len());
                        payload.extend_from_slice(&HOST_BATCH_MAGIC);
                        payload.extend_from_slice(&encoded);
                        let mut dgram = Vec::new();
                        if seal_v2_datagram(
                            V2PacketKind::Input,
                            HOST_EDGE_CONN_ID,
                            host_tx_pn,
                            NonceDirection::EdgeToHost,
                            &host_link_keys.e2h,
                            &payload,
                            &mut dgram,
                        )
                        .is_ok()
                        {
                            host_tx_pn = host_tx_pn.saturating_add(1);
                            sealed_dgram = Some(dgram);
                        }
                    }
                }
                if in_measure {
                    seal_s += t_seal.elapsed().as_secs_f64();
                }
                if let Some(dgram) = sealed_dgram {
                    let t_snd = Instant::now();
                    match host_sock.send_to(&dgram, h_addr) {
                        Ok(n) => {
                            if in_measure {
                                edge_to_host_bytes += n as u64;
                            }
                        }
                        Err(_) => {
                            send_errors += 1;
                        }
                    }
                    if in_measure {
                        send_s += t_snd.elapsed().as_secs_f64();
                    }
                }
            }
        }

        if net_tick % 64 == 0 {
            let keep_since = net_tick.saturating_sub(128);
            peer_last_repair_sent.retain(|&(_, rt), _| rt >= keep_since);
        }

        let current_host_tick = splitter.current_tick();
        let should_fanout = current_host_tick != 0
            && current_host_tick != last_fanned_tick
            && net_tick > slices_first_seen_net_tick;
        if should_fanout {
            if !current_tick_slices.is_empty() && !cfg.no_repair {
                history.record_tick(current_host_tick, current_tick_slices.clone());
            }
            let mut acct = FanoutAccounting {
                in_measure,
                encode_s: &mut encode_s,
                send_s: &mut send_s,
                client_tx_bytes: &mut client_tx_bytes,
                client_tx_dgrams: &mut client_tx_dgrams,
                send_errors: &mut send_errors,
                max_datagram_bytes: &mut max_datagram_bytes,
            };
            fanout_all_peers(&splitter, &client_sock, &mut peers, &mut acct);
            last_fanned_tick = current_host_tick;
        }

        let send_kf = latest_keyframe.take();
        let send_pong = oracle_seq != last_sent_oracle_seq || net_tick % 15 == 0;
        if oracle_seq != last_sent_oracle_seq {
            last_sent_oracle_seq = oracle_seq;
        }

        for peer in peers.values_mut() {
            for rep in peer.pending_repairs.drain(..) {
                let t_snd = Instant::now();
                match client_sock.send_to(&rep, peer.addr) {
                    Ok(n) => {
                        repairs_served += 1;
                        if in_measure {
                            client_tx_bytes += n as u64;
                            client_tx_dgrams += 1;
                        }
                    }
                    Err(_) => {
                        send_errors += 1;
                    }
                }
                if in_measure {
                    send_s += t_snd.elapsed().as_secs_f64();
                }
            }
            if send_pong {
                let t_seal = Instant::now();
                let echo_us = peer
                    .last_send_us
                    .take()
                    .map_or(0, |(ts, rx_at)| ts.saturating_add(rx_at.elapsed().as_micros() as u64));
                let pong = encode_control_pong(
                    echo_us,
                    peer.observer.observer_pos,
                    latest_oracle.as_ref(),
                );
                let mut out_d = Vec::new();
                let pn = peer.control_pn;
                let sealed_ok = seal_v2_datagram(
                    V2PacketKind::Control,
                    peer.observer.conn_id,
                    pn,
                    NonceDirection::HostToEdge,
                    &peer.keys.h2e,
                    &pong,
                    &mut out_d,
                )
                .is_ok();
                if in_measure {
                    seal_s += t_seal.elapsed().as_secs_f64();
                }
                if sealed_ok {
                    peer.control_pn = peer.control_pn.saturating_add(1);
                    let t_snd = Instant::now();
                    let _ = client_sock.send_to(&out_d, peer.addr);
                    if in_measure {
                        send_s += t_snd.elapsed().as_secs_f64();
                    }
                }
            }
            if let Some(ref kf) = send_kf {
                let t_seal = Instant::now();
                let mut out_d = Vec::new();
                let pn = peer.control_pn;
                let sealed_ok = seal_v2_datagram(
                    V2PacketKind::Keyframe,
                    peer.observer.conn_id,
                    pn,
                    NonceDirection::HostToEdge,
                    &peer.keys.h2e,
                    kf,
                    &mut out_d,
                )
                .is_ok();
                if in_measure {
                    seal_s += t_seal.elapsed().as_secs_f64();
                }
                if sealed_ok {
                    peer.control_pn = peer.control_pn.saturating_add(1);
                    let t_snd = Instant::now();
                    let _ = client_sock.send_to(&out_d, peer.addr);
                    if in_measure {
                        send_s += t_snd.elapsed().as_secs_f64();
                    }
                }
            }
        }

        let elapsed_s = t_tick.elapsed().as_secs_f64();
        if in_measure {
            if should_fanout {
                ticks_published_post += 1;
            }
            tick_samples_ms.push(elapsed_s * 1000.0);
            busy_s += elapsed_s;
        }
    }

    let final_host_tick = splitter.current_tick();
    if final_host_tick != 0 && final_host_tick != last_fanned_tick {
        if !current_tick_slices.is_empty() && !cfg.no_repair {
            history.record_tick(final_host_tick, current_tick_slices.clone());
        }
        let mut acct = FanoutAccounting {
            in_measure: false,
            encode_s: &mut encode_s,
            send_s: &mut send_s,
            client_tx_bytes: &mut client_tx_bytes,
            client_tx_dgrams: &mut client_tx_dgrams,
            send_errors: &mut send_errors,
            max_datagram_bytes: &mut max_datagram_bytes,
        };
        fanout_all_peers(&splitter, &client_sock, &mut peers, &mut acct);
    }

    if !cfg.no_repair {
        let drain_start = Instant::now();
        while drain_start.elapsed() < Duration::from_millis(300) {
            for _ in 0..512 {
                let Ok((n, _from)) = client_sock.recv_from(&mut recv_buf) else {
                    break;
                };
                let Ok((_, conn_id)) = peek_v2_conn_id(&recv_buf[..n]) else {
                    continue;
                };
                let Some(peer) = peers.get_mut(&conn_id) else {
                    continue;
                };
                let rx_key = peer.keys.c2s;
                if let Ok(hdr) = open_v2_datagram(
                    &recv_buf[..n],
                    NonceDirection::ClientToServer,
                    &rx_key,
                    &mut peer.rx_window,
                    &mut plain_buf,
                ) {
                    match hdr.kind {
                        V2PacketKind::Ack => {
                            if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&plain_buf) {
                                if let Some((rtick, outcome)) =
                                    history.request_from_header(&ack_hdr)
                                {
                                    let tx_k = peer.keys.h2e;
                                    let _ = queue_repairs_from_outcome(
                                        &history,
                                        rtick,
                                        ack_hdr.parts_mask,
                                        outcome,
                                        RepairTarget {
                                            conn_id,
                                            tx_key: &tx_k,
                                            next_pn: &mut peer.control_pn,
                                            pending_repairs: &mut peer.pending_repairs,
                                        },
                                    );
                                }
                            }
                        }
                        V2PacketKind::RepairReq => {
                            if let Ok(req) = RepairReqPayload::decode(&plain_buf) {
                                let tx_k = peer.keys.h2e;
                                for entry in req.entries.into_iter().take(8) {
                                    let outcome = history
                                        .request_from_received(entry.tick, entry.held_parts_mask);
                                    let _ = queue_repairs_from_outcome(
                                        &history,
                                        entry.tick,
                                        entry.held_parts_mask,
                                        outcome,
                                        RepairTarget {
                                            conn_id,
                                            tx_key: &tx_k,
                                            next_pn: &mut peer.control_pn,
                                            pending_repairs: &mut peer.pending_repairs,
                                        },
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            for peer in peers.values_mut() {
                for rep in peer.pending_repairs.drain(..) {
                    if client_sock.send_to(&rep, peer.addr).is_ok() {
                        repairs_served += 1;
                    }
                }
            }
            std::thread::sleep(Duration::from_micros(500));
        }
    }

    let measure_s = cfg.duration_s.saturating_sub(cfg.warmup_s).max(1) as f64;
    let cpu_busy_pct = (busy_s / measure_s) * 100.0;
    let edge_to_host_mbps = (edge_to_host_bytes as f64) * 8.0 / 1_000_000.0 / measure_s;
    let host_to_edge_mbps = (host_to_edge_bytes as f64) * 8.0 / 1_000_000.0 / measure_s;
    let tick_stats = StatsMs::from_samples(&tick_samples_ms);

    let simulcast_limiter = if encode_s >= decode_s && encode_s >= seal_s && encode_s >= send_s {
        "encoder"
    } else if decode_s >= seal_s && decode_s >= send_s {
        "decoder"
    } else if seal_s >= send_s {
        "seal"
    } else {
        "socket_send"
    };

    let mut report = NetbenchReport::new(
        "edge",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        cfg.duration_s,
        cfg.warmup_s,
    );
    report.question1_limiter.encoder_busy_mean_pct = (encode_s / measure_s) * 100.0;
    report.question1_limiter.encoder_busy_max_pct = (encode_s / measure_s) * 100.0;
    report.question1_limiter.io_busy_pct = ((decode_s + send_s) / measure_s) * 100.0;
    report.question1_limiter.cpu_thread_busy_pct = cpu_busy_pct;
    report.question1_limiter.limiter_tag = simulcast_limiter.to_string();

    report.question2_tuning.so_rcvbuf_requested = cfg.so_rcvbuf;
    report.question2_tuning.so_rcvbuf_actual = act_rcv;
    report.question2_tuning.so_sndbuf_requested = cfg.so_sndbuf;
    report.question2_tuning.so_sndbuf_actual = act_snd;
    report.question2_tuning.pacing_mode = "edge-simulcast-30hz".to_string();
    report.question2_tuning.worker_count = 1;
    report.question2_tuning.wire_version = cfg.wire_version;
    report.question2_tuning.repair_enabled = !cfg.no_repair;

    report.question3_limits.tx_bytes_per_s = (client_tx_bytes as f64) / measure_s;
    report.question3_limits.rx_bytes_per_s = (client_rx_bytes as f64) / measure_s;
    report.question3_limits.tx_datagrams_per_s = (client_tx_dgrams as f64) / measure_s;
    report.question3_limits.rx_datagrams_per_s = (client_rx_dgrams as f64) / measure_s;
    report.question3_limits.edge_to_host_mbps = edge_to_host_mbps;
    report.question3_limits.host_to_edge_mbps = host_to_edge_mbps;
    report.question3_limits.max_datagram_bytes = max_datagram_bytes;

    report.question4_errors.send_errors = send_errors;
    report.question4_errors.recv_errors = recv_errors;
    report.question4_errors.tamper_rejected = tamper_rejected;
    report.question4_errors.forged_batches_rejected = forged_batches_rejected;
    report.question4_errors.repairs_served = repairs_served;

    report.question6_assumptions.notes.push(format!(
        "edge simulcast peers={} baseline_bytes_per_seat={}",
        peers.len(),
        splitter.baseline_bytes_per_seat()
    ));
    report.question6_assumptions.notes.push(
        "out-of-band ORACLE_MAGIC verification packets (~170 B) are cached and forwarded in Control pongs and excluded from game simulcast bandwidth accounting".to_string(),
    );

    report.question7_happened.datagrams_sent = client_tx_dgrams;
    report.question7_happened.datagrams_received = client_rx_dgrams;
    report.question7_happened.ticks_published = ticks_published_post;
    report.question7_happened.encoded_bytes_consumed = client_tx_bytes;
    report.question7_happened.edge_baseline_bytes_per_seat = splitter.baseline_bytes_per_seat();

    report.timing.edge_tick_ms = tick_stats;
    Ok(report)
}

struct RelayCoordSeat {
    session_idx: u32,
    room_idx: usize,
    addr: Option<SocketAddr>,
    pending_repair_plaintexts: Vec<Vec<u8>>,
    last_repair_sent: Vec<(u32, u64)>,
    in_dirty_repairs: bool,
}

struct RelayTxSeatState {
    conn_id: u32,
    addr: Option<SocketAddr>,
    s2c: [u8; 32],
    h2e: [u8; 32],
    next_tx_pn: u64,
    aux_tx_pn: u64,
    last_send_us: Option<(u64, Instant)>,
}

struct RelayTxWorkerState {
    socket: UdpSocket,
    wire_version: u8,
    seats: Vec<RelayTxSeatState>,
    seal_buf: Vec<u8>,
}

impl RelayTxWorkerState {
    fn seat_index(&self, global_slot: usize) -> Option<usize> {
        let global_room = global_slot / RELAY_SEATS_PER_ROOM;
        let seat_in_room = global_slot % RELAY_SEATS_PER_ROOM;
        let local_room = global_room / RELAY_TX_WORKERS;
        let idx = local_room * RELAY_SEATS_PER_ROOM + seat_in_room;
        (idx < self.seats.len()).then_some(idx)
    }
}

struct RelayTxRoomWork {
    room_idx: usize,
    emit_control: bool,
    parts: Vec<Vec<u8>>,
}

struct RelayTxJob {
    in_measure: bool,
    count_repairs_only: bool,
    rooms: Vec<RelayTxRoomWork>,
    addr_updates: Vec<(usize, SocketAddr)>,
    send_us_updates: Vec<(usize, u64, Instant)>,
    repair_plaintexts: Vec<(usize, Vec<u8>)>,
}

#[derive(Default)]
struct RelayTxDone {
    tx_bytes: u64,
    tx_dgrams: u64,
    send_errors: u64,
    repairs_served: u64,
    max_datagram_bytes: usize,
    seal_s: f64,
    send_s: f64,
    busy_s: f64,
}

enum RelayIngressKind {
    V1Input {
        len: u8,
        bytes: [u8; 56],
    },
    V2Input {
        send_us: u64,
        rx_at: Instant,
        len: u8,
        bytes: [u8; 56],
    },
    Ack(DownlinkRepairHeader),
    RepairReq(RepairReqPayload),
}

struct RelayIngressMsg {
    slot: usize,
    from: SocketAddr,
    kind: RelayIngressKind,
}

struct RelayRxStats {
    rx_bytes: u64,
    rx_dgrams: u64,
    recv_errors: u64,
    tamper_rejected: u64,
    rx_busy_s: f64,
}

struct RelayRxConfig {
    wire_version: u8,
    no_repair: bool,
    active_rooms: usize,
    run_start: Instant,
    warmup_dur: Duration,
    total_dur: Duration,
}

fn upsert_repair_sent(history: &mut Vec<(u32, u64)>, tick: u32, relay_tick: u64) {
    if let Some(entry) = history.iter_mut().find(|(t, _)| *t == tick) {
        entry.1 = relay_tick;
    } else {
        if history.len() >= 32 {
            let cutoff = relay_tick.saturating_sub(64);
            history.retain(|&(_, at)| at >= cutoff);
        }
        history.push((tick, relay_tick));
    }
}

struct RelayDrainCtx<'a> {
    rx_chan: &'a mpsc::Receiver<Vec<RelayIngressMsg>>,
    relay: &'a mut InputRelay,
    seats: &'a mut [RelayCoordSeat],
    room_histories: &'a [PublicationHistory128],
    dirty_repair_slots: &'a mut [Vec<usize>; RELAY_TX_WORKERS],
    pending_addrs: &'a mut [Vec<(usize, SocketAddr)>; RELAY_TX_WORKERS],
    pending_send_us: &'a mut [Vec<(usize, u64, Instant)>; RELAY_TX_WORKERS],
    relay_tick: u64,
    debounce_ticks: u64,
    allow_repairs: bool,
}

struct RelayRepairSchedule<'a> {
    hist: &'a PublicationHistory128,
    dirty_repair_slots: &'a mut [Vec<usize>; RELAY_TX_WORKERS],
    relay_tick: u64,
    debounce_ticks: u64,
}

fn queue_debounced_relay_repair(
    st: &mut RelayCoordSeat,
    slot: usize,
    rtick: u32,
    held_parts_mask: u64,
    outcome: RepairOutcome,
    sched: &mut RelayRepairSchedule<'_>,
) {
    let debounced = st
        .last_repair_sent
        .iter()
        .any(|&(t, at)| t == rtick && sched.relay_tick.saturating_sub(at) < sched.debounce_ticks);
    if debounced {
        return;
    }
    let RepairOutcome::Parts(parts) = outcome else {
        return;
    };
    let Some(total_parts) = sched.hist.part_count(rtick) else {
        return;
    };
    let missing_mask = DownlinkRepairHeader::missing_parts_mask(total_parts, held_parts_mask);
    let mut part_iter = parts.into_iter();
    let mut encoded = Vec::new();
    let mut queued = 0u64;
    for part_idx in 0..total_parts {
        if ((missing_mask >> part_idx) & 1) == 0 {
            continue;
        }
        let Some(data) = part_iter.next() else {
            break;
        };
        if data.len() > REPAIR_DATA_MAX_BODY_LEN || st.pending_repair_plaintexts.len() >= 64 {
            break;
        }
        let msg = RepairDataPayload {
            tick: rtick,
            part_idx,
            total_parts,
            data,
        };
        if msg.encode(&mut encoded).is_ok() && encoded.len() <= MAX_DATAGRAM_LEN {
            st.pending_repair_plaintexts.push(encoded.clone());
            queued += 1;
        }
    }
    if queued > 0 {
        upsert_repair_sent(&mut st.last_repair_sent, rtick, sched.relay_tick);
        if !st.in_dirty_repairs {
            st.in_dirty_repairs = true;
            sched.dirty_repair_slots[st.room_idx % RELAY_TX_WORKERS].push(slot);
        }
    }
}

fn drain_relay_rx_channel(ctx: &mut RelayDrainCtx<'_>) {
    while let Ok(batch) = ctx.rx_chan.try_recv() {
        for msg in batch {
            let Some(st) = ctx.seats.get_mut(msg.slot) else {
                continue;
            };
            let worker_id = st.room_idx % RELAY_TX_WORKERS;
            if st.addr != Some(msg.from) {
                st.addr = Some(msg.from);
                let _ = ctx.relay.set_endpoint(st.session_idx, msg.from);
                ctx.pending_addrs[worker_id].push((msg.slot, msg.from));
            }
            match msg.kind {
                RelayIngressKind::V1Input { len, bytes } => {
                    let _ = ctx
                        .relay
                        .ingest_datagram(st.session_idx, &bytes[..usize::from(len)]);
                }
                RelayIngressKind::V2Input {
                    send_us,
                    rx_at,
                    len,
                    bytes,
                } => {
                    ctx.pending_send_us[worker_id].push((msg.slot, send_us, rx_at));
                    let _ = ctx
                        .relay
                        .ingest_datagram(st.session_idx, &bytes[..usize::from(len)]);
                }
                RelayIngressKind::Ack(ack_hdr) => {
                    if ctx.allow_repairs {
                        let hist = &ctx.room_histories[st.room_idx];
                        if let Some((rtick, outcome)) = hist.request_from_header(&ack_hdr) {
                            let mut sched = RelayRepairSchedule {
                                hist,
                                dirty_repair_slots: ctx.dirty_repair_slots,
                                relay_tick: ctx.relay_tick,
                                debounce_ticks: ctx.debounce_ticks,
                            };
                            queue_debounced_relay_repair(
                                st,
                                msg.slot,
                                rtick,
                                ack_hdr.parts_mask,
                                outcome,
                                &mut sched,
                            );
                        }
                    }
                }
                RelayIngressKind::RepairReq(req) => {
                    if ctx.allow_repairs {
                        let hist = &ctx.room_histories[st.room_idx];
                        let mut sched = RelayRepairSchedule {
                            hist,
                            dirty_repair_slots: ctx.dirty_repair_slots,
                            relay_tick: ctx.relay_tick,
                            debounce_ticks: ctx.debounce_ticks,
                        };
                        for entry in req.entries.into_iter().take(8) {
                            let outcome =
                                hist.request_from_received(entry.tick, entry.held_parts_mask);
                            queue_debounced_relay_repair(
                                st,
                                msg.slot,
                                entry.tick,
                                entry.held_parts_mask,
                                outcome,
                                &mut sched,
                            );
                        }
                    }
                }
            }
        }
    }
}

fn execute_relay_tx_job(worker: &mut RelayTxWorkerState, job: RelayTxJob) -> RelayTxDone {
    let t_job = Instant::now();
    let mut done = RelayTxDone::default();
    let in_measure = job.in_measure;

    for (slot, addr) in job.addr_updates {
        if let Some(idx) = worker.seat_index(slot) {
            worker.seats[idx].addr = Some(addr);
        }
    }
    for (slot, send_us, rx_at) in job.send_us_updates {
        if let Some(idx) = worker.seat_index(slot) {
            worker.seats[idx].last_send_us = Some((send_us, rx_at));
        }
    }

    for (slot, plain) in job.repair_plaintexts {
        let Some(idx) = worker.seat_index(slot) else {
            continue;
        };
        let st = &mut worker.seats[idx];
        let Some(endpoint) = st.addr else {
            continue;
        };
        let t_s = Instant::now();
        let sealed_ok = seal_v2_datagram(
            V2PacketKind::RepairData,
            st.conn_id,
            st.aux_tx_pn,
            NonceDirection::HostToEdge,
            &st.h2e,
            &plain,
            &mut worker.seal_buf,
        )
        .is_ok()
            && worker.seal_buf.len() <= MAX_DATAGRAM_LEN;
        if in_measure {
            done.seal_s += t_s.elapsed().as_secs_f64();
        }
        if sealed_ok {
            st.aux_tx_pn = st.aux_tx_pn.saturating_add(1);
            let t_snd = Instant::now();
            match worker.socket.send_to(&worker.seal_buf, endpoint) {
                Ok(n) => {
                    done.repairs_served += 1;
                    if in_measure && !job.count_repairs_only {
                        done.tx_bytes += n as u64;
                        done.tx_dgrams += 1;
                    }
                }
                Err(_) => {
                    done.send_errors += 1;
                }
            }
            if in_measure {
                done.send_s += t_snd.elapsed().as_secs_f64();
            }
        }
    }

    for room_work in job.rooms {
        let local_room = room_work.room_idx / RELAY_TX_WORKERS;
        let seat_base = local_room * RELAY_SEATS_PER_ROOM;
        for st in &mut worker.seats[seat_base..seat_base + RELAY_SEATS_PER_ROOM] {
            let Some(endpoint) = st.addr else {
                continue;
            };
            for part in &room_work.parts {
                if worker.wire_version == 1 {
                    if part.len() > done.max_datagram_bytes {
                        done.max_datagram_bytes = part.len();
                    }
                    let t_snd = Instant::now();
                    match worker.socket.send_to(part, endpoint) {
                        Ok(n) => {
                            if in_measure {
                                done.tx_bytes += n as u64;
                                done.tx_dgrams += 1;
                            }
                        }
                        Err(_) => {
                            done.send_errors += 1;
                        }
                    }
                    if in_measure {
                        done.send_s += t_snd.elapsed().as_secs_f64();
                    }
                } else {
                    let pn = st.next_tx_pn;
                    let t_s = Instant::now();
                    let sealed_ok = seal_v2_datagram(
                        V2PacketKind::Bundle,
                        st.conn_id,
                        pn,
                        NonceDirection::ServerToClient,
                        &st.s2c,
                        part,
                        &mut worker.seal_buf,
                    )
                    .is_ok();
                    if in_measure {
                        done.seal_s += t_s.elapsed().as_secs_f64();
                    }
                    if sealed_ok {
                        st.next_tx_pn = st.next_tx_pn.saturating_add(1);
                        if worker.seal_buf.len() > done.max_datagram_bytes {
                            done.max_datagram_bytes = worker.seal_buf.len();
                        }
                        let t_snd = Instant::now();
                        match worker.socket.send_to(&worker.seal_buf, endpoint) {
                            Ok(n) => {
                                if in_measure {
                                    done.tx_bytes += n as u64;
                                    done.tx_dgrams += 1;
                                }
                            }
                            Err(_) => {
                                done.send_errors += 1;
                            }
                        }
                        if in_measure {
                            done.send_s += t_snd.elapsed().as_secs_f64();
                        }
                    }
                }
            }
            if room_work.emit_control {
                if let Some((orig_us, rx_at)) = st.last_send_us.take() {
                    let adj_us = orig_us.saturating_add(rx_at.elapsed().as_micros() as u64);
                    let t_s = Instant::now();
                    let pong = encode_control_pong(adj_us, [0.0, 0.0, 0.0], None);
                    let pn = st.aux_tx_pn;
                    let sealed_ok = seal_v2_datagram(
                        V2PacketKind::Control,
                        st.conn_id,
                        pn,
                        NonceDirection::HostToEdge,
                        &st.h2e,
                        &pong,
                        &mut worker.seal_buf,
                    )
                    .is_ok();
                    if in_measure {
                        done.seal_s += t_s.elapsed().as_secs_f64();
                    }
                    if sealed_ok {
                        st.aux_tx_pn = st.aux_tx_pn.saturating_add(1);
                        let t_snd = Instant::now();
                        let _ = worker.socket.send_to(&worker.seal_buf, endpoint);
                        if in_measure {
                            done.send_s += t_snd.elapsed().as_secs_f64();
                        }
                    }
                }
            }
        }
    }

    if in_measure {
        done.busy_s = t_job.elapsed().as_secs_f64();
    }
    done
}

fn run_relay_tx_thread(
    mut worker: RelayTxWorkerState,
    job_rx: mpsc::Receiver<Option<RelayTxJob>>,
    done_tx: mpsc::Sender<RelayTxDone>,
) {
    while let Ok(Some(job)) = job_rx.recv() {
        let done = execute_relay_tx_job(&mut worker, job);
        if done_tx.send(done).is_err() {
            break;
        }
    }
}

fn run_relay_rx_thread(
    socket: UdpSocket,
    cfg: RelayRxConfig,
    mut c2s_keys: Vec<[u8; 32]>,
    mut rx_windows: Vec<PacketNumberWindow>,
    stop: Arc<AtomicBool>,
    tx: mpsc::Sender<Vec<RelayIngressMsg>>,
) -> RelayRxStats {
    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 64];
    let mut plain_buf = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut stats = RelayRxStats {
        rx_bytes: 0,
        rx_dgrams: 0,
        recv_errors: 0,
        tamper_rejected: 0,
        rx_busy_s: 0.0,
    };

    while !stop.load(Ordering::Relaxed) {
        let mut batch: Vec<RelayIngressMsg> = Vec::with_capacity(256);
        let t_rx = Instant::now();
        let elapsed_rx = cfg.run_start.elapsed();
        let count_measure = elapsed_rx >= cfg.warmup_dur && elapsed_rx < cfg.total_dur;
        let mut hit_would_block = false;

        for _ in 0..256 {
            match socket.recv_from(&mut recv_buf) {
                Ok((n, from)) => {
                    if count_measure {
                        stats.rx_bytes += n as u64;
                        stats.rx_dgrams += 1;
                    }
                    let raw = &recv_buf[..n];
                    if cfg.wire_version == 1 {
                        if raw.len() >= 18 && raw.len() <= 56 {
                            if let Ok(hdr) = peek_header(raw) {
                                let room_idx = usize::from(hdr.room.0);
                                let seat_raw = u16::from_le_bytes([raw[16], raw[17]]) as usize;
                                if hdr.kind == PacketKind::Input
                                    && room_idx < cfg.active_rooms
                                    && seat_raw < RELAY_SEATS_PER_ROOM
                                {
                                    let slot = room_idx * RELAY_SEATS_PER_ROOM + seat_raw;
                                    let mut bytes = [0u8; 56];
                                    bytes[..raw.len()].copy_from_slice(raw);
                                    batch.push(RelayIngressMsg {
                                        slot,
                                        from,
                                        kind: RelayIngressKind::V1Input {
                                            len: raw.len() as u8,
                                            bytes,
                                        },
                                    });
                                }
                            }
                        }
                    } else {
                        let Ok((_, conn_id)) = peek_v2_conn_id(raw) else {
                            continue;
                        };
                        let slot = conn_id.saturating_sub(CLIENT_CONN_ID_BASE) as usize;
                        if slot >= c2s_keys.len() {
                            continue;
                        }
                        let rx_key = &mut c2s_keys[slot];
                        let rx_win = &mut rx_windows[slot];
                        match open_v2_datagram(
                            raw,
                            NonceDirection::ClientToServer,
                            rx_key,
                            rx_win,
                            &mut plain_buf,
                        ) {
                            Ok(hdr) => match hdr.kind {
                                V2PacketKind::Input => {
                                    if plain_buf.len() >= 16
                                        && plain_buf.len() - 16 <= 56
                                        && plain_buf[0..4] == INPUT_MAGIC
                                    {
                                        let send_us = u64::from_le_bytes([
                                            plain_buf[8],
                                            plain_buf[9],
                                            plain_buf[10],
                                            plain_buf[11],
                                            plain_buf[12],
                                            plain_buf[13],
                                            plain_buf[14],
                                            plain_buf[15],
                                        ]);
                                        let rx_at = Instant::now();
                                        let v1_slice = &plain_buf[16..];
                                        let mut bytes = [0u8; 56];
                                        bytes[..v1_slice.len()].copy_from_slice(v1_slice);
                                        batch.push(RelayIngressMsg {
                                            slot,
                                            from,
                                            kind: RelayIngressKind::V2Input {
                                                send_us,
                                                rx_at,
                                                len: v1_slice.len() as u8,
                                                bytes,
                                            },
                                        });
                                    }
                                }
                                V2PacketKind::Ack => {
                                    if !cfg.no_repair {
                                        if let Ok(ack_hdr) =
                                            DownlinkRepairHeader::from_bytes(&plain_buf)
                                        {
                                            if ack_hdr.ack_mask != u32::MAX
                                                || ack_hdr.parts_mask != u64::MAX
                                            {
                                                batch.push(RelayIngressMsg {
                                                    slot,
                                                    from,
                                                    kind: RelayIngressKind::Ack(ack_hdr),
                                                });
                                            }
                                        }
                                    }
                                }
                                V2PacketKind::RepairReq => {
                                    if !cfg.no_repair {
                                        if let Ok(req) = RepairReqPayload::decode(&plain_buf) {
                                            batch.push(RelayIngressMsg {
                                                slot,
                                                from,
                                                kind: RelayIngressKind::RepairReq(req),
                                            });
                                        }
                                    }
                                }
                                _ => {}
                            },
                            Err(WireV2Error::AuthFailed) => {
                                stats.tamper_rejected += 1;
                            }
                            Err(_) => {}
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    hit_would_block = true;
                    break;
                }
                Err(_) => {
                    stats.recv_errors += 1;
                    hit_would_block = true;
                    break;
                }
            }
        }
        if count_measure {
            stats.rx_busy_s += t_rx.elapsed().as_secs_f64();
        }
        if !batch.is_empty() && tx.send(batch).is_err() {
            break;
        }
        if hit_would_block {
            thread::sleep(Duration::from_micros(120));
        }
    }

    stats
}

fn build_repair_plaintexts_for_worker(
    seats: &mut [RelayCoordSeat],
    dirty_slots: &mut Vec<usize>,
    limit: usize,
) -> Vec<(usize, Vec<u8>)> {
    let flush_count = dirty_slots.len().min(limit);
    let mut out = Vec::with_capacity(flush_count);
    for slot in dirty_slots.drain(..flush_count) {
        if let Some(st) = seats.get_mut(slot) {
            st.in_dirty_repairs = false;
            for rep in st.pending_repair_plaintexts.drain(..) {
                out.push((slot, rep));
            }
        }
    }
    out
}

fn run_relay(cfg: &EdgeArgs, psk: &[u8; 32]) -> Result<NetbenchReport, String> {
    let salt = derive_run_salt(psk);
    let limits = RelayLimits::massive_5k_rooms();
    let total_seats = (RELAY_ROOMS * RELAY_SEATS_PER_ROOM).min(cfg.max_seats.max(20));
    let active_rooms = (total_seats / RELAY_SEATS_PER_ROOM).clamp(1, RELAY_ROOMS);

    let server_cfg = ServerConfig {
        bind: cfg.client_bind,
        max_clients: limits.max_sessions as u32,
        drain: ShardDrainState::Ok,
    };
    let mut relay =
        InputRelay::new(server_cfg, limits).map_err(|e| format!("InputRelay::new failed: {e:?}"))?;

    let seat_cap = active_rooms * RELAY_SEATS_PER_ROOM;
    let mut seats: Vec<RelayCoordSeat> = Vec::with_capacity(seat_cap);
    let mut tx_seats: [Vec<RelayTxSeatState>; RELAY_TX_WORKERS] = std::array::from_fn(|_| {
        Vec::with_capacity(seat_cap / RELAY_TX_WORKERS + RELAY_SEATS_PER_ROOM)
    });
    let mut c2s_keys: Vec<[u8; 32]> = Vec::with_capacity(seat_cap);
    let mut rx_windows: Vec<PacketNumberWindow> = Vec::with_capacity(seat_cap);
    for r in 0..active_rooms {
        let room_id = RoomId(r as u16);
        relay
            .open_room(room_id, RoomEpoch(1), RELAY_SEATS_PER_ROOM as u16)
            .map_err(|e| format!("open_room {r}: {e:?}"))?;
        for s in 0..RELAY_SEATS_PER_ROOM {
            let adm = relay
                .admit(room_id, SeatId(s as u16))
                .map_err(|e| format!("admit room={r} seat={s}: {e:?}"))?;
            let slot = r * RELAY_SEATS_PER_ROOM + s;
            let conn_id = CLIENT_CONN_ID_BASE + slot as u32;
            let keys = SessionKeys::from_psk(psk, &salt, conn_id);
            c2s_keys.push(keys.c2s);
            rx_windows.push(PacketNumberWindow::new());
            seats.push(RelayCoordSeat {
                session_idx: adm.session_idx,
                room_idx: r,
                addr: None,
                pending_repair_plaintexts: Vec::new(),
                last_repair_sent: Vec::new(),
                in_dirty_repairs: false,
            });
            let tx_seat = RelayTxSeatState {
                conn_id,
                addr: None,
                s2c: keys.s2c,
                h2e: keys.h2e,
                next_tx_pn: 1,
                aux_tx_pn: 1,
                last_send_us: None,
            };
            tx_seats[r % RELAY_TX_WORKERS].push(tx_seat);
        }
    }

    let mut room_histories: Vec<PublicationHistory128> =
        (0..active_rooms).map(|_| PublicationHistory128::new()).collect();
    let mut dirty_repair_slots: [Vec<usize>; RELAY_TX_WORKERS] =
        std::array::from_fn(|_| Vec::with_capacity(128));
    let mut pending_addrs: [Vec<(usize, SocketAddr)>; RELAY_TX_WORKERS] =
        std::array::from_fn(|_| Vec::new());
    let mut pending_send_us: [Vec<(usize, u64, Instant)>; RELAY_TX_WORKERS] =
        std::array::from_fn(|_| Vec::new());

    let socket = UdpSocket::bind(cfg.client_bind)
        .map_err(|e| format!("failed to bind relay socket {}: {e}", cfg.client_bind))?;
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking relay socket: {e}"))?;
    let (act_rcv, act_snd) = configure_udp_buffers(&socket, cfg.so_rcvbuf, cfg.so_sndbuf);
    let rx_socket = socket
        .try_clone()
        .map_err(|e| format!("try_clone relay socket: {e}"))?;

    let mut tx_seats_iter = tx_seats.into_iter();
    let tx0_seats = tx_seats_iter.next().unwrap_or_default();
    let mut tx0_worker = RelayTxWorkerState {
        socket: socket
            .try_clone()
            .map_err(|e| format!("try_clone tx0 relay socket: {e}"))?,
        wire_version: cfg.wire_version,
        seats: tx0_seats,
        seal_buf: Vec::with_capacity(MAX_DATAGRAM_LEN),
    };
    let mut tx_job_txs = Vec::with_capacity(RELAY_TX_WORKERS - 1);
    let mut tx_done_rxs = Vec::with_capacity(RELAY_TX_WORKERS - 1);
    let mut tx_handles = Vec::with_capacity(RELAY_TX_WORKERS - 1);
    for (idx, w_seats) in tx_seats_iter.enumerate() {
        let w_sock = socket
            .try_clone()
            .map_err(|e| format!("try_clone tx{} relay socket: {e}", idx + 1))?;
        let worker = RelayTxWorkerState {
            socket: w_sock,
            wire_version: cfg.wire_version,
            seats: w_seats,
            seal_buf: Vec::with_capacity(MAX_DATAGRAM_LEN),
        };
        let (job_tx, job_rx) = mpsc::channel::<Option<RelayTxJob>>();
        let (done_tx, done_rx) = mpsc::channel::<RelayTxDone>();
        let handle = thread::spawn(move || run_relay_tx_thread(worker, job_rx, done_tx));
        tx_job_txs.push(job_tx);
        tx_done_rxs.push(done_rx);
        tx_handles.push(handle);
    }

    let subslice_dt = Duration::from_secs_f64(1.0 / (30.0 * RELAY_SUBSLICES as f64));
    let rooms_per_slice = active_rooms.div_ceil(RELAY_SUBSLICES);

    let run_start = Instant::now();
    let warmup_dur = Duration::from_secs(cfg.warmup_s);
    let total_dur = Duration::from_secs(cfg.duration_s);

    let rx_stop = Arc::new(AtomicBool::new(false));
    let rx_stop_clone = Arc::clone(&rx_stop);
    let (rx_tx, rx_rx) = mpsc::channel::<Vec<RelayIngressMsg>>();
    let rx_cfg = RelayRxConfig {
        wire_version: cfg.wire_version,
        no_repair: cfg.no_repair,
        active_rooms,
        run_start,
        warmup_dur,
        total_dur,
    };
    let rx_handle = thread::spawn(move || {
        run_relay_rx_thread(rx_socket, rx_cfg, c2s_keys, rx_windows, rx_stop_clone, rx_tx)
    });

    let mut relay_started = false;
    let mut next_slice_at = run_start;
    let mut slice_idx = 0usize;
    let mut relay_tick = 1u64;
    let mut current_tick_work_s = 0.0f64;

    let mut tick_samples_ms: Vec<f64> = Vec::new();
    let mut total_busy_s = 0.0f64;
    let mut tx_other_busy_s = [0.0f64; RELAY_TX_WORKERS - 1];
    let mut relay_decode_s = 0.0f64;
    let mut relay_seal_s = 0.0f64;
    let mut relay_send_s = 0.0f64;
    let mut tx_bytes = 0u64;
    let mut tx_dgrams = 0u64;
    let mut send_errors = 0u64;
    let mut repairs_served = 0u64;
    let mut max_datagram_bytes = 0usize;
    let mut ticks_published_post = 0u64;

    while run_start.elapsed() < total_dur {
        let now = Instant::now();
        if !relay_started {
            {
                let mut drain_ctx = RelayDrainCtx {
                    rx_chan: &rx_rx,
                    relay: &mut relay,
                    seats: &mut seats,
                    room_histories: &room_histories,
                    dirty_repair_slots: &mut dirty_repair_slots,
                    pending_addrs: &mut pending_addrs,
                    pending_send_us: &mut pending_send_us,
                    relay_tick,
                    debounce_ticks: 4,
                    allow_repairs: false,
                };
                drain_relay_rx_channel(&mut drain_ctx);
            }
            if seats.iter().any(|s| s.addr.is_some()) {
                relay_started = true;
                next_slice_at = Instant::now() + Duration::from_millis(66);
            } else {
                thread::sleep(Duration::from_micros(400));
            }
            continue;
        }
        if now < next_slice_at {
            let in_idle_measure = run_start.elapsed() >= warmup_dur;
            let t_idle_rx = Instant::now();
            let mut drain_ctx = RelayDrainCtx {
                rx_chan: &rx_rx,
                relay: &mut relay,
                seats: &mut seats,
                room_histories: &room_histories,
                dirty_repair_slots: &mut dirty_repair_slots,
                pending_addrs: &mut pending_addrs,
                pending_send_us: &mut pending_send_us,
                relay_tick,
                debounce_ticks: 4,
                allow_repairs: cfg.wire_version == 2 && !cfg.no_repair,
            };
            drain_relay_rx_channel(&mut drain_ctx);
            if in_idle_measure {
                let d = t_idle_rx.elapsed().as_secs_f64();
                relay_decode_s += d;
                total_busy_s += d;
                current_tick_work_s += d;
            }
            let after_rx = Instant::now();
            if after_rx < next_slice_at {
                let sleep_for = next_slice_at.saturating_duration_since(after_rx);
                if sleep_for > Duration::from_micros(250) {
                    thread::sleep((sleep_for - Duration::from_micros(150)).min(Duration::from_micros(600)));
                } else {
                    while Instant::now() < next_slice_at {
                        std::hint::spin_loop();
                    }
                }
            }
            continue;
        }
        next_slice_at += subslice_dt;
        if next_slice_at + subslice_dt * 4 < Instant::now() {
            next_slice_at = Instant::now() + subslice_dt;
        }

        let in_measure = run_start.elapsed() >= warmup_dur;
        let t_slice = Instant::now();

        let t_rx = Instant::now();
        {
            let mut drain_ctx = RelayDrainCtx {
                rx_chan: &rx_rx,
                relay: &mut relay,
                seats: &mut seats,
                room_histories: &room_histories,
                dirty_repair_slots: &mut dirty_repair_slots,
                pending_addrs: &mut pending_addrs,
                pending_send_us: &mut pending_send_us,
                relay_tick,
                debounce_ticks: 4,
                allow_repairs: cfg.wire_version == 2 && !cfg.no_repair,
            };
            drain_relay_rx_channel(&mut drain_ctx);
        }
        if in_measure {
            relay_decode_s += t_rx.elapsed().as_secs_f64();
        }

        let repair_p: [Vec<(usize, Vec<u8>)>; RELAY_TX_WORKERS] = if cfg.wire_version == 2 && !cfg.no_repair {
            std::array::from_fn(|w| {
                build_repair_plaintexts_for_worker(
                    &mut seats,
                    &mut dirty_repair_slots[w],
                    RELAY_REPAIR_FLUSH_PER_SLICE_PER_WORKER,
                )
            })
        } else {
            std::array::from_fn(|_| Vec::new())
        };

        let mut rooms_by_worker: [Vec<RelayTxRoomWork>; RELAY_TX_WORKERS] =
            std::array::from_fn(|_| Vec::with_capacity(rooms_per_slice / RELAY_TX_WORKERS + 1));
        let room_start = slice_idx * rooms_per_slice;
        let room_end = (room_start + rooms_per_slice).min(active_rooms);
        for (r, room_hist) in room_histories
            .iter_mut()
            .enumerate()
            .take(room_end)
            .skip(room_start)
        {
            let room_id = RoomId(r as u16);
            let t_room_seal = Instant::now();
            let Ok(pub_slice) = relay.seal_tick(room_id, Tick(relay_tick)) else {
                continue;
            };
            let parts: Vec<Vec<u8>> = split_datagrams(pub_slice)
                .filter_map(|p| p.ok().map(|b| b.to_vec()))
                .collect();
            if in_measure {
                relay_seal_s += t_room_seal.elapsed().as_secs_f64();
            }
            if cfg.wire_version == 2 && !cfg.no_repair && !parts.is_empty() {
                room_hist.record_tick(relay_tick as u32, parts.clone());
            }
            let work = RelayTxRoomWork {
                room_idx: r,
                emit_control: cfg.wire_version == 2 && ((relay_tick as usize + r) % 60 == 0),
                parts,
            };
            rooms_by_worker[r % RELAY_TX_WORKERS].push(work);
        }

        let mut jobs_iter = rooms_by_worker
            .into_iter()
            .zip(repair_p)
            .enumerate()
            .map(|(w, (rooms, repair_plaintexts))| RelayTxJob {
                in_measure,
                count_repairs_only: false,
                rooms,
                addr_updates: core::mem::take(&mut pending_addrs[w]),
                send_us_updates: core::mem::take(&mut pending_send_us[w]),
                repair_plaintexts,
            });
        let job0 = jobs_iter.next().unwrap_or(RelayTxJob {
            in_measure,
            count_repairs_only: false,
            rooms: Vec::new(),
            addr_updates: Vec::new(),
            send_us_updates: Vec::new(),
            repair_plaintexts: Vec::new(),
        });
        let mut remote_sent = [false; RELAY_TX_WORKERS - 1];
        for (i, job) in jobs_iter.enumerate() {
            remote_sent[i] = tx_job_txs[i].send(Some(job)).is_ok();
        }
        let done0 = execute_relay_tx_job(&mut tx0_worker, job0);
        let mut dones = Vec::with_capacity(RELAY_TX_WORKERS);
        dones.push(done0);
        for (i, &was_sent) in remote_sent.iter().enumerate() {
            let done_w = if was_sent {
                tx_done_rxs[i].recv().unwrap_or_default()
            } else {
                RelayTxDone::default()
            };
            if in_measure {
                tx_other_busy_s[i] += done_w.busy_s;
            }
            dones.push(done_w);
        }

        let mut max_seal_s = 0.0f64;
        let mut max_send_s = 0.0f64;
        for d in dones {
            repairs_served += d.repairs_served;
            send_errors += d.send_errors;
            max_datagram_bytes = max_datagram_bytes.max(d.max_datagram_bytes);
            if in_measure {
                tx_bytes += d.tx_bytes;
                tx_dgrams += d.tx_dgrams;
                max_seal_s = max_seal_s.max(d.seal_s);
                max_send_s = max_send_s.max(d.send_s);
            }
        }
        if in_measure {
            relay_seal_s += max_seal_s;
            relay_send_s += max_send_s;
        }

        let slice_work_s = t_slice.elapsed().as_secs_f64();
        current_tick_work_s += slice_work_s;
        if in_measure {
            total_busy_s += slice_work_s;
        }

        slice_idx += 1;
        if slice_idx >= RELAY_SUBSLICES {
            slice_idx = 0;
            if in_measure {
                ticks_published_post += 1;
                tick_samples_ms.push(current_tick_work_s * 1000.0);
            }
            current_tick_work_s = 0.0;
            relay_tick = relay_tick.saturating_add(1);
        }
    }

    if cfg.wire_version == 2 && !cfg.no_repair {
        let drain_start = Instant::now();
        let mut drain_round = relay_tick.saturating_add(1);
        while drain_start.elapsed() < Duration::from_millis(650) {
            {
                let mut drain_ctx = RelayDrainCtx {
                    rx_chan: &rx_rx,
                    relay: &mut relay,
                    seats: &mut seats,
                    room_histories: &room_histories,
                    dirty_repair_slots: &mut dirty_repair_slots,
                    pending_addrs: &mut pending_addrs,
                    pending_send_us: &mut pending_send_us,
                    relay_tick: drain_round,
                    debounce_ticks: 1,
                    allow_repairs: true,
                };
                drain_relay_rx_channel(&mut drain_ctx);
            }
            let repair_batch: [Vec<(usize, Vec<u8>)>; RELAY_TX_WORKERS] =
                std::array::from_fn(|w| {
                    build_repair_plaintexts_for_worker(
                        &mut seats,
                        &mut dirty_repair_slots[w],
                        RELAY_REPAIR_FLUSH_PER_SLICE_PER_WORKER * 2,
                    )
                });
            if repair_batch.iter().any(|r| !r.is_empty()) {
                let mut jobs_iter = repair_batch.into_iter().enumerate().map(|(w, repair_plaintexts)| RelayTxJob {
                    in_measure: false,
                    count_repairs_only: true,
                    rooms: Vec::new(),
                    addr_updates: core::mem::take(&mut pending_addrs[w]),
                    send_us_updates: Vec::new(),
                    repair_plaintexts,
                });
                let job0 = jobs_iter.next().unwrap_or(RelayTxJob {
                    in_measure: false,
                    count_repairs_only: true,
                    rooms: Vec::new(),
                    addr_updates: Vec::new(),
                    send_us_updates: Vec::new(),
                    repair_plaintexts: Vec::new(),
                });
                let mut remote_sent = [false; RELAY_TX_WORKERS - 1];
                for (i, job) in jobs_iter.enumerate() {
                    remote_sent[i] = tx_job_txs[i].send(Some(job)).is_ok();
                }
                let d0 = execute_relay_tx_job(&mut tx0_worker, job0);
                repairs_served += d0.repairs_served;
                for (i, &was_sent) in remote_sent.iter().enumerate() {
                    if was_sent {
                        repairs_served += tx_done_rxs[i].recv().unwrap_or_default().repairs_served;
                    }
                }
            }
            drain_round = drain_round.saturating_add(1);
            thread::sleep(Duration::from_millis(2));
        }
    }

    for tx in tx_job_txs {
        let _ = tx.send(None);
    }
    for h in tx_handles {
        let _ = h.join();
    }
    rx_stop.store(true, Ordering::Relaxed);
    let rx_stats = rx_handle.join().unwrap_or(RelayRxStats {
        rx_bytes: 0,
        rx_dgrams: 0,
        recv_errors: 0,
        tamper_rejected: 0,
        rx_busy_s: 0.0,
    });

    let measure_s = cfg.duration_s.saturating_sub(cfg.warmup_s).max(1) as f64;
    let tx0_busy_pct = (total_busy_s / measure_s) * 100.0;
    let tx1_busy_pct = (tx_other_busy_s[0] / measure_s) * 100.0;
    let tx2_busy_pct = (tx_other_busy_s[1] / measure_s) * 100.0;
    let tx3_busy_pct = (tx_other_busy_s[2] / measure_s) * 100.0;
    let rx_busy_pct = (rx_stats.rx_busy_s / measure_s) * 100.0;
    let cpu_thread_busy_pct = tx0_busy_pct
        .max(tx1_busy_pct)
        .max(tx2_busy_pct)
        .max(tx3_busy_pct)
        .max(rx_busy_pct);
    let active_endpoints = seats.iter().filter(|s| s.addr.is_some()).count();
    let tick_stats = StatsMs::from_samples(&tick_samples_ms);

    let relay_limiter =
        if relay_seal_s >= relay_decode_s && relay_seal_s >= relay_send_s && relay_seal_s >= rx_stats.rx_busy_s {
            "seal"
        } else if relay_send_s >= relay_decode_s && relay_send_s >= rx_stats.rx_busy_s {
            "socket_send"
        } else {
            "decoder"
        };

    let mut report = NetbenchReport::new(
        "edge",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        cfg.duration_s,
        cfg.warmup_s,
    );
    report.question1_limiter.io_busy_pct =
        ((relay_decode_s + relay_send_s).max(rx_stats.rx_busy_s) / measure_s) * 100.0;
    report.question1_limiter.worker_busy_pct = vec![
        rx_busy_pct,
        tx0_busy_pct,
        tx1_busy_pct,
        tx2_busy_pct,
        tx3_busy_pct,
    ];
    report.question1_limiter.cpu_thread_busy_pct = cpu_thread_busy_pct;
    report.question1_limiter.limiter_tag = relay_limiter.to_string();

    report.question2_tuning.so_rcvbuf_requested = cfg.so_rcvbuf;
    report.question2_tuning.so_rcvbuf_actual = act_rcv;
    report.question2_tuning.so_sndbuf_requested = cfg.so_sndbuf;
    report.question2_tuning.so_sndbuf_actual = act_snd;
    report.question2_tuning.pacing_mode = format!(
        "relay-5k-v{}-1rx{}tx-{}slices",
        cfg.wire_version, RELAY_TX_WORKERS, RELAY_SUBSLICES
    );
    report.question2_tuning.worker_count = RELAY_TX_WORKERS + 1;
    report.question2_tuning.wire_version = cfg.wire_version;
    report.question2_tuning.repair_enabled = !cfg.no_repair && cfg.wire_version == 2;

    report.question3_limits.tx_bytes_per_s = (tx_bytes as f64) / measure_s;
    report.question3_limits.rx_bytes_per_s = (rx_stats.rx_bytes as f64) / measure_s;
    report.question3_limits.tx_datagrams_per_s = (tx_dgrams as f64) / measure_s;
    report.question3_limits.rx_datagrams_per_s = (rx_stats.rx_dgrams as f64) / measure_s;
    report.question3_limits.max_datagram_bytes = max_datagram_bytes;
    report.question3_limits.ops_per_s = (tx_dgrams as f64) / measure_s;
    report.question3_limits.estimated_core_cost = ((tx_dgrams as f64) / measure_s) * 3.0e-6;

    report.question4_errors.send_errors = send_errors;
    report.question4_errors.recv_errors = rx_stats.recv_errors;
    report.question4_errors.tamper_rejected = rx_stats.tamper_rejected;
    report.question4_errors.repairs_served = repairs_served;

    report.question6_assumptions.notes.push(format!(
        "relay mode rooms={} seats_per_room={} active_endpoints={} provisioned_bytes={}",
        active_rooms,
        RELAY_SEATS_PER_ROOM,
        active_endpoints,
        relay.provisioned_bytes()
    ));

    report.question7_happened.datagrams_sent = tx_dgrams;
    report.question7_happened.datagrams_received = rx_stats.rx_dgrams;
    report.question7_happened.ticks_published = ticks_published_post;
    report.question7_happened.encoded_bytes_consumed = tx_bytes;

    report.timing.edge_tick_ms = tick_stats;
    Ok(report)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let cfg = parse_args(args)?;
    let psk = load_psk(cfg.psk_file.as_deref())?;
    let mut report = match cfg.mode {
        EdgeMode::Simulcast => run_simulcast(&cfg, &psk)?,
        EdgeMode::Relay => run_relay(&cfg, &psk)?,
    };
    report.finalize_and_write(cfg.report.as_deref())
}
