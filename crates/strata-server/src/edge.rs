use std::cell::RefCell;
use std::collections::BTreeMap;

use strata_net::codec4::{
    decode_simulcast_slice, SimulcastLayerKind, SimulcastLayerRecord, SIMULCAST_L0_RECORD_LEN,
    SIMULCAST_RECORD_LEN,
};
use strata_net::crypto::{blake2s_256, ct_tag_eq, poly1305_mac, TAG_LEN};
use strata_net::wire::{CompactInput8B, MAX_DATAGRAM_LEN};
use strata_net::wire_v2::{
    seal_v2_datagram, NonceDirection, V2PacketKind, V2_ENVELOPE_OVERHEAD, V2_MAX_PLAINTEXT_LEN,
};

const SEALED_BATCH_DOMAIN: &[u8] = b"strata-edge-input-batch-v1";
const SEALED_BATCH_ENTRY_LEN: usize = 10;
const EDGE_FANOUT_HEADER_LEN: usize = 6;
const DIRECT_INDEX_CAP: usize = 4096;
const EMPTY_SLOT: u32 = u32::MAX;
const L2_WIRE_LEN: usize = 1 + SIMULCAST_RECORD_LEN;
const L1_WIRE_LEN: usize = 1 + SIMULCAST_RECORD_LEN;
const L0_WIRE_LEN: usize = 1 + SIMULCAST_L0_RECORD_LEN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedInputBatch {
    pub tick: u32,
    pub inputs: Vec<(u16, CompactInput8B)>,
    pub tag: [u8; 16],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeError {
    ForgedBatch,
    BadFormat,
}

fn serialize_batch_message(tick: u32, inputs: &[(u16, CompactInput8B)]) -> Vec<u8> {
    let mut msg =
        Vec::with_capacity(SEALED_BATCH_DOMAIN.len() + 8 + inputs.len() * SEALED_BATCH_ENTRY_LEN);
    msg.extend_from_slice(SEALED_BATCH_DOMAIN);
    msg.extend_from_slice(&tick.to_le_bytes());
    msg.extend_from_slice(&(inputs.len() as u32).to_le_bytes());
    for &(seat, ref cmd) in inputs {
        msg.extend_from_slice(&seat.to_le_bytes());
        msg.extend_from_slice(&cmd.to_bytes());
    }
    msg
}

fn compute_batch_tag(
    tick: u32,
    inputs: &[(u16, CompactInput8B)],
    edge_key: &[u8; 32],
) -> [u8; 16] {
    let msg = serialize_batch_message(tick, inputs);
    let one_time_key = blake2s_256(edge_key, &msg);
    poly1305_mac(&one_time_key, &msg)
}

impl SealedInputBatch {
    pub fn seal(
        tick: u32,
        inputs: &[(u16, CompactInput8B)],
        edge_key: &[u8; 32],
    ) -> Result<Self, EdgeError> {
        if inputs.len() > usize::from(u16::MAX) {
            return Err(EdgeError::BadFormat);
        }
        let tag = compute_batch_tag(tick, inputs, edge_key);
        Ok(Self {
            tick,
            inputs: inputs.to_vec(),
            tag,
        })
    }

    pub fn verify_and_open(
        &self,
        edge_key: &[u8; 32],
    ) -> Result<&[(u16, CompactInput8B)], EdgeError> {
        let expected = compute_batch_tag(self.tick, &self.inputs, edge_key);
        if !ct_tag_eq(&expected, &self.tag) {
            return Err(EdgeError::ForgedBatch);
        }
        Ok(&self.inputs)
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), EdgeError> {
        let count = u16::try_from(self.inputs.len()).map_err(|_| EdgeError::BadFormat)?;
        let total = 6 + self.inputs.len() * SEALED_BATCH_ENTRY_LEN + TAG_LEN;
        out.clear();
        out.reserve(total);
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        for &(seat, ref cmd) in &self.inputs {
            out.extend_from_slice(&seat.to_le_bytes());
            out.extend_from_slice(&cmd.to_bytes());
        }
        out.extend_from_slice(&self.tag);
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, EdgeError> {
        if bytes.len() < 6 + TAG_LEN {
            return Err(EdgeError::BadFormat);
        }
        let tick = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let count = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
        let expected_len = 6 + count * SEALED_BATCH_ENTRY_LEN + TAG_LEN;
        if bytes.len() != expected_len {
            return Err(EdgeError::BadFormat);
        }
        let mut inputs = Vec::with_capacity(count);
        let mut pos = 6usize;
        for _ in 0..count {
            let seat = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            let mut raw = [0u8; 8];
            raw.copy_from_slice(&bytes[pos + 2..pos + 10]);
            inputs.push((seat, CompactInput8B::from_bytes(raw)));
            pos += SEALED_BATCH_ENTRY_LEN;
        }
        let mut tag = [0u8; TAG_LEN];
        tag.copy_from_slice(&bytes[pos..pos + TAG_LEN]);
        Ok(Self { tick, inputs, tag })
    }
}

#[derive(Clone, Debug)]
pub struct EdgeSeatObserver {
    pub seat_id: u16,
    pub conn_id: u32,
    pub observer_pos: [f32; 3],
    pub relevance_bit: u32,
    pub tx_key: [u8; 32],
    next_pn: u64,
}

impl EdgeSeatObserver {
    pub fn new(
        seat_id: u16,
        conn_id: u32,
        observer_pos: [f32; 3],
        relevance_bit: u32,
        tx_key: [u8; 32],
        next_pn: u64,
    ) -> Self {
        Self {
            seat_id,
            conn_id,
            observer_pos,
            relevance_bit,
            tx_key,
            next_pn,
        }
    }

    pub const fn next_pn(&self) -> u64 {
        self.next_pn
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EdgeFanoutDatagram {
    pub seat_id: u16,
    pub conn_id: u32,
    pub tick: u32,
    pub record_count: usize,
    pub datagram: Vec<u8>,
}

/// Per-seat AoI ring radii, record limits, and sub-rate cadences at 30 Hz.
///
/// Defaults keep `mid_radius_m = 300.0` so bodies at 320 m fall into the L0 far ring
/// (preserving `udp_v2_loopback`'s L0-at-320m contract) and `far_period = 10` (3 Hz L0 at
/// 30 Hz, matching the wire plan). Far-ring bytes are reserved independently of near/mid so
/// dense crowds never starve far updates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EdgeAoiConfig {
    pub near_radius_m: f32,
    pub mid_radius_m: f32,
    pub max_near: usize,
    pub max_mid: usize,
    pub max_far: usize,
    pub near_period: u32,
    pub mid_period: u32,
    pub far_period: u32,
    pub max_datagram_bytes: usize,
    pub hydrate_first_packet: bool,
}

impl Default for EdgeAoiConfig {
    fn default() -> Self {
        Self {
            near_radius_m: 120.0,
            mid_radius_m: 300.0,
            max_near: 16,
            max_mid: 32,
            max_far: 12,
            near_period: 1,
            mid_period: 2,
            far_period: 10,
            max_datagram_bytes: MAX_DATAGRAM_LEN,
            hydrate_first_packet: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct BodyScanMeta {
    pos: [f32; 3],
    relevance_mask: u32,
    body_id: u16,
    pos_layer_rank: u8,
}

#[derive(Clone, Copy, Debug)]
struct BodyWireSlots {
    layer_mask: u8,
    l2_wire: [u8; L2_WIRE_LEN],
    l1_wire: [u8; L1_WIRE_LEN],
    l0_wire: [u8; L0_WIRE_LEN],
}

impl BodyWireSlots {
    const HAS_L0: u8 = 1 << 0;
    const HAS_L1: u8 = 1 << 1;
    const HAS_L2: u8 = 1 << 2;

    const fn empty() -> Self {
        Self {
            layer_mask: 0,
            l2_wire: [0; L2_WIRE_LEN],
            l1_wire: [0; L1_WIRE_LEN],
            l0_wire: [0; L0_WIRE_LEN],
        }
    }

    #[inline]
    fn select_wire(&self, preferred: SimulcastLayerKind) -> Option<&[u8]> {
        let mask = self.layer_mask;
        match preferred {
            SimulcastLayerKind::L2 => {
                if (mask & Self::HAS_L2) != 0 {
                    Some(&self.l2_wire)
                } else if (mask & Self::HAS_L1) != 0 {
                    Some(&self.l1_wire)
                } else if (mask & Self::HAS_L0) != 0 {
                    Some(&self.l0_wire)
                } else {
                    None
                }
            }
            SimulcastLayerKind::L1 => {
                if (mask & Self::HAS_L1) != 0 {
                    Some(&self.l1_wire)
                } else if (mask & Self::HAS_L0) != 0 {
                    Some(&self.l0_wire)
                } else if (mask & Self::HAS_L2) != 0 {
                    Some(&self.l2_wire)
                } else {
                    None
                }
            }
            SimulcastLayerKind::L0 => {
                if (mask & Self::HAS_L0) != 0 {
                    Some(&self.l0_wire)
                } else if (mask & Self::HAS_L1) != 0 {
                    Some(&self.l1_wire)
                } else if (mask & Self::HAS_L2) != 0 {
                    Some(&self.l2_wire)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct RingCandidate {
    dist_sq: f32,
    body_id: u16,
    slot: u32,
}

#[derive(Clone, Debug)]
struct FanoutScratch {
    near: Vec<RingCandidate>,
    mid: Vec<RingCandidate>,
    far: Vec<RingCandidate>,
    plaintext: Vec<u8>,
}

impl Default for FanoutScratch {
    fn default() -> Self {
        Self {
            near: Vec::with_capacity(64),
            mid: Vec::with_capacity(128),
            far: Vec::with_capacity(128),
            plaintext: Vec::with_capacity(V2_MAX_PLAINTEXT_LEN),
        }
    }
}

thread_local! {
    static FANOUT_SCRATCH: RefCell<FanoutScratch> = RefCell::new(FanoutScratch::default());
}

#[inline]
fn layer_rank(layer: SimulcastLayerKind) -> u8 {
    match layer {
        SimulcastLayerKind::L0 => 1,
        SimulcastLayerKind::L1 => 2,
        SimulcastLayerKind::L2 => 3,
    }
}

#[inline]
fn cadence_due(tick: u32, body_id: u16, period: u32) -> bool {
    if period <= 1 {
        return true;
    }
    tick.wrapping_add(u32::from(body_id)) % period == 0
}

#[inline]
fn cmp_candidate(a: &RingCandidate, b: &RingCandidate) -> std::cmp::Ordering {
    a.dist_sq
        .total_cmp(&b.dist_sq)
        .then_with(|| a.body_id.cmp(&b.body_id))
}

#[inline]
fn select_nearest(list: &mut Vec<RingCandidate>, cap: usize) {
    if cap == 0 {
        list.clear();
        return;
    }
    if list.len() > cap {
        list.select_nth_unstable_by(cap, cmp_candidate);
        list.truncate(cap);
    }
    if list.len() > 1 {
        list.sort_unstable_by(cmp_candidate);
    }
}

#[derive(Clone, Debug)]
pub struct EdgeSimulcastSplitter {
    pub max_seats: usize,
    tick: u32,
    aoi: EdgeAoiConfig,
    body_meta: Vec<BodyScanMeta>,
    body_wire: Vec<BodyWireSlots>,
    direct_slots: Vec<u32>,
    overflow_slots: BTreeMap<u16, u32>,
    encode_tmp: Vec<u8>,
    scratch: FanoutScratch,
}

impl Default for EdgeSimulcastSplitter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl EdgeSimulcastSplitter {
    pub fn new(max_seats: usize) -> Self {
        Self::with_aoi_config(max_seats, EdgeAoiConfig::default())
    }

    pub fn with_aoi_config(max_seats: usize, aoi: EdgeAoiConfig) -> Self {
        Self {
            max_seats,
            tick: 0,
            aoi,
            body_meta: Vec::with_capacity(256),
            body_wire: Vec::with_capacity(256),
            direct_slots: vec![EMPTY_SLOT; DIRECT_INDEX_CAP],
            overflow_slots: BTreeMap::new(),
            encode_tmp: Vec::with_capacity(L0_WIRE_LEN),
            scratch: FanoutScratch::default(),
        }
    }

    pub const fn aoi_config(&self) -> EdgeAoiConfig {
        self.aoi
    }

    pub fn set_aoi_config(&mut self, cfg: EdgeAoiConfig) {
        self.aoi = cfg;
    }

    pub const fn baseline_bytes_per_seat(&self) -> usize {
        0
    }

    pub fn current_tick(&self) -> u32 {
        self.tick
    }

    pub fn body_count(&self) -> usize {
        self.body_meta.len()
    }

    pub fn begin_tick(&mut self, tick: u32) {
        for meta in &self.body_meta {
            let idx = usize::from(meta.body_id);
            if idx < self.direct_slots.len() {
                self.direct_slots[idx] = EMPTY_SLOT;
            }
        }
        self.body_meta.clear();
        self.body_wire.clear();
        if !self.overflow_slots.is_empty() {
            self.overflow_slots.clear();
        }
        self.tick = tick;
    }

    fn slot_for_body(&mut self, body_id: u16) -> usize {
        let idx = usize::from(body_id);
        if idx < self.direct_slots.len() {
            let existing = self.direct_slots[idx];
            if existing != EMPTY_SLOT {
                return existing as usize;
            }
            let slot = self.body_meta.len() as u32;
            self.direct_slots[idx] = slot;
            self.body_meta.push(BodyScanMeta {
                pos: [0.0; 3],
                relevance_mask: 0,
                body_id,
                pos_layer_rank: 0,
            });
            self.body_wire.push(BodyWireSlots::empty());
            slot as usize
        } else {
            if let Some(&existing) = self.overflow_slots.get(&body_id) {
                return existing as usize;
            }
            let slot = self.body_meta.len() as u32;
            self.overflow_slots.insert(body_id, slot);
            self.body_meta.push(BodyScanMeta {
                pos: [0.0; 3],
                relevance_mask: 0,
                body_id,
                pos_layer_rank: 0,
            });
            self.body_wire.push(BodyWireSlots::empty());
            slot as usize
        }
    }

    pub fn ingest_layer_records(&mut self, tick: u32, records: &[SimulcastLayerRecord]) {
        if tick != self.tick {
            self.begin_tick(tick);
        }
        for &rec in records {
            let slot = self.slot_for_body(rec.body_id);
            let meta = &mut self.body_meta[slot];
            let rank = layer_rank(rec.layer);
            if rank >= meta.pos_layer_rank {
                let sample = rec.to_body();
                meta.pos = [sample.x, sample.y, sample.z];
                meta.pos_layer_rank = rank;
            }
            if rec.layer == SimulcastLayerKind::L0 {
                meta.relevance_mask = rec.relevance_mask;
            }

            self.encode_tmp.clear();
            self.encode_tmp.push(rec.layer as u8);
            rec.encode_into(&mut self.encode_tmp);
            let wire = &mut self.body_wire[slot];
            match rec.layer {
                SimulcastLayerKind::L2 => {
                    wire.l2_wire.copy_from_slice(&self.encode_tmp[..L2_WIRE_LEN]);
                    wire.layer_mask |= BodyWireSlots::HAS_L2;
                }
                SimulcastLayerKind::L1 => {
                    wire.l1_wire.copy_from_slice(&self.encode_tmp[..L1_WIRE_LEN]);
                    wire.layer_mask |= BodyWireSlots::HAS_L1;
                }
                SimulcastLayerKind::L0 => {
                    wire.l0_wire.copy_from_slice(&self.encode_tmp[..L0_WIRE_LEN]);
                    wire.layer_mask |= BodyWireSlots::HAS_L0;
                }
            }
        }
    }

    pub fn ingest_layer_slice(&mut self, bytes: &[u8]) -> Result<usize, EdgeError> {
        let (_layer, tick, records) =
            decode_simulcast_slice(bytes).map_err(|_| EdgeError::BadFormat)?;
        let count = records.len();
        self.ingest_layer_records(tick, &records);
        Ok(count)
    }

    fn build_seat_datagram_inner(
        &self,
        seat: &mut EdgeSeatObserver,
        cfg: &EdgeAoiConfig,
        scratch: &mut FanoutScratch,
        out: &mut Vec<u8>,
    ) -> Result<usize, EdgeError> {
        let near_r = cfg.near_radius_m.max(0.0);
        let mid_r = cfg.mid_radius_m.max(near_r);
        let near_sq = near_r * near_r;
        let mid_sq = mid_r * mid_r;

        let hydrate = cfg.hydrate_first_packet && seat.next_pn <= 1;
        let ox = seat.observer_pos[0];
        let oy = seat.observer_pos[1];
        let oz = seat.observer_pos[2];
        let seat_rel = seat.relevance_bit;
        let tick = self.tick;
        let far_period = cfg.far_period;

        scratch.near.clear();
        scratch.mid.clear();
        scratch.far.clear();

        for (slot_idx, meta) in self.body_meta.iter().enumerate() {
            if seat_rel != 0 && meta.relevance_mask != 0 && (meta.relevance_mask & seat_rel) == 0 {
                continue;
            }
            let dx = meta.pos[0] - ox;
            let dy = meta.pos[1] - oy;
            let dz = meta.pos[2] - oz;
            let dist_sq = dx * dx + dy * dy + dz * dz;
            let cand = RingCandidate {
                dist_sq,
                body_id: meta.body_id,
                slot: slot_idx as u32,
            };
            if dist_sq < near_sq {
                if hydrate || cadence_due(tick, meta.body_id, cfg.near_period) {
                    scratch.near.push(cand);
                }
            } else if dist_sq < mid_sq {
                scratch.mid.push(cand);
            } else {
                scratch.far.push(cand);
            }
        }

        select_nearest(&mut scratch.near, cfg.max_near);
        select_nearest(&mut scratch.mid, cfg.max_mid);
        select_nearest(&mut scratch.far, cfg.max_far);

        let hard_max_dgram = cfg.max_datagram_bytes.min(MAX_DATAGRAM_LEN);
        let max_plaintext = V2_MAX_PLAINTEXT_LEN
            .min(hard_max_dgram.saturating_sub(V2_ENVELOPE_OVERHEAD))
            .max(EDGE_FANOUT_HEADER_LEN);
        let avail_payload = max_plaintext.saturating_sub(EDGE_FANOUT_HEADER_LEN);
        let mut due_far_bytes = 0usize;
        for cand in &scratch.far {
            if !hydrate && !cadence_due(tick, cand.body_id, far_period) {
                continue;
            }
            if let Some(bytes) = self.body_wire[cand.slot as usize].select_wire(SimulcastLayerKind::L0)
            {
                due_far_bytes = due_far_bytes.saturating_add(bytes.len());
            }
        }
        let far_reserved_bytes = due_far_bytes.min(avail_payload / 2);
        let near_mid_limit = max_plaintext
            .saturating_sub(far_reserved_bytes)
            .max(EDGE_FANOUT_HEADER_LEN);

        scratch.plaintext.clear();
        scratch.plaintext.extend_from_slice(&tick.to_le_bytes());
        scratch.plaintext.extend_from_slice(&[0u8, 0u8]);

        let mut count = 0usize;
        for cand in &scratch.near {
            if let Some(bytes) = self.body_wire[cand.slot as usize].select_wire(SimulcastLayerKind::L2)
            {
                if scratch.plaintext.len() + bytes.len() > near_mid_limit {
                    break;
                }
                scratch.plaintext.extend_from_slice(bytes);
                count += 1;
            }
        }

        for cand in &scratch.mid {
            if !hydrate && !cadence_due(tick, cand.body_id, cfg.mid_period) {
                continue;
            }
            if let Some(bytes) = self.body_wire[cand.slot as usize].select_wire(SimulcastLayerKind::L1)
            {
                if scratch.plaintext.len() + bytes.len() > near_mid_limit {
                    break;
                }
                scratch.plaintext.extend_from_slice(bytes);
                count += 1;
            }
        }

        for cand in &scratch.far {
            if !hydrate && !cadence_due(tick, cand.body_id, far_period) {
                continue;
            }
            if let Some(bytes) = self.body_wire[cand.slot as usize].select_wire(SimulcastLayerKind::L0)
            {
                if scratch.plaintext.len() + bytes.len() > max_plaintext {
                    break;
                }
                scratch.plaintext.extend_from_slice(bytes);
                count += 1;
            }
        }

        let header_tail = (count as u16).to_le_bytes();
        scratch.plaintext[4] = header_tail[0];
        scratch.plaintext[5] = header_tail[1];

        seal_v2_datagram(
            V2PacketKind::Layer,
            seat.conn_id,
            seat.next_pn,
            NonceDirection::ServerToClient,
            &seat.tx_key,
            &scratch.plaintext,
            out,
        )
        .map_err(|_| EdgeError::BadFormat)?;

        if out.len() > MAX_DATAGRAM_LEN {
            return Err(EdgeError::BadFormat);
        }

        seat.next_pn = seat.next_pn.saturating_add(1);
        Ok(count)
    }

    pub fn fanout_for_seat_into(
        &mut self,
        seat: &mut EdgeSeatObserver,
        out: &mut Vec<u8>,
    ) -> Result<usize, EdgeError> {
        let cfg = self.aoi;
        let mut scratch = std::mem::take(&mut self.scratch);
        let res = self.build_seat_datagram_inner(seat, &cfg, &mut scratch, out);
        self.scratch = scratch;
        res
    }

    pub fn fanout_for_seat(
        &self,
        seat: &mut EdgeSeatObserver,
        out: &mut Vec<u8>,
    ) -> Result<EdgeFanoutDatagram, EdgeError> {
        let count = FANOUT_SCRATCH.with(|cell| {
            let mut scratch = cell.borrow_mut();
            self.build_seat_datagram_inner(seat, &self.aoi, &mut scratch, out)
        })?;
        Ok(EdgeFanoutDatagram {
            seat_id: seat.seat_id,
            conn_id: seat.conn_id,
            tick: self.tick,
            record_count: count,
            datagram: out.clone(),
        })
    }

    pub fn fanout_datagrams_for_seat(
        &self,
        seat: &mut EdgeSeatObserver,
    ) -> Result<Vec<EdgeFanoutDatagram>, EdgeError> {
        let mut out = Vec::with_capacity(MAX_DATAGRAM_LEN);
        let dg = self.fanout_for_seat(seat, &mut out)?;
        Ok(vec![dg])
    }

    pub fn fanout_all_with_config(
        &self,
        seats: &mut [EdgeSeatObserver],
        cfg: &EdgeAoiConfig,
    ) -> Result<Vec<EdgeFanoutDatagram>, EdgeError> {
        let limit = if self.max_seats > 0 {
            seats.len().min(self.max_seats)
        } else {
            seats.len()
        };
        let mut out = Vec::with_capacity(limit);
        let mut buf = Vec::with_capacity(MAX_DATAGRAM_LEN);
        FANOUT_SCRATCH.with(|cell| -> Result<(), EdgeError> {
            let mut scratch = cell.borrow_mut();
            for seat in &mut seats[..limit] {
                let count = self.build_seat_datagram_inner(seat, cfg, &mut scratch, &mut buf)?;
                out.push(EdgeFanoutDatagram {
                    seat_id: seat.seat_id,
                    conn_id: seat.conn_id,
                    tick: self.tick,
                    record_count: count,
                    datagram: buf.clone(),
                });
            }
            Ok(())
        })?;
        Ok(out)
    }

    pub fn fanout_all(
        &self,
        seats: &mut [EdgeSeatObserver],
    ) -> Result<Vec<EdgeFanoutDatagram>, EdgeError> {
        self.fanout_all_with_config(seats, &self.aoi)
    }
}

pub fn decode_edge_fanout_part(
    bytes: &[u8],
) -> Result<(u32, u8, u8, Vec<SimulcastLayerRecord>), EdgeError> {
    if bytes.len() < EDGE_FANOUT_HEADER_LEN {
        return Err(EdgeError::BadFormat);
    }
    let tick = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let (count, part_idx, total_parts) = if (bytes[5] & 0x80) != 0 {
        let count = usize::from(bytes[4]);
        let total_parts = (bytes[5] >> 4) & 0x07;
        let part_idx = bytes[5] & 0x0f;
        if total_parts == 0 || part_idx >= total_parts {
            return Err(EdgeError::BadFormat);
        }
        (count, part_idx, total_parts)
    } else {
        let count = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
        (count, 0u8, 1u8)
    };
    let mut pos = EDGE_FANOUT_HEADER_LEN;
    let mut records = Vec::with_capacity(count);
    for _ in 0..count {
        if pos >= bytes.len() {
            return Err(EdgeError::BadFormat);
        }
        let layer = SimulcastLayerKind::from_u8(bytes[pos]).map_err(|_| EdgeError::BadFormat)?;
        pos += 1;
        let rec_len = layer.record_len();
        if pos + rec_len > bytes.len() {
            return Err(EdgeError::BadFormat);
        }
        let rec = SimulcastLayerRecord::decode_from(layer, &bytes[pos..pos + rec_len])
            .map_err(|_| EdgeError::BadFormat)?;
        pos += rec_len;
        records.push(rec);
    }
    if pos != bytes.len() {
        return Err(EdgeError::BadFormat);
    }
    Ok((tick, part_idx, total_parts, records))
}

pub fn decode_edge_fanout_payload(
    bytes: &[u8],
) -> Result<(u32, Vec<SimulcastLayerRecord>), EdgeError> {
    decode_edge_fanout_part(bytes).map(|(tick, _, _, records)| (tick, records))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use strata_net::codec4::BodyStateSample;
    use strata_net::wire_v2::{open_v2_datagram, PacketNumberWindow, SessionKeys};

    fn make_body(x: f32, y: f32, z: f32) -> BodyStateSample {
        BodyStateSample {
            x,
            y,
            z,
            vx: 1.0,
            vz: -0.5,
            yaw: 0.4,
            pitch: 0.05,
            grounded: true,
        }
    }

    #[test]
    fn fanout_datagrams_for_seat_128_bodies_fits_single_aoi_datagram() {
        let mut splitter = EdgeSimulcastSplitter::new(128);
        assert_eq!(splitter.baseline_bytes_per_seat(), 0);

        let mut l2 = Vec::new();
        let mut l1 = Vec::new();
        let mut l0 = Vec::new();
        for id in 0..128u16 {
            let dist = match id % 3 {
                0 => 15.0 + f32::from(id) * 0.5,
                1 => 150.0 + f32::from(id) * 1.2,
                _ => 400.0 + f32::from(id) * 2.0,
            };
            let body = make_body(dist, 1.5, f32::from(id) * 0.25);
            l2.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L2,
                id,
                &body,
                u32::from(id),
                0,
            ));
            l1.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L1,
                id,
                &body,
                u32::from(id),
                0,
            ));
            l0.push(SimulcastLayerRecord::from_body(
                SimulcastLayerKind::L0,
                id,
                &body,
                u32::from(id),
                u32::MAX,
            ));
        }
        splitter.ingest_layer_records(77, &l2);
        splitter.ingest_layer_records(77, &l1);
        splitter.ingest_layer_records(77, &l0);

        let keys = SessionKeys::from_psk(&[0x5Au8; 32], &[0xA5u8; 16], 901);
        let mut seat = EdgeSeatObserver::new(0, 901, [0.0, 1.5, 0.0], 1, keys.s2c, 2);
        let datagrams = splitter.fanout_datagrams_for_seat(&mut seat).expect("fanout");
        assert_eq!(datagrams.len(), 1);
        assert_eq!(seat.next_pn(), 3);
        assert!(datagrams[0].datagram.len() <= MAX_DATAGRAM_LEN);

        let mut window = PacketNumberWindow::new();
        let mut plain = Vec::new();
        let hdr = open_v2_datagram(
            &datagrams[0].datagram,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut window,
            &mut plain,
        )
        .expect("open v2");
        assert_eq!(hdr.kind, V2PacketKind::Layer);
        let (tick, part_idx, total_parts, records) =
            decode_edge_fanout_part(&plain).expect("decode part");
        assert_eq!((tick, part_idx, total_parts), (77, 0, 1));
        assert_eq!(records.len(), datagrams[0].record_count);

        let mut seen_ids = BTreeSet::new();
        let mut near_count = 0usize;
        let mut mid_count = 0usize;
        for rec in &records {
            assert!(seen_ids.insert(rec.body_id));
            match rec.layer {
                SimulcastLayerKind::L2 => near_count += 1,
                SimulcastLayerKind::L1 => mid_count += 1,
                SimulcastLayerKind::L0 => {}
            }
        }
        assert!(near_count <= splitter.aoi_config().max_near);
        assert!(mid_count <= splitter.aoi_config().max_mid);
        assert_eq!(splitter.baseline_bytes_per_seat(), 0);
    }

    #[test]
    fn fanout_datagrams_for_seat_single_part_and_empty_compat() {
        let mut splitter = EdgeSimulcastSplitter::new(16);
        splitter.begin_tick(12);
        let keys = SessionKeys::from_psk(&[0x11u8; 32], &[0x22u8; 16], 303);
        let mut seat = EdgeSeatObserver::new(3, 303, [0.0, 0.0, 0.0], 1, keys.s2c, 1);

        let empty_dgrams = splitter
            .fanout_datagrams_for_seat(&mut seat)
            .expect("empty fanout");
        assert_eq!(empty_dgrams.len(), 1);
        assert_eq!(empty_dgrams[0].record_count, 0);

        let mut window = PacketNumberWindow::new();
        let mut plain = Vec::new();
        open_v2_datagram(
            &empty_dgrams[0].datagram,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut window,
            &mut plain,
        )
        .expect("open empty");
        assert_eq!(&plain[..6], &[12, 0, 0, 0, 0, 0]);
        let (t_p, idx_p, tot_p, recs_p) = decode_edge_fanout_part(&plain).expect("part empty");
        assert_eq!((t_p, idx_p, tot_p), (12, 0, 1));
        assert!(recs_p.is_empty());
        let (t_l, recs_l) = decode_edge_fanout_payload(&plain).expect("payload empty");
        assert_eq!(t_l, 12);
        assert!(recs_l.is_empty());

        let small: Vec<SimulcastLayerRecord> = (0..5u16)
            .map(|id| {
                let body = make_body(20.0 + f32::from(id) * 5.0, 1.0, 0.0);
                SimulcastLayerRecord::from_body(SimulcastLayerKind::L2, id, &body, 0, 0)
            })
            .collect();
        splitter.ingest_layer_records(13, &small);

        let small_dgrams = splitter
            .fanout_datagrams_for_seat(&mut seat)
            .expect("small fanout");
        assert_eq!(small_dgrams.len(), 1);
        assert!(small_dgrams[0].datagram.len() <= MAX_DATAGRAM_LEN);
        open_v2_datagram(
            &small_dgrams[0].datagram,
            NonceDirection::ServerToClient,
            &keys.s2c,
            &mut window,
            &mut plain,
        )
        .expect("open small");

        let (tick_part, part_idx, total_parts, recs_part) =
            decode_edge_fanout_part(&plain).expect("decode small part");
        assert_eq!(tick_part, 13);
        assert_eq!(part_idx, 0);
        assert_eq!(total_parts, 1);
        assert_eq!(recs_part.len(), 5);

        let (tick_legacy, recs_legacy) =
            decode_edge_fanout_payload(&plain).expect("decode small payload");
        assert_eq!(tick_legacy, 13);
        assert_eq!(recs_legacy, recs_part);
    }

    #[test]
    fn decode_edge_fanout_part_rejects_corrupt_headers() {
        let zero_total = [1u8, 0, 0, 0, 0, 0x80];
        assert_eq!(decode_edge_fanout_part(&zero_total), Err(EdgeError::BadFormat));

        let idx_eq_total = [1u8, 0, 0, 0, 0, 0x80 | (2 << 4) | 2];
        assert_eq!(
            decode_edge_fanout_part(&idx_eq_total),
            Err(EdgeError::BadFormat)
        );

        let idx_gt_total = [1u8, 0, 0, 0, 0, 0x80 | (3 << 4) | 5];
        assert_eq!(
            decode_edge_fanout_part(&idx_gt_total),
            Err(EdgeError::BadFormat)
        );
    }
}
