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

pub mod bounds;
pub mod clip;
pub mod clip_bank;
pub mod corrective;
pub mod drivers;
pub mod graph;
pub mod morph;
pub mod skeleton;
pub mod twist;
pub mod xform;

pub use bounds::{conservative_bounds, Aabb, JointBound};
pub use clip::*;
pub use clip_bank::{decode_bank, encode_bank, ClipBankError, ClipBankV1};
pub use corrective::{evaluate_correctives, CorrectiveDriver};
pub use drivers::{BlinkConfig, BlinkDriver, LookAtConfig, LookAtDriver};
pub use graph::*;
pub use morph::{Interpolation, MorphRig, MorphTrack, MorphWeights};
pub use skeleton::*;
pub use twist::{apply_twist_links, TwistLink};
pub use xform::*;
