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
    ps_swarm_cpu_samples: Vec<f64>,
    ps_present: bool,
    netstat_present: bool,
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

    fn per_client_dl_kbps_median(&self) -> Option<f64> {
        if let Some(c) = self.codec.as_ref().and_then(|r| r.codec_replay.as_ref()) {
            return Some(c.per_client_kbps_median);
        }
        if let Some(s) = self.swarm.as_ref() {
            if s.question6_assumptions.per_client_downlink_kbps_median > 0.0 {
                return Some(s.question6_assumptions.per_client_downlink_kbps_median);
            }
        }
        self.server
            .as_ref()
            .map(|r| r.question6_assumptions.per_client_downlink_kbps_median)
    }

    fn per_client_dl_kbps_p99(&self) -> Option<f64> {
        if let Some(c) = self.codec.as_ref().and_then(|r| r.codec_replay.as_ref()) {
            return Some(c.per_client_kbps_p99);
        }
        if let Some(s) = self.swarm.as_ref() {
            if s.question6_assumptions.per_client_downlink_kbps_p99 > 0.0 {
                return Some(s.question6_assumptions.per_client_downlink_kbps_p99);
            }
        }
        self.server
            .as_ref()
            .map(|r| r.question6_assumptions.per_client_downlink_kbps_p99)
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
            let preferred = if !self.ps_swarm_cpu_samples.is_empty() {
                &self.ps_swarm_cpu_samples
            } else {
                &self.ps_cpu_samples
            };
            if !preferred.is_empty() {
                let mean_ps = preferred.iter().sum::<f64>() / (preferred.len() as f64);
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
    missing_evidence: bool,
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
    let insert_if_complete =
        |map: &mut BTreeMap<String, MetricRange>, key: &str, f: &dyn Fn(&MergedRun) -> Option<f64>| {
            if runs.is_empty() {
                return;
            }
            let vals: Vec<f64> = runs.iter().filter_map(f).collect();
            if vals.len() == runs.len() {
                map.insert(key.to_string(), MetricRange::from_values(&vals));
            }
        };
    insert_if_complete(&mut map, "per_client_downlink_kbps_median", &|r| {
        r.per_client_dl_kbps_median()
    });
    insert_if_complete(&mut map, "per_client_downlink_kbps_p99", &|r| {
        r.per_client_dl_kbps_p99()
    });
    insert_if_complete(&mut map, "sim_core_step_p99_ms", &|r| {
        r.server.as_ref().map(|s| s.timing.sim_core_step_ms.p99)
    });
    insert_if_complete(&mut map, "server_tick_total_p99_ms", &|r| {
        r.server
            .as_ref()
            .map(|s| s.timing.server_tick_total_ms.p99)
    });
    insert_if_complete(&mut map, "encoder_busy_max_pct", &|r| {
        r.server
            .as_ref()
            .map(|s| s.question1_limiter.encoder_busy_max_pct)
    });
    insert_if_complete(&mut map, "client_apply_latency_p99_ms", &|r| {
        r.swarm
            .as_ref()
            .map(|s| s.question6_assumptions.client_apply_latency_p99_ms)
    });
    insert_if_complete(&mut map, "client_apply_latency_p999_ms", &|r| {
        r.swarm
            .as_ref()
            .map(|s| s.question6_assumptions.client_apply_latency_p999_ms)
    });
    insert_if_complete(&mut map, "uplink_1s_p99_mbps", &|r| {
        r.server
            .as_ref()
            .map(|s| s.question3_limits.uplink_1s_p99_mbps)
    });
    insert_if_complete(&mut map, "edge_to_host_mbps", &|r| {
        r.edge
            .as_ref()
            .map(|e| e.question3_limits.edge_to_host_mbps)
    });
    insert_if_complete(&mut map, "edge_cpu_busy_pct", &|r| {
        r.edge
            .as_ref()
            .map(|e| e.question1_limiter.cpu_thread_busy_pct)
    });
    insert_if_complete(&mut map, "edge_tick_p99_ms", &|r| {
        r.edge.as_ref().map(|e| e.timing.edge_tick_ms.p99)
    });
    insert_if_complete(&mut map, "measured_loss_pct", &|r| {
        r.swarm
            .as_ref()
            .map(|s| s.question4_errors.measured_loss_pct)
    });
    insert_if_complete(&mut map, "reduction_vs_raw32", &|r| {
        r.codec
            .as_ref()
            .and_then(|c| c.codec_replay.as_ref())
            .map(|m| m.reduction_vs_raw32)
    });
    insert_if_complete(&mut map, "mean_bytes_per_active_body_update", &|r| {
        r.codec
            .as_ref()
            .and_then(|c| c.codec_replay.as_ref())
            .map(|m| m.mean_bytes_per_active_body_update)
    });
    insert_if_complete(&mut map, "reconstruction_within_eps_pct", &|r| {
        r.swarm
            .as_ref()
            .map(|s| s.question7_happened.reconstruction_within_eps_pct)
            .or_else(|| {
                r.codec
                    .as_ref()
                    .map(|c| c.question7_happened.reconstruction_within_eps_pct)
            })
    });
    map
}

fn check_role_evidence(
    scenario: &str,
    runs_a: &[MergedRun],
    runs_b: &[MergedRun],
) -> Vec<String> {
    let mut missing = Vec::new();
    let is_codec = scenario.contains("x1-codec") || scenario.contains("codec");
    let is_edge = scenario.contains("128-edge") || scenario.contains("home-edge");
    let is_relay = scenario.contains("5000-relay") || scenario.contains("relay");
    let is_direct = scenario.contains("128-direct")
        || scenario.contains("256-direct")
        || scenario.contains("b128");

    for (label, runs, is_side_b) in [("A", runs_a, false), ("B", runs_b, true)] {
        for r in runs {
            if r.limiter_tag().is_empty() {
                missing.push(format!("{label}-r{}:missing_limiter_tag", r.run_index));
            }
            if is_codec {
                match r.codec.as_ref() {
                    None => missing.push(format!("{label}-r{}:missing_codec", r.run_index)),
                    Some(c) => {
                        if c.question7_happened.reconstruction_samples_checked == 0 {
                            missing.push(format!(
                                "{label}-r{}:zero_reconstruction_samples",
                                r.run_index
                            ));
                        }
                    }
                }
            } else if is_direct {
                if r.server.is_none() {
                    missing.push(format!("{label}-r{}:missing_server", r.run_index));
                }
                if r.swarm.is_none() {
                    missing.push(format!("{label}-r{}:missing_swarm", r.run_index));
                }
                if !r.netstat_present {
                    missing.push(format!("{label}-r{}:missing_netstat", r.run_index));
                }
                if !r.ps_present {
                    missing.push(format!("{label}-r{}:missing_ps", r.run_index));
                }
            } else if is_edge {
                if r.server.is_none() {
                    missing.push(format!("{label}-r{}:missing_server", r.run_index));
                }
                if r.swarm.is_none() {
                    missing.push(format!("{label}-r{}:missing_swarm", r.run_index));
                }
                if is_side_b && r.edge.is_none() {
                    missing.push(format!("{label}-r{}:missing_edge", r.run_index));
                }
                if !r.netstat_present {
                    missing.push(format!("{label}-r{}:missing_netstat", r.run_index));
                }
                if !r.ps_present {
                    missing.push(format!("{label}-r{}:missing_ps", r.run_index));
                }
            } else if is_relay {
                if r.edge.is_none() {
                    missing.push(format!("{label}-r{}:missing_edge", r.run_index));
                }
                if r.swarm.is_none() {
                    missing.push(format!("{label}-r{}:missing_swarm", r.run_index));
                }
                if !r.netstat_present {
                    missing.push(format!("{label}-r{}:missing_netstat", r.run_index));
                }
                if !r.ps_present {
                    missing.push(format!("{label}-r{}:missing_ps", r.run_index));
                }
            }
        }
    }
    missing
}

fn push_direct_correctness_checks(runs_b: &[MergedRun], checks: &mut Vec<MatrixCheckResult>) {
    let repair_missing = runs_b.iter().any(|r| {
        r.swarm
            .as_ref()
            .is_none_or(|s| s.question4_errors.injected_loss_pct <= 0.0)
    });
    let repair_ok = !repair_missing
        && runs_b.iter().all(|r| {
            r.swarm.as_ref().is_some_and(|s| {
                s.question4_errors.gaps_over_500ms == 0
                    && s.question4_errors.stall_ticks_max < 120
            })
        });
    checks.push(MatrixCheckResult {
        metric: "Post-repair gaps".into(),
        is_correctness: true,
        missing_evidence: repair_missing,
        threshold: "0 gaps > 500 ms; stall_ticks_max < 120; injected_loss > 0%".into(),
        observed: if repair_missing {
            "MISSING (swarm or injected_loss_pct == 0)".into()
        } else {
            format!("all_runs_ok={repair_ok}")
        },
        passed: repair_ok,
        fallback_action: "FAIL: Fix repair window or history size".into(),
    });

    let aead_clean_fail = runs_b.iter().any(|r| r.aead_clean_failures() > 0);
    let aead_missing = !aead_clean_fail
        && runs_b
            .iter()
            .any(|r| r.swarm.is_none() || r.server.is_none() || r.tamper_sent() == 0);
    let aead_ok = !aead_missing
        && runs_b.iter().all(|r| {
            r.tamper_sent() > 0
                && r.aead_clean_failures() == 0
                && r.tamper_rejected() == r.tamper_sent()
        });
    checks.push(MatrixCheckResult {
        metric: "AEAD authentication".into(),
        is_correctness: true,
        missing_evidence: aead_missing,
        threshold: "tamper_sent > 0; 0 clean tag failures; 100% tampered rejected".into(),
        observed: if aead_missing {
            "MISSING (swarm/server absent or tamper_sent == 0)".into()
        } else {
            format!("all_runs_ok={aead_ok}")
        },
        passed: aead_ok,
        fallback_action: "FAIL: Fix AEAD verification".into(),
    });

    let state_hard_fail = runs_b.iter().any(|r| {
        let srv_kf_bad = r
            .server
            .as_ref()
            .is_some_and(|s| s.question4_errors.keyframe_hash_mismatches > 0);
        let swm_bad = r.swarm.as_ref().is_some_and(|s| {
            s.question4_errors.keyframe_hash_mismatches > 0
                || (s.question7_happened.reconstruction_samples_checked > 0
                    && s.question7_happened.reconstruction_within_eps_pct < 99.9)
        });
        srv_kf_bad || swm_bad
    });
    let state_missing = !state_hard_fail
        && runs_b.iter().any(|r| {
            r.swarm.as_ref().is_none_or(|s| {
                s.question7_happened.reconstruction_samples_checked == 0
                    || s.question7_happened.state_checksums_matched == 0
            })
        });
    let state_ok = !state_hard_fail && !state_missing;
    checks.push(MatrixCheckResult {
        metric: "State reconstruction and keyframe hash".into(),
        is_correctness: true,
        missing_evidence: state_missing,
        threshold: ">= 99.9% within epsilon(d); samples > 0; checksums > 0; 0 mismatches".into(),
        observed: if state_missing {
            "MISSING (swarm absent, samples_checked == 0, or state_checksums_matched == 0)".into()
        } else {
            format!("all_runs_ok={state_ok}")
        },
        passed: state_ok,
        fallback_action: "FAIL: Fix codec or keyframe digest".into(),
    });
}

fn evaluate_scenario_checks(
    scenario: &str,
    runs_a: &[MergedRun],
    runs_b: &[MergedRun],
    side_b_metrics: &BTreeMap<String, MetricRange>,
) -> Vec<MatrixCheckResult> {
    let mut checks = Vec::new();
    let get_med = |k: &str| side_b_metrics.get(k).map(|m| m.median);
    let is_codec = scenario.contains("x1-codec") || scenario.contains("codec");

    let missing_items = check_role_evidence(scenario, runs_a, runs_b);
    if !missing_items.is_empty() {
        checks.push(MatrixCheckResult {
            metric: "Evidence completeness".into(),
            is_correctness: false,
            missing_evidence: true,
            threshold: "All expected roles, netstat, ps, and limiter_tag present on Side A & B"
                .into(),
            observed: format!("MISSING: {}", missing_items.join(", ")),
            passed: false,
            fallback_action: "INCONCLUSIVE: Collect complete A/B role and host evidence".into(),
        });
    }

    if is_codec {
        let dl_med = get_med("per_client_downlink_kbps_median");
        let dl_p99 = get_med("per_client_downlink_kbps_p99");
        let (dl_missing, dl_obs, dl_ok) = match (dl_med, dl_p99) {
            (Some(m), Some(p)) => (
                false,
                format!("median={m:.2} KB/s, p99={p:.2} KB/s"),
                m <= 4.7 && p <= 8.0,
            ),
            _ => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Per-client downlink at 128 recipients".into(),
            is_correctness: false,
            missing_evidence: dl_missing,
            threshold: "median <= 4.7 KB/s, p99 <= 8.0 KB/s".into(),
            observed: dl_obs,
            passed: dl_ok,
            fallback_action: "Re-lock bit split; lower quiet-tick rate to 10 Hz; re-run X1".into(),
        });

        let (red_missing, red_obs, red_ok) = match get_med("reduction_vs_raw32") {
            Some(red) => (false, format!("{red:.2}x"), red >= 6.2),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Reduction vs raw 32 B".into(),
            is_correctness: false,
            missing_evidence: red_missing,
            threshold: ">= 6.2x".into(),
            observed: red_obs,
            passed: red_ok,
            fallback_action: "If KB/s passes record; else re-lock bit split".into(),
        });

        let (mb_missing, mb_obs, mb_ok) = match get_med("mean_bytes_per_active_body_update") {
            Some(mean_b) => (false, format!("{mean_b:.2} B"), mean_b <= 10.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Bytes per active body update".into(),
            is_correctness: false,
            missing_evidence: mb_missing,
            threshold: "mean <= 10 B".into(),
            observed: mb_obs,
            passed: mb_ok,
            fallback_action: "Move heat bins to 2 Hz only; re-run".into(),
        });

        let codec_missing = runs_b.iter().any(|r| {
            r.codec.as_ref().is_none_or(|c| {
                c.codec_replay.is_none()
                    || c.question7_happened.reconstruction_samples_checked == 0
            })
        });
        let all_decode_zero = runs_b.iter().all(|r| r.decode_errors() == 0);
        let min_occ = runs_b
            .iter()
            .filter_map(|r| r.codec.as_ref().and_then(|c| c.codec_replay.as_ref()))
            .map(|m| m.occupancy_idempotent_pct)
            .fold(100.0f64, f64::min);
        let codec_hard_fail = !all_decode_zero || (min_occ - 100.0).abs() >= 1e-6;
        checks.push(MatrixCheckResult {
            metric: "Decode errors and occupancy idempotency".into(),
            is_correctness: true,
            missing_evidence: !codec_hard_fail && codec_missing,
            threshold: "0 decode errors; 100% occupancy idempotent; samples_checked > 0".into(),
            observed: if !codec_hard_fail && codec_missing {
                "MISSING (codec report or samples_checked == 0)".into()
            } else {
                format!(
                    "decode_zero={all_decode_zero}, min_occupancy_idempotent={min_occ:.2}%"
                )
            },
            passed: !codec_hard_fail && !codec_missing,
            fallback_action: "FAIL: Fix codec".into(),
        });
    } else if scenario.contains("128-direct") || scenario.starts_with("b128") {
        let (tick_missing, tick_obs, tick_ok) = match get_med("server_tick_total_p99_ms") {
            Some(v) => (false, format!("{v:.2} ms"), v <= 12.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Server tick total".into(),
            is_correctness: false,
            missing_evidence: tick_missing,
            threshold: "p99 <= 12 ms".into(),
            observed: tick_obs,
            passed: tick_ok,
            fallback_action: "Add 1 encoder worker; re-run; else CONDITIONAL: split the simulation step across threads".into(),
        });

        let max_dg = runs_b.iter().map(|r| r.max_datagram_bytes()).max().unwrap_or(0);
        let (dl_missing, dl_obs, dl_ok) = match (
            get_med("per_client_downlink_kbps_median"),
            get_med("per_client_downlink_kbps_p99"),
        ) {
            (Some(m), Some(p)) if max_dg > 0 => (
                false,
                format!("median={m:.2} KB/s, p99={p:.2} KB/s, max={max_dg} B"),
                m <= 4.7 && p <= 8.0 && max_dg <= 1200,
            ),
            _ => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Per-client downlink".into(),
            is_correctness: false,
            missing_evidence: dl_missing,
            threshold: "median <= 4.7 KB/s, p99 <= 8.0 KB/s, max datagram <= 1200 B".into(),
            observed: dl_obs,
            passed: dl_ok,
            fallback_action: "Tighten AoI rings (16->12 near, far 5->3 Hz); re-run".into(),
        });

        let is_g0b = scenario.starts_with("b128");
        let (lat_missing, lat_obs, lat_thresh, lat_ok) = if is_g0b {
            match get_med("client_apply_latency_p999_ms") {
                Some(v) => (false, format!("{v:.2} ms"), "G0-B p99.9 <= 100 ms", v <= 100.0),
                None => (true, "MISSING".into(), "G0-B p99.9 <= 100 ms", false),
            }
        } else {
            match get_med("client_apply_latency_p99_ms") {
                Some(v) => (false, format!("{v:.2} ms"), "G0-A p99 <= 5 ms", v <= 5.0),
                None => (true, "MISSING".into(), "G0-A p99 <= 5 ms", false),
            }
        };
        checks.push(MatrixCheckResult {
            metric: "Client apply latency".into(),
            is_correctness: false,
            missing_evidence: lat_missing,
            threshold: lat_thresh.into(),
            observed: lat_obs,
            passed: lat_ok,
            fallback_action: "G0-B: deploy regional edge in M4".into(),
        });

        push_direct_correctness_checks(runs_b, &mut checks);
    } else if scenario.contains("256-direct") {
        let (sim_missing, sim_obs, sim_ok) = match get_med("sim_core_step_p99_ms") {
            Some(v) => (false, format!("{v:.2} ms"), v <= 12.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Sim Core step".into(),
            is_correctness: false,
            missing_evidence: sim_missing,
            threshold: "p99 <= 12 ms".into(),
            observed: sim_obs,
            passed: sim_ok,
            fallback_action: "Split the simulation step across threads or cap rooms at 128 players"
                .into(),
        });

        let (tick_missing, tick_obs, tick_ok) = match get_med("server_tick_total_p99_ms") {
            Some(v) => (false, format!("{v:.2} ms"), v <= 25.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Server tick total".into(),
            is_correctness: false,
            missing_evidence: tick_missing,
            threshold: "p99 <= 25 ms".into(),
            observed: tick_obs,
            passed: tick_ok,
            fallback_action: "Try --encoder-workers 3; else cap official at 128p".into(),
        });

        let (enc_missing, enc_obs, enc_ok) = match get_med("encoder_busy_max_pct") {
            Some(v) => (false, format!("{v:.1}%"), v <= 70.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Encoder worker busy".into(),
            is_correctness: false,
            missing_evidence: enc_missing,
            threshold: "each <= 70%".into(),
            observed: enc_obs,
            passed: enc_ok,
            fallback_action: "Add encoder worker; re-run".into(),
        });

        push_direct_correctness_checks(runs_b, &mut checks);
    } else if scenario.contains("128-edge") || scenario.contains("home-edge") {
        let (ul_missing, ul_obs, ul_ok) = match get_med("uplink_1s_p99_mbps") {
            Some(v) => (false, format!("{v:.3} Mbps"), v <= 0.60),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Host to edge uplink".into(),
            is_correctness: false,
            missing_evidence: ul_missing,
            threshold: "1s p99 <= 0.60 Mbps".into(),
            observed: ul_obs,
            passed: ul_ok,
            fallback_action: "Tighten L1/L0 epsilon and rate; else cap edge rooms at 64p".into(),
        });

        let (e2h_missing, e2h_obs, e2h_ok) = match get_med("edge_to_host_mbps") {
            Some(v) => (false, format!("{v:.3} Mbps"), v <= 0.35),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Edge to host sealed inputs".into(),
            is_correctness: false,
            missing_evidence: e2h_missing,
            threshold: "mean <= 0.35 Mbps".into(),
            observed: e2h_obs,
            passed: e2h_ok,
            fallback_action: "Raise input batch to 2 ticks; re-run".into(),
        });

        let (cpu_missing, cpu_obs, cpu_ok) = match get_med("edge_cpu_busy_pct") {
            Some(v) => (false, format!("{v:.2}%"), v <= 5.0),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Edge CPU per room".into(),
            is_correctness: false,
            missing_evidence: cpu_missing,
            threshold: "busy <= 5% of 1 core".into(),
            observed: cpu_obs,
            passed: cpu_ok,
            fallback_action: "CONDITIONAL: profile the edge and fix the hot path".into(),
        });

        let sealing_hard_fail = runs_b.iter().any(|r| {
            let srv_acc = r
                .server
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_inputs_accepted);
            let swm_acc = r
                .swarm
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_inputs_accepted);
            let forged_sent = r
                .swarm
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_batches_sent);
            let forged_rej = r
                .server
                .as_ref()
                .map_or(0, |s| s.question4_errors.forged_batches_rejected)
                .max(
                    r.swarm
                        .as_ref()
                        .map_or(0, |s| s.question4_errors.forged_batches_rejected),
                );
            srv_acc > 0 || swm_acc > 0 || (forged_sent > 0 && forged_rej < forged_sent)
        });
        let sealing_missing = !sealing_hard_fail
            && runs_b.iter().any(|r| {
                r.server.is_none()
                    || r.swarm
                        .as_ref()
                        .is_none_or(|s| s.question4_errors.forged_batches_sent == 0)
            });
        let sealing_ok = !sealing_hard_fail && !sealing_missing;
        checks.push(MatrixCheckResult {
            metric: "Input sealing".into(),
            is_correctness: true,
            missing_evidence: sealing_missing,
            threshold: "forged_sent > 0; forged_rejected >= forged_sent; 0 forged accepted".into(),
            observed: if sealing_missing {
                "MISSING (server/swarm absent or forged_batches_sent == 0)".into()
            } else {
                format!("all_runs_ok={sealing_ok}")
            },
            passed: sealing_ok,
            fallback_action: "FAIL: Fix SealedInputBatch verification".into(),
        });

        let loss_missing = runs_b.iter().any(|r| {
            r.swarm
                .as_ref()
                .is_none_or(|s| s.question4_errors.injected_loss_pct <= 0.0)
        });
        let loss_ok = !loss_missing
            && runs_b.iter().all(|r| {
                r.swarm.as_ref().is_some_and(|s| {
                    s.question4_errors.gaps_over_500ms == 0
                        && s.question4_errors.stall_ticks_max < 120
                })
            });
        checks.push(MatrixCheckResult {
            metric: "Edge post-repair gaps".into(),
            is_correctness: true,
            missing_evidence: loss_missing,
            threshold: "injected_loss > 0%; 0 gaps > 500 ms; stall_ticks_max < 120".into(),
            observed: if loss_missing {
                "MISSING (swarm absent or injected_loss_pct == 0)".into()
            } else {
                format!("all_runs_ok={loss_ok}")
            },
            passed: loss_ok,
            fallback_action: "FAIL: Fix edge repair pipeline".into(),
        });

        let state_hard_fail = runs_b.iter().any(|r| {
            let srv_kf_bad = r
                .server
                .as_ref()
                .is_some_and(|s| s.question4_errors.keyframe_hash_mismatches > 0);
            let swm_bad = r.swarm.as_ref().is_some_and(|s| {
                s.question4_errors.keyframe_hash_mismatches > 0
                    || (s.question7_happened.reconstruction_samples_checked > 0
                        && s.question7_happened.reconstruction_within_eps_pct < 99.9)
            });
            srv_kf_bad || swm_bad
        });
        let state_missing = !state_hard_fail
            && runs_b.iter().any(|r| {
                r.swarm.as_ref().is_none_or(|s| {
                    s.question7_happened.reconstruction_samples_checked == 0
                        || s.question7_happened.state_checksums_matched == 0
                })
            });
        let state_ok = !state_hard_fail && !state_missing;
        checks.push(MatrixCheckResult {
            metric: "Edge state reconstruction and keyframe hash".into(),
            is_correctness: true,
            missing_evidence: state_missing,
            threshold: ">= 99.9% within epsilon(d) + layer quantum; samples > 0; checksums > 0"
                .into(),
            observed: if state_missing {
                "MISSING (swarm absent, samples_checked == 0, or state_checksums_matched == 0)"
                    .into()
            } else {
                format!("all_runs_ok={state_ok}")
            },
            passed: state_ok,
            fallback_action: "FAIL: Fix edge simulcast or keyframe digest".into(),
        });
    } else if scenario.contains("5000-relay") || scenario.contains("relay") {
        let min_bind_attempted = if scenario == "a5000-relay" { 5000usize } else { 1usize };
        let binds_hard_fail = runs_b.iter().any(|r| {
            r.swarm.as_ref().is_some_and(|s| {
                s.question4_errors.bind_attempted >= min_bind_attempted
                    && (s.question4_errors.bind_succeeded != s.question4_errors.bind_attempted
                        || s.question4_errors.eaddrinuse_count > 0)
            })
        });
        let binds_missing = !binds_hard_fail
            && runs_b.iter().any(|r| {
                r.swarm
                    .as_ref()
                    .is_none_or(|s| s.question4_errors.bind_attempted < min_bind_attempted)
            });
        let binds_ok = !binds_hard_fail && !binds_missing;
        checks.push(MatrixCheckResult {
            metric: "Socket bind".into(),
            is_correctness: true,
            missing_evidence: binds_missing,
            threshold: format!(
                "bind_attempted >= {min_bind_attempted}; 100% bound; 0 EADDRINUSE"
            ),
            observed: if binds_missing {
                format!("MISSING (swarm absent or bind_attempted < {min_bind_attempted})")
            } else {
                format!("all_runs_ok={binds_ok}")
            },
            passed: binds_ok,
            fallback_action: "FAIL: Fix port plan".into(),
        });

        let drops_missing = runs_b
            .iter()
            .any(|r| !r.netstat_present || r.edge.is_none());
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
            missing_evidence: drops_missing,
            threshold: "<= 0.01% of datagrams".into(),
            observed: if drops_missing {
                "MISSING (netstat or edge report absent)".into()
            } else {
                format!("{max_drop_pct:.4}%")
            },
            passed: !drops_missing && max_drop_pct <= 0.01,
            fallback_action: "Raise SO_RCVBUF up to 8 MiB; pace sends per room; re-run".into(),
        });

        let (rt_missing, rt_obs, rt_ok) = match get_med("edge_tick_p99_ms") {
            Some(v) => (false, format!("{v:.2} ms"), v <= 33.3),
            None => (true, "MISSING".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Relay tick (ingest, seal, send)".into(),
            is_correctness: false,
            missing_evidence: rt_missing,
            threshold: "p99 <= 33.3 ms".into(),
            observed: rt_obs,
            passed: rt_ok,
            fallback_action: "CONDITIONAL: split rooms across 2 socket threads".into(),
        });

        let loss_med_opt = get_med("measured_loss_pct");
        let injected_loss_opt = runs_b
            .first()
            .and_then(|r| r.swarm.as_ref())
            .map(|s| s.question4_errors.injected_loss_pct);
        let loss_missing = loss_med_opt.is_none()
            || injected_loss_opt.is_none_or(|inj| inj <= 0.0)
            || runs_b.iter().any(|r| {
                r.swarm
                    .as_ref()
                    .is_none_or(|s| s.question4_errors.injected_loss_pct <= 0.0)
            });
        let (loss_obs, loss_ok) = match (loss_med_opt, injected_loss_opt) {
            (Some(lm), Some(inj)) if !loss_missing => (
                format!("measured={lm:.2}%, injected={inj:.2}%"),
                (lm - inj).abs() <= 0.3,
            ),
            _ => ("MISSING (swarm absent or injected_loss_pct == 0)".into(), false),
        };
        checks.push(MatrixCheckResult {
            metric: "Measured loss vs injected".into(),
            is_correctness: false,
            missing_evidence: loss_missing,
            threshold: "injected > 0%; |measured - injected| <= 0.3%".into(),
            observed: loss_obs,
            passed: loss_ok,
            fallback_action: "Check generator validity; re-run".into(),
        });

        let prog_missing = runs_b.iter().any(|r| r.swarm.is_none());
        let all_progress_ok = !prog_missing
            && runs_b.iter().all(|r| {
                r.swarm.as_ref().is_some_and(|s| {
                    s.question4_errors.seq_gaps_post_repair == 0
                        && s.question4_errors.stall_ticks_max < 120
                })
            });
        checks.push(MatrixCheckResult {
            metric: "Rollback progress".into(),
            is_correctness: true,
            missing_evidence: prog_missing,
            threshold: "0 confirmed-tick gaps after repair; stall_ticks_max < 120".into(),
            observed: if prog_missing {
                "MISSING (swarm absent)".into()
            } else {
                format!("all_runs_ok={all_progress_ok}")
            },
            passed: all_progress_ok,
            fallback_action: "FAIL: Fix repair pipeline".into(),
        });
    } else {
        checks.push(MatrixCheckResult {
            metric: "Known scenario matrix".into(),
            is_correctness: false,
            missing_evidence: true,
            threshold: "Known Gate G0 scenario".into(),
            observed: format!("UNRECOGNIZED scenario '{scenario}'"),
            passed: false,
            fallback_action: "INCONCLUSIVE: Use a recognized Gate G0 scenario name".into(),
        });
    }

    let gen_missing = !is_codec && runs_b.iter().any(|r| r.swarm.is_none() || !r.ps_present);
    let all_valid = !gen_missing
        && runs_b.iter().all(|r| {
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
        missing_evidence: gen_missing,
        threshold: "<= 10% rejected windows; swarm CPU < 70% per thread".into(),
        observed: if gen_missing {
            "MISSING (swarm report or ps CPU log absent)".into()
        } else {
            format!(
                "max_invalid_windows={max_invalid:.1}%, max_swarm_cpu_per_thread={max_swarm_cpu:.1}%"
            )
        },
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
            let status = if c.missing_evidence {
                "INCONCLUSIVE"
            } else if c.passed {
                "PASS"
            } else {
                "MISS"
            };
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
    let mut netstat_run_before: BTreeMap<(String, String, u32), u64> = BTreeMap::new();
    let mut netstat_run_after: BTreeMap<(String, String, u32), u64> = BTreeMap::new();
    let mut ps_logs: BTreeMap<(String, String, u32), Vec<f64>> = BTreeMap::new();
    let mut ps_swarm_logs: BTreeMap<(String, String, u32), Vec<f64>> = BTreeMap::new();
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
                if let Some(rest) = fname.strip_prefix("netstat-before-") {
                    let stem = rest.trim_end_matches(".txt");
                    if let Some((side_part, run_part)) = stem.split_once("-r") {
                        if let Ok(ridx) = run_part.parse::<u32>() {
                            netstat_run_before
                                .insert((parent_name, side_part.to_string(), ridx), drops);
                        }
                    }
                } else if let Some(rest) = fname.strip_prefix("netstat-after-") {
                    let stem = rest.trim_end_matches(".txt");
                    if let Some((side_part, run_part)) = stem.split_once("-r") {
                        if let Ok(ridx) = run_part.parse::<u32>() {
                            netstat_run_after
                                .insert((parent_name, side_part.to_string(), ridx), drops);
                        }
                    }
                } else if fname.contains("before") {
                    netstat_before.insert(parent_name, drops);
                } else if fname.contains("after") {
                    netstat_after.insert(parent_name, drops);
                }
            }
            continue;
        }

        if fname.starts_with("ps-swarm-") && fname.ends_with(".txt") {
            if let Ok(content) = fs::read_to_string(path) {
                let samples = parse_ps_cpu_samples(&content);
                let stem = fname.trim_start_matches("ps-swarm-").trim_end_matches(".txt");
                if let Some((side_part, run_part)) = stem.split_once("-r") {
                    if let Ok(ridx) = run_part.parse::<u32>() {
                        ps_swarm_logs.insert((parent_name, side_part.to_string(), ridx), samples);
                    }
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
            ps_swarm_cpu_samples: Vec::new(),
            ps_present: false,
            netstat_present: false,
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
        if let Some(samples) = ps_swarm_logs.get(&(sc.clone(), side.clone(), ridx)) {
            merged.ps_swarm_cpu_samples = samples.clone();
        }
        merged.ps_present =
            !merged.ps_swarm_cpu_samples.is_empty() || !merged.ps_cpu_samples.is_empty();
        let run_key = (sc.clone(), side.clone(), ridx);
        let before_opt = netstat_run_before
            .get(&run_key)
            .or_else(|| netstat_before.get(&sc))
            .or_else(|| netstat_before.get("global"))
            .copied();
        let after_opt = netstat_run_after
            .get(&run_key)
            .or_else(|| netstat_after.get(&sc))
            .or_else(|| netstat_after.get("global"))
            .copied();
        if let (Some(b), Some(a)) = (before_opt, after_opt) {
            merged.netstat_present = true;
            merged.netstat_drops_delta = a.saturating_sub(b);
        } else {
            merged.netstat_present = false;
            merged.netstat_drops_delta = 0;
        }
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
        let checks = evaluate_scenario_checks(&sc_name, &runs_a, &runs_b, &side_b_metrics);

        let limiters_a: Vec<String> = runs_a
            .iter()
            .map(|r| r.limiter_tag())
            .filter(|s| !s.is_empty())
            .collect();
        let limiters_b: Vec<String> = runs_b
            .iter()
            .map(|r| r.limiter_tag())
            .filter(|s| !s.is_empty())
            .collect();
        let has_named_limiter =
            limiters_a.len() == runs_a.len() && limiters_b.len() == runs_b.len();

        let any_correctness_fail = checks
            .iter()
            .any(|c| c.is_correctness && !c.passed && !c.missing_evidence);
        let any_missing_evidence =
            !has_named_limiter || checks.iter().any(|c| c.missing_evidence);
        let any_perf_miss = checks
            .iter()
            .any(|c| !c.is_correctness && !c.passed && !c.missing_evidence);

        let sc_verdict = if any_correctness_fail {
            overall_fail = true;
            "FAIL"
        } else if any_missing_evidence {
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
