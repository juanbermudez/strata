use alloc::vec::Vec;

use crate::error::GuestError;
use crate::signed::{SignedGuestError, SignedModuleAllowList};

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

impl MatchWitnessRunner {
    pub fn compute_reward_digest(
        match_id: u64,
        seed: u64,
        ticks: u32,
        final_state_hash: u64,
        payload: &[u8],
    ) -> [u8; 32] {
        let _ = (match_id, seed, ticks, final_state_hash, payload);
        [0u8; 32]
    }

    pub fn verify_with_simulator<S: WitnessSimulator>(
        sim: &mut S,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        let _ = (sim, claim, inputs);
        Err(WitnessError::SimulationFailed)
    }

    pub fn verify_committed_claim<S: WitnessSimulator>(
        sim: &mut S,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        let _ = (sim, claim, inputs);
        Err(WitnessError::SimulationFailed)
    }

    pub fn verify_with_wasm_guest(
        wasm_bytes: &[u8],
        allow_list: Option<&SignedModuleAllowList>,
        export_name: &str,
        fuel_budget: u64,
        claim: &MatchClaim,
        inputs: &[u8],
    ) -> Result<WitnessReport, WitnessError> {
        let _ = (wasm_bytes, allow_list, export_name, fuel_budget, claim, inputs);
        Err(WitnessError::SimulationFailed)
    }
}
