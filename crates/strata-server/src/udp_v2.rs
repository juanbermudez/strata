use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
use core::ffi::c_void;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
use std::os::fd::AsRawFd;

use strata_net::codec4::{Codec4DecodedFrame, Codec4Session};
use strata_net::wire::MAX_DATAGRAM_LEN;
use strata_net::wire_v2::{
    check_v2_pn, open_v2_datagram, peek_v2_conn_id, seal_v2_datagram, DownlinkRepairHeader,
    NonceDirection, PacketNumberWindow, PublicationHistory128, RepairDataPayload, RepairOutcome,
    RepairReqPayload, SessionKeys, V2Header, V2PacketKind, WireV2Error, REPAIR_DATA_MAX_BODY_LEN,
};

pub const MAX_PEER_PENDING_REPAIRS: usize = 128;
pub const DEFAULT_TX_WORKERS: usize = 4;
const MAX_REPAIRS_PER_REQUEST: usize = 64;
const MAX_REPAIR_DEDUPE_ENTRIES: usize = 256;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SOL_SOCKET: i32 = 0xffff;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SO_SNDBUF: i32 = 0x1001;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SO_RCVBUF: i32 = 0x1002;

#[cfg(any(target_os = "linux", target_os = "android"))]
const SOL_SOCKET: i32 = 1;
#[cfg(any(target_os = "linux", target_os = "android"))]
const SO_SNDBUF: i32 = 7;
#[cfg(any(target_os = "linux", target_os = "android"))]
const SO_RCVBUF: i32 = 8;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
extern "C" {
    fn setsockopt(
        socket: i32,
        level: i32,
        option_name: i32,
        option_value: *const c_void,
        option_len: u32,
    ) -> i32;
    fn getsockopt(
        socket: i32,
        level: i32,
        option_name: i32,
        option_value: *mut c_void,
        option_len: *mut u32,
    ) -> i32;
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
fn set_and_read_sockbuf(fd: i32, opt_name: i32, requested: usize) -> usize {
    if requested > 0 {
        let clamped = requested.min(i32::MAX as usize) as i32;
        let _ = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                opt_name,
                (&clamped as *const i32).cast::<c_void>(),
                core::mem::size_of::<i32>() as u32,
            )
        };
    }
    let mut actual: i32 = 0;
    let mut len: u32 = core::mem::size_of::<i32>() as u32;
    let rc = unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            opt_name,
            (&mut actual as *mut i32).cast::<c_void>(),
            &mut len as *mut u32,
        )
    };
    if rc == 0 && actual > 0 {
        actual as usize
    } else {
        0
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
fn configure_socket_buffers(
    socket: &UdpSocket,
    requested_rcvbuf: usize,
    requested_sndbuf: usize,
) -> SocketBufferReadback {
    let fd = socket.as_raw_fd();
    let actual_rcvbuf = set_and_read_sockbuf(fd, SO_RCVBUF, requested_rcvbuf);
    let actual_sndbuf = set_and_read_sockbuf(fd, SO_SNDBUF, requested_sndbuf);
    SocketBufferReadback {
        requested_rcvbuf,
        actual_rcvbuf,
        requested_sndbuf,
        actual_sndbuf,
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
)))]
fn configure_socket_buffers(
    _socket: &UdpSocket,
    requested_rcvbuf: usize,
    requested_sndbuf: usize,
) -> SocketBufferReadback {
    SocketBufferReadback {
        requested_rcvbuf,
        actual_rcvbuf: 0,
        requested_sndbuf,
        actual_sndbuf: 0,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepairDampingConfig {
    pub max_repairs_per_peer_per_tick: usize,
    pub max_global_repairs_per_tick: usize,
    pub dedupe_window_ticks: u32,
}

impl Default for RepairDampingConfig {
    fn default() -> Self {
        Self {
            max_repairs_per_peer_per_tick: 8,
            max_global_repairs_per_tick: 256,
            dedupe_window_ticks: 4,
        }
    }
}

impl RepairDampingConfig {
    pub const fn unbounded() -> Self {
        Self {
            max_repairs_per_peer_per_tick: usize::MAX,
            max_global_repairs_per_tick: usize::MAX,
            dedupe_window_ticks: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UdpV2Config {
    pub bind: SocketAddr,
    pub recv_budget: usize,
    pub so_rcvbuf: usize,
    pub so_sndbuf: usize,
}

impl Default for UdpV2Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            recv_budget: 4096,
            so_rcvbuf: 4 * 1024 * 1024,
            so_sndbuf: 4 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SocketBufferReadback {
    pub requested_rcvbuf: usize,
    pub actual_rcvbuf: usize,
    pub requested_sndbuf: usize,
    pub actual_sndbuf: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointSendOutcome {
    pub conn_id: u32,
    pub bytes_sent: usize,
    pub err: Option<io::ErrorKind>,
}

#[derive(Clone, Debug)]
pub struct PeerEndpoint {
    pub conn_id: u32,
    pub addr: SocketAddr,
    pub keys: SessionKeys,
    pub rx_dir: NonceDirection,
    pub tx_dir: NonceDirection,
    pub rx_window: PacketNumberWindow,
    pub next_tx_pn: u64,
    pub latest_ack: DownlinkRepairHeader,
    pub codec4: Codec4Session,
    pub last_decoded_frame: Option<Codec4DecodedFrame>,
    pub pending_repairs: Vec<Vec<u8>>,
    pub migrations: u64,
    pub needs_keyframe: Option<u32>,
    repairs_this_tick: usize,
    recent_repairs: BTreeMap<(u32, u8), u32>,
}

impl PeerEndpoint {
    pub fn new(
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
        rx_dir: NonceDirection,
        tx_dir: NonceDirection,
    ) -> Self {
        Self {
            conn_id,
            addr,
            keys,
            rx_dir,
            tx_dir,
            rx_window: PacketNumberWindow::new(),
            next_tx_pn: 1,
            latest_ack: DownlinkRepairHeader::default(),
            codec4: Codec4Session::default(),
            last_decoded_frame: None,
            pending_repairs: Vec::new(),
            migrations: 0,
            needs_keyframe: None,
            repairs_this_tick: 0,
            recent_repairs: BTreeMap::new(),
        }
    }

    pub fn seal_datagram(&mut self, kind: V2PacketKind, plaintext: &[u8]) -> Result<Vec<u8>, WireV2Error> {
        check_v2_pn(self.next_tx_pn)?;
        let pn = self.next_tx_pn;
        let key = self.keys.key_for(self.tx_dir);
        let mut out = Vec::new();
        seal_v2_datagram(kind, self.conn_id, pn, self.tx_dir, key, plaintext, &mut out)?;
        self.next_tx_pn = self.next_tx_pn.saturating_add(1);
        Ok(out)
    }

    fn prune_recent_repairs(&mut self, server_tick: u32, dedupe_window_ticks: u32) {
        if dedupe_window_ticks == 0 {
            self.recent_repairs.clear();
            return;
        }
        self.recent_repairs
            .retain(|_, &mut sent_tick| server_tick.saturating_sub(sent_tick) < dedupe_window_ticks);
        while self.recent_repairs.len() > MAX_REPAIR_DEDUPE_ENTRIES {
            let Some(&oldest_key) = self.recent_repairs.keys().next() else {
                break;
            };
            self.recent_repairs.remove(&oldest_key);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedDatagram {
    pub conn_id: u32,
    pub from: SocketAddr,
    pub migrated: bool,
    pub header: V2Header,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecvPollStats {
    pub received: u64,
    pub accepted: u64,
    pub auth_failed: u64,
    pub unknown_conn: u64,
    pub replay_rejected: u64,
    pub bad_format: u64,
    pub migrations: u64,
    pub repair_requests: u64,
    pub repairs_queued: u64,
    pub repairs_damped: u64,
    pub repair_queue_drops: u64,
    pub keyframes_needed: u64,
    pub budget_hit: bool,
}

pub struct UdpV2Transport {
    pub socket: UdpSocket,
    pub history: PublicationHistory128,
    config: UdpV2Config,
    repair_damping: RepairDampingConfig,
    server_tick: u32,
    global_repairs_this_tick: usize,
    readback: SocketBufferReadback,
    peers: BTreeMap<u32, PeerEndpoint>,
    recv_buf: Vec<u8>,
}

impl UdpV2Transport {
    pub fn bind(config: UdpV2Config) -> Result<(Self, SocketBufferReadback), io::Error> {
        Self::bind_with_damping(config, RepairDampingConfig::default())
    }

    pub fn bind_with_damping(
        config: UdpV2Config,
        repair_damping: RepairDampingConfig,
    ) -> Result<(Self, SocketBufferReadback), io::Error> {
        let socket = UdpSocket::bind(config.bind)?;
        socket.set_nonblocking(true)?;
        let readback = configure_socket_buffers(&socket, config.so_rcvbuf, config.so_sndbuf);
        let transport = Self {
            socket,
            history: PublicationHistory128::new(),
            config,
            repair_damping,
            server_tick: 0,
            global_repairs_this_tick: 0,
            readback,
            peers: BTreeMap::new(),
            recv_buf: vec![0u8; MAX_DATAGRAM_LEN + 64],
        };
        Ok((transport, readback))
    }

    pub fn repair_damping(&self) -> RepairDampingConfig {
        self.repair_damping
    }

    pub fn set_repair_damping(&mut self, config: RepairDampingConfig) {
        self.repair_damping = config;
        if config.dedupe_window_ticks == 0 {
            for peer in self.peers.values_mut() {
                peer.recent_repairs.clear();
            }
        }
    }

    pub fn server_tick(&self) -> u32 {
        self.server_tick
    }

    pub fn set_server_tick(&mut self, tick: u32) {
        if tick > self.server_tick {
            self.server_tick = tick;
            self.global_repairs_this_tick = 0;
            let dedupe = self.repair_damping.dedupe_window_ticks;
            for peer in self.peers.values_mut() {
                peer.repairs_this_tick = 0;
                peer.prune_recent_repairs(tick, dedupe);
            }
        }
    }

    pub fn advance_server_tick(&mut self) {
        let next = self.server_tick.saturating_add(1);
        self.set_server_tick(next);
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn config(&self) -> &UdpV2Config {
        &self.config
    }

    pub fn readback(&self) -> SocketBufferReadback {
        self.readback
    }

    pub fn register_peer(
        &mut self,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
    ) -> &mut PeerEndpoint {
        self.register_peer_with_dirs(
            conn_id,
            addr,
            keys,
            NonceDirection::ClientToServer,
            NonceDirection::ServerToClient,
        )
    }

    pub fn register_peer_with_dirs(
        &mut self,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
        rx_dir: NonceDirection,
        tx_dir: NonceDirection,
    ) -> &mut PeerEndpoint {
        self.peers
            .entry(conn_id)
            .and_modify(|peer| {
                peer.addr = addr;
                peer.keys = keys.clone();
                peer.rx_dir = rx_dir;
                peer.tx_dir = tx_dir;
            })
            .or_insert_with(|| PeerEndpoint::new(conn_id, addr, keys, rx_dir, tx_dir))
    }

    pub fn remove_peer(&mut self, conn_id: u32) -> Option<PeerEndpoint> {
        self.peers.remove(&conn_id)
    }

    pub fn peer(&self, conn_id: u32) -> Option<&PeerEndpoint> {
        self.peers.get(&conn_id)
    }

    pub fn peer_mut(&mut self, conn_id: u32) -> Option<&mut PeerEndpoint> {
        self.peers.get_mut(&conn_id)
    }

    pub fn peer_count(&self) -> usize {
        self.peers.len()
    }

    pub fn peer_ids(&self) -> Vec<u32> {
        self.peers.keys().copied().collect()
    }

    pub fn record_publication(&mut self, tick: u32, parts: Vec<Vec<u8>>) {
        self.history.record_tick(tick, parts);
        if tick > self.server_tick {
            self.set_server_tick(tick);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_repair_for_peer(
        history: &PublicationHistory128,
        damping: RepairDampingConfig,
        server_tick: u32,
        global_repairs_this_tick: &mut usize,
        peer: &mut PeerEndpoint,
        tick: u32,
        held_parts_mask: u64,
        outcome: RepairOutcome,
        queued_for_req: &mut usize,
        stats: &mut RecvPollStats,
    ) -> bool {
        match outcome {
            RepairOutcome::Parts(parts) => {
                let Some(total_parts) = history.part_count(tick) else {
                    return false;
                };
                let missing_mask =
                    DownlinkRepairHeader::missing_parts_mask(total_parts, held_parts_mask);
                let mut part_iter = parts.into_iter();
                let mut encoded_payload = Vec::new();
                for part_idx in 0..total_parts {
                    if ((missing_mask >> part_idx) & 1) == 0 {
                        continue;
                    }
                    let Some(data) = part_iter.next() else {
                        break;
                    };
                    if data.len() > REPAIR_DATA_MAX_BODY_LEN {
                        continue;
                    }
                    if damping.dedupe_window_ticks > 0 {
                        if let Some(&sent_at) = peer.recent_repairs.get(&(tick, part_idx)) {
                            if server_tick.saturating_sub(sent_at) < damping.dedupe_window_ticks {
                                stats.repairs_damped += 1;
                                continue;
                            }
                        }
                    }
                    if peer.repairs_this_tick >= damping.max_repairs_per_peer_per_tick
                        || *global_repairs_this_tick >= damping.max_global_repairs_per_tick
                    {
                        stats.repairs_damped += 1;
                        continue;
                    }
                    if peer.pending_repairs.len() >= MAX_PEER_PENDING_REPAIRS
                        || *queued_for_req >= MAX_REPAIRS_PER_REQUEST
                    {
                        stats.repair_queue_drops += 1;
                        return true;
                    }
                    let repair_msg = RepairDataPayload {
                        tick,
                        part_idx,
                        total_parts,
                        data,
                    };
                    if repair_msg.encode(&mut encoded_payload).is_err() {
                        continue;
                    }
                    if let Ok(dgram) =
                        peer.seal_datagram(V2PacketKind::RepairData, &encoded_payload)
                    {
                        if dgram.len() <= MAX_DATAGRAM_LEN {
                            peer.pending_repairs.push(dgram);
                            *queued_for_req += 1;
                            peer.repairs_this_tick += 1;
                            *global_repairs_this_tick += 1;
                            if damping.dedupe_window_ticks > 0 {
                                peer.recent_repairs.insert((tick, part_idx), server_tick);
                                if peer.recent_repairs.len() > MAX_REPAIR_DEDUPE_ENTRIES {
                                    peer.prune_recent_repairs(
                                        server_tick,
                                        damping.dedupe_window_ticks,
                                    );
                                }
                            }
                            stats.repairs_queued += 1;
                        }
                    }
                }
                false
            }
            RepairOutcome::ExpiredNeedsKeyframe { oldest_retained } => {
                peer.needs_keyframe = Some(oldest_retained);
                stats.keyframes_needed += 1;
                false
            }
        }
    }

    pub fn poll_recv(&mut self, out: &mut Vec<ReceivedDatagram>) -> Result<RecvPollStats, io::Error> {
        let mut stats = RecvPollStats::default();
        let budget = self.config.recv_budget;
        if budget == 0 {
            return Ok(stats);
        }

        let mut plaintext = Vec::new();
        for processed in 0..budget {
            let (n, from) = match self.socket.recv_from(&mut self.recv_buf) {
                Ok(received) => received,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(stats);
                }
                Err(err) => return Err(err),
            };
            stats.received += 1;

            if n > MAX_DATAGRAM_LEN {
                stats.bad_format += 1;
                if processed + 1 == budget {
                    stats.budget_hit = true;
                }
                continue;
            }

            let raw = &self.recv_buf[..n];
            let Ok((_kind, conn_id)) = peek_v2_conn_id(raw) else {
                stats.bad_format += 1;
                if processed + 1 == budget {
                    stats.budget_hit = true;
                }
                continue;
            };

            let Some(peer) = self.peers.get_mut(&conn_id) else {
                stats.unknown_conn += 1;
                if processed + 1 == budget {
                    stats.budget_hit = true;
                }
                continue;
            };

            let rx_key = *peer.keys.key_for(peer.rx_dir);
            let was_initialized = peer.rx_window.is_initialized();
            let prev_highest = peer.rx_window.highest;
            let header = match open_v2_datagram(
                raw,
                peer.rx_dir,
                &rx_key,
                &mut peer.rx_window,
                &mut plaintext,
            ) {
                Ok(hdr) => hdr,
                Err(WireV2Error::AuthFailed) => {
                    stats.auth_failed += 1;
                    if processed + 1 == budget {
                        stats.budget_hit = true;
                    }
                    continue;
                }
                Err(WireV2Error::ReplayOrStale) => {
                    stats.replay_rejected += 1;
                    if processed + 1 == budget {
                        stats.budget_hit = true;
                    }
                    continue;
                }
                Err(_) => {
                    stats.bad_format += 1;
                    if processed + 1 == budget {
                        stats.budget_hit = true;
                    }
                    continue;
                }
            };

            stats.accepted += 1;
            let migrated = peer.addr != from && (!was_initialized || header.pn > prev_highest);
            if migrated {
                peer.addr = from;
                peer.migrations += 1;
                stats.migrations += 1;
            }

            match header.kind {
                V2PacketKind::Ack => {
                    if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&plaintext) {
                        peer.latest_ack = ack_hdr;
                        peer.codec4.on_ack(ack_hdr.ack_tick, ack_hdr.ack_mask);
                        if let Some((repair_tick, outcome)) =
                            self.history.request_from_header(&ack_hdr)
                        {
                            stats.repair_requests += 1;
                            let mut queued_for_req = 0usize;
                            let _ = Self::queue_repair_for_peer(
                                &self.history,
                                self.repair_damping,
                                self.server_tick,
                                &mut self.global_repairs_this_tick,
                                peer,
                                repair_tick,
                                ack_hdr.parts_mask,
                                outcome,
                                &mut queued_for_req,
                                &mut stats,
                            );
                        }
                    }
                }
                V2PacketKind::RepairReq => {
                    if let Ok(req) = RepairReqPayload::decode(&plaintext) {
                        stats.repair_requests += 1;
                        let mut merged: BTreeMap<u32, u64> = BTreeMap::new();
                        for entry in req.entries {
                            merged
                                .entry(entry.tick)
                                .and_modify(|mask| *mask |= entry.held_parts_mask)
                                .or_insert(entry.held_parts_mask);
                        }
                        let mut queued_for_req = 0usize;
                        for (tick, held_parts_mask) in merged {
                            let outcome = self
                                .history
                                .request_from_received(tick, held_parts_mask);
                            if Self::queue_repair_for_peer(
                                &self.history,
                                self.repair_damping,
                                self.server_tick,
                                &mut self.global_repairs_this_tick,
                                peer,
                                tick,
                                held_parts_mask,
                                outcome,
                                &mut queued_for_req,
                                &mut stats,
                            ) {
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }

            out.push(ReceivedDatagram {
                conn_id,
                from,
                migrated,
                header,
                payload: plaintext.clone(),
            });

            if processed + 1 == budget {
                stats.budget_hit = true;
            }
        }

        Ok(stats)
    }

    fn send_one(&self, conn_id: u32, addr: SocketAddr, bytes: &[u8]) -> EndpointSendOutcome {
        match self.socket.send_to(bytes, addr) {
            Ok(n) if n == bytes.len() => EndpointSendOutcome {
                conn_id,
                bytes_sent: n,
                err: None,
            },
            Ok(n) => EndpointSendOutcome {
                conn_id,
                bytes_sent: n,
                err: Some(io::ErrorKind::WriteZero),
            },
            Err(err) => EndpointSendOutcome {
                conn_id,
                bytes_sent: 0,
                err: Some(err.kind()),
            },
        }
    }

    pub fn send_to_peer(
        &mut self,
        conn_id: u32,
        kind: V2PacketKind,
        plaintext: &[u8],
    ) -> EndpointSendOutcome {
        let Some(peer) = self.peers.get_mut(&conn_id) else {
            return EndpointSendOutcome {
                conn_id,
                bytes_sent: 0,
                err: Some(io::ErrorKind::NotFound),
            };
        };
        let addr = peer.addr;
        let Ok(dgram) = peer.seal_datagram(kind, plaintext) else {
            return EndpointSendOutcome {
                conn_id,
                bytes_sent: 0,
                err: Some(io::ErrorKind::InvalidInput),
            };
        };
        self.send_one(conn_id, addr, &dgram)
    }

    pub fn send_peer_batch(
        &mut self,
        messages: &[(u32, V2PacketKind, &[u8])],
    ) -> Vec<EndpointSendOutcome> {
        let mut outcomes = Vec::with_capacity(messages.len());
        for &(conn_id, kind, plaintext) in messages {
            outcomes.push(self.send_to_peer(conn_id, kind, plaintext));
        }
        outcomes
    }

    pub fn send_sealed_batch(&self, packets: &[(u32, &[u8])]) -> Vec<EndpointSendOutcome> {
        let mut outcomes = Vec::with_capacity(packets.len());
        for &(conn_id, bytes) in packets {
            let outcome = match self.peers.get(&conn_id) {
                Some(peer) => self.send_one(conn_id, peer.addr, bytes),
                None => EndpointSendOutcome {
                    conn_id,
                    bytes_sent: 0,
                    err: Some(io::ErrorKind::NotFound),
                },
            };
            outcomes.push(outcome);
        }
        outcomes
    }

    pub fn send_raw_batch(&self, packets: &[(u32, SocketAddr, &[u8])]) -> Vec<EndpointSendOutcome> {
        let mut outcomes = Vec::with_capacity(packets.len());
        for &(conn_id, addr, bytes) in packets {
            outcomes.push(self.send_one(conn_id, addr, bytes));
        }
        outcomes
    }

    pub fn flush_repairs(&mut self) -> Vec<EndpointSendOutcome> {
        let mut queued = Vec::new();
        for (&conn_id, peer) in &mut self.peers {
            let addr = peer.addr;
            for dgram in peer.pending_repairs.drain(..) {
                queued.push((conn_id, addr, dgram));
            }
        }
        let mut outcomes = Vec::with_capacity(queued.len());
        for (conn_id, addr, dgram) in queued {
            outcomes.push(self.send_one(conn_id, addr, &dgram));
        }
        outcomes
    }
}

#[inline]
pub fn tx_worker_for_room(room_id: u64, tx_workers: usize) -> usize {
    (room_id as usize) % tx_workers.max(1)
}

#[derive(Clone, Debug)]
pub struct RoomPartitionRelayConfig {
    pub bind: SocketAddr,
    pub tx_workers: usize,
    pub channel_capacity: usize,
    pub recv_budget: usize,
    pub so_rcvbuf: usize,
    pub so_sndbuf: usize,
    pub repair_damping: RepairDampingConfig,
}

impl Default for RoomPartitionRelayConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            tx_workers: DEFAULT_TX_WORKERS,
            channel_capacity: 1024,
            recv_budget: 4096,
            so_rcvbuf: 4 * 1024 * 1024,
            so_sndbuf: 4 * 1024 * 1024,
            repair_damping: RepairDampingConfig::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayReceivedDatagram {
    pub room_id: u64,
    pub conn_id: u32,
    pub from: SocketAddr,
    pub migrated: bool,
    pub header: V2Header,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomPartitionRelayStats {
    pub rx_received: u64,
    pub rx_accepted: u64,
    pub rx_auth_failed: u64,
    pub rx_unknown_conn: u64,
    pub rx_replay_rejected: u64,
    pub repair_requests: u64,
    pub repairs_queued: u64,
    pub repairs_damped: u64,
    pub keyframes_needed: u64,
    pub tx_channel_drops: u64,
    pub tx_packets_per_worker: Vec<u64>,
    pub tx_bytes_per_worker: Vec<u64>,
    pub tx_errors_per_worker: Vec<u64>,
}

struct SharedRelayCounters {
    rx_received: AtomicU64,
    rx_accepted: AtomicU64,
    rx_auth_failed: AtomicU64,
    rx_unknown_conn: AtomicU64,
    rx_replay_rejected: AtomicU64,
    repair_requests: AtomicU64,
    repairs_queued: AtomicU64,
    repairs_damped: AtomicU64,
    keyframes_needed: AtomicU64,
    tx_channel_drops: AtomicU64,
    tx_packets_per_worker: Vec<AtomicU64>,
    tx_bytes_per_worker: Vec<AtomicU64>,
    tx_errors_per_worker: Vec<AtomicU64>,
}

impl SharedRelayCounters {
    fn new(tx_workers: usize) -> Self {
        Self {
            rx_received: AtomicU64::new(0),
            rx_accepted: AtomicU64::new(0),
            rx_auth_failed: AtomicU64::new(0),
            rx_unknown_conn: AtomicU64::new(0),
            rx_replay_rejected: AtomicU64::new(0),
            repair_requests: AtomicU64::new(0),
            repairs_queued: AtomicU64::new(0),
            repairs_damped: AtomicU64::new(0),
            keyframes_needed: AtomicU64::new(0),
            tx_channel_drops: AtomicU64::new(0),
            tx_packets_per_worker: (0..tx_workers).map(|_| AtomicU64::new(0)).collect(),
            tx_bytes_per_worker: (0..tx_workers).map(|_| AtomicU64::new(0)).collect(),
            tx_errors_per_worker: (0..tx_workers).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    fn snapshot(&self) -> RoomPartitionRelayStats {
        let rx_accepted = self.rx_accepted.load(Ordering::Acquire);
        RoomPartitionRelayStats {
            rx_received: self.rx_received.load(Ordering::Relaxed),
            rx_accepted,
            rx_auth_failed: self.rx_auth_failed.load(Ordering::Relaxed),
            rx_unknown_conn: self.rx_unknown_conn.load(Ordering::Relaxed),
            rx_replay_rejected: self.rx_replay_rejected.load(Ordering::Relaxed),
            repair_requests: self.repair_requests.load(Ordering::Relaxed),
            repairs_queued: self.repairs_queued.load(Ordering::Relaxed),
            repairs_damped: self.repairs_damped.load(Ordering::Relaxed),
            keyframes_needed: self.keyframes_needed.load(Ordering::Relaxed),
            tx_channel_drops: self.tx_channel_drops.load(Ordering::Relaxed),
            tx_packets_per_worker: self
                .tx_packets_per_worker
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect(),
            tx_bytes_per_worker: self
                .tx_bytes_per_worker
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect(),
            tx_errors_per_worker: self
                .tx_errors_per_worker
                .iter()
                .map(|c| c.load(Ordering::Relaxed))
                .collect(),
        }
    }
}

enum RxControl {
    RegisterPeer {
        room_id: u64,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
        rx_dir: NonceDirection,
        ack: SyncSender<()>,
    },
    RemovePeer {
        conn_id: u32,
        ack: SyncSender<()>,
    },
    RecordPublication {
        room_id: u64,
        tick: u32,
        parts: Vec<Vec<u8>>,
        ack: SyncSender<()>,
    },
    AdvanceTick {
        ack: SyncSender<()>,
    },
    SetDamping {
        config: RepairDampingConfig,
        ack: SyncSender<()>,
    },
}

enum TxCommand {
    RegisterPeer {
        room_id: u64,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
        tx_dir: NonceDirection,
        initial_next_tx_pn: u64,
        ack: Option<SyncSender<()>>,
    },
    RemovePeer {
        conn_id: u32,
        ack: Option<SyncSender<Option<(SessionKeys, u64)>>>,
    },
    UpdatePeerAddr {
        conn_id: u32,
        addr: SocketAddr,
    },
    FanoutRoom {
        room_id: u64,
        kind: V2PacketKind,
        plaintext: Vec<u8>,
    },
    SendPeer {
        conn_id: u32,
        kind: V2PacketKind,
        plaintext: Vec<u8>,
    },
}

struct RxPeerState {
    room_id: u64,
    addr: SocketAddr,
    keys: SessionKeys,
    rx_dir: NonceDirection,
    rx_window: PacketNumberWindow,
    repairs_this_tick: usize,
    recent_repairs: BTreeMap<(u32, u8), u32>,
}

impl RxPeerState {
    fn prune_recent_repairs(&mut self, server_tick: u32, dedupe_window_ticks: u32) {
        if dedupe_window_ticks == 0 {
            self.recent_repairs.clear();
            return;
        }
        self.recent_repairs
            .retain(|_, &mut sent_tick| server_tick.saturating_sub(sent_tick) < dedupe_window_ticks);
        while self.recent_repairs.len() > MAX_REPAIR_DEDUPE_ENTRIES {
            let Some(&oldest_key) = self.recent_repairs.keys().next() else {
                break;
            };
            self.recent_repairs.remove(&oldest_key);
        }
    }
}

struct TxPeerState {
    room_id: u64,
    addr: SocketAddr,
    keys: SessionKeys,
    tx_dir: NonceDirection,
    next_tx_pn: u64,
}

impl TxPeerState {
    fn seal_into(
        &mut self,
        conn_id: u32,
        kind: V2PacketKind,
        plaintext: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), WireV2Error> {
        check_v2_pn(self.next_tx_pn)?;
        let pn = self.next_tx_pn;
        let key = self.keys.key_for(self.tx_dir);
        seal_v2_datagram(kind, conn_id, pn, self.tx_dir, key, plaintext, out)?;
        self.next_tx_pn = self.next_tx_pn.saturating_add(1);
        Ok(())
    }
}

pub struct RoomPartitionRelay {
    local_addr: SocketAddr,
    readback: SocketBufferReadback,
    tx_workers: usize,
    running: Arc<AtomicBool>,
    counters: Arc<SharedRelayCounters>,
    peer_workers: Mutex<BTreeMap<u32, usize>>,
    rx_ctrl: Option<SyncSender<RxControl>>,
    tx_senders: Vec<SyncSender<TxCommand>>,
    rx_out: Mutex<Receiver<RelayReceivedDatagram>>,
    rx_handle: Option<JoinHandle<()>>,
    tx_handles: Vec<JoinHandle<()>>,
}

impl RoomPartitionRelay {
    pub fn start(config: RoomPartitionRelayConfig) -> io::Result<Self> {
        if config.tx_workers == 0 || config.channel_capacity == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tx_workers and channel_capacity must be >= 1",
            ));
        }

        let rx_socket = UdpSocket::bind(config.bind)?;
        rx_socket.set_nonblocking(true)?;
        let readback = configure_socket_buffers(&rx_socket, config.so_rcvbuf, config.so_sndbuf);
        let local_addr = rx_socket.local_addr()?;

        let tx_workers = config.tx_workers;
        let running = Arc::new(AtomicBool::new(true));
        let counters = Arc::new(SharedRelayCounters::new(tx_workers));

        let mut tx_senders = Vec::with_capacity(tx_workers);
        let mut tx_handles = Vec::with_capacity(tx_workers);
        for worker_idx in 0..tx_workers {
            let tx_sock = rx_socket.try_clone()?;
            let (tx_sender, tx_receiver) = mpsc::sync_channel::<TxCommand>(config.channel_capacity);
            tx_senders.push(tx_sender);
            let worker_counters = Arc::clone(&counters);
            let handle = thread::Builder::new()
                .name(format!("strata-relay-tx-{worker_idx}"))
                .spawn(move || {
                    run_tx_worker(worker_idx, tx_sock, tx_receiver, worker_counters);
                })?;
            tx_handles.push(handle);
        }

        let (rx_ctrl_tx, rx_ctrl_rx) = mpsc::sync_channel::<RxControl>(config.channel_capacity);
        let (rx_out_tx, rx_out_rx) =
            mpsc::sync_channel::<RelayReceivedDatagram>(config.channel_capacity);

        let rx_running = Arc::clone(&running);
        let rx_counters = Arc::clone(&counters);
        let rx_tx_senders = tx_senders.clone();
        let recv_budget = config.recv_budget.max(1);
        let repair_damping = config.repair_damping;

        let rx_handle = thread::Builder::new()
            .name("strata-relay-rx".into())
            .spawn(move || {
                run_rx_worker(
                    rx_socket,
                    rx_running,
                    rx_ctrl_rx,
                    rx_out_tx,
                    rx_tx_senders,
                    rx_counters,
                    recv_budget,
                    repair_damping,
                );
            })?;

        Ok(Self {
            local_addr,
            readback,
            tx_workers,
            running,
            counters,
            peer_workers: Mutex::new(BTreeMap::new()),
            rx_ctrl: Some(rx_ctrl_tx),
            tx_senders,
            rx_out: Mutex::new(rx_out_rx),
            rx_handle: Some(rx_handle),
            tx_handles,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn readback(&self) -> SocketBufferReadback {
        self.readback
    }

    pub fn tx_worker_count(&self) -> usize {
        self.tx_workers
    }

    pub fn worker_for_room(&self, room_id: u64) -> usize {
        tx_worker_for_room(room_id, self.tx_workers)
    }

    fn send_rx_ctrl(&self, cmd: RxControl, ack_rx: Receiver<()>) -> io::Result<()> {
        let Some(ctrl) = self.rx_ctrl.as_ref() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
        };
        ctrl.send(cmd)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "rx worker stopped"))?;
        ack_rx
            .recv()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "rx worker closed"))
    }

    pub fn register_peer(
        &self,
        room_id: u64,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
    ) -> io::Result<()> {
        self.register_peer_with_dirs(
            room_id,
            conn_id,
            addr,
            keys,
            NonceDirection::ClientToServer,
            NonceDirection::ServerToClient,
        )
    }

    pub fn register_peer_with_dirs(
        &self,
        room_id: u64,
        conn_id: u32,
        addr: SocketAddr,
        keys: SessionKeys,
        rx_dir: NonceDirection,
        tx_dir: NonceDirection,
    ) -> io::Result<()> {
        let mut peer_workers = match self.peer_workers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let worker = self.worker_for_room(room_id);
        let mut initial_next_tx_pn = 1u64;
        if let Some(&prev_worker) = peer_workers.get(&conn_id) {
            if prev_worker != worker {
                let Some(prev_tx_sender) = self.tx_senders.get(prev_worker) else {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
                };
                let (rm_ack_tx, rm_ack_rx) = mpsc::sync_channel(1);
                prev_tx_sender
                    .send(TxCommand::RemovePeer {
                        conn_id,
                        ack: Some(rm_ack_tx),
                    })
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker stopped"))?;
                let removed = rm_ack_rx
                    .recv()
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker closed"))?;
                peer_workers.remove(&conn_id);
                if let Some((prev_keys, prev_next_tx_pn)) = removed {
                    if prev_keys == keys {
                        initial_next_tx_pn = prev_next_tx_pn.max(1);
                    }
                }
            }
        }

        let Some(tx_sender) = self.tx_senders.get(worker) else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
        };
        let (tx_ack_tx, tx_ack_rx) = mpsc::sync_channel(1);
        tx_sender
            .send(TxCommand::RegisterPeer {
                room_id,
                conn_id,
                addr,
                keys: keys.clone(),
                tx_dir,
                initial_next_tx_pn,
                ack: Some(tx_ack_tx),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker stopped"))?;
        tx_ack_rx
            .recv()
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker closed"))?;
        peer_workers.insert(conn_id, worker);

        let (rx_ack_tx, rx_ack_rx) = mpsc::sync_channel(1);
        self.send_rx_ctrl(
            RxControl::RegisterPeer {
                room_id,
                conn_id,
                addr,
                keys,
                rx_dir,
                ack: rx_ack_tx,
            },
            rx_ack_rx,
        )
    }

    pub fn remove_peer(&self, room_id: u64, conn_id: u32) -> io::Result<()> {
        let mut peer_workers = match self.peer_workers.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let (rx_ack_tx, rx_ack_rx) = mpsc::sync_channel(1);
        self.send_rx_ctrl(
            RxControl::RemovePeer {
                conn_id,
                ack: rx_ack_tx,
            },
            rx_ack_rx,
        )?;
        let worker = peer_workers
            .remove(&conn_id)
            .unwrap_or_else(|| self.worker_for_room(room_id));
        let Some(tx_sender) = self.tx_senders.get(worker) else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
        };
        let (tx_ack_tx, tx_ack_rx) = mpsc::sync_channel(1);
        tx_sender
            .send(TxCommand::RemovePeer {
                conn_id,
                ack: Some(tx_ack_tx),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker stopped"))?;
        tx_ack_rx
            .recv()
            .map(|_| ())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "tx worker closed"))
    }

    pub fn record_publication(
        &self,
        room_id: u64,
        tick: u32,
        parts: Vec<Vec<u8>>,
    ) -> io::Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_rx_ctrl(
            RxControl::RecordPublication {
                room_id,
                tick,
                parts,
                ack: ack_tx,
            },
            ack_rx,
        )
    }

    pub fn advance_tick(&self) -> io::Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_rx_ctrl(RxControl::AdvanceTick { ack: ack_tx }, ack_rx)
    }

    pub fn set_repair_damping(&self, config: RepairDampingConfig) -> io::Result<()> {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        self.send_rx_ctrl(
            RxControl::SetDamping {
                config,
                ack: ack_tx,
            },
            ack_rx,
        )
    }

    pub fn fanout_room(
        &self,
        room_id: u64,
        kind: V2PacketKind,
        plaintext: Vec<u8>,
    ) -> io::Result<()> {
        let worker = self.worker_for_room(room_id);
        let Some(tx_sender) = self.tx_senders.get(worker) else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
        };
        match tx_sender.try_send(TxCommand::FanoutRoom {
            room_id,
            kind,
            plaintext,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.counters
                    .tx_channel_drops
                    .fetch_add(1, Ordering::Relaxed);
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "tx worker channel full",
                ))
            }
            Err(TrySendError::Disconnected(_)) => {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "tx worker stopped"))
            }
        }
    }

    pub fn send_to_peer(
        &self,
        room_id: u64,
        conn_id: u32,
        kind: V2PacketKind,
        plaintext: Vec<u8>,
    ) -> io::Result<()> {
        let worker = self.worker_for_room(room_id);
        let Some(tx_sender) = self.tx_senders.get(worker) else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "relay stopped"));
        };
        match tx_sender.try_send(TxCommand::SendPeer {
            conn_id,
            kind,
            plaintext,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.counters
                    .tx_channel_drops
                    .fetch_add(1, Ordering::Relaxed);
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "tx worker channel full",
                ))
            }
            Err(TrySendError::Disconnected(_)) => {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "tx worker stopped"))
            }
        }
    }

    pub fn drain_received(&self, out: &mut Vec<RelayReceivedDatagram>) -> usize {
        let mut count = 0usize;
        if let Ok(rx) = self.rx_out.lock() {
            while let Ok(msg) = rx.try_recv() {
                out.push(msg);
                count += 1;
            }
        }
        count
    }

    pub fn stats(&self) -> RoomPartitionRelayStats {
        self.counters.snapshot()
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Release);
        self.rx_ctrl.take();
        if let Some(handle) = self.rx_handle.take() {
            let _ = handle.join();
        }
        self.tx_senders.clear();
        for handle in self.tx_handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for RoomPartitionRelay {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_tx_worker(
    worker_idx: usize,
    socket: UdpSocket,
    rx: Receiver<TxCommand>,
    counters: Arc<SharedRelayCounters>,
) {
    let mut peers: BTreeMap<u32, TxPeerState> = BTreeMap::new();
    let mut rooms: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
    let mut wire_buf = Vec::with_capacity(MAX_DATAGRAM_LEN);

    while let Ok(cmd) = rx.recv() {
        match cmd {
            TxCommand::RegisterPeer {
                room_id,
                conn_id,
                addr,
                keys,
                tx_dir,
                initial_next_tx_pn,
                ack,
            } => {
                let mut next_tx_pn = initial_next_tx_pn.max(1);
                if let Some(prev) = peers.get(&conn_id) {
                    if prev.keys == keys {
                        next_tx_pn = next_tx_pn.max(prev.next_tx_pn);
                    }
                }
                if let Some(prev) = peers.insert(
                    conn_id,
                    TxPeerState {
                        room_id,
                        addr,
                        keys,
                        tx_dir,
                        next_tx_pn,
                    },
                ) {
                    if prev.room_id != room_id {
                        if let Some(members) = rooms.get_mut(&prev.room_id) {
                            members.retain(|&id| id != conn_id);
                        }
                    }
                }
                let members = rooms.entry(room_id).or_default();
                if !members.contains(&conn_id) {
                    members.push(conn_id);
                }
                if let Some(ack_tx) = ack {
                    let _ = ack_tx.send(());
                }
            }
            TxCommand::RemovePeer { conn_id, ack } => {
                let removed = if let Some(prev) = peers.remove(&conn_id) {
                    if let Some(members) = rooms.get_mut(&prev.room_id) {
                        members.retain(|&id| id != conn_id);
                    }
                    Some((prev.keys, prev.next_tx_pn))
                } else {
                    None
                };
                if let Some(ack_tx) = ack {
                    let _ = ack_tx.send(removed);
                }
            }
            TxCommand::UpdatePeerAddr { conn_id, addr } => {
                if let Some(peer) = peers.get_mut(&conn_id) {
                    peer.addr = addr;
                }
            }
            TxCommand::FanoutRoom {
                room_id,
                kind,
                plaintext,
            } => {
                let Some(members) = rooms.get(&room_id) else {
                    continue;
                };
                for &conn_id in members {
                    let Some(peer) = peers.get_mut(&conn_id) else {
                        continue;
                    };
                    if peer.seal_into(conn_id, kind, &plaintext, &mut wire_buf).is_err() {
                        counters.tx_errors_per_worker[worker_idx].fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    match socket.send_to(&wire_buf, peer.addr) {
                        Ok(n) if n == wire_buf.len() => {
                            counters.tx_packets_per_worker[worker_idx]
                                .fetch_add(1, Ordering::Relaxed);
                            counters.tx_bytes_per_worker[worker_idx]
                                .fetch_add(n as u64, Ordering::Relaxed);
                        }
                        _ => {
                            counters.tx_errors_per_worker[worker_idx]
                                .fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            TxCommand::SendPeer {
                conn_id,
                kind,
                plaintext,
            } => {
                let Some(peer) = peers.get_mut(&conn_id) else {
                    continue;
                };
                if peer.seal_into(conn_id, kind, &plaintext, &mut wire_buf).is_err() {
                    counters.tx_errors_per_worker[worker_idx].fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                match socket.send_to(&wire_buf, peer.addr) {
                    Ok(n) if n == wire_buf.len() => {
                        counters.tx_packets_per_worker[worker_idx].fetch_add(1, Ordering::Relaxed);
                        counters.tx_bytes_per_worker[worker_idx]
                            .fetch_add(n as u64, Ordering::Relaxed);
                    }
                    _ => {
                        counters.tx_errors_per_worker[worker_idx].fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_rx_worker(
    socket: UdpSocket,
    running: Arc<AtomicBool>,
    rx_ctrl: Receiver<RxControl>,
    rx_out: SyncSender<RelayReceivedDatagram>,
    tx_senders: Vec<SyncSender<TxCommand>>,
    counters: Arc<SharedRelayCounters>,
    recv_budget: usize,
    mut damping: RepairDampingConfig,
) {
    let tx_workers = tx_senders.len().max(1);
    let mut peers: BTreeMap<u32, RxPeerState> = BTreeMap::new();
    let mut histories: BTreeMap<u64, PublicationHistory128> = BTreeMap::new();
    let mut server_tick = 0u32;
    let mut global_repairs_this_tick = 0usize;
    let mut recv_buf = vec![0u8; MAX_DATAGRAM_LEN + 64];
    let mut plaintext = Vec::with_capacity(MAX_DATAGRAM_LEN);
    let mut repair_payload = Vec::with_capacity(MAX_DATAGRAM_LEN);

    while running.load(Ordering::Acquire) {
        let mut did_work = false;
        while let Ok(ctrl) = rx_ctrl.try_recv() {
            did_work = true;
            match ctrl {
                RxControl::RegisterPeer {
                    room_id,
                    conn_id,
                    addr,
                    keys,
                    rx_dir,
                    ack,
                } => {
                    let rx_window = match peers.get(&conn_id) {
                        Some(prev) if prev.keys == keys && prev.rx_dir == rx_dir => {
                            prev.rx_window.clone()
                        }
                        _ => PacketNumberWindow::new(),
                    };
                    peers.insert(
                        conn_id,
                        RxPeerState {
                            room_id,
                            addr,
                            keys,
                            rx_dir,
                            rx_window,
                            repairs_this_tick: 0,
                            recent_repairs: BTreeMap::new(),
                        },
                    );
                    let _ = ack.send(());
                }
                RxControl::RemovePeer { conn_id, ack } => {
                    peers.remove(&conn_id);
                    let _ = ack.send(());
                }
                RxControl::RecordPublication {
                    room_id,
                    tick,
                    parts,
                    ack,
                } => {
                    histories.entry(room_id).or_default().record_tick(tick, parts);
                    if tick > server_tick {
                        server_tick = tick;
                        global_repairs_this_tick = 0;
                        let dedupe = damping.dedupe_window_ticks;
                        for peer in peers.values_mut() {
                            peer.repairs_this_tick = 0;
                            peer.prune_recent_repairs(server_tick, dedupe);
                        }
                    }
                    let _ = ack.send(());
                }
                RxControl::AdvanceTick { ack } => {
                    server_tick = server_tick.saturating_add(1);
                    global_repairs_this_tick = 0;
                    let dedupe = damping.dedupe_window_ticks;
                    for peer in peers.values_mut() {
                        peer.repairs_this_tick = 0;
                        peer.prune_recent_repairs(server_tick, dedupe);
                    }
                    let _ = ack.send(());
                }
                RxControl::SetDamping { config, ack } => {
                    damping = config;
                    if damping.dedupe_window_ticks == 0 {
                        for peer in peers.values_mut() {
                            peer.recent_repairs.clear();
                        }
                    }
                    let _ = ack.send(());
                }
            }
        }

        for _ in 0..recv_budget {
            let (n, from) = match socket.recv_from(&mut recv_buf) {
                Ok(pair) => pair,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            };
            did_work = true;
            counters.rx_received.fetch_add(1, Ordering::Relaxed);
            if n > MAX_DATAGRAM_LEN {
                continue;
            }
            let raw = &recv_buf[..n];
            let Ok((_kind, conn_id)) = peek_v2_conn_id(raw) else {
                continue;
            };
            let Some(peer) = peers.get_mut(&conn_id) else {
                counters.rx_unknown_conn.fetch_add(1, Ordering::Relaxed);
                continue;
            };

            let rx_key = *peer.keys.key_for(peer.rx_dir);
            let was_initialized = peer.rx_window.is_initialized();
            let prev_highest = peer.rx_window.highest;
            let header = match open_v2_datagram(
                raw,
                peer.rx_dir,
                &rx_key,
                &mut peer.rx_window,
                &mut plaintext,
            ) {
                Ok(hdr) => hdr,
                Err(WireV2Error::AuthFailed) => {
                    counters.rx_auth_failed.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Err(WireV2Error::ReplayOrStale) => {
                    counters.rx_replay_rejected.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                Err(_) => continue,
            };

            let room_id = peer.room_id;
            let worker = tx_worker_for_room(room_id, tx_workers);
            let mut migrated = false;
            if peer.addr != from && (!was_initialized || header.pn > prev_highest) {
                match tx_senders[worker].try_send(TxCommand::UpdatePeerAddr {
                    conn_id,
                    addr: from,
                }) {
                    Ok(()) => {
                        peer.addr = from;
                        migrated = true;
                    }
                    Err(TrySendError::Full(_)) => {
                        counters.tx_channel_drops.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => {}
                }
            }

            match header.kind {
                V2PacketKind::Ack => {
                    if let Ok(ack_hdr) = DownlinkRepairHeader::from_bytes(&plaintext) {
                        if let Some(history) = histories.get(&room_id) {
                            if let Some((repair_tick, outcome)) =
                                history.request_from_header(&ack_hdr)
                            {
                                counters.repair_requests.fetch_add(1, Ordering::Relaxed);
                                dispatch_relay_repair(
                                    history,
                                    damping,
                                    server_tick,
                                    &mut global_repairs_this_tick,
                                    peer,
                                    conn_id,
                                    repair_tick,
                                    ack_hdr.parts_mask,
                                    outcome,
                                    &tx_senders[worker],
                                    &counters,
                                    &mut repair_payload,
                                );
                            }
                        }
                    }
                }
                V2PacketKind::RepairReq => {
                    if let Ok(req) = RepairReqPayload::decode(&plaintext) {
                        if let Some(history) = histories.get(&room_id) {
                            counters.repair_requests.fetch_add(1, Ordering::Relaxed);
                            let mut merged: BTreeMap<u32, u64> = BTreeMap::new();
                            for entry in req.entries {
                                merged
                                    .entry(entry.tick)
                                    .and_modify(|mask| *mask |= entry.held_parts_mask)
                                    .or_insert(entry.held_parts_mask);
                            }
                            for (tick, held_parts_mask) in merged {
                                let outcome =
                                    history.request_from_received(tick, held_parts_mask);
                                dispatch_relay_repair(
                                    history,
                                    damping,
                                    server_tick,
                                    &mut global_repairs_this_tick,
                                    peer,
                                    conn_id,
                                    tick,
                                    held_parts_mask,
                                    outcome,
                                    &tx_senders[worker],
                                    &counters,
                                    &mut repair_payload,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }

            let _ = rx_out.try_send(RelayReceivedDatagram {
                room_id,
                conn_id,
                from,
                migrated,
                header,
                payload: plaintext.clone(),
            });
            counters.rx_accepted.fetch_add(1, Ordering::Release);
        }

        if !did_work {
            thread::sleep(Duration::from_micros(200));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_relay_repair(
    history: &PublicationHistory128,
    damping: RepairDampingConfig,
    server_tick: u32,
    global_repairs_this_tick: &mut usize,
    peer: &mut RxPeerState,
    conn_id: u32,
    tick: u32,
    held_parts_mask: u64,
    outcome: RepairOutcome,
    tx_sender: &SyncSender<TxCommand>,
    counters: &SharedRelayCounters,
    encoded_payload: &mut Vec<u8>,
) {
    match outcome {
        RepairOutcome::Parts(parts) => {
            let Some(total_parts) = history.part_count(tick) else {
                return;
            };
            let missing_mask =
                DownlinkRepairHeader::missing_parts_mask(total_parts, held_parts_mask);
            let mut part_iter = parts.into_iter();
            for part_idx in 0..total_parts {
                if ((missing_mask >> part_idx) & 1) == 0 {
                    continue;
                }
                let Some(data) = part_iter.next() else {
                    break;
                };
                if data.len() > REPAIR_DATA_MAX_BODY_LEN {
                    continue;
                }
                if damping.dedupe_window_ticks > 0 {
                    if let Some(&sent_at) = peer.recent_repairs.get(&(tick, part_idx)) {
                        if server_tick.saturating_sub(sent_at) < damping.dedupe_window_ticks {
                            counters.repairs_damped.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                if peer.repairs_this_tick >= damping.max_repairs_per_peer_per_tick
                    || *global_repairs_this_tick >= damping.max_global_repairs_per_tick
                {
                    counters.repairs_damped.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                let repair_msg = RepairDataPayload {
                    tick,
                    part_idx,
                    total_parts,
                    data,
                };
                if repair_msg.encode(encoded_payload).is_err() {
                    continue;
                }
                match tx_sender.try_send(TxCommand::SendPeer {
                    conn_id,
                    kind: V2PacketKind::RepairData,
                    plaintext: encoded_payload.clone(),
                }) {
                    Ok(()) => {
                        peer.repairs_this_tick += 1;
                        *global_repairs_this_tick += 1;
                        if damping.dedupe_window_ticks > 0 {
                            peer.recent_repairs.insert((tick, part_idx), server_tick);
                            if peer.recent_repairs.len() > MAX_REPAIR_DEDUPE_ENTRIES {
                                peer.prune_recent_repairs(
                                    server_tick,
                                    damping.dedupe_window_ticks,
                                );
                            }
                        }
                        counters.repairs_queued.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Full(_)) => {
                        counters.tx_channel_drops.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => return,
                }
            }
        }
        RepairOutcome::ExpiredNeedsKeyframe { .. } => {
            counters.keyframes_needed.fetch_add(1, Ordering::Relaxed);
        }
    }
}
