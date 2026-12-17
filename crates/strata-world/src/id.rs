//! Identifier newtypes.

use core::fmt;
use serde::{Deserialize, Serialize};

/// Runtime entity handle.
///
/// Bits 32..64 hold the slot index and bits 0..32 hold the generation, so the
/// derived `Ord` sorts by slot index first. That order is the canonical
/// iteration order for every state-affecting loop.
///
/// Indices and generations are limited to 24 bits so a handle always fits the
/// packed 12-byte [`crate::InputFate`] record without loss.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
#[repr(transparent)]
pub struct EntityId(u64);

impl EntityId {
    /// Largest slot index an allocator hands out.
    pub const MAX_INDEX: u32 = 0x00FF_FFFF;
    /// Generations wrap within this mask.
    pub const GENERATION_MASK: u32 = 0x00FF_FFFF;

    pub const fn new(index: u32, generation: u32) -> Self {
        Self(((index as u64) << 32) | generation as u64)
    }
    pub const fn index(self) -> u32 {
        (self.0 >> 32) as u32
    }
    pub const fn generation(self) -> u32 {
        self.0 as u32
    }
    pub const fn to_bits(self) -> u64 {
        self.0
    }
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "e{}v{}", self.index(), self.generation())
    }
}

/// Monotonic scene revision ordinal. Revision 0 is the initial document.
#[derive(
    Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default, Serialize, Deserialize,
)]
pub struct RevisionId(pub u64);

impl fmt::Display for RevisionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "r{}", self.0)
    }
}

/// `(revision, tick, state_hash)` triple that names one exact world state.
#[derive(Copy, Clone, Eq, PartialEq, Debug, Default)]
pub struct Stamp {
    pub revision: RevisionId,
    pub tick: u64,
    pub state_hash: u64,
}

/// Quantizes meters to signed integer millimeters: `floor(m * 1000 + 0.5)`.
pub fn to_mm(meters: f32) -> i32 {
    let v = strata_core::math::floor_f32(meters * 1000.0 + 0.5);
    if v >= i32::MAX as f32 {
        i32::MAX
    } else if v <= i32::MIN as f32 {
        i32::MIN
    } else {
        v as i32
    }
}
