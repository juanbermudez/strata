use strata_guest::op::*;
use strata_guest::witness::{
    WITNESS_STATUS_COMMITTED, WITNESS_STATUS_FULL_DIGEST, WITNESS_STATUS_REJECT,
};
use strata_guest::{
    BlockType, Code, GuestError, MatchClaim, MatchWitnessRunner, ModuleDigest, SignedGuestError,
    SignedModuleAllowList, ValType, WasmBuilder, WitnessError, WitnessSimulator,
};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

fn fnv1a_step(state: u64, byte: u8) -> u64 {
    (state ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
}

fn reference_replay_hash(seed: u64, inputs: &[u8], ticks: u32) -> u64 {
    let mut acc = FNV_OFFSET ^ seed;
    for b in ticks.to_le_bytes() {
        acc = fnv1a_step(acc, b);
    }
    let steps = ticks.min(256);
    for t in 0..steps {
        acc = (acc ^ u64::from(t)).wrapping_mul(FNV_PRIME);
        if !inputs.is_empty() {
            let b = inputs[(t as usize) % inputs.len()];
            acc = fnv1a_step(acc, b);
        }
    }
    for &b in inputs {
        acc = fnv1a_step(acc, b);
    }
    acc
}

fn reference_wasm_ctx_hash(seed: u64, ticks: u32, inputs: &[u8], payload: &[u8]) -> u64 {
    let mut acc = FNV_OFFSET ^ seed ^ u64::from(ticks);
    for &b in inputs {
        acc = fnv1a_step(acc, b);
    }
    for &b in payload {
        acc = fnv1a_step(acc, b);
    }
    acc
}

struct FnvSimulator {
    match_id: u64,
    payload: Vec<u8>,
    fail: bool,
}

impl WitnessSimulator for FnvSimulator {
    fn replay_ticks(
        &mut self,
        seed: u64,
        inputs: &[u8],
        ticks: u32,
    ) -> Result<(u64, [u8; 32]), WitnessError> {
        if self.fail {
            return Err(WitnessError::SimulationFailed);
        }
        let hash = reference_replay_hash(seed, inputs, ticks);
        let digest = MatchWitnessRunner::compute_reward_digest(
            self.match_id,
            seed,
            ticks,
            hash,
            &self.payload,
        );
        Ok((hash, digest))
    }
}

/// Builds a `(ctx_ptr: i32) -> i32` `.wasm` witness guest that loops over both
/// `inputs` and `payload` in linear memory, computes the 64-bit FNV-1a state hash,
/// writes it to `out_ptr`, and returns `WITNESS_STATUS_COMMITTED`.
fn build_ctx_fnv_witness_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));

    // params: 0 = ctx_ptr: i32
    // locals: 1 = acc: i64, 2 = ptr: i32, 3 = end: i32, 4 = out_ptr: i32
    let mut c = Code::new();

    // acc = FNV_OFFSET ^ load_u64(ctx + 8) ^ extend_u(load_u32(ctx + 16))
    c.i64_const(FNV_OFFSET as i64)
        .local_get(0)
        .mem(I64_LOAD, 8)
        .op(I64_XOR)
        .local_get(0)
        .mem(I64_LOAD32_U, 16)
        .op(I64_XOR)
        .local_set(1);

    // Loop over inputs: ptr = load_u32(ctx + 20), end = ptr + load_u32(ctx + 24)
    c.local_get(0)
        .mem(I32_LOAD, 20)
        .local_tee(2)
        .local_get(0)
        .mem(I32_LOAD, 24)
        .op(I32_ADD)
        .local_set(3);

    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .local_get(3)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(1)
        .local_get(2)
        .mem(I64_LOAD8_U, 0)
        .op(I64_XOR)
        .i64_const(FNV_PRIME as i64)
        .op(I64_MUL)
        .local_set(1)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    // Loop over payload: ptr = load_u32(ctx + 28), end = ptr + load_u32(ctx + 32)
    c.local_get(0)
        .mem(I32_LOAD, 28)
        .local_tee(2)
        .local_get(0)
        .mem(I32_LOAD, 32)
        .op(I32_ADD)
        .local_set(3);

    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .local_get(3)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(1)
        .local_get(2)
        .mem(I64_LOAD8_U, 0)
        .op(I64_XOR)
        .i64_const(FNV_PRIME as i64)
        .op(I64_MUL)
        .local_set(1)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    // Store acc to out_ptr = load_u32(ctx + 36)
    c.local_get(0)
        .mem(I32_LOAD, 36)
        .local_tee(4)
        .local_get(1)
        .mem(I64_STORE, 0);

    c.i32_const(WITNESS_STATUS_COMMITTED);

    let f = b.func(
        &[ValType::I32],
        &[ValType::I32],
        &[ValType::I64, ValType::I32, ValType::I32, ValType::I32],
        &c,
    );
    b.export_func("verify_match", f);
    b.build()
}

/// Builds a `(seed: i64, ticks: i32, inputs_ptr: i32, inputs_len: i32) -> i64` guest.
fn build_hash_abi_witness_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));

    // params: 0 = seed: i64, 1 = ticks: i32, 2 = ptr: i32, 3 = len: i32
    // locals: 4 = acc: i64, 5 = end: i32
    let mut c = Code::new();
    c.i64_const(FNV_OFFSET as i64)
        .local_get(0)
        .op(I64_XOR)
        .local_get(1)
        .op(I64_EXTEND_I32_U)
        .op(I64_XOR)
        .local_set(4);

    c.local_get(2)
        .local_get(3)
        .op(I32_ADD)
        .local_set(5);

    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .local_get(5)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(4)
        .local_get(2)
        .mem(I64_LOAD8_U, 0)
        .op(I64_XOR)
        .i64_const(FNV_PRIME as i64)
        .op(I64_MUL)
        .local_set(4)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    c.local_get(4);

    let f = b.func(
        &[ValType::I64, ValType::I32, ValType::I32, ValType::I32],
        &[ValType::I64],
        &[ValType::I64, ValType::I32],
        &c,
    );
    b.export_func("replay_hash", f);
    b.build()
}

/// Builds a guest that uses the `"witness"` host bridge imports and reports hash via host call.
fn build_host_bridge_witness_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));

    let f_seed = b.import_func("witness", "read_seed", &[], &[ValType::I64]);
    let f_ticks = b.import_func("witness", "read_ticks", &[], &[ValType::I32]);
    let f_in_len = b.import_func("witness", "inputs_len", &[], &[ValType::I32]);
    let f_in_byte = b.import_func("witness", "read_input_byte", &[ValType::I32], &[ValType::I32]);
    let f_pay_len = b.import_func("witness", "payload_len", &[], &[ValType::I32]);
    let f_pay_byte =
        b.import_func("witness", "read_payload_byte", &[ValType::I32], &[ValType::I32]);
    let f_report = b.import_func("witness", "report_hash", &[ValType::I64], &[]);

    // param: 0 = ctx_ptr: i32
    // locals: 1 = acc: i64, 2 = idx: i32, 3 = len: i32
    let mut c = Code::new();
    c.i64_const(FNV_OFFSET as i64)
        .call(f_seed)
        .op(I64_XOR)
        .call(f_ticks)
        .op(I64_EXTEND_I32_U)
        .op(I64_XOR)
        .local_set(1);

    c.i32_const(0).local_set(2).call(f_in_len).local_set(3);
    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .local_get(3)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(1)
        .local_get(2)
        .call(f_in_byte)
        .op(I64_EXTEND_I32_U)
        .op(I64_XOR)
        .i64_const(FNV_PRIME as i64)
        .op(I64_MUL)
        .local_set(1)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    c.i32_const(0).local_set(2).call(f_pay_len).local_set(3);
    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .local_get(3)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(1)
        .local_get(2)
        .call(f_pay_byte)
        .op(I64_EXTEND_I32_U)
        .op(I64_XOR)
        .i64_const(FNV_PRIME as i64)
        .op(I64_MUL)
        .local_set(1)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    c.local_get(1).call(f_report);
    c.i32_const(WITNESS_STATUS_COMMITTED);

    let f = b.func(
        &[ValType::I32],
        &[ValType::I32],
        &[ValType::I64, ValType::I32, ValType::I32],
        &c,
    );
    b.export_func("verify_bridge", f);
    b.build()
}

fn build_reject_guest_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));
    let mut c = Code::new();
    // Copy claimed hash into out_ptr so hash matches, then explicitly return REJECT (0).
    c.local_get(0)
        .mem(I32_LOAD, 36)
        .local_get(0)
        .mem(I64_LOAD, 40)
        .mem(I64_STORE, 0)
        .i32_const(WITNESS_STATUS_REJECT);
    let f = b.func(&[ValType::I32], &[ValType::I32], &[], &c);
    b.export_func("reject_always", f);
    b.build()
}

fn build_full_digest_guest_wasm(expected_hash: u64, expected_digest: [u8; 32]) -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));
    b.data(0, &expected_digest);

    // param: 0 = ctx_ptr: i32
    // locals: 1 = out_ptr: i32, 2 = i: i32
    let mut c = Code::new();
    c.local_get(0)
        .mem(I32_LOAD, 36)
        .local_tee(1)
        .i64_const(expected_hash as i64)
        .mem(I64_STORE, 0);

    c.i32_const(0).local_set(2);
    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(2)
        .i32_const(32)
        .op(I32_GE_U)
        .br_if(1)
        .local_get(1)
        .i32_const(8)
        .op(I32_ADD)
        .local_get(2)
        .op(I32_ADD)
        .local_get(2)
        .mem(I32_LOAD8_U, 0)
        .mem(I32_STORE8, 0)
        .local_get(2)
        .i32_const(1)
        .op(I32_ADD)
        .local_set(2)
        .br(0)
        .end()
        .end();

    c.i32_const(WITNESS_STATUS_FULL_DIGEST);
    let f = b.func(
        &[ValType::I32],
        &[ValType::I32],
        &[ValType::I32, ValType::I32],
        &c,
    );
    b.export_func("verify_full", f);
    b.build()
}

#[test]
fn valid_claim_passes_simulator_and_committed_verification() {
    let match_id = 0x1020_3040_5060_7080u64;
    let seed = 0xfeed_face_cafe_beefu64;
    let ticks = 128u32;
    let inputs = b"tick-inputs-deterministic-stream-v1";
    let payload = b"tier=gold;payout=4200;rank=1".to_vec();

    let final_state_hash = reference_replay_hash(seed, inputs, ticks);
    let reward_digest = MatchWitnessRunner::compute_reward_digest(
        match_id,
        seed,
        ticks,
        final_state_hash,
        &payload,
    );

    let claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash,
        reward_digest,
        payload: payload.clone(),
    };

    let mut sim = FnvSimulator {
        match_id,
        payload,
        fail: false,
    };

    let report_sim = MatchWitnessRunner::verify_with_simulator(&mut sim, &claim, inputs)
        .expect("simulator verification passes");
    assert!(report_sim.verified);
    assert_eq!(report_sim.match_id, match_id);
    assert_eq!(report_sim.ticks_replayed, ticks);
    assert_eq!(report_sim.computed_state_hash, final_state_hash);
    assert_eq!(report_sim.computed_reward_digest, reward_digest);
    assert_eq!(report_sim.fuel_consumed, 0);

    let report_committed = MatchWitnessRunner::verify_committed_claim(&mut sim, &claim, inputs)
        .expect("committed claim verification passes");
    assert_eq!(report_committed, report_sim);

    sim.fail = true;
    assert_eq!(
        MatchWitnessRunner::verify_with_simulator(&mut sim, &claim, inputs),
        Err(WitnessError::SimulationFailed)
    );
    assert_eq!(
        MatchWitnessRunner::verify_committed_claim(&mut sim, &claim, inputs),
        Err(WitnessError::SimulationFailed)
    );
}

#[test]
fn every_single_bit_flip_in_hash_digest_payload_and_metadata_is_rejected() {
    let match_id = 0x9988_7766_5544_3322u64;
    let seed = 0x0123_4567_89ab_cdefu64;
    let ticks = 64u32;
    let inputs = b"audit-replay-inputs-0123456789";
    let payload = b"reward-ledger-entry:seat=3,credits=9001,bonus=77".to_vec();

    let final_state_hash = reference_replay_hash(seed, inputs, ticks);
    let reward_digest = MatchWitnessRunner::compute_reward_digest(
        match_id,
        seed,
        ticks,
        final_state_hash,
        &payload,
    );

    let base_claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash,
        reward_digest,
        payload: payload.clone(),
    };

    let mut sim = FnvSimulator {
        match_id,
        payload: payload.clone(),
        fail: false,
    };

    assert!(MatchWitnessRunner::verify_with_simulator(&mut sim, &base_claim, inputs).is_ok());
    assert!(MatchWitnessRunner::verify_committed_claim(&mut sim, &base_claim, inputs).is_ok());

    let mut false_accepts = 0usize;

    for bit in 0..64u32 {
        let mut mutated = base_claim.clone();
        mutated.final_state_hash ^= 1u64 << bit;
        if MatchWitnessRunner::verify_with_simulator(&mut sim, &mutated, inputs).is_ok() {
            false_accepts += 1;
        }
        if MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated, inputs).is_ok() {
            false_accepts += 1;
        }
    }

    for byte_idx in 0..32usize {
        for bit in 0..8u8 {
            let mut mutated = base_claim.clone();
            mutated.reward_digest[byte_idx] ^= 1u8 << bit;
            if MatchWitnessRunner::verify_with_simulator(&mut sim, &mutated, inputs).is_ok() {
                false_accepts += 1;
            }
            if MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated, inputs).is_ok() {
                false_accepts += 1;
            }
        }
    }

    for byte_idx in 0..payload.len() {
        for bit in 0..8u8 {
            let mut mutated = base_claim.clone();
            mutated.payload[byte_idx] ^= 1u8 << bit;
            match MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated, inputs) {
                Err(WitnessError::ClaimMismatch { .. }) => {}
                _ => false_accepts += 1,
            }
        }
    }

    for bit in 0..64u32 {
        let mut mutated_id = base_claim.clone();
        mutated_id.match_id ^= 1u64 << bit;
        if MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated_id, inputs).is_ok() {
            false_accepts += 1;
        }

        let mut mutated_seed = base_claim.clone();
        mutated_seed.seed ^= 1u64 << bit;
        if MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated_seed, inputs).is_ok() {
            false_accepts += 1;
        }
    }
    for bit in 0..32u32 {
        let mut mutated_ticks = base_claim.clone();
        mutated_ticks.ticks ^= 1u32 << bit;
        if MatchWitnessRunner::verify_committed_claim(&mut sim, &mutated_ticks, inputs).is_ok() {
            false_accepts += 1;
        }
    }

    assert_eq!(false_accepts, 0);
}

#[test]
fn wasm_ctx_guest_verifies_linear_memory_inputs_and_payload_and_tracks_fuel() {
    let wasm = build_ctx_fnv_witness_wasm();
    let digest = ModuleDigest::compute_sha256(&wasm);
    let mut allow = SignedModuleAllowList::new();
    allow.allow(digest);

    let match_id = 77_001u64;
    let seed = 0xdead_beef_1234_5678u64;
    let ticks = 240u32;
    let inputs = b"frame0:left;frame1:fire;frame2:boost";
    let payload = b"winner=seat0;score=1500".to_vec();

    let computed_hash = reference_wasm_ctx_hash(seed, ticks, inputs, &payload);
    let reward_digest = MatchWitnessRunner::compute_reward_digest(
        match_id,
        seed,
        ticks,
        computed_hash,
        &payload,
    );

    let claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash: computed_hash,
        reward_digest,
        payload: payload.clone(),
    };

    let report_a = MatchWitnessRunner::verify_with_wasm_guest(
        &wasm,
        Some(&allow),
        "verify_match",
        10_000,
        &claim,
        inputs,
    )
    .expect("valid wasm witness passes");

    assert!(report_a.verified);
    assert_eq!(report_a.match_id, match_id);
    assert_eq!(report_a.ticks_replayed, ticks);
    assert_eq!(report_a.computed_state_hash, computed_hash);
    assert_eq!(report_a.computed_reward_digest, reward_digest);
    assert!(report_a.fuel_consumed > 0);
    assert!(report_a.fuel_consumed < 10_000);

    let report_b = MatchWitnessRunner::verify_with_wasm_guest(
        &wasm,
        None,
        "verify_match",
        10_000,
        &claim,
        inputs,
    )
    .expect("determinism replay passes");
    assert_eq!(report_a, report_b);

    let exact_ok = MatchWitnessRunner::verify_with_wasm_guest(
        &wasm,
        Some(&allow),
        "verify_match",
        report_a.fuel_consumed,
        &claim,
        inputs,
    )
    .expect("exact fuel budget succeeds");
    assert_eq!(exact_ok.fuel_consumed, report_a.fuel_consumed);

    let under_budget = MatchWitnessRunner::verify_with_wasm_guest(
        &wasm,
        Some(&allow),
        "verify_match",
        report_a.fuel_consumed - 1,
        &claim,
        inputs,
    );
    assert_eq!(under_budget, Err(WitnessError::FuelExhausted));

    let mut bad_payload = claim.clone();
    bad_payload.payload[0] ^= 0x01;
    assert!(matches!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "verify_match",
            10_000,
            &bad_payload,
            inputs,
        ),
        Err(WitnessError::ClaimMismatch { .. })
    ));

    let mut bad_inputs = inputs.to_vec();
    bad_inputs[inputs.len() - 1] ^= 0x80;
    assert!(matches!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "verify_match",
            10_000,
            &claim,
            &bad_inputs,
        ),
        Err(WitnessError::ClaimMismatch { .. })
    ));

    let mut bad_hash = claim.clone();
    bad_hash.final_state_hash ^= 1u64 << 37;
    assert!(matches!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "verify_match",
            10_000,
            &bad_hash,
            inputs,
        ),
        Err(WitnessError::ClaimMismatch { .. })
    ));

    let mut bad_digest = claim.clone();
    bad_digest.reward_digest[19] ^= 0x04;
    assert!(matches!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "verify_match",
            10_000,
            &bad_digest,
            inputs,
        ),
        Err(WitnessError::ClaimMismatch { .. })
    ));
}

#[test]
fn wasm_hash_abi_bridge_full_digest_and_reject_guests_work() {
    let match_id = 42u64;
    let seed = 0x55aa_55aa_1122_3344u64;
    let ticks = 16u32;
    let inputs = b"abcdef012345";
    let payload = b"ledger-payload".to_vec();

    let hash_wasm = build_hash_abi_witness_wasm();
    let expected_hash_abi = reference_wasm_ctx_hash(seed, ticks, inputs, &[]);
    let hash_claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash: expected_hash_abi,
        reward_digest: MatchWitnessRunner::compute_reward_digest(
            match_id,
            seed,
            ticks,
            expected_hash_abi,
            &payload,
        ),
        payload: payload.clone(),
    };
    let hash_report = MatchWitnessRunner::verify_with_wasm_guest(
        &hash_wasm,
        None,
        "replay_hash",
        5_000,
        &hash_claim,
        inputs,
    )
    .expect("hash ABI guest succeeds");
    assert!(hash_report.verified);
    assert!(hash_report.fuel_consumed > 0);

    let bridge_wasm = build_host_bridge_witness_wasm();
    let expected_bridge_hash = reference_wasm_ctx_hash(seed, ticks, inputs, &payload);
    let bridge_claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash: expected_bridge_hash,
        reward_digest: MatchWitnessRunner::compute_reward_digest(
            match_id,
            seed,
            ticks,
            expected_bridge_hash,
            &payload,
        ),
        payload: payload.clone(),
    };
    let bridge_report = MatchWitnessRunner::verify_with_wasm_guest(
        &bridge_wasm,
        None,
        "verify_bridge",
        10_000,
        &bridge_claim,
        inputs,
    )
    .expect("host bridge guest succeeds");
    assert!(bridge_report.verified);
    assert!(bridge_report.fuel_consumed > 0);

    let custom_digest = [0xABu8; 32];
    let full_wasm = build_full_digest_guest_wasm(expected_bridge_hash, custom_digest);
    let full_claim = MatchClaim {
        match_id,
        seed,
        ticks,
        final_state_hash: expected_bridge_hash,
        reward_digest: custom_digest,
        payload: payload.clone(),
    };
    let full_report = MatchWitnessRunner::verify_with_wasm_guest(
        &full_wasm,
        None,
        "verify_full",
        10_000,
        &full_claim,
        inputs,
    )
    .expect("full digest guest succeeds");
    assert!(full_report.verified);
    assert_eq!(full_report.computed_reward_digest, custom_digest);

    let reject_wasm = build_reject_guest_wasm();
    assert!(matches!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &reject_wasm,
            None,
            "reject_always",
            1_000,
            &bridge_claim,
            inputs,
        ),
        Err(WitnessError::ClaimMismatch { .. })
    ));
}

#[test]
fn untrusted_malformed_and_missing_export_modules_are_rejected() {
    let wasm = build_ctx_fnv_witness_wasm();
    let digest = ModuleDigest::compute_sha256(&wasm);
    let empty_allow = SignedModuleAllowList::new();

    let claim = MatchClaim {
        match_id: 1,
        seed: 2,
        ticks: 3,
        final_state_hash: 0,
        reward_digest: [0u8; 32],
        payload: Vec::new(),
    };

    assert_eq!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&empty_allow),
            "verify_match",
            10_000,
            &claim,
            b"in",
        ),
        Err(WitnessError::UntrustedModule(
            SignedGuestError::DigestNotAllowed(digest)
        ))
    );

    assert_eq!(
        MatchWitnessRunner::verify_with_wasm_guest(
            b"not-wasm",
            None,
            "verify_match",
            10_000,
            &claim,
            b"in",
        ),
        Err(WitnessError::InvalidModule(GuestError::BadMagic))
    );

    let mut allow = SignedModuleAllowList::new();
    allow.allow(digest);
    assert_eq!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "does_not_exist",
            10_000,
            &claim,
            b"in",
        ),
        Err(WitnessError::SimulationFailed)
    );

    let huge_inputs = vec![0x5Au8; 70_000];
    assert_eq!(
        MatchWitnessRunner::verify_with_wasm_guest(
            &wasm,
            Some(&allow),
            "verify_match",
            10_000,
            &claim,
            &huge_inputs,
        ),
        Err(WitnessError::SimulationFailed)
    );
}
