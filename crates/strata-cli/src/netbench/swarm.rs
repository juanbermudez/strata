use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

use strata_net::codec4::{
    decode_simulcast_slice, epsilon_m, BodyStateSample, Codec4Datagram, Codec4Session,
    SimulcastLayerKind,
};
use strata_net::wire::{
    CompactInput8B, Generation, RedundantInputDatagram, RoomBundlePacket, RoomEpoch, RoomId,
    SeatId, SeatKey, Tick, MAX_DATAGRAM_LEN, MAX_REDUNDANCY, WIRE_VERSION,
};
use strata_net::wire_v2::{
    open_v2_datagram, seal_v2_datagram, DownlinkRepairHeader, GilbertElliottChannel,
    NonceDirection, PacketNumberWindow, RepairDataPayload, RepairReqEntry, RepairReqPayload,
    SessionKeys, V2PacketKind, WireV2Error, V2_HEADER_LEN,
};
use strata_server::edge::{decode_edge_fanout_part, SealedInputBatch};

use crate::{
    compute_keyframe_digest, configure_udp_buffers, decode_control_pong, derive_edge_key,
    derive_run_salt, load_psk, median_f64, parse_next_arg, parse_socket_addr, parse_u16, parse_u32,
    parse_u64, parse_u8, parse_usize, percentile_sorted, LossModelSpec, NetbenchReport, StatsMs,
    CLIENT_CONN_ID_BASE, FORGED_BATCH_ACK_MAGIC, FORGED_BATCH_REQ_MAGIC, INPUT_MAGIC,
    KEYFRAME_MAGIC,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LossDir {
    Both,
    Downlink,
    Uplink,
}

#[derive(Clone, Debug)]
struct SwarmArgs {
    target: SocketAddr,
    sockets: usize,
    bind_ip: IpAddr,
    base_port: u16,
    threads: usize,
    loss: LossModelSpec,
    loss_dir: LossDir,
    wire_version: u8,
    no_repair: bool,
    tamper: usize,
    forged_host_inputs: usize,
    input_hz: u32,
    input_hz_explicit: bool,
    redundancy: u8,
    psk_file: Option<String>,
    seed: u64,
    duration_s: u64,
    warmup_s: u64,
    so_rcvbuf: usize,
    side: String,
    scenario: String,
    run_index: u32,
    report: Option<String>,
}

fn parse_args(args: &[String]) -> Result<SwarmArgs, String> {
    let mut target: SocketAddr = "127.0.0.1:27015"
        .parse()
        .map_err(|e| format!("default target: {e}"))?;
    let mut sockets = 128usize;
    let mut bind_ip: IpAddr = "127.0.0.1"
        .parse()
        .map_err(|e| format!("default bind-ip: {e}"))?;
    let mut base_port = 30000u16;
    let mut threads = 4usize;
    let mut loss = LossModelSpec::None;
    let mut loss_dir = LossDir::Both;
    let mut wire_version = 2u8;
    let mut no_repair = false;
    let mut tamper = 0usize;
    let mut forged_host_inputs = 0usize;
    let mut input_hz_opt: Option<u32> = None;
    let mut redundancy = 3u8;
    let mut psk_file: Option<String> = None;
    let mut seed = 7u64;
    let mut duration_s = 120u64;
    let mut warmup_s = 10u64;
    let mut so_rcvbuf = 262_144usize;
    let mut side = String::from("B");
    let mut scenario = String::from("a128-direct");
    let mut run_index = 1u32;
    let mut report: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--target" => {
                let v = parse_next_arg(args, &mut idx, "--target")?;
                target = parse_socket_addr(v, "--target")?;
            }
            "--sockets" => {
                let v = parse_next_arg(args, &mut idx, "--sockets")?;
                sockets = parse_usize(v, "--sockets")?;
            }
            "--bind-ip" => {
                let v = parse_next_arg(args, &mut idx, "--bind-ip")?;
                bind_ip = v
                    .parse::<IpAddr>()
                    .map_err(|e| format!("invalid --bind-ip '{v}': {e}"))?;
            }
            "--base-port" => {
                let v = parse_next_arg(args, &mut idx, "--base-port")?;
                base_port = parse_u16(v, "--base-port")?;
            }
            "--threads" => {
                let v = parse_next_arg(args, &mut idx, "--threads")?;
                threads = parse_usize(v, "--threads")?;
            }
            "--loss" => {
                let v = parse_next_arg(args, &mut idx, "--loss")?;
                loss = LossModelSpec::parse(v)?;
            }
            "--loss-dir" => {
                let v = parse_next_arg(args, &mut idx, "--loss-dir")?;
                loss_dir = match v {
                    "both" => LossDir::Both,
                    "downlink" => LossDir::Downlink,
                    "uplink" => LossDir::Uplink,
                    other => return Err(format!("invalid --loss-dir '{other}'")),
                };
            }
            "--wire-version" => {
                let v = parse_next_arg(args, &mut idx, "--wire-version")?;
                wire_version = parse_u8(v, "--wire-version")?;
            }
            "--no-repair" => {
                no_repair = true;
            }
            "--tamper" => {
                let v = parse_next_arg(args, &mut idx, "--tamper")?;
                tamper = parse_usize(v, "--tamper")?;
            }
            "--forged-host-inputs" => {
                let v = parse_next_arg(args, &mut idx, "--forged-host-inputs")?;
                forged_host_inputs = parse_usize(v, "--forged-host-inputs")?;
            }
            "--input-hz" => {
                let v = parse_next_arg(args, &mut idx, "--input-hz")?;
                input_hz_opt = Some(parse_u32(v, "--input-hz")?);
            }
            "--redundancy" => {
                let v = parse_next_arg(args, &mut idx, "--redundancy")?;
                redundancy = parse_u8(v, "--redundancy")?;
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
            "--side" => {
                side = parse_next_arg(args, &mut idx, "--side")?.to_string();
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
            other => return Err(format!("unknown swarm flag '{other}'")),
        }
        idx += 1;
    }

    if sockets == 0 {
        return Err("--sockets must be >= 1".to_string());
    }
    if threads == 0 {
        return Err("--threads must be >= 1".to_string());
    }
    if wire_version != 1 && wire_version != 2 {
        return Err("--wire-version must be 1 or 2".to_string());
    }
    let input_hz_explicit = input_hz_opt.is_some();
    let input_hz = input_hz_opt.unwrap_or(if sockets > 512 { 30 } else { 60 });
    if input_hz == 0 {
        return Err("--input-hz must be >= 1".to_string());
    }

    Ok(SwarmArgs {
        target,
        sockets,
        bind_ip,
        base_port,
        threads,
        loss,
        loss_dir,
        wire_version,
        no_repair,
        tamper,
        forged_host_inputs,
        input_hz,
        input_hz_explicit,
        redundancy: redundancy.clamp(1, MAX_REDUNDANCY as u8),
        psk_file,
        seed,
        duration_s,
        warmup_s,
        so_rcvbuf,
        side,
        scenario,
        run_index,
        report,
    })
}

#[derive(Clone, Default)]
struct TickSnapshotMap {
    entries: Vec<(u16, (BodyStateSample, Option<SimulcastLayerKind>))>,
}

impl TickSnapshotMap {
    fn get(&self, body_id: &u16) -> Option<&(BodyStateSample, Option<SimulcastLayerKind>)> {
        self.entries
            .binary_search_by_key(body_id, |&(id, _)| id)
            .ok()
            .map(|idx| &self.entries[idx].1)
    }

    fn insert(&mut self, body_id: u16, val: (BodyStateSample, Option<SimulcastLayerKind>)) {
        match self.entries.binary_search_by_key(&body_id, |&(id, _)| id) {
            Ok(idx) => self.entries[idx].1 = val,
            Err(idx) => self.entries.insert(idx, (body_id, val)),
        }
    }
}

struct PendingOracle {
    oracle_net_tick: u32,
    observer_pos: [f32; 3],
    samples: Vec<(u16, [f32; 3])>,
    received_at: Instant,
}

struct ClientSocketState {
    idx: usize,
    conn_id: u32,
    room_id: RoomId,
    seat_id: SeatId,
    socket: UdpSocket,
    keys: SessionKeys,
    rx_window: PacketNumberWindow,
    rx_window_aux: PacketNumberWindow,
    next_tx_pn: u64,
    codec4: Codec4Session,
    tick_snapshots: BTreeMap<u32, TickSnapshotMap>,
    snap_pool: Vec<TickSnapshotMap>,
    recent_bundles: BTreeMap<u32, Vec<u8>>,
    last_contiguous_tick: u32,
    last_bundle_tick: Option<u32>,
    pending_oracles: Vec<PendingOracle>,
    received_kf_digests: BTreeMap<u32, [u8; 32]>,
    expected_kf_digests: BTreeMap<u32, [u8; 32]>,
    verified_kf_ticks: BTreeSet<u32>,
    history_inputs: [CompactInput8B; MAX_REDUNDANCY],
    ul_channel: Option<GilbertElliottChannel>,
    dl_channel: Option<GilbertElliottChannel>,
    is_edge_simulcast: bool,
    is_relay_bundle: bool,
    last_repair_req_local_tick: BTreeMap<u32, u64>,
    received_ticks: BTreeMap<u32, u64>,
    edge_repair_parts: BTreeMap<u32, u64>,
    completed_ticks: BTreeSet<u32>,
    missing_ticks: BTreeMap<u32, Instant>,
    first_tick: Option<u32>,
    highest_tick: Option<u32>,
    highest_complete_tick: Option<u32>,
    last_acked_complete_tick: Option<u32>,
    last_ack_tx_local_tick: u64,
    confirmed_tick: u32,
    last_confirmed_progress_tick: u32,
    stall_ticks_max: u64,
    rx_bytes_post: u64,
    observer_pos: [f32; 3],
}

impl ClientSocketState {
    fn mark_part_complete(
        map: &mut BTreeMap<u32, u64>,
        completed_ticks: &mut BTreeSet<u32>,
        highest_complete_tick: &mut Option<u32>,
        tick: u32,
        part_idx: u8,
        total_parts: u8,
    ) -> bool {
        let mask = map.entry(tick).or_insert(0);
        if part_idx < 64 {
            *mask |= 1u64 << part_idx;
        }
        let full_mask = if total_parts >= 64 {
            u64::MAX
        } else {
            (1u64 << total_parts.max(1)) - 1
        };
        let complete = (*mask & full_mask) == full_mask;
        if complete {
            completed_ticks.insert(tick);
            *highest_complete_tick = Some(highest_complete_tick.map_or(tick, |p| p.max(tick)));
            let oldest_keep = tick.saturating_sub(200);
            if map.len() > 256 {
                map.retain(|&t, _| t >= oldest_keep);
            }
            if completed_ticks.len() > 256 {
                completed_ticks.retain(|&t| t >= oldest_keep);
            }
        }
        complete
    }

    fn record_tick_part(&mut self, tick: u32, part_idx: u8, total_parts: u8) -> bool {
        Self::mark_part_complete(
            &mut self.received_ticks,
            &mut self.completed_ticks,
            &mut self.highest_complete_tick,
            tick,
            part_idx,
            total_parts,
        )
    }

    fn record_edge_repair_part(&mut self, tick: u32, part_idx: u8, total_parts: u8) -> bool {
        Self::mark_part_complete(
            &mut self.edge_repair_parts,
            &mut self.completed_ticks,
            &mut self.highest_complete_tick,
            tick,
            part_idx,
            total_parts,
        )
    }

    fn held_parts_mask_for_repair(&self, tick: u32) -> u64 {
        if self.is_edge_simulcast {
            self.edge_repair_parts.get(&tick).copied().unwrap_or(0)
        } else {
            self.received_ticks.get(&tick).copied().unwrap_or(0)
        }
    }

    fn is_missing_repair_due(&self, tick: u32, detected_at: Instant) -> bool {
        let hi = self.highest_tick.unwrap_or(0);
        if tick < hi || !self.received_ticks.contains_key(&tick) {
            return true;
        }
        detected_at.elapsed() >= Duration::from_millis(15)
    }

    fn note_tick_seen(
        &mut self,
        tick: u32,
        now: Instant,
        in_measure: bool,
        seq_gaps_pre_repair: &mut u64,
    ) {
        if let Some(prev_hi) = self.highest_tick {
            if tick > prev_hi + 1 {
                let span = (tick - prev_hi - 1).min(64);
                for offset in 1..=span {
                    let missing = prev_hi + offset;
                    if !self.completed_ticks.contains(&missing)
                        && !self.missing_ticks.contains_key(&missing)
                    {
                        self.missing_ticks.insert(missing, now);
                        if in_measure {
                            *seq_gaps_pre_repair += 1;
                        }
                    }
                }
            }
            if tick > prev_hi {
                self.highest_tick = Some(tick);
            }
        } else {
            self.first_tick = Some(tick);
            self.highest_tick = Some(tick);
            self.confirmed_tick = tick.saturating_sub(1);
            self.last_confirmed_progress_tick = tick;
        }
    }

    fn advance_confirmed(&mut self, current_tick: u32) {
        if self.highest_tick.is_none() {
            return;
        }
        let mut advanced = false;
        while self
            .completed_ticks
            .contains(&self.confirmed_tick.saturating_add(1))
        {
            self.confirmed_tick = self.confirmed_tick.saturating_add(1);
            advanced = true;
        }
        if advanced {
            self.last_confirmed_progress_tick = current_tick;
        } else {
            let stall = u64::from(current_tick.saturating_sub(self.last_confirmed_progress_tick));
            if stall > self.stall_ticks_max {
                self.stall_ticks_max = stall;
            }
        }
    }

    fn build_ack_header(&self) -> Option<DownlinkRepairHeader> {
        let ack_tick = self.highest_complete_tick?;
        let min_tick = if self.is_edge_simulcast || self.is_relay_bundle {
            ack_tick.saturating_sub(32).max(self.first_tick.unwrap_or(1))
        } else {
            ack_tick.saturating_sub(32).max(1)
        };
        let ack_mask = DownlinkRepairHeader::ack_mask_from_predicate(ack_tick, min_tick, |t| {
            self.completed_ticks.contains(&t)
        });
        let parts_mask = if ack_mask != u32::MAX {
            let probe = DownlinkRepairHeader {
                ack_tick,
                ack_mask,
                parts_mask: u64::MAX,
            };
            probe
                .oldest_incomplete_tick()
                .map_or(u64::MAX, |t| self.held_parts_mask_for_repair(t))
        } else {
            let next_tick = ack_tick.saturating_add(1);
            match self.missing_ticks.get(&next_tick) {
                Some(&detected_at) if self.is_missing_repair_due(next_tick, detected_at) => {
                    self.held_parts_mask_for_repair(next_tick)
                }
                _ => u64::MAX,
            }
        };
        Some(DownlinkRepairHeader {
            ack_tick,
            ack_mask,
            parts_mask,
        })
    }

    fn record_codec4_snapshot(&mut self, tick: u32) {
        if tick % 15 != 7 && !self.pending_oracles.iter().any(|o| o.oracle_net_tick == tick) {
            return;
        }
        let mut snap = self.snap_pool.pop().unwrap_or_default();
        snap.entries.clear();
        snap.entries.reserve(self.codec4.predictors.len());
        for (&id, p) in &self.codec4.predictors {
            if self.codec4.has_decoded_pose(id) {
                snap.entries.push((id, (p.last, None)));
            }
        }
        if let Some(mut old) = self.tick_snapshots.insert(tick, snap) {
            if self.snap_pool.len() < 48 {
                old.entries.clear();
                self.snap_pool.push(old);
            }
        }
        self.prune_tick_snapshots();
    }

    fn ingest_codec4_bundle(
        &mut self,
        tick: u32,
        payload: &[u8],
        net_dt_s: f32,
        no_repair: bool,
    ) -> Result<u64, ()> {
        if tick == 0
            || tick <= self.last_contiguous_tick
            || self.recent_bundles.contains_key(&tick)
        {
            return Ok(0);
        }
        let hi = self.last_bundle_tick.map_or(tick, |p| p.max(tick));
        self.last_bundle_tick = Some(hi);

        let mut applied = 0u64;
        if tick == self.last_contiguous_tick + 1 {
            self.codec4.decode_tick(net_dt_s, payload).map_err(|_| ())?;
            self.last_contiguous_tick = tick;
            self.record_codec4_snapshot(tick);
            applied += 1;
        } else {
            self.recent_bundles.insert(tick, payload.to_vec());
        }

        loop {
            while let Some(buf) = self.recent_bundles.remove(&(self.last_contiguous_tick + 1)) {
                if self.codec4.decode_tick(net_dt_s, &buf).is_err() {
                    return Err(());
                }
                self.last_contiguous_tick += 1;
                self.record_codec4_snapshot(self.last_contiguous_tick);
                applied += 1;
            }
            if !self.recent_bundles.is_empty()
                && (no_repair || hi.saturating_sub(self.last_contiguous_tick + 1) > 16)
            {
                let gap_t = self.last_contiguous_tick + 1;
                self.codec4.step_unobserved_tick(gap_t, net_dt_s);
                self.last_contiguous_tick = gap_t;
                self.record_codec4_snapshot(gap_t);
            } else {
                break;
            }
        }
        Ok(applied)
    }

    fn flush_codec4_reorder(&mut self, net_dt_s: f32) {
        let Some(hi) = self.last_bundle_tick else {
            return;
        };
        while self.last_contiguous_tick < hi && !self.recent_bundles.is_empty() {
            let next = self.last_contiguous_tick + 1;
            if let Some(buf) = self.recent_bundles.remove(&next) {
                if self.codec4.decode_tick(net_dt_s, &buf).is_err() {
                    self.codec4.step_unobserved_tick(next, net_dt_s);
                }
            } else {
                self.codec4.step_unobserved_tick(next, net_dt_s);
            }
            self.last_contiguous_tick = next;
            self.record_codec4_snapshot(next);
        }
    }

    fn prune_tick_snapshots(&mut self) {
        while self.tick_snapshots.len() > 40 {
            if let Some(&oldest) = self.tick_snapshots.keys().next() {
                if let Some(mut old) = self.tick_snapshots.remove(&oldest) {
                    if self.snap_pool.len() < 48 {
                        old.entries.clear();
                        self.snap_pool.push(old);
                    }
                }
            } else {
                break;
            }
        }
    }

    fn try_verify_keyframe(&mut self, kf_tick: u32, stats: &mut WorkerStats) {
        if kf_tick == 0 || self.verified_kf_ticks.contains(&kf_tick) {
            return;
        }
        let (Some(&got), Some(&expected)) = (
            self.received_kf_digests.get(&kf_tick),
            self.expected_kf_digests.get(&kf_tick),
        ) else {
            return;
        };
        self.verified_kf_ticks.insert(kf_tick);
        self.received_kf_digests.remove(&kf_tick);
        self.expected_kf_digests.remove(&kf_tick);
        if got == expected {
            stats.state_checksums_matched += 1;
        } else {
            stats.keyframe_hash_mismatches += 1;
        }
        while self.received_kf_digests.len() > 64 {
            if let Some(&old) = self.received_kf_digests.keys().next() {
                self.received_kf_digests.remove(&old);
            } else {
                break;
            }
        }
        while self.expected_kf_digests.len() > 64 {
            if let Some(&old) = self.expected_kf_digests.keys().next() {
                self.expected_kf_digests.remove(&old);
            } else {
                break;
            }
        }
    }

    fn evaluate_ready_oracles(&mut self, stats: &mut WorkerStats, force: bool) {
        let hi = self.highest_tick.unwrap_or(0);
        let mut remaining = Vec::new();
        for oracle in self.pending_oracles.drain(..) {
            let tick_complete = self.completed_ticks.contains(&oracle.oracle_net_tick);
            let has_snap =
                tick_complete && self.tick_snapshots.contains_key(&oracle.oracle_net_tick);
            let awaiting_repair = self
                .missing_ticks
                .keys()
                .next()
                .is_some_and(|&oldest_missing| oldest_missing <= oracle.oracle_net_tick);
            let expired = hi > oracle.oracle_net_tick.saturating_add(24);
            let ready = force || (has_snap && !awaiting_repair) || expired;
            if !ready {
                remaining.push(oracle);
                continue;
            }
            if let Some(snap) = self.tick_snapshots.get(&oracle.oracle_net_tick) {
                let is_edge_aoi = snap
                    .entries
                    .iter()
                    .any(|(_, (_, layer_opt))| layer_opt.is_some());
                for &(body_id, pos) in &oracle.samples {
                    let truth = BodyStateSample {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                        vx: 0.0,
                        vz: 0.0,
                        yaw: 0.0,
                        pitch: 0.0,
                        grounded: true,
                    };
                    let dist = truth.distance_to_point(oracle.observer_pos);
                    if dist > 1200.0 {
                        continue;
                    }
                    if let Some(&(dec, layer_opt)) = snap.get(&body_id) {
                        let eps = f64::from(epsilon_m(dist));
                        let err = f64::from(truth.position_error_m(&dec));
                        let limit = match layer_opt {
                            Some(layer) => eps + f64::from(layer.quantum_m()) * 0.87,
                            None => eps + 0.003,
                        };
                        stats.reconstruction_samples_checked += 1;
                        if err <= limit {
                            stats.reconstruction_within_eps += 1;
                        }
                    } else if !is_edge_aoi && oracle.oracle_net_tick > 6 {
                        stats.reconstruction_samples_checked += 1;
                    }
                }
            } else {
                for &(_body_id, pos) in &oracle.samples {
                    let truth = BodyStateSample {
                        x: pos[0],
                        y: pos[1],
                        z: pos[2],
                        vx: 0.0,
                        vz: 0.0,
                        yaw: 0.0,
                        pitch: 0.0,
                        grounded: true,
                    };
                    if truth.distance_to_point(oracle.observer_pos) <= 1200.0 {
                        stats.reconstruction_samples_checked += 1;
                    }
                }
            }
        }
        self.pending_oracles = remaining;
    }
}

#[derive(Default)]
struct WorkerStats {
    tx_bytes: u64,
    rx_bytes: u64,
    tx_dgrams: u64,
    rx_dgrams: u64,
    send_errors: u64,
    recv_errors: u64,
    aead_clean_failures: u64,
    tamper_sent: u64,
    forged_batches_sent: u64,
    forged_batches_rejected: u64,
    forged_inputs_accepted: u64,
    decode_errors: u64,
    seq_gaps_pre_repair: u64,
    seq_gaps_post_repair: u64,
    gaps_over_500ms: u64,
    stall_ticks_max: u64,
    keyframe_hash_mismatches: u64,
    state_checksums_matched: u64,
    repairs_received: u64,
    ticks_applied: u64,
    reconstruction_samples_checked: u64,
    reconstruction_within_eps: u64,
    max_datagram_bytes: usize,
    ge_trials: u64,
    ge_drops: u64,
    apply_latencies_ms: Vec<f64>,
    per_socket_rx_bytes: Vec<u64>,
    windows_total: u64,
    windows_rejected: u64,
    max_lag_ms: f64,
    busy_pct_mean: f64,
    busy_pct_max: f64,
}

fn build_forged_batch_bytes(edge_key: &[u8; 32], seq: u32) -> Vec<u8> {
    let inputs = vec![(
        (seq % 128) as u16,
        CompactInput8B {
            buttons: 0x0001,
            axes: [10, 0, 10, 0],
            sequence: seq as u16,
        },
    )];
    let mut batch = SealedInputBatch::seal(seq + 1, &inputs, edge_key).unwrap_or(SealedInputBatch {
        tick: seq + 1,
        inputs,
        tag: [0u8; 16],
    });
    batch.tag[(seq as usize) % 16] ^= 0x5A;
    let mut out = Vec::new();
    let _ = batch.encode(&mut out);
    out
}

const RELAY_SWARM_SUBSLICES: usize = 25;
const MEDIUM_SWARM_SUBSLICES: usize = 4;

struct SwarmIoScratch {
    recv_buf: Vec<u8>,
    plain_buf: Vec<u8>,
    send_buf: Vec<u8>,
    v1_buf: [u8; 64],
    rx_queue: Vec<(usize, u64, Instant, Vec<u8>)>,
    rx_pool: Vec<Vec<u8>>,
}

impl SwarmIoScratch {
    fn new() -> Self {
        Self {
            recv_buf: vec![0u8; MAX_DATAGRAM_LEN + 64],
            plain_buf: Vec::with_capacity(MAX_DATAGRAM_LEN),
            send_buf: Vec::with_capacity(MAX_DATAGRAM_LEN),
            v1_buf: [0u8; 64],
            rx_queue: Vec::with_capacity(128),
            rx_pool: (0..128)
                .map(|_| Vec::with_capacity(MAX_DATAGRAM_LEN))
                .collect(),
        }
    }
}

struct ClientTxScratch<'a> {
    cfg: &'a SwarmArgs,
    edge_key: &'a [u8; 32],
    run_start: Instant,
    elapsed: Duration,
    probe_start_dur: Duration,
    local_tick: u64,
    in_measure: bool,
    worker_idx: usize,
    tamper_remaining: &'a mut usize,
    forged_remaining: &'a mut usize,
    plain_buf: &'a mut Vec<u8>,
    send_buf: &'a mut Vec<u8>,
    v1_buf: &'a mut [u8; 64],
    stats: &'a mut WorkerStats,
}

fn send_single_client_input_mode(
    client: &mut ClientSocketState,
    ctx: &mut ClientTxScratch<'_>,
    relay_discrete: bool,
) {
    let cfg = ctx.cfg;
    let angle = (ctx.local_tick as f32) * (0.90 / (cfg.input_hz.max(1) as f32))
        + (client.idx as f32) * 0.17;
    let jump_period = u64::from(cfg.input_hz.max(1)) * 40;
    let jump_bit = u16::from((ctx.local_tick + (client.idx as u64) * 151) % jump_period == 30);
    let sample = CompactInput8B {
        buttons: jump_bit,
        axes: [
            (angle.cos() * 72.0).round() as i8,
            (angle.sin() * 40.0).round() as i8,
            (angle.sin() * 72.0).round() as i8,
            0,
        ],
        sequence: (ctx.local_tick & 0xffff) as u16,
    };
    client.history_inputs.rotate_right(1);
    client.history_inputs[0] = sample;

    let (red_count, head_tick) = if relay_discrete {
        (
            1u8,
            Tick(ctx.local_tick.max(u64::from(client.highest_tick.unwrap_or(0))) + 2),
        )
    } else {
        (
            (ctx.local_tick.min(u64::from(cfg.redundancy))) as u8,
            Tick(ctx.local_tick + 1),
        )
    };
    let mut samples = [CompactInput8B::NEUTRAL; MAX_REDUNDANCY];
    samples[..usize::from(red_count)]
        .copy_from_slice(&client.history_inputs[..usize::from(red_count)]);
    let redundant = RedundantInputDatagram {
        version: WIRE_VERSION,
        count: red_count,
        room: client.room_id,
        epoch: RoomEpoch(1),
        seat: SeatKey {
            seat: client.seat_id,
            generation: Generation::FIRST,
        },
        head_tick,
        samples,
    };

    let Ok(v1_len) = redundant.encode(ctx.v1_buf) else {
        return;
    };

    let mut drop_ul = false;
    if let Some(ref mut ch) = client.ul_channel {
        if ctx.in_measure {
            ctx.stats.ge_trials += 1;
        }
        if ch.step_drop() {
            drop_ul = true;
            if ctx.in_measure {
                ctx.stats.ge_drops += 1;
            }
        }
    }

    if !drop_ul {
        if cfg.wire_version == 1 {
            match client.socket.send_to(&ctx.v1_buf[..v1_len], cfg.target) {
                Ok(n) => {
                    if ctx.in_measure {
                        ctx.stats.tx_bytes += n as u64;
                        ctx.stats.tx_dgrams += 1;
                    }
                }
                Err(_) => {
                    ctx.stats.send_errors += 1;
                }
            }
        } else {
            ctx.plain_buf.clear();
            ctx.plain_buf.extend_from_slice(&INPUT_MAGIC);
            ctx.plain_buf
                .extend_from_slice(&(ctx.local_tick as u32).to_le_bytes());
            let send_now_us = ctx.run_start.elapsed().as_micros() as u64;
            ctx.plain_buf.extend_from_slice(&send_now_us.to_le_bytes());
            ctx.plain_buf.extend_from_slice(&ctx.v1_buf[..v1_len]);
            let pn = client.next_tx_pn;
            if seal_v2_datagram(
                V2PacketKind::Input,
                client.conn_id,
                pn,
                NonceDirection::ClientToServer,
                &client.keys.c2s,
                ctx.plain_buf,
                ctx.send_buf,
            )
            .is_ok()
            {
                client.next_tx_pn = client.next_tx_pn.saturating_add(1);
                match client.socket.send_to(ctx.send_buf, cfg.target) {
                    Ok(n) => {
                        if ctx.in_measure {
                            ctx.stats.tx_bytes += n as u64;
                            ctx.stats.tx_dgrams += 1;
                        }
                    }
                    Err(_) => {
                        ctx.stats.send_errors += 1;
                    }
                }
            }
        }
    }
}

fn send_client_probes_if_due(client: &mut ClientSocketState, ctx: &mut ClientTxScratch<'_>) {
    let cfg = ctx.cfg;
    if cfg.wire_version == 2 && *ctx.tamper_remaining > 0 && ctx.elapsed >= ctx.probe_start_dur {
        let pn = client.next_tx_pn;
        if seal_v2_datagram(
            V2PacketKind::Input,
            client.conn_id,
            pn,
            NonceDirection::ClientToServer,
            &client.keys.c2s,
            b"tamper-probe-payload",
            ctx.send_buf,
        )
        .is_ok()
        {
            client.next_tx_pn = client.next_tx_pn.saturating_add(1);
            if ctx.send_buf.len() > V2_HEADER_LEN {
                ctx.send_buf[V2_HEADER_LEN] ^= 0x01;
            }
            if client.socket.send_to(ctx.send_buf, cfg.target).is_ok() {
                *ctx.tamper_remaining -= 1;
                ctx.stats.tamper_sent += 1;
            }
        }
    }

    if cfg.wire_version == 2 && *ctx.forged_remaining > 0 && ctx.elapsed >= ctx.probe_start_dur {
        let seq = (ctx.stats.forged_batches_sent as u32)
            .wrapping_add((ctx.worker_idx as u32) * 10_000);
        let forged_raw = build_forged_batch_bytes(ctx.edge_key, seq);
        ctx.plain_buf.clear();
        ctx.plain_buf.extend_from_slice(&FORGED_BATCH_REQ_MAGIC);
        ctx.plain_buf.extend_from_slice(&forged_raw);
        let pn = client.next_tx_pn;
        if seal_v2_datagram(
            V2PacketKind::Control,
            client.conn_id,
            pn,
            NonceDirection::ClientToServer,
            &client.keys.c2s,
            ctx.plain_buf,
            ctx.send_buf,
        )
        .is_ok()
        {
            client.next_tx_pn = client.next_tx_pn.saturating_add(1);
            if client.socket.send_to(ctx.send_buf, cfg.target).is_ok() {
                *ctx.forged_remaining -= 1;
                ctx.stats.forged_batches_sent += 1;
            }
        }
    }
}

fn send_single_client_input(client: &mut ClientSocketState, ctx: &mut ClientTxScratch<'_>) {
    send_single_client_input_mode(client, ctx, false);
    send_client_probes_if_due(client, ctx);
}

fn send_client_repair_if_due(
    client: &mut ClientSocketState,
    target: SocketAddr,
    local_tick: u64,
    plain_buf: &mut Vec<u8>,
    send_buf: &mut Vec<u8>,
    debounce_relay: bool,
) -> bool {
    let mut req_ticks: BTreeSet<u32> = client
        .missing_ticks
        .iter()
        .filter(|&(&t, &detected_at)| client.is_missing_repair_due(t, detected_at))
        .map(|(&t, _)| t)
        .collect();
    for oracle in &client.pending_oracles {
        if !client.completed_ticks.contains(&oracle.oracle_net_tick)
            && oracle.received_at.elapsed() >= Duration::from_millis(45)
        {
            req_ticks.insert(oracle.oracle_net_tick);
        }
    }
    if debounce_relay || client.is_relay_bundle {
        let c_tick = client.confirmed_tick;
        client
            .last_repair_req_local_tick
            .retain(|&t, _| t > c_tick && !client.completed_ticks.contains(&t));
        req_ticks.retain(|&t| {
            client
                .last_repair_req_local_tick
                .get(&t)
                .is_none_or(|&prev| local_tick.saturating_sub(prev) >= 3)
        });
    }
    if req_ticks.is_empty() {
        return false;
    }
    let entries: Vec<RepairReqEntry> = req_ticks
        .into_iter()
        .take(8)
        .map(|t| RepairReqEntry {
            tick: t,
            held_parts_mask: client.held_parts_mask_for_repair(t),
        })
        .collect();
    let req = RepairReqPayload { entries };
    if req.encode(plain_buf).is_ok() {
        let pn = client.next_tx_pn;
        if seal_v2_datagram(
            V2PacketKind::RepairReq,
            client.conn_id,
            pn,
            NonceDirection::ClientToServer,
            &client.keys.c2s,
            plain_buf,
            send_buf,
        )
        .is_ok()
        {
            client.next_tx_pn = client.next_tx_pn.saturating_add(1);
            if client.socket.send_to(send_buf, target).is_ok() {
                if debounce_relay || client.is_relay_bundle {
                    for e in &req.entries {
                        client.last_repair_req_local_tick.insert(e.tick, local_tick);
                    }
                }
                return true;
            }
        }
    }
    false
}

struct RelaySwarmRunCtx<'a> {
    worker_idx: usize,
    worker_count: usize,
    cfg: &'a SwarmArgs,
    edge_key: &'a [u8; 32],
    run_start: Instant,
    warmup_dur: Duration,
    total_dur: Duration,
    tick_dt: Duration,
    net_dt_s: f32,
    probe_start_dur: Duration,
}

fn run_relay_swarm_loop(
    clients: &mut [ClientSocketState],
    ctx: &RelaySwarmRunCtx<'_>,
    tamper_remaining: &mut usize,
    forged_remaining: &mut usize,
    busy_samples: &mut Vec<f64>,
    stats: &mut WorkerStats,
) {
    let subslice_dt = ctx.tick_dt.div_f64(RELAY_SWARM_SUBSLICES as f64);
    let mut next_subslice_at = ctx.run_start
        + subslice_dt.mul_f64((ctx.worker_idx as f64) / (ctx.worker_count.max(1) as f64));
    let mut slice_idx = 0usize;
    let mut local_tick = 0u64;

    let mut recv_buf = [0u8; MAX_DATAGRAM_LEN + 64];
    let mut plain_buf = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut send_buf = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut v1_buf = [0u8; 64];
    let mut rx_queue: Vec<(usize, u64, Instant, Vec<u8>)> = Vec::with_capacity(128);
    let mut rx_pool: Vec<Vec<u8>> = (0..128)
        .map(|_| Vec::with_capacity(MAX_DATAGRAM_LEN))
        .collect();

    let mut win_start = Instant::now();
    let mut win_work_s = 0.0f64;
    let mut win_max_lag_ms = 0.0f64;

    while ctx.run_start.elapsed() < ctx.total_dur {
        let now = Instant::now();
        if now < next_subslice_at {
            let sleep_for = next_subslice_at.saturating_duration_since(now);
            if sleep_for > Duration::from_micros(300) {
                thread::sleep((sleep_for - Duration::from_micros(180)).min(Duration::from_micros(800)));
            } else {
                while Instant::now() < next_subslice_at {
                    std::hint::spin_loop();
                }
            }
            continue;
        }

        let elapsed = ctx.run_start.elapsed();
        let in_measure = elapsed >= ctx.warmup_dur;
        if in_measure {
            let lag_ms = now.saturating_duration_since(next_subslice_at).as_secs_f64() * 1000.0;
            if lag_ms > win_max_lag_ms {
                win_max_lag_ms = lag_ms;
            }
            if lag_ms > stats.max_lag_ms {
                stats.max_lag_ms = lag_ms;
            }
        }

        next_subslice_at += subslice_dt;
        if next_subslice_at + subslice_dt * 4 < Instant::now() {
            next_subslice_at = Instant::now() + subslice_dt;
        }

        let seg_t0 = Instant::now();
        if slice_idx == 0 {
            local_tick = local_tick.saturating_add(1);
        }
        let slice_start = (slice_idx * clients.len()) / RELAY_SWARM_SUBSLICES;
        let slice_end = ((slice_idx + 1) * clients.len()) / RELAY_SWARM_SUBSLICES;
        if slice_end > slice_start {
            {
                let mut tx_ctx = ClientTxScratch {
                    cfg: ctx.cfg,
                    edge_key: ctx.edge_key,
                    run_start: ctx.run_start,
                    elapsed,
                    probe_start_dur: ctx.probe_start_dur,
                    local_tick,
                    in_measure,
                    worker_idx: ctx.worker_idx,
                    tamper_remaining,
                    forged_remaining,
                    plain_buf: &mut plain_buf,
                    send_buf: &mut send_buf,
                    v1_buf: &mut v1_buf,
                    stats,
                };
                for client in &mut clients[slice_start..slice_end] {
                    if ctx.cfg.input_hz_explicit {
                        send_single_client_input_mode(client, &mut tx_ctx, false);
                    } else if local_tick <= 2 || (local_tick + client.idx as u64) % 30 == 0 {
                        send_single_client_input_mode(client, &mut tx_ctx, true);
                    }
                    if *tx_ctx.tamper_remaining > 0 || *tx_ctx.forged_remaining > 0 {
                        send_client_probes_if_due(client, &mut tx_ctx);
                    }
                }
            }
            {
                let mut rx_ctx = RxContext {
                    cfg: ctx.cfg,
                    run_start: ctx.run_start,
                    in_measure,
                    net_dt_s: ctx.net_dt_s,
                    recv_buf: &mut recv_buf,
                    plain_buf: &mut plain_buf,
                    stats,
                };
                drain_clients_rx_batch(
                    &mut clients[slice_start..slice_end],
                    &mut rx_ctx,
                    &mut rx_queue,
                    &mut rx_pool,
                );
            }
            if ctx.cfg.wire_version == 2 && !ctx.cfg.no_repair {
                for client in &mut clients[slice_start..slice_end] {
                    if !client.missing_ticks.is_empty() {
                        let _ = send_client_repair_if_due(
                            client,
                            ctx.cfg.target,
                            local_tick,
                            &mut plain_buf,
                            &mut send_buf,
                            true,
                        );
                    }
                }
            }
        }

        win_work_s += seg_t0.elapsed().as_secs_f64();
        let win_elapsed = win_start.elapsed();
        if win_elapsed >= Duration::from_secs(1) {
            let busy_pct = (win_work_s / win_elapsed.as_secs_f64()) * 100.0;
            if in_measure {
                stats.windows_total += 1;
                if win_max_lag_ms > 20.0 || busy_pct > 70.0 {
                    stats.windows_rejected += 1;
                }
                busy_samples.push(busy_pct);
                if busy_pct > stats.busy_pct_max {
                    stats.busy_pct_max = busy_pct;
                }
            }
            win_start = Instant::now();
            win_work_s = 0.0;
            win_max_lag_ms = 0.0;
        }

        slice_idx += 1;
        if slice_idx >= RELAY_SWARM_SUBSLICES {
            slice_idx = 0;
        }
    }

    if ctx.cfg.wire_version == 2 && !ctx.cfg.no_repair {
        let drain_start = Instant::now();
        let mut last_req_at: Option<Instant> = None;
        while drain_start.elapsed() < Duration::from_millis(450) {
            if clients.iter().all(|c| c.missing_ticks.is_empty()) {
                break;
            }
            let send_req = last_req_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(20));
            if send_req {
                last_req_at = Some(Instant::now());
                let mut sent_in_burst = 0usize;
                for client in clients.iter_mut() {
                    if send_client_repair_if_due(
                        client,
                        ctx.cfg.target,
                        local_tick,
                        &mut plain_buf,
                        &mut send_buf,
                        true,
                    ) {
                        sent_in_burst += 1;
                        if sent_in_burst % 32 == 0 {
                            thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
            }
            {
                let mut rx_ctx = RxContext {
                    cfg: ctx.cfg,
                    run_start: ctx.run_start,
                    in_measure: true,
                    net_dt_s: ctx.net_dt_s,
                    recv_buf: &mut recv_buf,
                    plain_buf: &mut plain_buf,
                    stats,
                };
                drain_clients_rx_batch(clients, &mut rx_ctx, &mut rx_queue, &mut rx_pool);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }
}

struct ClientAckFlushCtx<'a> {
    cfg: &'a SwarmArgs,
    in_measure: bool,
    local_tick: u64,
    ack_every: u32,
    plain_buf: &'a mut Vec<u8>,
    send_buf: &'a mut Vec<u8>,
    stats: &'a mut WorkerStats,
}

fn flush_clients_ack_and_repair(clients: &mut [ClientSocketState], ctx: &mut ClientAckFlushCtx<'_>) {
    for client in clients {
        let has_due_missing = client
            .missing_ticks
            .iter()
            .any(|(&t, &detected_at)| client.is_missing_repair_due(t, detected_at));
        let has_due_oracle = client.pending_oracles.iter().any(|o| {
            !client.completed_ticks.contains(&o.oracle_net_tick)
                && o.received_at.elapsed() >= Duration::from_millis(45)
        });
        let tick_completed = client.highest_complete_tick != client.last_acked_complete_tick;
        let periodic_ack = !client.is_relay_bundle
            && client.highest_complete_tick.is_some()
            && ctx.local_tick.saturating_sub(client.last_ack_tx_local_tick)
                >= u64::from(ctx.ack_every.saturating_mul(2));
        let ack_due = ctx.cfg.wire_version == 2
            && (tick_completed
                || periodic_ack
                || (ctx.local_tick % u64::from(ctx.ack_every) == 0
                    && (has_due_missing || has_due_oracle)));
        if ack_due {
            send_client_ack(
                client,
                ctx.cfg.target,
                ctx.in_measure,
                ctx.local_tick,
                ctx.send_buf,
                ctx.stats,
            );
            if !ctx.cfg.no_repair {
                let _ = send_client_repair_if_due(
                    client,
                    ctx.cfg.target,
                    ctx.local_tick,
                    ctx.plain_buf,
                    ctx.send_buf,
                    false,
                );
            }
        }
    }
}

fn drain_trailing_direct_repairs(
    clients: &mut [ClientSocketState],
    ctx: &RelaySwarmRunCtx<'_>,
    local_tick: u64,
    io: &mut SwarmIoScratch,
    stats: &mut WorkerStats,
) {
    if ctx.cfg.wire_version != 2 || ctx.cfg.no_repair {
        return;
    }
    let drain_start = Instant::now();
    let mut last_req_at: Option<Instant> = None;
    while drain_start.elapsed() < Duration::from_millis(350) {
        let all_done = clients.iter().all(|c| {
            c.missing_ticks.is_empty()
                && c.pending_oracles
                    .iter()
                    .all(|o| c.completed_ticks.contains(&o.oracle_net_tick))
        });
        if all_done {
            break;
        }
        let send_req = last_req_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(15));
        if send_req {
            last_req_at = Some(Instant::now());
            for client in &mut *clients {
                let _ = send_client_repair_if_due(
                    client,
                    ctx.cfg.target,
                    local_tick,
                    &mut io.plain_buf,
                    &mut io.send_buf,
                    false,
                );
            }
        }
        {
            let mut rx_ctx = RxContext {
                cfg: ctx.cfg,
                run_start: ctx.run_start,
                in_measure: true,
                net_dt_s: ctx.net_dt_s,
                recv_buf: &mut io.recv_buf,
                plain_buf: &mut io.plain_buf,
                stats,
            };
            drain_clients_rx_batch(clients, &mut rx_ctx, &mut io.rx_queue, &mut io.rx_pool);
        }
        thread::sleep(Duration::from_micros(500));
    }
}

fn run_medium_swarm_loop(
    clients: &mut [ClientSocketState],
    ctx: &RelaySwarmRunCtx<'_>,
    ack_every: u32,
    tamper_remaining: &mut usize,
    forged_remaining: &mut usize,
    busy_samples: &mut Vec<f64>,
    stats: &mut WorkerStats,
) {
    let subslice_dt = ctx.tick_dt.div_f64(MEDIUM_SWARM_SUBSLICES as f64);
    let mut next_subslice_at = ctx.run_start
        + subslice_dt.mul_f64((ctx.worker_idx as f64) / (ctx.worker_count.max(1) as f64));
    let mut slice_idx = 0usize;
    let mut local_tick = 0u64;
    let mut io = SwarmIoScratch::new();
    let mut win_start = Instant::now();
    let mut win_work_s = 0.0f64;
    let mut win_max_lag_ms = 0.0f64;

    while ctx.run_start.elapsed() < ctx.total_dur {
        let now = Instant::now();
        if now < next_subslice_at {
            let sleep_for = next_subslice_at.saturating_duration_since(now);
            if sleep_for > Duration::from_micros(80) {
                thread::sleep(
                    (sleep_for - Duration::from_micros(40)).min(Duration::from_micros(950)),
                );
            } else {
                while Instant::now() < next_subslice_at {
                    std::hint::spin_loop();
                }
            }
            continue;
        }

        let elapsed = ctx.run_start.elapsed();
        let in_measure = elapsed >= ctx.warmup_dur;
        if in_measure {
            let lag_ms = now.saturating_duration_since(next_subslice_at).as_secs_f64() * 1000.0;
            if lag_ms > win_max_lag_ms {
                win_max_lag_ms = lag_ms;
            }
            if lag_ms > stats.max_lag_ms {
                stats.max_lag_ms = lag_ms;
            }
        }

        next_subslice_at += subslice_dt;
        if next_subslice_at + subslice_dt * 4 < Instant::now() {
            next_subslice_at = Instant::now() + subslice_dt;
        }

        let seg_t0 = Instant::now();
        if slice_idx == 0 {
            local_tick = local_tick.saturating_add(1);
        }
        let slice_start = (slice_idx * clients.len()) / MEDIUM_SWARM_SUBSLICES;
        let slice_end = ((slice_idx + 1) * clients.len()) / MEDIUM_SWARM_SUBSLICES;
        if slice_end > slice_start {
            {
                let mut tx_ctx = ClientTxScratch {
                    cfg: ctx.cfg,
                    edge_key: ctx.edge_key,
                    run_start: ctx.run_start,
                    elapsed,
                    probe_start_dur: ctx.probe_start_dur,
                    local_tick,
                    in_measure,
                    worker_idx: ctx.worker_idx,
                    tamper_remaining,
                    forged_remaining,
                    plain_buf: &mut io.plain_buf,
                    send_buf: &mut io.send_buf,
                    v1_buf: &mut io.v1_buf,
                    stats,
                };
                for client in &mut clients[slice_start..slice_end] {
                    send_single_client_input(client, &mut tx_ctx);
                }
            }
            {
                let mut rx_ctx = RxContext {
                    cfg: ctx.cfg,
                    run_start: ctx.run_start,
                    in_measure,
                    net_dt_s: ctx.net_dt_s,
                    recv_buf: &mut io.recv_buf,
                    plain_buf: &mut io.plain_buf,
                    stats,
                };
                drain_clients_rx_batch(
                    &mut clients[slice_start..slice_end],
                    &mut rx_ctx,
                    &mut io.rx_queue,
                    &mut io.rx_pool,
                );
            }
            {
                let mut ack_ctx = ClientAckFlushCtx {
                    cfg: ctx.cfg,
                    in_measure,
                    local_tick,
                    ack_every,
                    plain_buf: &mut io.plain_buf,
                    send_buf: &mut io.send_buf,
                    stats,
                };
                flush_clients_ack_and_repair(&mut clients[slice_start..slice_end], &mut ack_ctx);
            }
        }

        win_work_s += seg_t0.elapsed().as_secs_f64();
        let win_elapsed = win_start.elapsed();
        if win_elapsed >= Duration::from_secs(1) {
            let busy_pct = (win_work_s / win_elapsed.as_secs_f64()) * 100.0;
            if in_measure {
                stats.windows_total += 1;
                if win_max_lag_ms > 20.0 || busy_pct > 70.0 {
                    stats.windows_rejected += 1;
                }
                busy_samples.push(busy_pct);
                if busy_pct > stats.busy_pct_max {
                    stats.busy_pct_max = busy_pct;
                }
            }
            win_start = Instant::now();
            win_work_s = 0.0;
            win_max_lag_ms = 0.0;
        }

        slice_idx = (slice_idx + 1) % MEDIUM_SWARM_SUBSLICES;
    }

    drain_trailing_direct_repairs(clients, ctx, local_tick, &mut io, stats);
}

fn run_worker(
    worker_idx: usize,
    worker_count: usize,
    mut clients: Vec<ClientSocketState>,
    cfg: SwarmArgs,
    edge_key: [u8; 32],
    tamper_quota: usize,
    forged_quota: usize,
) -> WorkerStats {
    let mut stats = WorkerStats::default();
    if clients.is_empty() {
        return stats;
    }

    let run_start = Instant::now();
    let warmup_dur = Duration::from_secs(cfg.warmup_s);
    let total_dur = Duration::from_secs(cfg.duration_s);
    let tick_dt = Duration::from_secs_f64(1.0 / f64::from(cfg.input_hz));
    let net_dt_s = 1.0 / 30.0f32;
    let ack_every = (cfg.input_hz / 30).max(1);
    let mut next_tick_at = if cfg.sockets > 128 {
        run_start + tick_dt.mul_f64((worker_idx as f64) / (worker_count.max(1) as f64))
    } else {
        run_start
    };
    let mut local_tick: u64 = 0;

    let mut tamper_remaining = tamper_quota;
    let mut forged_remaining = forged_quota;
    let probe_start_dur = Duration::from_millis((cfg.warmup_s * 1000).max(250));
    let mut busy_samples: Vec<f64> = Vec::new();

    if cfg.sockets > 512 {
        let relay_ctx = RelaySwarmRunCtx {
            worker_idx,
            worker_count,
            cfg: &cfg,
            edge_key: &edge_key,
            run_start,
            warmup_dur,
            total_dur,
            tick_dt,
            net_dt_s,
            probe_start_dur,
        };
        run_relay_swarm_loop(
            &mut clients,
            &relay_ctx,
            &mut tamper_remaining,
            &mut forged_remaining,
            &mut busy_samples,
            &mut stats,
        );
    } else if cfg.sockets > 128 {
        let medium_ctx = RelaySwarmRunCtx {
            worker_idx,
            worker_count,
            cfg: &cfg,
            edge_key: &edge_key,
            run_start,
            warmup_dur,
            total_dur,
            tick_dt,
            net_dt_s,
            probe_start_dur,
        };
        run_medium_swarm_loop(
            &mut clients,
            &medium_ctx,
            ack_every,
            &mut tamper_remaining,
            &mut forged_remaining,
            &mut busy_samples,
            &mut stats,
        );
    } else {
        let mut io = SwarmIoScratch::new();
        let small_ctx = RelaySwarmRunCtx {
            worker_idx,
            worker_count,
            cfg: &cfg,
            edge_key: &edge_key,
            run_start,
            warmup_dur,
            total_dur,
            tick_dt,
            net_dt_s,
            probe_start_dur,
        };

        let mut win_start = Instant::now();
        let mut last_idle_rx = run_start;
        let mut win_work_s = 0.0f64;
        let mut win_max_lag_ms = 0.0f64;
        let idle_rx_interval = Duration::from_micros(450);

        while run_start.elapsed() < total_dur {
            let now = Instant::now();
            if now < next_tick_at {
                if now.saturating_duration_since(last_idle_rx) >= idle_rx_interval {
                    last_idle_rx = now;
                    let in_measure_idle = now.saturating_duration_since(run_start) >= warmup_dur;
                    let rx_t0 = Instant::now();
                    let mut rx_ctx = RxContext {
                        cfg: &cfg,
                        run_start,
                        in_measure: in_measure_idle,
                        net_dt_s,
                        recv_buf: &mut io.recv_buf,
                        plain_buf: &mut io.plain_buf,
                        stats: &mut stats,
                    };
                    drain_clients_rx_batch(
                        &mut clients,
                        &mut rx_ctx,
                        &mut io.rx_queue,
                        &mut io.rx_pool,
                    );
                    for client in &mut clients {
                        if cfg.wire_version == 2
                            && client.highest_complete_tick != client.last_acked_complete_tick
                            && (!client.is_relay_bundle || !client.missing_ticks.is_empty())
                        {
                            send_client_ack(
                                client,
                                cfg.target,
                                in_measure_idle,
                                local_tick,
                                &mut io.send_buf,
                                &mut stats,
                            );
                        }
                    }
                    win_work_s += rx_t0.elapsed().as_secs_f64();
                }
                let after_rx = Instant::now();
                if after_rx < next_tick_at {
                    let sleep_for = next_tick_at.saturating_duration_since(after_rx);
                    if sleep_for > Duration::from_micros(120) {
                        thread::sleep(
                            (sleep_for - Duration::from_micros(80)).min(idle_rx_interval),
                        );
                    } else {
                        thread::yield_now();
                    }
                }
                continue;
            }
            let elapsed = run_start.elapsed();
            let in_measure = elapsed >= warmup_dur;
            if in_measure {
                let lag_ms = now.saturating_duration_since(next_tick_at).as_secs_f64() * 1000.0;
                if lag_ms > win_max_lag_ms {
                    win_max_lag_ms = lag_ms;
                }
                if lag_ms > stats.max_lag_ms {
                    stats.max_lag_ms = lag_ms;
                }
            }

            next_tick_at += tick_dt;
            if next_tick_at + tick_dt * 4 < Instant::now() {
                next_tick_at = Instant::now() + tick_dt;
            }

            let work_t0 = Instant::now();
            local_tick = local_tick.saturating_add(1);

            {
                let mut tx_ctx = ClientTxScratch {
                    cfg: &cfg,
                    edge_key: &edge_key,
                    run_start,
                    elapsed,
                    probe_start_dur,
                    local_tick,
                    in_measure,
                    worker_idx,
                    tamper_remaining: &mut tamper_remaining,
                    forged_remaining: &mut forged_remaining,
                    plain_buf: &mut io.plain_buf,
                    send_buf: &mut io.send_buf,
                    v1_buf: &mut io.v1_buf,
                    stats: &mut stats,
                };
                for client in &mut clients {
                    send_single_client_input(client, &mut tx_ctx);
                }
            }

            {
                let mut rx_ctx = RxContext {
                    cfg: &cfg,
                    run_start,
                    in_measure,
                    net_dt_s,
                    recv_buf: &mut io.recv_buf,
                    plain_buf: &mut io.plain_buf,
                    stats: &mut stats,
                };
                drain_clients_rx_batch(
                    &mut clients,
                    &mut rx_ctx,
                    &mut io.rx_queue,
                    &mut io.rx_pool,
                );
            }

            {
                let mut ack_ctx = ClientAckFlushCtx {
                    cfg: &cfg,
                    in_measure,
                    local_tick,
                    ack_every,
                    plain_buf: &mut io.plain_buf,
                    send_buf: &mut io.send_buf,
                    stats: &mut stats,
                };
                flush_clients_ack_and_repair(&mut clients, &mut ack_ctx);
            }

            win_work_s += work_t0.elapsed().as_secs_f64();
            let win_elapsed = win_start.elapsed();
            if win_elapsed >= Duration::from_secs(1) {
                let busy_pct = (win_work_s / win_elapsed.as_secs_f64()) * 100.0;
                if in_measure {
                    stats.windows_total += 1;
                    if win_max_lag_ms > 20.0 || busy_pct > 70.0 {
                        stats.windows_rejected += 1;
                    }
                    busy_samples.push(busy_pct);
                    if busy_pct > stats.busy_pct_max {
                        stats.busy_pct_max = busy_pct;
                    }
                }
                win_start = Instant::now();
                win_work_s = 0.0;
                win_max_lag_ms = 0.0;
            }
        }

        drain_trailing_direct_repairs(&mut clients, &small_ctx, local_tick, &mut io, &mut stats);
    }

    for client in &mut clients {
        client.flush_codec4_reorder(net_dt_s);
        client.evaluate_ready_oracles(&mut stats, true);
        stats.per_socket_rx_bytes.push(client.rx_bytes_post);
        if client.stall_ticks_max > stats.stall_ticks_max {
            stats.stall_ticks_max = client.stall_ticks_max;
        }
        let hi = client.highest_tick.unwrap_or(0);
        for (&tick, &detected_at) in &client.missing_ticks {
            if cfg.no_repair || tick.saturating_add(2) < hi {
                stats.seq_gaps_post_repair += 1;
                if detected_at.elapsed() > Duration::from_millis(500) {
                    stats.gaps_over_500ms += 1;
                }
            }
        }
    }

    if !busy_samples.is_empty() {
        let sum: f64 = busy_samples.iter().sum();
        stats.busy_pct_mean = sum / (busy_samples.len() as f64);
    }
    stats
}

fn send_client_ack(
    client: &mut ClientSocketState,
    target: SocketAddr,
    in_measure: bool,
    local_tick: u64,
    send_buf: &mut Vec<u8>,
    stats: &mut WorkerStats,
) {
    if let Some(ack_hdr) = client.build_ack_header() {
        let pn = client.next_tx_pn;
        if seal_v2_datagram(
            V2PacketKind::Ack,
            client.conn_id,
            pn,
            NonceDirection::ClientToServer,
            &client.keys.c2s,
            &ack_hdr.to_bytes(),
            send_buf,
        )
        .is_ok()
        {
            client.next_tx_pn = client.next_tx_pn.saturating_add(1);
            match client.socket.send_to(send_buf, target) {
                Ok(n) => {
                    if in_measure {
                        stats.tx_bytes += n as u64;
                        stats.tx_dgrams += 1;
                    }
                }
                Err(_) => {
                    stats.send_errors += 1;
                }
            }
            client.last_acked_complete_tick = client.highest_complete_tick;
            client.last_ack_tx_local_tick = local_tick;
        }
    }
}

struct RxContext<'a> {
    cfg: &'a SwarmArgs,
    run_start: Instant,
    in_measure: bool,
    net_dt_s: f32,
    recv_buf: &'a mut [u8],
    plain_buf: &'a mut Vec<u8>,
    stats: &'a mut WorkerStats,
}

fn process_client_rx_packet(
    client: &mut ClientSocketState,
    raw: &[u8],
    rx_us: u64,
    now: Instant,
    ctx: &mut RxContext<'_>,
) {
    let cfg = ctx.cfg;
    let in_measure = ctx.in_measure;
    let net_dt_s = ctx.net_dt_s;
    let plain_buf = &mut *ctx.plain_buf;
    let stats = &mut *ctx.stats;
    let n = raw.len();

    if cfg.wire_version == 1 {
        if in_measure {
            client.rx_bytes_post += n as u64;
        }
        if let Some(ref mut ch) = client.dl_channel {
            if in_measure {
                stats.ge_trials += 1;
            }
            if ch.step_drop() {
                if in_measure {
                    stats.ge_drops += 1;
                }
                return;
            }
        }
        match RoomBundlePacket::decode(raw) {
            Ok(pkt) => {
                client.is_relay_bundle = true;
                let tick = pkt.base_tick.0 as u32;
                client.note_tick_seen(tick, now, in_measure, &mut stats.seq_gaps_pre_repair);
                let was_complete = client.completed_ticks.contains(&tick);
                if client.record_tick_part(tick, pkt.part, pkt.parts) {
                    client.missing_ticks.remove(&tick);
                    client.advance_confirmed(client.highest_tick.unwrap_or(tick));
                    if in_measure && !was_complete {
                        stats.ticks_applied += 1;
                    }
                } else if !was_complete {
                    client.missing_ticks.entry(tick).or_insert(now);
                }
            }
            Err(_) => {
                stats.decode_errors += 1;
            }
        }
        return;
    }

    let peek_kind = strata_net::wire_v2::peek_v2_conn_id(raw).ok().map(|(k, _)| k);
    if in_measure && peek_kind != Some(V2PacketKind::Control) {
        client.rx_bytes_post += n as u64;
    }
    let apply_dl_loss = matches!(
        peek_kind,
        Some(V2PacketKind::Bundle | V2PacketKind::Layer)
    );
    if apply_dl_loss {
        if let Some(ref mut ch) = client.dl_channel {
            if in_measure {
                stats.ge_trials += 1;
            }
            if ch.step_drop() {
                if in_measure {
                    stats.ge_drops += 1;
                }
                return;
            }
        }
    }

    let use_aux = matches!(
        peek_kind,
        Some(V2PacketKind::RepairData | V2PacketKind::Control | V2PacketKind::Keyframe)
    );
    let (rx_dir, rx_key, rx_win) = if use_aux {
        (
            NonceDirection::HostToEdge,
            client.keys.h2e,
            &mut client.rx_window_aux,
        )
    } else {
        (
            NonceDirection::ServerToClient,
            client.keys.s2c,
            &mut client.rx_window,
        )
    };
    let hdr = match open_v2_datagram(raw, rx_dir, &rx_key, rx_win, plain_buf) {
        Ok(h) => h,
        Err(WireV2Error::AuthFailed) => {
            stats.aead_clean_failures += 1;
            return;
        }
        Err(_) => {
            return;
        }
    };

    match hdr.kind {
        V2PacketKind::Bundle => {
            if let Ok(pkt) = RoomBundlePacket::decode(plain_buf) {
                client.is_relay_bundle = true;
                let tick = pkt.base_tick.0 as u32;
                client.note_tick_seen(tick, now, in_measure, &mut stats.seq_gaps_pre_repair);
                let was_complete = client.completed_ticks.contains(&tick);
                if client.record_tick_part(tick, pkt.part, pkt.parts) {
                    client.missing_ticks.remove(&tick);
                    client.advance_confirmed(client.highest_tick.unwrap_or(tick));
                    if in_measure && !was_complete {
                        stats.ticks_applied += 1;
                    }
                } else if !was_complete {
                    client.missing_ticks.entry(tick).or_insert(now);
                }
            } else if plain_buf.len() < 10 {
                stats.decode_errors += 1;
            } else {
                let incoming_tick = u32::from_le_bytes([
                    plain_buf[0],
                    plain_buf[1],
                    plain_buf[2],
                    plain_buf[3],
                ]);
                match client.ingest_codec4_bundle(incoming_tick, plain_buf, net_dt_s, cfg.no_repair) {
                    Ok(applied_count) => {
                        client.note_tick_seen(
                            incoming_tick,
                            now,
                            in_measure,
                            &mut stats.seq_gaps_pre_repair,
                        );
                        if client.record_tick_part(incoming_tick, 0, 1) {
                            client.missing_ticks.remove(&incoming_tick);
                            client.advance_confirmed(incoming_tick);
                        }
                        if in_measure {
                            stats.ticks_applied += applied_count;
                        }
                    }
                    Err(()) => {
                        stats.decode_errors += 1;
                    }
                }
            }
        }
        V2PacketKind::Layer => match decode_edge_fanout_part(plain_buf) {
            Ok((tick, part_idx, total_parts, records)) => {
                client.is_edge_simulcast = true;
                client.note_tick_seen(tick, now, in_measure, &mut stats.seq_gaps_pre_repair);
                let snap_entry = client.tick_snapshots.entry(tick).or_default();
                for rec in &records {
                    let replace = match snap_entry.get(&rec.body_id) {
                        Some(&(_, Some(existing))) => {
                            rec.layer.quantum_m() <= existing.quantum_m()
                        }
                        _ => true,
                    };
                    if replace {
                        snap_entry.insert(rec.body_id, (rec.to_body(), Some(rec.layer)));
                    }
                }
                client.prune_tick_snapshots();
                let was_complete = client.completed_ticks.contains(&tick);
                if client.record_tick_part(tick, part_idx, total_parts) {
                    client.missing_ticks.remove(&tick);
                    client.advance_confirmed(client.highest_tick.unwrap_or(tick));
                    if in_measure && !was_complete {
                        stats.ticks_applied += 1;
                    }
                } else if !was_complete {
                    client.missing_ticks.entry(tick).or_insert(now);
                }
            }
            Err(_) => {
                stats.decode_errors += 1;
            }
        },
        V2PacketKind::RepairData => match RepairDataPayload::decode(plain_buf) {
            Ok(rep) => {
                let mut codec4_applied: Option<u64> = None;
                if RoomBundlePacket::decode(&rep.data).is_ok() {
                    client.is_relay_bundle = true;
                } else if let Some((layer, slice_tick, records)) =
                    (client.is_edge_simulcast || client.last_bundle_tick.is_none())
                        .then(|| decode_simulcast_slice(&rep.data).ok())
                        .flatten()
                {
                    client.is_edge_simulcast = true;
                    let target_tick = if slice_tick > 0 { slice_tick } else { rep.tick };
                    let snap_entry = client.tick_snapshots.entry(target_tick).or_default();
                    for rec in &records {
                        let replace = match snap_entry.get(&rec.body_id) {
                            Some(&(_, Some(existing))) => {
                                layer.quantum_m() <= existing.quantum_m()
                            }
                            _ => true,
                        };
                        if replace {
                            snap_entry.insert(rec.body_id, (rec.to_body(), Some(layer)));
                        }
                    }
                    client.prune_tick_snapshots();
                } else {
                    match client.ingest_codec4_bundle(rep.tick, &rep.data, net_dt_s, cfg.no_repair) {
                        Ok(applied_count) => codec4_applied = Some(applied_count),
                        Err(()) => {
                            codec4_applied = Some(0);
                            stats.decode_errors += 1;
                        }
                    }
                }
                let was_complete = client.completed_ticks.contains(&rep.tick);
                let tick_complete = if client.is_edge_simulcast {
                    client.record_edge_repair_part(rep.tick, rep.part_idx, rep.total_parts)
                } else {
                    client.record_tick_part(rep.tick, rep.part_idx, rep.total_parts)
                };
                if tick_complete {
                    client.highest_tick =
                        Some(client.highest_tick.map_or(rep.tick, |h| h.max(rep.tick)));
                    if let Some(detected_at) = client.missing_ticks.remove(&rep.tick) {
                        stats.repairs_received += 1;
                        if detected_at.elapsed() > Duration::from_millis(500) {
                            stats.gaps_over_500ms += 1;
                        }
                    }
                    client.advance_confirmed(client.highest_tick.unwrap_or(rep.tick));
                }
                if in_measure {
                    if let Some(n_applied) = codec4_applied {
                        stats.ticks_applied += n_applied;
                    } else if tick_complete && !was_complete {
                        stats.ticks_applied += 1;
                    }
                }
            }
            Err(_) => {
                stats.decode_errors += 1;
            }
        },
        V2PacketKind::Keyframe => {
            if plain_buf.len() >= 8 && plain_buf[0..4] == KEYFRAME_MAGIC {
                let kf_tick = u32::from_le_bytes([
                    plain_buf[4],
                    plain_buf[5],
                    plain_buf[6],
                    plain_buf[7],
                ]);
                match Codec4Datagram::decode(&plain_buf[8..]) {
                    Ok(dg) => {
                        let digest = compute_keyframe_digest(&dg.bodies);
                        client.received_kf_digests.insert(kf_tick, digest);
                        client.try_verify_keyframe(kf_tick, stats);
                    }
                    Err(_) => {
                        stats.keyframe_hash_mismatches += 1;
                    }
                }
            } else {
                stats.keyframe_hash_mismatches += 1;
            }
        }
        V2PacketKind::Control => {
            if let Some((echo_us, obs_pos, oracle)) = decode_control_pong(plain_buf) {
                let now_us = rx_us;
                if in_measure && echo_us > 0 && now_us >= echo_us {
                    let half_rtt_ms = ((now_us - echo_us) as f64) / 2000.0;
                    stats.apply_latencies_ms.push(half_rtt_ms);
                }
                if obs_pos[0].is_finite() && obs_pos[1].is_finite() && obs_pos[2].is_finite() {
                    client.observer_pos = obs_pos;
                }
                if oracle.kf_tick > 0 {
                    client
                        .expected_kf_digests
                        .insert(oracle.kf_tick, oracle.expected_kf_digest);
                    client.try_verify_keyframe(oracle.kf_tick, stats);
                }
                if in_measure
                    && oracle.oracle_net_tick > 0
                    && !oracle.samples.is_empty()
                    && client.pending_oracles.len() < 32
                {
                    client.pending_oracles.push(PendingOracle {
                        oracle_net_tick: oracle.oracle_net_tick,
                        observer_pos: obs_pos,
                        samples: oracle.samples,
                        received_at: now,
                    });
                }
            } else if plain_buf.len() >= 5 && plain_buf[0..4] == FORGED_BATCH_ACK_MAGIC {
                if plain_buf[4] != 0 {
                    stats.forged_batches_rejected += 1;
                } else {
                    stats.forged_inputs_accepted += 1;
                }
            }
        }
        _ => {}
    }
    client.evaluate_ready_oracles(stats, false);
}

fn drain_clients_rx_batch(
    clients: &mut [ClientSocketState],
    ctx: &mut RxContext<'_>,
    rx_queue: &mut Vec<(usize, u64, Instant, Vec<u8>)>,
    rx_pool: &mut Vec<Vec<u8>>,
) {
    let run_start = ctx.run_start;
    let in_measure = ctx.in_measure;

    rx_queue.clear();
    for (c_idx, client) in clients.iter_mut().enumerate() {
        for _ in 0..32 {
            match client.socket.recv_from(ctx.recv_buf) {
                Ok((n, _from)) => {
                    let rx_now = Instant::now();
                    let rx_us = run_start.elapsed().as_micros() as u64;
                    if n > ctx.stats.max_datagram_bytes {
                        ctx.stats.max_datagram_bytes = n;
                    }
                    if in_measure {
                        ctx.stats.rx_bytes += n as u64;
                        ctx.stats.rx_dgrams += 1;
                    }
                    let mut pkt_buf = rx_pool
                        .pop()
                        .unwrap_or_else(|| Vec::with_capacity(MAX_DATAGRAM_LEN));
                    pkt_buf.clear();
                    pkt_buf.extend_from_slice(&ctx.recv_buf[..n]);
                    rx_queue.push((c_idx, rx_us, rx_now, pkt_buf));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    ctx.stats.recv_errors += 1;
                    break;
                }
            }
        }
    }

    for (c_idx, rx_us, now, mut raw_pkt) in rx_queue.drain(..) {
        process_client_rx_packet(&mut clients[c_idx], &raw_pkt, rx_us, now, ctx);
        if rx_pool.len() < 1024 {
            raw_pkt.clear();
            rx_pool.push(raw_pkt);
        }
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let cfg = parse_args(args)?;
    let psk = load_psk(cfg.psk_file.as_deref())?;
    let salt = derive_run_salt(&psk);
    let edge_key = derive_edge_key(&psk);

    let mut bound_clients: Vec<ClientSocketState> = Vec::with_capacity(cfg.sockets);
    let mut bind_attempted = 0usize;
    let mut bind_succeeded = 0usize;
    let mut eaddrinuse_count = 0usize;
    let mut actual_rcvbuf_sample = 0usize;

    for i in 0..cfg.sockets {
        bind_attempted += 1;
        let port = cfg
            .base_port
            .checked_add(i as u16)
            .ok_or_else(|| format!("port overflow at socket index {i}"))?;
        let addr = SocketAddr::new(cfg.bind_ip, port);
        match UdpSocket::bind(addr) {
            Ok(sock) => {
                if sock.set_nonblocking(true).is_err() {
                    continue;
                }
                let (act_rcv, _) = configure_udp_buffers(&sock, cfg.so_rcvbuf, 0);
                if actual_rcvbuf_sample == 0 {
                    actual_rcvbuf_sample = act_rcv;
                }
                bind_succeeded += 1;
                let conn_id = CLIENT_CONN_ID_BASE + i as u32;
                let keys = SessionKeys::from_psk(&psk, &salt, conn_id);
                let ul_ch = match cfg.loss_dir {
                    LossDir::Both | LossDir::Uplink => {
                        cfg.loss.build_channel(cfg.seed ^ (u64::from(conn_id) * 0x9E37_79B9))
                    }
                    LossDir::Downlink => None,
                };
                let dl_ch = match cfg.loss_dir {
                    LossDir::Both | LossDir::Downlink => {
                        cfg.loss.build_channel(cfg.seed ^ (u64::from(conn_id) * 0x85EB_CA6B))
                    }
                    LossDir::Uplink => None,
                };
                let angle = (i as f32) * 0.618_033_9 * std::f32::consts::TAU;
                let radius = match i % 3 {
                    0 => 18.0 + (i as f32) * 0.45,
                    1 => 145.0 + (i as f32) * 0.85,
                    _ => 380.0 + (i as f32) * 1.9,
                }
                .min(920.0);
                bound_clients.push(ClientSocketState {
                    idx: i,
                    conn_id,
                    room_id: RoomId((i / 20) as u16),
                    seat_id: SeatId((i % 20) as u16),
                    socket: sock,
                    keys,
                    rx_window: PacketNumberWindow::new(),
                    rx_window_aux: PacketNumberWindow::new(),
                    next_tx_pn: 1,
                    codec4: Codec4Session::new(300),
                    tick_snapshots: BTreeMap::new(),
                    snap_pool: Vec::with_capacity(48),
                    recent_bundles: BTreeMap::new(),
                    last_contiguous_tick: 0,
                    last_bundle_tick: None,
                    pending_oracles: Vec::new(),
                    received_kf_digests: BTreeMap::new(),
                    expected_kf_digests: BTreeMap::new(),
                    verified_kf_ticks: BTreeSet::new(),
                    history_inputs: [CompactInput8B::NEUTRAL; MAX_REDUNDANCY],
                    ul_channel: ul_ch,
                    dl_channel: dl_ch,
                    is_edge_simulcast: false,
                    is_relay_bundle: false,
                    last_repair_req_local_tick: BTreeMap::new(),
                    received_ticks: BTreeMap::new(),
                    edge_repair_parts: BTreeMap::new(),
                    completed_ticks: BTreeSet::new(),
                    missing_ticks: BTreeMap::new(),
                    first_tick: None,
                    highest_tick: None,
                    highest_complete_tick: None,
                    last_acked_complete_tick: None,
                    last_ack_tx_local_tick: 0,
                    confirmed_tick: 0,
                    last_confirmed_progress_tick: 0,
                    stall_ticks_max: 0,
                    rx_bytes_post: 0,
                    observer_pos: [radius * angle.cos(), 0.901, radius * angle.sin()],
                });
            }
            Err(e) => {
                if e.kind() == io::ErrorKind::AddrInUse {
                    eaddrinuse_count += 1;
                }
            }
        }
    }

    if bind_succeeded == 0 {
        return Err(format!(
            "swarm failed to bind any sockets on {}:{}.. ({} EADDRINUSE)",
            cfg.bind_ip, cfg.base_port, eaddrinuse_count
        ));
    }

    let worker_count = cfg.threads.min(bound_clients.len()).max(1);
    let mut shards: Vec<Vec<ClientSocketState>> = (0..worker_count).map(|_| Vec::new()).collect();
    for (idx, client) in bound_clients.into_iter().enumerate() {
        shards[idx % worker_count].push(client);
    }

    let mut handles = Vec::with_capacity(worker_count);
    for (w_idx, shard) in shards.into_iter().enumerate() {
        let base_tamper = cfg.tamper / worker_count;
        let extra_tamper = usize::from(w_idx < (cfg.tamper % worker_count));
        let tamper_quota = base_tamper + extra_tamper;

        let base_forged = cfg.forged_host_inputs / worker_count;
        let extra_forged = usize::from(w_idx < (cfg.forged_host_inputs % worker_count));
        let forged_quota = base_forged + extra_forged;

        let w_cfg = cfg.clone();
        handles.push(thread::spawn(move || {
            run_worker(
                w_idx,
                worker_count,
                shard,
                w_cfg,
                edge_key,
                tamper_quota,
                forged_quota,
            )
        }));
    }

    let mut total = WorkerStats::default();
    let mut worker_busy_pct = Vec::with_capacity(worker_count);
    for h in handles {
        let w = h
            .join()
            .map_err(|_| "swarm worker thread panicked".to_string())?;
        total.tx_bytes += w.tx_bytes;
        total.rx_bytes += w.rx_bytes;
        total.tx_dgrams += w.tx_dgrams;
        total.rx_dgrams += w.rx_dgrams;
        total.send_errors += w.send_errors;
        total.recv_errors += w.recv_errors;
        total.aead_clean_failures += w.aead_clean_failures;
        total.tamper_sent += w.tamper_sent;
        total.forged_batches_sent += w.forged_batches_sent;
        total.forged_batches_rejected += w.forged_batches_rejected;
        total.forged_inputs_accepted += w.forged_inputs_accepted;
        total.decode_errors += w.decode_errors;
        total.seq_gaps_pre_repair += w.seq_gaps_pre_repair;
        total.seq_gaps_post_repair += w.seq_gaps_post_repair;
        total.gaps_over_500ms += w.gaps_over_500ms;
        total.stall_ticks_max = total.stall_ticks_max.max(w.stall_ticks_max);
        total.keyframe_hash_mismatches += w.keyframe_hash_mismatches;
        total.state_checksums_matched += w.state_checksums_matched;
        total.repairs_received += w.repairs_received;
        total.ticks_applied += w.ticks_applied;
        total.reconstruction_samples_checked += w.reconstruction_samples_checked;
        total.reconstruction_within_eps += w.reconstruction_within_eps;
        total.max_datagram_bytes = total.max_datagram_bytes.max(w.max_datagram_bytes);
        total.ge_trials += w.ge_trials;
        total.ge_drops += w.ge_drops;
        total.windows_total += w.windows_total;
        total.windows_rejected += w.windows_rejected;
        if w.max_lag_ms > total.max_lag_ms {
            total.max_lag_ms = w.max_lag_ms;
        }
        if w.busy_pct_max > total.busy_pct_max {
            total.busy_pct_max = w.busy_pct_max;
        }
        worker_busy_pct.push(w.busy_pct_mean);
        total.apply_latencies_ms.extend(w.apply_latencies_ms);
        total.per_socket_rx_bytes.extend(w.per_socket_rx_bytes);
    }

    let measure_s = cfg.duration_s.saturating_sub(cfg.warmup_s).max(1) as f64;
    let lat_stats = StatsMs::from_samples(&total.apply_latencies_ms);
    let mut per_client_kbps: Vec<f64> = total
        .per_socket_rx_bytes
        .iter()
        .map(|&b| (b as f64) / 1000.0 / measure_s)
        .collect();
    per_client_kbps.sort_by(|a, b| a.total_cmp(b));
    let dl_median = median_f64(&per_client_kbps);
    let dl_p99 = percentile_sorted(&per_client_kbps, 0.99);

    let invalid_windows_pct = if total.windows_total > 0 {
        (total.windows_rejected as f64) * 100.0 / (total.windows_total as f64)
    } else {
        0.0
    };
    let measured_loss_pct = if total.ge_trials > 0 {
        (total.ge_drops as f64) * 100.0 / (total.ge_trials as f64)
    } else {
        0.0
    };
    let within_eps_pct = if total.reconstruction_samples_checked > 0 {
        (total.reconstruction_within_eps as f64) * 100.0
            / (total.reconstruction_samples_checked as f64)
    } else {
        0.0
    };

    let mut report = NetbenchReport::new(
        "swarm",
        &cfg.scenario,
        &cfg.side,
        cfg.run_index,
        cfg.duration_s,
        cfg.warmup_s,
    );
    report.question1_limiter.worker_busy_pct = worker_busy_pct.clone();
    report.question1_limiter.generator_busy_max_pct = total.busy_pct_max;
    report.question1_limiter.cpu_thread_busy_pct = if !worker_busy_pct.is_empty() {
        worker_busy_pct.iter().sum::<f64>() / (worker_busy_pct.len() as f64)
    } else {
        0.0
    };
    report.question1_limiter.limiter_tag = if total.busy_pct_max > 70.0 {
        "generator".to_string()
    } else {
        "network".to_string()
    };

    report.question2_tuning.so_rcvbuf_requested = cfg.so_rcvbuf;
    report.question2_tuning.so_rcvbuf_actual = actual_rcvbuf_sample;
    report.question2_tuning.pacing_mode = format!(
        "swarm-{}sockets-{}threads-{}hz",
        cfg.sockets, worker_count, cfg.input_hz
    );
    report.question2_tuning.worker_count = worker_count;
    report.question2_tuning.wire_version = cfg.wire_version;
    report.question2_tuning.repair_enabled = !cfg.no_repair && cfg.wire_version == 2;

    report.question3_limits.tx_bytes_per_s = (total.tx_bytes as f64) / measure_s;
    report.question3_limits.rx_bytes_per_s = (total.rx_bytes as f64) / measure_s;
    report.question3_limits.tx_datagrams_per_s = (total.tx_dgrams as f64) / measure_s;
    report.question3_limits.rx_datagrams_per_s = (total.rx_dgrams as f64) / measure_s;
    report.question3_limits.max_datagram_bytes = total.max_datagram_bytes;

    report.question4_errors.send_errors = total.send_errors;
    report.question4_errors.recv_errors = total.recv_errors;
    report.question4_errors.aead_clean_failures = total.aead_clean_failures;
    report.question4_errors.tamper_sent = total.tamper_sent;
    report.question4_errors.forged_batches_sent = total.forged_batches_sent;
    report.question4_errors.forged_batches_rejected = total.forged_batches_rejected;
    report.question4_errors.forged_inputs_accepted = total.forged_inputs_accepted;
    report.question4_errors.decode_errors = total.decode_errors;
    report.question4_errors.seq_gaps_pre_repair = total.seq_gaps_pre_repair;
    report.question4_errors.seq_gaps_post_repair = total.seq_gaps_post_repair;
    report.question4_errors.gaps_over_500ms = total.gaps_over_500ms;
    report.question4_errors.stall_ticks_max = total.stall_ticks_max;
    report.question4_errors.keyframe_hash_mismatches = total.keyframe_hash_mismatches;
    report.question4_errors.bind_attempted = bind_attempted;
    report.question4_errors.bind_succeeded = bind_succeeded;
    report.question4_errors.eaddrinuse_count = eaddrinuse_count;
    report.question4_errors.measured_loss_pct = measured_loss_pct;
    report.question4_errors.injected_loss_pct = cfg.loss.theoretical_loss_pct();
    report.question4_errors.repairs_received = total.repairs_received;

    report.question6_assumptions.client_apply_latency_p50_ms = lat_stats.p50;
    report.question6_assumptions.client_apply_latency_p99_ms = lat_stats.p99;
    report.question6_assumptions.client_apply_latency_p999_ms = lat_stats.p999;
    report.question6_assumptions.per_client_downlink_kbps_median = dl_median;
    report.question6_assumptions.per_client_downlink_kbps_p99 = dl_p99;
    report.question6_assumptions.notes.push(
        "client apply latency estimated as RTT/2 via echoed server tick stamps (no clock sync required)".to_string(),
    );
    report.question6_assumptions.notes.push(
        "ground-truth reconstruction checks compare exact net_tick snapshots against unquantized server transforms using epsilon_m(dist) + 0.003 m (direct Codec4 2.79 mm escape half-step) or epsilon_m(dist) + layer.quantum_m() * 0.87 (edge simulcast); Control oracle metadata is excluded from per-client game downlink KB/s".to_string(),
    );
    report.question6_assumptions.notes.push(
        "workload motion formula: 0.90 rad/s continuous turning (rate-normalized by input_hz); bit-0 jumps every 40 s staggered by 151 * client_idx ticks".to_string(),
    );
    if cfg.sockets > 512 && !cfg.input_hz_explicit {
        report.question6_assumptions.notes.push(format!(
            "{}-socket relay mode runs 30 Hz x 25-subslice RX/repair polling and 1 Hz staggered non-redundant (count=1) discrete seat input updates ({} uplink inputs/s alongside {} 30 Hz downlink bundles/s) to remain below macOS XNU lo0 single-queue dlil_input_thread burst drops",
            cfg.sockets,
            cfg.sockets,
            cfg.sockets * 30
        ));
    }

    report.question7_happened.datagrams_sent = total.tx_dgrams;
    report.question7_happened.datagrams_received = total.rx_dgrams;
    report.question7_happened.ticks_applied = total.ticks_applied;
    report.question7_happened.reconstruction_samples_checked = total.reconstruction_samples_checked;
    report.question7_happened.reconstruction_within_eps = total.reconstruction_within_eps;
    report.question7_happened.reconstruction_within_eps_pct = within_eps_pct;
    report.question7_happened.state_checksums_matched = total.state_checksums_matched;
    report.question7_happened.encoded_bytes_consumed = total.rx_bytes;

    report.validity.generator_lag_max_ms = total.max_lag_ms;
    report.validity.windows_total = total.windows_total;
    report.validity.windows_rejected = total.windows_rejected;
    report.validity.invalid_windows_pct = invalid_windows_pct;
    report.validity.valid = invalid_windows_pct <= 10.0 && bind_succeeded == bind_attempted;

    report.finalize_and_write(cfg.report.as_deref())
}
