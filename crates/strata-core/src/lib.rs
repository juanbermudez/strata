#![no_std]
extern crate alloc;
pub mod bitboard;
pub mod buffers;
pub mod damage;
pub mod dim;
pub mod math;
pub mod rng;
pub mod wire;
pub use bitboard::*;
pub use buffers::*;
pub use damage::*;
pub use dim::*;
pub use rng::*;
pub use wire::*;
#[derive(Default, Copy, Clone, Debug)]
pub enum ControlBasis {
    #[default]
    Screen,
    Heading,
}
#[derive(Default, Copy, Clone, Debug)]
pub struct InputCmd {
    pub axes: Vec3,
    pub basis: ControlBasis,
    pub pointer: Vec2,
    pub pressed: u64,
    pub held: u64,
}
#[derive(Default, Copy, Clone, Debug)]
pub struct AudioCueEvent {
    pub cue: u32,
    pub tick: u64,
    pub sequence: u32,
    pub emitter: u32,
    pub position: Option<Vec3>,
    pub gain: f32,
    pub parameter: f32,
}
