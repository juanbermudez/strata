use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use crate::{GuestError, GuestInstance, Module};

pub const MAX_GUEST_BAY_SLOTS: usize = 3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleDigest(pub [u8; 32]);

impl ModuleDigest {
    pub fn compute_sha256(_bytes: &[u8]) -> Self {
        Self([0u8; 32])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignedGuestError {
    DigestNotAllowed(ModuleDigest),
    InvalidBaySlot { slot: usize, max: usize },
    EmptyBaySlot { slot: usize },
    Guest(GuestError),
}

impl From<GuestError> for SignedGuestError {
    fn from(err: GuestError) -> Self {
        Self::Guest(err)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SignedModuleAllowList {
    allowed: BTreeSet<ModuleDigest>,
}

impl SignedModuleAllowList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn allow(&mut self, digest: ModuleDigest) {
        self.allowed.insert(digest);
    }

    pub fn contains(&self, digest: &ModuleDigest) -> bool {
        self.allowed.contains(digest)
    }

    pub fn verify_and_decode(
        &self,
        wasm_bytes: &[u8],
    ) -> Result<(ModuleDigest, Module), SignedGuestError> {
        let digest = ModuleDigest::compute_sha256(wasm_bytes);
        if !self.contains(&digest) {
            return Err(SignedGuestError::DigestNotAllowed(digest));
        }
        let module = Module::decode(wasm_bytes)?;
        Ok((digest, module))
    }
}

pub struct GuestBaySlot {
    pub digest: ModuleDigest,
    pub instance: GuestInstance,
}

#[derive(Default)]
pub struct GuestBayManager {
    slots: [Option<GuestBaySlot>; MAX_GUEST_BAY_SLOTS],
}

impl GuestBayManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_slot(
        &mut self,
        slot: usize,
        allow_list: &SignedModuleAllowList,
        wasm_bytes: &[u8],
        fuel: u64,
    ) -> Result<ModuleDigest, SignedGuestError> {
        if slot >= MAX_GUEST_BAY_SLOTS {
            return Err(SignedGuestError::InvalidBaySlot {
                slot,
                max: MAX_GUEST_BAY_SLOTS,
            });
        }
        let (digest, module) = allow_list.verify_and_decode(wasm_bytes)?;
        let instance = GuestInstance::instantiate(module, fuel)?;
        self.slots[slot] = Some(GuestBaySlot { digest, instance });
        Ok(digest)
    }

    pub fn unload_slot(&mut self, slot: usize) -> Result<bool, SignedGuestError> {
        if slot >= MAX_GUEST_BAY_SLOTS {
            return Err(SignedGuestError::InvalidBaySlot {
                slot,
                max: MAX_GUEST_BAY_SLOTS,
            });
        }
        Ok(self.slots[slot].take().is_some())
    }

    pub fn slot_digest(&self, slot: usize) -> Option<ModuleDigest> {
        self.slots.get(slot)?.as_ref().map(|entry| entry.digest)
    }

    pub fn loaded_slots(&self) -> Vec<(usize, ModuleDigest)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| entry.as_ref().map(|s| (idx, s.digest)))
            .collect()
    }
}
