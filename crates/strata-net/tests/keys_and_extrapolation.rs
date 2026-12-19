use strata_net::codec4::{
    BodyPredictorState, BodyStateSample, Codec4Session, Codec4TickInput,
    MAX_EXTRAPOLATION_ACCEL_TICKS, MAX_EXTRAPOLATION_DISPLACEMENT_M, MAX_EXTRAPOLATION_SPEED_MPS,
    MAX_EXTRAPOLATION_TICKS,
};
use strata_net::crypto::{
    chacha20_xor_checked, ct_tag_eq_32, AeadCipher, ChaCha20Poly1305Cipher, CryptoError,
};
use strata_net::keys::{
    hmac_sha256, sha256, KeyScheduleError, RestartNonceGuard, SessionTicket, MAX_SAFE_PN,
    TICKET_VERSION, TICKET_WIRE_LEN,
};

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sha256_and_rfc4231_hmac_sha256_vectors() {
    assert_eq!(
        to_hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        to_hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    let key1 = [0x0bu8; 20];
    assert_eq!(
        to_hex(&hmac_sha256(&key1, b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );

    assert_eq!(
        to_hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );

    let key3 = [0xaau8; 20];
    let data3 = [0xddu8; 50];
    assert_eq!(
        to_hex(&hmac_sha256(&key3, &data3)),
        "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe"
    );

    let key4: Vec<u8> = (1u8..=25u8).collect();
    let data4 = [0xcdu8; 50];
    assert_eq!(
        to_hex(&hmac_sha256(&key4, &data4)),
        "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b"
    );

    let key6 = [0xaau8; 131];
    assert_eq!(
        to_hex(&hmac_sha256(
            &key6,
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn session_ticket_roundtrip_hex_tamper_expiry_and_epoch_key_separation() {
    let secret = [0x42u8; 32];
    let salt = [0x19u8; 16];
    let ticket = SessionTicket::issue(
        &secret,
        0x1122_3344_5566_7788,
        17,
        0xAABB_CCDD,
        1_700_000_000,
        1_700_000_600,
        3,
        salt,
        0x05,
    );

    assert_eq!(ticket.version, TICKET_VERSION);
    assert!(ct_tag_eq_32(&ticket.mac, &ticket.mac));
    assert_eq!(ticket.verify(&secret, 1_700_000_000), Ok(()));
    assert_eq!(ticket.verify(&secret, 1_700_000_599), Ok(()));
    assert_eq!(
        ticket.verify(&secret, 1_700_000_600),
        Err(KeyScheduleError::Expired)
    );
    assert_eq!(
        ticket.verify(&secret, 1_700_000_999),
        Err(KeyScheduleError::Expired)
    );

    let inverted_window = SessionTicket::issue(
        &secret,
        1,
        0,
        1,
        1_700_000_600,
        1_700_000_600,
        1,
        salt,
        0,
    );
    assert_eq!(
        inverted_window.verify(&secret, 1_700_000_000),
        Err(KeyScheduleError::Expired)
    );

    let wire = ticket.encode();
    assert_eq!(wire.len(), TICKET_WIRE_LEN);
    assert_eq!(wire[0], TICKET_VERSION);
    assert_eq!(
        u64::from_le_bytes(wire[1..9].try_into().unwrap()),
        ticket.room_id
    );
    assert_eq!(
        u16::from_le_bytes(wire[9..11].try_into().unwrap()),
        ticket.seat_id
    );
    assert_eq!(
        u32::from_le_bytes(wire[11..15].try_into().unwrap()),
        ticket.conn_id
    );
    assert_eq!(
        u64::from_le_bytes(wire[15..23].try_into().unwrap()),
        ticket.issued_at_s
    );
    assert_eq!(
        u64::from_le_bytes(wire[23..31].try_into().unwrap()),
        ticket.expires_at_s
    );
    assert_eq!(
        u32::from_le_bytes(wire[31..35].try_into().unwrap()),
        ticket.restart_epoch
    );
    assert_eq!(&wire[35..51], &salt);
    assert_eq!(wire[51], 0x05);
    assert_eq!(&wire[52..84], &ticket.mac);

    let decoded = SessionTicket::decode(&wire).expect("decode wire");
    assert_eq!(decoded, ticket);
    assert_eq!(
        SessionTicket::decode(&wire[..TICKET_WIRE_LEN - 1]),
        Err(KeyScheduleError::Truncated)
    );

    let hex_str = ticket.encode_hex();
    assert_eq!(hex_str.len(), 168);
    assert!(hex_str.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(SessionTicket::decode_hex(&hex_str), Ok(ticket));
    assert_eq!(
        SessionTicket::decode_hex(&hex_str.to_ascii_uppercase()),
        Ok(ticket)
    );
    assert_eq!(
        SessionTicket::decode_hex(&hex_str[..166]),
        Err(KeyScheduleError::Truncated)
    );
    let mut bad_hex = hex_str.clone();
    bad_hex.replace_range(10..11, "g");
    assert_eq!(
        SessionTicket::decode_hex(&bad_hex),
        Err(KeyScheduleError::Truncated)
    );

    let mut bad_ver = ticket;
    bad_ver.version = 2;
    assert_eq!(
        bad_ver.verify(&secret, 1_700_000_100),
        Err(KeyScheduleError::BadVersion)
    );
    let mut bad_ver_wire = wire;
    bad_ver_wire[0] = 2;
    assert_eq!(
        SessionTicket::decode(&bad_ver_wire),
        Err(KeyScheduleError::BadVersion)
    );

    for byte_idx in 1..TICKET_WIRE_LEN {
        let mut tampered = wire;
        tampered[byte_idx] ^= 0x01;
        let parsed = SessionTicket::decode(&tampered).expect("tampered body still decodes");
        assert_eq!(
            parsed.verify(&secret, 1_700_000_100),
            Err(KeyScheduleError::BadMac),
            "tampered byte {byte_idx} must fail MAC verification"
        );
    }

    let mut wrong_secret = secret;
    wrong_secret[0] ^= 0x80;
    assert_eq!(
        ticket.verify(&wrong_secret, 1_700_000_100),
        Err(KeyScheduleError::BadMac)
    );

    let base_keys = ticket.derive_session_keys(&secret, 7);
    assert_ne!(base_keys.c2s, base_keys.s2c);
    assert_ne!(base_keys.c2s, base_keys.e2h);
    assert_ne!(base_keys.c2s, base_keys.h2e);
    assert_ne!(base_keys.s2c, base_keys.e2h);
    assert_ne!(base_keys.s2c, base_keys.h2e);
    assert_ne!(base_keys.e2h, base_keys.h2e);

    let mut diff_room = ticket;
    diff_room.room_id ^= 1;
    let mut diff_seat = ticket;
    diff_seat.seat_id ^= 1;
    let mut diff_conn = ticket;
    diff_conn.conn_id ^= 1;
    let mut diff_salt = ticket;
    diff_salt.salt[0] ^= 1;

    let variants = [
        diff_room.derive_session_keys(&secret, 7),
        diff_seat.derive_session_keys(&secret, 7),
        diff_conn.derive_session_keys(&secret, 7),
        diff_salt.derive_session_keys(&secret, 7),
        ticket.derive_session_keys(&secret, 8),
        ticket.derive_session_keys(&wrong_secret, 7),
    ];
    for variant in &variants {
        assert_ne!(variant.c2s, base_keys.c2s);
        assert_ne!(variant.s2c, base_keys.s2c);
        assert_ne!(variant.e2h, base_keys.e2h);
        assert_ne!(variant.h2e, base_keys.h2e);
    }
}

#[test]
fn restart_nonce_guard_enforces_monotonicity_epoch_regression_and_exhaustion() {
    let mut guard = RestartNonceGuard::new(5);
    assert_eq!(guard.epoch(), 5);
    assert_eq!(guard.peek_next_pn(), 1);
    assert_eq!(guard.allocate_pn(), Ok((5, 1)));
    assert_eq!(guard.allocate_pn(), Ok((5, 2)));
    assert_eq!(guard.peek_next_pn(), 3);

    assert_eq!(
        guard.advance_epoch(5),
        Err(KeyScheduleError::EpochRegression)
    );
    assert_eq!(
        guard.advance_epoch(4),
        Err(KeyScheduleError::EpochRegression)
    );
    assert_eq!(guard.epoch(), 5);
    assert_eq!(guard.peek_next_pn(), 3);

    assert_eq!(guard.advance_epoch(6), Ok(()));
    assert_eq!(guard.epoch(), 6);
    assert_eq!(guard.allocate_pn(), Ok((6, 1)));

    assert_eq!(
        RestartNonceGuard::from_state(6, 0),
        Err(KeyScheduleError::NonceExhausted)
    );
    assert_eq!(
        RestartNonceGuard::from_state(6, MAX_SAFE_PN + 1),
        Err(KeyScheduleError::NonceExhausted)
    );

    let mut near_end = RestartNonceGuard::from_state(6, MAX_SAFE_PN).expect("at max safe pn");
    assert_eq!(near_end.allocate_pn(), Ok((6, MAX_SAFE_PN)));
    assert_eq!(
        near_end.allocate_pn(),
        Err(KeyScheduleError::NonceExhausted)
    );
    assert_eq!(near_end.advance_epoch(7), Ok(()));
    assert_eq!(near_end.allocate_pn(), Ok((7, 1)));
}

#[test]
fn aead_cipher_trait_and_chacha20_counter_overflow_guard() {
    let key = [0x21u8; 32];
    let nonce = [0x99u8; 12];
    let aad = b"wire-v2-hdr";
    let cipher = ChaCha20Poly1305Cipher;

    let mut buf = b"deterministic-aead-seam-payload".to_vec();
    let original = buf.clone();
    let tag = cipher
        .seal_in_place(&key, &nonce, aad, &mut buf)
        .expect("seal");
    assert_ne!(buf, original);
    cipher
        .open_in_place(&key, &nonce, aad, &mut buf, &tag)
        .expect("open");
    assert_eq!(buf, original);

    let mut one_block = [0x55u8; 64];
    assert_eq!(
        chacha20_xor_checked(&key, u32::MAX, &nonce, &mut one_block),
        Ok(())
    );
    let mut two_blocks = [0xAAu8; 65];
    let before = two_blocks;
    assert_eq!(
        chacha20_xor_checked(&key, u32::MAX, &nonce, &mut two_blocks),
        Err(CryptoError::CounterOverflow)
    );
    assert_eq!(two_blocks, before);
}

#[cfg(feature = "std")]
#[test]
fn std_checked_aead_seam_roundtrip_and_custom_provider() {
    use strata_net::crypto::{StdCheckedAead, KEY_LEN, NONCE_LEN, TAG_LEN};

    struct WrappingProvider;
    impl AeadCipher for WrappingProvider {
        fn seal_in_place(
            &self,
            key: &[u8; KEY_LEN],
            nonce: &[u8; NONCE_LEN],
            aad: &[u8],
            buffer: &mut [u8],
        ) -> Result<[u8; TAG_LEN], CryptoError> {
            ChaCha20Poly1305Cipher.seal_in_place(key, nonce, aad, buffer)
        }

        fn open_in_place(
            &self,
            key: &[u8; KEY_LEN],
            nonce: &[u8; NONCE_LEN],
            aad: &[u8],
            buffer: &mut [u8],
            tag: &[u8; TAG_LEN],
        ) -> Result<(), CryptoError> {
            ChaCha20Poly1305Cipher.open_in_place(key, nonce, aad, buffer, tag)
        }
    }

    let default_aead = StdCheckedAead::default();
    let custom_aead = StdCheckedAead::with_provider("custom-audited-wrapper", WrappingProvider);
    assert_eq!(default_aead.provider_name(), "strata-chacha20poly1305");
    assert_eq!(custom_aead.provider_name(), "custom-audited-wrapper");

    let key = [0x7bu8; 32];
    let nonce = [0x14u8; 12];
    let aad = b"aad-seam";
    let mut payload = b"std-checked-aead-interop".to_vec();
    let expected_plain = payload.clone();

    let tag = default_aead
        .seal_in_place(&key, &nonce, aad, &mut payload)
        .expect("default seal");
    custom_aead
        .open_in_place(&key, &nonce, aad, &mut payload, &tag)
        .expect("custom open");
    assert_eq!(payload, expected_plain);
}

#[test]
fn codec4_open_loop_extrapolation_bounded_over_100_and_500_tick_gaps() {
    let dt_s = 1.0 / 60.0f32;

    let predictor = BodyPredictorState {
        last: BodyStateSample {
            x: 100.0,
            y: 1.0,
            z: -50.0,
            vx: 60.0,
            vz: -40.0,
            yaw: 0.2,
            pitch: 0.0,
            grounded: true,
        },
        heat_bins: [0; 4],
        part_mask: 0,
    };

    for gap_ticks in [30u32, 100, 500] {
        let out = predictor.step_n_ticks(gap_ticks, dt_s);
        let dx = out.x - predictor.last.x;
        let dz = out.z - predictor.last.z;
        let disp = (dx * dx + dz * dz).sqrt();
        assert!(
            disp <= MAX_EXTRAPOLATION_DISPLACEMENT_M,
            "gap {gap_ticks}: displacement {disp}m exceeded {}m",
            MAX_EXTRAPOLATION_DISPLACEMENT_M
        );
        if gap_ticks > MAX_EXTRAPOLATION_TICKS {
            assert_eq!(out.vx, 0.0);
            assert_eq!(out.vz, 0.0);
        }
    }

    let mut sender = Codec4Session::new(0);
    let mut receiver = Codec4Session::new(0);
    let mut wire = Vec::new();

    let sample_t1 = BodyStateSample {
        x: 20.0,
        y: 0.0,
        z: -10.0,
        vx: 10.0,
        vz: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        grounded: true,
    };
    sender
        .encode_tick(
            &Codec4TickInput {
                tick: 1,
                dt_s,
                observer_pos: [0.0, 0.0, 0.0],
                bodies: &[(7, sample_t1)],
                ..Codec4TickInput::default()
            },
            &mut wire,
        )
        .expect("encode t1");
    receiver.decode_tick(dt_s, &wire).expect("decode t1");
    sender.on_ack(1, u32::MAX);

    let sample_t2 = BodyStateSample {
        x: 20.0 + 10.0 * dt_s + 0.5 * 35.0 * dt_s * dt_s,
        y: 0.0,
        z: -10.0 + 0.5 * 20.0 * dt_s * dt_s,
        vx: 10.0 + 35.0 * dt_s,
        vz: 20.0 * dt_s,
        yaw: 0.0,
        pitch: 0.0,
        grounded: true,
    };
    sender
        .encode_tick(
            &Codec4TickInput {
                tick: 2,
                dt_s,
                observer_pos: [0.0, 0.0, 0.0],
                bodies: &[(7, sample_t2)],
                ..Codec4TickInput::default()
            },
            &mut wire,
        )
        .expect("encode t2");
    receiver.decode_tick(dt_s, &wire).expect("decode t2");
    sender.on_ack(2, u32::MAX);

    let anchor = receiver.predictors[&7].last;

    receiver.step_unobserved_tick(2 + 3, dt_s);
    let short_gap = receiver.predictors[&7].last;
    let short_speed = (short_gap.vx * short_gap.vx + short_gap.vz * short_gap.vz).sqrt();
    assert!(short_speed > 10.0 && short_speed <= MAX_EXTRAPOLATION_SPEED_MPS);
    assert_eq!(MAX_EXTRAPOLATION_ACCEL_TICKS, 6);

    receiver.step_unobserved_tick(2 + 100, dt_s);
    let gap_100 = receiver.predictors[&7].last;
    let disp_100 = ((gap_100.x - anchor.x).powi(2) + (gap_100.z - anchor.z).powi(2)).sqrt();
    assert!(
        disp_100 <= MAX_EXTRAPOLATION_DISPLACEMENT_M,
        "100-tick gap displacement {disp_100}m > {}m",
        MAX_EXTRAPOLATION_DISPLACEMENT_M
    );
    assert_eq!(gap_100.vx, 0.0);
    assert_eq!(gap_100.vz, 0.0);

    receiver.step_unobserved_tick(2 + 500, dt_s);
    let gap_500 = receiver.predictors[&7].last;
    let disp_500 = ((gap_500.x - anchor.x).powi(2) + (gap_500.z - anchor.z).powi(2)).sqrt();
    assert!(
        disp_500 <= MAX_EXTRAPOLATION_DISPLACEMENT_M,
        "500-tick gap displacement {disp_500}m > {}m",
        MAX_EXTRAPOLATION_DISPLACEMENT_M
    );
    assert_eq!(gap_500.x.to_bits(), gap_100.x.to_bits());
    assert_eq!(gap_500.z.to_bits(), gap_100.z.to_bits());
    assert_eq!(gap_500.vx, 0.0);
    assert_eq!(gap_500.vz, 0.0);

    let probe = BodyStateSample {
        x: anchor.x,
        y: anchor.y,
        z: anchor.z,
        ..BodyStateSample::default()
    };
    let (err_uncached, g_uncached) = sender.predicted_pose_error_m(502, dt_s, 7, &probe);
    let (err_cached, g_cached) = sender.predicted_pose_error_cached(502, dt_s, 7, &probe);
    assert_eq!(err_uncached.to_bits(), err_cached.to_bits());
    assert_eq!(g_uncached, g_cached);
    assert!(err_cached <= MAX_EXTRAPOLATION_DISPLACEMENT_M);
}
