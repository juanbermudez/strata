//! Deterministic rollback networking for STRATA.
//!
//! `strata-net` owns the versioned little-endian wire format ([`wire`]) and
//! the prediction / correction session ([`rollback`]). It is `no_std + alloc`
//! and has no sockets, clocks or hash maps, so every target replays the same
//! bytes into the same state.
#![no_std]
extern crate alloc;

pub mod codec4;
pub mod crypto;
pub mod digest_probe;
pub mod keys;
pub mod rollback;
pub mod wire;
pub mod wire_v2;

pub use rollback::*;
pub use wire::*;
