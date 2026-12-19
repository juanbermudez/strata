use alloc::string::String;
use strata_world::{input, World};

use crate::ValidatedDecision;

pub const MIN_COMPACT_PAYLOAD_LEN: usize = input::MIN_COMPACT_PAYLOAD_LEN;
pub const MAX_COMPACT_PAYLOAD_LEN: usize = input::MAX_COMPACT_PAYLOAD_LEN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactCommandPayload {
    bytes: [u8; MAX_COMPACT_PAYLOAD_LEN],
    len: u8,
}

impl CompactCommandPayload {
    pub fn from_slice(slice: &[u8]) -> Option<Self> {
        if !(MIN_COMPACT_PAYLOAD_LEN..=MAX_COMPACT_PAYLOAD_LEN).contains(&slice.len()) {
            return None;
        }
        let mut bytes = [0u8; MAX_COMPACT_PAYLOAD_LEN];
        bytes[..slice.len()].copy_from_slice(slice);
        Some(Self {
            bytes,
            len: slice.len() as u8,
        })
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub fn len(&self) -> usize {
        usize::from(self.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegalityReject {
    pub code: u16,
    pub reason: String,
}

impl LegalityReject {
    pub fn new(code: u16, reason: impl Into<String>) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
}

/// Deterministic audit entry recorded when a [`MindLegalityGate`] rejects a decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegalityRejectionRecord {
    pub tick: u64,
    pub agent_id: String,
    pub action: String,
    pub code: u16,
    pub reason: String,
}

pub trait MindLegalityGate {
    fn check(
        &self,
        world: &World,
        agent_id: &str,
        decision: &ValidatedDecision,
    ) -> Result<CompactCommandPayload, LegalityReject>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AllowAllLegalityGate;

impl MindLegalityGate for AllowAllLegalityGate {
    fn check(
        &self,
        _world: &World,
        _agent_id: &str,
        decision: &ValidatedDecision,
    ) -> Result<CompactCommandPayload, LegalityReject> {
        let mut buf = [0u8; MIN_COMPACT_PAYLOAD_LEN];
        buf.copy_from_slice(&decision.value_i64.to_le_bytes());
        Ok(CompactCommandPayload::from_slice(&buf).expect("8-byte payload"))
    }
}
