use std::fs;
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static NEXT_PORT_BASE: AtomicU16 = AtomicU16::new(32000);

use strata_net::codec4::{
    encode_strace1, StraceBodySample, StraceBurst, StraceFile, StraceHeader, StraceOccupancy,
    StracePartDamage, StraceTick,
};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_strata-netbench")
}

fn temp_test_dir(label: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "strata-netbench-{label}-{}-{ts}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn pick_free_udp_port() -> u16 {
    let sock = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind ephemeral");
    sock.local_addr().expect("local_addr").port()
}

fn pick_contiguous_port_range(count: u16) -> u16 {
    let step = count.max(64);
    for _ in 0..200 {
        let candidate = NEXT_PORT_BASE.fetch_add(step, Ordering::Relaxed);
        if candidate > 48000 {
            NEXT_PORT_BASE.store(32000, Ordering::Relaxed);
            continue;
        }
        let mut sockets = Vec::with_capacity(usize::from(count));
        let mut ok = true;
        for offset in 0..count {
            match UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], candidate + offset))) {
                Ok(s) => sockets.push(s),
                Err(_) => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            drop(sockets);
            return candidate;
        }
    }
    panic!("could not find contiguous free UDP port range");
}

fn write_psk(dir: &Path) -> PathBuf {
    let p = dir.join("test.psk");
    let key = [0x5Au8; 32];
    fs::write(&p, key).expect("write psk");
    p
}

fn read_json(path: &Path) -> serde_json::Value {
    let raw = fs::read_to_string(path).expect("read json report");
    serde_json::from_str(&raw).expect("parse json report")
}

fn assert_has_all_seven_questions(val: &serde_json::Value) {
    for key in [
        "question1_limiter",
        "question2_tuning",
        "question3_limits",
        "question4_errors",
        "question5_repeatability",
        "question6_assumptions",
        "question7_happened",
    ] {
        assert!(val.get(key).is_some(), "missing checklist block {key}");
    }
}

#[test]
fn smoke_direct_server_and_swarm_loopback_with_tamper_and_ge_loss() {
    let dir = temp_test_dir("direct");
    let psk = write_psk(&dir);
    let server_port = pick_free_udp_port();
    let swarm_base_port = pick_contiguous_port_range(16);
    let server_addr = format!("127.0.0.1:{server_port}");
    let srv_report = dir.join("server-B-r1.json");
    let swm_report = dir.join("swarm-B-r1.json");

    let mut srv = Command::new(bin_path())
        .args([
            "server",
            "--authority",
            "server",
            "--transport",
            "direct",
            "--walkers",
            "16",
            "--encoder-workers",
            "1",
            "--bind",
            &server_addr,
            "--sim-hz",
            "60",
            "--net-hz",
            "30",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "42",
            "--duration-s",
            "3",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-direct",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            srv_report.to_str().expect("srv report"),
        ])
        .spawn()
        .expect("spawn server");

    thread::sleep(Duration::from_millis(120));

    let swm_status = Command::new(bin_path())
        .args([
            "swarm",
            "--target",
            &server_addr,
            "--sockets",
            "16",
            "--bind-ip",
            "127.0.0.1",
            "--base-port",
            &swarm_base_port.to_string(),
            "--threads",
            "2",
            "--tamper",
            "50",
            "--loss",
            "ge:p=0.0068,r=0.333,h=0,k=1",
            "--loss-dir",
            "both",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "7",
            "--duration-s",
            "3",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-direct",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            swm_report.to_str().expect("swm report"),
        ])
        .status()
        .expect("run swarm");
    assert!(swm_status.success(), "swarm failed");

    let srv_status = srv.wait().expect("wait server");
    assert!(srv_status.success(), "server failed");

    let srv_json = read_json(&srv_report);
    let swm_json = read_json(&swm_report);
    assert_has_all_seven_questions(&srv_json);
    assert_has_all_seven_questions(&swm_json);

    assert_eq!(srv_json["question2_tuning"]["repair_enabled"], true);
    assert_eq!(swm_json["question4_errors"]["bind_attempted"], 16);
    assert_eq!(swm_json["question4_errors"]["bind_succeeded"], 16);
    assert_eq!(swm_json["question4_errors"]["eaddrinuse_count"], 0);
    assert_eq!(swm_json["question4_errors"]["tamper_sent"], 50);
    assert_eq!(srv_json["question4_errors"]["tamper_rejected"], 50);
    assert_eq!(srv_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["seq_gaps_post_repair"], 0);
    assert_eq!(swm_json["question4_errors"]["decode_errors"], 0);
    assert_eq!(swm_json["question4_errors"]["keyframe_hash_mismatches"], 0);
    assert_eq!(srv_json["question4_errors"]["keyframe_hash_mismatches"], 0);
    assert_eq!(srv_json["question7_happened"]["snapshot_clone_count"], 0);
    assert!(
        swm_json["question7_happened"]["ticks_applied"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        swm_json["question7_happened"]["reconstruction_samples_checked"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        swm_json["question7_happened"]["reconstruction_within_eps_pct"]
            .as_f64()
            .unwrap_or(0.0)
            >= 99.9
    );
    assert!(
        swm_json["question7_happened"]["state_checksums_matched"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn smoke_codec_replay_strace1_and_forged_batch_rejection() {
    let dir = temp_test_dir("codec-forged");
    let trace_path = dir.join("sample.strace");
    let codec_report = dir.join("codec-replay.json");

    let body_count = 8u32;
    let mut ticks = Vec::new();
    for t in 1u32..=120u32 {
        let mut bodies = Vec::with_capacity(body_count as usize);
        for b in 0..body_count {
            let phase = (t as f32) * 0.015 + (b as f32) * 0.5;
            bodies.push(StraceBodySample {
                x: (b as f32) * 18.0 + phase.cos() * 4.0,
                y: 0.9,
                z: (b as f32) * 12.0 + phase.sin() * 4.0,
                vx: -phase.sin() * 3.6,
                vz: phase.cos() * 3.6,
                yaw: phase.sin() * 0.8,
                pitch: 0.02,
                grounded: 1,
            });
        }
        let part_damage = if t % 20 == 0 {
            vec![StracePartDamage {
                body: (t % body_count) as u16,
                mask: 0x0005_0011,
            }]
        } else {
            Vec::new()
        };
        let bursts = if t % 30 == 0 {
            vec![StraceBurst {
                origin: 0,
                seed: 1000 + t,
                class: 1,
                count: 4,
                yaw: 0.25,
                pitch: 0.01,
            }]
        } else {
            Vec::new()
        };
        let occupancy = if t % 15 == 0 {
            vec![StraceOccupancy {
                structure: 1,
                bits: 0x0000_FFFF_0000_0001u64 ^ u64::from(t),
            }]
        } else {
            Vec::new()
        };
        ticks.push(StraceTick {
            tick: t,
            bodies,
            part_damage,
            bursts,
            occupancy,
        });
    }
    let strace = StraceFile {
        header: StraceHeader {
            tick_rate: 60,
            body_count,
        },
        ticks,
    };
    fs::write(&trace_path, encode_strace1(&strace)).expect("write strace");

    let status = Command::new(bin_path())
        .args([
            "codec-replay",
            "--trace",
            trace_path.to_str().expect("trace"),
            "--recipients",
            "32",
            "--observer-mode",
            "ring",
            "--compare",
            "raw32,swd1,wire2",
            "--loss",
            "ge:p=0.0068,r=0.333,h=0,k=1",
            "--seed",
            "42",
            "--report",
            codec_report.to_str().expect("codec report"),
        ])
        .status()
        .expect("run codec-replay");
    assert!(status.success(), "codec-replay failed");

    let cjson = read_json(&codec_report);
    assert_has_all_seven_questions(&cjson);
    assert_eq!(cjson["decode_errors"], 0);
    assert_eq!(cjson["occupancy_idempotent_pct"], 100.0);
    assert_eq!(cjson["question6_assumptions"]["synthetic_body_replication"], true);
    assert!(cjson["reduction_vs_raw32"].as_f64().unwrap_or(0.0) > 1.0);
    assert!(cjson["max_err_by_ring_m"].is_object());
    assert!(
        cjson["question7_happened"]["reconstruction_within_eps_pct"]
            .as_f64()
            .unwrap_or(0.0)
            >= 99.5
    );
    assert!(
        cjson["mean_bytes_per_active_body_update"]
            .as_f64()
            .unwrap_or(99.0)
            <= 10.0
    );

    let psk = write_psk(&dir);
    let server_port = pick_free_udp_port();
    let swarm_base_port = pick_contiguous_port_range(4);
    let server_addr = format!("127.0.0.1:{server_port}");
    let srv_rep = dir.join("srv-forged.json");
    let swm_rep = dir.join("swm-forged.json");

    let mut srv = Command::new(bin_path())
        .args([
            "server",
            "--authority",
            "server",
            "--transport",
            "direct",
            "--walkers",
            "4",
            "--encoder-workers",
            "1",
            "--bind",
            &server_addr,
            "--psk-file",
            psk.to_str().expect("psk"),
            "--duration-s",
            "2",
            "--warmup-s",
            "0",
            "--report",
            srv_rep.to_str().expect("srv rep"),
        ])
        .spawn()
        .expect("spawn server");
    thread::sleep(Duration::from_millis(120));

    let swm_status = Command::new(bin_path())
        .args([
            "swarm",
            "--target",
            &server_addr,
            "--sockets",
            "4",
            "--bind-ip",
            "127.0.0.1",
            "--base-port",
            &swarm_base_port.to_string(),
            "--threads",
            "1",
            "--forged-host-inputs",
            "20",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--duration-s",
            "2",
            "--warmup-s",
            "0",
            "--report",
            swm_rep.to_str().expect("swm rep"),
        ])
        .status()
        .expect("run swarm forged");
    assert!(swm_status.success());
    assert!(srv.wait().expect("wait server").success());

    let sj = read_json(&srv_rep);
    let wj = read_json(&swm_rep);
    assert_eq!(wj["question4_errors"]["forged_batches_sent"], 20);
    assert_eq!(sj["question4_errors"]["forged_batches_rejected"], 20);
    assert_eq!(sj["question4_errors"]["forged_inputs_accepted"], 0);
    assert_eq!(wj["question4_errors"]["forged_inputs_accepted"], 0);

    let _ = fs::remove_dir_all(&dir);
}

fn write_synthetic_run(
    dir: &Path,
    scenario: &str,
    side: &str,
    run_index: u32,
    timestamp_ms: u64,
    downlink_kbps: f64,
) {
    let val = serde_json::json!({
        "schema": "strata.netbench.report/v1",
        "run": {
            "id": format!("{scenario}-codec-{side}-r{run_index}"),
            "role": "codec-replay",
            "scenario": scenario,
            "side": side,
            "pair_index": run_index,
            "run_index": run_index,
            "timestamp_ms": timestamp_ms,
            "git_sha": "abc1234",
            "profile": "release",
            "host_os": "macos",
            "host_ncpu": 12,
            "loadavg_start": "1.0 1.0 1.0",
            "loadavg_end": "1.0 1.0 1.0",
            "duration_s": 120,
            "warmup_s": 0
        },
        "question1_limiter": {
            "sim_busy_pct": 0.0,
            "encoder_busy_mean_pct": 50.0,
            "encoder_busy_max_pct": 50.0,
            "io_busy_pct": 0.0,
            "worker_busy_pct": [],
            "generator_busy_max_pct": 0.0,
            "cpu_thread_busy_pct": 50.0,
            "ps_cpu_samples": [],
            "limiter_tag": "encoder"
        },
        "question2_tuning": {
            "profile": "release",
            "so_rcvbuf_requested": 0,
            "so_rcvbuf_actual": 0,
            "so_sndbuf_requested": 0,
            "so_sndbuf_actual": 0,
            "ulimit_n": 65536,
            "pacing_mode": "offline-trace",
            "worker_count": 1,
            "wire_version": 2,
            "repair_enabled": true,
            "rustflags": ""
        },
        "question3_limits": {
            "tx_bytes_per_s": downlink_kbps * 1000.0,
            "rx_bytes_per_s": 0.0,
            "tx_datagrams_per_s": 30.0,
            "rx_datagrams_per_s": 0.0,
            "uplink_mean_mbps": 0.0,
            "uplink_1s_p99_mbps": 0.0,
            "edge_to_host_mbps": 0.0,
            "host_to_edge_mbps": 0.0,
            "link_cap_mbps": 0.0,
            "cap_share_pct": 0.0,
            "deferred_bytes": 0,
            "max_datagram_bytes": 640,
            "ops_per_s": 1000.0,
            "estimated_core_cost": 0.1
        },
        "question4_errors": {
            "send_errors": 0,
            "recv_errors": 0,
            "aead_clean_failures": 0,
            "tamper_sent": 0,
            "tamper_rejected": 0,
            "forged_batches_sent": 0,
            "forged_batches_rejected": 0,
            "forged_inputs_accepted": 0,
            "decode_errors": 0,
            "netstat_full_buffer_drops_delta": 0,
            "seq_gaps_pre_repair": 0,
            "seq_gaps_post_repair": 0,
            "gaps_over_500ms": 0,
            "stall_ticks_max": 0,
            "keyframe_hash_mismatches": 0,
            "bind_attempted": 0,
            "bind_succeeded": 0,
            "eaddrinuse_count": 0,
            "measured_loss_pct": 2.0,
            "injected_loss_pct": 2.0,
            "repairs_served": 0,
            "repairs_received": 0
        },
        "question5_repeatability": {
            "pair_index": run_index,
            "of": 5,
            "order": side,
            "run_index": run_index,
            "side": side,
            "median_summary": {}
        },
        "question6_assumptions": {
            "client_apply_latency_p50_ms": 0.0,
            "client_apply_latency_p99_ms": 0.0,
            "client_apply_latency_p999_ms": 0.0,
            "per_client_downlink_kbps_median": downlink_kbps,
            "per_client_downlink_kbps_p99": downlink_kbps * 1.2,
            "sim_share_of_tick_pct": 0.0,
            "synthetic_body_replication": true,
            "notes": ["synthetic test run"]
        },
        "question7_happened": {
            "datagrams_sent": 3600,
            "datagrams_received": 3528,
            "ticks_stepped": 3600,
            "ticks_published": 3600,
            "ticks_applied": 3528,
            "reconstruction_samples_checked": 1000,
            "reconstruction_within_eps": 1000,
            "reconstruction_within_eps_pct": 100.0,
            "state_checksums_matched": 12,
            "encoded_bytes_consumed": 500000,
            "snapshot_clone_count": 0,
            "edge_baseline_bytes_per_seat": 0,
            "occupancy_idempotent_pct": 100.0
        },
        "timing": {
            "sim_core_step_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0},
            "encode_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0},
            "send_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0},
            "server_tick_total_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0},
            "edge_tick_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0}
        },
        "validity": {
            "generator_lag_max_ms": 0.0,
            "windows_total": 10,
            "windows_rejected": 0,
            "invalid_windows_pct": 0.0,
            "valid": true
        },
        "per_client_kbps_median": downlink_kbps,
        "per_client_kbps_p99": downlink_kbps * 1.2,
        "reduction_vs_raw32": 8.5,
        "mean_bytes_per_active_body_update": 7.5,
        "update_rate_cut_pct": 65.0,
        "max_err_by_ring_m": {"near_lt_120m": 0.02, "mid_120_350m": 0.06, "far_gt_350m": 0.11},
        "decode_errors": 0,
        "occupancy_idempotent_pct": 100.0,
        "elapsed_ms": 42.0,
        "raw32_kbps_median": 32.0,
        "swd1_kbps_median": 12.0,
        "wire2_kbps_median": downlink_kbps,
        "comparisons": []
    });
    let file = dir.join(format!("codec-{side}-r{run_index}.json"));
    fs::write(file, serde_json::to_string_pretty(&val).expect("ser")).expect("write run");
}

#[test]
fn smoke_report_validates_checklist_and_rejects_non_alternating_order() {
    let dir_ok = temp_test_dir("report-ok");
    let sc_ok = dir_ok.join("x1-codec");
    fs::create_dir_all(&sc_ok).expect("mkdir");
    for k in 1u32..=2 {
        let base_ts = u64::from(k) * 10_000;
        write_synthetic_run(&sc_ok, "x1-codec", "A", k, base_ts, 32.0);
        write_synthetic_run(&sc_ok, "x1-codec", "B", k, base_ts + 5_000, 3.8);
    }

    let out_md = dir_ok.join("G0A-REPORT.md");
    let ok_out = Command::new(bin_path())
        .args([
            "report",
            "--in",
            dir_ok.to_str().expect("dir_ok"),
            "--all",
            "--allow-min-pairs",
            "2",
            "--out",
            out_md.to_str().expect("out_md"),
        ])
        .output()
        .expect("run report ok");
    assert!(
        ok_out.status.success(),
        "report failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    let out_json = read_json(&dir_ok.join("G0A-REPORT.json"));
    assert_has_all_seven_questions(&out_json);
    assert_eq!(out_json["verdict"], "PASS");
    let md_content = fs::read_to_string(&out_md).expect("read md");
    assert!(md_content.contains("question1_limiter"));
    assert!(md_content.contains("question7_happened"));

    let dir_bad = temp_test_dir("report-bad");
    let sc_bad = dir_bad.join("x1-codec");
    fs::create_dir_all(&sc_bad).expect("mkdir bad");
    for k in 1u32..=5 {
        write_synthetic_run(&sc_bad, "x1-codec", "A", k, u64::from(k) * 1_000, 32.0);
    }
    for k in 1u32..=5 {
        write_synthetic_run(
            &sc_bad,
            "x1-codec",
            "B",
            k,
            10_000 + u64::from(k) * 1_000,
            3.8,
        );
    }

    let bad_out = Command::new(bin_path())
        .args([
            "report",
            "--in",
            dir_bad.to_str().expect("dir_bad"),
            "--all",
            "--out",
            dir_bad.join("BAD.md").to_str().expect("bad md"),
        ])
        .output()
        .expect("run report bad");
    assert!(
        !bad_out.status.success(),
        "report should reject AAAAA BBBBB non-alternating order"
    );
    let err_msg = String::from_utf8_lossy(&bad_out.stderr);
    assert!(
        err_msg.contains("alternating") || err_msg.contains("AAAAABBBBB"),
        "unexpected error: {err_msg}"
    );

    let _ = fs::remove_dir_all(&dir_ok);
    let _ = fs::remove_dir_all(&dir_bad);
}

#[test]
fn smoke_edge_simulcast_forged_tamper_and_ground_truth() {
    let dir = temp_test_dir("edge-simulcast");
    let psk = write_psk(&dir);
    let edge_client_port = pick_free_udp_port();
    let edge_host_port = pick_free_udp_port();
    let srv_bind_port = pick_free_udp_port();
    let swarm_base_port = pick_contiguous_port_range(16);

    let edge_client_addr = format!("127.0.0.1:{edge_client_port}");
    let edge_host_addr = format!("127.0.0.1:{edge_host_port}");
    let srv_bind_addr = format!("127.0.0.1:{srv_bind_port}");

    let edge_report = dir.join("edge-B-r1.json");
    let srv_report = dir.join("server-B-r1.json");
    let swm_report = dir.join("swarm-B-r1.json");

    let mut edge = Command::new(bin_path())
        .args([
            "edge",
            "--client-bind",
            &edge_client_addr,
            "--host-bind",
            &edge_host_addr,
            "--max-seats",
            "128",
            "--mode",
            "simulcast",
            "--wire-version",
            "2",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--duration-s",
            "3",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            edge_report.to_str().expect("edge report"),
        ])
        .spawn()
        .expect("spawn edge");

    thread::sleep(Duration::from_millis(100));

    let mut srv = Command::new(bin_path())
        .args([
            "server",
            "--authority",
            "server",
            "--transport",
            "edge",
            "--edge",
            &edge_host_addr,
            "--bind",
            &srv_bind_addr,
            "--walkers",
            "16",
            "--encoder-workers",
            "1",
            "--sim-hz",
            "60",
            "--net-hz",
            "30",
            "--uplink-cap-mbps",
            "5.0",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "42",
            "--duration-s",
            "3",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            srv_report.to_str().expect("srv report"),
        ])
        .spawn()
        .expect("spawn edge host server");

    thread::sleep(Duration::from_millis(120));

    let swm_status = Command::new(bin_path())
        .args([
            "swarm",
            "--target",
            &edge_client_addr,
            "--sockets",
            "16",
            "--bind-ip",
            "127.0.0.1",
            "--base-port",
            &swarm_base_port.to_string(),
            "--threads",
            "2",
            "--forged-host-inputs",
            "10",
            "--tamper",
            "10",
            "--loss",
            "ge:p=0.0068,r=0.333,h=0,k=1",
            "--loss-dir",
            "both",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "9",
            "--duration-s",
            "3",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            swm_report.to_str().expect("swm report"),
        ])
        .status()
        .expect("run edge swarm");
    assert!(swm_status.success(), "edge swarm failed");
    assert!(srv.wait().expect("wait server").success(), "server failed");
    assert!(edge.wait().expect("wait edge").success(), "edge failed");

    let edge_json = read_json(&edge_report);
    let srv_json = read_json(&srv_report);
    let swm_json = read_json(&swm_report);
    assert_has_all_seven_questions(&edge_json);
    assert_has_all_seven_questions(&srv_json);
    assert_has_all_seven_questions(&swm_json);

    assert_eq!(srv_json["question2_tuning"]["repair_enabled"], false);
    assert_eq!(swm_json["question4_errors"]["forged_batches_sent"], 10);
    assert!(
        srv_json["question4_errors"]["forged_batches_rejected"]
            .as_u64()
            .unwrap_or(0)
            >= 10
    );
    assert_eq!(srv_json["question4_errors"]["forged_inputs_accepted"], 0);
    assert_eq!(swm_json["question4_errors"]["forged_inputs_accepted"], 0);
    assert_eq!(swm_json["question4_errors"]["forged_batches_rejected"], 10);

    assert_eq!(swm_json["question4_errors"]["tamper_sent"], 10);
    assert_eq!(edge_json["question4_errors"]["tamper_rejected"], 10);
    assert_eq!(srv_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["seq_gaps_post_repair"], 0);
    assert_eq!(swm_json["question4_errors"]["keyframe_hash_mismatches"], 0);
    assert_eq!(srv_json["question4_errors"]["keyframe_hash_mismatches"], 0);

    assert!(
        swm_json["question7_happened"]["reconstruction_samples_checked"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert!(
        swm_json["question7_happened"]["reconstruction_within_eps_pct"]
            .as_f64()
            .unwrap_or(0.0)
            >= 99.9
    );
    assert!(
        swm_json["question7_happened"]["state_checksums_matched"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn smoke_edge_simulcast_multipart_128_bodies_fanout() {
    let dir = temp_test_dir("edge-simulcast-128");
    let psk = write_psk(&dir);
    let edge_client_port = pick_free_udp_port();
    let edge_host_port = pick_free_udp_port();
    let srv_bind_port = pick_free_udp_port();
    let swarm_sockets = 16u16;
    let swarm_base_port = pick_contiguous_port_range(swarm_sockets);

    let edge_client_addr = format!("127.0.0.1:{edge_client_port}");
    let edge_host_addr = format!("127.0.0.1:{edge_host_port}");
    let srv_bind_addr = format!("127.0.0.1:{srv_bind_port}");

    let edge_report = dir.join("edge-B-r1.json");
    let srv_report = dir.join("server-B-r1.json");
    let swm_report = dir.join("swarm-B-r1.json");

    let mut edge = Command::new(bin_path())
        .args([
            "edge",
            "--client-bind",
            &edge_client_addr,
            "--host-bind",
            &edge_host_addr,
            "--max-seats",
            "128",
            "--mode",
            "simulcast",
            "--wire-version",
            "2",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--duration-s",
            "4",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            edge_report.to_str().expect("edge report"),
        ])
        .spawn()
        .expect("spawn edge");

    thread::sleep(Duration::from_millis(100));

    let mut srv = Command::new(bin_path())
        .args([
            "server",
            "--authority",
            "server",
            "--transport",
            "edge",
            "--edge",
            &edge_host_addr,
            "--bind",
            &srv_bind_addr,
            "--walkers",
            "128",
            "--encoder-workers",
            "2",
            "--sim-hz",
            "60",
            "--net-hz",
            "30",
            "--uplink-cap-mbps",
            "5.0",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "42",
            "--duration-s",
            "4",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            srv_report.to_str().expect("srv report"),
        ])
        .spawn()
        .expect("spawn edge host server");

    thread::sleep(Duration::from_millis(100));

    let swm_status = Command::new(bin_path())
        .args([
            "swarm",
            "--target",
            &edge_client_addr,
            "--sockets",
            &swarm_sockets.to_string(),
            "--bind-ip",
            "127.0.0.1",
            "--base-port",
            &swarm_base_port.to_string(),
            "--threads",
            "2",
            "--forged-host-inputs",
            "10",
            "--tamper",
            "10",
            "--loss",
            "ge:p=0.0068,r=0.333,h=0,k=1",
            "--loss-dir",
            "both",
            "--psk-file",
            psk.to_str().expect("psk"),
            "--seed",
            "11",
            "--duration-s",
            "4",
            "--warmup-s",
            "0",
            "--scenario",
            "a128-edge",
            "--side",
            "B",
            "--run-index",
            "1",
            "--report",
            swm_report.to_str().expect("swm report"),
        ])
        .status()
        .expect("run edge swarm");
    assert!(swm_status.success(), "edge swarm failed");
    assert!(srv.wait().expect("wait server").success(), "server failed");
    assert!(edge.wait().expect("wait edge").success(), "edge failed");

    let edge_json = read_json(&edge_report);
    let srv_json = read_json(&srv_report);
    let swm_json = read_json(&swm_report);
    assert_has_all_seven_questions(&edge_json);
    assert_has_all_seven_questions(&srv_json);
    assert_has_all_seven_questions(&swm_json);

    let edge_sent = edge_json["question7_happened"]["datagrams_sent"]
        .as_u64()
        .unwrap_or(0);
    let edge_repairs = edge_json["question4_errors"]["repairs_served"]
        .as_u64()
        .unwrap_or(0);
    let edge_ticks = edge_json["question7_happened"]["ticks_published"]
        .as_u64()
        .unwrap_or(0);
    let fanout_dgrams = edge_sent.saturating_sub(edge_repairs);
    let body_set_single_mtu = edge_ticks * u64::from(swarm_sockets);
    assert!(edge_ticks > 0, "expected published edge ticks");
    assert!(
        fanout_dgrams > 0 && fanout_dgrams <= body_set_single_mtu,
        "expected single-datagram AoI edge fanout ({fanout_dgrams}) within bound 1..={body_set_single_mtu}"
    );
    assert!(
        edge_json["question3_limits"]["max_datagram_bytes"]
            .as_u64()
            .unwrap_or(0)
            <= 1200
    );
    assert!(
        swm_json["question3_limits"]["max_datagram_bytes"]
            .as_u64()
            .unwrap_or(0)
            <= 1200
    );

    assert_eq!(swm_json["question4_errors"]["forged_batches_sent"], 10);
    assert!(
        srv_json["question4_errors"]["forged_batches_rejected"]
            .as_u64()
            .unwrap_or(0)
            >= 10
    );
    assert_eq!(srv_json["question4_errors"]["forged_inputs_accepted"], 0);
    assert_eq!(swm_json["question4_errors"]["forged_inputs_accepted"], 0);
    assert_eq!(swm_json["question4_errors"]["forged_batches_rejected"], 10);

    assert_eq!(swm_json["question4_errors"]["tamper_sent"], 10);
    assert_eq!(edge_json["question4_errors"]["tamper_rejected"], 10);
    assert_eq!(srv_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["aead_clean_failures"], 0);
    assert_eq!(swm_json["question4_errors"]["decode_errors"], 0);
    assert_eq!(swm_json["question4_errors"]["gaps_over_500ms"], 0);
    assert_eq!(swm_json["question4_errors"]["seq_gaps_post_repair"], 0);
    assert_eq!(swm_json["question4_errors"]["keyframe_hash_mismatches"], 0);
    assert_eq!(srv_json["question4_errors"]["keyframe_hash_mismatches"], 0);

    let checked = swm_json["question7_happened"]["reconstruction_samples_checked"]
        .as_u64()
        .unwrap_or(0);
    let within_eps_pct = swm_json["question7_happened"]["reconstruction_within_eps_pct"]
        .as_f64()
        .unwrap_or(0.0);
    assert!(checked > 0, "expected reconstruction samples checked");
    assert!(
        within_eps_pct >= 99.9,
        "expected reconstruction_within_eps_pct >= 99.9, got {within_eps_pct} (checked={checked})"
    );
    assert!(
        swm_json["question7_happened"]["state_checksums_matched"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );

    let _ = fs::remove_dir_all(&dir);
}

fn write_server_only_direct_run(
    dir: &Path,
    scenario: &str,
    side: &str,
    run_index: u32,
    timestamp_ms: u64,
) {
    let val = serde_json::json!({
        "schema": "strata.netbench.report/v1",
        "run": {
            "id": format!("{scenario}-server-{side}-r{run_index}"),
            "role": "server",
            "scenario": scenario,
            "side": side,
            "pair_index": run_index,
            "run_index": run_index,
            "timestamp_ms": timestamp_ms,
            "git_sha": "abc1234",
            "profile": "release",
            "host_os": "macos",
            "host_ncpu": 12,
            "loadavg_start": "1.0 1.0 1.0",
            "loadavg_end": "1.0 1.0 1.0",
            "duration_s": 120,
            "warmup_s": 10
        },
        "question1_limiter": {
            "sim_busy_pct": 12.0,
            "encoder_busy_mean_pct": 8.0,
            "encoder_busy_max_pct": 16.0,
            "io_busy_pct": 4.0,
            "worker_busy_pct": [],
            "generator_busy_max_pct": 0.0,
            "cpu_thread_busy_pct": 32.0,
            "ps_cpu_samples": [],
            "limiter_tag": "sim_core"
        },
        "question2_tuning": {
            "profile": "release",
            "so_rcvbuf_requested": 4194304,
            "so_rcvbuf_actual": 4194304,
            "so_sndbuf_requested": 4194304,
            "so_sndbuf_actual": 4194304,
            "ulimit_n": 65536,
            "pacing_mode": "direct-Server-60hz-sim-30hz-net",
            "worker_count": 2,
            "wire_version": 2,
            "repair_enabled": true,
            "rustflags": ""
        },
        "question3_limits": {
            "tx_bytes_per_s": 400000.0,
            "rx_bytes_per_s": 50000.0,
            "tx_datagrams_per_s": 3840.0,
            "rx_datagrams_per_s": 7680.0,
            "uplink_mean_mbps": 0.0,
            "uplink_1s_p99_mbps": 0.0,
            "edge_to_host_mbps": 0.0,
            "host_to_edge_mbps": 0.0,
            "link_cap_mbps": 0.0,
            "cap_share_pct": 0.0,
            "deferred_bytes": 0,
            "max_datagram_bytes": 800,
            "ops_per_s": 7680.0,
            "estimated_core_cost": 0.3
        },
        "question4_errors": {
            "send_errors": 0,
            "recv_errors": 0,
            "aead_clean_failures": 0,
            "tamper_sent": 0,
            "tamper_rejected": 0,
            "forged_batches_sent": 0,
            "forged_batches_rejected": 0,
            "forged_inputs_accepted": 0,
            "decode_errors": 0,
            "netstat_full_buffer_drops_delta": 0,
            "seq_gaps_pre_repair": 0,
            "seq_gaps_post_repair": 0,
            "gaps_over_500ms": 0,
            "stall_ticks_max": 0,
            "keyframe_hash_mismatches": 0,
            "bind_attempted": 0,
            "bind_succeeded": 0,
            "eaddrinuse_count": 0,
            "measured_loss_pct": 0.0,
            "injected_loss_pct": 0.0,
            "repairs_served": 0,
            "repairs_received": 0
        },
        "question5_repeatability": {
            "pair_index": run_index,
            "of": 2,
            "order": side,
            "run_index": run_index,
            "side": side,
            "median_summary": {}
        },
        "question6_assumptions": {
            "client_apply_latency_p50_ms": 0.0,
            "client_apply_latency_p99_ms": 0.0,
            "client_apply_latency_p999_ms": 0.0,
            "per_client_downlink_kbps_median": 3.2,
            "per_client_downlink_kbps_p99": 4.8,
            "sim_share_of_tick_pct": 50.0,
            "synthetic_body_replication": false,
            "notes": ["server-only negative test"]
        },
        "question7_happened": {
            "datagrams_sent": 10000,
            "datagrams_received": 10000,
            "ticks_stepped": 6600,
            "ticks_published": 3300,
            "ticks_applied": 0,
            "reconstruction_samples_checked": 0,
            "reconstruction_within_eps": 0,
            "reconstruction_within_eps_pct": 0.0,
            "state_checksums_matched": 0,
            "encoded_bytes_consumed": 500000,
            "snapshot_clone_count": 0,
            "edge_baseline_bytes_per_seat": 0,
            "occupancy_idempotent_pct": 0.0
        },
        "timing": {
            "sim_core_step_ms": {"p50": 2.0, "p99": 4.0, "p999": 5.0, "max": 6.0, "mean": 2.2, "samples": 100},
            "encode_ms": {"p50": 1.0, "p99": 2.0, "p999": 3.0, "max": 4.0, "mean": 1.2, "samples": 100},
            "send_ms": {"p50": 0.5, "p99": 1.0, "p999": 1.5, "max": 2.0, "mean": 0.6, "samples": 100},
            "server_tick_total_ms": {"p50": 3.5, "p99": 7.0, "p999": 8.0, "max": 9.0, "mean": 4.0, "samples": 100},
            "edge_tick_ms": {"p50": 0.0, "p99": 0.0, "p999": 0.0, "max": 0.0, "mean": 0.0, "samples": 0}
        },
        "validity": {
            "generator_lag_max_ms": 0.0,
            "windows_total": 0,
            "windows_rejected": 0,
            "invalid_windows_pct": 0.0,
            "valid": true
        }
    });
    let file = dir.join(format!("server-{side}-r{run_index}.json"));
    fs::write(file, serde_json::to_string_pretty(&val).expect("ser")).expect("write server run");
}

#[test]
fn smoke_report_server_only_missing_evidence_is_inconclusive() {
    let dir = temp_test_dir("report-missing-evidence");
    let sc_dir = dir.join("a128-direct");
    fs::create_dir_all(&sc_dir).expect("mkdir");
    for k in 1u32..=2 {
        let base_ts = u64::from(k) * 10_000;
        write_server_only_direct_run(&sc_dir, "a128-direct", "A", k, base_ts);
        write_server_only_direct_run(&sc_dir, "a128-direct", "B", k, base_ts + 5_000);
    }

    let out_md = dir.join("MISSING-EVIDENCE.md");
    let out = Command::new(bin_path())
        .args([
            "report",
            "--in",
            dir.to_str().expect("dir"),
            "--all",
            "--allow-min-pairs",
            "2",
            "--out",
            out_md.to_str().expect("out_md"),
        ])
        .output()
        .expect("run report missing evidence");
    assert!(
        out.status.success(),
        "report failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out_json = read_json(&dir.join("MISSING-EVIDENCE.json"));
    assert_has_all_seven_questions(&out_json);
    assert_ne!(out_json["verdict"], "PASS");
    assert_eq!(out_json["verdict"], "INCONCLUSIVE");
    assert_ne!(out_json["scenarios"][0]["verdict"], "PASS");
    assert_eq!(out_json["scenarios"][0]["verdict"], "INCONCLUSIVE");

    let _ = fs::remove_dir_all(&dir);
}
