//! Allow-listed SHA-256 signed guest modules and fixed-slot bay execution.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::hint::black_box;

use crate::{GuestError, GuestInstance, GuestTrap, HostHandler, Module, Val};

pub const MAX_GUEST_BAY_SLOTS: usize = 3;

const SHA256_INIT: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

#[rustfmt::skip]
const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut state = SHA256_INIT;
    let chunks = bytes.chunks_exact(64);
    let rem = chunks.remainder();
    for chunk in chunks {
        let block: &[u8; 64] = chunk.try_into().expect("64-byte chunk");
        sha256_compress(&mut state, block);
    }

    let mut block = [0u8; 64];
    block[..rem.len()].copy_from_slice(rem);
    block[rem.len()] = 0x80;
    if rem.len() >= 56 {
        sha256_compress(&mut state, &block);
        block = [0u8; 64];
    }
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    block[56..64].copy_from_slice(&bit_len.to_be_bytes());
    sha256_compress(&mut state, &block);

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// FIPS 180-4 SHA-256 digest of a guest `.wasm` module binary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleDigest(pub [u8; 32]);

impl ModuleDigest {
    /// Computes the FIPS 180-4 SHA-256 digest of `bytes`.
    pub fn compute_sha256(bytes: &[u8]) -> Self {
        Self(sha256(bytes))
    }

    /// Parses a 64-character ASCII hexadecimal SHA-256 digest.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let raw = hex.as_bytes();
        if raw.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, pair) in raw.chunks_exact(2).enumerate() {
            let hi = hex_nibble(pair[0])?;
            let lo = hex_nibble(pair[1])?;
            out[i] = (hi << 4) | lo;
        }
        Some(Self(out))
    }

    /// Formats the digest as 64 lowercase hexadecimal characters.
    pub fn to_hex(&self) -> String {
        const LUT: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &byte in &self.0 {
            out.push(LUT[usize::from(byte >> 4)] as char);
            out.push(LUT[usize::from(byte & 0x0f)] as char);
        }
        out
    }

    /// Constant-time 32-byte digest comparison.
    pub fn ct_eq(&self, other: &Self) -> bool {
        let mut diff = 0u8;
        for (&a, &b) in self.0.iter().zip(other.0.iter()) {
            diff |= black_box(a ^ b);
        }
        black_box(diff) == 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignedGuestError {
    DigestNotAllowed(ModuleDigest),
    InvalidBaySlot { slot: usize, max: usize },
    EmptyBaySlot { slot: usize },
    Guest(GuestError),
    Trap(GuestTrap),
}

impl From<GuestError> for SignedGuestError {
    fn from(err: GuestError) -> Self {
        Self::Guest(err)
    }
}

impl From<GuestTrap> for SignedGuestError {
    fn from(trap: GuestTrap) -> Self {
        Self::Trap(trap)
    }
}

/// Allow-list of trusted guest module SHA-256 digests.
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

    pub fn revoke(&mut self, digest: &ModuleDigest) -> bool {
        self.allowed.remove(digest)
    }

    /// Constant-time check against every allowed digest.
    pub fn contains(&self, digest: &ModuleDigest) -> bool {
        let mut matched = 0u8;
        for entry in &self.allowed {
            matched |= u8::from(entry.ct_eq(digest));
        }
        black_box(matched) != 0
    }

    pub fn len(&self) -> usize {
        self.allowed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.allowed.is_empty()
    }

    /// Verifies the SHA-256 digest against the allow-list before decoding `.wasm`.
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

/// Manages up to [`MAX_GUEST_BAY_SLOTS`] verified, fuel-metered guest instances.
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

    pub fn slot_fuel_remaining(&self, slot: usize) -> Option<u64> {
        self.slots
            .get(slot)?
            .as_ref()
            .map(|entry| entry.instance.fuel_remaining())
    }

    pub fn set_slot_fuel(&mut self, slot: usize, fuel: u64) -> Result<(), SignedGuestError> {
        let entry = self.slot_mut(slot)?;
        entry.instance.set_fuel(fuel);
        Ok(())
    }

    pub fn loaded_slots(&self) -> Vec<(usize, ModuleDigest)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| entry.as_ref().map(|s| (idx, s.digest)))
            .collect()
    }

    /// Invokes an exported function in `slot` under its current fuel budget.
    pub fn call_slot(
        &mut self,
        slot: usize,
        export: &str,
        args: &[Val],
        host: &mut dyn HostHandler,
    ) -> Result<Vec<Val>, SignedGuestError> {
        let entry = self.slot_mut(slot)?;
        entry
            .instance
            .invoke(export, args, host)
            .map_err(SignedGuestError::Trap)
    }

    /// Resets `slot`'s fuel budget to `fuel` and invokes `export`.
    pub fn call_slot_with_fuel(
        &mut self,
        slot: usize,
        export: &str,
        args: &[Val],
        fuel: u64,
        host: &mut dyn HostHandler,
    ) -> Result<Vec<Val>, SignedGuestError> {
        let entry = self.slot_mut(slot)?;
        entry.instance.set_fuel(fuel);
        entry
            .instance
            .invoke(export, args, host)
            .map_err(SignedGuestError::Trap)
    }

    fn slot_mut(&mut self, slot: usize) -> Result<&mut GuestBaySlot, SignedGuestError> {
        if slot >= MAX_GUEST_BAY_SLOTS {
            return Err(SignedGuestError::InvalidBaySlot {
                slot,
                max: MAX_GUEST_BAY_SLOTS,
            });
        }
        self.slots[slot]
            .as_mut()
            .ok_or(SignedGuestError::EmptyBaySlot { slot })
    }
}
