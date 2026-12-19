use strata_guest::op::*;
use strata_guest::{
    BlockType, Code, GuestBayManager, GuestTrap, ModuleDigest, NoHost, SignedGuestError,
    SignedModuleAllowList, Val, ValType, WasmBuilder, MAX_GUEST_BAY_SLOTS,
};

fn add_const_wasm(k: i32) -> Vec<u8> {
    let mut b = WasmBuilder::new();
    let mut c = Code::new();
    c.local_get(0).i32_const(k).op(I32_ADD);
    let f = b.func(&[ValType::I32], &[ValType::I32], &[], &c);
    b.export_func("run", f);
    b.build()
}

fn spin_loop_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    let mut c = Code::new();
    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(0)
        .op(I32_EQZ)
        .br_if(1)
        .local_get(0)
        .i32_const(1)
        .op(I32_SUB)
        .local_set(0)
        .br(0)
        .end()
        .end()
        .local_get(0);
    let f = b.func(&[ValType::I32], &[ValType::I32], &[], &c);
    b.export_func("spin", f);
    b.build()
}

#[test]
fn sha256_nist_fips_180_4_vectors_and_hex() {
    let vectors = [
        (
            b"".as_slice(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc".as_slice(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".as_slice(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu".as_slice(),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
        ),
    ];

    for (input, expected_hex) in vectors {
        let digest = ModuleDigest::compute_sha256(input);
        assert_eq!(digest.to_hex(), expected_hex);
        let parsed = ModuleDigest::from_hex(expected_hex).expect("valid hex");
        assert_eq!(digest, parsed);
        assert!(digest.ct_eq(&parsed));

        let upper = expected_hex.to_ascii_uppercase();
        assert_eq!(ModuleDigest::from_hex(&upper), Some(digest));
    }

    assert!(ModuleDigest::from_hex("").is_none());
    assert!(ModuleDigest::from_hex("e3b0c442").is_none());
    assert!(ModuleDigest::from_hex(
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
    )
    .is_none());

    let d0 = ModuleDigest::compute_sha256(b"a");
    let d1 = ModuleDigest::compute_sha256(b"b");
    assert!(!d0.ct_eq(&d1));
}

#[test]
fn allow_list_admits_exact_digest_and_rejects_tampered_unlisted_or_revoked() {
    let wasm = add_const_wasm(10);
    let unlisted_wasm = add_const_wasm(20);
    let digest = ModuleDigest::compute_sha256(&wasm);

    let mut allow = SignedModuleAllowList::new();
    assert!(allow.is_empty());
    assert_eq!(allow.len(), 0);

    assert_eq!(
        allow.verify_and_decode(&wasm).unwrap_err(),
        SignedGuestError::DigestNotAllowed(digest)
    );

    let garbage = b"not a valid wasm header";
    let garbage_digest = ModuleDigest::compute_sha256(garbage);
    assert_eq!(
        allow.verify_and_decode(garbage).unwrap_err(),
        SignedGuestError::DigestNotAllowed(garbage_digest)
    );

    allow.allow(digest);
    assert!(!allow.is_empty());
    assert_eq!(allow.len(), 1);
    assert!(allow.contains(&digest));

    let (verified_digest, _module) = allow.verify_and_decode(&wasm).expect("admitted");
    assert_eq!(verified_digest, digest);

    let mut tampered = wasm.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    let tampered_digest = ModuleDigest::compute_sha256(&tampered);
    assert_ne!(tampered_digest, digest);
    assert_eq!(
        allow.verify_and_decode(&tampered).unwrap_err(),
        SignedGuestError::DigestNotAllowed(tampered_digest)
    );

    let unlisted_digest = ModuleDigest::compute_sha256(&unlisted_wasm);
    assert_eq!(
        allow.verify_and_decode(&unlisted_wasm).unwrap_err(),
        SignedGuestError::DigestNotAllowed(unlisted_digest)
    );

    assert!(allow.revoke(&digest));
    assert!(!allow.revoke(&digest));
    assert!(allow.is_empty());
    assert!(!allow.contains(&digest));
    assert_eq!(
        allow.verify_and_decode(&wasm).unwrap_err(),
        SignedGuestError::DigestNotAllowed(digest)
    );
}

#[test]
fn three_bay_slots_load_hotswap_invoke_unload_and_bound_check() {
    assert_eq!(MAX_GUEST_BAY_SLOTS, 3);

    let w0 = add_const_wasm(1);
    let w1 = add_const_wasm(10);
    let w2 = add_const_wasm(100);
    let w_swap = add_const_wasm(500);
    let w_unlisted = add_const_wasm(999);

    let d0 = ModuleDigest::compute_sha256(&w0);
    let d1 = ModuleDigest::compute_sha256(&w1);
    let d2 = ModuleDigest::compute_sha256(&w2);
    let d_swap = ModuleDigest::compute_sha256(&w_swap);

    let mut allow = SignedModuleAllowList::new();
    allow.allow(d0);
    allow.allow(d1);
    allow.allow(d2);
    allow.allow(d_swap);

    let mut bays = GuestBayManager::new();
    assert!(bays.loaded_slots().is_empty());
    assert_eq!(
        bays.call_slot(0, "run", &[Val::I32(5)], &mut NoHost),
        Err(SignedGuestError::EmptyBaySlot { slot: 0 })
    );
    assert_eq!(
        bays.load_slot(3, &allow, &w0, 1000),
        Err(SignedGuestError::InvalidBaySlot { slot: 3, max: 3 })
    );
    assert_eq!(
        bays.unload_slot(3),
        Err(SignedGuestError::InvalidBaySlot { slot: 3, max: 3 })
    );
    assert_eq!(
        bays.call_slot(3, "run", &[Val::I32(5)], &mut NoHost),
        Err(SignedGuestError::InvalidBaySlot { slot: 3, max: 3 })
    );

    assert_eq!(bays.load_slot(0, &allow, &w0, 1000).unwrap(), d0);
    assert_eq!(bays.load_slot(1, &allow, &w1, 1000).unwrap(), d1);
    assert_eq!(bays.load_slot(2, &allow, &w2, 1000).unwrap(), d2);
    assert_eq!(bays.loaded_slots(), vec![(0, d0), (1, d1), (2, d2)]);
    assert_eq!(bays.slot_digest(0), Some(d0));
    assert_eq!(bays.slot_digest(1), Some(d1));
    assert_eq!(bays.slot_digest(2), Some(d2));
    assert_eq!(bays.slot_digest(3), None);

    assert_eq!(
        bays.call_slot(0, "run", &[Val::I32(7)], &mut NoHost)
            .unwrap(),
        vec![Val::I32(8)]
    );
    assert_eq!(
        bays.call_slot(1, "run", &[Val::I32(7)], &mut NoHost)
            .unwrap(),
        vec![Val::I32(17)]
    );
    assert_eq!(
        bays.call_slot(2, "run", &[Val::I32(7)], &mut NoHost)
            .unwrap(),
        vec![Val::I32(107)]
    );
    assert!(bays.slot_fuel_remaining(0).unwrap() < 1000);

    let bad_err = bays.load_slot(1, &allow, &w_unlisted, 1000).unwrap_err();
    assert_eq!(
        bad_err,
        SignedGuestError::DigestNotAllowed(ModuleDigest::compute_sha256(&w_unlisted))
    );
    assert_eq!(bays.slot_digest(1), Some(d1));

    assert_eq!(bays.load_slot(1, &allow, &w_swap, 1000).unwrap(), d_swap);
    assert_eq!(bays.slot_digest(1), Some(d_swap));
    assert_eq!(
        bays.call_slot(1, "run", &[Val::I32(7)], &mut NoHost)
            .unwrap(),
        vec![Val::I32(507)]
    );

    assert!(bays.unload_slot(0).unwrap());
    assert!(!bays.unload_slot(0).unwrap());
    assert_eq!(bays.slot_digest(0), None);
    assert_eq!(bays.loaded_slots(), vec![(1, d_swap), (2, d2)]);
    assert_eq!(
        bays.call_slot(0, "run", &[Val::I32(7)], &mut NoHost),
        Err(SignedGuestError::EmptyBaySlot { slot: 0 })
    );
    assert_eq!(
        bays.call_slot(2, "run", &[Val::I32(3)], &mut NoHost)
            .unwrap(),
        vec![Val::I32(103)]
    );
}

#[test]
fn deterministic_fuel_exhaustion_trap_propagates_and_recovers() {
    let wasm = spin_loop_wasm();
    let digest = ModuleDigest::compute_sha256(&wasm);
    let mut allow = SignedModuleAllowList::new();
    allow.allow(digest);

    let mut bays_a = GuestBayManager::new();
    let mut bays_b = GuestBayManager::new();
    bays_a.load_slot(0, &allow, &wasm, 25).unwrap();
    bays_b.load_slot(0, &allow, &wasm, 25).unwrap();

    let err_a = bays_a
        .call_slot(0, "spin", &[Val::I32(100)], &mut NoHost)
        .unwrap_err();
    let err_b = bays_b
        .call_slot(0, "spin", &[Val::I32(100)], &mut NoHost)
        .unwrap_err();
    assert_eq!(err_a, SignedGuestError::Trap(GuestTrap::OutOfFuel));
    assert_eq!(err_b, SignedGuestError::Trap(GuestTrap::OutOfFuel));
    assert_eq!(bays_a.slot_fuel_remaining(0), Some(0));
    assert_eq!(bays_b.slot_fuel_remaining(0), Some(0));

    let out_a = bays_a
        .call_slot_with_fuel(0, "spin", &[Val::I32(4)], 500, &mut NoHost)
        .unwrap();
    let out_b = bays_b
        .call_slot_with_fuel(0, "spin", &[Val::I32(4)], 500, &mut NoHost)
        .unwrap();
    assert_eq!(out_a, vec![Val::I32(0)]);
    assert_eq!(out_b, vec![Val::I32(0)]);
    assert_eq!(bays_a.slot_fuel_remaining(0), bays_b.slot_fuel_remaining(0));
}
