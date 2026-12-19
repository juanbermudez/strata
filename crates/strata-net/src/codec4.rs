use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, PI, TAU};
use strata_core::math::{
    abs_f32, atan2_f32, clamp_f32, cos_f32, floor_f32, round_f32, sin_f32, sqrt_f32,
};
use strata_core::{Bitboard64, Planar8x8};

use crate::wire_v2::{DownlinkRepairHeader, V2_MAX_PLAINTEXT_LEN};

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
pub const CODEC4_LAYER_SHIFT: u8 = 6;
pub const CODEC4_LAYER_MASK: u8 = 0xC0;

pub const CODEC4_AIM_EPSILON_RAD: f32 = 0.002;
pub const CODEC4_JERK_ESCAPE_MPS3: f32 = 40.0;
pub const CODEC4_OCCUPANCY_ABS_LEN: usize = 10;
pub const SIMULCAST_HEADER_LEN: usize = 6;
pub const SIMULCAST_RECORD_LEN: usize = 15;
pub const SIMULCAST_L0_RECORD_LEN: usize = 19;

pub const MAX_EXTRAPOLATION_ACCEL_TICKS: u32 = 6;
pub const MAX_EXTRAPOLATION_TICKS: u32 = 30;
pub const MAX_EXTRAPOLATION_SPEED_MPS: f32 = 25.0;
pub const MAX_EXTRAPOLATION_DISPLACEMENT_M: f32 = 15.0;

const POSE_DELTA_QUANTUM_M: f32 = 0.005;
const POSE_ESCAPE_XZ_QUANTUM_M: f32 = 0.002;
const POSE_ESCAPE_XZ_BIAS: i32 = 524_288;
const POSE_Y_QUANTUM_M: f32 = 0.005;
const POSE_Y_BIAS: i32 = 16_384;
const VEL_QUANTUM_MPS: f32 = 0.02;
const ESCAPE_VEL_QUANTUM_MPS: f32 = 0.16;
const MAX_PREDICTOR_ACCEL_MPS2: f32 = 40.0;
const MAX_PENDING_TICKS: usize = 128;
const EVAL_CACHE_CAP: usize = 1024;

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

pub fn pack_part_damage(states: [u8; 13], seq: u8) -> u32 {
    let mut word = 0u32;
    for (idx, &state) in states.iter().enumerate() {
        word |= u32::from(state & 0x03) << (idx * 2);
    }
    word | (u32::from(seq & 0x3f) << 26)
}

pub fn unpack_part_damage(word: u32) -> ([u8; 13], u8) {
    let mut states = [0u8; 13];
    for (idx, slot) in states.iter_mut().enumerate() {
        *slot = ((word >> (idx * 2)) & 0x03) as u8;
    }
    let seq = ((word >> 26) & 0x3f) as u8;
    (states, seq)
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

#[inline]
fn clamp_extrapolation_speed(vx: f32, vz: f32) -> (f32, f32) {
    let speed_sq = vx * vx + vz * vz;
    let max_sq = MAX_EXTRAPOLATION_SPEED_MPS * MAX_EXTRAPOLATION_SPEED_MPS;
    if speed_sq > max_sq {
        let scale = MAX_EXTRAPOLATION_SPEED_MPS / sqrt_f32(speed_sq);
        (vx * scale, vz * scale)
    } else {
        (vx, vz)
    }
}

#[inline]
fn clamp_extrapolation_displacement(anchor_x: f32, anchor_z: f32, sample: &mut BodyStateSample) {
    let dx = sample.x - anchor_x;
    let dz = sample.z - anchor_z;
    let disp_sq = dx * dx + dz * dz;
    let max_sq = MAX_EXTRAPOLATION_DISPLACEMENT_M * MAX_EXTRAPOLATION_DISPLACEMENT_M;
    if disp_sq > max_sq {
        let dist = sqrt_f32(disp_sq);
        let mut scale = MAX_EXTRAPOLATION_DISPLACEMENT_M / dist;
        let mut clamped_x = anchor_x + dx * scale;
        let mut clamped_z = anchor_z + dz * scale;
        while {
            let ndx = clamped_x - anchor_x;
            let ndz = clamped_z - anchor_z;
            ndx * ndx + ndz * ndz > max_sq
        } {
            scale *= 0.999_9;
            clamped_x = anchor_x + dx * scale;
            clamped_z = anchor_z + dz * scale;
        }
        sample.x = clamped_x;
        sample.z = clamped_z;
        sample.vx = 0.0;
        sample.vz = 0.0;
    }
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

    pub fn step_n_ticks(&self, steps: u32, dt_s: f32) -> BodyStateSample {
        let mut sample = self.last;
        if steps == 0 {
            return sample;
        }
        let anchor_x = sample.x;
        let anchor_z = sample.z;
        let active_steps = steps.min(MAX_EXTRAPOLATION_TICKS);
        for _ in 0..active_steps {
            let (vx, vz) = clamp_extrapolation_speed(sample.vx, sample.vz);
            sample.x += vx * dt_s;
            sample.z += vz * dt_s;
            sample.vx = vx;
            sample.vz = vz;
            clamp_extrapolation_displacement(anchor_x, anchor_z, &mut sample);
        }
        if steps > MAX_EXTRAPOLATION_TICKS {
            sample.vx = 0.0;
            sample.vz = 0.0;
        }
        sample
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PredictorKinematics {
    sample: BodyStateSample,
    ax: f32,
    az: f32,
    omega: f32,
    a_tan: f32,
    anchor_x: f32,
    anchor_z: f32,
    anchor_vx: f32,
    anchor_vz: f32,
    last_pose_tick: u32,
    elapsed_steps: u32,
}

impl PredictorKinematics {
    fn step_n_ticks(&self, steps: u32, dt_s: f32) -> Self {
        let mut out = *self;
        if steps == 0 {
            return out;
        }
        let has_turn = abs_f32(out.omega) > 1e-4;
        let (c, s) = if has_turn {
            let dtheta = out.omega * dt_s;
            (cos_f32(dtheta), sin_f32(dtheta))
        } else {
            (1.0, 0.0)
        };
        let half_dt2 = 0.5 * dt_s * dt_s;
        for iter in 0..steps {
            let step_idx = out.elapsed_steps;
            if step_idx >= MAX_EXTRAPOLATION_TICKS {
                out.sample.vx = 0.0;
                out.sample.vz = 0.0;
                out.elapsed_steps = out.elapsed_steps.saturating_add(steps - iter);
                break;
            }
            let use_accel = step_idx < MAX_EXTRAPOLATION_ACCEL_TICKS;
            let (vx0, vz0) = clamp_extrapolation_speed(out.sample.vx, out.sample.vz);
            if has_turn {
                let speed = sqrt_f32(vx0 * vx0 + vz0 * vz0);
                let rx = vx0 * c - vz0 * s;
                let rz = vx0 * s + vz0 * c;
                let scale = if use_accel && speed > 1e-4 {
                    (speed + out.a_tan * dt_s).max(0.0) / speed
                } else {
                    1.0
                };
                let (vx1, vz1) = clamp_extrapolation_speed(rx * scale, rz * scale);
                out.sample.x += 0.5 * (vx0 + vx1) * dt_s;
                out.sample.z += 0.5 * (vz0 + vz1) * dt_s;
                out.sample.vx = vx1;
                out.sample.vz = vz1;
            } else if use_accel {
                let raw_vx1 = vx0 + out.ax * dt_s;
                let raw_vz1 = vz0 + out.az * dt_s;
                let (vx1, vz1) = clamp_extrapolation_speed(raw_vx1, raw_vz1);
                if vx1.to_bits() == raw_vx1.to_bits() && vz1.to_bits() == raw_vz1.to_bits() {
                    out.sample.x += vx0 * dt_s + out.ax * half_dt2;
                    out.sample.z += vz0 * dt_s + out.az * half_dt2;
                } else {
                    out.sample.x += 0.5 * (vx0 + vx1) * dt_s;
                    out.sample.z += 0.5 * (vz0 + vz1) * dt_s;
                }
                out.sample.vx = vx1;
                out.sample.vz = vz1;
            } else {
                out.sample.x += vx0 * dt_s;
                out.sample.z += vz0 * dt_s;
                out.sample.vx = vx0;
                out.sample.vz = vz0;
            }
            clamp_extrapolation_displacement(out.anchor_x, out.anchor_z, &mut out.sample);
            out.elapsed_steps = step_idx.saturating_add(1);
        }
        out
    }

    fn apply_grounded_delta(
        &self,
        tick: u32,
        dt_s: f32,
        bytes: &[u8; 6],
        grounded: bool,
    ) -> Self {
        let decoded = decode_grounded_delta_pose(&self.sample, bytes, grounded);
        let elapsed_ticks = tick.saturating_sub(self.last_pose_tick);
        let (ax, az, omega, a_tan) = if elapsed_ticks > 0 && dt_s > 0.0 {
            let dt_elapsed = (elapsed_ticks as f32) * dt_s;
            let sp_prev = sqrt_f32(self.anchor_vx * self.anchor_vx + self.anchor_vz * self.anchor_vz);
            let sp_now = sqrt_f32(decoded.vx * decoded.vx + decoded.vz * decoded.vz);
            let dtheta = if sp_prev > 0.25 && sp_now > 0.25 {
                wrap_angle_rad(
                    atan2_f32(decoded.vz, decoded.vx)
                        - atan2_f32(self.anchor_vz, self.anchor_vx),
                )
            } else {
                0.0
            };
            let cand_omega = clamp_f32(dtheta / dt_elapsed, -4.0, 4.0);
            if sp_prev > 0.25
                && sp_now > 0.25
                && abs_f32(dtheta) <= 1.5
                && abs_f32(cand_omega) > 0.02
            {
                let cand_a_tan = clamp_f32(
                    (sp_now - sp_prev) / dt_elapsed,
                    -MAX_PREDICTOR_ACCEL_MPS2,
                    MAX_PREDICTOR_ACCEL_MPS2,
                );
                (0.0, 0.0, cand_omega, cand_a_tan)
            } else {
                (
                    clamp_f32(
                        (decoded.vx - self.anchor_vx) / dt_elapsed,
                        -MAX_PREDICTOR_ACCEL_MPS2,
                        MAX_PREDICTOR_ACCEL_MPS2,
                    ),
                    clamp_f32(
                        (decoded.vz - self.anchor_vz) / dt_elapsed,
                        -MAX_PREDICTOR_ACCEL_MPS2,
                        MAX_PREDICTOR_ACCEL_MPS2,
                    ),
                    0.0,
                    0.0,
                )
            }
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        Self {
            sample: decoded,
            ax,
            az,
            omega,
            a_tan,
            anchor_x: decoded.x,
            anchor_z: decoded.z,
            anchor_vx: decoded.vx,
            anchor_vz: decoded.vz,
            last_pose_tick: tick,
            elapsed_steps: 0,
        }
    }

    fn from_escape(tick: u32, decoded: BodyStateSample, prior_aim: Option<(f32, f32)>) -> Self {
        let mut sample = decoded;
        if let Some((yaw, pitch)) = prior_aim {
            sample.yaw = yaw;
            sample.pitch = pitch;
        }
        Self {
            sample,
            ax: 0.0,
            az: 0.0,
            omega: 0.0,
            a_tan: 0.0,
            anchor_x: sample.x,
            anchor_z: sample.z,
            anchor_vx: sample.vx,
            anchor_vz: sample.vz,
            last_pose_tick: tick,
            elapsed_steps: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct TrueMotionSample {
    tick: u32,
    vx: f32,
    vz: f32,
    ax: f32,
    az: f32,
    has_accel: bool,
}

#[derive(Clone, Debug, Default)]
struct PendingBodyUpdate {
    pose: Option<(PredictorKinematics, bool)>,
    aim: Option<(f32, f32)>,
    heat: Option<[u8; 4]>,
    parts: Option<u32>,
}

#[derive(Clone, Debug, Default)]
struct PendingTickSnapshot {
    bodies: BTreeMap<u16, PendingBodyUpdate>,
    occupancy: Vec<(u16, Bitboard64<Planar8x8>)>,
}

#[derive(Clone, Copy, Debug, Default)]
struct EvalCacheSlot {
    pose_valid: bool,
    has_pose: bool,
    eval_tick: u32,
    dt_bits: u32,
    kin: PredictorKinematics,
    aim_valid: bool,
    has_aim: bool,
    aim: (f32, f32),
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

    pub const fn record_len(self) -> usize {
        match self {
            Self::L0 => SIMULCAST_L0_RECORD_LEN,
            Self::L1 | Self::L2 => SIMULCAST_RECORD_LEN,
        }
    }

    pub fn for_distance(distance_m: f32) -> Self {
        if distance_m <= 60.0 {
            Self::L2
        } else if distance_m <= 240.0 {
            Self::L1
        } else {
            Self::L0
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimulcastLayerRecord {
    pub layer: SimulcastLayerKind,
    pub body_id: u16,
    pub x_q: i32,
    pub z_q: i32,
    pub y_q: u16,
    pub yaw_q: u8,
    pub pitch_q: i8,
    pub part_damage: u32,
    pub relevance_mask: u32,
}

impl SimulcastLayerRecord {
    pub fn from_body(
        layer: SimulcastLayerKind,
        body_id: u16,
        body: &BodyStateSample,
        part_damage: u32,
        relevance_mask: u32,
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
            part_damage,
            relevance_mask: if layer == SimulcastLayerKind::L0 {
                relevance_mask
            } else {
                0
            },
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

    pub fn encode_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.body_id.to_le_bytes());
        let xz = pack_signed(self.x_q, 20) | (pack_signed(self.z_q, 20) << 20);
        let xz_bytes = xz.to_le_bytes();
        out.extend_from_slice(&xz_bytes[0..5]);
        out.extend_from_slice(&self.y_q.to_le_bytes());
        out.push(self.yaw_q);
        out.push(self.pitch_q as u8);
        out.extend_from_slice(&self.part_damage.to_le_bytes());
        if self.layer == SimulcastLayerKind::L0 {
            out.extend_from_slice(&self.relevance_mask.to_le_bytes());
        }
    }

    pub fn decode_from(layer: SimulcastLayerKind, bytes: &[u8]) -> Result<Self, Codec4Error> {
        let rec_len = layer.record_len();
        if bytes.len() < rec_len {
            return Err(Codec4Error::Truncated);
        }
        let body_id = u16::from_le_bytes([bytes[0], bytes[1]]);
        let xz = u64::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], 0, 0, 0]);
        let x_q = unpack_signed(xz, 20);
        let z_q = unpack_signed(xz >> 20, 20);
        let y_q = u16::from_le_bytes([bytes[7], bytes[8]]);
        let yaw_q = bytes[9];
        let pitch_q = bytes[10] as i8;
        let part_damage = u32::from_le_bytes([bytes[11], bytes[12], bytes[13], bytes[14]]);
        let relevance_mask = if layer == SimulcastLayerKind::L0 {
            u32::from_le_bytes([bytes[15], bytes[16], bytes[17], bytes[18]])
        } else {
            0
        };
        Ok(Self {
            layer,
            body_id,
            x_q,
            z_q,
            y_q,
            yaw_q,
            pitch_q,
            part_damage,
            relevance_mask,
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
    let rec_len = layer.record_len();
    let total_len = SIMULCAST_HEADER_LEN + records.len() * rec_len;
    if total_len > V2_MAX_PLAINTEXT_LEN {
        return Err(Codec4Error::BufferTooSmall);
    }
    out.clear();
    out.reserve(total_len);
    out.push(layer as u8);
    out.push(records.len() as u8);
    out.extend_from_slice(&tick.to_le_bytes());

    for rec in records {
        if rec.layer != layer {
            return Err(Codec4Error::InvalidField);
        }
        rec.encode_into(out);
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
    let rec_len = layer.record_len();
    let expected = SIMULCAST_HEADER_LEN + count * rec_len;
    if bytes.len() < expected {
        return Err(Codec4Error::Truncated);
    }
    if bytes.len() != expected {
        return Err(Codec4Error::InvalidField);
    }
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let start = SIMULCAST_HEADER_LEN + i * rec_len;
        records.push(SimulcastLayerRecord::decode_from(
            layer,
            &bytes[start..start + rec_len],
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
        let total = 4 + self.bodies.len() * 16 + self.occupancy.len() * CODEC4_OCCUPANCY_ABS_LEN;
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
            encode_occupancy_abs(structure_id, bb, out);
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Codec4Error> {
        let mut cur = Cursor::new(bytes);
        let body_count = usize::from(cur.read_u16()?);
        let occ_count = usize::from(cur.read_u16()?);
        let expected = 4 + body_count * 16 + occ_count * CODEC4_OCCUPANCY_ABS_LEN;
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
            let (structure_id, bb, consumed) = decode_occupancy_abs(&cur.bytes[cur.pos..])?;
            cur.pos += consumed;
            occupancy.push((structure_id, bb));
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
    pub occupancy: Vec<(u16, Bitboard64<Planar8x8>)>,
}

#[derive(Clone, Debug, Default)]
pub struct Codec4Session {
    pub predictors: BTreeMap<u16, BodyPredictorState>,
    pub occupancy: BTreeMap<u16, Bitboard64<Planar8x8>>,
    pub last_sent_tick: BTreeMap<u16, u32>,
    pub heartbeat_ticks: u32,
    acked_kinematics: BTreeMap<u16, PredictorKinematics>,
    acked_escape_tick: BTreeMap<u16, u32>,
    acked_aim: BTreeMap<u16, (u32, (f32, f32))>,
    acked_heat: BTreeMap<u16, (u32, [u8; 4])>,
    acked_parts: BTreeMap<u16, (u32, u32)>,
    acked_occupancy: BTreeMap<u16, (u32, Bitboard64<Planar8x8>)>,
    latest_heat: BTreeMap<u16, [u8; 4]>,
    latest_parts: BTreeMap<u16, u32>,
    true_motion: BTreeMap<u16, TrueMotionSample>,
    pending_sent: BTreeMap<u32, PendingTickSnapshot>,
    eval_cache: Vec<EvalCacheSlot>,
    highest_ack_tick: u32,
    has_ack: bool,
    rx_kinematics: BTreeMap<u16, PredictorKinematics>,
    rx_anchor_kinematics: BTreeMap<u16, PredictorKinematics>,
    rx_step_cache: BTreeMap<u16, (u32, u32, PredictorKinematics)>,
    rx_pose_tick: BTreeMap<u16, u32>,
    rx_aim_tick: BTreeMap<u16, u32>,
    rx_aim: BTreeMap<u16, (f32, f32)>,
    rx_heat_tick: BTreeMap<u16, u32>,
    rx_parts_tick: BTreeMap<u16, u32>,
    rx_occ_tick: BTreeMap<u16, u32>,
    last_decoded_tick: Option<u32>,
    pub grounded_delta_count: u64,
    pub escape_pose_count: u64,
    pub last_encoded_body_bytes: usize,
}

enum ParsedPose {
    None,
    Escape([u8; 10]),
    Delta([u8; 6]),
}

struct ParsedBodyRecord {
    body_id: u16,
    grounded: bool,
    pose: ParsedPose,
    aim: Option<(f32, f32)>,
    heat: Option<[u8; 4]>,
    parts: Option<u32>,
}

impl Codec4Session {
    fn step_rx_anchor_cached(
        rx_step_cache: &mut BTreeMap<u16, (u32, u32, PredictorKinematics)>,
        body_id: u16,
        anchor: &PredictorKinematics,
        target_tick: u32,
        dt_s: f32,
    ) -> PredictorKinematics {
        if target_tick <= anchor.last_pose_tick {
            return anchor.step_n_ticks(0, dt_s);
        }
        let dt_bits = dt_s.to_bits();
        if let Some(&(cached_tick, cached_dt, cached_kin)) = rx_step_cache.get(&body_id) {
            if cached_dt == dt_bits
                && cached_kin.last_pose_tick == anchor.last_pose_tick
                && target_tick >= cached_tick
            {
                let delta = target_tick - cached_tick;
                if delta == 0 {
                    return cached_kin;
                }
                let next = cached_kin.step_n_ticks(delta, dt_s);
                rx_step_cache.insert(body_id, (target_tick, dt_bits, next));
                return next;
            }
        }
        let fresh = anchor.step_n_ticks(target_tick - anchor.last_pose_tick, dt_s);
        rx_step_cache.insert(body_id, (target_tick, dt_bits, fresh));
        fresh
    }

    fn invalidate_eval_for_snapshot(eval_cache: &mut [EvalCacheSlot], snap: &PendingTickSnapshot) {
        if eval_cache.is_empty() {
            return;
        }
        for (&body_id, upd) in &snap.bodies {
            if let Some(slot) = eval_cache.get_mut(usize::from(body_id)) {
                if upd.pose.is_some() {
                    slot.pose_valid = false;
                }
                if upd.aim.is_some() {
                    slot.aim_valid = false;
                }
            }
        }
    }

    pub fn new(heartbeat_ticks: u32) -> Self {
        Self {
            heartbeat_ticks,
            ..Self::default()
        }
    }

    pub fn on_ack(&mut self, ack_tick: u32, ack_mask: u32) {
        let ack_hdr = DownlinkRepairHeader {
            ack_tick,
            ack_mask,
            parts_mask: u64::MAX,
        };
        if !self.has_ack || ack_tick > self.highest_ack_tick {
            self.highest_ack_tick = ack_tick;
            self.has_ack = true;
        }

        let mut confirmed_ticks = Vec::new();
        let mut dropped_ticks = Vec::new();
        for &sent_tick in self.pending_sent.keys() {
            if ack_hdr.acks_tick(sent_tick) {
                confirmed_ticks.push(sent_tick);
            } else if sent_tick.saturating_add(32) < self.highest_ack_tick {
                dropped_ticks.push(sent_tick);
            }
        }

        for sent_tick in confirmed_ticks {
            if let Some(snap) = self.pending_sent.remove(&sent_tick) {
                Self::invalidate_eval_for_snapshot(&mut self.eval_cache, &snap);
                for (body_id, upd) in snap.bodies {
                    if let Some((kin, was_escape)) = upd.pose {
                        let advance = self
                            .acked_kinematics
                            .get(&body_id)
                            .is_none_or(|cur| cur.last_pose_tick < kin.last_pose_tick);
                        if advance {
                            self.acked_kinematics.insert(body_id, kin);
                        }
                        if was_escape
                            && self
                                .acked_escape_tick
                                .get(&body_id)
                                .is_none_or(|&prev| sent_tick > prev)
                        {
                            self.acked_escape_tick.insert(body_id, sent_tick);
                        }
                    }
                    if let Some(aim) = upd.aim {
                        if self
                            .acked_aim
                            .get(&body_id)
                            .is_none_or(|&(cur_t, _)| sent_tick > cur_t)
                        {
                            self.acked_aim.insert(body_id, (sent_tick, aim));
                        }
                    }
                    if let Some(heat) = upd.heat {
                        if self
                            .acked_heat
                            .get(&body_id)
                            .is_none_or(|&(cur_t, _)| sent_tick > cur_t)
                        {
                            self.acked_heat.insert(body_id, (sent_tick, heat));
                        }
                    }
                    if let Some(parts) = upd.parts {
                        if self
                            .acked_parts
                            .get(&body_id)
                            .is_none_or(|&(cur_t, _)| sent_tick > cur_t)
                        {
                            self.acked_parts.insert(body_id, (sent_tick, parts));
                        }
                    }
                }
                for (structure_id, bb) in snap.occupancy {
                    if self
                        .acked_occupancy
                        .get(&structure_id)
                        .is_none_or(|&(cur_t, _)| sent_tick > cur_t)
                    {
                        self.acked_occupancy.insert(structure_id, (sent_tick, bb));
                    }
                }
            }
        }

        for dropped in dropped_ticks {
            if let Some(snap) = self.pending_sent.remove(&dropped) {
                Self::invalidate_eval_for_snapshot(&mut self.eval_cache, &snap);
            }
        }
    }

    fn update_true_motion_jerk(
        &mut self,
        body_id: u16,
        tick: u32,
        dt_s: f32,
        target: &BodyStateSample,
    ) -> bool {
        let Some(prev) = self.true_motion.get(&body_id).copied() else {
            self.true_motion.insert(
                body_id,
                TrueMotionSample {
                    tick,
                    vx: target.vx,
                    vz: target.vz,
                    ax: 0.0,
                    az: 0.0,
                    has_accel: false,
                },
            );
            return false;
        };
        let elapsed_ticks = tick.saturating_sub(prev.tick);
        if elapsed_ticks == 0 || dt_s <= 0.0 {
            return false;
        }
        let dt_elapsed = (elapsed_ticks as f32) * dt_s;
        let ax_now = (target.vx - prev.vx) / dt_elapsed;
        let az_now = (target.vz - prev.vz) / dt_elapsed;
        let dv = sqrt_f32(
            (target.vx - prev.vx) * (target.vx - prev.vx)
                + (target.vz - prev.vz) * (target.vz - prev.vz),
        );
        let jerk_exceeds = if prev.has_accel {
            let jx = (ax_now - prev.ax) / dt_elapsed;
            let jz = (az_now - prev.az) / dt_elapsed;
            sqrt_f32(jx * jx + jz * jz) > CODEC4_JERK_ESCAPE_MPS3
        } else {
            (dv / (dt_elapsed * dt_elapsed)) > CODEC4_JERK_ESCAPE_MPS3
        };
        let high_jerk = dv >= 0.5 && jerk_exceeds;
        self.true_motion.insert(
            body_id,
            TrueMotionSample {
                tick,
                vx: target.vx,
                vz: target.vz,
                ax: ax_now,
                az: az_now,
                has_accel: true,
            },
        );
        high_jerk
    }

    pub fn encode_tick(
        &mut self,
        input: &Codec4TickInput<'_>,
        out: &mut Vec<u8>,
    ) -> Result<usize, Codec4Error> {
        for &(id, bins) in input.heat_updates {
            let clamped = [
                bins[0].min(15),
                bins[1].min(15),
                bins[2].min(15),
                bins[3].min(15),
            ];
            self.latest_heat.insert(id, clamped);
        }
        for &(id, mask) in input.part_updates {
            self.latest_parts.insert(id, mask);
        }
        for &(structure_id, next_bb) in input.occupancy {
            self.occupancy.insert(structure_id, next_bb);
        }

        let mut body_records = Vec::new();
        let mut body_count: u16 = 0;
        let mut pending_snap = PendingTickSnapshot::default();

        for &(body_id, target) in input.bodies {
            let high_jerk =
                self.update_true_motion_jerk(body_id, input.tick, input.dt_s, &target);

            let acked_anchor = self.acked_kinematics.get(&body_id).copied();
            let has_acked_anchor = acked_anchor.is_some();
            let acked_pose_tick = acked_anchor.map(|k| k.last_pose_tick);

            let pred_acked = acked_anchor.map(|anchor| {
                let steps = input.tick.saturating_sub(anchor.last_pose_tick);
                anchor.step_n_ticks(steps, input.dt_s)
            });

            let dist = target.distance_to_point(input.observer_pos);
            let eps = epsilon_m(dist);
            let layer = SimulcastLayerKind::for_distance(dist);

            let err_acked = pred_acked
                .map(|p| target.position_error_m(&p.sample))
                .unwrap_or(f32::INFINITY);
            let mut worst_pos_err = err_acked;
            let mut in_flight_pose = false;
            let mut grounded_changed =
                pred_acked.is_none_or(|p| target.grounded != p.sample.grounded);

            for (&sent_tick, snap) in self.pending_sent.iter().rev() {
                if acked_pose_tick.is_some_and(|t| sent_tick <= t) {
                    break;
                }
                if let Some((kin, _)) = snap.bodies.get(&body_id).and_then(|u| u.pose) {
                    in_flight_pose = true;
                    let steps = input.tick.saturating_sub(kin.last_pose_tick);
                    let pred = kin.step_n_ticks(steps, input.dt_s);
                    let err = target.position_error_m(&pred.sample);
                    if err > worst_pos_err {
                        worst_pos_err = err;
                    }
                    if target.grounded != pred.sample.grounded {
                        grounded_changed = true;
                    }
                }
            }

            let heartbeat_due = self.heartbeat_ticks > 0
                && self
                    .acked_escape_tick
                    .get(&body_id)
                    .is_none_or(|&t| input.tick.saturating_sub(t) >= self.heartbeat_ticks);

            let want_pose = !has_acked_anchor
                || input.force_resync
                || heartbeat_due
                || high_jerk
                || grounded_changed
                || worst_pos_err > eps;

            let acked_aim_entry = self.acked_aim.get(&body_id).copied();
            let acked_aim_tick = acked_aim_entry.map(|(t, _)| t);
            let acked_aim = acked_aim_entry.map(|(_, v)| v);
            let mut want_aim = match acked_aim {
                None => true,
                Some((ay, ap)) => {
                    input.force_resync
                        || angle_error_rad(target.yaw, ay) > CODEC4_AIM_EPSILON_RAD
                        || angle_error_rad(target.pitch, ap) > CODEC4_AIM_EPSILON_RAD
                }
            };
            if !want_aim {
                for (&sent_tick, snap) in self.pending_sent.iter().rev() {
                    if acked_aim_tick.is_some_and(|t| sent_tick <= t) {
                        break;
                    }
                    if let Some((iy, ip)) = snap.bodies.get(&body_id).and_then(|u| u.aim) {
                        if angle_error_rad(target.yaw, iy) > CODEC4_AIM_EPSILON_RAD
                            || angle_error_rad(target.pitch, ip) > CODEC4_AIM_EPSILON_RAD
                        {
                            want_aim = true;
                            break;
                        }
                    }
                }
            }

            let desired_heat = self.latest_heat.get(&body_id).copied();
            let acked_heat_entry = self.acked_heat.get(&body_id).copied();
            let acked_heat_tick = acked_heat_entry.map(|(t, _)| t);
            let want_heat = desired_heat.is_some_and(|bins| {
                input.force_resync
                    || acked_heat_entry.map(|(_, v)| v) != Some(bins)
                    || self.pending_sent.iter().any(|(&sent_tick, snap)| {
                        acked_heat_tick.is_none_or(|t| sent_tick > t)
                            && snap
                                .bodies
                                .get(&body_id)
                                .and_then(|u| u.heat)
                                .is_some_and(|v| v != bins)
                    })
            });

            let desired_parts = self.latest_parts.get(&body_id).copied();
            let acked_parts_entry = self.acked_parts.get(&body_id).copied();
            let acked_parts_tick = acked_parts_entry.map(|(t, _)| t);
            let want_parts = desired_parts.is_some_and(|mask| {
                input.force_resync
                    || acked_parts_entry.map(|(_, v)| v) != Some(mask)
                    || self.pending_sent.iter().any(|(&sent_tick, snap)| {
                        acked_parts_tick.is_none_or(|t| sent_tick > t)
                            && snap
                                .bodies
                                .get(&body_id)
                                .and_then(|u| u.parts)
                                .is_some_and(|v| v != mask)
                    })
            });

            if !(want_pose || want_aim || want_heat || want_parts) {
                if let Some(p) = pred_acked {
                    let state = self.predictors.entry(body_id).or_default();
                    state.last = p.sample;
                    if let Some((ay, ap)) = acked_aim {
                        state.last.yaw = ay;
                        state.last.pitch = ap;
                    }
                }
                continue;
            }

            let mut header = ((layer as u8) & 0x03) << CODEC4_LAYER_SHIFT;
            if target.grounded {
                header |= CODEC4_FLAG_GROUNDED;
            }

            let mut use_escape = false;
            let mut grounded_bytes = [0u8; 6];
            let mut grounded_kin = PredictorKinematics::default();

            if want_pose {
                header |= CODEC4_DIRTY_POSE;
                let can_try_delta = has_acked_anchor
                    && !in_flight_pose
                    && !input.force_resync
                    && !heartbeat_due
                    && !high_jerk
                    && target.grounded
                    && pred_acked.is_some_and(|p| p.sample.grounded);

                let mut delta_ok = false;
                if can_try_delta {
                    if let Some(pred_k) = pred_acked {
                        let dx = target.x - pred_k.sample.x;
                        let dz = target.z - pred_k.sample.z;
                        if abs_f32(dx) <= 20.47
                            && abs_f32(dz) <= 20.47
                            && abs_f32(target.vx) <= 20.46
                            && abs_f32(target.vz) <= 20.46
                        {
                            let bytes = encode_grounded_delta_pose(&pred_k.sample, &target);
                            let cand_kin =
                                pred_k.apply_grounded_delta(input.tick, input.dt_s, &bytes, true);
                            if target.position_error_m(&cand_kin.sample) <= eps {
                                grounded_bytes = bytes;
                                grounded_kin = cand_kin;
                                delta_ok = true;
                            }
                        }
                    }
                }
                if !delta_ok {
                    use_escape = true;
                    header |= CODEC4_FLAG_ESCAPE;
                }
            }
            if want_aim {
                header |= CODEC4_DIRTY_AIM;
            }
            if want_heat {
                header |= CODEC4_DIRTY_HEAT;
            }
            if want_parts {
                header |= CODEC4_DIRTY_PARTS;
            }

            body_records.reserve(24);
            body_records.extend_from_slice(&body_id.to_le_bytes());
            body_records.push(header);

            let mut body_pending = PendingBodyUpdate::default();
            let mut updated_sample = pred_acked.map(|p| p.sample).unwrap_or(target);
            if let Some((ay, ap)) = acked_aim {
                updated_sample.yaw = ay;
                updated_sample.pitch = ap;
            }
            updated_sample.grounded = target.grounded;

            if want_pose {
                if use_escape {
                    let bytes = encode_escape_pose(&target);
                    body_records.extend_from_slice(&bytes);
                    let decoded = decode_escape_pose(&bytes, target.grounded);
                    let prior_aim = if want_aim { None } else { acked_aim };
                    let kin = PredictorKinematics::from_escape(input.tick, decoded, prior_aim);
                    updated_sample = kin.sample;
                    body_pending.pose = Some((kin, true));
                    self.escape_pose_count += 1;
                } else {
                    body_records.extend_from_slice(&grounded_bytes);
                    updated_sample = grounded_kin.sample;
                    if let Some((ay, ap)) = acked_aim {
                        updated_sample.yaw = ay;
                        updated_sample.pitch = ap;
                    }
                    body_pending.pose = Some((grounded_kin, false));
                    self.grounded_delta_count += 1;
                }
            }

            if want_aim {
                let bytes = encode_aim_3b(target.yaw, target.pitch);
                body_records.extend_from_slice(&bytes);
                let (yaw, pitch) = decode_aim_3b(bytes);
                updated_sample.yaw = yaw;
                updated_sample.pitch = pitch;
                body_pending.aim = Some((yaw, pitch));
                if let Some((ref mut kin, _)) = body_pending.pose {
                    kin.sample.yaw = yaw;
                    kin.sample.pitch = pitch;
                }
            }

            let state = self.predictors.entry(body_id).or_default();
            if let Some(bins) = desired_heat.filter(|_| want_heat) {
                body_records.extend_from_slice(&pack_heat_bins_16(bins));
                state.heat_bins = bins;
                body_pending.heat = Some(bins);
            }

            if let Some(mask) = desired_parts.filter(|_| want_parts) {
                body_records.extend_from_slice(&mask.to_le_bytes());
                state.part_mask = mask;
                body_pending.parts = Some(mask);
            }

            state.last = updated_sample;
            self.last_sent_tick.insert(body_id, input.tick);
            pending_snap.bodies.insert(body_id, body_pending);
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
        for (&structure_id, &truth_bb) in &self.occupancy {
            let acked_occ_entry = self.acked_occupancy.get(&structure_id).copied();
            let acked_occ_tick = acked_occ_entry.map(|(t, _)| t);
            let in_flight_differs = self.pending_sent.iter().any(|(&sent_tick, snap)| {
                acked_occ_tick.is_none_or(|t| sent_tick > t)
                    && snap
                        .occupancy
                        .iter()
                        .any(|&(sid, bb)| sid == structure_id && bb != truth_bb)
            });
            let needs_send = input.force_resync
                || acked_occ_entry.map(|(_, v)| v) != Some(truth_bb)
                || in_flight_differs;
            if needs_send {
                encode_occupancy_abs(structure_id, truth_bb, &mut occ_bytes);
                pending_snap.occupancy.push((structure_id, truth_bb));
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

        if !pending_snap.bodies.is_empty() || !pending_snap.occupancy.is_empty() {
            Self::invalidate_eval_for_snapshot(&mut self.eval_cache, &pending_snap);
            if let Some(prev) = self.pending_sent.insert(input.tick, pending_snap) {
                Self::invalidate_eval_for_snapshot(&mut self.eval_cache, &prev);
            }
            while self.pending_sent.len() > MAX_PENDING_TICKS {
                if let Some(&oldest) = self.pending_sent.keys().next() {
                    if let Some(evicted) = self.pending_sent.remove(&oldest) {
                        Self::invalidate_eval_for_snapshot(&mut self.eval_cache, &evicted);
                    }
                } else {
                    break;
                }
            }
        }

        self.last_encoded_body_bytes = body_records.len();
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

        let mut parsed_bodies = Vec::with_capacity(body_count.min(cur.remaining() / 3));
        for _ in 0..body_count {
            let body_id = cur.read_u16()?;
            let header = cur.read_u8()?;
            let _layer =
                SimulcastLayerKind::from_u8((header & CODEC4_LAYER_MASK) >> CODEC4_LAYER_SHIFT)?;
            let grounded = (header & CODEC4_FLAG_GROUNDED) != 0;

            let pose = if (header & CODEC4_DIRTY_POSE) != 0 {
                if (header & CODEC4_FLAG_ESCAPE) != 0 {
                    let s = cur.take(10)?;
                    let mut arr = [0u8; 10];
                    arr.copy_from_slice(s);
                    ParsedPose::Escape(arr)
                } else {
                    if !self.rx_anchor_kinematics.contains_key(&body_id) {
                        return Err(Codec4Error::InvalidField);
                    }
                    let s = cur.take(6)?;
                    let mut arr = [0u8; 6];
                    arr.copy_from_slice(s);
                    ParsedPose::Delta(arr)
                }
            } else {
                ParsedPose::None
            };

            let aim = if (header & CODEC4_DIRTY_AIM) != 0 {
                let s = cur.take(3)?;
                Some(decode_aim_3b([s[0], s[1], s[2]]))
            } else {
                None
            };

            let heat = if (header & CODEC4_DIRTY_HEAT) != 0 {
                let s = cur.take(2)?;
                Some(unpack_heat_bins_16([s[0], s[1]]))
            } else {
                None
            };

            let parts = if (header & CODEC4_DIRTY_PARTS) != 0 {
                Some(cur.read_u32()?)
            } else {
                None
            };

            parsed_bodies.push(ParsedBodyRecord {
                body_id,
                grounded,
                pose,
                aim,
                heat,
                parts,
            });
        }

        let mut bursts = Vec::with_capacity(burst_count.min(cur.remaining() / 8));
        for _ in 0..burst_count {
            let (burst, consumed) = decode_burst(&cur.bytes[cur.pos..])?;
            cur.pos += consumed;
            bursts.push(burst);
        }

        let mut parsed_occ =
            Vec::with_capacity(occ_count.min(cur.remaining() / CODEC4_OCCUPANCY_ABS_LEN));
        for _ in 0..occ_count {
            let (structure_id, bb, consumed) = decode_occupancy_abs(&cur.bytes[cur.pos..])?;
            cur.pos += consumed;
            parsed_occ.push((structure_id, bb));
        }

        if cur.remaining() != 0 {
            return Err(Codec4Error::InvalidField);
        }

        let front_tick = self.last_decoded_tick.map_or(tick, |prev| prev.max(tick));
        let mut heat_updates = Vec::new();
        let mut part_updates = Vec::new();

        for rec in &parsed_bodies {
            let apply_aim = rec.aim.is_some()
                && self.rx_aim_tick.get(&rec.body_id).is_none_or(|&t| tick > t);
            if apply_aim {
                if let Some((yaw, pitch)) = rec.aim {
                    self.rx_aim.insert(rec.body_id, (yaw, pitch));
                    self.rx_aim_tick.insert(rec.body_id, tick);
                }
            }

            let apply_pose = self
                .rx_pose_tick
                .get(&rec.body_id)
                .is_none_or(|&t| tick > t);
            if apply_pose {
                match rec.pose {
                    ParsedPose::None => {}
                    ParsedPose::Escape(arr) => {
                        let decoded = decode_escape_pose(&arr, rec.grounded);
                        let prior_aim = self.rx_aim.get(&rec.body_id).copied();
                        let anchor = PredictorKinematics::from_escape(tick, decoded, prior_aim);
                        self.rx_anchor_kinematics.insert(rec.body_id, anchor);
                        self.rx_step_cache.remove(&rec.body_id);
                        self.rx_pose_tick.insert(rec.body_id, tick);
                    }
                    ParsedPose::Delta(arr) => {
                        if let Some(&anchor) = self.rx_anchor_kinematics.get(&rec.body_id) {
                            let stepped = Self::step_rx_anchor_cached(
                                &mut self.rx_step_cache,
                                rec.body_id,
                                &anchor,
                                tick,
                                dt_s,
                            );
                            let new_anchor =
                                stepped.apply_grounded_delta(tick, dt_s, &arr, rec.grounded);
                            self.rx_anchor_kinematics.insert(rec.body_id, new_anchor);
                            self.rx_step_cache.remove(&rec.body_id);
                            self.rx_pose_tick.insert(rec.body_id, tick);
                        }
                    }
                }
            }

            let state = self.predictors.entry(rec.body_id).or_default();
            if let Some(bins) = rec.heat {
                if self.rx_heat_tick.get(&rec.body_id).is_none_or(|&t| tick > t) {
                    state.heat_bins = bins;
                    self.rx_heat_tick.insert(rec.body_id, tick);
                    heat_updates.push((rec.body_id, bins));
                }
            }
            if let Some(mask) = rec.parts {
                if self
                    .rx_parts_tick
                    .get(&rec.body_id)
                    .is_none_or(|&t| tick > t)
                {
                    state.part_mask = mask;
                    self.rx_parts_tick.insert(rec.body_id, tick);
                    part_updates.push((rec.body_id, mask));
                }
            }
        }

        let mut occupancy = Vec::new();
        for (structure_id, bb) in parsed_occ {
            if self
                .rx_occ_tick
                .get(&structure_id)
                .is_none_or(|&t| tick > t)
            {
                self.occupancy.insert(structure_id, bb);
                self.rx_occ_tick.insert(structure_id, tick);
                occupancy.push((structure_id, bb));
            }
        }

        self.last_decoded_tick = Some(front_tick);

        for (&body_id, &anchor) in &self.rx_anchor_kinematics {
            let mut eval = Self::step_rx_anchor_cached(
                &mut self.rx_step_cache,
                body_id,
                &anchor,
                front_tick,
                dt_s,
            );
            if let Some(&(ay, ap)) = self.rx_aim.get(&body_id) {
                eval.sample.yaw = ay;
                eval.sample.pitch = ap;
            }
            self.rx_kinematics.insert(body_id, eval);
            let state = self.predictors.entry(body_id).or_default();
            state.last = eval.sample;
        }

        let mut bodies = Vec::with_capacity(parsed_bodies.len());
        for rec in &parsed_bodies {
            let sample = if let Some(eval) = self.rx_kinematics.get(&rec.body_id) {
                eval.sample
            } else {
                let state = self.predictors.entry(rec.body_id).or_default();
                let mut sample = state.last;
                sample.grounded = rec.grounded;
                if let Some(&(ay, ap)) = self.rx_aim.get(&rec.body_id) {
                    sample.yaw = ay;
                    sample.pitch = ap;
                }
                state.last = sample;
                sample
            };
            bodies.push((rec.body_id, sample));
        }

        Ok(Codec4DecodedFrame {
            tick,
            bodies,
            heat_updates,
            part_updates,
            bursts,
            occupancy,
        })
    }

    pub fn has_decoded_pose(&self, body_id: u16) -> bool {
        self.rx_anchor_kinematics.contains_key(&body_id)
    }

    pub fn acked_or_pending_aim(&self, body_id: u16) -> Option<(f32, f32)> {
        let acked = self.acked_aim.get(&body_id).copied();
        let acked_tick = acked.map(|(t, _)| t);
        for (&sent_tick, snap) in self.pending_sent.iter().rev() {
            if acked_tick.is_some_and(|t| sent_tick <= t) {
                break;
            }
            if let Some(aim) = snap.bodies.get(&body_id).and_then(|u| u.aim) {
                return Some(aim);
            }
        }
        acked.map(|(_, aim)| aim)
    }

    pub fn acked_or_pending_aim_cached(&mut self, body_id: u16) -> Option<(f32, f32)> {
        let idx = usize::from(body_id);
        if idx < EVAL_CACHE_CAP {
            if self.eval_cache.is_empty() {
                self.eval_cache.resize(EVAL_CACHE_CAP, EvalCacheSlot::default());
            }
            let slot = self.eval_cache[idx];
            if slot.aim_valid {
                return if slot.has_aim { Some(slot.aim) } else { None };
            }
        }
        let res = self.acked_or_pending_aim(body_id);
        if let Some(slot) = self.eval_cache.get_mut(idx) {
            slot.aim_valid = true;
            slot.has_aim = res.is_some();
            if let Some(aim) = res {
                slot.aim = aim;
            }
        }
        res
    }

    pub fn predicted_pose_error_m(
        &self,
        tick: u32,
        dt_s: f32,
        body_id: u16,
        target: &BodyStateSample,
    ) -> (f32, bool) {
        let acked = self.acked_kinematics.get(&body_id).copied();
        let acked_pose_tick = acked.map(|k| k.last_pose_tick);
        let mut newest = acked;
        for (&sent_tick, snap) in self.pending_sent.iter().rev() {
            if acked_pose_tick.is_some_and(|t| sent_tick <= t) {
                break;
            }
            if let Some((kin, _)) = snap.bodies.get(&body_id).and_then(|u| u.pose) {
                newest = Some(kin);
                break;
            }
        }
        let Some(kin) = newest else {
            return (f32::INFINITY, true);
        };
        let pred = kin.step_n_ticks(tick.saturating_sub(kin.last_pose_tick), dt_s);
        (
            target.position_error_m(&pred.sample),
            target.grounded != pred.sample.grounded,
        )
    }

    pub fn predicted_pose_error_cached(
        &mut self,
        tick: u32,
        dt_s: f32,
        body_id: u16,
        target: &BodyStateSample,
    ) -> (f32, bool) {
        let idx = usize::from(body_id);
        let dt_bits = dt_s.to_bits();
        if idx < EVAL_CACHE_CAP {
            if self.eval_cache.is_empty() {
                self.eval_cache.resize(EVAL_CACHE_CAP, EvalCacheSlot::default());
            }
            let slot = self.eval_cache[idx];
            if slot.pose_valid {
                if !slot.has_pose {
                    return (f32::INFINITY, true);
                }
                if slot.dt_bits == dt_bits && tick >= slot.eval_tick {
                    let delta_steps = tick - slot.eval_tick;
                    let pred = if delta_steps == 0 {
                        slot.kin
                    } else {
                        let stepped = slot.kin.step_n_ticks(delta_steps, dt_s);
                        self.eval_cache[idx].kin = stepped;
                        self.eval_cache[idx].eval_tick = tick;
                        stepped
                    };
                    return (
                        target.position_error_m(&pred.sample),
                        target.grounded != pred.sample.grounded,
                    );
                }
            }
        }

        let acked = self.acked_kinematics.get(&body_id).copied();
        let acked_pose_tick = acked.map(|k| k.last_pose_tick);
        let mut newest = acked;
        for (&sent_tick, snap) in self.pending_sent.iter().rev() {
            if acked_pose_tick.is_some_and(|t| sent_tick <= t) {
                break;
            }
            if let Some((kin, _)) = snap.bodies.get(&body_id).and_then(|u| u.pose) {
                newest = Some(kin);
                break;
            }
        }
        let Some(kin) = newest else {
            if let Some(slot) = self.eval_cache.get_mut(idx) {
                slot.pose_valid = true;
                slot.has_pose = false;
            }
            return (f32::INFINITY, true);
        };
        let pred = kin.step_n_ticks(tick.saturating_sub(kin.last_pose_tick), dt_s);
        if let Some(slot) = self.eval_cache.get_mut(idx) {
            if tick >= kin.last_pose_tick {
                slot.pose_valid = true;
                slot.has_pose = true;
                slot.eval_tick = tick;
                slot.dt_bits = dt_bits;
                slot.kin = pred;
            }
        }
        (
            target.position_error_m(&pred.sample),
            target.grounded != pred.sample.grounded,
        )
    }

    pub fn step_unobserved_tick(&mut self, front_tick: u32, dt_s: f32) {
        let next_front = self
            .last_decoded_tick
            .map_or(front_tick, |prev| prev.max(front_tick));
        self.last_decoded_tick = Some(next_front);
        for (&body_id, &anchor) in &self.rx_anchor_kinematics {
            let mut eval = Self::step_rx_anchor_cached(
                &mut self.rx_step_cache,
                body_id,
                &anchor,
                next_front,
                dt_s,
            );
            if let Some(&(ay, ap)) = self.rx_aim.get(&body_id) {
                eval.sample.yaw = ay;
                eval.sample.pitch = ap;
            }
            self.rx_kinematics.insert(body_id, eval);
            let state = self.predictors.entry(body_id).or_default();
            state.last = eval.sample;
        }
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

pub fn encode_occupancy_abs(
    structure_id: u16,
    bits: Bitboard64<Planar8x8>,
    out: &mut Vec<u8>,
) {
    out.extend_from_slice(&structure_id.to_le_bytes());
    out.extend_from_slice(&bits.bits.to_le_bytes());
}

pub fn decode_occupancy_abs(
    bytes: &[u8],
) -> Result<(u16, Bitboard64<Planar8x8>, usize), Codec4Error> {
    if bytes.len() < CODEC4_OCCUPANCY_ABS_LEN {
        return Err(Codec4Error::Truncated);
    }
    let structure_id = u16::from_le_bytes([bytes[0], bytes[1]]);
    let bits = u64::from_le_bytes([
        bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8], bytes[9],
    ]);
    Ok((
        structure_id,
        Bitboard64::<Planar8x8>::from_bits(bits),
        CODEC4_OCCUPANCY_ABS_LEN,
    ))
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

pub fn encode_escape_pose(target: &BodyStateSample) -> [u8; 10] {
    let x_u20 = quantize_escape_xz_u20(target.x);
    let z_u20 = quantize_escape_xz_u20(target.z);
    let y_u16 = quantize_y_u16(target.y);
    let yaw_u8 = quantize_yaw_u8(target.yaw);
    let vx_q8 = quantize_escape_vel_i8(target.vx);
    let vz_q8 = quantize_escape_vel_i8(target.vz);

    let xz = (u64::from(x_u20) | (u64::from(z_u20) << 20)).to_le_bytes();
    let y_bytes = y_u16.to_le_bytes();

    [
        xz[0],
        xz[1],
        xz[2],
        xz[3],
        xz[4],
        y_bytes[0],
        y_bytes[1],
        yaw_u8,
        vx_q8 as u8,
        vz_q8 as u8,
    ]
}

pub fn decode_escape_pose(bytes: &[u8; 10], grounded: bool) -> BodyStateSample {
    let xz = u64::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], 0, 0, 0]);
    let x_u20 = (xz & 0x000f_ffff) as u32;
    let z_u20 = ((xz >> 20) & 0x000f_ffff) as u32;
    let y_u16 = u16::from_le_bytes([bytes[5], bytes[6]]);
    let yaw_u8 = bytes[7];
    let vx_q8 = bytes[8] as i8;
    let vz_q8 = bytes[9] as i8;

    BodyStateSample {
        x: dequantize_escape_xz_u20(x_u20),
        y: dequantize_y_u16(y_u16),
        z: dequantize_escape_xz_u20(z_u20),
        vx: dequantize_escape_vel_i8(vx_q8),
        vz: dequantize_escape_vel_i8(vz_q8),
        yaw: dequantize_yaw_u8(yaw_u8),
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
fn quantize_escape_xz_u20(coord_m: f32) -> u32 {
    let q = (round_f32(coord_m / POSE_ESCAPE_XZ_QUANTUM_M) as i64)
        .saturating_add(i64::from(POSE_ESCAPE_XZ_BIAS));
    q.clamp(0, 0x000f_ffff) as u32
}

#[inline]
fn dequantize_escape_xz_u20(q: u32) -> f32 {
    (((q & 0x000f_ffff) as i32) - POSE_ESCAPE_XZ_BIAS) as f32 * POSE_ESCAPE_XZ_QUANTUM_M
}

#[inline]
fn quantize_escape_vel_i8(vel_mps: f32) -> i8 {
    let q = round_f32(vel_mps / ESCAPE_VEL_QUANTUM_MPS) as i32;
    q.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8
}

#[inline]
fn dequantize_escape_vel_i8(q: i8) -> f32 {
    f32::from(q) * ESCAPE_VEL_QUANTUM_MPS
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_rx_anchor_cached_matches_uncached_bit_for_bit() {
        let dt_s = 1.0 / 30.0f32;
        let straight = PredictorKinematics {
            sample: BodyStateSample {
                x: 10.0,
                y: 1.0,
                z: -20.0,
                vx: 3.5,
                vz: -1.25,
                yaw: 0.4,
                pitch: -0.1,
                grounded: true,
            },
            ax: 0.8,
            az: -0.4,
            omega: 0.0,
            a_tan: 0.0,
            anchor_x: 10.0,
            anchor_z: -20.0,
            anchor_vx: 3.5,
            anchor_vz: -1.25,
            last_pose_tick: 10,
            elapsed_steps: 0,
        };
        let turning = PredictorKinematics {
            omega: 0.9,
            a_tan: 0.15,
            ..straight
        };
        let mut cache = BTreeMap::new();
        for (id, anchor) in [(0u16, straight), (1u16, turning)] {
            for t in [10u32, 11, 12, 15, 45, 90, 200, 200, 120, 250] {
                let cached =
                    Codec4Session::step_rx_anchor_cached(&mut cache, id, &anchor, t, dt_s);
                let direct = anchor.step_n_ticks(t.saturating_sub(anchor.last_pose_tick), dt_s);
                assert_eq!(cached.sample.x.to_bits(), direct.sample.x.to_bits());
                assert_eq!(cached.sample.y.to_bits(), direct.sample.y.to_bits());
                assert_eq!(cached.sample.z.to_bits(), direct.sample.z.to_bits());
                assert_eq!(cached.sample.vx.to_bits(), direct.sample.vx.to_bits());
                assert_eq!(cached.sample.vz.to_bits(), direct.sample.vz.to_bits());
                assert_eq!(cached.sample.yaw.to_bits(), direct.sample.yaw.to_bits());
                assert_eq!(cached.sample.pitch.to_bits(), direct.sample.pitch.to_bits());
                assert_eq!(cached.sample.grounded, direct.sample.grounded);
            }
        }
    }
}
