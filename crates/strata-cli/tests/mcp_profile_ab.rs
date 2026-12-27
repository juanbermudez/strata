#[path = "../src/cook/mod.rs"]
pub mod cook;
#[path = "../src/dcc/mod.rs"]
pub mod dcc;
#[path = "../src/mcp/mod.rs"]
pub mod mcp;
#[path = "../src/qa_gate.rs"]
pub mod qa_gate;
#[path = "../src/relay_bench.rs"]
pub mod relay_bench;
#[path = "../src/stage.rs"]
pub mod stage;
#[path = "../src/vfx.rs"]
pub mod vfx;
#[path = "../src/vfx_stage.rs"]
pub mod vfx_stage;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use mcp::{Session, Toolset};
use serde_json::{json, Value};
use strata_world::{ExternalEvent, TickInputs};

struct Project(PathBuf);

impl Project {
    fn new() -> (Self, Session) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "strata-profile-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let mut s = Session::new(root.clone());
        call(&mut s, "project_init", json!({}));
        s.enable(Toolset::Profile);
        (Self(root), s)
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn call(s: &mut Session, tool: &str, args: Value) -> Value {
    let output = s.call(tool, &args).unwrap();
    assert!(!output.is_error, "{}", output.text);
    serde_json::from_str(&output.text).unwrap()
}

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            result.extend(files(&entry.path()));
        } else {
            result.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
    result
}

#[test]
fn baseline_control_reports_self_noise_and_host_load() {
    let (_project, mut s) = Project::new();
    let out = call(&mut s, "profile_ab", json!({"candidate_ops": []}));
    assert_eq!(out["rounds"], 5);
    assert_eq!(out["metric"], "work");
    assert_eq!(out["checksum_match"], true);
    assert_eq!(out["delta_work_units"], 0);
    assert_eq!(out["delta_dirty_pages"], 0);
    assert_eq!(out["verdict"], "identical");
    assert!(out["aa_noise_pct"].as_f64().unwrap() >= 0.0);
    let load = out["load_avg_1m"].as_f64().unwrap();
    let cores = out["cpu_cores"].as_u64().unwrap();
    assert!(load >= 0.0 && cores > 0);
    assert_eq!(out["busy_host"], load >= cores as f64 * 0.5);
    for (range, median) in [("range_a_ms", "median_a_ms"), ("range_b_ms", "median_b_ms")] {
        let median = out[median].as_f64().unwrap();
        assert!(out[range][0].as_f64().unwrap() <= median);
        assert!(out[range][1].as_f64().unwrap() >= median);
    }
    let out = call(
        &mut s,
        "profile_ab",
        json!({"metric": "time", "rounds": -1, "scenario": {"max_ticks": 8, "goals": []}}),
    );
    assert_eq!(out["rounds"], 3);
    assert!(matches!(
        out["verdict"].as_str().unwrap(),
        "faster" | "slower" | "within_noise" | "inconclusive"
    ));
}

#[test]
fn candidate_work_delta_is_repeatable_and_trial_is_read_only() {
    let (project, mut s) = Project::new();
    call(&mut s, "play_step", json!({"ticks": 7}));
    let scene = project.0.join("scenes/main.scene.json");
    let mut doc: Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    doc["entities"]["marker"] = json!({});
    fs::write(scene, doc.to_string()).unwrap();
    let play = s.play.as_ref().unwrap();
    let stamp = play.world.stamp();
    let previous_samples = play.tape.work_at_keyframe().to_vec();
    let before_history = play.engine.history().len();
    s.read_only = true;
    let scenario = project.0.join("plays/work.play.json");
    fs::write(&scenario, r#"{"max_ticks":12,"goals":[]}"#).unwrap();
    let before = files(&project.0);
    let args = json!({
        "scene": "main",
        "scenario": "work",
        "rounds": 3,
        "candidate_ops": [
            {"op": "define_behavior", "name": "count", "def": {"rules": [{
                "on": {"on_tick": {}},
                "do": [{"add_var": {"var": "total", "delta": 1}}]
            }]}},
            {"op": "attach_behavior", "id": "marker", "behavior": "count"}
        ]
    });
    let first = call(&mut s, "profile_ab", args.clone());
    let second = call(&mut s, "profile_ab", args);
    assert!(first["delta_work_units"].as_i64().unwrap() > 0);
    for key in [
        "delta_work_units",
        "delta_dirty_pages",
        "base_hash",
        "candidate_hash",
    ] {
        assert_eq!(first[key], second[key]);
    }
    assert_eq!(first["checksum_match"], false);
    assert_eq!(first["verdict"], "work_regression");
    let play = s.play.as_ref().unwrap();
    assert_eq!(play.world.stamp(), stamp);
    assert_eq!(play.tape.end_tick(), stamp.tick);
    assert_eq!(play.tape.work_at_keyframe(), previous_samples);
    assert_eq!(play.engine.history().len(), before_history);
    assert!(play.pending.is_empty());
    assert_eq!(files(&project.0), before);
}

#[test]
fn work_check_is_opt_in_and_reports_tampered_checkpoint() {
    let (_project, mut s) = Project::new();
    call(&mut s, "play_step", json!({"ticks": 126}));
    let plain = json!({"ok":true,"ticks":126,"segments":3,"first_mismatch":null}).to_string();
    let checked = call(&mut s, "replay_verify", json!({"check_work": true}));
    assert_eq!(checked["work_ok"], true);
    assert_eq!(checked["first_work_mismatch"], Value::Null);

    let tape = &mut s.play.as_mut().unwrap().tape;
    let original = tape.work_at_keyframe()[1].unwrap();
    assert!(tape.record_work_sample(60, original + 19));
    for args in [
        json!({}),
        json!({"rows": 0}),
        json!({"rows": 9, "check_work": false}),
    ] {
        assert_eq!(s.call("replay_verify", &args).unwrap().text, plain);
    }
    let checked = call(&mut s, "replay_verify", json!({"check_work": true}));
    assert_eq!(checked["ok"], false);
    assert_eq!(checked["work_ok"], false);
    assert_eq!(checked["first_mismatch"], Value::Null);
    assert_eq!(
        checked["first_work_mismatch"],
        json!({"tick": 60, "expected": original + 19, "actual": original})
    );
}

#[test]
fn replay_rows_use_live_history_at_the_first_bad_tick() {
    let (project, mut s) = Project::new();
    let scene = project.0.join("scenes/main.scene.json");
    let mut doc: Value = serde_json::from_slice(&fs::read(&scene).unwrap()).unwrap();
    doc["entities"]["counter"] = json!({"components": {"behavior": "count"}});
    doc["behaviors"]["count"] = json!({
        "vars": {"value": 0},
        "rules": [{
            "on": {"on_external_event": {"channel": "update"}},
            "do": [{"set_var": {"var": "value", "from_payload": true}}]
        }]
    });
    fs::write(scene, doc.to_string()).unwrap();
    call(
        &mut s,
        "play_step",
        json!({"ticks": 120, "inputs": [{"tick": 64, "external": [{"channel": "update"}]}]}),
    );
    let p = s.play.as_mut().unwrap();
    *p.tape.frame_mut(63).unwrap() = TickInputs::new().event(ExternalEvent {
        channel: "update".into(),
        payload_i64: 9,
        ..ExternalEvent::default()
    });
    let report = call(&mut s, "replay_verify", json!({"rows": 10}));
    assert_eq!(report["first_mismatch"]["tick"], 64);
    let rows = report["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row[1] != "world.transient_hash"));
    assert!(rows.iter().any(|row| row[0] == "counter"));
}
