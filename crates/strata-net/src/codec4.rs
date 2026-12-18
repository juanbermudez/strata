use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, PI, TAU};
use strata_core::math::{abs_f32, clamp_f32, floor_f32, round_f32, sqrt_f32};
use strata_core::{Bitboard64, Planar8x8};

use crate::wire_v2::V2_MAX_PLAINTEXT_LEN;

pub const STRACE1_MAGIC: [u8; 8] = *b"STRACE1\0";
pub const STRACE1_HEADER_LEN: usize = 16;
pub const STRACE1_BODY_LEN: usize = 29;
pub const STRACE1_PART_DAMAGE_LEN: usize = 6;
pub const STRACE1_BURST_LEN: usize = 16;
pub const STRACE1_OCCUPANCY_LEN: usize = 10;

pub const CODEC4_DIRTY_POSE: u8 = 1 << 0;
pub const CODEC4_DIRTY_AIM: u8 = 1 << 1;
pub const CODEC4_DIRTY_HEAT: u8 = 1 << 2;
pub const CODEC4_DIRTY_PARTS: u8 = 1 << 3;
pub const CODEC4_FLAG_GROUNDED: u8 = 1 << 4;
pub const CODEC4_FLAG_ESCAPE: u8 = 1 << 5;
pub const CODEC4_FLAG_WIDE_HEAT: u8 = 1 << 6;

pub const CODEC4_AIM_EPSILON_RAD: f32 = 0.002;
pub const SIMULCAST_HEADER_LEN: usize = 6;
pub const SIMULCAST_RECORD_LEN: usize = 13;

const POSE_DELTA_QUANTUM_M: f32 = 0.005;
const POSE_ESCAPE_XZ_QUANTUM_M: f32 = 0.002;
const POSE_Y_QUANTUM_M: f32 = 0.005;
const POSE_Y_BIAS: i32 = 16_384;
const VEL_QUANTUM_MPS: f32 = 0.02;

const BURST_FLAG_WIDE_SEED: u64 = 1u64 << 60;
const BURST_FLAG_WIDE_META: u64 = 1u64 << 61;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec4Error {
    BadMagic,
    Truncated,
    InvalidField,
    BufferTooSmall,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StraceHeader {
    pub tick_rate: u32,
    pub body_count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StraceBodySample {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vz: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub grounded: u8,
}

impl From<StraceBodySample> for BodyStateSample {
    fn from(s: StraceBodySample) -> Self {
        Self {
            x: s.x,
            y: s.y,
            z: s.z,
            vx: s.vx,
            vz: s.vz,
            yaw: s.yaw,
            pitch: s.pitch,
            grounded: s.grounded != 0,
        }
    }
}

impl From<BodyStateSample> for StraceBodySample {
    fn from(s: BodyStateSample) -> Self {
        Self {
            x: s.x,
            y: s.y,
            z: s.z,
            vx: s.vx,
            vz: s.vz,
            yaw: s.yaw,
            pitch: s.pitch,
            grounded: u8::from(s.grounded),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StracePartDamage {
    pub body: u16,
    pub mask: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StraceBurst {
    pub origin: u16,
    pub seed: u32,
    pub class: u8,
    pub count: u8,
    pub yaw: f32,
    pub pitch: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StraceOccupancy {
    pub structure: u16,
    pub bits: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StraceTick {
    pub tick: u32,
    pub bodies: Vec<StraceBodySample>,
    pub part_damage: Vec<StracePartDamage>,
    pub bursts: Vec<StraceBurst>,
    pub occupancy: Vec<StraceOccupancy>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StraceFile {
    pub header: StraceHeader,
    pub ticks: Vec<StraceTick>,
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Codec4Error> {
        let end = self.pos.checked_add(len).ok_or(Codec4Error::Truncated)?;
        if end > self.bytes.len() {
            return Err(Codec4Error::Truncated);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, Codec4Error> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, Codec4Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, Codec4Error> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, Codec4Error> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_f32_finite(&mut self) -> Result<f32, Codec4Error> {
        let v = f32::from_bits(self.read_u32()?);
        if !v.is_finite() {
            return Err(Codec4Error::InvalidField);
        }
        Ok(v)
    }
}

pub fn encode_strace1(file: &StraceFile) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        STRACE1_HEADER_LEN
            + file.ticks.len()
                * (10 + (file.header.body_count as usize) * STRACE1_BODY_LEN),
    );
    out.extend_from_slice(&STRACE1_MAGIC);
    out.extend_from_slice(&file.header.tick_rate.to_le_bytes());
    out.extend_from_slice(&file.header.body_count.to_le_bytes());

    for tick in &file.ticks {
        out.extend_from_slice(&tick.tick.to_le_bytes());
        for body in &tick.bodies {
            out.extend_from_slice(&body.x.to_bits().to_le_bytes());
            out.extend_from_slice(&body.y.to_bits().to_le_bytes());
            out.extend_from_slice(&body.z.to_bits().to_le_bytes());
            out.extend_from_slice(&body.vx.to_bits().to_le_bytes());
            out.extend_from_slice(&body.vz.to_bits().to_le_bytes());
            out.extend_from_slice(&body.yaw.to_bits().to_le_bytes());
            out.extend_from_slice(&body.pitch.to_bits().to_le_bytes());
            out.push(body.grounded);
        }
        out.extend_from_slice(&(tick.part_damage.len() as u16).to_le_bytes());
        for dmg in &tick.part_damage {
            out.extend_from_slice(&dmg.body.to_le_bytes());
            out.extend_from_slice(&dmg.mask.to_le_bytes());
        }
        out.extend_from_slice(&(tick.bursts.len() as u16).to_le_bytes());
        for burst in &tick.bursts {
            out.extend_from_slice(&burst.origin.to_le_bytes());
            out.extend_from_slice(&burst.seed.to_le_bytes());
            out.push(burst.class);
            out.push(burst.count);
            out.extend_from_slice(&burst.yaw.to_bits().to_le_bytes());
            out.extend_from_slice(&burst.pitch.to_bits().to_le_bytes());
        }
        out.extend_from_slice(&(tick.occupancy.len() as u16).to_le_bytes());
        for occ in &tick.occupancy {
            out.extend_from_slice(&occ.structure.to_le_bytes());
            out.extend_from_slice(&occ.bits.to_le_bytes());
        }
    }
    out
}

pub fn decode_strace1(bytes: &[u8]) -> Result<StraceFile, Codec4Error> {
    let mut cur = Cursor::new(bytes);
    let magic = cur.take(8)?;
    if magic != STRACE1_MAGIC {
        return Err(Codec4Error::BadMagic);
    }
    let tick_rate = cur.read_u32()?;
    if tick_rate == 0 {
        return Err(Codec4Error::InvalidField);
    }
    let body_count = cur.read_u32()?;
    let body_count_usize = usize::try_from(body_count).map_err(|_| Codec4Error::InvalidField)?;
    let bodies_bytes = body_count_usize
        .checked_mul(STRACE1_BODY_LEN)
        .ok_or(Codec4Error::InvalidField)?;

    let mut ticks = Vec::new();
    while cur.remaining() > 0 {
        let tick = cur.read_u32()?;
        if cur.remaining() < bodies_bytes {
            return Err(Codec4Error::Truncated);
        }
        let mut bodies = Vec::with_capacity(body_count_usize);
        for _ in 0..body_count_usize {
            let x = cur.read_f32_finite()?;
            let y = cur.read_f32_finite()?;
            let z = cur.read_f32_finite()?;
            let vx = cur.read_f32_finite()?;
            let vz = cur.read_f32_finite()?;
            let yaw = cur.read_f32_finite()?;
            let pitch = cur.read_f32_finite()?;
            let grounded = cur.read_u8()?;
            if grounded > 1 {
                return Err(Codec4Error::InvalidField);
            }
            bodies.push(StraceBodySample {
                x,
                y,
                z,
                vx,
                vz,
                yaw,
                pitch,
                grounded,
            });
        }

        let part_damage_count = usize::from(cur.read_u16()?);
        let dmg_bytes = part_damage_count
            .checked_mul(STRACE1_PART_DAMAGE_LEN)
            .ok_or(Codec4Error::Truncated)?;
        if cur.remaining() < dmg_bytes {
            return Err(Codec4Error::Truncated);
        }
        let mut part_damage = Vec::with_capacity(part_damage_count);
        for _ in 0..part_damage_count {
            let body = cur.read_u16()?;
            let mask = cur.read_u32()?;
            if u32::from(body) >= body_count {
                return Err(Codec4Error::InvalidField);
            }
            part_damage.push(StracePartDamage { body, mask });
        }

        let burst_count = usize::from(cur.read_u16()?);
        let burst_bytes = burst_count
            .checked_mul(STRACE1_BURST_LEN)
            .ok_or(Codec4Error::Truncated)?;
        if cur.remaining() < burst_bytes {
            return Err(Codec4Error::Truncated);
        }
        let mut bursts = Vec::with_capacity(burst_count);
        for _ in 0..burst_count {
            let origin = cur.read_u16()?;
            let seed = cur.read_u32()?;
            let class = cur.read_u8()?;
            let count = cur.read_u8()?;
            let yaw = cur.read_f32_finite()?;
            let pitch = cur.read_f32_finite()?;
            bursts.push(StraceBurst {
                origin,
                seed,
                class,
                count,
                yaw,
                pitch,
            });
        }

        let occupancy_count = usize::from(cur.read_u16()?);
        let occ_bytes = occupancy_count
            .checked_mul(STRACE1_OCCUPANCY_LEN)
            .ok_or(Codec4Error::Truncated)?;
        if cur.remaining() < occ_bytes {
            return Err(Codec4Error::Truncated);
        }
        let mut occupancy = Vec::with_capacity(occupancy_count);
        for _ in 0..occupancy_count {
            let structure = cur.read_u16()?;
            let bits = cur.read_u64()?;
            occupancy.push(StraceOccupancy { structure, bits });
        }

        ticks.push(StraceTick {
            tick,
            bodies,
            part_damage,
            bursts,
            occupancy,
        });
    }

    Ok(StraceFile {
        header: StraceHeader {
            tick_rate,
            body_count,
        },
        ticks,
    })
}

pub fn epsilon_m(distance_m: f32) -> f32 {
    clamp_f32(distance_m * 0.0005, 0.005, 0.120)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyStateSample {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub vx: f32,
    pub vz: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub grounded: bool,
}

impl BodyStateSample {
    pub fn distance_to_point(&self, observer: [f32; 3]) -> f32 {
        let dx = self.x - observer[0];
        let dy = self.y - observer[1];
        let dz = self.z - observer[2];
        sqrt_f32(dx * dx + dy * dy + dz * dz)
    }

    pub fn position_error_m(&self, other: &Self) -> f32 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        let dz = self.z - other.z;
        sqrt_f32(dx * dx + dy * dy + dz * dz)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyPredictorState {
    pub last: BodyStateSample,
    pub heat_bins: [u8; 4],
    pub part_mask: u32,
}

impl BodyPredictorState {
    pub fn predict(&self, dt_s: f32) -> BodyStateSample {
        let mut pred = self.last;
        pred.x += pred.vx * dt_s;
        pred.z += pred.vz * dt_s;
        pred
    }

    pub fn advance_unobserved(&mut self, dt_s: f32) {
        self.last = self.predict(dt_s);
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimulcastLayerKind {
    L0 = 0,
    L1 = 1,
    L2 = 2,
}

impl SimulcastLayerKind {
    pub const fn quantum_m(self) -> f32 {
        match self {
            Self::L2 => 0.005,
            Self::L1 => 0.030,
            Self::L0 => 0.120,
        }
    }

    pub const fn from_u8(raw: u8) -> Result<Self, Codec4Error> {
        match raw {
            0 => Ok(Self::L0),
            1 => Ok(Self::L1),
            2 => Ok(Self::L2),
            _ => Err(Codec4Error::InvalidField),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SimulcastLayerRecord {
    pub layer: SimulcastLayerKind,
    pub body_id: u16,
    pub x_q: i32,
    pub z_q: i32,
    pub y_q: u16,
    pub yaw_q: u8,
    pub pitch_q: i8,
    pub part_seq_summary: u16,
}

impl SimulcastLayerRecord {
    pub fn from_body(
        layer: SimulcastLayerKind,
        body_id: u16,
        body: &BodyStateSample,
        part_seq_summary: u16,
    ) -> Self {
        let q = layer.quantum_m();
        let x_q = quantize_signed_clamped(body.x / q, 20);
        let z_q = quantize_signed_clamped(body.z / q, 20);
        let y_q = quantize_y_u16(body.y);
        let yaw_q = quantize_yaw_u8(body.yaw);
        let pitch_q = quantize_pitch_i8(body.pitch);
        Self {
            layer,
            body_id,
            x_q,
            z_q,
            y_q,
            yaw_q,
            pitch_q,
            part_seq_summary,
        }
    }

    pub fn to_body(&self) -> BodyStateSample {
        let q = self.layer.quantum_m();
        BodyStateSample {
            x: (self.x_q as f32) * q,
            y: dequantize_y_u16(self.y_q),
            z: (self.z_q as f32) * q,
            vx: 0.0,
            vz: 0.0,
            yaw: dequantize_yaw_u8(self.yaw_q),
            pitch: dequantize_pitch_i8(self.pitch_q),
            grounded: true,
        }
    }

    pub fn encode_into(&self, out: &mut [u8; SIMULCAST_RECORD_LEN]) {
        out[0..2].copy_from_slice(&self.body_id.to_le_bytes());
        let xz = pack_signed(self.x_q, 20) | (pack_signed(self.z_q, 20) << 20);
        let xz_bytes = xz.to_le_bytes();
        out[2..7].copy_from_slice(&xz_bytes[0..5]);
        out[7..9].copy_from_slice(&self.y_q.to_le_bytes());
        out[9] = self.yaw_q;
        out[10] = self.pitch_q as u8;
        out[11..13].copy_from_slice(&self.part_seq_summary.to_le_bytes());
    }

    pub fn decode_from(layer: SimulcastLayerKind, bytes: &[u8]) -> Result<Self, Codec4Error> {
        if bytes.len() < SIMULCAST_RECORD_LEN {
            return Err(Codec4Error::Truncated);
        }
        let body_id = u16::from_le_bytes([bytes[0], bytes[1]]);
        let xz = u64::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], 0, 0, 0]);
        let x_q = unpack_signed(xz, 20);
        let z_q = unpack_signed(xz >> 20, 20);
        let y_q = u16::from_le_bytes([bytes[7], bytes[8]]);
        let yaw_q = bytes[9];
        let pitch_q = bytes[10] as i8;
        let part_seq_summary = u16::from_le_bytes([bytes[11], bytes[12]]);
        Ok(Self {
            layer,
            body_id,
            x_q,
            z_q,
            y_q,
            yaw_q,
            pitch_q,
            part_seq_summary,
        })
    }
}

pub fn encode_simulcast_slice(
    layer: SimulcastLayerKind,
    tick: u32,
    records: &[SimulcastLayerRecord],
    out: &mut Vec<u8>,
) -> Result<usize, Codec4Error> {
    if records.len() > usize::from(u8::MAX) {
        return Err(Codec4Error::BufferTooSmall);
    }
    let total_len = SIMULCAST_HEADER_LEN + records.len() * SIMULCAST_RECORD_LEN;
    if total_len > V2_MAX_PLAINTEXT_LEN {
        return Err(Codec4Error::BufferTooSmall);
    }
    out.clear();
    out.reserve(total_len);
    out.push(layer as u8);
    out.push(records.len() as u8);
    out.extend_from_slice(&tick.to_le_bytes());

    let mut rec_buf = [0u8; SIMULCAST_RECORD_LEN];
    for rec in records {
        if rec.layer != layer {
            return Err(Codec4Error::InvalidField);
        }
        rec.encode_into(&mut rec_buf);
        out.extend_from_slice(&rec_buf);
    }
    Ok(total_len)
}

pub fn decode_simulcast_slice(
    bytes: &[u8],
) -> Result<(SimulcastLayerKind, u32, Vec<SimulcastLayerRecord>), Codec4Error> {
    if bytes.len() < SIMULCAST_HEADER_LEN {
        return Err(Codec4Error::Truncated);
    }
    let layer = SimulcastLayerKind::from_u8(bytes[0])?;
    let count = usize::from(bytes[1]);
    let tick = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    let expected = SIMULCAST_HEADER_LEN + count * SIMULCAST_RECORD_LEN;
    if bytes.len() < expected {
        return Err(Codec4Error::Truncated);
    }
    if bytes.len() != expected {
        return Err(Codec4Error::InvalidField);
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let start = SIMULCAST_HEADER_LEN + i * SIMULCAST_RECORD_LEN;
        records.push(SimulcastLayerRecord::decode_from(
            layer,
            &bytes[start..start + SIMULCAST_RECORD_LEN],
        )?);
    }
    Ok((layer, tick, records))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codec4Datagram {
    pub bodies: Vec<(u16, BodyStateSample)>,
    pub occupancy: Vec<(u16, Bitboard64<Planar8x8>)>,
}

impl Codec4Datagram {
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), Codec4Error> {
        let body_count = u16::try_from(self.bodies.len()).map_err(|_| Codec4Error::BufferTooSmall)?;
        let occ_count =
            u16::try_from(self.occupancy.len()).map_err(|_| Codec4Error::BufferTooSmall)?;
        let total = 4 + self.bodies.len() * 16 + self.occupancy.len() * 10;
        if total > V2_MAX_PLAINTEXT_LEN {
            return Err(Codec4Error::BufferTooSmall);
        }
        out.clear();
        out.reserve(total);
        out.extend_from_slice(&body_count.to_le_bytes());
        out.extend_from_slice(&occ_count.to_le_bytes());
        for &(body_id, body) in &self.bodies {
            out.extend_from_slice(&body_id.to_le_bytes());
            out.push(u8::from(body.grounded));
            let pose = encode_escape_pose(&body);
            out.extend_from_slice(&pose);
            let aim = encode_aim_3b(body.yaw, body.pitch);
            out.extend_from_slice(&aim);
        }
        for &(structure_id, bb) in &self.occupancy {
            out.extend_from_slice(&structure_id.to_le_bytes());
            out.extend_from_slice(&bb.bits.to_le_bytes());
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Codec4Error> {
        let mut cur = Cursor::new(bytes);
        let body_count = usize::from(cur.read_u16()?);
        let occ_count = usize::from(cur.read_u16()?);
        let expected = 4 + body_count * 16 + occ_count * 10;
        if bytes.len() < expected {
            return Err(Codec4Error::Truncated);
        }
        if bytes.len() != expected {
            return Err(Codec4Error::InvalidField);
        }
        let mut bodies = Vec::with_capacity(body_count);
        for _ in 0..body_count {
            let body_id = cur.read_u16()?;
            let grounded_raw = cur.read_u8()?;
            if grounded_raw > 1 {
                return Err(Codec4Error::InvalidField);
            }
            let pose_slice = cur.take(10)?;
            let mut pose_arr = [0u8; 10];
            pose_arr.copy_from_slice(pose_slice);
            let mut sample = decode_escape_pose(&pose_arr, grounded_raw != 0);
            let aim_slice = cur.take(3)?;
            let (yaw, pitch) = decode_aim_3b([aim_slice[0], aim_slice[1], aim_slice[2]]);
            sample.yaw = yaw;
            sample.pitch = pitch;
            bodies.push((body_id, sample));
        }
        let mut occupancy = Vec::with_capacity(occ_count);
        for _ in 0..occ_count {
            let structure_id = cur.read_u16()?;
            let bits = cur.read_u64()?;
            occupancy.push((structure_id, Bitboard64::<Planar8x8>::from_bits(bits)));
        }
        Ok(Self { bodies, occupancy })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codec4TickInput<'a> {
    pub tick: u32,
    pub dt_s: f32,
    pub observer_pos: [f32; 3],
    pub bodies: &'a [(u16, BodyStateSample)],
    pub heat_updates: &'a [(u16, [u8; 4])],
    pub part_updates: &'a [(u16, u32)],
    pub bursts: &'a [StraceBurst],
    pub occupancy: &'a [(u16, Bitboard64<Planar8x8>)],
    pub force_resync: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codec4DecodedFrame {
    pub tick: u32,
    pub bodies: Vec<(u16, BodyStateSample)>,
    pub heat_updates: Vec<(u16, [u8; 4])>,
    pub part_updates: Vec<(u16, u32)>,
    pub bursts: Vec<StraceBurst>,
    pub occupancy_deltas: Vec<(u16, Bitboard64<Planar8x8>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Codec4Session {
    pub predictors: BTreeMap<u16, BodyPredictorState>,
    pub occupancy: BTreeMap<u16, Bitboard64<Planar8x8>>,
    pub last_sent_tick: BTreeMap<u16, u32>,
    pub heartbeat_ticks: u32,
}

impl Codec4Session {
    pub fn new(heartbeat_ticks: u32) -> Self {
        Self {
            predictors: BTreeMap::new(),
            occupancy: BTreeMap::new(),
            last_sent_tick: BTreeMap::new(),
            heartbeat_ticks,
        }
    }

    pub fn encode_tick(
        &mut self,
        input: &Codec4TickInput<'_>,
        out: &mut Vec<u8>,
    ) -> Result<usize, Codec4Error> {
        let mut heat_map = BTreeMap::new();
        for &(id, bins) in input.heat_updates {
            heat_map.insert(id, bins);
        }
        let mut part_map = BTreeMap::new();
        for &(id, mask) in input.part_updates {
            part_map.insert(id, mask);
        }

        let mut body_records = Vec::new();
        let mut body_count: u16 = 0;

        for &(body_id, target) in input.bodies {
            let is_new = !self.predictors.contains_key(&body_id);
            let state = self.predictors.entry(body_id).or_default();
            let pred = if is_new { target } else { state.predict(input.dt_s) };

            let dist = target.distance_to_point(input.observer_pos);
            let eps = epsilon_m(dist);
            let pos_err = target.position_error_m(&pred);
            let yaw_err = angle_error_rad(target.yaw, pred.yaw);
            let pitch_err = angle_error_rad(target.pitch, pred.pitch);
            let grounded_changed = target.grounded != pred.grounded;

            let heartbeat_due = self.heartbeat_ticks > 0
                && self
                    .last_sent_tick
                    .get(&body_id)
                    .is_none_or(|&t| input.tick.saturating_sub(t) >= self.heartbeat_ticks);

            let want_pose = is_new
                || input.force_resync
                || heartbeat_due
                || grounded_changed
                || pos_err > eps;
            let want_aim = is_new
                || input.force_resync
                || yaw_err > CODEC4_AIM_EPSILON_RAD
                || pitch_err > CODEC4_AIM_EPSILON_RAD;

            let new_heat = heat_map.get(&body_id).copied();
            let want_heat = new_heat.is_some_and(|bins| bins != state.heat_bins || input.force_resync);
            let new_parts = part_map.get(&body_id).copied();
            let want_parts =
                new_parts.is_some_and(|mask| mask != state.part_mask || input.force_resync);

            if !(want_pose || want_aim || want_heat || want_parts) {
                state.last = pred;
                continue;
            }

            let mut header = 0u8;
            if target.grounded {
                header |= CODEC4_FLAG_GROUNDED;
            }

            let mut use_escape = false;
            if want_pose {
                header |= CODEC4_DIRTY_POSE;
                let dx = target.x - pred.x;
                let dz = target.z - pred.z;
                let dy = abs_f32(target.y - pred.y);
                let delta_fits = !is_new
                    && !input.force_resync
                    && target.grounded
                    && pred.grounded
                    && dy <= eps
                    && abs_f32(dx) <= 20.0
                    && abs_f32(dz) <= 20.0
                    && abs_f32(target.vx) <= 20.4
                    && abs_f32(target.vz) <= 20.4;
                if !delta_fits {
                    use_escape = true;
                    header |= CODEC4_FLAG_ESCAPE;
                }
            }
            if want_aim {
                header |= CODEC4_DIRTY_AIM;
            }
            let wide_heat = new_heat.is_some_and(|bins| bins.iter().any(|&v| v > 15));
            if want_heat {
                header |= CODEC4_DIRTY_HEAT;
                if wide_heat {
                    header |= CODEC4_FLAG_WIDE_HEAT;
                }
            }
            if want_parts {
                header |= CODEC4_DIRTY_PARTS;
            }

            let mut rec = Vec::with_capacity(24);
            rec.extend_from_slice(&body_id.to_le_bytes());
            rec.push(header);

            let mut updated_sample = pred;
            updated_sample.grounded = target.grounded;

            if want_pose {
                if use_escape {
                    let bytes = encode_escape_pose(&target);
                    rec.extend_from_slice(&bytes);
                    let decoded = decode_escape_pose(&bytes, target.grounded);
                    updated_sample.x = decoded.x;
                    updated_sample.y = decoded.y;
                    updated_sample.z = decoded.z;
                    updated_sample.vx = decoded.vx;
                    updated_sample.vz = decoded.vz;
                } else {
                    let bytes = encode_grounded_delta_pose(&pred, &target);
                    rec.extend_from_slice(&bytes);
                    let decoded = decode_grounded_delta_pose(&pred, &bytes, target.grounded);
                    updated_sample.x = decoded.x;
                    updated_sample.y = decoded.y;
                    updated_sample.z = decoded.z;
                    updated_sample.vx = decoded.vx;
                    updated_sample.vz = decoded.vz;
                }
            }

            if want_aim {
                let bytes = encode_aim_3b(target.yaw, target.pitch);
                rec.extend_from_slice(&bytes);
                let (yaw, pitch) = decode_aim_3b(bytes);
                updated_sample.yaw = yaw;
                updated_sample.pitch = pitch;
            }

            if let Some(bins) = new_heat.filter(|_| want_heat) {
                if wide_heat {
                    rec.extend_from_slice(&bins);
                } else {
                    rec.extend_from_slice(&pack_heat_bins_16(bins));
                }
                state.heat_bins = bins;
            }

            if let Some(mask) = new_parts.filter(|_| want_parts) {
                rec.extend_from_slice(&mask.to_le_bytes());
                state.part_mask = mask;
            }

            state.last = updated_sample;
            self.last_sent_tick.insert(body_id, input.tick);
            body_records.extend_from_slice(&rec);
            body_count = body_count.checked_add(1).ok_or(Codec4Error::BufferTooSmall)?;
        }

        let mut burst_bytes = Vec::new();
        let burst_count =
            u16::try_from(input.bursts.len()).map_err(|_| Codec4Error::BufferTooSmall)?;
        for burst in input.bursts {
            encode_burst(burst, &mut burst_bytes);
        }

        let mut occ_bytes = Vec::new();
        let mut occ_count: u16 = 0;
        for &(structure_id, next_bb) in input.occupancy {
            let prev_bb = self
                .occupancy
                .get(&structure_id)
                .copied()
                .unwrap_or_else(Bitboard64::empty);
            if prev_bb != next_bb || input.force_resync {
                encode_occupancy_delta(structure_id, prev_bb, next_bb, &mut occ_bytes);
                self.occupancy.insert(structure_id, next_bb);
                occ_count = occ_count.checked_add(1).ok_or(Codec4Error::BufferTooSmall)?;
            }
        }

        let total_len = 10 + body_records.len() + burst_bytes.len() + occ_bytes.len();
        if total_len > V2_MAX_PLAINTEXT_LEN {
            return Err(Codec4Error::BufferTooSmall);
        }

        out.clear();
        out.reserve(total_len);
        out.extend_from_slice(&input.tick.to_le_bytes());
        out.extend_from_slice(&body_count.to_le_bytes());
        out.extend_from_slice(&burst_count.to_le_bytes());
        out.extend_from_slice(&occ_count.to_le_bytes());
        out.extend_from_slice(&body_records);
        out.extend_from_slice(&burst_bytes);
        out.extend_from_slice(&occ_bytes);
        Ok(total_len)
    }

    pub fn decode_tick(
        &mut self,
        dt_s: f32,
        bytes: &[u8],
    ) -> Result<Codec4DecodedFrame, Codec4Error> {
        let mut cur = Cursor::new(bytes);
        let tick = cur.read_u32()?;
        let body_count = usize::from(cur.read_u16()?);
        let burst_count = usize::from(cur.read_u16()?);
        let occ_count = usize::from(cur.read_u16()?);

        for state in self.predictors.values_mut() {
            state.advance_unobserved(dt_s);
        }

        let mut bodies = Vec::with_capacity(body_count);
        let mut heat_updates = Vec::new();
        let mut part_updates = Vec::new();

        for _ in 0..body_count {
            let body_id = cur.read_u16()?;
            let header = cur.read_u8()?;
            let grounded = (header & CODEC4_FLAG_GROUNDED) != 0;
            let state = self.predictors.entry(body_id).or_default();
            let pred = state.last;
            let mut sample = pred;
            sample.grounded = grounded;

            if (header & CODEC4_DIRTY_POSE) != 0 {
                if (header & CODEC4_FLAG_ESCAPE) != 0 {
                    let s = cur.take(10)?;
                    let mut arr = [0u8; 10];
                    arr.copy_from_slice(s);
                    let decoded = decode_escape_pose(&arr, grounded);
                    sample.x = decoded.x;
                    sample.y = decoded.y;
                    sample.z = decoded.z;
                    sample.vx = decoded.vx;
                    sample.vz = decoded.vz;
                } else {
                    let s = cur.take(6)?;
                    let mut arr = [0u8; 6];
                    arr.copy_from_slice(s);
                    let decoded = decode_grounded_delta_pose(&pred, &arr, grounded);
                    sample.x = decoded.x;
                    sample.y = decoded.y;
                    sample.z = decoded.z;
                    sample.vx = decoded.vx;
                    sample.vz = decoded.vz;
                }
            }

            if (header & CODEC4_DIRTY_AIM) != 0 {
                let s = cur.take(3)?;
                let (yaw, pitch) = decode_aim_3b([s[0], s[1], s[2]]);
                sample.yaw = yaw;
                sample.pitch = pitch;
            }

            if (header & CODEC4_DIRTY_HEAT) != 0 {
                let bins = if (header & CODEC4_FLAG_WIDE_HEAT) != 0 {
                    let s = cur.take(4)?;
                    [s[0], s[1], s[2], s[3]]
                } else {
                    let s = cur.take(2)?;
                    unpack_heat_bins_16([s[0], s[1]])
                };
                state.heat_bins = bins;
                heat_updates.push((body_id, bins));
            }

            if (header & CODEC4_DIRTY_PARTS) != 0 {
                let mask = cur.read_u32()?;
                state.part_mask = mask;
                part_updates.push((body_id, mask));
            }

            state.last = sample;
            bodies.push((body_id, sample));
        }

        let mut bursts = Vec::with_capacity(burst_count);
        for _ in 0..burst_count {
            let (burst, consumed) = decode_burst(&cur.bytes[cur.pos..])?;
            cur.pos += consumed;
            bursts.push(burst);
        }

        let mut occupancy_deltas = Vec::with_capacity(occ_count);
        for _ in 0..occ_count {
            if cur.remaining() < 3 {
                return Err(Codec4Error::Truncated);
            }
            let structure_id = u16::from_le_bytes([cur.bytes[cur.pos], cur.bytes[cur.pos + 1]]);
            let entry = self
                .occupancy
                .entry(structure_id)
                .or_insert_with(Bitboard64::empty);
            let (decoded_id, consumed) = decode_occupancy_delta(&cur.bytes[cur.pos..], entry)?;
            cur.pos += consumed;
            occupancy_deltas.push((decoded_id, *entry));
        }

        if cur.remaining() != 0 {
            return Err(Codec4Error::InvalidField);
        }

        Ok(Codec4DecodedFrame {
            tick,
            bodies,
            heat_updates,
            part_updates,
            bursts,
            occupancy_deltas,
        })
    }
}

pub fn pack_heat_bins_16(bins: [u8; 4]) -> [u8; 2] {
    [
        (bins[0] & 0x0f) | ((bins[1] & 0x0f) << 4),
        (bins[2] & 0x0f) | ((bins[3] & 0x0f) << 4),
    ]
}

pub fn unpack_heat_bins_16(bytes: [u8; 2]) -> [u8; 4] {
    [
        bytes[0] & 0x0f,
        (bytes[0] >> 4) & 0x0f,
        bytes[1] & 0x0f,
        (bytes[1] >> 4) & 0x0f,
    ]
}

pub fn pack_heat_bins_20(bins: [u8; 4]) -> [u8; 3] {
    let packed = u32::from(bins[0] & 0x1f)
        | (u32::from(bins[1] & 0x1f) << 5)
        | (u32::from(bins[2] & 0x1f) << 10)
        | (u32::from(bins[3] & 0x1f) << 15);
    let b = packed.to_le_bytes();
    [b[0], b[1], b[2]]
}

pub fn unpack_heat_bins_20(bytes: [u8; 3]) -> [u8; 4] {
    let packed = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
    [
        (packed & 0x1f) as u8,
        ((packed >> 5) & 0x1f) as u8,
        ((packed >> 10) & 0x1f) as u8,
        ((packed >> 15) & 0x1f) as u8,
    ]
}

pub fn encode_burst_8b(burst: &StraceBurst) -> [u8; 8] {
    let origin = u64::from(burst.origin & 0x03ff);
    let class = u64::from(burst.class & 0x0f);
    let count = u64::from(burst.count & 0x3f);
    let yaw_q = u64::from(quantize_yaw_12(burst.yaw));
    let pitch_q = u64::from(quantize_pitch_12(burst.pitch));
    let seed16 = u64::from((burst.seed & 0xffff) as u16);

    let word = origin
        | (class << 10)
        | (count << 14)
        | (yaw_q << 20)
        | (pitch_q << 32)
        | (seed16 << 44);
    word.to_le_bytes()
}

pub fn decode_burst_8b(bytes: &[u8; 8]) -> StraceBurst {
    let word = u64::from_le_bytes(*bytes);
    StraceBurst {
        origin: (word & 0x03ff) as u16,
        class: ((word >> 10) & 0x0f) as u8,
        count: ((word >> 14) & 0x3f) as u8,
        yaw: dequantize_yaw_12(((word >> 20) & 0x0fff) as u16),
        pitch: dequantize_pitch_12(((word >> 32) & 0x0fff) as u16),
        seed: ((word >> 44) & 0xffff) as u32,
    }
}

pub fn encode_burst(burst: &StraceBurst, out: &mut Vec<u8>) {
    let wide_seed = burst.seed > u32::from(u16::MAX);
    let wide_meta = burst.origin >= 1024 || burst.class >= 16 || burst.count >= 64;
    let mut word = u64::from_le_bytes(encode_burst_8b(burst));
    if wide_seed {
        word |= BURST_FLAG_WIDE_SEED;
    }
    if wide_meta {
        word |= BURST_FLAG_WIDE_META;
    }
    out.extend_from_slice(&word.to_le_bytes());
    if wide_seed {
        let seed_hi = ((burst.seed >> 16) & 0xffff) as u16;
        out.extend_from_slice(&seed_hi.to_le_bytes());
    }
    if wide_meta {
        out.extend_from_slice(&burst.origin.to_le_bytes());
        out.push(burst.class);
        out.push(burst.count);
    }
}

pub fn decode_burst(bytes: &[u8]) -> Result<(StraceBurst, usize), Codec4Error> {
    if bytes.len() < 8 {
        return Err(Codec4Error::Truncated);
    }
    let mut head = [0u8; 8];
    head.copy_from_slice(&bytes[0..8]);
    let word = u64::from_le_bytes(head);
    let mut burst = decode_burst_8b(&head);
    let mut pos = 8usize;

    if (word & BURST_FLAG_WIDE_SEED) != 0 {
        if bytes.len() < pos + 2 {
            return Err(Codec4Error::Truncated);
        }
        let seed_hi = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
        burst.seed |= u32::from(seed_hi) << 16;
        pos += 2;
    }
    if (word & BURST_FLAG_WIDE_META) != 0 {
        if bytes.len() < pos + 4 {
            return Err(Codec4Error::Truncated);
        }
        burst.origin = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
        burst.class = bytes[pos + 2];
        burst.count = bytes[pos + 3];
        pos += 4;
    }
    Ok((burst, pos))
}

pub fn encode_occupancy_delta(
    structure_id: u16,
    prev: Bitboard64<Planar8x8>,
    next: Bitboard64<Planar8x8>,
    out: &mut Vec<u8>,
) {
    let delta = prev.bits ^ next.bits;
    out.extend_from_slice(&structure_id.to_le_bytes());
    let flips = delta.count_ones();
    if flips <= 7 {
        out.push(flips as u8);
        let mut rem = delta;
        while rem != 0 {
            let bit = rem.trailing_zeros() as u8;
            out.push(bit);
            rem &= rem - 1;
        }
    } else {
        out.push(0x80);
        out.extend_from_slice(&delta.to_le_bytes());
    }
}

pub fn decode_occupancy_delta(
    bytes: &[u8],
    current: &mut Bitboard64<Planar8x8>,
) -> Result<(u16, usize), Codec4Error> {
    if bytes.len() < 3 {
        return Err(Codec4Error::Truncated);
    }
    let structure_id = u16::from_le_bytes([bytes[0], bytes[1]]);
    let mode = bytes[2];
    if mode == 0x80 {
        if bytes.len() < 11 {
            return Err(Codec4Error::Truncated);
        }
        let delta = u64::from_le_bytes([
            bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9], bytes[10],
        ]);
        current.bits ^= delta;
        Ok((structure_id, 11))
    } else if mode <= 7 {
        let count = usize::from(mode);
        if bytes.len() < 3 + count {
            return Err(Codec4Error::Truncated);
        }
        let mut delta = 0u64;
        for &bit in &bytes[3..3 + count] {
            if bit >= 64 {
                return Err(Codec4Error::InvalidField);
            }
            delta |= 1u64 << bit;
        }
        current.bits ^= delta;
        Ok((structure_id, 3 + count))
    } else {
        Err(Codec4Error::InvalidField)
    }
}

fn encode_grounded_delta_pose(pred: &BodyStateSample, target: &BodyStateSample) -> [u8; 6] {
    let dx_q = quantize_signed_clamped((target.x - pred.x) / POSE_DELTA_QUANTUM_M, 13);
    let dz_q = quantize_signed_clamped((target.z - pred.z) / POSE_DELTA_QUANTUM_M, 13);
    let vx_q = quantize_signed_clamped(target.vx / VEL_QUANTUM_MPS, 11);
    let vz_q = quantize_signed_clamped(target.vz / VEL_QUANTUM_MPS, 11);

    let packed = pack_signed(dx_q, 13)
        | (pack_signed(dz_q, 13) << 13)
        | (pack_signed(vx_q, 11) << 26)
        | (pack_signed(vz_q, 11) << 37);
    let raw = packed.to_le_bytes();
    [raw[0], raw[1], raw[2], raw[3], raw[4], raw[5]]
}

fn decode_grounded_delta_pose(
    pred: &BodyStateSample,
    bytes: &[u8; 6],
    grounded: bool,
) -> BodyStateSample {
    let packed = u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], 0, 0]);
    let dx_q = unpack_signed(packed, 13);
    let dz_q = unpack_signed(packed >> 13, 13);
    let vx_q = unpack_signed(packed >> 26, 11);
    let vz_q = unpack_signed(packed >> 37, 11);

    BodyStateSample {
        x: pred.x + (dx_q as f32) * POSE_DELTA_QUANTUM_M,
        y: pred.y,
        z: pred.z + (dz_q as f32) * POSE_DELTA_QUANTUM_M,
        vx: (vx_q as f32) * VEL_QUANTUM_MPS,
        vz: (vz_q as f32) * VEL_QUANTUM_MPS,
        yaw: pred.yaw,
        pitch: pred.pitch,
        grounded,
    }
}

fn encode_escape_pose(target: &BodyStateSample) -> [u8; 10] {
    let x_q = quantize_signed_clamped(target.x / POSE_ESCAPE_XZ_QUANTUM_M, 20);
    let z_q = quantize_signed_clamped(target.z / POSE_ESCAPE_XZ_QUANTUM_M, 20);
    let y_q = quantize_y_u16(target.y);
    let vx_q = quantize_signed_clamped(target.vx / VEL_QUANTUM_MPS, 12);
    let vz_q = quantize_signed_clamped(target.vz / VEL_QUANTUM_MPS, 12);

    let xz = (pack_signed(x_q, 20) | (pack_signed(z_q, 20) << 20)).to_le_bytes();
    let y_bytes = y_q.to_le_bytes();
    let vel = (pack_signed(vx_q, 12) | (pack_signed(vz_q, 12) << 12)).to_le_bytes();

    [
        xz[0], xz[1], xz[2], xz[3], xz[4], y_bytes[0], y_bytes[1], vel[0], vel[1], vel[2],
    ]
}

fn decode_escape_pose(bytes: &[u8; 10], grounded: bool) -> BodyStateSample {
    let xz = u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], 0, 0, 0]);
    let x_q = unpack_signed(xz, 20);
    let z_q = unpack_signed(xz >> 20, 20);
    let y_q = u16::from_le_bytes([bytes[5], bytes[6]]);
    let vel = u64::from_le_bytes([bytes[7], bytes[8], bytes[9], 0, 0, 0, 0, 0]);
    let vx_q = unpack_signed(vel, 12);
    let vz_q = unpack_signed(vel >> 12, 12);

    BodyStateSample {
        x: (x_q as f32) * POSE_ESCAPE_XZ_QUANTUM_M,
        y: dequantize_y_u16(y_q),
        z: (z_q as f32) * POSE_ESCAPE_XZ_QUANTUM_M,
        vx: (vx_q as f32) * VEL_QUANTUM_MPS,
        vz: (vz_q as f32) * VEL_QUANTUM_MPS,
        yaw: 0.0,
        pitch: 0.0,
        grounded,
    }
}

fn encode_aim_3b(yaw: f32, pitch: f32) -> [u8; 3] {
    let packed = u32::from(quantize_yaw_12(yaw)) | (u32::from(quantize_pitch_12(pitch)) << 12);
    let b = packed.to_le_bytes();
    [b[0], b[1], b[2]]
}

fn decode_aim_3b(bytes: [u8; 3]) -> (f32, f32) {
    let packed = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]);
    (
        dequantize_yaw_12((packed & 0x0fff) as u16),
        dequantize_pitch_12(((packed >> 12) & 0x0fff) as u16),
    )
}

#[inline]
fn wrap_angle_rad(angle: f32) -> f32 {
    let shifted = angle + PI;
    let turns = floor_f32(shifted / TAU);
    (shifted - turns * TAU) - PI
}

#[inline]
pub fn angle_error_rad(a: f32, b: f32) -> f32 {
    abs_f32(wrap_angle_rad(a - b))
}

#[inline]
fn quantize_yaw_12(yaw: f32) -> u16 {
    let norm = (wrap_angle_rad(yaw) + PI) / TAU;
    (round_f32(norm * 4096.0) as i32).rem_euclid(4096) as u16
}

#[inline]
fn dequantize_yaw_12(q: u16) -> f32 {
    (f32::from(q & 0x0fff) / 4096.0) * TAU - PI
}

#[inline]
fn quantize_pitch_12(pitch: f32) -> u16 {
    let norm = (clamp_f32(pitch, -FRAC_PI_2, FRAC_PI_2) + FRAC_PI_2) / PI;
    (round_f32(norm * 4095.0) as i32).clamp(0, 4095) as u16
}

#[inline]
fn dequantize_pitch_12(q: u16) -> f32 {
    (f32::from(q.min(4095)) / 4095.0) * PI - FRAC_PI_2
}

#[inline]
fn quantize_yaw_u8(yaw: f32) -> u8 {
    let norm = (wrap_angle_rad(yaw) + PI) / TAU;
    (round_f32(norm * 256.0) as i32).rem_euclid(256) as u8
}

#[inline]
fn dequantize_yaw_u8(q: u8) -> f32 {
    (f32::from(q) / 256.0) * TAU - PI
}

#[inline]
fn quantize_pitch_i8(pitch: f32) -> i8 {
    let norm = clamp_f32(pitch / FRAC_PI_2, -1.0, 1.0);
    (round_f32(norm * 127.0) as i32).clamp(-127, 127) as i8
}

#[inline]
fn dequantize_pitch_i8(q: i8) -> f32 {
    (f32::from(q) / 127.0) * FRAC_PI_2
}

#[inline]
fn quantize_y_u16(y: f32) -> u16 {
    let q = (round_f32(y / POSE_Y_QUANTUM_M) as i32).saturating_add(POSE_Y_BIAS);
    q.clamp(0, i32::from(u16::MAX)) as u16
}

#[inline]
fn dequantize_y_u16(q: u16) -> f32 {
    ((i32::from(q) - POSE_Y_BIAS) as f32) * POSE_Y_QUANTUM_M
}

#[inline]
fn quantize_signed_clamped(scaled: f32, bits: u32) -> i32 {
    let min_val = -(1i32 << (bits - 1));
    let max_val = (1i32 << (bits - 1)) - 1;
    let rounded = round_f32(scaled) as i64;
    rounded.clamp(i64::from(min_val), i64::from(max_val)) as i32
}

#[inline]
fn pack_signed(val: i32, bits: u32) -> u64 {
    let mask = (1u64 << bits) - 1;
    (val as u64) & mask
}

#[inline]
fn unpack_signed(raw: u64, bits: u32) -> i32 {
    let mask = (1u64 << bits) - 1;
    let v = raw & mask;
    let sign = 1u64 << (bits - 1);
    if (v & sign) != 0 {
        (v | !mask) as i64 as i32
    } else {
        v as i32
    }
}
