#![no_std]
extern crate alloc;
pub mod debris;
pub mod obb;
pub mod spatial;
pub mod tow;
pub use debris::*;
pub use obb::*;
pub use spatial::*;
pub use tow::*;
pub mod sweep;
pub use sweep::*;

mod impulse;
pub use impulse::*;

pub const FIXED_SUBSTEP_SECONDS: f32 = 1.0 / 120.0;

pub mod rigid;
pub use rigid::*;
pub mod motor;
pub use motor::*;
pub mod grid;
pub use grid::*;
pub mod thermal;
pub use thermal::*;

pub mod solids;
pub use solids::*;
