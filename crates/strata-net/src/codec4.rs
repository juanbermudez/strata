use alloc::vec::Vec;
use strata_core::Bitboard64;
use strata_core::Planar8x8;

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

pub fn decode_strace1(_bytes: &[u8]) -> Result<StraceFile, Codec4Error> {
    Err(Codec4Error::Truncated)
}

pub fn epsilon_m(distance_m: f32) -> f32 {
    (distance_m * 0.0005).clamp(0.005, 0.120)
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

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyPredictorState {
    pub last: BodyStateSample,
    pub heat_bins: [u8; 4],
    pub part_mask: u32,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimulcastLayerKind {
    L0 = 0,
    L1 = 1,
    L2 = 2,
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Codec4Datagram {
    pub bodies: Vec<(u16, BodyStateSample)>,
    pub occupancy: Vec<(u16, Bitboard64<Planar8x8>)>,
}
