use std::collections::{BTreeMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::time::Instant;

use strata_core::DetHasher;
use strata_guest::{
    GuestBayManager, GuestTrap, ModuleDigest, NoHost, SignedGuestError, SignedModuleAllowList, Val,
};
use strata_net::codec4::{BodyStateSample, SimulcastLayerKind, SimulcastLayerRecord};
use strata_net::keys::{KeyScheduleError, SessionTicket};
use strata_net::wire::MAX_DATAGRAM_LEN;
use strata_net::wire_v2::{
    seal_v2_datagram, NonceDirection, SessionKeys, V2PacketKind, V2_MAX_PLAINTEXT_LEN,
};
use strata_net::CompactInput8B;
use strata_server::edge::{
    EdgeAoiConfig, EdgeFanoutDatagram, EdgeSeatObserver, EdgeSimulcastSplitter, SealedInputBatch,
};
use strata_world::scene::EntityRecord;
use strata_world::{ExternalEvent, SceneDoc, TickInputs, World, WorldSnapshotDelta};

pub const MAX_FAILOVER_TAIL_TICKS: u32 = 300;
const KEYFRAME_MAGIC: [u8; 4] = *b"SSK1";
const ROLLBACK_HISTORY_CAP: usize = 128;
const MUTATOR_SLOT: usize = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityMode {
    Rollback,
    Server,
}

impl AuthorityMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rollback => "rollback",
            Self::Server => "server",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportMode {
    Direct,
    Edge,
}

impl TransportMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Edge => "edge",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ShellConfig {
    pub authority: AuthorityMode,
    pub transport: TransportMode,
    pub bind_addr: String,
    pub edge_addr: Option<String>,
    pub max_seats: usize,
    pub sim_hz: u32,
    pub net_hz: u32,
    pub keyframe_interval_ticks: u32,
    pub issuer_secret: [u8; 32],
    pub mutator_fuel_per_tick: u64,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            authority: AuthorityMode::Server,
            transport: TransportMode::Direct,
            bind_addr: String::from("127.0.0.1:0"),
            edge_addr: None,
            max_seats: 128,
            sim_hz: 60,
            net_hz: 30,
            keyframe_interval_ticks: 600,
            issuer_secret: [0u8; 32],
            mutator_fuel_per_tick: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedTapeKeyframe {
    pub tick: u32,
    pub state_hash: u64,
    pub snapshot_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailoverReport {
    pub keyframe_tick: u32,
    pub target_tick: u32,
    pub replayed_ticks: u32,
    pub elapsed_us: u64,
    pub final_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutatorError {
    DigestNotAllowed(ModuleDigest),
    FuelExhausted,
    Trap(GuestTrap),
    Guest(SignedGuestError),
}

impl From<SignedGuestError> for MutatorError {
    fn from(err: SignedGuestError) -> Self {
        match err {
            SignedGuestError::DigestNotAllowed(d) => Self::DigestNotAllowed(d),
            SignedGuestError::Trap(GuestTrap::OutOfFuel) => Self::FuelExhausted,
            SignedGuestError::Trap(trap) => Self::Trap(trap),
            other => Self::Guest(other),
        }
    }
}

#[derive(Clone, Debug)]
pub struct TickEmitStats {
    pub tick: u32,
    pub state_hash: u64,
    pub emitted_datagrams: usize,
    pub max_datagram_bytes: usize,
    pub total_bytes: usize,
    pub direct_send_errors: u64,
    pub captured_keyframe: bool,
    pub mutator_result: Option<Result<Option<i64>, MutatorError>>,
}

pub trait MatchAdapter: Send {
    fn tick(&self) -> u32;
    fn state_hash(&self) -> u64;
    fn apply_seat_inputs(&mut self, tick: u32, inputs: &[(u16, CompactInput8B)]);
    fn step_tick(&mut self);
    fn capture_keyframe(&self) -> Vec<u8>;
    fn restore_keyframe(&mut self, tick: u32, bytes: &[u8]) -> Result<(), String>;
    fn build_seat_datagram(&mut self, seat_id: u16, out: &mut Vec<u8>) -> Result<usize, String>;

    fn collect_simulcast_layers(
        &self,
        _l2: &mut Vec<SimulcastLayerRecord>,
        _l1: &mut Vec<SimulcastLayerRecord>,
        _l0: &mut Vec<SimulcastLayerRecord>,
    ) {
    }
}

#[derive(Clone, Debug)]
pub struct DefaultWorldAdapter {
    world: World,
    tick: u32,
    seats: BTreeMap<u16, BodyStateSample>,
    last_buttons: BTreeMap<u16, u16>,
    pending_inputs: Vec<(u16, CompactInput8B)>,
}

impl DefaultWorldAdapter {
    pub fn with_seed(seed: u64) -> Self {
        let mut doc = SceneDoc::new("strata-server-shell");
        doc.seed = seed;
        doc.entities
            .insert(String::from("arena_origin"), EntityRecord::default());
        let world = World::from_scene(&doc).expect("scene valid");
        Self {
            world,
            tick: 0,
            seats: BTreeMap::new(),
            last_buttons: BTreeMap::new(),
            pending_inputs: Vec::new(),
        }
    }

    pub fn world(&self) -> &World {
        &self.world
    }

    pub fn seat_body(&self, seat_id: u16) -> Option<&BodyStateSample> {
        self.seats.get(&seat_id)
    }

    fn spawn_seat(seat_id: u16) -> BodyStateSample {
        let col = f32::from(seat_id % 16);
        let row = f32::from(seat_id / 16);
        BodyStateSample {
            x: col * 40.0,
            y: 1.0,
            z: row * 40.0,
            vx: 0.0,
            vz: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            grounded: true,
        }
    }
}

impl Default for DefaultWorldAdapter {
    fn default() -> Self {
        Self::with_seed(0x57A7_A004)
    }
}

impl MatchAdapter for DefaultWorldAdapter {
    fn tick(&self) -> u32 {
        self.tick
    }

    fn state_hash(&self) -> u64 {
        let mut h = DetHasher::new();
        h.write_u64(self.world.state_hash());
        h.write_u64(u64::from(self.tick));
        h.write_u64(self.seats.len() as u64);
        for (&seat_id, body) in &self.seats {
            h.write_u64(u64::from(seat_id));
            h.write_u64(u64::from(body.x.to_bits()));
            h.write_u64(u64::from(body.y.to_bits()));
            h.write_u64(u64::from(body.z.to_bits()));
            h.write_u64(u64::from(body.vx.to_bits()));
            h.write_u64(u64::from(body.vz.to_bits()));
            h.write_u64(u64::from(body.yaw.to_bits()));
            h.write_u64(u64::from(body.pitch.to_bits()));
            h.write_u64(u64::from(body.grounded));
        }
        h.write_u64(self.last_buttons.len() as u64);
        for (&seat_id, &btns) in &self.last_buttons {
            h.write_u64(u64::from(seat_id));
            h.write_u64(u64::from(btns));
        }
        h.finish()
    }

    fn apply_seat_inputs(&mut self, _tick: u32, inputs: &[(u16, CompactInput8B)]) {
        self.pending_inputs.clear();
        self.pending_inputs.extend_from_slice(inputs);
        self.pending_inputs.sort_by_key(|&(seat, _)| seat);
    }

    fn step_tick(&mut self) {
        const DT_S: f32 = 1.0 / 60.0;
        let mut tick_inputs = TickInputs::new();
        let mut sum_x = 0.0f32;
        let mut sum_z = 0.0f32;
        let count = self.pending_inputs.len();

        for &(seat_id, cmd) in &self.pending_inputs {
            let ax = f32::from(cmd.axes[0]) / 127.0;
            let ay = f32::from(cmd.axes[1]) / 127.0;
            let az = f32::from(cmd.axes[2]) / 127.0;
            sum_x += ax;
            sum_z += az;

            let body = self
                .seats
                .entry(seat_id)
                .or_insert_with(|| Self::spawn_seat(seat_id));
            body.vx = ax * 12.0;
            body.vz = az * 12.0;
            body.x = (body.x + body.vx * DT_S).clamp(-1000.0, 1000.0);
            body.z = (body.z + body.vz * DT_S).clamp(-1000.0, 1000.0);
            body.yaw += ay * 0.05;
            body.grounded = (cmd.buttons & 1) == 0;

            let prev_btn = self.last_buttons.insert(seat_id, cmd.buttons).unwrap_or(0);
            if prev_btn != cmd.buttons {
                let mut payload = [0u8; 8];
                payload[0..2].copy_from_slice(&seat_id.to_le_bytes());
                payload[2..4].copy_from_slice(&cmd.buttons.to_le_bytes());
                payload[4..6].copy_from_slice(&cmd.sequence.to_le_bytes());
                let event = ExternalEvent {
                    channel: String::from("seat_btn"),
                    target: None,
                    payload_i64: i64::from(cmd.buttons),
                    label: String::new(),
                    payload_bytes: payload.to_vec(),
                };
                tick_inputs.external.push(event);
            }
        }

        if count > 0 {
            let inv = 1.0 / (count as f32);
            tick_inputs.axes = [sum_x * inv, 0.0, sum_z * inv];
        }

        self.world
            .step(&tick_inputs)
            .expect("deterministic default world step");
        self.tick = self.tick.saturating_add(1);
        self.pending_inputs.clear();
    }

    fn capture_keyframe(&self) -> Vec<u8> {
        let snap = self.world.snapshot();
        let world_bytes = WorldSnapshotDelta::between(None, &snap).encode_bytes();
        let mut out = Vec::with_capacity(
            12 + world_bytes.len() + 8 + self.seats.len() * 31 + self.last_buttons.len() * 4,
        );
        out.extend_from_slice(&KEYFRAME_MAGIC);
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.extend_from_slice(&(world_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&world_bytes);
        out.extend_from_slice(&(self.seats.len() as u32).to_le_bytes());
        for (&seat_id, body) in &self.seats {
            out.extend_from_slice(&seat_id.to_le_bytes());
            out.extend_from_slice(&body.x.to_bits().to_le_bytes());
            out.extend_from_slice(&body.y.to_bits().to_le_bytes());
            out.extend_from_slice(&body.z.to_bits().to_le_bytes());
            out.extend_from_slice(&body.vx.to_bits().to_le_bytes());
            out.extend_from_slice(&body.vz.to_bits().to_le_bytes());
            out.extend_from_slice(&body.yaw.to_bits().to_le_bytes());
            out.extend_from_slice(&body.pitch.to_bits().to_le_bytes());
            out.push(u8::from(body.grounded));
        }
        out.extend_from_slice(&(self.last_buttons.len() as u32).to_le_bytes());
        for (&seat_id, &btns) in &self.last_buttons {
            out.extend_from_slice(&seat_id.to_le_bytes());
            out.extend_from_slice(&btns.to_le_bytes());
        }
        out
    }

    fn restore_keyframe(&mut self, tick: u32, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() < 12 {
            return Err(String::from("truncated keyframe header"));
        }
        if bytes[0..4] != KEYFRAME_MAGIC {
            return Err(String::from("invalid keyframe magic"));
        }
        let embedded_tick = u32::from_le_bytes(bytes[4..8].try_into().expect("4 bytes"));
        if embedded_tick != tick {
            return Err(format!(
                "keyframe tick mismatch: expected {tick}, got {embedded_tick}"
            ));
        }
        let world_len = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes")) as usize;
        let mut pos = 12usize;
        let world_end = pos
            .checked_add(world_len)
            .ok_or_else(|| String::from("world snapshot overflow"))?;
        if world_end > bytes.len() {
            return Err(String::from("truncated world snapshot"));
        }
        let delta = WorldSnapshotDelta::decode_bytes(&bytes[pos..world_end])
            .map_err(|e| format!("world snapshot decode failed: {e:?}"))?;
        let snap = delta
            .apply_to(None)
            .map_err(|e| format!("world snapshot restore failed: {e:?}"))?;
        pos = world_end;

        if pos + 4 > bytes.len() {
            return Err(String::from("truncated seats count"));
        }
        let seat_count = u32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4 bytes")) as usize;
        pos += 4;
        let seats_bytes = seat_count
            .checked_mul(31)
            .ok_or_else(|| String::from("seat count overflow"))?;
        if pos + seats_bytes > bytes.len() {
            return Err(String::from("truncated seats table"));
        }
        let mut seats = BTreeMap::new();
        for _ in 0..seat_count {
            let seat_id = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            let x = f32::from_bits(u32::from_le_bytes(bytes[pos + 2..pos + 6].try_into().expect("4")));
            let y = f32::from_bits(u32::from_le_bytes(bytes[pos + 6..pos + 10].try_into().expect("4")));
            let z = f32::from_bits(u32::from_le_bytes(bytes[pos + 10..pos + 14].try_into().expect("4")));
            let vx = f32::from_bits(u32::from_le_bytes(bytes[pos + 14..pos + 18].try_into().expect("4")));
            let vz = f32::from_bits(u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().expect("4")));
            let yaw = f32::from_bits(u32::from_le_bytes(bytes[pos + 22..pos + 26].try_into().expect("4")));
            let pitch = f32::from_bits(u32::from_le_bytes(bytes[pos + 26..pos + 30].try_into().expect("4")));
            let grounded = bytes[pos + 30] != 0;
            pos += 31;
            seats.insert(
                seat_id,
                BodyStateSample {
                    x,
                    y,
                    z,
                    vx,
                    vz,
                    yaw,
                    pitch,
                    grounded,
                },
            );
        }

        if pos + 4 > bytes.len() {
            return Err(String::from("truncated buttons count"));
        }
        let btn_count = u32::from_le_bytes(bytes[pos..pos + 4].try_into().expect("4 bytes")) as usize;
        pos += 4;
        let btn_bytes = btn_count
            .checked_mul(4)
            .ok_or_else(|| String::from("button count overflow"))?;
        if pos + btn_bytes != bytes.len() {
            return Err(String::from("trailing or truncated button bytes"));
        }
        let mut last_buttons = BTreeMap::new();
        for _ in 0..btn_count {
            let seat_id = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            let btns = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]);
            pos += 4;
            last_buttons.insert(seat_id, btns);
        }

        self.world = snap.to_world();
        self.tick = tick;
        self.seats = seats;
        self.last_buttons = last_buttons;
        self.pending_inputs.clear();
        Ok(())
    }

    fn build_seat_datagram(&mut self, seat_id: u16, out: &mut Vec<u8>) -> Result<usize, String> {
        out.clear();
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.extend_from_slice(&seat_id.to_le_bytes());
        out.extend_from_slice(&[0u8, 0u8]);

        let mut count = 0u16;
        for (&body_id, body) in &self.seats {
            let rec = SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, body_id, body, 0, 0);
            if out.len() + 1 + rec.layer.record_len() > V2_MAX_PLAINTEXT_LEN {
                break;
            }
            out.push(rec.layer as u8);
            rec.encode_into(out);
            count = count.saturating_add(1);
        }
        let cnt = count.to_le_bytes();
        out[6] = cnt[0];
        out[7] = cnt[1];
        Ok(out.len())
    }

    fn collect_simulcast_layers(
        &self,
        l2: &mut Vec<SimulcastLayerRecord>,
        l1: &mut Vec<SimulcastLayerRecord>,
        l0: &mut Vec<SimulcastLayerRecord>,
    ) {
        l2.clear();
        l1.clear();
        l0.clear();
        for (&body_id, body) in &self.seats {
            l2.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L2,
                body_id,
                body,
                0,
                0,
            ));
            l1.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L1,
                body_id,
                body,
                0,
                0,
            ));
            l0.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L0,
                body_id,
                body,
                0,
                u32::MAX,
            ));
        }
    }
}

#[derive(Clone, Debug)]
struct DirectSeatPeer {
    conn_id: u32,
    tx_key: [u8; 32],
    next_pn: u64,
    addr: Option<SocketAddr>,
}

pub struct ServerShell<A: MatchAdapter> {
    pub config: ShellConfig,
    pub adapter: A,
    direct_socket: Option<UdpSocket>,
    direct_peers: BTreeMap<u16, DirectSeatPeer>,
    used_conn_pns: BTreeMap<(u32, [u8; 32]), u64>,
    direct_send_errors: u64,
    edge_splitter: EdgeSimulcastSplitter,
    edge_observers: Vec<EdgeSeatObserver>,
    keyframe_tape: Vec<SealedTapeKeyframe>,
    sealed_input_tape: Vec<SealedInputBatch>,
    rollback_snapshots: VecDeque<(u32, Vec<u8>)>,
    rollback_inputs: BTreeMap<u32, Vec<(u16, CompactInput8B)>>,
    guest_bays: GuestBayManager,
    mutator_export: Option<String>,
    layer_l2: Vec<SimulcastLayerRecord>,
    layer_l1: Vec<SimulcastLayerRecord>,
    layer_l0: Vec<SimulcastLayerRecord>,
    plain_scratch: Vec<u8>,
    wire_scratch: Vec<u8>,
}

impl<A: MatchAdapter> ServerShell<A> {
    pub fn new(config: ShellConfig, adapter: A) -> Self {
        let max_seats = config.max_seats;
        Self {
            config,
            adapter,
            direct_socket: None,
            direct_peers: BTreeMap::new(),
            used_conn_pns: BTreeMap::new(),
            direct_send_errors: 0,
            edge_splitter: EdgeSimulcastSplitter::new(max_seats),
            edge_observers: Vec::new(),
            keyframe_tape: Vec::new(),
            sealed_input_tape: Vec::new(),
            rollback_snapshots: VecDeque::with_capacity(ROLLBACK_HISTORY_CAP),
            rollback_inputs: BTreeMap::new(),
            guest_bays: GuestBayManager::new(),
            mutator_export: None,
            layer_l2: Vec::new(),
            layer_l1: Vec::new(),
            layer_l0: Vec::new(),
            plain_scratch: Vec::with_capacity(V2_MAX_PLAINTEXT_LEN),
            wire_scratch: Vec::with_capacity(MAX_DATAGRAM_LEN),
        }
    }

    pub fn bind_direct(&mut self) -> Result<SocketAddr, String> {
        let sock = UdpSocket::bind(&self.config.bind_addr)
            .map_err(|e| format!("bind {} failed: {e}", self.config.bind_addr))?;
        sock.set_nonblocking(true)
            .map_err(|e| format!("set_nonblocking failed: {e}"))?;
        let addr = sock
            .local_addr()
            .map_err(|e| format!("local_addr failed: {e}"))?;
        self.direct_socket = Some(sock);
        Ok(addr)
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.direct_socket.as_ref()?.local_addr().ok()
    }

    pub fn set_aoi_config(&mut self, cfg: EdgeAoiConfig) {
        self.edge_splitter.set_aoi_config(cfg);
    }

    pub const fn direct_send_errors(&self) -> u64 {
        self.direct_send_errors
    }

    pub fn register_seat(
        &mut self,
        seat_id: u16,
        conn_id: u32,
        observer_pos: [f32; 3],
        relevance_bit: u32,
        keys: SessionKeys,
        peer_addr: Option<SocketAddr>,
    ) {
        let preserved_pn = self
            .direct_peers
            .get(&seat_id)
            .filter(|peer| peer.tx_key == keys.s2c || peer.conn_id == conn_id)
            .map(|peer| peer.next_pn)
            .unwrap_or(1);
        let tracked_pn = self
            .used_conn_pns
            .get(&(conn_id, keys.s2c))
            .copied()
            .unwrap_or(1);
        let next_pn = preserved_pn.max(tracked_pn).max(1);
        self.used_conn_pns
            .entry((conn_id, keys.s2c))
            .and_modify(|pn| *pn = (*pn).max(next_pn))
            .or_insert(next_pn);
        self.direct_peers.insert(
            seat_id,
            DirectSeatPeer {
                conn_id,
                tx_key: keys.s2c,
                next_pn,
                addr: peer_addr,
            },
        );
        if let Some(obs) = self
            .edge_observers
            .iter_mut()
            .find(|o| o.seat_id == seat_id)
        {
            obs.conn_id = conn_id;
            obs.observer_pos = observer_pos;
            obs.relevance_bit = relevance_bit;
            obs.tx_key = keys.s2c;
        } else {
            self.edge_observers.push(EdgeSeatObserver::new(
                seat_id,
                conn_id,
                observer_pos,
                relevance_bit,
                keys.s2c,
                1,
            ));
        }
    }

    pub fn admit_seat_ticket(
        &mut self,
        ticket_hex: &str,
        now_s: u64,
        server_epoch: Option<u32>,
        observer_pos: [f32; 3],
        relevance_bit: u32,
        peer_addr: Option<SocketAddr>,
    ) -> Result<(SessionTicket, SessionKeys), KeyScheduleError> {
        let ticket = SessionTicket::decode_hex(ticket_hex.trim())?;
        ticket.verify(&self.config.issuer_secret, now_s)?;
        let epoch = server_epoch.unwrap_or(ticket.restart_epoch);
        let keys = ticket.derive_session_keys(&self.config.issuer_secret, epoch);
        self.register_seat(
            ticket.seat_id,
            ticket.conn_id,
            observer_pos,
            relevance_bit,
            keys.clone(),
            peer_addr,
        );
        Ok((ticket, keys))
    }

    pub fn load_mutator(
        &mut self,
        allow_list: &SignedModuleAllowList,
        wasm_bytes: &[u8],
        export: &str,
    ) -> Result<ModuleDigest, MutatorError> {
        let digest = self.guest_bays.load_slot(
            MUTATOR_SLOT,
            allow_list,
            wasm_bytes,
            self.config.mutator_fuel_per_tick,
        )?;
        self.mutator_export = Some(String::from(export));
        Ok(digest)
    }

    pub fn unload_mutator(&mut self) {
        let _ = self.guest_bays.unload_slot(MUTATOR_SLOT);
        self.mutator_export = None;
    }

    pub fn step_mutator(&mut self, tick: u32) -> Result<Option<i64>, MutatorError> {
        let Some(export) = self.mutator_export.as_deref() else {
            return Ok(None);
        };
        let mut host = NoHost;
        let out = self.guest_bays.call_slot_with_fuel(
            MUTATOR_SLOT,
            export,
            &[Val::I32(tick as i32)],
            self.config.mutator_fuel_per_tick,
            &mut host,
        )?;
        let val = out.first().map(|v| match *v {
            Val::I32(x) => i64::from(x),
            Val::I64(x) => x,
            Val::F32(x) => i64::from(x),
            Val::F64(x) => x as i64,
        });
        Ok(val)
    }

    pub fn capture_tape_keyframe(&mut self) -> SealedTapeKeyframe {
        let kf = SealedTapeKeyframe {
            tick: self.adapter.tick(),
            state_hash: self.adapter.state_hash(),
            snapshot_bytes: self.adapter.capture_keyframe(),
        };
        self.keyframe_tape.push(kf.clone());
        kf
    }

    pub fn record_sealed_batch(&mut self, batch: SealedInputBatch) {
        self.sealed_input_tape.push(batch);
    }

    pub fn keyframe_tape(&self) -> &[SealedTapeKeyframe] {
        &self.keyframe_tape
    }

    pub fn sealed_input_tape(&self) -> &[SealedInputBatch] {
        &self.sealed_input_tape
    }

    fn save_rollback_snapshot(&mut self) {
        let tick = self.adapter.tick();
        let bytes = self.adapter.capture_keyframe();
        if self.rollback_snapshots.len() >= ROLLBACK_HISTORY_CAP {
            self.rollback_snapshots.pop_front();
        }
        self.rollback_snapshots.push_back((tick, bytes));
    }

    fn is_net_tick(&self, tick: u32) -> bool {
        let sim = self.config.sim_hz.max(1);
        let net = self.config.net_hz.max(1);
        let stride = (sim / net).max(1);
        tick % stride == 0
    }

    fn emit_direct_datagrams(&mut self) -> Result<(usize, usize, usize, u64), String> {
        let mut emitted = 0usize;
        let mut max_bytes = 0usize;
        let mut total_bytes = 0usize;
        let mut send_errors = 0u64;
        let seat_ids: Vec<u16> = self.direct_peers.keys().copied().collect();
        for seat_id in seat_ids {
            self.adapter
                .build_seat_datagram(seat_id, &mut self.plain_scratch)?;
            let peer = self
                .direct_peers
                .get_mut(&seat_id)
                .expect("seat exists");
            let tracked_pn = self
                .used_conn_pns
                .get(&(peer.conn_id, peer.tx_key))
                .copied()
                .unwrap_or(1);
            let pn = peer.next_pn.max(tracked_pn).max(1);
            let next_pn = pn
                .checked_add(1)
                .ok_or_else(|| String::from("direct packet number space exhausted"))?;
            seal_v2_datagram(
                V2PacketKind::Layer,
                peer.conn_id,
                pn,
                NonceDirection::ServerToClient,
                &peer.tx_key,
                &self.plain_scratch,
                &mut self.wire_scratch,
            )
            .map_err(|e| format!("direct seal failed: {e:?}"))?;
            if self.wire_scratch.len() > MAX_DATAGRAM_LEN {
                return Err(format!(
                    "direct datagram {} exceeds {}",
                    self.wire_scratch.len(),
                    MAX_DATAGRAM_LEN
                ));
            }
            peer.next_pn = next_pn;
            self.used_conn_pns
                .insert((peer.conn_id, peer.tx_key), next_pn);
            if let (Some(sock), Some(addr)) = (self.direct_socket.as_ref(), peer.addr) {
                if sock.send_to(&self.wire_scratch, addr).is_err() {
                    send_errors = send_errors.saturating_add(1);
                    self.direct_send_errors = self.direct_send_errors.saturating_add(1);
                }
            }
            let len = self.wire_scratch.len();
            emitted += 1;
            total_bytes += len;
            if len > max_bytes {
                max_bytes = len;
            }
        }
        Ok((emitted, max_bytes, total_bytes, send_errors))
    }

    fn emit_edge_datagrams(&mut self) -> Result<Vec<EdgeFanoutDatagram>, String> {
        let tick = self.adapter.tick();
        self.adapter
            .collect_simulcast_layers(&mut self.layer_l2, &mut self.layer_l1, &mut self.layer_l0);
        self.edge_splitter.begin_tick(tick);
        self.edge_splitter.ingest_layer_records(tick, &self.layer_l2);
        self.edge_splitter.ingest_layer_records(tick, &self.layer_l1);
        self.edge_splitter.ingest_layer_records(tick, &self.layer_l0);
        self.edge_splitter
            .fanout_all(&mut self.edge_observers)
            .map_err(|e| format!("edge fanout failed: {e:?}"))
    }

    pub fn step_tick_with_inputs(
        &mut self,
        inputs: &[(u16, CompactInput8B)],
        edge_key: &[u8; 32],
    ) -> Result<TickEmitStats, String> {
        let next_tick = self.adapter.tick().saturating_add(1);
        let mut canonical: Vec<(u16, CompactInput8B)> = inputs.to_vec();
        canonical.sort_by_key(|&(seat, _)| seat);

        match self.config.authority {
            AuthorityMode::Rollback => {
                self.save_rollback_snapshot();
                self.rollback_inputs.insert(next_tick, canonical.clone());
                while self.rollback_inputs.len() > ROLLBACK_HISTORY_CAP {
                    if let Some(&oldest) = self.rollback_inputs.keys().next() {
                        self.rollback_inputs.remove(&oldest);
                    } else {
                        break;
                    }
                }
                self.adapter.apply_seat_inputs(next_tick, &canonical);
            }
            AuthorityMode::Server => {
                self.adapter.apply_seat_inputs(next_tick, &canonical);
            }
        }

        let mutator_result = if self.mutator_export.is_some() {
            Some(self.step_mutator(next_tick))
        } else {
            None
        };

        self.adapter.step_tick();
        let tick = self.adapter.tick();
        let state_hash = self.adapter.state_hash();

        let batch = SealedInputBatch::seal(tick, &canonical, edge_key)
            .map_err(|e| format!("seal input batch failed: {e:?}"))?;
        self.record_sealed_batch(batch);

        let mut captured_keyframe = false;
        if self.config.keyframe_interval_ticks > 0
            && tick % self.config.keyframe_interval_ticks == 0
        {
            self.capture_tape_keyframe();
            captured_keyframe = true;
        }

        let mut emitted_datagrams = 0usize;
        let mut max_datagram_bytes = 0usize;
        let mut total_bytes = 0usize;
        let mut direct_send_errors = 0u64;
        if self.is_net_tick(tick) {
            match self.config.transport {
                TransportMode::Direct => {
                    let (em, max_b, tot_b, errs) = self.emit_direct_datagrams()?;
                    emitted_datagrams = em;
                    max_datagram_bytes = max_b;
                    total_bytes = tot_b;
                    direct_send_errors = errs;
                }
                TransportMode::Edge => {
                    let dgrams = self.emit_edge_datagrams()?;
                    emitted_datagrams = dgrams.len();
                    for dg in &dgrams {
                        let len = dg.datagram.len();
                        if len > MAX_DATAGRAM_LEN {
                            return Err(format!("edge datagram {len} exceeds {MAX_DATAGRAM_LEN}"));
                        }
                        total_bytes += len;
                        if len > max_datagram_bytes {
                            max_datagram_bytes = len;
                        }
                    }
                }
            }
        }

        Ok(TickEmitStats {
            tick,
            state_hash,
            emitted_datagrams,
            max_datagram_bytes,
            total_bytes,
            direct_send_errors,
            captured_keyframe,
            mutator_result,
        })
    }

    pub fn submit_rollback_correction(
        &mut self,
        tick: u32,
        seat_id: u16,
        corrected: CompactInput8B,
    ) -> Result<u32, String> {
        if self.config.authority != AuthorityMode::Rollback {
            return Err(String::from("rollback correction requires rollback authority"));
        }
        let current_tick = self.adapter.tick();
        if tick == 0 || tick > current_tick {
            return Err(format!("tick {tick} outside 1..={current_tick}"));
        }
        let pre_tick = tick - 1;
        let Some((_, snap_bytes)) = self
            .rollback_snapshots
            .iter()
            .find(|(t, _)| *t == pre_tick)
            .cloned()
        else {
            return Err(format!("snapshot before tick {tick} not retained"));
        };

        let entry = self.rollback_inputs.entry(tick).or_default();
        if let Some(existing) = entry.iter_mut().find(|(s, _)| *s == seat_id) {
            if existing.1 == corrected {
                return Ok(0);
            }
            existing.1 = corrected;
        } else {
            entry.push((seat_id, corrected));
            entry.sort_by_key(|&(s, _)| s);
        }

        self.adapter.restore_keyframe(pre_tick, &snap_bytes)?;
        let mut replayed = 0u32;
        for replay_tick in tick..=current_tick {
            let row = self
                .rollback_inputs
                .get(&replay_tick)
                .cloned()
                .unwrap_or_default();
            self.adapter.apply_seat_inputs(replay_tick, &row);
            self.adapter.step_tick();
            replayed += 1;
        }
        Ok(replayed)
    }

    pub fn failover_recover(
        &mut self,
        keyframe: &SealedTapeKeyframe,
        tail_batches: &[SealedInputBatch],
        edge_key: &[u8; 32],
    ) -> Result<FailoverReport, String> {
        let started = Instant::now();
        if tail_batches.len() > MAX_FAILOVER_TAIL_TICKS as usize {
            return Err(format!(
                "tail length {} exceeds max {}",
                tail_batches.len(),
                MAX_FAILOVER_TAIL_TICKS
            ));
        }

        let mut expected_tick = keyframe.tick;
        for batch in tail_batches {
            batch
                .verify_and_open(edge_key)
                .map_err(|e| format!("forged sealed input batch at tick {}: {e:?}", batch.tick))?;
            let next_expected = expected_tick
                .checked_add(1)
                .ok_or_else(|| format!("failover tick overflow after {expected_tick}"))?;
            if batch.tick != next_expected {
                return Err(format!(
                    "non-contiguous batch tick {}: expected {}",
                    batch.tick, next_expected
                ));
            }
            if batch.tick.saturating_sub(keyframe.tick) > MAX_FAILOVER_TAIL_TICKS {
                return Err(format!(
                    "batch tick {} exceeds {} tick failover bound from keyframe {}",
                    batch.tick, MAX_FAILOVER_TAIL_TICKS, keyframe.tick
                ));
            }
            expected_tick = next_expected;
        }

        self.adapter
            .restore_keyframe(keyframe.tick, &keyframe.snapshot_bytes)?;
        let restored_hash = self.adapter.state_hash();
        if restored_hash != keyframe.state_hash {
            return Err(format!(
                "keyframe hash mismatch: expected {:016x}, got {:016x}",
                keyframe.state_hash, restored_hash
            ));
        }

        let mut replayed_ticks = 0u32;
        for batch in tail_batches {
            let inputs = batch
                .verify_and_open(edge_key)
                .map_err(|e| format!("forged sealed input batch at tick {}: {e:?}", batch.tick))?;
            self.adapter.apply_seat_inputs(batch.tick, inputs);
            self.adapter.step_tick();
            replayed_ticks += 1;
        }

        let target_tick = self.adapter.tick();
        let final_hash = self.adapter.state_hash();
        let elapsed_us = started.elapsed().as_micros() as u64;
        Ok(FailoverReport {
            keyframe_tick: keyframe.tick,
            target_tick,
            replayed_ticks,
            elapsed_us,
            final_hash,
        })
    }
}

#[derive(Clone, Debug)]
pub struct MatrixCaseResult {
    pub authority: AuthorityMode,
    pub transport: TransportMode,
    pub ticks: u32,
    pub final_hash: u64,
    pub max_datagram_bytes: usize,
    pub elapsed_us: u64,
}

#[derive(Clone, Debug)]
pub struct SelfTestMatrixReport {
    pub cases: Vec<MatrixCaseResult>,
    pub hashes_match: bool,
    pub failover_primary_hash: u64,
    pub failover_report: FailoverReport,
    pub failover_parity: bool,
}

pub fn deterministic_tick_inputs(tick: u32, seat_count: u16) -> Vec<(u16, CompactInput8B)> {
    let mut out = Vec::with_capacity(usize::from(seat_count));
    for seat in 0..seat_count {
        let phase = tick.wrapping_add(u32::from(seat) * 7);
        let ax = ((phase % 25) as i8).wrapping_sub(12) * 8;
        let ay = (((phase / 3) % 15) as i8).wrapping_sub(7) * 6;
        let az = (((phase / 2) % 21) as i8).wrapping_sub(10) * 8;
        let buttons = ((phase / 11) & 0x0f) as u16;
        out.push((
            seat,
            CompactInput8B {
                buttons,
                axes: [ax, ay, az, 0],
                sequence: (tick & 0xffff) as u16,
            },
        ));
    }
    out
}

pub fn run_self_test_matrix(ticks: u32, seats: u16) -> Result<SelfTestMatrixReport, String> {
    let edge_key = [0x5Au8; 32];
    let modes = [
        (AuthorityMode::Rollback, TransportMode::Direct),
        (AuthorityMode::Rollback, TransportMode::Edge),
        (AuthorityMode::Server, TransportMode::Direct),
        (AuthorityMode::Server, TransportMode::Edge),
    ];

    let mut cases = Vec::with_capacity(modes.len());
    for (authority, transport) in modes {
        let cfg = ShellConfig {
            authority,
            transport,
            max_seats: usize::from(seats).max(16),
            keyframe_interval_ticks: 600,
            ..ShellConfig::default()
        };
        let mut shell = ServerShell::new(cfg, DefaultWorldAdapter::default());
        if transport == TransportMode::Direct {
            shell.bind_direct()?;
        }
        for s in 0..seats {
            let keys = SessionKeys::from_psk(&edge_key, &[s as u8; 16], 1000 + u32::from(s));
            shell.register_seat(
                s,
                1000 + u32::from(s),
                [f32::from(s % 16) * 40.0, 1.0, f32::from(s / 16) * 40.0],
                1,
                keys,
                None,
            );
        }

        let started = Instant::now();
        let mut max_dgram = 0usize;
        for t in 1..=ticks {
            let row = deterministic_tick_inputs(t, seats);
            let stats = shell.step_tick_with_inputs(&row, &edge_key)?;
            if stats.max_datagram_bytes > max_dgram {
                max_dgram = stats.max_datagram_bytes;
            }
        }
        let elapsed_us = started.elapsed().as_micros() as u64;
        cases.push(MatrixCaseResult {
            authority,
            transport,
            ticks,
            final_hash: shell.adapter.state_hash(),
            max_datagram_bytes: max_dgram,
            elapsed_us,
        });
    }

    let first_hash = cases[0].final_hash;
    let hashes_match = cases.iter().all(|c| c.final_hash == first_hash);

    let mut primary = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            keyframe_interval_ticks: 600,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    for t in 1..=600u32 {
        let row = deterministic_tick_inputs(t, seats.min(16));
        primary.step_tick_with_inputs(&row, &edge_key)?;
    }
    let kf = primary
        .keyframe_tape()
        .last()
        .cloned()
        .ok_or_else(|| String::from("missing 10s keyframe at tick 600"))?;
    let tail_start = primary.sealed_input_tape().len();
    for t in 601..=900u32 {
        let row = deterministic_tick_inputs(t, seats.min(16));
        primary.step_tick_with_inputs(&row, &edge_key)?;
    }
    let tail_batches = primary.sealed_input_tape()[tail_start..].to_vec();
    let failover_primary_hash = primary.adapter.state_hash();

    let mut standby = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let failover_report = standby.failover_recover(&kf, &tail_batches, &edge_key)?;
    let failover_parity = failover_report.final_hash == failover_primary_hash;

    Ok(SelfTestMatrixReport {
        cases,
        hashes_match,
        failover_primary_hash,
        failover_report,
        failover_parity,
    })
}
