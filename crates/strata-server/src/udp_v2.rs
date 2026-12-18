use std::collections::BTreeMap;
use std::io;
use std::net::{SocketAddr, UdpSocket};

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
    open_v2_datagram, peek_v2_conn_id, seal_v2_datagram, DownlinkRepairHeader, NonceDirection,
    PacketNumberWindow, PublicationHistory128, RepairDataPayload, RepairOutcome, RepairReqPayload,
    SessionKeys, V2Header, V2PacketKind, WireV2Error, REPAIR_DATA_MAX_BODY_LEN,
};

pub const MAX_PEER_PENDING_REPAIRS: usize = 128;
const MAX_REPAIRS_PER_REQUEST: usize = 64;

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
        }
    }

    pub fn seal_datagram(&mut self, kind: V2PacketKind, plaintext: &[u8]) -> Result<Vec<u8>, WireV2Error> {
        let pn = self.next_tx_pn;
        let key = self.keys.key_for(self.tx_dir);
        let mut out = Vec::new();
        seal_v2_datagram(kind, self.conn_id, pn, self.tx_dir, key, plaintext, &mut out)?;
        self.next_tx_pn = self.next_tx_pn.saturating_add(1);
        Ok(out)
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
    pub repair_queue_drops: u64,
    pub keyframes_needed: u64,
    pub budget_hit: bool,
}

pub struct UdpV2Transport {
    pub socket: UdpSocket,
    pub history: PublicationHistory128,
    config: UdpV2Config,
    readback: SocketBufferReadback,
    peers: BTreeMap<u32, PeerEndpoint>,
    recv_buf: Vec<u8>,
}

impl UdpV2Transport {
    pub fn bind(config: UdpV2Config) -> Result<(Self, SocketBufferReadback), io::Error> {
        let socket = UdpSocket::bind(config.bind)?;
        socket.set_nonblocking(true)?;
        let readback = configure_socket_buffers(&socket, config.so_rcvbuf, config.so_sndbuf);
        let transport = Self {
            socket,
            history: PublicationHistory128::new(),
            config,
            readback,
            peers: BTreeMap::new(),
            recv_buf: vec![0u8; MAX_DATAGRAM_LEN + 64],
        };
        Ok((transport, readback))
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
    }

    fn queue_repair_for_peer(
        history: &PublicationHistory128,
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
