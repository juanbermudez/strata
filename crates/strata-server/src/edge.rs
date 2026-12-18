use std::collections::{BTreeMap, BTreeSet};

use strata_core::math::sqrt_f32;
use strata_net::codec4::{
    decode_simulcast_slice, SimulcastLayerKind, SimulcastLayerRecord,
};
use strata_net::crypto::{blake2s_256, ct_tag_eq, poly1305_mac, TAG_LEN};
use strata_net::wire::{CompactInput8B, MAX_DATAGRAM_LEN};
use strata_net::wire_v2::{seal_v2_datagram, NonceDirection, V2PacketKind, V2_MAX_PLAINTEXT_LEN};

const SEALED_BATCH_DOMAIN: &[u8] = b"strata-edge-input-batch-v1";
const SEALED_BATCH_ENTRY_LEN: usize = 10;
const EDGE_FANOUT_HEADER_LEN: usize = 6;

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

#[derive(Clone, Debug, Default)]
pub struct EdgeSimulcastSplitter {
    pub max_seats: usize,
    tick: u32,
    l2: BTreeMap<u16, SimulcastLayerRecord>,
    l1: BTreeMap<u16, SimulcastLayerRecord>,
    l0: BTreeMap<u16, SimulcastLayerRecord>,
}

impl EdgeSimulcastSplitter {
    pub fn new(max_seats: usize) -> Self {
        Self {
            max_seats,
            tick: 0,
            l2: BTreeMap::new(),
            l1: BTreeMap::new(),
            l0: BTreeMap::new(),
        }
    }

    pub const fn baseline_bytes_per_seat(&self) -> usize {
        0
    }

    pub fn current_tick(&self) -> u32 {
        self.tick
    }

    pub fn begin_tick(&mut self, tick: u32) {
        self.tick = tick;
        self.l2.clear();
        self.l1.clear();
        self.l0.clear();
    }

    pub fn ingest_layer_records(&mut self, tick: u32, records: &[SimulcastLayerRecord]) {
        if tick != self.tick {
            self.begin_tick(tick);
        }
        for &rec in records {
            match rec.layer {
                SimulcastLayerKind::L2 => {
                    self.l2.insert(rec.body_id, rec);
                }
                SimulcastLayerKind::L1 => {
                    self.l1.insert(rec.body_id, rec);
                }
                SimulcastLayerKind::L0 => {
                    self.l0.insert(rec.body_id, rec);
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

    fn select_record_for_distance(
        &self,
        body_id: u16,
        distance_m: f32,
    ) -> Option<SimulcastLayerRecord> {
        match SimulcastLayerKind::for_distance(distance_m) {
            SimulcastLayerKind::L2 => self
                .l2
                .get(&body_id)
                .or_else(|| self.l1.get(&body_id))
                .or_else(|| self.l0.get(&body_id))
                .copied(),
            SimulcastLayerKind::L1 => self
                .l1
                .get(&body_id)
                .or_else(|| self.l0.get(&body_id))
                .or_else(|| self.l2.get(&body_id))
                .copied(),
            SimulcastLayerKind::L0 => self
                .l0
                .get(&body_id)
                .or_else(|| self.l1.get(&body_id))
                .or_else(|| self.l2.get(&body_id))
                .copied(),
        }
    }

    pub fn fanout_for_seat(
        &self,
        seat: &mut EdgeSeatObserver,
        out: &mut Vec<u8>,
    ) -> Result<EdgeFanoutDatagram, EdgeError> {
        let mut all_ids = BTreeSet::new();
        for &id in self.l2.keys().chain(self.l1.keys()).chain(self.l0.keys()) {
            all_ids.insert(id);
        }

        let mut candidates: Vec<(f32, u16, SimulcastLayerRecord)> = Vec::with_capacity(all_ids.len());
        for body_id in all_ids {
            if let Some(l0_rec) = self.l0.get(&body_id) {
                if seat.relevance_bit != 0
                    && l0_rec.relevance_mask != 0
                    && (l0_rec.relevance_mask & seat.relevance_bit) == 0
                {
                    continue;
                }
            }
            let Some(ref_rec) = self
                .l2
                .get(&body_id)
                .or_else(|| self.l1.get(&body_id))
                .or_else(|| self.l0.get(&body_id))
            else {
                continue;
            };
            let pos = ref_rec.to_body();
            let dx = pos.x - seat.observer_pos[0];
            let dy = pos.y - seat.observer_pos[1];
            let dz = pos.z - seat.observer_pos[2];
            let dist = sqrt_f32(dx * dx + dy * dy + dz * dz);
            if let Some(chosen) = self.select_record_for_distance(body_id, dist) {
                candidates.push((dist, body_id, chosen));
            }
        }

        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

        let mut plaintext = Vec::with_capacity(V2_MAX_PLAINTEXT_LEN);
        plaintext.extend_from_slice(&self.tick.to_le_bytes());
        plaintext.extend_from_slice(&0u16.to_le_bytes());

        let mut record_count = 0usize;
        for &(_, _, rec) in &candidates {
            let entry_len = 1 + rec.layer.record_len();
            if plaintext.len() + entry_len > V2_MAX_PLAINTEXT_LEN {
                break;
            }
            plaintext.push(rec.layer as u8);
            rec.encode_into(&mut plaintext);
            record_count += 1;
            if record_count == usize::from(u16::MAX) {
                break;
            }
        }

        let count_bytes = (record_count as u16).to_le_bytes();
        plaintext[4] = count_bytes[0];
        plaintext[5] = count_bytes[1];

        seal_v2_datagram(
            V2PacketKind::Layer,
            seat.conn_id,
            seat.next_pn,
            NonceDirection::ServerToClient,
            &seat.tx_key,
            &plaintext,
            out,
        )
        .map_err(|_| EdgeError::BadFormat)?;

        if out.len() > MAX_DATAGRAM_LEN {
            return Err(EdgeError::BadFormat);
        }

        seat.next_pn = seat.next_pn.saturating_add(1);

        Ok(EdgeFanoutDatagram {
            seat_id: seat.seat_id,
            conn_id: seat.conn_id,
            tick: self.tick,
            record_count,
            datagram: out.clone(),
        })
    }

    pub fn fanout_all(
        &self,
        seats: &mut [EdgeSeatObserver],
    ) -> Result<Vec<EdgeFanoutDatagram>, EdgeError> {
        let limit = if self.max_seats > 0 {
            seats.len().min(self.max_seats)
        } else {
            seats.len()
        };
        let mut out = Vec::with_capacity(limit);
        let mut scratch = Vec::with_capacity(MAX_DATAGRAM_LEN);
        for seat in &mut seats[..limit] {
            out.push(self.fanout_for_seat(seat, &mut scratch)?);
        }
        Ok(out)
    }
}

pub fn decode_edge_fanout_payload(
    bytes: &[u8],
) -> Result<(u32, Vec<SimulcastLayerRecord>), EdgeError> {
    if bytes.len() < EDGE_FANOUT_HEADER_LEN {
        return Err(EdgeError::BadFormat);
    }
    let tick = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let count = usize::from(u16::from_le_bytes([bytes[4], bytes[5]]));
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
    Ok((tick, records))
}
