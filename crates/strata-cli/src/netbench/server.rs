use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use strata_core::{Pcg32, Vec3};
use strata_net::codec4::{
    encode_simulcast_slice, BodyStateSample, Codec4Datagram, SimulcastLayerKind,
    SimulcastLayerRecord,
};
use strata_net::wire::{CompactInput8B, RedundantInputDatagram, MAX_DATAGRAM_LEN};
use strata_net::wire_v2::{
    open_v2_datagram, peek_v2_conn_id, seal_v2_datagram, DownlinkRepairHeader, NonceDirection,
    PacketNumberWindow, PublicationHistory128, RepairDataPayload, RepairOutcome, RepairReqPayload,
    SessionKeys, V2PacketKind, WireV2Error, REPAIR_DATA_MAX_BODY_LEN,
};
use strata_server::edge::{EdgeError, SealedInputBatch};
use strata_server::encoder_pool::{EncoderPool, EncoderRecipient};
use strata_server::udp_v2::{ReceivedDatagram, UdpV2Config, UdpV2Transport};
use strata_world::scene::{
    CharacterDoc, ColliderDoc, ComponentSet, EntityRecord, ShapeKind, TransformDoc, TriggerDoc,
};
use strata_world::{
    BodyIntent, CharacterComponent, CharacterRuntime, EntityId, SceneDoc, TickInputs, Transform3D,
    Velocity3D, World, WorldSnapshot,
};

use crate::{
    compute_keyframe_digest, configure_udp_buffers, derive_edge_key, derive_run_salt,
    derive_session_keys, encode_control_pong, encode_oracle_packet, load_psk, median_f64,
    parse_f64, parse_next_arg, parse_socket_addr, parse_u32, parse_u64, parse_u8, parse_usize,
    percentile_sorted, NetbenchReport, OraclePayload, StatsMs, CLIENT_CONN_ID_BASE,
    FORGED_BATCH_ACK_MAGIC, FORGED_BATCH_REQ_MAGIC, HOST_BATCH_MAGIC, HOST_EDGE_CONN_ID,
    HOST_HELLO_MAGIC, INPUT_MAGIC, KEYFRAME_MAGIC, MAX_ORACLE_SAMPLES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthorityMode {
    Server,
    Rollback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransportMode {
    Direct,
    Edge,
}

#[derive(Clone, Debug)]
struct ServerArgs {
    authority: AuthorityMode,
    transport: TransportMode,
    walkers: usize,
    encoder_workers: usize,
    bind: SocketAddr,
    edge: Option<SocketAddr>,
    sim_hz: u32,
    net_hz: u32,
    uplink_cap_mbps: f64,
    psk_file: Option<String>,
    seed: u64,
    duration_s: u64,
    warmup_s: u64,
    so_rcvbuf: usize,
    so_sndbuf: usize,
    wire_version: u8,
    no_repair: bool,
    side: String,
    scenario: String,
    run_index: u32,
    report: Option<String>,
}

fn parse_args(args: &[String]) -> Result<ServerArgs, String> {
    let mut authority = AuthorityMode::Server;
    let mut transport = TransportMode::Direct;
    let mut walkers = 128usize;
    let mut encoder_workers = 0usize;
    let mut bind: SocketAddr = "127.0.0.1:27015"
        .parse()
        .map_err(|e| format!("default bind parse: {e}"))?;
    let mut edge: Option<SocketAddr> = None;
    let mut sim_hz = 60u32;
    let mut net_hz = 30u32;
    let mut uplink_cap_mbps = 5.0f64;
    let mut psk_file: Option<String> = None;
    let mut seed = 42u64;
    let mut duration_s = 120u64;
    let mut warmup_s = 10u64;
    let mut so_rcvbuf = 4 * 1024 * 1024usize;
    let mut so_sndbuf = 4 * 1024 * 1024usize;
    let mut wire_version = 2u8;
    let mut no_repair = false;
    let mut side_opt: Option<String> = None;
    let mut scenario = String::from("a128-direct");
    let mut run_index = 1u32;
    let mut report: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--authority" => {
                let v = parse_next_arg(args, &mut idx, "--authority")?;
                authority = match v {
                    "server" => AuthorityMode::Server,
                    "rollback" => AuthorityMode::Rollback,
                    other => return Err(format!("invalid --authority '{other}'")),
                };
            }
            "--transport" => {
                let v = parse_next_arg(args, &mut idx, "--transport")?;
                transport = match v {
                    "direct" => TransportMode::Direct,
                    "edge" => TransportMode::Edge,
                    other => return Err(format!("invalid --transport '{other}'")),
                };
            }
            "--walkers" => {
                let v = parse_next_arg(args, &mut idx, "--walkers")?;
                walkers = parse_usize(v, "--walkers")?;
            }
            "--encoder-workers" => {
                let v = parse_next_arg(args, &mut idx, "--encoder-workers")?;
                encoder_workers = parse_usize(v, "--encoder-workers")?;
            }
            "--bind" => {
                let v = parse_next_arg(args, &mut idx, "--bind")?;
                bind = parse_socket_addr(v, "--bind")?;
            }
            "--edge" => {
                let v = parse_next_arg(args, &mut idx, "--edge")?;
                edge = Some(parse_socket_addr(v, "--edge")?);
            }
            "--sim-hz" => {
                let v = parse_next_arg(args, &mut idx, "--sim-hz")?;
                sim_hz = parse_u32(v, "--sim-hz")?;
            }
            "--net-hz" => {
                let v = parse_next_arg(args, &mut idx, "--net-hz")?;
                net_hz = parse_u32(v, "--net-hz")?;
            }
            "--uplink-cap-mbps" => {
                let v = parse_next_arg(args, &mut idx, "--uplink-cap-mbps")?;
                uplink_cap_mbps = parse_f64(v, "--uplink-cap-mbps")?;
            }
            "--psk-file" => {
                psk_file = Some(parse_next_arg(args, &mut idx, "--psk-file")?.to_string());
            }
            "--seed" => {
                let v = parse_next_arg(args, &mut idx, "--seed")?;
                seed = parse_u64(v, "--seed")?;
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
            "--wire-version" => {
                let v = parse_next_arg(args, &mut idx, "--wire-version")?;
                wire_version = parse_u8(v, "--wire-version")?;
            }
            "--no-repair" => {
                no_repair = true;
            }
            "--side" => {
                side_opt = Some(parse_next_arg(args, &mut idx, "--side")?.to_string());
            }
            "--scenario" => {
                scenario = parse_next_arg(args, &mut idx, "--scenario")?.to_string();
            }
            "--run-index" => {
                let v = parse_next_arg(args, &mut idx, "--run-index")?;
                run_index = parse_u32(v, "--run-index")?;
            }
            "--report" => {
                report = Some(parse_next_arg(args, &mut idx, "--report")?.to_string());
            }
            other => return Err(format!("unknown server flag '{other}'")),
        }
        idx += 1;
    }

    if walkers == 0 {
        return Err("--walkers must be >= 1".to_string());
    }
    if encoder_workers > 8 {
        return Err("--encoder-workers must be in 0..=8".to_string());
    }
    if sim_hz == 0 || net_hz == 0 {
        return Err("--sim-hz and --net-hz must be >= 1".to_string());
    }
    if wire_version != 2 {
        return Err(format!(
            "unsupported --wire-version {wire_version} for server (only wire v2 is supported)"
        ));
    }
    if authority != AuthorityMode::Server {
        return Err(
            "unsupported --authority rollback for server (only --authority server is supported)"
                .to_string(),
        );
    }
    if transport == TransportMode::Edge && edge.is_none() {
        return Err("--transport edge requires --edge <SocketAddr>".to_string());
    }

    let side = side_opt.unwrap_or_else(|| {
        if transport == TransportMode::Edge || encoder_workers > 0 {
            String::from("B")
        } else {
            String::from("A")
        }
    });

    Ok(ServerArgs {
        authority,
        transport,
        walkers,
        encoder_workers,
        bind,
        edge,
        sim_hz,
        net_hz,
        uplink_cap_mbps,
        psk_file,
        seed,
        duration_s,
        warmup_s,
        so_rcvbuf,
        so_sndbuf,
        wire_version,
        no_repair,
        side,
        scenario,
        run_index,
        report,
    })
}

fn build_arena_world(walkers: usize, seed: u64) -> Result<(World, Vec<EntityId>), String> {
    let mut doc = SceneDoc::new("netbench_arena");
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
                    half_extents: [1200.0, 0.5, 1200.0],
                    radius: 0.0,
                    half_height: 0.0,
                    solid: true,
                }),
                ..ComponentSet::default()
            },
        },
    );

    let mut rng = Pcg32::from_seed(seed ^ 0xA1E4_0001);
    for ob_idx in 0..24usize {
        let angle = (ob_idx as f32) * std::f32::consts::TAU / 24.0;
        let radius = 45.0 + (ob_idx % 4) as f32 * 95.0;
        let ox = radius * angle.cos();
        let oz = radius * angle.sin();
        doc.entities.insert(
            format!("obstacle_{ob_idx:02}"),
            EntityRecord {
                parent: None,
                tags: Vec::new(),
                components: ComponentSet {
                    transform: Some(TransformDoc {
                        pos: [ox, 1.5, oz],
                        rot: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    }),
                    collider: Some(ColliderDoc {
                        shape: ShapeKind::Box,
                        half_extents: [4.0, 1.5, 4.0],
                        radius: 0.0,
                        half_height: 0.0,
                        solid: true,
                    }),
                    ..ComponentSet::default()
                },
            },
        );
    }

    for tz_idx in 0..4usize {
        let angle = (tz_idx as f32) * std::f32::consts::FRAC_PI_2;
        let tx = 80.0 * angle.cos();
        let tz = 80.0 * angle.sin();
        doc.entities.insert(
            format!("zone_{tz_idx:02}"),
            EntityRecord {
                parent: None,
                tags: Vec::new(),
                components: ComponentSet {
                    transform: Some(TransformDoc {
                        pos: [tx, 1.0, tz],
                        rot: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    }),
                    collider: Some(ColliderDoc {
                        shape: ShapeKind::Box,
                        half_extents: [12.0, 2.0, 12.0],
                        radius: 0.0,
                        half_height: 0.0,
                        solid: false,
                    }),
                    trigger: Some(TriggerDoc {
                        half_extents: [12.0, 2.0, 12.0],
                        event_tag: format!("zone_enter_{tz_idx}"),
                    }),
                    ..ComponentSet::default()
                },
            },
        );
    }

    for idx in 0..walkers {
        let band = idx % 3;
        let radius = match band {
            0 => 18.0 + (idx as f32) * 0.45,
            1 => 145.0 + (idx as f32) * 0.85,
            _ => 380.0 + (idx as f32) * 1.9,
        }
        .min(920.0);
        let angle = (idx as f32) * 0.618_033_9 * std::f32::consts::TAU;
        let jitter = (rng.next_f32() - 0.5) * 4.0;
        let x = radius * angle.cos() + jitter;
        let z = radius * angle.sin() - jitter;
        doc.entities.insert(
            format!("walker_{idx:04}"),
            EntityRecord {
                parent: None,
                tags: Vec::new(),
                components: ComponentSet {
                    transform: Some(TransformDoc {
                        pos: [x, 0.901, z],
                        rot: [0.0, 0.0, 0.0, 1.0],
                        scale: [1.0, 1.0, 1.0],
                    }),
                    collider: Some(ColliderDoc {
                        shape: ShapeKind::Capsule,
                        half_extents: [0.0, 0.0, 0.0],
                        radius: 0.35,
                        half_height: 0.9,
                        solid: true,
                    }),
                    character: Some(CharacterDoc {
                        move_speed: 4.5,
                        jump_speed: 5.0,
                        gravity: 9.81,
                        radius: 0.35,
                        half_height: 0.9,
                        step_height: 0.3,
                    }),
                    ..ComponentSet::default()
                },
            },
        );
    }

    let world = World::from_scene(&doc).map_err(|e| format!("failed to build arena world: {e:?}"))?;
    let mut ids = Vec::with_capacity(walkers);
    for idx in 0..walkers {
        let key = format!("walker_{idx:04}");
        let entity = world
            .entity_by_key(&key)
            .ok_or_else(|| format!("missing walker entity {key}"))?;
        ids.push(entity);
    }
    Ok((world, ids))
}

fn extract_snapshot_bodies(snapshot: &WorldSnapshot) -> Vec<(u16, BodyStateSample)> {
    let world = snapshot.world();
    let chars = world.column::<CharacterComponent>();
    let transforms = world.column::<Transform3D>();
    let velocities = world.column::<Velocity3D>();
    let runtimes = world.column::<CharacterRuntime>();
    let intents = world.body_intents();

    let mut bodies = Vec::new();
    for (idx, _ch) in chars.iter() {
        let Some(tr) = transforms.get(idx) else {
            continue;
        };
        let Ok(body_id) = u16::try_from(idx) else {
            continue;
        };
        let vel = velocities.get(idx).map_or(Vec3::ZERO, |v| v.lin);
        let grounded = runtimes.get(idx).is_some_and(|rt| rt.grounded);
        let aim = intents.get(idx).map_or([0.0, 0.0], |bi| bi.aim_yaw_pitch);
        bodies.push((
            body_id,
            BodyStateSample {
                x: tr.pos.x,
                y: tr.pos.y,
                z: tr.pos.z,
                vx: vel.x,
                vz: vel.z,
                yaw: aim[0],
                pitch: aim[1],
                grounded,
            },
        ));
    }
    bodies
}

fn oldest_repairable_tick(
    hist: &PublicationHistory128,
    ack_hdr: &DownlinkRepairHeader,
) -> Option<u32> {
    for k in (0..32u32).rev() {
        let Some(t) = ack_hdr.ack_tick.checked_sub(1 + k) else {
            continue;
        };
        if t >= 1
            && ((ack_hdr.ack_mask >> k) & 1) == 0
            && matches!(
                hist.request_from_received(t, ack_hdr.parts_mask),
                RepairOutcome::Parts(_)
            )
        {
            return Some(t);
        }
    }
    None
}

struct PendingOracleSnapshot {
    net_tick: u32,
    bodies: Vec<(u16, BodyStateSample)>,
    by_id: BTreeMap<u16, BodyStateSample>,
}

struct DirectRepairOutcome {
    repairs_served: u64,
    send_errors: u64,
    tx_bytes: u64,
    tx_dgrams: u64,
}

fn flush_direct_repairs(
    transport: &mut UdpV2Transport,
    peer_pending_repairs: &mut Vec<(u32, Vec<u8>)>,
    in_measure: bool,
    peer_tx_bytes_post: &mut BTreeMap<u32, u64>,
) -> DirectRepairOutcome {
    let mut out = DirectRepairOutcome {
        repairs_served: 0,
        send_errors: 0,
        tx_bytes: 0,
        tx_dgrams: 0,
    };
    for (conn_id, enc) in peer_pending_repairs.drain(..) {
        let sent = transport.send_to_peer(conn_id, V2PacketKind::RepairData, &enc);
        if sent.err.is_some() {
            out.send_errors += 1;
        } else {
            out.repairs_served += 1;
            if in_measure {
                out.tx_bytes += sent.bytes_sent as u64;
                out.tx_dgrams += 1;
                *peer_tx_bytes_post.entry(conn_id).or_insert(0) += sent.bytes_sent as u64;
            }
        }
    }
    out
}

struct DirectIngestCtx<'a> {
    transport: &'a mut UdpV2Transport,
    peek_buf: &'a mut [u8],
    received: &'a mut Vec<ReceivedDatagram>,
    psk: &'a [u8; 32],
    salt: &'a [u8; 16],
    edge_key: &'a [u8; 32],
    world: &'a World,
    walker_ids: &'a [EntityId],
    pool: &'a EncoderPool,
    admitted_peers: &'a mut BTreeSet<u32>,
    peer_latest_input: &'a mut BTreeMap<u32, CompactInput8B>,
    peer_last_send_us: &'a mut BTreeMap<u32, (u64, Instant)>,
    peer_s2c_keys: &'a mut BTreeMap<u32, [u8; 32]>,
    peer_bundle_history: &'a mut BTreeMap<u32, PublicationHistory128>,
    peer_last_repair_sent: &'a mut BTreeMap<(u32, u32), u32>,
    peer_pending_repairs: &'a mut Vec<(u32, Vec<u8>)>,
    peer_tx_bytes_post: &'a mut BTreeMap<u32, u64>,
    tamper_rejected: &'a mut u64,
    recv_errors: &'a mut u64,
    rx_dgrams_total: &'a mut u64,
    rx_bytes_total: &'a mut u64,
    forged_inputs_accepted: &'a mut u64,
    forged_batches_rejected: &'a mut u64,
    repairs_served: &'a mut u64,
    send_errors: &'a mut u64,
    tx_bytes_total: &'a mut u64,
    tx_dgrams_total: &'a mut u64,
    no_repair: bool,
    net_tick: u32,
}

fn ingest_direct_packets(ctx: &mut DirectIngestCtx<'_>, in_measure: bool) {
    if let Ok((n, from)) = ctx.transport.socket.peek_from(ctx.peek_buf) {
        if n <= MAX_DATAGRAM_LEN {
            if let Ok((_, conn_id)) = peek_v2_conn_id(&ctx.peek_buf[..n]) {
                if ctx.transport.peer(conn_id).is_none() {
                    let keys = SessionKeys::from_psk(ctx.psk, ctx.salt, conn_id);
                    let mut probe_win = PacketNumberWindow::new();
                    let mut probe_plain = Vec::new();
                    if open_v2_datagram(
                        &ctx.peek_buf[..n],
                        NonceDirection::ClientToServer,
                        &keys.c2s,
                        &mut probe_win,
                        &mut probe_plain,
                    )
                    .is_ok()
                    {
                        ctx.transport.register_peer_with_dirs(
                            conn_id,
                            from,
                            keys,
                            NonceDirection::ClientToServer,
                            NonceDirection::HostToEdge,
                        );
                    }
                }
            }
        }
    }

    ctx.received.clear();
    match ctx.transport.poll_recv(ctx.received) {
        Ok(stats) => {
            *ctx.tamper_rejected += stats.auth_failed;
            if in_measure {
                *ctx.rx_dgrams_total += stats.received;
            }
        }
        Err(_) => {
            *ctx.recv_errors += 1;
        }
    }

    for dgram in ctx.received.iter() {
        if in_measure {
            *ctx.rx_bytes_total += (dgram.payload.len() + 24) as u64;
        }
        if ctx.admitted_peers.insert(dgram.conn_id) {
            let keys = derive_session_keys(ctx.psk, dgram.conn_id);
            let walker_slot =
                ((dgram.conn_id.saturating_sub(CLIENT_CONN_ID_BASE)) as usize) % ctx.walker_ids.len();
            let obs_pos = ctx
                .world
                .column::<Transform3D>()
                .get(ctx.walker_ids[walker_slot].index())
                .map_or([0.0, 1.0, 0.0], |t| [t.pos.x, t.pos.y, t.pos.z]);
            ctx.peer_s2c_keys.insert(dgram.conn_id, keys.s2c);
            ctx.pool
                .register_recipient(EncoderRecipient::new(dgram.conn_id, obs_pos, keys.s2c));
        }
        match dgram.header.kind {
            V2PacketKind::Input => {
                if let Some((_client_tick, send_us, sample)) =
                    parse_client_input_payload(&dgram.payload)
                {
                    ctx.peer_latest_input.insert(dgram.conn_id, sample);
                    ctx.peer_last_send_us
                        .insert(dgram.conn_id, (send_us, Instant::now()));
                }
            }
            V2PacketKind::Ack => {
                if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&dgram.payload) {
                    ctx.pool
                        .ack_recipient(dgram.conn_id, ack_hdr.ack_tick, ack_hdr.ack_mask);
                    if !ctx.no_repair {
                        if let Some(hist) = ctx.peer_bundle_history.get(&dgram.conn_id) {
                            if let Some(rtick) = oldest_repairable_tick(hist, &ack_hdr) {
                                queue_peer_bundle_repair(
                                    ctx.peer_bundle_history,
                                    ctx.peer_last_repair_sent,
                                    ctx.net_tick,
                                    dgram.conn_id,
                                    rtick,
                                    ack_hdr.parts_mask,
                                    ctx.peer_pending_repairs,
                                );
                            }
                        }
                    }
                }
            }
            V2PacketKind::RepairReq => {
                if !ctx.no_repair {
                    if let Ok(req) = RepairReqPayload::decode(&dgram.payload) {
                        for entry in req.entries.into_iter().take(8) {
                            queue_peer_bundle_repair(
                                ctx.peer_bundle_history,
                                ctx.peer_last_repair_sent,
                                ctx.net_tick,
                                dgram.conn_id,
                                entry.tick,
                                entry.held_parts_mask,
                                ctx.peer_pending_repairs,
                            );
                        }
                    }
                }
            }
            V2PacketKind::Control => {
                if dgram.payload.len() >= 4 && dgram.payload[0..4] == FORGED_BATCH_REQ_MAGIC {
                    let accepted = match SealedInputBatch::decode(&dgram.payload[4..]) {
                        Ok(batch) => match batch.verify_and_open(ctx.edge_key) {
                            Ok(_) => true,
                            Err(EdgeError::ForgedBatch) | Err(EdgeError::BadFormat) => false,
                        },
                        Err(_) => false,
                    };
                    if accepted {
                        *ctx.forged_inputs_accepted += 1;
                    } else {
                        *ctx.forged_batches_rejected += 1;
                    }
                    let mut ack_msg = Vec::with_capacity(5);
                    ack_msg.extend_from_slice(&FORGED_BATCH_ACK_MAGIC);
                    ack_msg.push(u8::from(!accepted));
                    let _ =
                        ctx.transport
                            .send_to_peer(dgram.conn_id, V2PacketKind::Control, &ack_msg);
                }
            }
            _ => {}
        }
    }

    if !ctx.no_repair && !ctx.peer_pending_repairs.is_empty() {
        let res = flush_direct_repairs(
            ctx.transport,
            ctx.peer_pending_repairs,
            in_measure,
            ctx.peer_tx_bytes_post,
        );
        *ctx.repairs_served += res.repairs_served;
        *ctx.send_errors += res.send_errors;
        *ctx.tx_bytes_total += res.tx_bytes;
        *ctx.tx_dgrams_total += res.tx_dgrams;
    }
}

fn queue_peer_bundle_repair(
    peer_bundle_history: &BTreeMap<u32, PublicationHistory128>,
    peer_last_repair_sent: &mut BTreeMap<(u32, u32), u32>,
    current_net_tick: u32,
    conn_id: u32,
    tick: u32,
    held_parts_mask: u64,
    pending_repairs: &mut Vec<(u32, Vec<u8>)>,
) {
    if peer_last_repair_sent
        .get(&(conn_id, tick))
        .is_some_and(|&sent_at| current_net_tick.saturating_sub(sent_at) < 4)
    {
        return;
    }
    let Some(hist) = peer_bundle_history.get(&conn_id) else {
        return;
    };
    let RepairOutcome::Parts(parts) = hist.request_from_received(tick, held_parts_mask) else {
        return;
    };
    let Some(data) = parts.into_iter().next() else {
        return;
    };
    if data.len() > REPAIR_DATA_MAX_BODY_LEN {
        return;
    }
    let msg = RepairDataPayload {
        tick,
        part_idx: 0,
        total_parts: 1,
        data,
    };
    let mut enc = Vec::new();
    if msg.encode(&mut enc).is_ok() {
        peer_last_repair_sent.insert((conn_id, tick), current_net_tick);
        pending_repairs.push((conn_id, enc));
    }
}

fn build_keyframe_payload(
    kf_tick: u32,
    bodies: &[(u16, BodyStateSample)],
    chunk_cursor: &mut usize,
) -> Option<(Vec<u8>, [u8; 32])> {
    if bodies.is_empty() {
        return None;
    }
    let chunk_size = 64usize;
    let chunk_count = bodies.len().div_ceil(chunk_size).max(1);
    let chunk_idx = *chunk_cursor % chunk_count;
    *chunk_cursor = chunk_cursor.wrapping_add(1);
    let start = chunk_idx * chunk_size;
    let end = (start + chunk_size).min(bodies.len());
    let dg = Codec4Datagram {
        bodies: bodies[start..end].to_vec(),
        occupancy: Vec::new(),
    };
    let mut c4_bytes = Vec::new();
    dg.encode(&mut c4_bytes).ok()?;
    let decoded = Codec4Datagram::decode(&c4_bytes).ok()?;
    let expected_digest = compute_keyframe_digest(&decoded.bodies);
    let mut out = Vec::with_capacity(8 + c4_bytes.len());
    out.extend_from_slice(&KEYFRAME_MAGIC);
    out.extend_from_slice(&kf_tick.to_le_bytes());
    out.extend_from_slice(&c4_bytes);
    if out.len() > strata_net::wire_v2::V2_MAX_PLAINTEXT_LEN {
        return None;
    }
    Some((out, expected_digest))
}

fn select_cycling_oracle_samples(
    bodies: &[(u16, BodyStateSample)],
    cursor: &mut usize,
) -> Vec<(u16, [f32; 3])> {
    if bodies.is_empty() {
        return Vec::new();
    }
    let count = bodies.len().min(MAX_ORACLE_SAMPLES);
    let mut out = Vec::with_capacity(count);
    let start = *cursor % bodies.len();
    for offset in 0..count {
        let idx = (start + offset) % bodies.len();
        let (body_id, sample) = bodies[idx];
        out.push((body_id, [sample.x, sample.y, sample.z]));
    }
    *cursor = cursor.wrapping_add(count);
    out
}

fn parse_client_input_payload(payload: &[u8]) -> Option<(u32, u64, CompactInput8B)> {
    if payload.len() < 16 || payload[0..4] != INPUT_MAGIC {
        return None;
    }
    let client_tick = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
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
    let raw_input = &payload[16..];
    if let Ok(redundant) = RedundantInputDatagram::decode(raw_input) {
        let sample = redundant.samples[0];
        return Some((client_tick, send_us, sample));
    }
    if raw_input.len() >= 8 {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&raw_input[..8]);
        return Some((client_tick, send_us, CompactInput8B::from_bytes(raw)));
    }
    None
}

fn compact_to_body_intent(sample: CompactInput8B, fallback_phase: f32) -> BodyIntent {
    let vx = (f32::from(sample.axes[0]) / 127.0) * 3.5;
    let vz = (f32::from(sample.axes[2]) / 127.0) * 3.5;
    let yaw = (f32::from(sample.axes[1]) / 127.0) * std::f32::consts::PI;
    let use_vx = if vx.abs() < 0.01 && vz.abs() < 0.01 {
        fallback_phase.cos() * 1.4
    } else {
        vx
    };
    let use_vz = if vx.abs() < 0.01 && vz.abs() < 0.01 {
        fallback_phase.sin() * 1.4
    } else {
        vz
    };
    BodyIntent {
        move_xz: [use_vx, use_vz],
        aim_yaw_pitch: [yaw, 0.0],
        jump: (sample.buttons & 0x01) != 0,
        buttons: sample.buttons,
    }
}

struct TokenBucket {
    rate_bytes_per_s: f64,
    burst_bytes: f64,
    tokens: f64,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(cap_mbps: f64) -> Self {
        let rate = (cap_mbps.max(0.05)) * 1_000_000.0 / 8.0;
        let burst = (rate * 0.12).max(16_384.0);
        Self {
            rate_bytes_per_s: rate,
            burst_bytes: burst,
            tokens: burst,
            last_refill: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        self.tokens = (self.tokens + dt * self.rate_bytes_per_s).min(self.burst_bytes);
    }

    fn try_consume(&mut self, bytes: usize) -> bool {
        let need = bytes as f64;
        if self.tokens >= need {
            self.tokens -= need;
            true
        } else {
            false
        }
    }
}

fn run_direct(cfg: &ServerArgs, psk: &[u8; 32]) -> Result<NetbenchReport, String> {
    let salt = derive_run_salt(psk);
    let edge_key = derive_edge_key(psk);
    let (mut world, walker_ids) = build_arena_world(cfg.walkers, cfg.seed)?;

    let (mut transport, readback) = UdpV2Transport::bind(UdpV2Config {
        bind: cfg.bind,
        recv_budget: 4096,
        so_rcvbuf: cfg.so_rcvbuf,
        so_sndbuf: cfg.so_sndbuf,
    })
    .map_err(|e| format!("failed to bind server {}: {e}", cfg.bind))?;

    let pre_reg_count = cfg.walkers.max(512);
    let placeholder: SocketAddr = SocketAddr::from(([0, 0, 0, 0], 0));
    for i in 0..pre_reg_count {
        let conn_id = CLIENT_CONN_ID_BASE + i as u32;
        let keys = SessionKeys::from_psk(psk, &salt, conn_id);
        transport.register_peer_with_dirs(
            conn_id,
            placeholder,
            keys,
            NonceDirection::ClientToServer,
            NonceDirection::HostToEdge,
        );
    }

    let pool = EncoderPool::new(cfg.encoder_workers);
    let mut admitted_peers: BTreeSet<u32> = BTreeSet::new();
    let mut peer_latest_input: BTreeMap<u32, CompactInput8B> = BTreeMap::new();
    let mut peer_last_send_us: BTreeMap<u32, (u64, Instant)> = BTreeMap::new();
    let mut peer_tx_bytes_post: BTreeMap<u32, u64> = BTreeMap::new();
    let mut peer_s2c_keys: BTreeMap<u32, [u8; 32]> = BTreeMap::new();
    let mut peer_bundle_history: BTreeMap<u32, PublicationHistory128> = BTreeMap::new();
    let mut peer_last_repair_sent: BTreeMap<(u32, u32), u32> = BTreeMap::new();
    let mut peer_pending_repairs: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut received = Vec::with_capacity(512);
    let mut peek_buf = [0u8; MAX_DATAGRAM_LEN + 64];

    let sim_dt = Duration::from_secs_f64(1.0 / f64::from(cfg.sim_hz));
    let net_ratio = (cfg.sim_hz / cfg.net_hz).max(1);
    let net_dt_s = 1.0 / (cfg.net_hz as f32);
    let keyframe_period_ticks: u32 = if cfg.duration_s <= 15 { 30 } else { 300 };

    let run_start = Instant::now();
    let warmup_dur = Duration::from_secs(cfg.warmup_s);
    let total_dur = Duration::from_secs(cfg.duration_s);

    let mut next_tick_at = run_start;
    let mut last_idle_rx = run_start;
    let mut sim_tick: u64 = 0;
    let mut net_tick: u32 = 0;

    let mut sim_step_samples: Vec<f64> = Vec::new();
    let mut encode_samples: Vec<f64> = Vec::new();
    let mut send_samples: Vec<f64> = Vec::new();
    let mut tick_total_samples: Vec<f64> = Vec::new();
    let mut recv_busy_s = 0.0f64;
    let mut sim_busy_s = 0.0f64;
    let mut enc_busy_s = 0.0f64;
    let mut send_busy_s = 0.0f64;

    let mut tx_bytes_total = 0u64;
    let mut rx_bytes_total = 0u64;
    let mut tx_dgrams_total = 0u64;
    let mut rx_dgrams_total = 0u64;
    let mut max_datagram_bytes = 0usize;
    let mut send_errors = 0u64;
    let mut recv_errors = 0u64;
    let mut tamper_rejected = 0u64;
    let mut forged_batches_rejected = 0u64;
    let mut forged_inputs_accepted = 0u64;
    let mut repairs_served = 0u64;
    let mut keyframe_hash_mismatches = 0u64;
    let mut ticks_stepped_post = 0u64;
    let mut ticks_published_post = 0u64;
    let mut kf_chunk_cursor = 0usize;
    let mut oracle_cursor = 0usize;
    let mut latest_kf_meta: Option<(u32, [u8; 32])> = None;
    let mut pending_kf_broadcast: Option<(Vec<u8>, usize)> = None;
    let mut pending_oracle_snap: Option<PendingOracleSnapshot> = None;

    while run_start.elapsed() < total_dur {
        let now = Instant::now();
        if now < next_tick_at {
            let min_idle_gap = if cfg.walkers <= 128 {
                Duration::from_micros(450)
            } else {
                Duration::from_micros(800)
            };
            if now.saturating_duration_since(last_idle_rx) >= min_idle_gap {
                last_idle_rx = now;
                let idle_measure = now.saturating_duration_since(run_start) >= warmup_dur;
                let t_idle_rx = Instant::now();
                let mut ctx = DirectIngestCtx {
                    transport: &mut transport,
                    peek_buf: &mut peek_buf,
                    received: &mut received,
                    psk,
                    salt: &salt,
                    edge_key: &edge_key,
                    world: &world,
                    walker_ids: &walker_ids,
                    pool: &pool,
                    admitted_peers: &mut admitted_peers,
                    peer_latest_input: &mut peer_latest_input,
                    peer_last_send_us: &mut peer_last_send_us,
                    peer_s2c_keys: &mut peer_s2c_keys,
                    peer_bundle_history: &mut peer_bundle_history,
                    peer_last_repair_sent: &mut peer_last_repair_sent,
                    peer_pending_repairs: &mut peer_pending_repairs,
                    peer_tx_bytes_post: &mut peer_tx_bytes_post,
                    tamper_rejected: &mut tamper_rejected,
                    recv_errors: &mut recv_errors,
                    rx_dgrams_total: &mut rx_dgrams_total,
                    rx_bytes_total: &mut rx_bytes_total,
                    forged_inputs_accepted: &mut forged_inputs_accepted,
                    forged_batches_rejected: &mut forged_batches_rejected,
                    repairs_served: &mut repairs_served,
                    send_errors: &mut send_errors,
                    tx_bytes_total: &mut tx_bytes_total,
                    tx_dgrams_total: &mut tx_dgrams_total,
                    no_repair: cfg.no_repair,
                    net_tick,
                };
                ingest_direct_packets(&mut ctx, idle_measure);
                if idle_measure {
                    recv_busy_s += t_idle_rx.elapsed().as_secs_f64();
                }
            }
            let after_rx = Instant::now();
            if after_rx < next_tick_at {
                let sleep_for = next_tick_at.saturating_duration_since(after_rx);
                let max_sleep = if cfg.walkers <= 128 {
                    Duration::from_micros(450)
                } else {
                    Duration::from_micros(600)
                };
                if sleep_for > Duration::from_micros(120) {
                    std::thread::sleep((sleep_for - Duration::from_micros(80)).min(max_sleep));
                } else {
                    std::thread::yield_now();
                }
            }
            continue;
        }
        next_tick_at += sim_dt;
        if next_tick_at + sim_dt * 4 < Instant::now() {
            next_tick_at = Instant::now() + sim_dt;
        }

        let in_measure = run_start.elapsed() >= warmup_dur;
        let tick_start = Instant::now();

        let t_recv = Instant::now();
        {
            let mut ctx = DirectIngestCtx {
                transport: &mut transport,
                peek_buf: &mut peek_buf,
                received: &mut received,
                psk,
                salt: &salt,
                edge_key: &edge_key,
                world: &world,
                walker_ids: &walker_ids,
                pool: &pool,
                admitted_peers: &mut admitted_peers,
                peer_latest_input: &mut peer_latest_input,
                peer_last_send_us: &mut peer_last_send_us,
                peer_s2c_keys: &mut peer_s2c_keys,
                peer_bundle_history: &mut peer_bundle_history,
                peer_last_repair_sent: &mut peer_last_repair_sent,
                peer_pending_repairs: &mut peer_pending_repairs,
                peer_tx_bytes_post: &mut peer_tx_bytes_post,
                tamper_rejected: &mut tamper_rejected,
                recv_errors: &mut recv_errors,
                rx_dgrams_total: &mut rx_dgrams_total,
                rx_bytes_total: &mut rx_bytes_total,
                forged_inputs_accepted: &mut forged_inputs_accepted,
                forged_batches_rejected: &mut forged_batches_rejected,
                repairs_served: &mut repairs_served,
                send_errors: &mut send_errors,
                tx_bytes_total: &mut tx_bytes_total,
                tx_dgrams_total: &mut tx_dgrams_total,
                no_repair: cfg.no_repair,
                net_tick,
            };
            ingest_direct_packets(&mut ctx, in_measure);
        }
        let recv_dur_s = t_recv.elapsed().as_secs_f64();

        let t_sim = Instant::now();
        sim_tick = sim_tick.saturating_add(1);
        let mut inputs = TickInputs::new();
        let phase_base = (sim_tick as f32) * 0.015;
        for (idx, &entity) in walker_ids.iter().enumerate() {
            let conn_id = CLIENT_CONN_ID_BASE + idx as u32;
            let phase = phase_base + (idx as f32) * 0.13;
            let intent = if let Some(&sample) = peer_latest_input.get(&conn_id) {
                compact_to_body_intent(sample, phase)
            } else {
                BodyIntent {
                    move_xz: [phase.cos() * 1.4, phase.sin() * 1.4],
                    aim_yaw_pitch: [phase.sin() * 0.6, 0.0],
                    jump: false,
                    buttons: 0,
                }
            };
            inputs = inputs.with_body_intent(entity, intent);
        }
        world
            .step(&inputs)
            .map_err(|e| format!("world step fault at tick {sim_tick}: {e:?}"))?;
        let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;

        let mut enc_ms = 0.0f64;
        let mut snd_ms = 0.0f64;
        let mut oracle_ms = 0.0f64;

        if sim_tick % u64::from(net_ratio) == 0 {
            net_tick = net_tick.saturating_add(1);
            let snap = Arc::new(world.snapshot());
            let bodies = extract_snapshot_bodies(&snap);
            let body_by_id: BTreeMap<u16, BodyStateSample> = bodies.iter().copied().collect();

            for &conn_id in &admitted_peers {
                let walker_slot = ((conn_id.saturating_sub(CLIENT_CONN_ID_BASE)) as usize)
                    % walker_ids.len();
                let b_id = walker_ids[walker_slot].index() as u16;
                if let Some(sample) = body_by_id.get(&b_id) {
                    pool.update_observer(conn_id, [sample.x, sample.y, sample.z]);
                }
            }

            let t_enc = Instant::now();
            let encoded = pool.encode_tick(Arc::clone(&snap), net_tick, net_dt_s);
            enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;

            if !cfg.no_repair {
                let mut plain_scratch = Vec::new();
                for item in &encoded {
                    if let Some(s2c_key) = peer_s2c_keys.get(&item.conn_id) {
                        let mut scratch_win = PacketNumberWindow::new();
                        if open_v2_datagram(
                            &item.datagram,
                            NonceDirection::ServerToClient,
                            s2c_key,
                            &mut scratch_win,
                            &mut plain_scratch,
                        )
                        .is_ok()
                        {
                            peer_bundle_history
                                .entry(item.conn_id)
                                .or_default()
                                .record_tick(net_tick, vec![plain_scratch.clone()]);
                        }
                    }
                }
            }

            let t_snd = Instant::now();
            let send_refs: Vec<(u32, &[u8])> = encoded
                .iter()
                .map(|item| (item.conn_id, item.datagram.as_slice()))
                .collect();
            let outcomes = transport.send_sealed_batch(&send_refs);
            for (item, outcome) in encoded.iter().zip(outcomes.iter()) {
                if item.datagram.len() > max_datagram_bytes {
                    max_datagram_bytes = item.datagram.len();
                }
                if outcome.err.is_some() {
                    send_errors += 1;
                } else if in_measure {
                    let b = outcome.bytes_sent as u64;
                    tx_bytes_total += b;
                    tx_dgrams_total += 1;
                    *peer_tx_bytes_post.entry(item.conn_id).or_insert(0) += b;
                }
            }

            if !cfg.no_repair {
                if net_tick % 64 == 0 {
                    let keep_since = net_tick.saturating_sub(128);
                    peer_last_repair_sent.retain(|&(_, rt), _| rt >= keep_since);
                }
                let res = flush_direct_repairs(
                    &mut transport,
                    &mut peer_pending_repairs,
                    in_measure,
                    &mut peer_tx_bytes_post,
                );
                repairs_served += res.repairs_served;
                send_errors += res.send_errors;
                tx_bytes_total += res.tx_bytes;
                tx_dgrams_total += res.tx_dgrams;
            }

            if (net_tick == 4 || net_tick % keyframe_period_ticks == 0) && !admitted_peers.is_empty()
            {
                if snap.world().state_hash() != world.state_hash() {
                    keyframe_hash_mismatches += 1;
                }
                if let Some((kf_payload, expected_kf_digest)) =
                    build_keyframe_payload(net_tick, &bodies, &mut kf_chunk_cursor)
                {
                    latest_kf_meta = Some((net_tick, expected_kf_digest));
                    pending_kf_broadcast = Some((kf_payload, 0));
                }
            }

            if let Some((kf_payload, mut cursor)) = pending_kf_broadcast.take() {
                if !admitted_peers.is_empty() {
                    let batch_limit = 64usize;
                    let mut sent_this_tick = 0usize;
                    for &conn_id in admitted_peers.iter().skip(cursor) {
                        let outcome =
                            transport.send_to_peer(conn_id, V2PacketKind::Keyframe, &kf_payload);
                        if outcome.err.is_some() {
                            send_errors += 1;
                        } else if in_measure {
                            tx_bytes_total += outcome.bytes_sent as u64;
                            tx_dgrams_total += 1;
                            *peer_tx_bytes_post.entry(conn_id).or_insert(0) +=
                                outcome.bytes_sent as u64;
                        }
                        cursor += 1;
                        sent_this_tick += 1;
                        if sent_this_tick >= batch_limit {
                            break;
                        }
                    }
                    if cursor < admitted_peers.len() {
                        pending_kf_broadcast = Some((kf_payload, cursor));
                    }
                }
            }

            snd_ms = t_snd.elapsed().as_secs_f64() * 1000.0;

            if in_measure {
                ticks_published_post += 1;
            }
            if net_tick % 15 == 7 && !admitted_peers.is_empty() {
                pending_oracle_snap = Some(PendingOracleSnapshot {
                    net_tick,
                    bodies,
                    by_id: body_by_id,
                });
            }
        }

        if (net_ratio == 1 || sim_tick % u64::from(net_ratio) == 1) && pending_oracle_snap.is_some()
        {
            if let Some(orc) = pending_oracle_snap.take() {
                if !admitted_peers.is_empty() {
                    let oracle_t0 = Instant::now();
                    let (kf_tick, expected_kf_digest) = latest_kf_meta.unwrap_or((0, [0u8; 32]));
                    let oracle_samples =
                        select_cycling_oracle_samples(&orc.bodies, &mut oracle_cursor);
                    let oracle = OraclePayload {
                        oracle_net_tick: orc.net_tick,
                        kf_tick,
                        expected_kf_digest,
                        samples: oracle_samples,
                    };
                    for &conn_id in &admitted_peers {
                        let echo_us =
                            peer_last_send_us.remove(&conn_id).map_or(0, |(ts, rx_at)| {
                                ts.saturating_add(rx_at.elapsed().as_micros() as u64)
                            });
                        let walker_slot = ((conn_id.saturating_sub(CLIENT_CONN_ID_BASE)) as usize)
                            % walker_ids.len();
                        let obs_id = walker_ids[walker_slot].index() as u16;
                        let obs_pos = orc
                            .by_id
                            .get(&obs_id)
                            .map_or([0.0, 1.0, 0.0], |s| [s.x, s.y, s.z]);
                        let pong = encode_control_pong(echo_us, obs_pos, Some(&oracle));
                        let outcome = transport.send_to_peer(conn_id, V2PacketKind::Control, &pong);
                        if outcome.err.is_some() {
                            send_errors += 1;
                        }
                    }
                    oracle_ms = oracle_t0.elapsed().as_secs_f64() * 1000.0;
                }
            }
        }

        let total_ms = (tick_start.elapsed().as_secs_f64() * 1000.0 - oracle_ms).max(0.0);
        if in_measure {
            ticks_stepped_post += 1;
            sim_step_samples.push(sim_ms);
            if enc_ms > 0.0 {
                encode_samples.push(enc_ms);
            }
            if snd_ms > 0.0 {
                send_samples.push(snd_ms);
            }
            tick_total_samples.push(total_ms);
            recv_busy_s += recv_dur_s;
            sim_busy_s += sim_ms / 1000.0;
            enc_busy_s += enc_ms / 1000.0;
            send_busy_s += snd_ms / 1000.0;
        }
    }

    let drain_start = Instant::now();
    while drain_start.elapsed() < Duration::from_millis(350) {
        received.clear();
        if let Ok(stats) = transport.poll_recv(&mut received) {
            tamper_rejected += stats.auth_failed;
        }
        for dgram in &received {
            match dgram.header.kind {
                V2PacketKind::Control
                    if dgram.payload.len() >= 4
                        && dgram.payload[0..4] == FORGED_BATCH_REQ_MAGIC =>
                {
                    let accepted = match SealedInputBatch::decode(&dgram.payload[4..]) {
                        Ok(batch) => batch.verify_and_open(&edge_key).is_ok(),
                        Err(_) => false,
                    };
                    if accepted {
                        forged_inputs_accepted += 1;
                    } else {
                        forged_batches_rejected += 1;
                    }
                    let mut ack_msg = Vec::with_capacity(5);
                    ack_msg.extend_from_slice(&FORGED_BATCH_ACK_MAGIC);
                    ack_msg.push(u8::from(!accepted));
                    let _ = transport.send_to_peer(dgram.conn_id, V2PacketKind::Control, &ack_msg);
                }
                V2PacketKind::Ack if !cfg.no_repair => {
                    if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&dgram.payload) {
                        if let Some(hist) = peer_bundle_history.get(&dgram.conn_id) {
                            if let Some(rtick) = oldest_repairable_tick(hist, &ack_hdr) {
                                queue_peer_bundle_repair(
                                    &peer_bundle_history,
                                    &mut peer_last_repair_sent,
                                    net_tick.saturating_add(10),
                                    dgram.conn_id,
                                    rtick,
                                    ack_hdr.parts_mask,
                                    &mut peer_pending_repairs,
                                );
                            }
                        }
                    }
                }
                V2PacketKind::RepairReq if !cfg.no_repair => {
                    if let Ok(req) = RepairReqPayload::decode(&dgram.payload) {
                        for entry in req.entries.into_iter().take(8) {
                            queue_peer_bundle_repair(
                                &peer_bundle_history,
                                &mut peer_last_repair_sent,
                                net_tick.saturating_add(10),
                                dgram.conn_id,
                                entry.tick,
                                entry.held_parts_mask,
                                &mut peer_pending_repairs,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if !cfg.no_repair {
            for (conn_id, enc) in peer_pending_repairs.drain(..) {
                let out = transport.send_to_peer(conn_id, V2PacketKind::RepairData, &enc);
                if out.err.is_none() {
                    repairs_served += 1;
                }
            }
        }
        std::thread::sleep(Duration::from_micros(500));
    }

    let measure_s = cfg.duration_s.saturating_sub(cfg.warmup_s).max(1) as f64;
    let sim_busy_pct = (sim_busy_s / measure_s) * 100.0;
    let enc_worker_div = cfg.encoder_workers.max(1) as f64;
    let enc_wall_pct = (enc_busy_s / measure_s) * 100.0;
    let enc_busy_max_pct = enc_wall_pct;
    let enc_busy_mean_pct = enc_wall_pct / enc_worker_div;
    let io_busy_pct = ((recv_busy_s + send_busy_s) / measure_s) * 100.0;
    let cpu_thread_busy_pct = ((sim_busy_s + enc_busy_s + recv_busy_s + send_busy_s) / measure_s) * 100.0;

    let limiter_tag = if sim_busy_s >= enc_busy_s && sim_busy_s >= send_busy_s && sim_busy_s >= recv_busy_s {
        "sim_core"
    } else if enc_busy_s >= send_busy_s && enc_busy_s >= recv_busy_s {
        "encoder"
    } else if send_busy_s >= recv_busy_s {
        "socket_send"
    } else {
        "socket_recv"
    };

    let mut per_client_kbps: Vec<f64> = peer_tx_bytes_post
        .values()
        .map(|&b| (b as f64) / 1000.0 / measure_s)
        .collect();
    per_client_kbps.sort_by(|a, b| a.total_cmp(b));
    let dl_median = median_f64(&per_client_kbps);
    let dl_p99 = percentile_sorted(&per_client_kbps, 0.99);

    let sim_stats = StatsMs::from_samples(&sim_step_samples);
    let enc_stats = StatsMs::from_samples(&encode_samples);
    let snd_stats = StatsMs::from_samples(&send_samples);
    let tot_stats = StatsMs::from_samples(&tick_total_samples);

    let mut report = NetbenchReport::new(
        "server",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        cfg.duration_s,
        cfg.warmup_s,
    );
    report.question1_limiter.sim_busy_pct = sim_busy_pct;
    report.question1_limiter.encoder_busy_mean_pct = enc_busy_mean_pct;
    report.question1_limiter.encoder_busy_max_pct = enc_busy_max_pct;
    report.question1_limiter.io_busy_pct = io_busy_pct;
    report.question1_limiter.cpu_thread_busy_pct = cpu_thread_busy_pct;
    report.question1_limiter.limiter_tag = limiter_tag.to_string();

    report.question2_tuning.so_rcvbuf_requested = readback.requested_rcvbuf;
    report.question2_tuning.so_rcvbuf_actual = readback.actual_rcvbuf;
    report.question2_tuning.so_sndbuf_requested = readback.requested_sndbuf;
    report.question2_tuning.so_sndbuf_actual = readback.actual_sndbuf;
    report.question2_tuning.pacing_mode = format!(
        "direct-{:?}-{}hz-sim-{}hz-net",
        cfg.authority, cfg.sim_hz, cfg.net_hz
    );
    report.question2_tuning.worker_count = cfg.encoder_workers;
    report.question2_tuning.wire_version = cfg.wire_version;
    report.question2_tuning.repair_enabled = !cfg.no_repair;

    report.question3_limits.tx_bytes_per_s = (tx_bytes_total as f64) / measure_s;
    report.question3_limits.rx_bytes_per_s = (rx_bytes_total as f64) / measure_s;
    report.question3_limits.tx_datagrams_per_s = (tx_dgrams_total as f64) / measure_s;
    report.question3_limits.rx_datagrams_per_s = (rx_dgrams_total as f64) / measure_s;
    report.question3_limits.max_datagram_bytes = max_datagram_bytes;
    report.question3_limits.ops_per_s =
        (ticks_stepped_post as f64 * cfg.walkers as f64) / measure_s;

    report.question4_errors.send_errors = send_errors;
    report.question4_errors.recv_errors = recv_errors;
    report.question4_errors.aead_clean_failures = 0;
    report.question4_errors.tamper_rejected = tamper_rejected;
    report.question4_errors.forged_batches_rejected = forged_batches_rejected;
    report.question4_errors.forged_inputs_accepted = forged_inputs_accepted;
    report.question4_errors.keyframe_hash_mismatches = keyframe_hash_mismatches;
    report.question4_errors.repairs_served = repairs_served;

    report.question6_assumptions.per_client_downlink_kbps_median = dl_median;
    report.question6_assumptions.per_client_downlink_kbps_p99 = dl_p99;
    report.question6_assumptions.sim_share_of_tick_pct = if tot_stats.mean > 0.0 {
        (sim_stats.mean / tot_stats.mean) * 100.0
    } else {
        0.0
    };
    report.question6_assumptions.notes.push(format!(
        "direct transport walkers={} admitted_peers={} encoder_workers={}",
        cfg.walkers,
        admitted_peers.len(),
        cfg.encoder_workers
    ));
    report.question6_assumptions.notes.push(
        "encoder_busy_max_pct reports parallel encode_tick wall time as % of measurement window (upper bound on slowest worker); encoder_busy_mean_pct divides wall time by worker_count (lower-bound per-worker mean)".to_string(),
    );
    report.question6_assumptions.notes.push(
        "out-of-band Control pong oracle verification metadata (~177 B at 2 Hz) is excluded from both game downlink bandwidth accounting and server_tick_total_ms".to_string(),
    );

    report.question7_happened.datagrams_sent = tx_dgrams_total;
    report.question7_happened.datagrams_received = rx_dgrams_total;
    report.question7_happened.ticks_stepped = ticks_stepped_post;
    report.question7_happened.ticks_published = ticks_published_post;
    report.question7_happened.encoded_bytes_consumed = tx_bytes_total;
    report.question7_happened.snapshot_clone_count = pool.snapshot_clone_count();

    report.timing.sim_core_step_ms = sim_stats;
    report.timing.encode_ms = enc_stats;
    report.timing.send_ms = snd_stats;
    report.timing.server_tick_total_ms = tot_stats;

    Ok(report)
}

fn run_edge_host(cfg: &ServerArgs, psk: &[u8; 32]) -> Result<NetbenchReport, String> {
    let edge_addr = cfg
        .edge
        .ok_or_else(|| "--transport edge requires --edge".to_string())?;
    let edge_key = derive_edge_key(psk);
    let link_keys = derive_session_keys(psk, HOST_EDGE_CONN_ID);
    let (mut world, walker_ids) = build_arena_world(cfg.walkers, cfg.seed)?;

    let bind_addr = if cfg.bind == edge_addr {
        SocketAddr::from(([0, 0, 0, 0], 0))
    } else {
        cfg.bind
    };
    let socket = UdpSocket::bind(bind_addr)
        .or_else(|_| UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))))
        .map_err(|e| format!("failed to bind host edge socket: {e}"))?;
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("failed to set nonblocking: {e}"))?;
    let (act_rcv, act_snd) = configure_udp_buffers(&socket, cfg.so_rcvbuf, cfg.so_sndbuf);

    let mut rx_window = PacketNumberWindow::new();
    let mut next_tx_pn = 1u64;
    let mut bucket = TokenBucket::new(cfg.uplink_cap_mbps);
    let mut deferred_queue: VecDeque<Vec<u8>> = VecDeque::new();
    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 64];
    let mut plain_buf = Vec::new();
    let mut seat_inputs: BTreeMap<u16, CompactInput8B> = BTreeMap::new();

    let sim_dt = Duration::from_secs_f64(1.0 / f64::from(cfg.sim_hz));
    let net_ratio = (cfg.sim_hz / cfg.net_hz).max(1);
    let keyframe_period_ticks: u32 = if cfg.duration_s <= 15 { 30 } else { 300 };

    let run_start = Instant::now();
    let warmup_dur = Duration::from_secs(cfg.warmup_s);
    let total_dur = Duration::from_secs(cfg.duration_s);
    let mut next_tick_at = run_start;
    let mut sim_tick: u64 = 0;
    let mut net_tick: u32 = 0;
    let mut pub_tick: u32 = 0;
    let mut kf_chunk_cursor = 0usize;
    let mut oracle_cursor = 0usize;
    let mut latest_kf_meta: Option<(u32, [u8; 32])> = None;
    let mut keyframe_hash_mismatches = 0u64;

    let mut sim_step_samples: Vec<f64> = Vec::new();
    let mut encode_samples: Vec<f64> = Vec::new();
    let mut send_samples: Vec<f64> = Vec::new();
    let mut tick_total_samples: Vec<f64> = Vec::new();
    let mut sim_busy_s = 0.0f64;
    let mut enc_busy_s = 0.0f64;
    let mut io_busy_s = 0.0f64;

    let mut tx_bytes_total = 0u64;
    let mut rx_bytes_total = 0u64;
    let mut tx_dgrams_total = 0u64;
    let mut rx_dgrams_total = 0u64;
    let mut deferred_bytes = 0u64;
    let mut max_datagram_bytes = 0usize;
    let mut send_errors = 0u64;
    let mut recv_errors = 0u64;
    let mut aead_clean_failures = 0u64;
    let mut forged_batches_rejected = 0u64;
    let mut forged_inputs_accepted = 0u64;
    let mut ticks_stepped_post = 0u64;
    let mut ticks_published_post = 0u64;

    let mut window_start = Instant::now();
    let mut window_tx_bytes = 0u64;
    let mut uplink_1s_mbps_windows: Vec<f64> = Vec::new();

    let send_or_defer = |dgram: Vec<u8>,
                             bucket: &mut TokenBucket,
                             deferred_queue: &mut VecDeque<Vec<u8>>,
                             in_measure: bool,
                             tx_bytes_total: &mut u64,
                             tx_dgrams_total: &mut u64,
                             window_tx_bytes: &mut u64,
                             deferred_bytes: &mut u64,
                             max_datagram_bytes: &mut usize,
                             send_errors: &mut u64| {
        if dgram.len() > *max_datagram_bytes {
            *max_datagram_bytes = dgram.len();
        }
        bucket.refill(Instant::now());
        if deferred_queue.is_empty() && bucket.try_consume(dgram.len()) {
            match socket.send_to(&dgram, edge_addr) {
                Ok(n) => {
                    if in_measure {
                        *tx_bytes_total += n as u64;
                        *tx_dgrams_total += 1;
                        *window_tx_bytes += n as u64;
                    }
                }
                Err(_) => {
                    *send_errors += 1;
                }
            }
        } else {
            if in_measure {
                *deferred_bytes += dgram.len() as u64;
            }
            if deferred_queue.len() < 1024 {
                deferred_queue.push_back(dgram);
            }
        }
    };

    while run_start.elapsed() < total_dur {
        let now = Instant::now();
        if now < next_tick_at {
            let sleep_for = next_tick_at.saturating_duration_since(now);
            if sleep_for > Duration::from_micros(400) {
                std::thread::sleep((sleep_for - Duration::from_micros(200)).min(Duration::from_micros(500)));
            }
            continue;
        }
        next_tick_at += sim_dt;
        if next_tick_at + sim_dt * 4 < Instant::now() {
            next_tick_at = Instant::now() + sim_dt;
        }

        let in_measure = run_start.elapsed() >= warmup_dur;
        if in_measure && window_start.elapsed() >= Duration::from_secs(1) {
            let dt = window_start.elapsed().as_secs_f64().max(1e-3);
            uplink_1s_mbps_windows.push((window_tx_bytes as f64) * 8.0 / 1_000_000.0 / dt);
            window_tx_bytes = 0;
            window_start = Instant::now();
        } else if !in_measure {
            window_start = Instant::now();
            window_tx_bytes = 0;
        }

        let tick_start = Instant::now();
        let t_io_in = Instant::now();

        if sim_tick % 30 == 0 {
            let mut hello_dgram = Vec::new();
            if seal_v2_datagram(
                V2PacketKind::Control,
                HOST_EDGE_CONN_ID,
                next_tx_pn,
                NonceDirection::HostToEdge,
                &link_keys.h2e,
                &HOST_HELLO_MAGIC,
                &mut hello_dgram,
            )
            .is_ok()
            {
                next_tx_pn = next_tx_pn.saturating_add(1);
                let _ = socket.send_to(&hello_dgram, edge_addr);
            }
        }

        for _ in 0..256 {
            match socket.recv_from(&mut recv_buf) {
                Ok((n, _from)) => {
                    if in_measure {
                        rx_dgrams_total += 1;
                        rx_bytes_total += n as u64;
                    }
                    match open_v2_datagram(
                        &recv_buf[..n],
                        NonceDirection::EdgeToHost,
                        &link_keys.e2h,
                        &mut rx_window,
                        &mut plain_buf,
                    ) {
                        Ok(hdr) => {
                            if hdr.kind == V2PacketKind::Input
                                && plain_buf.len() >= 4
                                && plain_buf[0..4] == HOST_BATCH_MAGIC
                            {
                                match SealedInputBatch::decode(&plain_buf[4..]) {
                                    Ok(batch) => match batch.verify_and_open(&edge_key) {
                                        Ok(entries) => {
                                            for &(seat, sample) in entries {
                                                seat_inputs.insert(seat, sample);
                                            }
                                        }
                                        Err(EdgeError::ForgedBatch) => {
                                            forged_batches_rejected += 1;
                                        }
                                        Err(EdgeError::BadFormat) => {
                                            forged_batches_rejected += 1;
                                        }
                                    },
                                    Err(_) => {
                                        forged_batches_rejected += 1;
                                    }
                                }
                            } else if hdr.kind == V2PacketKind::Control
                                && plain_buf.len() >= 8
                                && plain_buf[0..4] == FORGED_BATCH_REQ_MAGIC
                            {
                                let origin_conn_id = u32::from_le_bytes([
                                    plain_buf[4],
                                    plain_buf[5],
                                    plain_buf[6],
                                    plain_buf[7],
                                ]);
                                let accepted = match SealedInputBatch::decode(&plain_buf[8..]) {
                                    Ok(batch) => batch.verify_and_open(&edge_key).is_ok(),
                                    Err(_) => false,
                                };
                                if accepted {
                                    forged_inputs_accepted += 1;
                                } else {
                                    forged_batches_rejected += 1;
                                }
                                let mut ack = Vec::with_capacity(9);
                                ack.extend_from_slice(&FORGED_BATCH_ACK_MAGIC);
                                ack.extend_from_slice(&origin_conn_id.to_le_bytes());
                                ack.push(u8::from(!accepted));
                                let mut ack_dgram = Vec::new();
                                if seal_v2_datagram(
                                    V2PacketKind::Control,
                                    HOST_EDGE_CONN_ID,
                                    next_tx_pn,
                                    NonceDirection::HostToEdge,
                                    &link_keys.h2e,
                                    &ack,
                                    &mut ack_dgram,
                                )
                                .is_ok()
                                {
                                    next_tx_pn = next_tx_pn.saturating_add(1);
                                    let _ = socket.send_to(&ack_dgram, edge_addr);
                                }
                            }
                        }
                        Err(WireV2Error::AuthFailed) => {
                            aead_clean_failures += 1;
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
        let io_in_s = t_io_in.elapsed().as_secs_f64();

        let t_sim = Instant::now();
        sim_tick = sim_tick.saturating_add(1);
        let mut inputs = TickInputs::new();
        let phase_base = (sim_tick as f32) * 0.015;
        for (idx, &entity) in walker_ids.iter().enumerate() {
            let phase = phase_base + (idx as f32) * 0.13;
            let intent = if let Some(&sample) = seat_inputs.get(&(idx as u16)) {
                compact_to_body_intent(sample, phase)
            } else {
                BodyIntent {
                    move_xz: [phase.cos() * 1.4, phase.sin() * 1.4],
                    aim_yaw_pitch: [phase.sin() * 0.6, 0.0],
                    jump: false,
                    buttons: 0,
                }
            };
            inputs = inputs.with_body_intent(entity, intent);
        }
        world
            .step(&inputs)
            .map_err(|e| format!("world step fault at tick {sim_tick}: {e:?}"))?;
        let sim_ms = t_sim.elapsed().as_secs_f64() * 1000.0;

        let mut enc_ms = 0.0f64;
        let mut snd_ms = 0.0f64;

        let t_drain = Instant::now();
        bucket.refill(Instant::now());
        while let Some(front) = deferred_queue.front() {
            if !bucket.try_consume(front.len()) {
                break;
            }
            if let Some(dgram) = deferred_queue.pop_front() {
                match socket.send_to(&dgram, edge_addr) {
                    Ok(n) => {
                        if in_measure {
                            tx_bytes_total += n as u64;
                            tx_dgrams_total += 1;
                            window_tx_bytes += n as u64;
                        }
                    }
                    Err(_) => {
                        send_errors += 1;
                    }
                }
            }
        }

        if sim_tick % u64::from(net_ratio) == 0 {
            net_tick = net_tick.saturating_add(1);
            let emit_l2 = net_tick % 2 == 0;
            let emit_l1 = net_tick % 5 == 0;
            let emit_l0 = net_tick % 10 == 0 || net_tick == 1;
            let emit_kf = net_tick == 10 || net_tick % keyframe_period_ticks == 0;
            let emit_oracle = net_tick % 10 == 0;

            if emit_l2 || emit_l1 || emit_l0 || emit_kf || emit_oracle {
                if emit_l2 || emit_l1 || emit_l0 {
                    pub_tick = pub_tick.saturating_add(1);
                }
                let snap = Arc::new(world.snapshot());
                let bodies = extract_snapshot_bodies(&snap);

                let t_enc = Instant::now();
                let mut outbound_plaintexts: Vec<(V2PacketKind, Vec<u8>)> = Vec::new();
                let mut slice_buf = Vec::new();

                if emit_l2 {
                    let l2_records: Vec<SimulcastLayerRecord> = bodies
                        .iter()
                        .take(64)
                        .map(|&(id, sample)| {
                            SimulcastLayerRecord::from_body(
                                SimulcastLayerKind::L2,
                                id,
                                &sample,
                                0,
                                0,
                            )
                        })
                        .collect();
                    for chunk in l2_records.chunks(72) {
                        if encode_simulcast_slice(
                            SimulcastLayerKind::L2,
                            pub_tick,
                            chunk,
                            &mut slice_buf,
                        )
                        .is_ok()
                        {
                            outbound_plaintexts.push((V2PacketKind::Layer, slice_buf.clone()));
                        }
                    }
                }

                if emit_l1 {
                    let l1_records: Vec<SimulcastLayerRecord> = bodies
                        .iter()
                        .take(96)
                        .map(|&(id, sample)| {
                            SimulcastLayerRecord::from_body(
                                SimulcastLayerKind::L1,
                                id,
                                &sample,
                                0,
                                0,
                            )
                        })
                        .collect();
                    for chunk in l1_records.chunks(72) {
                        if encode_simulcast_slice(
                            SimulcastLayerKind::L1,
                            pub_tick,
                            chunk,
                            &mut slice_buf,
                        )
                        .is_ok()
                        {
                            outbound_plaintexts.push((V2PacketKind::Layer, slice_buf.clone()));
                        }
                    }
                }

                if emit_l0 {
                    let l0_records: Vec<SimulcastLayerRecord> = bodies
                        .iter()
                        .map(|&(id, sample)| {
                            SimulcastLayerRecord::from_body(
                                SimulcastLayerKind::L0,
                                id,
                                &sample,
                                0,
                                u32::MAX,
                            )
                        })
                        .collect();
                    for chunk in l0_records.chunks(58) {
                        if encode_simulcast_slice(
                            SimulcastLayerKind::L0,
                            pub_tick,
                            chunk,
                            &mut slice_buf,
                        )
                        .is_ok()
                        {
                            outbound_plaintexts.push((V2PacketKind::Layer, slice_buf.clone()));
                        }
                    }
                }

                if emit_kf {
                    if snap.world().state_hash() != world.state_hash() {
                        keyframe_hash_mismatches += 1;
                    }
                    if let Some((kf_payload, expected_kf_digest)) =
                        build_keyframe_payload(pub_tick, &bodies, &mut kf_chunk_cursor)
                    {
                        latest_kf_meta = Some((pub_tick, expected_kf_digest));
                        outbound_plaintexts.push((V2PacketKind::Keyframe, kf_payload));
                    }
                }
                enc_ms = t_enc.elapsed().as_secs_f64() * 1000.0;

                let t_snd = Instant::now();
                for (kind, plain) in outbound_plaintexts {
                    let mut sealed = Vec::new();
                    if seal_v2_datagram(
                        kind,
                        HOST_EDGE_CONN_ID,
                        next_tx_pn,
                        NonceDirection::HostToEdge,
                        &link_keys.h2e,
                        &plain,
                        &mut sealed,
                    )
                    .is_ok()
                    {
                        next_tx_pn = next_tx_pn.saturating_add(1);
                        send_or_defer(
                            sealed,
                            &mut bucket,
                            &mut deferred_queue,
                            in_measure,
                            &mut tx_bytes_total,
                            &mut tx_dgrams_total,
                            &mut window_tx_bytes,
                            &mut deferred_bytes,
                            &mut max_datagram_bytes,
                            &mut send_errors,
                        );
                    }
                }
                if emit_oracle {
                    let (kf_tick, expected_kf_digest) = latest_kf_meta.unwrap_or((0, [0u8; 32]));
                    let oracle_samples = select_cycling_oracle_samples(&bodies, &mut oracle_cursor);
                    let oracle_plain = encode_oracle_packet(&OraclePayload {
                        oracle_net_tick: pub_tick,
                        kf_tick,
                        expected_kf_digest,
                        samples: oracle_samples,
                    });
                    let mut oracle_dgram = Vec::new();
                    if seal_v2_datagram(
                        V2PacketKind::Control,
                        HOST_EDGE_CONN_ID,
                        next_tx_pn,
                        NonceDirection::HostToEdge,
                        &link_keys.h2e,
                        &oracle_plain,
                        &mut oracle_dgram,
                    )
                    .is_ok()
                    {
                        next_tx_pn = next_tx_pn.saturating_add(1);
                        let _ = socket.send_to(&oracle_dgram, edge_addr);
                    }
                }
                snd_ms = t_snd.elapsed().as_secs_f64() * 1000.0;
                if in_measure {
                    ticks_published_post += 1;
                }
            }
        }
        let io_out_s = t_drain.elapsed().as_secs_f64();

        let total_ms = tick_start.elapsed().as_secs_f64() * 1000.0;
        if in_measure {
            ticks_stepped_post += 1;
            sim_step_samples.push(sim_ms);
            if enc_ms > 0.0 {
                encode_samples.push(enc_ms);
            }
            if snd_ms > 0.0 {
                send_samples.push(snd_ms);
            }
            tick_total_samples.push(total_ms);
            sim_busy_s += sim_ms / 1000.0;
            enc_busy_s += enc_ms / 1000.0;
            io_busy_s += io_in_s + io_out_s;
        }
    }

    if window_tx_bytes > 0 {
        let dt = window_start.elapsed().as_secs_f64().max(0.25);
        uplink_1s_mbps_windows.push((window_tx_bytes as f64) * 8.0 / 1_000_000.0 / dt);
    }
    uplink_1s_mbps_windows.sort_by(|a, b| a.total_cmp(b));
    let uplink_1s_p99_mbps = percentile_sorted(&uplink_1s_mbps_windows, 0.99);

    let measure_s = cfg.duration_s.saturating_sub(cfg.warmup_s).max(1) as f64;
    let uplink_mean_mbps = (tx_bytes_total as f64) * 8.0 / 1_000_000.0 / measure_s;
    let edge_to_host_mbps = (rx_bytes_total as f64) * 8.0 / 1_000_000.0 / measure_s;

    let sim_busy_pct = (sim_busy_s / measure_s) * 100.0;
    let enc_busy_pct = (enc_busy_s / measure_s) * 100.0;
    let io_busy_pct = (io_busy_s / measure_s) * 100.0;
    let cpu_thread_busy_pct = sim_busy_pct + enc_busy_pct + io_busy_pct;

    let limiter_tag = if deferred_bytes > 0 {
        "uplink_cap"
    } else if sim_busy_s >= enc_busy_s && sim_busy_s >= io_busy_s {
        "sim_core"
    } else if enc_busy_s >= io_busy_s {
        "encoder"
    } else {
        "socket_send"
    };

    let sim_stats = StatsMs::from_samples(&sim_step_samples);
    let enc_stats = StatsMs::from_samples(&encode_samples);
    let snd_stats = StatsMs::from_samples(&send_samples);
    let tot_stats = StatsMs::from_samples(&tick_total_samples);

    let mut report = NetbenchReport::new(
        "server",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        cfg.duration_s,
        cfg.warmup_s,
    );
    report.question1_limiter.sim_busy_pct = sim_busy_pct;
    report.question1_limiter.encoder_busy_mean_pct = enc_busy_pct;
    report.question1_limiter.encoder_busy_max_pct = enc_busy_pct;
    report.question1_limiter.io_busy_pct = io_busy_pct;
    report.question1_limiter.cpu_thread_busy_pct = cpu_thread_busy_pct;
    report.question1_limiter.limiter_tag = limiter_tag.to_string();

    report.question2_tuning.so_rcvbuf_requested = cfg.so_rcvbuf;
    report.question2_tuning.so_rcvbuf_actual = act_rcv;
    report.question2_tuning.so_sndbuf_requested = cfg.so_sndbuf;
    report.question2_tuning.so_sndbuf_actual = act_snd;
    report.question2_tuning.pacing_mode = format!(
        "edge-simulcast-token-bucket-{:.2}mbps",
        cfg.uplink_cap_mbps
    );
    report.question2_tuning.worker_count = cfg.encoder_workers;
    report.question2_tuning.wire_version = cfg.wire_version;
    report.question2_tuning.repair_enabled = false;

    report.question3_limits.tx_bytes_per_s = (tx_bytes_total as f64) / measure_s;
    report.question3_limits.rx_bytes_per_s = (rx_bytes_total as f64) / measure_s;
    report.question3_limits.tx_datagrams_per_s = (tx_dgrams_total as f64) / measure_s;
    report.question3_limits.rx_datagrams_per_s = (rx_dgrams_total as f64) / measure_s;
    report.question3_limits.uplink_mean_mbps = uplink_mean_mbps;
    report.question3_limits.uplink_1s_p99_mbps = uplink_1s_p99_mbps;
    report.question3_limits.host_to_edge_mbps = uplink_mean_mbps;
    report.question3_limits.edge_to_host_mbps = edge_to_host_mbps;
    report.question3_limits.link_cap_mbps = cfg.uplink_cap_mbps;
    report.question3_limits.cap_share_pct = if cfg.uplink_cap_mbps > 0.0 {
        (uplink_mean_mbps / cfg.uplink_cap_mbps) * 100.0
    } else {
        0.0
    };
    report.question3_limits.deferred_bytes = deferred_bytes;
    report.question3_limits.max_datagram_bytes = max_datagram_bytes;

    report.question4_errors.send_errors = send_errors;
    report.question4_errors.recv_errors = recv_errors;
    report.question4_errors.aead_clean_failures = aead_clean_failures;
    report.question4_errors.forged_batches_rejected = forged_batches_rejected;
    report.question4_errors.forged_inputs_accepted = forged_inputs_accepted;
    report.question4_errors.keyframe_hash_mismatches = keyframe_hash_mismatches;

    report.question6_assumptions.sim_share_of_tick_pct = if tot_stats.mean > 0.0 {
        (sim_stats.mean / tot_stats.mean) * 100.0
    } else {
        0.0
    };
    report.question6_assumptions.notes.push(format!(
        "edge transport walkers={} target_edge={} uplink_cap_mbps={:.2}",
        cfg.walkers, edge_addr, cfg.uplink_cap_mbps
    ));
    report.question6_assumptions.notes.push(
        "ORACLE_MAGIC ground-truth verification packets (~170 B at 3 Hz) are sent unthrottled out-of-band and excluded from game simulcast uplink bandwidth accounting".to_string(),
    );
    report.question6_assumptions.notes.push(
        "edge simulcast oracles sample on 10-tick full-layer publication boundaries (15/6/3 Hz L2/L1/L0); out-of-band Keyframe digests verify wire delivery and Codec4Datagram decode determinism".to_string(),
    );

    report.question7_happened.datagrams_sent = tx_dgrams_total;
    report.question7_happened.datagrams_received = rx_dgrams_total;
    report.question7_happened.ticks_stepped = ticks_stepped_post;
    report.question7_happened.ticks_published = ticks_published_post;
    report.question7_happened.encoded_bytes_consumed = tx_bytes_total;
    report.question7_happened.snapshot_clone_count = 0;

    report.timing.sim_core_step_ms = sim_stats;
    report.timing.encode_ms = enc_stats;
    report.timing.send_ms = snd_stats;
    report.timing.server_tick_total_ms = tot_stats;

    Ok(report)
}

pub fn run(args: &[String]) -> Result<(), String> {
    let cfg = parse_args(args)?;
    let psk = load_psk(cfg.psk_file.as_deref())?;
    let mut report = match cfg.transport {
        TransportMode::Direct => run_direct(&cfg, &psk)?,
        TransportMode::Edge => run_edge_host(&cfg, &psk)?,
    };
    report.finalize_and_write(cfg.report.as_deref())
}
