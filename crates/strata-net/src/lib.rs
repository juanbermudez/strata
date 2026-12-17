//! Deterministic rollback networking for STRATA.
//!
//! `strata-net` owns the versioned little-endian wire format ([`wire`]) and
//! the prediction / correction session ([`rollback`]). It is `no_std + alloc`
//! and has no sockets, clocks or hash maps, so every target replays the same
//! bytes into the same state.
#![no_std]
extern crate alloc;

pub mod rollback;
pub mod wire;

pub use rollback::*;
pub use wire::*;
