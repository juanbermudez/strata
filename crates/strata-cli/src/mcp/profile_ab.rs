//! Paired whole-run profiling for in-memory scene revisions.

use std::{thread, time::Instant};

use serde_json::{json, Value};
use strata_observe::{critic::play_world_profiled, profile::WorkSummary, PlayScenario};
use strata_world::{HashMode, RevisionHistory, ScenePatchOp, World};

use super::{
    base::opt,
    session::{fail, read_json, valid_name},
    Session, ToolResult,
};

struct Run {
    hash: u64,
    work: WorkSummary,
    ms: f64,
}

struct Round {
    reference: Run,
    control: Run,
    candidate: Run,
}

fn run(history: &RevisionHistory, scenario: &PlayScenario) -> Run {
    let start = Instant::now();
    let mut work = WorkSummary::default();
    let world = World::from_history(history);
    let verdict = play_world_profiled(world, scenario, HashMode::EndOnly, |p| work.record(p));
    Run {
        hash: verdict.final_hash,
        work,
        ms: start.elapsed().as_secs_f64() * 1000.0,
    }
}

fn median(samples: &[f64]) -> f64 {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    (sorted[(sorted.len() - 1) / 2] + sorted[mid]) / 2.0
}

fn range(samples: &[f64]) -> [f64; 2] {
    [
        samples.iter().copied().fold(f64::INFINITY, f64::min),
        samples.iter().copied().fold(0.0, f64::max),
    ]
}

fn percent_change(base: f64, other: f64) -> f64 {
    (other - base) / base.max(0.000_001) * 100.0
}

#[cfg(unix)]
fn load_avg_1m() -> f64 {
    unsafe extern "C" {
        fn getloadavg(load: *mut f64, count: std::ffi::c_int) -> std::ffi::c_int;
    }
    let mut load = 0.0;
    if unsafe { getloadavg(&mut load, 1) } == 1 {
        load
    } else {
        0.0
    }
}

#[cfg(not(unix))]
fn load_avg_1m() -> f64 {
    0.0
}

pub fn profile_ab(s: &mut Session, a: &Value) -> ToolResult {
    let rounds = opt::<i64>(a, "rounds")?.unwrap_or(5).clamp(3, 21) as usize;
    let metric = opt::<String>(a, "metric")?.unwrap_or_else(|| "work".into());
    if !matches!(metric.as_str(), "work" | "time") {
        return Err(fail("invalid_arguments", None, "metric is work or time."));
    }
    let ops = opt::<Vec<ScenePatchOp>>(a, "candidate_ops")?.unwrap_or_default();
    let scene = opt::<String>(a, "scene")?;
    let scenario: PlayScenario = match a.get("scenario") {
        None | Some(Value::Null) => PlayScenario {
            max_ticks: 120,
            ..PlayScenario::default()
        },
        Some(Value::String(name)) if valid_name(name) => {
            let path = format!("plays/{name}.play.json");
            read_json(&s.root().join(&path), &path)?
        }
        Some(Value::String(_)) => {
            return Err(fail(
                "invalid_name",
                None,
                "Scenario names use [a-z0-9_-], 1..=64 bytes.",
            ));
        }
        Some(_) => super::base::req(a, "scenario")?,
    };

    let mut reader = Session::new(s.root().to_owned());
    reader.read_only = true;
    let baseline = reader.project()?.scene(scene.as_deref())?.1.history.clone();
    let mut candidate = baseline.clone();
    if !ops.is_empty() {
        candidate
            .apply(candidate.head(), "profile trial", &ops)
            .map_err(|err| {
                let mut error = fail("patch_rejected", None, "Fix candidate_ops and retry.");
                error.0["errors"] = json!(err.errors.iter().map(|e| &e.detail).collect::<Vec<_>>());
                error
            })?;
    }

    let cpu_cores = thread::available_parallelism().map_or(1, usize::from);
    let load_avg_1m = load_avg_1m();
    let busy_host = load_avg_1m >= cpu_cores as f64 * 0.5;
    let samples: Vec<_> = (0..rounds)
        .map(|i| {
            let a = || run(&baseline, &scenario);
            let b = || run(&candidate, &scenario);
            if i % 2 == 0 {
                Round {
                    reference: a(),
                    control: a(),
                    candidate: b(),
                }
            } else {
                let candidate = b();
                let control = a();
                let reference = a();
                Round {
                    reference,
                    control,
                    candidate,
                }
            }
        })
        .collect();
    let base = &samples[0].reference;
    let trial = &samples[0].candidate;
    let checksum_match = base.hash == trial.hash;
    let stable = samples.iter().all(|r| {
        r.reference.hash == base.hash
            && r.control.hash == base.hash
            && r.candidate.hash == trial.hash
            && r.reference.work == base.work
            && r.control.work == base.work
            && r.candidate.work == trial.work
    });
    let delta_work_units =
        i128::from(trial.work.total_phase_units) - i128::from(base.work.total_phase_units);
    let delta_dirty_pages =
        i128::from(trial.work.total_dirty_pages) - i128::from(base.work.total_dirty_pages);

    let a_ms: Vec<_> = samples.iter().map(|r| r.reference.ms).collect();
    let b_ms: Vec<_> = samples.iter().map(|r| r.candidate.ms).collect();
    let noise: Vec<_> = samples
        .iter()
        .map(|r| percent_change(r.reference.ms, r.control.ms).abs())
        .collect();
    let paired: Vec<_> = samples
        .iter()
        .map(|r| percent_change(r.reference.ms, r.candidate.ms))
        .collect();
    let aa_noise_pct = median(&noise);
    let time_delta_pct = median(&paired);
    let half = rounds / 2;
    let drift_pct = percent_change(median(&a_ms[..half]), median(&a_ms[rounds - half..]));
    let verdict = if !stable {
        "inconclusive"
    } else if metric == "work" {
        match (delta_work_units, delta_dirty_pages).cmp(&(0, 0)) {
            std::cmp::Ordering::Equal if checksum_match => "identical",
            std::cmp::Ordering::Equal => "diverged",
            std::cmp::Ordering::Greater => "work_regression",
            std::cmp::Ordering::Less => "work_improved",
        }
    } else if !checksum_match {
        "diverged"
    } else if busy_host || drift_pct.abs() > time_delta_pct.abs().max(aa_noise_pct) {
        "inconclusive"
    } else if time_delta_pct.abs() <= aa_noise_pct {
        "within_noise"
    } else if time_delta_pct < 0.0 {
        "faster"
    } else {
        "slower"
    };

    Ok(json!({
        "rounds": rounds,
        "metric": metric,
        "base_hash": format!("{:016x}", base.hash),
        "candidate_hash": format!("{:016x}", trial.hash),
        "checksum_match": checksum_match,
        "delta_work_units": delta_work_units,
        "delta_dirty_pages": delta_dirty_pages,
        "median_a_ms": median(&a_ms),
        "median_b_ms": median(&b_ms),
        "range_a_ms": range(&a_ms),
        "range_b_ms": range(&b_ms),
        "aa_noise_pct": aa_noise_pct,
        "drift_pct": drift_pct,
        "load_avg_1m": load_avg_1m,
        "cpu_cores": cpu_cores,
        "busy_host": busy_host,
        "verdict": verdict,
    }))
}
