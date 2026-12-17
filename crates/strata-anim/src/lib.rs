//! Deterministic `#![no_std]` skeletal animation for STRATA.
//!
//! * [`skeleton`]: joints, bone sockets, local -> model -> skinning palette.
//! * [`clip`]: keyframe clips with tick-exact, loop-aware animation events.
//! * [`graph`]: state machines, 1D blend spaces, masked layers and
//!   inertialized transitions, hashable for rollback parity.
//!
//! All math goes through `strata_core::math`, so results are bit-identical on
//! native and `wasm32-unknown-unknown` hosts.
#![no_std]
extern crate alloc;

pub mod clip;
pub mod graph;
pub mod skeleton;
pub mod xform;

pub use clip::*;
pub use graph::*;
pub use skeleton::*;
pub use xform::*;
