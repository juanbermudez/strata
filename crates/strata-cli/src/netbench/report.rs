use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    median_f64, min_max_f64, parse_next_arg, parse_u32, NetbenchReport, SCHEMA_VERSION,
};

#[derive(Clone, Debug)]
struct ReportArgs {
    in_dir: String,
    scenario: Option<String>,
    pairs: u32,
    allow_min_pairs: Option<u32>,
    expected_order: Option<String>,
    matrix: String,
    out: Option<String>,
}

fn parse_args(args: &[String]) -> Result<ReportArgs, String> {
    let mut in_dir: Option<String> = None;
    let mut scenario: Option<String> = None;
    let mut pairs = 5u32;
    let mut allow_min_pairs: Option<u32> = None;
    let mut expected_order: Option<String> = None;
    let mut matrix = String::from("g0");
    let mut out: Option<String> = None;

    let mut idx = 0usize;
    while idx < args.len() {
        match args[idx].as_str() {
            "--in" => {
                in_dir = Some(parse_next_arg(args, &mut idx, "--in")?.to_string());
            }
            "--all" => {
                scenario = None;
            }
            "--scenario" => {
                scenario = Some(parse_next_arg(args, &mut idx, "--scenario")?.to_string());
            }
            "--pairs" => {
                let v = parse_next_arg(args, &mut idx, "--pairs")?;
                pairs = parse_u32(v, "--pairs")?;
            }
            "--allow-min-pairs" => {
                let v = parse_next_arg(args, &mut idx, "--allow-min-pairs")?;
                allow_min_pairs = Some(parse_u32(v, "--allow-min-pairs")?);
            }
            "--order" => {
                expected_order = Some(parse_next_arg(args, &mut idx, "--order")?.to_string());
            }
            "--matrix" => {
                matrix = parse_next_arg(args, &mut idx, "--matrix")?.to_string();
            }
            "--out" => {
                out = Some(parse_next_arg(args, &mut idx, "--out")?.to_string());
            }
            other => return Err(format!("unknown report flag '{other}'")),
        }
        idx += 1;
    }

    let in_dir = in_dir.ok_or_else(|| "report requires --in <dir>".to_string())?;

    Ok(ReportArgs {
        in_dir,
        scenario,
        pairs,
        allow_min_pairs,
        expected_order,
        matrix,
        out,
    })
}

fn collect_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !root.exists() {
        return Err(format!("input directory does not exist: {}", root.display()));
    }
    let entries = fs::read_dir(root)
        .map_err(|e| format!("failed to read dir {}: {e}", root.display()))?;
    let mut sorted: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        sorted.push(entry.path());
    }
    sorted.sort();
    for path in sorted {
        if path.is_dir() {
            collect_files(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn parse_netstat_full_buf_drops(text: &str) -> u64 {
    let mut total = 0u64;
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("dropped due to full socket buffers")
            || lower.contains("rcvbuferrors")
            || lower.contains("receive buffer errors")
        {
            for tok in line.split_whitespace() {
                if let Ok(v) = tok.trim_matches(':').parse::<u64>() {
                    total = total.saturating_add(v);
                    break;
                }
            }
        }
    }
    total
}

fn parse_ps_cpu_samples(text: &str) -> Vec<f64> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Ok(val) = trimmed.parse::<f64>() {
            if val.is_finite() && val >= 0.0 {
                out.push(val);
            }
        }
    }
    out
}

fn verify_required_question_keys(val: &serde_json::Value, path: &Path) -> Result<(), String> {
    let required = [
        "question1_limiter",
        "question2_tuning",
        "question3_limits",
        "question4_errors",
        "question5_repeatability",
        "question6_assumptions",
        "question7_happened",
    ];
    for key in required {
        if val.get(key).is_none() {
            return Err(format!(
                "report {} missing required benchmark-checklist block '{key}'",
                path.display()
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct MergedRun {
    side: String,
    run_index: u32,
    timestamp_ms: u64,
    server: Option<NetbenchReport>,
    edge: Option<NetbenchReport>,
    swarm: Option<NetbenchReport>,
    codec: Option<NetbenchReport>,
    ps_cpu_samples: Vec<f64>,
    netstat_drops_delta: u64,
}

impl MergedRun {
    fn primary(&self) -> Option<&NetbenchReport> {
        self.server
            .as_ref()
            .or(self.edge.as_ref())
            .or(self.codec.as_ref())
            .or(self.swarm.as_ref())
    }

    fn limiter_tag(&self) -> String {
        for r in [
            self.server.as_ref(),
            self.edge.as_ref(),
            self.codec.as_ref(),
            self.swarm.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !r.question1_limiter.limiter_tag.is_empty()
                && r.question1_limiter.limiter_tag != "unclassified"
            {
                return r.question1_limiter.limiter_tag.clone();
            }
        }
        String::new()
    }

    fn per_client_dl_kbps_median(&self) -> f64 {
        if let Some(c) = self.codec.as_ref().and_then(|r| r.codec_replay.as_ref()) {
            return c.per_client_kbps_median;
        }
        if let Some(s) = self.swarm.as_ref() {
            if s.question6_assumptions.per_client_downlink_kbps_median > 0.0 {
                return s.question6_assumptions.per_client_downlink_kbps_median;
            }
        }
        self.server
            .as_ref()
            .map_or(0.0, |r| r.question6_assumptions.per_client_downlink_kbps_median)
    }

    fn per_client_dl_kbps_p99(&self) -> f64 {
        if let Some(c) = self.codec.as_ref().and_then(|r| r.codec_replay.as_ref()) {
            return c.per_client_kbps_p99;
        }
        if let Some(s) = self.swarm.as_ref() {
            if s.question6_assumptions.per_client_downlink_kbps_p99 > 0.0 {
                return s.question6_assumptions.per_client_downlink_kbps_p99;
            }
        }
        self.server
            .as_ref()
            .map_or(0.0, |r| r.question6_assumptions.per_client_downlink_kbps_p99)
    }

    fn max_datagram_bytes(&self) -> usize {
        [
            self.server.as_ref(),
            self.edge.as_ref(),
            self.swarm.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|r| r.question3_limits.max_datagram_bytes)
        .max()
        .unwrap_or(0)
    }

    fn aead_clean_failures(&self) -> u64 {
        [
            self.server.as_ref(),
            self.edge.as_ref(),
            self.swarm.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|r| r.question4_errors.aead_clean_failures)
        .sum()
    }

    fn tamper_sent(&self) -> u64 {
        self.swarm
            .as_ref()
            .map_or(0, |r| r.question4_errors.tamper_sent)
    }

    fn tamper_rejected(&self) -> u64 {
        let srv_rej = self
            .server
            .as_ref()
            .map_or(0, |r| r.question4_errors.tamper_rejected);
        let edge_rej = self
            .edge
            .as_ref()
            .map_or(0, |r| r.question4_errors.tamper_rejected);
        srv_rej.max(edge_rej)
    }

    fn decode_errors(&self) -> u64 {
        [
            self.codec.as_ref(),
            self.server.as_ref(),
            self.edge.as_ref(),
            self.swarm.as_ref(),
        ]
        .into_iter()
        .flatten()
        .map(|r| r.question4_errors.decode_errors)
        .sum()
    }

    fn invalid_windows_pct(&self) -> f64 {
        self.swarm
            .as_ref()
            .map_or(0.0, |r| r.validity.invalid_windows_pct)
    }

    fn swarm_cpu_per_thread_pct(&self) -> f64 {
        if let Some(s) = self.swarm.as_ref() {
            if !self.ps_cpu_samples.is_empty() {
                let mean_ps =
                    self.ps_cpu_samples.iter().sum::<f64>() / (self.ps_cpu_samples.len() as f64);
                let threads = s.question2_tuning.worker_count.max(1) as f64;
                return mean_ps / threads;
            }
            return s.question1_limiter.cpu_thread_busy_pct;
        }
        0.0
    }
}

#[derive(Clone, Debug, Serialize)]
struct MetricRange {
    median: f64,
    min: f64,
    max: f64,
}

impl MetricRange {
    fn from_values(vals: &[f64]) -> Self {
        let (min, max) = min_max_f64(vals);
        Self {
            median: median_f64(vals),
            min,
            max,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct MatrixCheckResult {
    metric: String,
    is_correctness: bool,
    threshold: String,
    observed: String,
    passed: bool,
    fallback_action: String,
}

#[derive(Clone, Debug, Serialize)]
struct ScenarioReportSummary {
    scenario: String,
    verdict: String,
    pairs_observed: usize,
    order_observed: String,
    side_a_metrics: BTreeMap<String, MetricRange>,
    side_b_metrics: BTreeMap<String, MetricRange>,
    checks: Vec<MatrixCheckResult>,
    question1_limiter: serde_json::Value,
    question2_tuning: serde_json::Value,
    question3_limits: serde_json::Value,
    question4_errors: serde_json::Value,
    question5_repeatability: serde_json::Value,
    question6_assumptions: serde_json::Value,
    question7_happened: serde_json::Value,
}

#[derive(Clone, Debug, Serialize)]
struct AggregateReport {
    schema: String,
    matrix: String,
    verdict: String,
    scenarios: Vec<ScenarioReportSummary>,
    question1_limiter: serde_json::Value,
    question2_tuning: serde_json::Value,
    question3_limits: serde_json::Value,
    question4_errors: serde_json::Value,
    question5_repeatability: serde_json::Value,
    question6_assumptions: serde_json::Value,
    question7_happened: serde_json::Value,
}

fn summarize_side_metrics(runs: &[MergedRun]) -> BTreeMap<String, MetricRange> {
    let mut map = BTreeMap::new();
    let collect = |f: &dyn Fn(&MergedRun) -> f64| -> MetricRange {
        let vals: Vec<f64> = runs.iter().map(f).collect();
        MetricRange::from_values(&vals)
    };
    map.insert(
        "per_client_downlink_kbps_median".into(),
        collect(&|r| r.per_client_dl_kbps_median()),
    );
    map.insert(
        "per_client_downlink_kbps_p99".into(),
        collect(&|r| r.per_client_dl_kbps_p99()),
    );
    map.insert(
        "sim_core_step_p99_ms".into(),
        collect(&|r| {
            r.server
                .as_ref()
                .map_or(0.0, |s| s.timing.sim_core_step_ms.p99)
        }),
    );
    map.insert(
        "server_tick_total_p99_ms".into(),
        collect(&|r| {
            r.server
                .as_ref()
                .map_or(0.0, |s| s.timing.server_tick_total_ms.p99)
        }),
    );
    map.insert(
        "encoder_busy_max_pct".into(),
        collect(&|r| {
            r.server
                .as_ref()
                .map_or(0.0, |s| s.question1_limiter.encoder_busy_max_pct)
        }),
    );
    map.insert(
        "client_apply_latency_p99_ms".into(),
        collect(&|r| {
            r.swarm
                .as_ref()
                .map_or(0.0, |s| s.question6_assumptions.client_apply_latency_p99_ms)
        }),
    );
    map.insert(
        "client_apply_latency_p999_ms".into(),
        collect(&|r| {
            r.swarm
                .as_ref()
                .map_or(0.0, |s| s.question6_assumptions.client_apply_latency_p999_ms)
        }),
    );
    map.insert(
        "uplink_1s_p99_mbps".into(),
        collect(&|r| {
            r.server
                .as_ref()
                .map_or(0.0, |s| s.question3_limits.uplink_1s_p99_mbps)
        }),
    );
    map.insert(
        "edge_to_host_mbps".into(),
        collect(&|r| {
            r.edge
                .as_ref()
                .map_or(0.0, |e| e.question3_limits.edge_to_host_mbps)
        }),
    );
    map.insert(
        "edge_cpu_busy_pct".into(),
        collect(&|r| {
            r.edge
                .as_ref()
                .map_or(0.0, |e| e.question1_limiter.cpu_thread_busy_pct)
        }),
    );
    map.insert(
        "edge_tick_p99_ms".into(),
        collect(&|r| r.edge.as_ref().map_or(0.0, |e| e.timing.edge_tick_ms.p99)),
    );
    map.insert(
        "measured_loss_pct".into(),
        collect(&|r| {
            r.swarm
                .as_ref()
                .map_or(0.0, |s| s.question4_errors.measured_loss_pct)
        }),
    );
    if runs
        .iter()
        .any(|r| r.codec.as_ref().and_then(|c| c.codec_replay.as_ref()).is_some())
    {
        map.insert(
            "reduction_vs_raw32".into(),
            collect(&|r| {
                r.codec
                    .as_ref()
                    .and_then(|c| c.codec_replay.as_ref())
                    .map_or(0.0, |m| m.reduction_vs_raw32)
            }),
        );
        map.insert(
            "mean_bytes_per_active_body_update".into(),
            collect(&|r| {
                r.codec
                    .as_ref()
                    .and_then(|c| c.codec_replay.as_ref())
                    .map_or(0.0, |m| m.mean_bytes_per_active_body_update)
            }),
        );
    }
    map
}

fn evaluate_scenario_checks(
    scenario: &str,
    runs_b: &[MergedRun],
    side_b_metrics: &BTreeMap<String, MetricRange>,
) -> Vec<MatrixCheckResult> {
    let mut checks = Vec::new();
    let get_med = |k: &str| side_b_metrics.get(k).map_or(0.0, |m| m.median);

    if scenario.contains("x1-codec") || scenario.contains("codec") {
        let dl_med = get_med("per_client_downlink_kbps_median");
        let dl_p99 = get_med("per_client_downlink_kbps_p99");
        checks.push(MatrixCheckResult {
            metric: "Per-client downlink at 128 recipients".into(),
            is_correctness: false,
            threshold: "median <= 4.7 KB/s, p99 <= 8.0 KB/s".into(),
            observed: format!("median={dl_med:.2} KB/s, p99={dl_p99:.2} KB/s"),
            passed: dl_med <= 4.7 && dl_p99 <= 8.0,
            fallback_action: "Re-lock bit split; lower quiet-tick rate to 10 Hz; re-run X1".into(),
        });

        let red = get_med("reduction_vs_raw32");
        checks.push(MatrixCheckResult {
            metric: "Reduction vs raw 32 B".into(),
            is_correctness: false,
            threshold: ">= 6.2x".into(),
            observed: format!("{red:.2}x"),
            passed: red >= 6.2,
            fallback_action: "If KB/s passes record; else re-lock bit split".into(),
        });

        let mean_b = get_med("mean_bytes_per_active_body_update");
        checks.push(MatrixCheckResult {
            metric: "Bytes per active body update".into(),
            is_correctness: false,
            threshold: "mean <= 10 B".into(),
            observed: format!("{mean_b:.2} B"),
            passed: mean_b <= 10.0,
            fallback_action: "Move heat bins to 2 Hz only; re-run".into(),
        });

        let all_decode_zero = runs_b.iter().all(|r| r.decode_errors() == 0);
        let min_occ = runs_b
            .iter()
            .filter_map(|r| r.codec.as_ref().and_then(|c| c.codec_replay.as_ref()))
            .map(|m| m.occupancy_idempotent_pct)
            .fold(100.0f64, f64::min);
        checks.push(MatrixCheckResult {
            metric: "Decode errors and occupancy idempotency".into(),
            is_correctness: true,
            threshold: "0 decode errors; 100% occupancy idempotent".into(),
            observed: format!(
                "decode_zero={all_decode_zero}, min_occupancy_idempotent={min_occ:.2}%"
            ),
            passed: all_decode_zero && (min_occ - 100.0).abs() < 1e-6,
            fallback_action: "FAIL: Fix codec".into(),
        });
    } else if scenario.contains("128-direct") {
        let tick_p99 = get_med("server_tick_total_p99_ms");
        checks.push(MatrixCheckResult {
            metric: "Server tick total".into(),
            is_correctness: false,
            threshold: "p99 <= 12 ms".into(),
            observed: format!("{tick_p99:.2} ms"),
            passed: tick_p99 <= 12.0,
            fallback_action: "Add 1 encoder worker; re-run; else CONDITIONAL WP-M4.5".into(),
        });

        let dl_med = get_med("per_client_downlink_kbps_median");
        let dl_p99 = get_med("per_client_downlink_kbps_p99");
        let max_dg = runs_b.iter().map(|r| r.max_datagram_bytes()).max().unwrap_or(0);
        checks.push(MatrixCheckResult {
            metric: "Per-client downlink".into(),
            is_correctness: false,
            threshold: "median <= 4.7 KB/s, p99 <= 8.0 KB/s, max datagram <= 1200 B".into(),
            observed: format!("median={dl_med:.2} KB/s, p99={dl_p99:.2} KB/s, max={max_dg} B"),
            passed: dl_med <= 4.7 && dl_p99 <= 8.0 && max_dg <= 1200,
            fallback_action: "Tighten AoI rings (16->12 near, far 5->3 Hz); re-run".into(),
        });

        let is_g0b = scenario.starts_with("b128");
        let (lat_val, lat_thresh, lat_ok) = if is_g0b {
            let v = get_med("client_apply_latency_p999_ms");
            (v, "G0-B p99.9 <= 100 ms", v <= 100.0)
        } else {
            let v = get_med("client_apply_latency_p99_ms");
            (v, "G0-A p99 <= 5 ms", v <= 5.0)
        };
        checks.push(MatrixCheckResult {
            metric: "Client apply latency".into(),
            is_correctness: false,
            threshold: lat_thresh.into(),
            observed: format!("{lat_val:.2} ms"),
            passed: lat_ok,
            fallback_action: "G0-B: deploy regional edge in M4".into(),
        });

        let all_repair_ok = runs_b.iter().all(|r| {
            r.swarm.as_ref().is_none_or(|s| {
                s.question4_errors.gaps_over_500ms == 0
                    && s.question4_errors.stall_ticks_max < 120
            })
        });
        checks.push(MatrixCheckResult {
            metric: "Post-repair gaps".into(),
            is_correctness: true,
            threshold: "0 gaps > 500 ms; stall_ticks_max < 120".into(),
            observed: format!("all_runs_ok={all_repair_ok}"),
            passed: all_repair_ok,
            fallback_action: "FAIL: Fix repair window or history size".into(),
        });

        let all_aead_ok = runs_b.iter().all(|r| {
            r.aead_clean_failures() == 0 && r.tamper_rejected() >= r.tamper_sent()
        });
        checks.push(MatrixCheckResult {
            metric: "AEAD authentication".into(),
            is_correctness: true,
            threshold: "0 clean tag failures; 100% tampered rejected".into(),
            observed: format!("all_runs_ok={all_aead_ok}"),
            passed: all_aead_ok,
            fallback_action: "FAIL: Fix AEAD verification".into(),
        });

        let all_state_ok = runs_b.iter().all(|r| {
            r.swarm.as_ref().is_none_or(|s| {
                s.question7_happened.reconstruction_within_eps_pct >= 99.9
                    && s.question4_errors.keyframe_hash_mismatches == 0
            })
        });
        checks.push(MatrixCheckResult {
            metric: "State reconstruction and keyframe hash".into(),
            is_correctness: true,
            threshold: ">= 99.9% within epsilon(d); 0 keyframe hash mismatches".into(),
            observed: format!("all_runs_ok={all_state_ok}"),
            passed: all_state_ok,
            fallback_action: "FAIL: Fix codec or keyframe digest".into(),
        });
    } else if scenario.contains("256-direct") {
        let sim_p99 = get_med("sim_core_step_p99_ms");
        checks.push(MatrixCheckResult {
            metric: "Sim Core step".into(),
            is_correctness: false,
            threshold: "p99 <= 12 ms".into(),
            observed: format!("{sim_p99:.2} ms"),
            passed: sim_p99 <= 12.0,
            fallback_action: "Schedule WP-M4.5 intra-tick fork-join or cap official sieges at 128p"
                .into(),
        });

        let tick_p99 = get_med("server_tick_total_p99_ms");
        checks.push(MatrixCheckResult {
            metric: "Server tick total".into(),
            is_correctness: false,
            threshold: "p99 <= 25 ms".into(),
            observed: format!("{tick_p99:.2} ms"),
            passed: tick_p99 <= 25.0,
            fallback_action: "Try --encoder-workers 3; else cap official at 128p".into(),
        });

        let enc_busy = get_med("encoder_busy_max_pct");
        checks.push(MatrixCheckResult {
            metric: "Encoder worker busy".into(),
            is_correctness: false,
            threshold: "each <= 70%".into(),
            observed: format!("{enc_busy:.1}%"),
            passed: enc_busy <= 70.0,
            fallback_action: "Add encoder worker; re-run".into(),
        });
    } else if scenario.contains("128-edge") || scenario.contains("home-edge") {
        let ul_p99 = get_med("uplink_1s_p99_mbps");
        checks.push(MatrixCheckResult {
            metric: "Host to edge uplink".into(),
            is_correctness: false,
            threshold: "1s p99 <= 0.60 Mbps".into(),
            observed: format!("{ul_p99:.3} Mbps"),
            passed: ul_p99 <= 0.60,
            fallback_action: "Tighten L1/L0 epsilon and rate; else cap edge rooms at 64p".into(),
        });

        let e2h = get_med("edge_to_host_mbps");
        checks.push(MatrixCheckResult {
            metric: "Edge to host sealed inputs".into(),
            is_correctness: false,
            threshold: "mean <= 0.35 Mbps".into(),
            observed: format!("{e2h:.3} Mbps"),
            passed: e2h <= 0.35,
            fallback_action: "Raise input batch to 2 ticks; re-run".into(),
        });

        let edge_cpu = get_med("edge_cpu_busy_pct");
        checks.push(MatrixCheckResult {
            metric: "Edge CPU per room".into(),
            is_correctness: false,
            threshold: "busy <= 5% of 1 core".into(),
            observed: format!("{edge_cpu:.2}%"),
            passed: edge_cpu <= 5.0,
            fallback_action: "CONDITIONAL: profile-driven fix in WP-M4.3".into(),
        });

        let all_sealing_ok = runs_b.iter().all(|r| {
            let srv_acc = r
                .server
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_inputs_accepted);
            let swm_acc = r
                .swarm
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_inputs_accepted);
            srv_acc == 0 && swm_acc == 0
        });
        checks.push(MatrixCheckResult {
            metric: "Input sealing".into(),
            is_correctness: true,
            threshold: "0 forged inputs accepted".into(),
            observed: format!("all_runs_ok={all_sealing_ok}"),
            passed: all_sealing_ok,
            fallback_action: "FAIL: Fix SealedInputBatch verification".into(),
        });
    } else if scenario.contains("5000-relay") || scenario.contains("relay") {
        let all_binds_ok = runs_b.iter().all(|r| {
            r.swarm.as_ref().is_none_or(|s| {
                s.question4_errors.bind_succeeded == s.question4_errors.bind_attempted
                    && s.question4_errors.eaddrinuse_count == 0
                    && s.question4_errors.bind_succeeded > 0
            })
        });
        checks.push(MatrixCheckResult {
            metric: "Socket bind".into(),
            is_correctness: true,
            threshold: "5000 / 5000 binds; 0 EADDRINUSE".into(),
            observed: format!("all_runs_ok={all_binds_ok}"),
            passed: all_binds_ok,
            fallback_action: "FAIL: Fix port plan".into(),
        });

        let max_drop_pct = runs_b
            .iter()
            .map(|r| {
                let dgrams = r
                    .edge
                    .as_ref()
                    .map_or(1, |e| e.question7_happened.datagrams_sent.max(1));
                (r.netstat_drops_delta as f64) * 100.0 / (dgrams as f64)
            })
            .fold(0.0f64, f64::max);
        checks.push(MatrixCheckResult {
            metric: "Kernel full-buffer drops".into(),
            is_correctness: false,
            threshold: "<= 0.01% of datagrams".into(),
            observed: format!("{max_drop_pct:.4}%"),
            passed: max_drop_pct <= 0.01,
            fallback_action: "Raise SO_RCVBUF up to 8 MiB; pace sends per room; re-run".into(),
        });

        let relay_tick = get_med("edge_tick_p99_ms");
        checks.push(MatrixCheckResult {
            metric: "Relay tick (ingest, seal, send)".into(),
            is_correctness: false,
            threshold: "p99 <= 33.3 ms".into(),
            observed: format!("{relay_tick:.2} ms"),
            passed: relay_tick <= 33.3,
            fallback_action: "CONDITIONAL: WP-M4.1 splits rooms across 2 socket threads".into(),
        });

        let loss_med = get_med("measured_loss_pct");
        let injected_loss = runs_b
            .first()
            .and_then(|r| r.swarm.as_ref())
            .map_or(0.0, |s| s.question4_errors.injected_loss_pct);
        let loss_ok = if injected_loss > 0.0 {
            (loss_med - injected_loss).abs() <= 0.3
        } else {
            true
        };
        checks.push(MatrixCheckResult {
            metric: "Measured loss vs injected".into(),
            is_correctness: false,
            threshold: "2.0% +/- 0.3%".into(),
            observed: format!("measured={loss_med:.2}%, injected={injected_loss:.2}%"),
            passed: loss_ok,
            fallback_action: "Check generator validity; re-run".into(),
        });

        let all_progress_ok = runs_b.iter().all(|r| {
            r.swarm.as_ref().is_none_or(|s| {
                s.question4_errors.seq_gaps_post_repair == 0
                    && s.question4_errors.stall_ticks_max < 120
            })
        });
        checks.push(MatrixCheckResult {
            metric: "Rollback progress".into(),
            is_correctness: true,
            threshold: "0 confirmed-tick gaps after repair; stall_ticks_max < 120".into(),
            observed: format!("all_runs_ok={all_progress_ok}"),
            passed: all_progress_ok,
            fallback_action: "FAIL: Fix repair pipeline".into(),
        });
    }

    let all_valid = runs_b.iter().all(|r| {
        r.invalid_windows_pct() <= 10.0 && r.swarm_cpu_per_thread_pct() < 70.0
    });
    let max_invalid = runs_b
        .iter()
        .map(|r| r.invalid_windows_pct())
        .fold(0.0f64, f64::max);
    let max_swarm_cpu = runs_b
        .iter()
        .map(|r| r.swarm_cpu_per_thread_pct())
        .fold(0.0f64, f64::max);
    checks.push(MatrixCheckResult {
        metric: "Generator validity".into(),
        is_correctness: true,
        threshold: "<= 10% rejected windows; swarm CPU < 70% per thread".into(),
        observed: format!(
            "max_invalid_windows={max_invalid:.1}%, max_swarm_cpu_per_thread={max_swarm_cpu:.1}%"
        ),
        passed: all_valid,
        fallback_action: "Re-run with more swarm threads or second swarm process".into(),
    });

    checks
}

fn render_markdown(agg: &AggregateReport) -> String {
    let mut md = String::new();
    md.push_str("# STRATA Gate G0 Netbench Report\n\n");
    md.push_str(&format!("- **Schema:** `{}`\n", agg.schema));
    md.push_str(&format!("- **Matrix:** `{}`\n", agg.matrix));
    md.push_str(&format!("- **Overall Verdict:** **{}**\n\n", agg.verdict));

    for sc in &agg.scenarios {
        md.push_str(&format!("## Scenario: `{}` ({})\n\n", sc.scenario, sc.verdict));
        md.push_str(&format!(
            "- Pairs observed: `{}` | Order: `{}`\n\n",
            sc.pairs_observed, sc.order_observed
        ));

        md.push_str("### Side A vs Side B Summary (Median and Min..Max Range)\n\n");
        md.push_str("| Metric | Side A Median (Min..Max) | Side B Median (Min..Max) |\n");
        md.push_str("|---|---:|---:|\n");
        for (k, b_val) in &sc.side_b_metrics {
            let a_str = sc
                .side_a_metrics
                .get(k)
                .map(|a| format!("{:.3} ({:.3}..{:.3})", a.median, a.min, a.max))
                .unwrap_or_else(|| "-".into());
            let b_str = format!("{:.3} ({:.3}..{:.3})", b_val.median, b_val.min, b_val.max);
            md.push_str(&format!("| `{k}` | {a_str} | {b_str} |\n"));
        }
        md.push('\n');

        md.push_str("### Gate Matrix Thresholds\n\n");
        md.push_str("| Metric | Kind | Threshold | Observed | Result | Action on Miss |\n");
        md.push_str("|---|---|---|---|---|---|\n");
        for c in &sc.checks {
            let kind = if c.is_correctness { "C" } else { "Perf" };
            let status = if c.passed { "PASS" } else { "MISS" };
            md.push_str(&format!(
                "| {} | {} | {} | {} | **{}** | {} |\n",
                c.metric, kind, c.threshold, c.observed, status, c.fallback_action
            ));
        }
        md.push('\n');

        md.push_str("### Benchmark Checklist Evidence\n\n");
        md.push_str(&format!("- `question1_limiter`: {}\n", sc.question1_limiter));
        md.push_str(&format!("- `question2_tuning`: {}\n", sc.question2_tuning));
        md.push_str(&format!("- `question3_limits`: {}\n", sc.question3_limits));
        md.push_str(&format!("- `question4_errors`: {}\n", sc.question4_errors));
        md.push_str(&format!(
            "- `question5_repeatability`: {}\n",
            sc.question5_repeatability
        ));
        md.push_str(&format!(
            "- `question6_assumptions`: {}\n",
            sc.question6_assumptions
        ));
        md.push_str(&format!("- `question7_happened`: {}\n\n", sc.question7_happened));
    }

    md
}

pub fn run(args: &[String]) -> Result<(), String> {
    let cfg = parse_args(args)?;
    let min_pairs = cfg.allow_min_pairs.unwrap_or(cfg.pairs) as usize;
    if min_pairs == 0 {
        return Err("minimum required pairs must be >= 1".to_string());
    }

    let mut all_files = Vec::new();
    collect_files(Path::new(&cfg.in_dir), &mut all_files)?;

    let mut netstat_before: BTreeMap<String, u64> = BTreeMap::new();
    let mut netstat_after: BTreeMap<String, u64> = BTreeMap::new();
    let mut ps_logs: BTreeMap<(String, String, u32), Vec<f64>> = BTreeMap::new();
    let mut grouped: BTreeMap<(String, String, u32), MergedRun> = BTreeMap::new();

    for path in &all_files {
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("global")
            .to_string();

        if fname.starts_with("netstat-") && fname.ends_with(".txt") {
            if let Ok(content) = fs::read_to_string(path) {
                let drops = parse_netstat_full_buf_drops(&content);
                if fname.contains("before") {
                    netstat_before.insert(parent_name, drops);
                } else if fname.contains("after") {
                    netstat_after.insert(parent_name, drops);
                }
            }
            continue;
        }

        if fname.starts_with("ps-") && fname.ends_with(".txt") {
            if let Ok(content) = fs::read_to_string(path) {
                let samples = parse_ps_cpu_samples(&content);
                let stem = fname.trim_start_matches("ps-").trim_end_matches(".txt");
                if let Some((side_part, run_part)) = stem.split_once("-r") {
                    if let Ok(ridx) = run_part.parse::<u32>() {
                        ps_logs.insert((parent_name, side_part.to_string(), ridx), samples);
                    }
                }
            }
            continue;
        }

        if !fname.ends_with(".json") {
            continue;
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let val: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| format!("invalid JSON in {}: {e}", path.display()))?;
        if val.get("schema").and_then(|v| v.as_str()) != Some(SCHEMA_VERSION) {
            continue;
        }
        if val.get("scenarios").is_some() {
            continue;
        }
        verify_required_question_keys(&val, path)?;

        let rep: NetbenchReport = serde_json::from_value(val)
            .map_err(|e| format!("failed to decode NetbenchReport {}: {e}", path.display()))?;

        if let Some(ref only_sc) = cfg.scenario {
            if rep.run.scenario != *only_sc {
                continue;
            }
        }

        let key = (
            rep.run.scenario.clone(),
            rep.run.side.clone(),
            rep.run.run_index,
        );
        let entry = grouped.entry(key).or_insert_with(|| MergedRun {
            side: rep.run.side.clone(),
            run_index: rep.run.run_index,
            timestamp_ms: rep.run.timestamp_ms,
            server: None,
            edge: None,
            swarm: None,
            codec: None,
            ps_cpu_samples: Vec::new(),
            netstat_drops_delta: 0,
        });
        if rep.run.timestamp_ms < entry.timestamp_ms || entry.timestamp_ms == 0 {
            entry.timestamp_ms = rep.run.timestamp_ms;
        }
        match rep.run.role.as_str() {
            "server" => entry.server = Some(rep),
            "edge" => entry.edge = Some(rep),
            "swarm" => entry.swarm = Some(rep),
            "codec-replay" => entry.codec = Some(rep),
            _ => {
                if entry.server.is_none() {
                    entry.server = Some(rep);
                }
            }
        }
    }

    if grouped.is_empty() {
        return Err(format!(
            "no valid {SCHEMA_VERSION} run artifacts found under {}",
            cfg.in_dir
        ));
    }

    let mut by_scenario: BTreeMap<String, Vec<MergedRun>> = BTreeMap::new();
    for ((sc, side, ridx), mut merged) in grouped {
        if let Some(samples) = ps_logs.get(&(sc.clone(), side.clone(), ridx)) {
            merged.ps_cpu_samples = samples.clone();
        }
        let b = netstat_before
            .get(&sc)
            .or_else(|| netstat_before.get("global"))
            .copied()
            .unwrap_or(0);
        let a = netstat_after
            .get(&sc)
            .or_else(|| netstat_after.get("global"))
            .copied()
            .unwrap_or(b);
        merged.netstat_drops_delta = a.saturating_sub(b);
        by_scenario.entry(sc).or_default().push(merged);
    }

    let mut scenario_summaries: Vec<ScenarioReportSummary> = Vec::new();
    let mut overall_fail = false;
    let mut overall_conditional = false;
    let mut overall_inconclusive = false;

    for (sc_name, mut runs) in by_scenario {
        runs.sort_by_key(|r| (r.timestamp_ms, r.run_index));

        let order_observed: String = runs.iter().map(|r| r.side.as_str()).collect();
        let runs_a: Vec<MergedRun> = runs.iter().filter(|r| r.side == "A").cloned().collect();
        let runs_b: Vec<MergedRun> = runs.iter().filter(|r| r.side == "B").cloned().collect();

        if runs_a.len() != runs_b.len() {
            return Err(format!(
                "scenario '{sc_name}' has mismatched side counts: A={}, B={}",
                runs_a.len(),
                runs_b.len()
            ));
        }
        if runs_a.len() < min_pairs {
            return Err(format!(
                "scenario '{sc_name}' has {} pairs, fewer than required minimum {}",
                runs_a.len(),
                min_pairs
            ));
        }

        let expected_alt: String = (0..runs_a.len()).map(|_| "AB").collect();
        if let Some(ref explicit_order) = cfg.expected_order {
            if order_observed != *explicit_order {
                return Err(format!(
                    "scenario '{sc_name}' run order '{order_observed}' does not match required '{explicit_order}'"
                ));
            }
        }
        if order_observed != expected_alt {
            return Err(format!(
                "scenario '{sc_name}' failed strict alternating order check: observed '{order_observed}', expected '{expected_alt}'"
            ));
        }

        let side_a_metrics = summarize_side_metrics(&runs_a);
        let side_b_metrics = summarize_side_metrics(&runs_b);
        let checks = evaluate_scenario_checks(&sc_name, &runs_b, &side_b_metrics);

        let limiters_b: Vec<String> = runs_b
            .iter()
            .map(|r| r.limiter_tag())
            .filter(|s| !s.is_empty())
            .collect();
        let has_named_limiter = limiters_b.len() == runs_b.len();

        let any_correctness_miss = checks.iter().any(|c| c.is_correctness && !c.passed);
        let any_perf_miss = checks.iter().any(|c| !c.is_correctness && !c.passed);

        let sc_verdict = if any_correctness_miss {
            overall_fail = true;
            "FAIL"
        } else if !has_named_limiter {
            overall_inconclusive = true;
            "INCONCLUSIVE"
        } else if any_perf_miss {
            overall_conditional = true;
            "CONDITIONAL PASS"
        } else {
            "PASS"
        };

        let sample_b = runs_b.first().and_then(|r| r.primary());
        let question1_limiter = serde_json::json!({
            "limiter_tags_side_b": limiters_b,
            "named_in_all_runs": has_named_limiter,
            "ps_cpu_samples_count": runs_b.iter().map(|r| r.ps_cpu_samples.len()).sum::<usize>(),
        });
        let question2_tuning = sample_b
            .map(|r| serde_json::to_value(&r.question2_tuning).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!({}));
        let question3_limits = sample_b
            .map(|r| serde_json::to_value(&r.question3_limits).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!({}));
        let question4_errors = serde_json::json!({
            "aead_clean_failures_total": runs_b.iter().map(|r| r.aead_clean_failures()).sum::<u64>(),
            "tamper_sent_total": runs_b.iter().map(|r| r.tamper_sent()).sum::<u64>(),
            "tamper_rejected_total": runs_b.iter().map(|r| r.tamper_rejected()).sum::<u64>(),
            "decode_errors_total": runs_b.iter().map(|r| r.decode_errors()).sum::<u64>(),
            "netstat_full_buffer_drops_delta_max": runs_b.iter().map(|r| r.netstat_drops_delta).max().unwrap_or(0),
        });
        let question5_repeatability = serde_json::json!({
            "pairs_observed": runs_a.len(),
            "order_observed": order_observed,
            "strict_alternating": true,
        });
        let question6_assumptions = sample_b
            .map(|r| serde_json::to_value(&r.question6_assumptions).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!({}));
        let question7_happened = sample_b
            .map(|r| serde_json::to_value(&r.question7_happened).unwrap_or_default())
            .unwrap_or_else(|| serde_json::json!({}));

        scenario_summaries.push(ScenarioReportSummary {
            scenario: sc_name,
            verdict: sc_verdict.to_string(),
            pairs_observed: runs_a.len(),
            order_observed,
            side_a_metrics,
            side_b_metrics,
            checks,
            question1_limiter,
            question2_tuning,
            question3_limits,
            question4_errors,
            question5_repeatability,
            question6_assumptions,
            question7_happened,
        });
    }

    let overall_verdict = if overall_fail {
        "FAIL"
    } else if overall_inconclusive {
        "INCONCLUSIVE"
    } else if overall_conditional {
        "CONDITIONAL PASS"
    } else {
        "PASS"
    };

    let agg = AggregateReport {
        schema: SCHEMA_VERSION.to_string(),
        matrix: cfg.matrix.clone(),
        verdict: overall_verdict.to_string(),
        question1_limiter: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question1_limiter)).collect::<BTreeMap<_, _>>()
        }),
        question2_tuning: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question2_tuning)).collect::<BTreeMap<_, _>>()
        }),
        question3_limits: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question3_limits)).collect::<BTreeMap<_, _>>()
        }),
        question4_errors: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question4_errors)).collect::<BTreeMap<_, _>>()
        }),
        question5_repeatability: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question5_repeatability)).collect::<BTreeMap<_, _>>()
        }),
        question6_assumptions: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question6_assumptions)).collect::<BTreeMap<_, _>>()
        }),
        question7_happened: serde_json::json!({
            "scenarios": scenario_summaries.iter().map(|s| (&s.scenario, &s.question7_happened)).collect::<BTreeMap<_, _>>()
        }),
        scenarios: scenario_summaries,
    };

    let json_text = serde_json::to_string_pretty(&agg)
        .map_err(|e| format!("failed to serialize aggregate report: {e}"))?;
    let md_text = render_markdown(&agg);

    if let Some(out_path) = cfg.out {
        let p = Path::new(&out_path);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
            }
        }
        if out_path.ends_with(".md") {
            fs::write(p, md_text)
                .map_err(|e| format!("failed to write markdown {out_path}: {e}"))?;
            let json_path = p.with_extension("json");
            fs::write(&json_path, format!("{json_text}\n"))
                .map_err(|e| format!("failed to write json {}: {e}", json_path.display()))?;
        } else {
            fs::write(p, format!("{json_text}\n"))
                .map_err(|e| format!("failed to write json {out_path}: {e}"))?;
            let md_path = p.with_extension("md");
            fs::write(&md_path, md_text)
                .map_err(|e| format!("failed to write markdown {}: {e}", md_path.display()))?;
        }
    } else {
        println!("{json_text}");
    }

    Ok(())
}
