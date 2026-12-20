//! Deterministic in-game AI runtime for STRATA.
//!
//! Creators attach model-driven minds (guides, directors, companions) to
//! world entities without breaking determinism, rollback or replay:
//!
//! * [`perception`]: token-budgeted, canonical [`PerceptionPacket`] with a
//!   stable `context_hash`.
//! * [`decision`]: strict validation of model JSON proposals and an integer
//!   [`UtilityFallbackPolicy`] that answers instantly when a model is late or
//!   offline.
//! * [`coordinator`]: the [`MindCoordinator`] buffers model responses and
//!   commits every decision as a recorded [`strata_world::ExternalEvent`] at
//!   a tick boundary. Replays read the tape and never call a model.
//!
//! `#![no_std] + alloc`; no hash maps; every loop runs in a canonical order.
#![no_std]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod adapter;
pub mod coordinator;
pub mod decision;
pub mod legality;
pub mod perception;

pub use adapter::*;
pub use coordinator::*;
pub use decision::*;
pub use legality::*;
pub use perception::*;
