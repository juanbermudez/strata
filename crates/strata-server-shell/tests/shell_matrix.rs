use std::net::UdpSocket;
use std::process::Command;
use std::time::Duration;

use strata_guest::op::*;
use strata_guest::{BlockType, Code, ModuleDigest, SignedModuleAllowList, ValType, WasmBuilder};
use strata_net::keys::{KeyScheduleError, SessionTicket};
use strata_net::wire::MAX_DATAGRAM_LEN;
use strata_net::wire_v2::{open_v2_datagram, NonceDirection, PacketNumberWindow, SessionKeys};
use strata_net::CompactInput8B;
use strata_server::edge::SealedInputBatch;
use strata_server_shell::{
    deterministic_tick_inputs, run_self_test_matrix, AuthorityMode, DefaultWorldAdapter,
    MatchAdapter, MutatorError, ServerShell, ShellConfig, TransportMode, MAX_FAILOVER_TAIL_TICKS,
};

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[usize::from(b >> 4)] as char);
        out.push(HEX[usize::from(b & 0x0f)] as char);
    }
    out
}

fn add_const_wasm(k: i32) -> Vec<u8> {
    let mut b = WasmBuilder::new();
    let mut c = Code::new();
    c.local_get(0).i32_const(k).op(I32_ADD);
    let f = b.func(&[ValType::I32], &[ValType::I32], &[], &c);
    b.export_func("on_tick", f);
    b.build()
}

fn infinite_spin_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    let mut c = Code::new();
    c.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .br(0)
        .end()
        .end()
        .local_get(0);
    let f = b.func(&[ValType::I32], &[ValType::I32], &[], &c);
    b.export_func("on_tick", f);
    b.build()
}

#[test]
fn four_mode_matrix_matches_hashes_and_bounds_datagrams() {
    let report = run_self_test_matrix(120, 16).expect("matrix run");
    assert_eq!(report.cases.len(), 4);
    assert!(report.hashes_match);
    assert!(report.failover_parity);
    assert!(report.failover_report.elapsed_us <= 1_500_000);
    for case in &report.cases {
        assert!(case.max_datagram_bytes > 0);
        assert!(case.max_datagram_bytes <= MAX_DATAGRAM_LEN);
    }
}

#[test]
fn direct_transport_sends_verifiable_wire_v2_udp_datagram() {
    let edge_key = [0x61u8; 32];
    let client_sock = UdpSocket::bind("127.0.0.1:0").expect("bind client");
    client_sock
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("read timeout");
    let client_addr = client_sock.local_addr().expect("client addr");

    let cfg = ShellConfig {
        authority: AuthorityMode::Server,
        transport: TransportMode::Direct,
        bind_addr: String::from("127.0.0.1:0"),
        sim_hz: 60,
        net_hz: 60,
        ..ShellConfig::default()
    };
    let mut shell = ServerShell::new(cfg, DefaultWorldAdapter::default());
    let bound = shell.bind_direct().expect("bind shell");
    assert_ne!(bound.port(), 0);

    let keys = SessionKeys::from_psk(&edge_key, &[0x2Au8; 16], 404);
    shell.register_seat(0, 404, [0.0, 1.0, 0.0], 1, keys.clone(), Some(client_addr));

    let row = deterministic_tick_inputs(1, 2);
    let stats = shell
        .step_tick_with_inputs(&row, &edge_key)
        .expect("step tick");
    assert_eq!(stats.emitted_datagrams, 1);
    assert!(stats.max_datagram_bytes <= MAX_DATAGRAM_LEN);

    let mut recv_buf = [0u8; 2048];
    let (n, _from) = client_sock.recv_from(&mut recv_buf).expect("recv udp");
    assert!(n <= MAX_DATAGRAM_LEN);
    let mut win = PacketNumberWindow::new();
    let mut plain = Vec::new();
    let hdr = open_v2_datagram(
        &recv_buf[..n],
        NonceDirection::ServerToClient,
        &keys.s2c,
        &mut win,
        &mut plain,
    )
    .expect("open wire v2");
    assert_eq!(hdr.conn_id, 404);
    assert!(plain.len() >= 8);
    assert_eq!(stats.direct_send_errors, 0);
    assert_eq!(shell.direct_send_errors(), 0);
}

#[test]
fn direct_readmit_same_ticket_preserves_monotonic_packet_number() {
    let secret = [0x5Cu8; 32];
    let edge_key = [0x63u8; 32];
    let salt = [0x3Du8; 16];
    let ticket = SessionTicket::issue(&secret, 77, 5, 8888, 1_000, 1_600, 2, salt, 0x01);
    let ticket_hex = ticket.encode_hex();

    let client_sock = UdpSocket::bind("127.0.0.1:0").expect("bind client");
    client_sock
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("read timeout");
    let client_addr = client_sock.local_addr().expect("client addr");

    let cfg = ShellConfig {
        authority: AuthorityMode::Server,
        transport: TransportMode::Direct,
        bind_addr: String::from("127.0.0.1:0"),
        sim_hz: 60,
        net_hz: 60,
        issuer_secret: secret,
        ..ShellConfig::default()
    };
    let mut shell = ServerShell::new(cfg, DefaultWorldAdapter::default());
    shell.bind_direct().expect("bind shell");

    let (_, keys1) = shell
        .admit_seat_ticket(&ticket_hex, 1_100, None, [0.0, 1.0, 0.0], 1, Some(client_addr))
        .expect("admit ticket first time");
    let stats1 = shell
        .step_tick_with_inputs(&deterministic_tick_inputs(1, 6), &edge_key)
        .expect("step tick 1");
    assert_eq!(stats1.emitted_datagrams, 1);
    assert_eq!(stats1.direct_send_errors, 0);

    let mut recv_buf = [0u8; 2048];
    let (n1, _) = client_sock.recv_from(&mut recv_buf).expect("recv dg1");
    let mut win = PacketNumberWindow::new();
    let mut plain1 = Vec::new();
    let hdr1 = open_v2_datagram(
        &recv_buf[..n1],
        NonceDirection::ServerToClient,
        &keys1.s2c,
        &mut win,
        &mut plain1,
    )
    .expect("open dg1");
    assert_eq!(hdr1.conn_id, 8888);

    let (_, keys2) = shell
        .admit_seat_ticket(&ticket_hex, 1_105, None, [0.0, 1.0, 0.0], 1, Some(client_addr))
        .expect("re-admit same ticket");
    assert_eq!(keys1.s2c, keys2.s2c);

    let stats2 = shell
        .step_tick_with_inputs(&deterministic_tick_inputs(2, 6), &edge_key)
        .expect("step tick 2");
    assert_eq!(stats2.emitted_datagrams, 1);
    assert_eq!(stats2.direct_send_errors, 0);

    let (n2, _) = client_sock.recv_from(&mut recv_buf).expect("recv dg2");
    let mut plain2 = Vec::new();
    let hdr2 = open_v2_datagram(
        &recv_buf[..n2],
        NonceDirection::ServerToClient,
        &keys2.s2c,
        &mut win,
        &mut plain2,
    )
    .expect("open dg2 without nonce reuse");
    assert_eq!(hdr2.conn_id, 8888);
    assert!(
        hdr2.pn > hdr1.pn,
        "expected pn2 ({}) > pn1 ({})",
        hdr2.pn,
        hdr1.pn
    );
    assert_ne!(plain1, plain2);
    assert_eq!(shell.direct_send_errors(), 0);
}

#[test]
fn rollback_correction_replays_to_authoritative_hash() {
    let edge_key = [0x71u8; 32];
    let mut rb_shell = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Rollback,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let mut auth_shell = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );

    let corrected = CompactInput8B {
        buttons: 0b101,
        axes: [96, -32, 64, 0],
        sequence: 99,
    };

    for tick in 1..=20u32 {
        let row = deterministic_tick_inputs(tick, 4);
        rb_shell
            .step_tick_with_inputs(&row, &edge_key)
            .expect("rb step");

        let mut auth_row = row;
        if tick == 12 {
            auth_row[1].1 = corrected;
        }
        auth_shell
            .step_tick_with_inputs(&auth_row, &edge_key)
            .expect("auth step");
    }

    assert_ne!(rb_shell.adapter.state_hash(), auth_shell.adapter.state_hash());
    let replayed = rb_shell
        .submit_rollback_correction(12, 1, corrected)
        .expect("rollback correction");
    assert_eq!(replayed, 9);
    assert_eq!(rb_shell.adapter.state_hash(), auth_shell.adapter.state_hash());
}

#[test]
fn failover_300_tick_tail_matches_primary_within_budget_and_rejects_forged() {
    let edge_key = [0x88u8; 32];
    let mut primary = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            keyframe_interval_ticks: 600,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );

    for tick in 1..=600u32 {
        let row = deterministic_tick_inputs(tick, 16);
        primary
            .step_tick_with_inputs(&row, &edge_key)
            .expect("primary pre-kf");
    }
    let kf = primary
        .keyframe_tape()
        .last()
        .cloned()
        .expect("keyframe at tick 600");
    assert_eq!(kf.tick, 600);

    let tail_start = primary.sealed_input_tape().len();
    for tick in 601..=900u32 {
        let row = deterministic_tick_inputs(tick, 16);
        primary
            .step_tick_with_inputs(&row, &edge_key)
            .expect("primary tail");
    }
    let tail_batches = primary.sealed_input_tape()[tail_start..].to_vec();
    assert_eq!(tail_batches.len(), MAX_FAILOVER_TAIL_TICKS as usize);
    let primary_hash = primary.adapter.state_hash();

    let mut standby = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let initial_standby_hash = standby.adapter.state_hash();

    let mut forged_tail = tail_batches.clone();
    forged_tail[42].tag[0] ^= 0xff;
    let err = standby
        .failover_recover(&kf, &forged_tail, &edge_key)
        .expect_err("forged batch must be rejected");
    assert!(err.contains("forged"));
    assert_eq!(standby.adapter.tick(), 0);
    assert_eq!(standby.adapter.state_hash(), initial_standby_hash);

    let mut oversized_tail = tail_batches.clone();
    let extra = SealedInputBatch::seal(901, &deterministic_tick_inputs(901, 16), &edge_key)
        .expect("extra seal");
    oversized_tail.push(extra);
    assert!(standby
        .failover_recover(&kf, &oversized_tail, &edge_key)
        .is_err());

    let report = standby
        .failover_recover(&kf, &tail_batches, &edge_key)
        .expect("valid failover");
    assert_eq!(report.keyframe_tick, 600);
    assert_eq!(report.target_tick, 900);
    assert_eq!(report.replayed_ticks, 300);
    assert_eq!(report.final_hash, primary_hash);
    assert!(
        report.elapsed_us <= 1_500_000,
        "failover took {} us (> 1.5 s)",
        report.elapsed_us
    );
}

fn build_failover_fixture(
    edge_key: &[u8; 32],
    tail_len: u32,
) -> (strata_server_shell::SealedTapeKeyframe, Vec<SealedInputBatch>) {
    let mut primary = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            keyframe_interval_ticks: 600,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    for tick in 1..=600u32 {
        let row = deterministic_tick_inputs(tick, 8);
        primary
            .step_tick_with_inputs(&row, edge_key)
            .expect("primary pre-kf");
    }
    let kf = primary
        .keyframe_tape()
        .last()
        .cloned()
        .expect("keyframe at tick 600");
    let tail_start = primary.sealed_input_tape().len();
    for tick in 601..=(600 + tail_len) {
        let row = deterministic_tick_inputs(tick, 8);
        primary
            .step_tick_with_inputs(&row, edge_key)
            .expect("primary tail");
    }
    let tail_batches = primary.sealed_input_tape()[tail_start..].to_vec();
    (kf, tail_batches)
}

#[test]
fn failover_rejects_missing_middle_batch() {
    let edge_key = [0x89u8; 32];
    let (kf, mut tail_batches) = build_failover_fixture(&edge_key, 100);
    tail_batches.remove(49);

    let mut standby = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let initial_hash = standby.adapter.state_hash();
    let err = standby
        .failover_recover(&kf, &tail_batches, &edge_key)
        .expect_err("missing middle batch must be rejected");
    assert!(err.contains("non-contiguous"), "unexpected err: {err}");
    assert_eq!(standby.adapter.tick(), 0);
    assert_eq!(standby.adapter.state_hash(), initial_hash);
}

#[test]
fn failover_rejects_missing_first_batch() {
    let edge_key = [0x8Au8; 32];
    let (kf, mut tail_batches) = build_failover_fixture(&edge_key, 100);
    tail_batches.remove(0);

    let mut standby = ServerShell::new(
        ShellConfig {
            authority: AuthorityMode::Server,
            transport: TransportMode::Edge,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let initial_hash = standby.adapter.state_hash();
    let err = standby
        .failover_recover(&kf, &tail_batches, &edge_key)
        .expect_err("missing first batch after keyframe must be rejected");
    assert!(err.contains("non-contiguous"), "unexpected err: {err}");
    assert_eq!(standby.adapter.tick(), 0);
    assert_eq!(standby.adapter.state_hash(), initial_hash);
}

#[test]
fn fuel_metered_guest_mutator_runs_and_traps_cleanly() {
    let edge_key = [0x99u8; 32];
    let good_wasm = add_const_wasm(100);
    let spin_wasm = infinite_spin_wasm();
    let good_digest = ModuleDigest::compute_sha256(&good_wasm);
    let spin_digest = ModuleDigest::compute_sha256(&spin_wasm);

    let mut allow = SignedModuleAllowList::new();
    let mut shell = ServerShell::new(
        ShellConfig {
            mutator_fuel_per_tick: 500,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );

    assert_eq!(
        shell.load_mutator(&allow, &good_wasm, "on_tick"),
        Err(MutatorError::DigestNotAllowed(good_digest))
    );

    allow.allow(good_digest);
    allow.allow(spin_digest);
    assert_eq!(
        shell.load_mutator(&allow, &good_wasm, "on_tick"),
        Ok(good_digest)
    );
    let stats1 = shell
        .step_tick_with_inputs(&deterministic_tick_inputs(1, 2), &edge_key)
        .expect("good mutator tick");
    assert_eq!(stats1.mutator_result, Some(Ok(Some(101))));

    assert_eq!(
        shell.load_mutator(&allow, &spin_wasm, "on_tick"),
        Ok(spin_digest)
    );
    let stats2 = shell
        .step_tick_with_inputs(&deterministic_tick_inputs(2, 2), &edge_key)
        .expect("shell survives fuel exhaustion");
    assert_eq!(stats2.mutator_result, Some(Err(MutatorError::FuelExhausted)));
    assert_eq!(shell.adapter.tick(), 2);

    shell.unload_mutator();
    let stats3 = shell
        .step_tick_with_inputs(&deterministic_tick_inputs(3, 2), &edge_key)
        .expect("shell continues cleanly after unload");
    assert_eq!(stats3.mutator_result, None);
    assert_eq!(shell.adapter.tick(), 3);
}

#[test]
fn session_ticket_direct_round_trip_and_shell_admission() {
    let secret = [0x4Au8; 32];
    let salt = [0x1Bu8; 16];
    let ticket = SessionTicket::issue(&secret, 42, 7, 9001, 1_000, 1_300, 3, salt, 0x05);

    let wire = ticket.encode();
    let decoded = SessionTicket::decode(&wire).expect("decode raw ticket");
    assert_eq!(decoded, ticket);

    let hex = ticket.encode_hex();
    let decoded_hex = SessionTicket::decode_hex(&hex).expect("decode hex ticket");
    assert_eq!(decoded_hex, ticket);
    assert_eq!(decoded_hex.verify(&secret, 1_150), Ok(()));
    assert_eq!(
        decoded_hex.verify(&secret, 1_300),
        Err(KeyScheduleError::Expired)
    );

    let keys = decoded_hex.derive_session_keys(&secret, 3);
    assert_ne!(keys.c2s, [0u8; 32]);
    assert_ne!(keys.c2s, keys.s2c);

    let mut shell = ServerShell::new(
        ShellConfig {
            issuer_secret: secret,
            ..ShellConfig::default()
        },
        DefaultWorldAdapter::default(),
    );
    let (admitted, admitted_keys) = shell
        .admit_seat_ticket(&hex, 1_150, None, [0.0, 1.0, 0.0], 1, None)
        .expect("admit valid ticket");
    assert_eq!(admitted, ticket);
    assert_eq!(admitted_keys, keys);

    let mut tampered = wire;
    tampered[10] ^= 0x01;
    let tampered_hex = bytes_to_hex(&tampered);
    assert_eq!(
        shell.admit_seat_ticket(&tampered_hex, 1_150, None, [0.0, 1.0, 0.0], 1, None),
        Err(KeyScheduleError::BadMac)
    );
    assert_eq!(
        shell.admit_seat_ticket(&hex, 1_300, None, [0.0, 1.0, 0.0], 1, None),
        Err(KeyScheduleError::Expired)
    );
    assert_eq!(
        shell.admit_seat_ticket("not-hex", 1_150, None, [0.0, 1.0, 0.0], 1, None),
        Err(KeyScheduleError::Truncated)
    );
}

#[test]
fn cli_verify_ticket_and_self_test_matrix() {
    let bin = env!("CARGO_BIN_EXE_strata-server-shell");
    let secret = [0xABu8; 32];
    let secret_hex = bytes_to_hex(&secret);
    let salt = [0xCDu8; 16];
    let ticket = SessionTicket::issue(&secret, 777, 12, 8888, 1_000, 1_600, 4, salt, 0x01);
    let ticket_hex = ticket.encode_hex();

    let ok_out = Command::new(bin)
        .args([
            "--verify-ticket",
            &ticket_hex,
            "--secret-hex",
            &secret_hex,
            "--now-s",
            "1200",
            "--server-epoch",
            "4",
        ])
        .output()
        .expect("run verify-ticket valid");
    assert!(ok_out.status.success(), "valid ticket must exit 0");
    let ok_stdout = String::from_utf8_lossy(&ok_out.stdout);
    assert!(ok_stdout.contains("\"valid\":true"), "stdout: {ok_stdout}");
    assert!(ok_stdout.contains("\"room_id\":777"), "stdout: {ok_stdout}");
    assert!(ok_stdout.contains("\"seat_id\":12"), "stdout: {ok_stdout}");
    assert!(ok_stdout.contains("\"conn_id\":8888"), "stdout: {ok_stdout}");
    assert!(
        ok_stdout.contains("\"restart_epoch\":4"),
        "stdout: {ok_stdout}"
    );

    let mut tampered = ticket.encode();
    tampered[20] ^= 0x80;
    let tampered_hex = bytes_to_hex(&tampered);
    let bad_out = Command::new(bin)
        .args([
            "--verify-ticket",
            &tampered_hex,
            "--secret-hex",
            &secret_hex,
            "--now-s",
            "1200",
        ])
        .output()
        .expect("run verify-ticket tampered");
    assert!(!bad_out.status.success(), "tampered ticket must exit 1");
    let bad_stdout = String::from_utf8_lossy(&bad_out.stdout);
    assert!(bad_stdout.contains("\"valid\":false"), "stdout: {bad_stdout}");
    assert!(bad_stdout.contains("BadMac"), "stdout: {bad_stdout}");

    let exp_out = Command::new(bin)
        .args([
            "--verify-ticket",
            &ticket_hex,
            "--secret-hex",
            &secret_hex,
            "--now-s",
            "1600",
        ])
        .output()
        .expect("run verify-ticket expired");
    assert!(!exp_out.status.success(), "expired ticket must exit 1");
    let exp_stdout = String::from_utf8_lossy(&exp_out.stdout);
    assert!(exp_stdout.contains("\"valid\":false"), "stdout: {exp_stdout}");
    assert!(exp_stdout.contains("Expired"), "stdout: {exp_stdout}");

    let bad_hex_out = Command::new(bin)
        .args([
            "--verify-ticket",
            "zzzz-not-valid-hex",
            "--secret-hex",
            &secret_hex,
            "--now-s",
            "1200",
        ])
        .output()
        .expect("run verify-ticket bad hex");
    assert!(!bad_hex_out.status.success(), "bad hex must exit 1");
    let bad_hex_stdout = String::from_utf8_lossy(&bad_hex_out.stdout);
    assert!(
        bad_hex_stdout.contains("\"valid\":false"),
        "stdout: {bad_hex_stdout}"
    );
    assert!(
        bad_hex_stdout.contains("Truncated"),
        "stdout: {bad_hex_stdout}"
    );

    let matrix_out = Command::new(bin)
        .args(["--self-test-matrix", "--ticks", "60"])
        .output()
        .expect("run self-test-matrix");
    assert!(matrix_out.status.success(), "self-test-matrix must exit 0");
    let matrix_stdout = String::from_utf8_lossy(&matrix_out.stdout);
    assert!(
        matrix_stdout.contains("\"hashes_match\":true"),
        "stdout: {matrix_stdout}"
    );
    assert!(
        matrix_stdout.contains("\"parity\":true"),
        "stdout: {matrix_stdout}"
    );
}
