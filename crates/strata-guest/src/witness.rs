use alloc::vec::Vec;
use core::fmt;

use crate::error::{GuestError, GuestTrap};
use crate::signed::{ModuleDigest, SignedGuestError, SignedModuleAllowList};
use crate::vm::{GuestInstance, HostHandler, Val};
use crate::wasm_decode::{Module, ValType};

const REWARD_DIGEST_DOMAIN: &[u8] = b"strata.witness.reward.v1\0";

/// Byte size of the guest context header staged at `ctx_ptr`.
pub const WITNESS_CTX_HEADER_SIZE: usize = 80;
/// Offset from `ctx_ptr` to the 40-byte guest output slot (`u64` hash + `[u8; 32]` digest).
pub const WITNESS_OUT_OFFSET: usize = 80;
/// Byte size of the guest output slot (`8 + 32`).
pub const WITNESS_OUT_SIZE: usize = 40;
/// Offset from `ctx_ptr` to the start of `inputs` (8-byte aligned).
pub const WITNESS_DATA_OFFSET: usize = 128;

/// Guest return status indicating explicit claim rejection.
pub const WITNESS_STATUS_REJECT: i32 = 0;
/// Guest return status indicating `out_state_hash` was written; host derives committed SHA-256 digest.
pub const WITNESS_STATUS_COMMITTED: i32 = 1;
/// Guest return status indicating both `out_state_hash` and `out_reward_digest` were written.
pub const WITNESS_STATUS_FULL_DIGEST: i32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchClaim {
    pub match_id: u64,
    pub seed: u64,
    pub ticks: u32,
    pub final_state_hash: u64,
    pub reward_digest: [u8; 32],
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WitnessError {
    InvalidModule(GuestError),
    UntrustedModule(SignedGuestError),
    FuelExhausted,
    ClaimMismatch {
        expected_hash: u64,
        claimed_hash: u64,
        expected_digest: [u8; 32],
        claimed_digest: [u8; 32],
    },
    SimulationFailed,
}

impl fmt::Display for WitnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "match witness failed: {self:?}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WitnessReport {
    pub match_id: u64,
    pub ticks_replayed: u32,
    pub computed_state_hash: u64,
    pub computed_reward_digest: [u8; 32],
    pub fuel_consumed: u64,
    pub verified: bool,
}

pub trait WitnessSimulator {
    fn replay_ticks(
        &mut self,
        seed: u64,
        inputs: &[u8],
        ticks: u32,
    ) -> Result<(u64, [u8; 32]), WitnessError>;
}

pub struct MatchWitnessRunner;

#[inline]
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    ModuleDigest(*a).ct_eq(&ModuleDigest(*b))
}

#[inline]
fn align8(offset: usize) -> Result<usize, WitnessError> {
    offset
        .checked_add(7)
        .map(|v| v & !7)
        .ok_or(WitnessError::SimulationFailed)
}

#[inline]
fn map_trap(trap: GuestTrap) -> WitnessError {
    match trap {
        GuestTrap::OutOfFuel => WitnessError::FuelExhausted,
        _ => WitnessError::SimulationFailed,
    }
}

fn verify_claim_values(
    claim: &MatchClaim,
    computed_state_hash: u64,
    computed_reward_digest: [u8; 32],
    fuel_consumed: u64,
) -> Result<WitnessReport, WitnessError> {
    let hash_ok = computed_state_hash == claim.final_state_hash;
    let digest_ok = ct_eq_32(&computed_reward_digest, &claim.reward_digest);
    if !(hash_ok & digest_ok) {
        return Err(WitnessError::ClaimMismatch {
            expected_hash: computed_state_hash,
            claimed_hash: claim.final_state_hash,
            expected_digest: computed_reward_digest,
            claimed_digest: claim.reward_digest,
        });
    }
    Ok(WitnessReport {
        match_id: claim.match_id,
        ticks_replayed: claim.ticks,
        computed_state_hash,
        computed_reward_digest,
        fuel_consumed,
        verified: true,
    })
}

struct StagedContext {
    ctx_ptr: usize,
    out_ptr: usize,
    inputs_ptr: usize,
}

fn static_data_end(module: &Module) -> Result<usize, WitnessError> {
    let mut end = 0usize;
    for seg in &module.data {
        let seg_end = (seg.offset as usize)
            .checked_add(seg.bytes.len())
            .ok_or(WitnessError::SimulationFailed)?;
        if seg_end > end {
            end = seg_end;
        }
    }
    align8(end)
}

fn stage_context_memory(
    instance: &mut GuestInstance,
    claim: &MatchClaim,
    inputs: &[u8],
) -> Result<StagedContext, WitnessError> {
    let ctx_ptr = static_data_end(instance.module())?;
    let out_ptr = ctx_ptr
        .checked_add(WITNESS_OUT_OFFSET)
        .ok_or(WitnessError::SimulationFailed)?;
    let inputs_ptr = ctx_ptr
        .checked_add(WITNESS_DATA_OFFSET)
        .ok_or(WitnessError::SimulationFailed)?;
    let inputs_end = inputs_ptr
        .checked_add(inputs.len())
        .ok_or(WitnessError::SimulationFailed)?;
    let payload_ptr = align8(inputs_end)?;
    let payload_end = payload_ptr
        .checked_add(claim.payload.len())
        .ok_or(WitnessError::SimulationFailed)?;

    if u32::try_from(payload_end).is_err() || payload_end > instance.memory().len() {
        return Err(WitnessError::SimulationFailed);
    }

    let mem = instance.memory_mut();
    mem[ctx_ptr..inputs_ptr].fill(0);
    mem[ctx_ptr..ctx_ptr + 8].copy_from_slice(&claim.match_id.to_le_bytes());
    mem[ctx_ptr + 8..ctx_ptr + 16].copy_from_slice(&claim.seed.to_le_bytes());
    mem[ctx_ptr + 16..ctx_ptr + 20].copy_from_slice(&claim.ticks.to_le_bytes());
    mem[ctx_ptr + 20..ctx_ptr + 24].copy_from_slice(&(inputs_ptr as u32).to_le_bytes());
    mem[ctx_ptr + 24..ctx_ptr + 28].copy_from_slice(&(inputs.len() as u32).to_le_bytes());
    mem[ctx_ptr + 28..ctx_ptr + 32].copy_from_slice(&(payload_ptr as u32).to_le_bytes());
    mem[ctx_ptr + 32..ctx_ptr + 36].copy_from_slice(&(claim.payload.len() as u32).to_le_bytes());
    mem[ctx_ptr + 36..ctx_ptr + 40].copy_from_slice(&(out_ptr as u32).to_le_bytes());
    mem[ctx_ptr + 40..ctx_ptr + 48].copy_from_slice(&claim.final_state_hash.to_le_bytes());
    mem[ctx_ptr + 48..ctx_ptr + 80].copy_from_slice(&claim.reward_digest);

    mem[inputs_ptr..inputs_end].copy_from_slice(inputs);
    mem[inputs_end..payload_ptr].fill(0);
    mem[payload_ptr..payload_end].copy_from_slice(&claim.payload);

    Ok(StagedContext {
        ctx_ptr,
        out_ptr,
        inputs_ptr,
    })
}

fn read_u64_le(mem: &[u8], offset: usize) -> Result<u64, WitnessError> {
    let end = offset.checked_add(8).ok_or(WitnessError::SimulationFailed)?;
    let slice = mem.get(offset..end).ok_or(WitnessError::SimulationFailed)?;
    let mut raw = [0u8; 8];
    raw.copy_from_slice(slice);
    Ok(u64::from_le_bytes(raw))
}

fn read_bytes32(mem: &[u8], offset: usize) -> Result<[u8; 32], WitnessError> {
    let end = offset
        .checked_add(32)
        .ok_or(WitnessError::SimulationFailed)?;
    let slice = mem.get(offset..end).ok_or(WitnessError::SimulationFailed)?;
    let mut raw = [0u8; 32];
    raw.copy_from_slice(slice);
    Ok(raw)
}

struct WitnessHostBridge<'a> {
    claim: &'a MatchClaim,
    inputs: &'a [u8],
    reported_hash: Option<u64>,
    reported_digest: Option<[u8; 32]>,
}

impl<'a> WitnessHostBridge<'a> {
    fn new(claim: &'a MatchClaim, inputs: &'a [u8]) -> Self {
        Self {
            claim,
            inputs,
            reported_hash: None,
            reported_digest: None,
        }
    }
}

impl HostHandler for WitnessHostBridge<'_> {
    fn call_host(
        &mut self,
        module: &str,
        name: &str,
        args: &[Val],
        memory: &mut [u8],
    ) -> Result<Option<Val>, GuestTrap> {
        if module != "witness" {
            return Err(GuestTrap::UnknownImport {
                module: module.into(),
                name: name.into(),
            });
        }
        match (name, args) {
            ("read_match_id", []) => Ok(Some(Val::I64(self.claim.match_id as i64))),
            ("read_seed", []) => Ok(Some(Val::I64(self.claim.seed as i64))),
            ("read_ticks", []) => Ok(Some(Val::I32(self.claim.ticks as i32))),
            ("inputs_len", []) => {
                let len = i32::try_from(self.inputs.len())
                    .map_err(|_| GuestTrap::OutOfBoundsMemory)?;
                Ok(Some(Val::I32(len)))
            }
            ("payload_len", []) => {
                let len = i32::try_from(self.claim.payload.len())
                    .map_err(|_| GuestTrap::OutOfBoundsMemory)?;
                Ok(Some(Val::I32(len)))
            }
            ("read_input_byte", [Val::I32(idx)]) => {
                let i = usize::try_from(*idx).map_err(|_| GuestTrap::OutOfBoundsMemory)?;
                let b = *self.inputs.get(i).ok_or(GuestTrap::OutOfBoundsMemory)?;
                Ok(Some(Val::I32(i32::from(b))))
            }
            ("read_payload_byte", [Val::I32(idx)]) => {
                let i = usize::try_from(*idx).map_err(|_| GuestTrap::OutOfBoundsMemory)?;
                let b = *self
                    .claim
                    .payload
                    .get(i)
                    .ok_or(GuestTrap::OutOfBoundsMemory)?;
                Ok(Some(Val::I32(i32::from(b))))
            }
            ("report_hash", [Val::I64(hash)]) => {
                self.reported_hash = Some(*hash as u64);
                Ok(None)
            }
            ("report_digest", [Val::I32(ptr)]) => {
                let start = usize::try_from(*ptr).map_err(|_| GuestTrap::OutOfBoundsMemory)?;
                let end = start.checked_add(32).ok_or(GuestTrap::OutOfBoundsMemory)?;
                let slice = memory
                    .get(start..end)
                    .ok_or(GuestTrap::OutOfBoundsMemory)?;
                let mut out = [0u8; 32];
                out.copy_from_slice(slice);
                self.reported_digest = Some(out);
                Ok(None)
            }
            _ => Err(GuestTrap::UnknownImport {
                module: module.into(),
                name: name.into(),
            }),
        }
    }
}

impl MatchWitnessRunner {
    /// Computes the deterministic domain-separated SHA-256 reward commitment binding
    /// every claim metadata field, `final_state_hash`, payload length, and payload bytes.
    pub fn compute_reward_digest(
        match_id: u64,
        seed: u64,
        ticks: u32,
        final_state_hash: u64,
        payload: &[u8],
    ) -> [u8; 32] {
        let mut buf = Vec::with_capacity(REWARD_DIGEST_DOMAIN.len() + 36 + payload.len());
        buf.extend_from_slice(REWARD_DIGEST_DOMAIN);
        buf.extend_from_slice(&match_id.to_le_bytes());
        buf.extend_from_slice(&seed.to_le_bytes());
        buf.extend_from_slice(&ticks.to_le_bytes());
        buf.extend_from_slice(&final_state_hash.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        buf.extend_from_slice(payload);
        ModuleDigest::compute_sha256(&buf).0
    }

    pub fn verify_with_simulator<S: WitnessSimulator>(
        sim: &mut S,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        let (computed_state_hash, computed_reward_digest) =
            sim.replay_ticks(claim.seed, inputs, claim.ticks)?;
        verify_claim_values(claim, computed_state_hash, computed_reward_digest, 0)
    }

    /// Replays `inputs` via `sim` and binds `claim.payload` + metadata into the
    /// canonical SHA-256 reward commitment computed over the replayed state hash.
    pub fn verify_committed_claim<S: WitnessSimulator>(
        sim: &mut S,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        let (computed_state_hash, _raw_digest) =
            sim.replay_ticks(claim.seed, inputs, claim.ticks)?;
        let computed_reward_digest = Self::compute_reward_digest(
            claim.match_id,
            claim.seed,
            claim.ticks,
            computed_state_hash,
            &claim.payload,
        );
        verify_claim_values(claim, computed_state_hash, computed_reward_digest, 0)
    }

    /// Verifies `claim` by executing an allow-listed, fuel-metered `.wasm` guest.
    ///
    /// Supports two exported function signatures for `export_name`:
    /// - `(ctx_ptr: i32) -> i32`: reads the 80-byte header, `inputs`, and `payload`
    ///   staged in linear memory, writes `out_state_hash` (and optionally `out_reward_digest`)
    ///   to `out_ptr`, and returns [`WITNESS_STATUS_COMMITTED`], [`WITNESS_STATUS_FULL_DIGEST`],
    ///   or [`WITNESS_STATUS_REJECT`].
    /// - `(seed: i64, ticks: i32, inputs_ptr: i32, inputs_len: i32) -> i64`: returns the
    ///   computed state hash directly; the host derives the SHA-256 reward commitment.
    pub fn verify_with_wasm_guest(
        wasm_bytes: &[u8],
        allow_list: Option<&SignedModuleAllowList>,
        export_name: &str,
        fuel_budget: u64,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        if let Some(list) = allow_list {
            let digest = ModuleDigest::compute_sha256(wasm_bytes);
            if !list.contains(&digest) {
                return Err(WitnessError::UntrustedModule(
                    SignedGuestError::DigestNotAllowed(digest),
                ));
            }
        }

        let module = Module::decode(wasm_bytes).map_err(WitnessError::InvalidModule)?;
        let func_idx = module
            .exported_func(export_name)
            .ok_or(WitnessError::SimulationFailed)?;
        let func_ty = module
            .func_type(func_idx)
            .ok_or(WitnessError::SimulationFailed)?
            .clone();

        let mut instance =
            GuestInstance::instantiate(module, fuel_budget).map_err(WitnessError::InvalidModule)?;
        let mut host = WitnessHostBridge::new(claim, inputs);

        if instance.module().start.is_some() {
            instance.run_start(&mut host).map_err(map_trap)?;
        }

        let is_ctx_abi = func_ty.params.as_slice() == [ValType::I32]
            && func_ty.results.as_slice() == [ValType::I32];
        let is_hash_abi = func_ty.params.as_slice()
            == [ValType::I64, ValType::I32, ValType::I32, ValType::I32]
            && func_ty.results.as_slice() == [ValType::I64];

        if is_ctx_abi {
            let staged = stage_context_memory(&mut instance, claim, inputs)?;
            let out = instance
                .invoke(export_name, &[Val::I32(staged.ctx_ptr as i32)], &mut host)
                .map_err(map_trap)?;
            let status = out
                .first()
                .and_then(|v| v.as_i32())
                .ok_or(WitnessError::SimulationFailed)?;
            let fuel_consumed = instance.fuel_consumed();
            let mem = instance.memory();

            match status {
                WITNESS_STATUS_COMMITTED => {
                    let computed_hash = match host.reported_hash {
                        Some(h) => h,
                        None => read_u64_le(mem, staged.out_ptr)?,
                    };
                    let computed_digest = Self::compute_reward_digest(
                        claim.match_id,
                        claim.seed,
                        claim.ticks,
                        computed_hash,
                        &claim.payload,
                    );
                    verify_claim_values(claim, computed_hash, computed_digest, fuel_consumed)
                }
                WITNESS_STATUS_FULL_DIGEST => {
                    let computed_hash = match host.reported_hash {
                        Some(h) => h,
                        None => read_u64_le(mem, staged.out_ptr)?,
                    };
                    let computed_digest = match host.reported_digest {
                        Some(d) => d,
                        None => read_bytes32(mem, staged.out_ptr + 8)?,
                    };
                    verify_claim_values(claim, computed_hash, computed_digest, fuel_consumed)
                }
                WITNESS_STATUS_REJECT => {
                    let computed_hash = match host.reported_hash {
                        Some(h) => h,
                        None => read_u64_le(mem, staged.out_ptr)?,
                    };
                    let computed_digest = match host.reported_digest {
                        Some(d) => d,
                        None => Self::compute_reward_digest(
                            claim.match_id,
                            claim.seed,
                            claim.ticks,
                            computed_hash,
                            &claim.payload,
                        ),
                    };
                    Err(WitnessError::ClaimMismatch {
                        expected_hash: computed_hash,
                        claimed_hash: claim.final_state_hash,
                        expected_digest: computed_digest,
                        claimed_digest: claim.reward_digest,
                    })
                }
                _ => Err(WitnessError::SimulationFailed),
            }
        } else if is_hash_abi {
            let (inputs_ptr, inputs_len) = if instance.memory().is_empty() && inputs.is_empty() {
                (0usize, 0usize)
            } else {
                let staged = stage_context_memory(&mut instance, claim, inputs)?;
                (staged.inputs_ptr, inputs.len())
            };
            let out = instance
                .invoke(
                    export_name,
                    &[
                        Val::I64(claim.seed as i64),
                        Val::I32(claim.ticks as i32),
                        Val::I32(inputs_ptr as i32),
                        Val::I32(inputs_len as i32),
                    ],
                    &mut host,
                )
                .map_err(map_trap)?;
            let computed_hash = out
                .first()
                .and_then(|v| v.as_i64())
                .ok_or(WitnessError::SimulationFailed)? as u64;
            let fuel_consumed = instance.fuel_consumed();
            let computed_digest = Self::compute_reward_digest(
                claim.match_id,
                claim.seed,
                claim.ticks,
                computed_hash,
                &claim.payload,
            );
            verify_claim_values(claim, computed_hash, computed_digest, fuel_consumed)
        } else {
            Err(WitnessError::SimulationFailed)
        }
    }
}
