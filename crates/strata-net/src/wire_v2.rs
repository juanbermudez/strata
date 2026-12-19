use alloc::vec::Vec;
use strata_core::Pcg32;

use crate::crypto::{aead_open_in_place, aead_seal_in_place_checked, derive_key, TAG_LEN};
use crate::keys::MAX_SAFE_PN;

pub const WIRE_V2_VERSION: u8 = 2;
pub const V2_HEADER_LEN: usize = 8;
pub const V2_ENVELOPE_OVERHEAD: usize = 24;
pub const V2_MAX_PLAINTEXT_LEN: usize = 1176;
pub const MAX_HISTORY_TICKS: usize = 128;
pub const DOWNLINK_REPAIR_HEADER_LEN: usize = 16;
pub const REPAIR_REQ_ENTRY_LEN: usize = 12;
pub const MAX_REPAIR_REQ_ENTRIES: usize = (V2_MAX_PLAINTEXT_LEN - 1) / REPAIR_REQ_ENTRY_LEN;
pub const REPAIR_DATA_HEADER_LEN: usize = 6;
pub const REPAIR_DATA_MAX_BODY_LEN: usize = V2_MAX_PLAINTEXT_LEN - REPAIR_DATA_HEADER_LEN;

const PN24_WINDOW: u64 = 1u64 << 24;
const PN24_HALF_WINDOW: u64 = 1u64 << 23;
const PN24_MASK: u64 = PN24_WINDOW - 1;
const MAX_PARTS_PER_TICK: usize = 64;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V2PacketKind {
    Input = 1,
    Bundle = 2,
    Ack = 3,
    RepairReq = 4,
    RepairData = 5,
    Keyframe = 6,
    Layer = 7,
    Control = 8,
}

impl V2PacketKind {
    pub fn from_u8(raw: u8) -> Result<Self, WireV2Error> {
        match raw {
            1 => Ok(Self::Input),
            2 => Ok(Self::Bundle),
            3 => Ok(Self::Ack),
            4 => Ok(Self::RepairReq),
            5 => Ok(Self::RepairData),
            6 => Ok(Self::Keyframe),
            7 => Ok(Self::Layer),
            8 => Ok(Self::Control),
            other => Err(WireV2Error::BadKind(other)),
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonceDirection {
    ClientToServer = 0,
    ServerToClient = 1,
    EdgeToHost = 2,
    HostToEdge = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireV2Error {
    Truncated,
    BufferTooSmall,
    BadVersion(u8),
    BadKind(u8),
    ReplayOrStale,
    AuthFailed,
    PayloadTooLarge,
    NonceExhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V2Header {
    pub kind: V2PacketKind,
    pub conn_id: u32,
    pub pn: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionKeys {
    pub c2s: [u8; 32],
    pub s2c: [u8; 32],
    pub e2h: [u8; 32],
    pub h2e: [u8; 32],
}

impl SessionKeys {
    pub fn from_psk(psk: &[u8; 32], salt: &[u8; 16], conn_id: u32) -> Self {
        Self {
            c2s: derive_key(psk, salt, conn_id, b"c2s"),
            s2c: derive_key(psk, salt, conn_id, b"s2c"),
            e2h: derive_key(psk, salt, conn_id, b"e2h"),
            h2e: derive_key(psk, salt, conn_id, b"h2e"),
        }
    }

    pub fn key_for(&self, dir: NonceDirection) -> &[u8; 32] {
        match dir {
            NonceDirection::ClientToServer => &self.c2s,
            NonceDirection::ServerToClient => &self.s2c,
            NonceDirection::EdgeToHost => &self.e2h,
            NonceDirection::HostToEdge => &self.h2e,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PacketNumberWindow {
    pub highest: u64,
    initialized: bool,
    replay_bitmap: u64,
}

impl PacketNumberWindow {
    pub const fn new() -> Self {
        Self {
            highest: 0,
            initialized: false,
            replay_bitmap: 0,
        }
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn expand_pn24(&self, pn24: u32) -> u64 {
        let truncated = u64::from(pn24 & 0x00ff_ffff);
        if !self.initialized {
            return truncated;
        }
        let expected = self.highest.saturating_add(1);
        let mut candidate = (expected & !PN24_MASK) | truncated;
        if candidate.saturating_add(PN24_HALF_WINDOW) <= expected
            && candidate <= u64::MAX - PN24_WINDOW
        {
            candidate += PN24_WINDOW;
        } else if candidate > expected.saturating_add(PN24_HALF_WINDOW) && candidate >= PN24_WINDOW
        {
            candidate -= PN24_WINDOW;
        }
        candidate
    }

    pub fn check(&self, pn: u64) -> Result<(), WireV2Error> {
        if !self.initialized || pn > self.highest {
            return Ok(());
        }
        let diff = self.highest - pn;
        if diff >= 64 || ((self.replay_bitmap >> diff) & 1) != 0 {
            return Err(WireV2Error::ReplayOrStale);
        }
        Ok(())
    }

    pub fn commit(&mut self, pn: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest = pn;
            self.replay_bitmap = 1;
            return;
        }
        if pn > self.highest {
            let shift = pn - self.highest;
            self.replay_bitmap = if shift >= 64 {
                1
            } else {
                (self.replay_bitmap << shift) | 1
            };
            self.highest = pn;
        } else {
            let diff = self.highest - pn;
            if diff < 64 {
                self.replay_bitmap |= 1u64 << diff;
            }
        }
    }

    pub fn accept(&mut self, pn: u64) -> Result<(), WireV2Error> {
        self.check(pn)?;
        self.commit(pn);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownlinkRepairHeader {
    pub ack_tick: u32,
    pub ack_mask: u32,
    pub parts_mask: u64,
}

impl DownlinkRepairHeader {
    pub fn to_bytes(&self) -> [u8; DOWNLINK_REPAIR_HEADER_LEN] {
        let mut out = [0u8; DOWNLINK_REPAIR_HEADER_LEN];
        out[0..4].copy_from_slice(&self.ack_tick.to_le_bytes());
        out[4..8].copy_from_slice(&self.ack_mask.to_le_bytes());
        out[8..16].copy_from_slice(&self.parts_mask.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, WireV2Error> {
        if bytes.len() < DOWNLINK_REPAIR_HEADER_LEN {
            return Err(WireV2Error::Truncated);
        }
        Ok(Self {
            ack_tick: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            ack_mask: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            parts_mask: u64::from_le_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
        })
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireV2Error> {
        if out.len() < DOWNLINK_REPAIR_HEADER_LEN {
            return Err(WireV2Error::BufferTooSmall);
        }
        out[..DOWNLINK_REPAIR_HEADER_LEN].copy_from_slice(&self.to_bytes());
        Ok(DOWNLINK_REPAIR_HEADER_LEN)
    }

    pub fn acks_tick(&self, tick: u32) -> bool {
        if tick == self.ack_tick {
            return true;
        }
        if tick < self.ack_tick {
            let delta = self.ack_tick - 1 - tick;
            if delta < 32 {
                return ((self.ack_mask >> delta) & 1) != 0;
            }
        }
        false
    }

    pub fn missing_parts_mask(expected_parts: u8, received_mask: u64) -> u64 {
        let clamped = expected_parts.min(MAX_PARTS_PER_TICK as u8);
        let full = if clamped == 64 {
            u64::MAX
        } else {
            (1u64 << clamped) - 1
        };
        full & !received_mask
    }

    pub fn ack_mask_from_predicate<F: Fn(u32) -> bool>(
        ack_tick: u32,
        min_tick: u32,
        is_complete: F,
    ) -> u32 {
        let mut mask = u32::MAX;
        for k in 0..32u32 {
            let Some(t) = ack_tick.checked_sub(1 + k) else {
                break;
            };
            if t < min_tick {
                break;
            }
            if !is_complete(t) {
                mask &= !(1u32 << k);
            }
        }
        mask
    }

    pub fn oldest_incomplete_tick(&self) -> Option<u32> {
        for k in (0..32u32).rev() {
            let Some(t) = self.ack_tick.checked_sub(1 + k) else {
                continue;
            };
            if ((self.ack_mask >> k) & 1) == 0 {
                return Some(t);
            }
        }
        if self.parts_mask != u64::MAX {
            self.ack_tick.checked_add(1)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepairReqEntry {
    pub tick: u32,
    pub held_parts_mask: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepairReqPayload {
    pub entries: Vec<RepairReqEntry>,
}

impl RepairReqPayload {
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireV2Error> {
        if self.entries.len() > MAX_REPAIR_REQ_ENTRIES {
            return Err(WireV2Error::PayloadTooLarge);
        }
        let total = 1 + self.entries.len() * REPAIR_REQ_ENTRY_LEN;
        out.clear();
        out.reserve(total);
        out.push(self.entries.len() as u8);
        for entry in &self.entries {
            out.extend_from_slice(&entry.tick.to_le_bytes());
            out.extend_from_slice(&entry.held_parts_mask.to_le_bytes());
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireV2Error> {
        if bytes.is_empty() {
            return Err(WireV2Error::Truncated);
        }
        let count = usize::from(bytes[0]);
        if count > MAX_REPAIR_REQ_ENTRIES {
            return Err(WireV2Error::PayloadTooLarge);
        }
        let expected = 1 + count * REPAIR_REQ_ENTRY_LEN;
        if bytes.len() < expected {
            return Err(WireV2Error::Truncated);
        }
        if bytes.len() > expected {
            return Err(WireV2Error::PayloadTooLarge);
        }
        let mut entries = Vec::with_capacity(count);
        for i in 0..count {
            let base = 1 + i * REPAIR_REQ_ENTRY_LEN;
            let tick = u32::from_le_bytes([
                bytes[base],
                bytes[base + 1],
                bytes[base + 2],
                bytes[base + 3],
            ]);
            let held_parts_mask = u64::from_le_bytes([
                bytes[base + 4],
                bytes[base + 5],
                bytes[base + 6],
                bytes[base + 7],
                bytes[base + 8],
                bytes[base + 9],
                bytes[base + 10],
                bytes[base + 11],
            ]);
            entries.push(RepairReqEntry {
                tick,
                held_parts_mask,
            });
        }
        Ok(Self { entries })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairDataPayload {
    pub tick: u32,
    pub part_idx: u8,
    pub total_parts: u8,
    pub data: Vec<u8>,
}

impl RepairDataPayload {
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireV2Error> {
        if self.total_parts == 0
            || usize::from(self.total_parts) > MAX_PARTS_PER_TICK
            || self.part_idx >= self.total_parts
        {
            return Err(WireV2Error::BadKind(self.part_idx));
        }
        if self.data.len() > REPAIR_DATA_MAX_BODY_LEN {
            return Err(WireV2Error::PayloadTooLarge);
        }
        out.clear();
        out.reserve(REPAIR_DATA_HEADER_LEN + self.data.len());
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.push(self.part_idx);
        out.push(self.total_parts);
        out.extend_from_slice(&self.data);
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireV2Error> {
        if bytes.len() < REPAIR_DATA_HEADER_LEN {
            return Err(WireV2Error::Truncated);
        }
        if bytes.len() > V2_MAX_PLAINTEXT_LEN {
            return Err(WireV2Error::PayloadTooLarge);
        }
        let tick = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let part_idx = bytes[4];
        let total_parts = bytes[5];
        if total_parts == 0
            || usize::from(total_parts) > MAX_PARTS_PER_TICK
            || part_idx >= total_parts
        {
            return Err(WireV2Error::BadKind(part_idx));
        }
        Ok(Self {
            tick,
            part_idx,
            total_parts,
            data: bytes[REPAIR_DATA_HEADER_LEN..].to_vec(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepairOutcome {
    Parts(Vec<Vec<u8>>),
    ExpiredNeedsKeyframe { oldest_retained: u32 },
}

#[derive(Clone, Debug)]
struct TickPublication {
    tick: u32,
    parts: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct PublicationHistory128 {
    pub oldest_tick: u32,
    newest_tick: u32,
    has_any: bool,
    slots: Vec<Option<TickPublication>>,
}

impl PublicationHistory128 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn newest_tick(&self) -> Option<u32> {
        if self.has_any {
            Some(self.newest_tick)
        } else {
            None
        }
    }

    pub fn retained_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.is_some()).count()
    }

    pub fn part_count(&self, tick: u32) -> Option<u8> {
        if !self.has_any || tick < self.oldest_tick || tick > self.newest_tick {
            return None;
        }
        let slot = self.slots.get((tick as usize) % MAX_HISTORY_TICKS)?;
        let entry = slot.as_ref()?;
        if entry.tick == tick {
            Some(entry.parts.len() as u8)
        } else {
            None
        }
    }

    pub fn record_tick(&mut self, tick: u32, mut parts: Vec<Vec<u8>>) {
        if self.slots.is_empty() {
            self.slots.resize_with(MAX_HISTORY_TICKS, || None);
        }
        if parts.len() > MAX_PARTS_PER_TICK {
            parts.truncate(MAX_PARTS_PER_TICK);
        }

        if !self.has_any {
            self.has_any = true;
            self.oldest_tick = tick;
            self.newest_tick = tick;
        } else if tick > self.newest_tick {
            self.newest_tick = tick;
            let min_retained = self.newest_tick.saturating_sub((MAX_HISTORY_TICKS - 1) as u32);
            for slot in &mut self.slots {
                if let Some(entry) = slot {
                    if entry.tick < min_retained {
                        *slot = None;
                    }
                }
            }
        } else if tick < self.newest_tick.saturating_sub((MAX_HISTORY_TICKS - 1) as u32) {
            return;
        }

        let idx = (tick as usize) % MAX_HISTORY_TICKS;
        self.slots[idx] = Some(TickPublication { tick, parts });
        self.recompute_oldest();
    }

    fn recompute_oldest(&mut self) {
        let mut min_tick = u32::MAX;
        for entry in self.slots.iter().flatten() {
            if entry.tick < min_tick {
                min_tick = entry.tick;
            }
        }
        if min_tick != u32::MAX {
            self.oldest_tick = min_tick;
        }
    }

    pub fn request(&self, tick: u32, missing_parts_mask: u64) -> RepairOutcome {
        if !self.has_any || tick < self.oldest_tick {
            return RepairOutcome::ExpiredNeedsKeyframe {
                oldest_retained: self.oldest_tick,
            };
        }
        if tick > self.newest_tick {
            return RepairOutcome::Parts(Vec::new());
        }
        let idx = (tick as usize) % MAX_HISTORY_TICKS;
        let Some(entry) = self.slots.get(idx).and_then(|s| s.as_ref()) else {
            return RepairOutcome::ExpiredNeedsKeyframe {
                oldest_retained: self.oldest_tick,
            };
        };
        if entry.tick != tick {
            return RepairOutcome::ExpiredNeedsKeyframe {
                oldest_retained: self.oldest_tick,
            };
        }

        let mut out = Vec::new();
        for (i, part) in entry.parts.iter().enumerate() {
            if ((missing_parts_mask >> i) & 1) != 0 {
                out.push(part.clone());
            }
        }
        RepairOutcome::Parts(out)
    }

    pub fn request_from_received(&self, tick: u32, received_parts_mask: u64) -> RepairOutcome {
        let Some(count) = self.part_count(tick) else {
            return self.request(tick, 0);
        };
        let missing = DownlinkRepairHeader::missing_parts_mask(count, received_parts_mask);
        self.request(tick, missing)
    }

    pub fn request_from_header(
        &self,
        header: &DownlinkRepairHeader,
    ) -> Option<(u32, RepairOutcome)> {
        let tick = header.oldest_incomplete_tick()?;
        Some((tick, self.request_from_received(tick, header.parts_mask)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapCounters32(pub u32);

impl TapCounters32 {
    pub const MAX_SLOTS: usize = 8;

    pub const fn new() -> Self {
        Self(0)
    }

    #[inline]
    pub const fn get(self, slot: usize) -> u8 {
        if slot >= Self::MAX_SLOTS {
            return 0;
        }
        ((self.0 >> (slot * 4)) & 0x0f) as u8
    }

    #[inline]
    pub fn increment_tap(&mut self, slot: usize) {
        if slot >= Self::MAX_SLOTS {
            return;
        }
        let shift = slot * 4;
        let current = ((self.0 >> shift) & 0x0f) as u8;
        let next = (current.wrapping_add(1)) & 0x0f;
        self.0 = (self.0 & !(0x0fu32 << shift)) | (u32::from(next) << shift);
    }

    #[inline]
    pub const fn delta_slot(self, prev: Self, slot: usize) -> u8 {
        self.get(slot).wrapping_sub(prev.get(slot)) & 0x0f
    }

    pub const fn delta_since(self, prev: Self) -> [u8; Self::MAX_SLOTS] {
        [
            self.delta_slot(prev, 0),
            self.delta_slot(prev, 1),
            self.delta_slot(prev, 2),
            self.delta_slot(prev, 3),
            self.delta_slot(prev, 4),
            self.delta_slot(prev, 5),
            self.delta_slot(prev, 6),
            self.delta_slot(prev, 7),
        ]
    }

    pub const fn to_le_bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }

    pub const fn from_le_bytes(bytes: [u8; 4]) -> Self {
        Self(u32::from_le_bytes(bytes))
    }
}

#[derive(Clone, Debug)]
pub struct GilbertElliottChannel {
    pub p: f32,
    pub r: f32,
    pub h: f32,
    pub k: f32,
    pub in_bad: bool,
    pub rng: Pcg32,
}

impl GilbertElliottChannel {
    pub fn new(p: f32, r: f32, h: f32, k: f32, seed: u64) -> Self {
        Self {
            p: p.clamp(0.0, 1.0),
            r: r.clamp(0.0, 1.0),
            h: h.clamp(0.0, 1.0),
            k: k.clamp(0.0, 1.0),
            in_bad: false,
            rng: Pcg32::from_seed(seed),
        }
    }

    pub fn burst_2pct(seed: u64) -> Self {
        Self::new(0.0068, 1.0 / 3.0, 0.0, 1.0, seed)
    }

    pub fn step_drop(&mut self) -> bool {
        let transition_roll = self.rng.next_f32();
        if self.in_bad {
            if transition_roll < self.r {
                self.in_bad = false;
            }
        } else if transition_roll < self.p {
            self.in_bad = true;
        }
        let deliver_prob = if self.in_bad { self.h } else { self.k };
        self.rng.next_f32() >= deliver_prob
    }
}

#[inline]
pub const fn check_v2_pn(pn: u64) -> Result<(), WireV2Error> {
    if pn == 0 || pn > MAX_SAFE_PN {
        Err(WireV2Error::NonceExhausted)
    } else {
        Ok(())
    }
}

#[inline]
pub fn next_safe_pn(next_pn: &mut u64) -> Result<u64, WireV2Error> {
    check_v2_pn(*next_pn)?;
    let allocated = *next_pn;
    *next_pn = allocated.saturating_add(1);
    Ok(allocated)
}

#[inline]
pub fn build_v2_nonce(dir: NonceDirection, pn: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(&(dir as u32).to_le_bytes());
    nonce[4..12].copy_from_slice(&pn.to_le_bytes());
    nonce
}

fn parse_raw_header(datagram: &[u8]) -> Result<(V2PacketKind, u32, u32), WireV2Error> {
    if datagram.len() < V2_HEADER_LEN {
        return Err(WireV2Error::Truncated);
    }
    let version = datagram[0] >> 4;
    if version != WIRE_V2_VERSION {
        return Err(WireV2Error::BadVersion(version));
    }
    let kind = V2PacketKind::from_u8(datagram[0] & 0x0f)?;
    let conn_id = u32::from_le_bytes([datagram[1], datagram[2], datagram[3], datagram[4]]);
    let pn24 = u32::from_le_bytes([datagram[5], datagram[6], datagram[7], 0]);
    Ok((kind, conn_id, pn24))
}

pub fn peek_v2_conn_id(datagram: &[u8]) -> Result<(V2PacketKind, u32), WireV2Error> {
    let (kind, conn_id, _) = parse_raw_header(datagram)?;
    Ok((kind, conn_id))
}

pub fn seal_v2_datagram(
    kind: V2PacketKind,
    conn_id: u32,
    pn: u64,
    dir: NonceDirection,
    key: &[u8; 32],
    plaintext: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), WireV2Error> {
    if pn > MAX_SAFE_PN {
        return Err(WireV2Error::NonceExhausted);
    }
    if plaintext.len() > V2_MAX_PLAINTEXT_LEN {
        return Err(WireV2Error::PayloadTooLarge);
    }

    let mut header = [0u8; V2_HEADER_LEN];
    header[0] = (WIRE_V2_VERSION << 4) | (kind as u8);
    header[1..5].copy_from_slice(&conn_id.to_le_bytes());
    header[5] = (pn & 0xff) as u8;
    header[6] = ((pn >> 8) & 0xff) as u8;
    header[7] = ((pn >> 16) & 0xff) as u8;

    out.clear();
    out.reserve(V2_ENVELOPE_OVERHEAD + plaintext.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(plaintext);

    let nonce = build_v2_nonce(dir, pn);
    let tag = aead_seal_in_place_checked(key, &nonce, &header, &mut out[V2_HEADER_LEN..])
        .map_err(|_| WireV2Error::NonceExhausted)?;
    out.extend_from_slice(&tag);
    Ok(())
}

pub fn open_v2_datagram(
    datagram: &[u8],
    dir: NonceDirection,
    key: &[u8; 32],
    window: &mut PacketNumberWindow,
    plaintext_out: &mut Vec<u8>,
) -> Result<V2Header, WireV2Error> {
    if datagram.len() < V2_ENVELOPE_OVERHEAD {
        return Err(WireV2Error::Truncated);
    }
    let payload_len = datagram.len() - V2_ENVELOPE_OVERHEAD;
    if payload_len > V2_MAX_PLAINTEXT_LEN {
        return Err(WireV2Error::PayloadTooLarge);
    }

    let (kind, conn_id, pn24) = parse_raw_header(datagram)?;
    let pn = window.expand_pn24(pn24);
    if pn > MAX_SAFE_PN {
        return Err(WireV2Error::NonceExhausted);
    }
    window.check(pn)?;

    let aad = &datagram[..V2_HEADER_LEN];
    let ciphertext = &datagram[V2_HEADER_LEN..V2_HEADER_LEN + payload_len];
    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&datagram[datagram.len() - TAG_LEN..]);

    plaintext_out.clear();
    plaintext_out.extend_from_slice(ciphertext);

    let nonce = build_v2_nonce(dir, pn);
    if aead_open_in_place(key, &nonce, aad, plaintext_out, &tag).is_err() {
        plaintext_out.clear();
        return Err(WireV2Error::AuthFailed);
    }

    window.commit(pn);
    Ok(V2Header { kind, conn_id, pn })
}
