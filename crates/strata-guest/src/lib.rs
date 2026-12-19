//! Deterministic, fuel-metered WebAssembly v1 guest runtime for STRATA.
//!
//! `#![no_std] + alloc`, zero third-party crates. Pipeline:
//!
//! 1. [`wasm_decode::Module::decode`] parses and fully validates a core
//!    `.wasm` binary (types, imports, functions, table, a memory capped at
//!    [`MAX_PAGES`], globals, exports, start, elements, code, data), and
//!    lowers every body to a pre-resolved [`wasm_decode::Instr`] list.
//! 2. [`vm::GuestInstance`] interprets it with one unit of fuel per
//!    instruction, canonical NaNs, strict memory bounds and host imports via
//!    [`vm::HostHandler`]; memory + globals snapshot/restore for rollback.
//! 3. [`builder::WasmBuilder`] assembles modules from instruction lists so
//!    tools and tests need no external toolchain.
#![no_std]
extern crate alloc;

pub mod builder;
pub mod error;
pub mod op;
pub mod signed;
pub mod vm;
pub mod wasm_decode;
pub mod witness;

pub use builder::{BlockType, Code, WasmBuilder};
pub use error::{GuestError, GuestTrap};
pub use signed::{
    GuestBayManager, ModuleDigest, SignedGuestError, SignedModuleAllowList, MAX_GUEST_BAY_SLOTS,
};
pub use vm::{GuestInstance, GuestSnapshot, HostHandler, NoHost, Val};
pub use wasm_decode::{FuncType, Module, ValType};
pub use witness::{
    MatchClaim, MatchWitnessRunner, WitnessError, WitnessReport, WitnessSimulator,
};

/// WebAssembly page size in bytes.
pub const PAGE_SIZE: usize = 65_536;
/// Linear memory cap (16 pages = 1 MiB) for deterministic, bounded guests.
pub const MAX_PAGES: u32 = 16;
/// Maximum nested guest call depth before [`GuestTrap::CallStackExhausted`].
pub const MAX_CALL_DEPTH: usize = 512;
/// Maximum live values (operands + locals) before [`GuestTrap::ValueStackExhausted`].
pub const MAX_VALUE_STACK: usize = 1 << 18;
