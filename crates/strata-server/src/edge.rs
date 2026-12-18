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
const EDGE_FANOUT_MAX_PARTS: usize = 7;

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

    fn collect_sorted_candidates(&self, seat: &EdgeSeatObserver) -> Vec<SimulcastLayerRecord> {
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
        candidates.into_iter().map(|(_, _, rec)| rec).collect()
    }

    fn next_chunk_len(records: &[SimulcastLayerRecord], max_records: usize) -> usize {
        let mut payload_len = EDGE_FANOUT_HEADER_LEN;
        let mut count = 0usize;
        for &rec in records {
            if count == max_records {
                break;
            }
            let entry_len = 1 + rec.layer.record_len();
            if payload_len + entry_len > V2_MAX_PLAINTEXT_LEN {
                break;
            }
            payload_len += entry_len;
            count += 1;
        }
        count
    }

    fn seal_fanout_chunk(
        &self,
        seat: &mut EdgeSeatObserver,
        header_tail: [u8; 2],
        records: &[SimulcastLayerRecord],
        out: &mut Vec<u8>,
    ) -> Result<EdgeFanoutDatagram, EdgeError> {
        let mut plaintext = Vec::with_capacity(V2_MAX_PLAINTEXT_LEN);
        plaintext.extend_from_slice(&self.tick.to_le_bytes());
        plaintext.extend_from_slice(&header_tail);
        for &rec in records {
            plaintext.push(rec.layer as u8);
            rec.encode_into(&mut plaintext);
        }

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
            record_count: records.len(),
            datagram: out.clone(),
        })
    }

    pub fn fanout_for_seat(
        &self,
        seat: &mut EdgeSeatObserver,
        out: &mut Vec<u8>,
    ) -> Result<EdgeFanoutDatagram, EdgeError> {
        let candidates = self.collect_sorted_candidates(seat);
        let take_count = Self::next_chunk_len(&candidates, usize::from(u16::MAX));
        let header_tail = (take_count as u16).to_le_bytes();
        self.seal_fanout_chunk(seat, header_tail, &candidates[..take_count], out)
    }

    pub fn fanout_datagrams_for_seat(
        &self,
        seat: &mut EdgeSeatObserver,
    ) -> Result<Vec<EdgeFanoutDatagram>, EdgeError> {
        let candidates = self.collect_sorted_candidates(seat);
        let mut scratch = Vec::with_capacity(MAX_DATAGRAM_LEN);
        if candidates.is_empty() {
            return Ok(vec![self.seal_fanout_chunk(
                seat,
                0u16.to_le_bytes(),
                &[],
                &mut scratch,
            )?]);
        }

        let mut chunks: Vec<&[SimulcastLayerRecord]> = Vec::new();
        let mut start = 0usize;
        while start < candidates.len() && chunks.len() < EDGE_FANOUT_MAX_PARTS {
            let count = Self::next_chunk_len(&candidates[start..], usize::from(u8::MAX));
            if count == 0 {
                break;
            }
            chunks.push(&candidates[start..start + count]);
            start += count;
        }

        let total_parts = chunks.len() as u8;
        let mut datagrams = Vec::with_capacity(chunks.len());
        for (part_idx, chunk) in chunks.into_iter().enumerate() {
            let header_tail = if total_parts <= 1 {
                (chunk.len() as u16).to_le_bytes()
            } else {
                [
                    chunk.len() as u8,
                    0x80 | ((total_parts & 0x07) << 4) | ((part_idx as u8) & 0x0f),
                ]
            };
            datagrams.push(self.seal_fanout_chunk(seat, header_tail, chunk, &mut scratch)?);
        }
        Ok(datagrams)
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
    fn fanout_datagrams_for_seat_128_bodies_recovers_all_unique_ids() {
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
        let mut seat = EdgeSeatObserver::new(0, 901, [0.0, 1.5, 0.0], 1, keys.s2c, 1);
        let datagrams = splitter.fanout_datagrams_for_seat(&mut seat).expect("fanout");
        assert!(datagrams.len() > 1);
        assert_eq!(seat.next_pn(), 1 + datagrams.len() as u64);

        let mut window = PacketNumberWindow::new();
        let mut plain = Vec::new();
        let mut seen_ids = BTreeSet::new();
        let mut seen_parts = BTreeSet::new();
        let mut total_records = 0usize;
        let expected_parts = datagrams.len() as u8;

        for dg in &datagrams {
            assert!(dg.datagram.len() <= MAX_DATAGRAM_LEN);
            let hdr = open_v2_datagram(
                &dg.datagram,
                NonceDirection::ServerToClient,
                &keys.s2c,
                &mut window,
                &mut plain,
            )
            .expect("open v2");
            assert_eq!(hdr.kind, V2PacketKind::Layer);
            let (tick, part_idx, total_parts, records) =
                decode_edge_fanout_part(&plain).expect("decode part");
            assert_eq!(tick, 77);
            assert_eq!(total_parts, expected_parts);
            assert_eq!(records.len(), dg.record_count);
            assert!(seen_parts.insert(part_idx));
            total_records += records.len();
            for rec in records {
                assert!(seen_ids.insert(rec.body_id));
            }
        }

        assert_eq!(seen_parts.len(), usize::from(expected_parts));
        for p in 0..expected_parts {
            assert!(seen_parts.contains(&p));
        }
        assert_eq!(total_records, 128);
        assert_eq!(seen_ids.len(), 128);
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
