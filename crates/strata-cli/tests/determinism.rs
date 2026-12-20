use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new() -> Self {
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "strata-determinism-{}-{}-{}",
            std::process::id(),
            seq,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

#[test]
fn run_two_identical_reports_compare_equal() {
    let fixture = FixtureDir::new();
    let left = fixture.0.join("left.json");
    let right = fixture.0.join("right.json");

    let run_left = run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "8",
        "--ticks",
        "30",
        "--backend",
        "metal",
        "--out",
        left.to_str().unwrap(),
        "--json",
    ]);
    assert!(run_left.status.success(), "{}", stderr(&run_left));
    let left_doc: Value = serde_json::from_str(stdout(&run_left)).unwrap();
    assert_eq!(left_doc["schema"], "strata.determinism-report/v1");
    assert_eq!(left_doc["seed_count"], 8);
    assert_eq!(left_doc["ticks"], 30);
    assert_eq!(left_doc["start_seed"], 1);
    assert_eq!(left_doc["backend"], "metal");
    assert_eq!(left_doc["seeds"].as_array().unwrap().len(), 8);
    assert_eq!(left_doc["matrix_digest"].as_str().unwrap().len(), 16);

    let run_right = run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "8",
        "--ticks",
        "30",
        "--backend",
        "vulkan",
        "--out",
        right.to_str().unwrap(),
    ]);
    assert!(run_right.status.success(), "{}", stderr(&run_right));
    assert!(stdout(&run_right).contains("determinism run backend=vulkan"));

    let cmp = run_cli(&[
        "determinism",
        "compare",
        "--left",
        left.to_str().unwrap(),
        "--right",
        right.to_str().unwrap(),
        "--json",
    ]);
    assert!(cmp.status.success(), "{}", stderr(&cmp));
    let cmp_doc: Value = serde_json::from_str(stdout(&cmp)).unwrap();
    assert_eq!(cmp_doc["equal"], true);
    assert_eq!(cmp_doc["total_seeds"], 8);
    assert_eq!(cmp_doc["matched_seed_count"], 8);
    assert_eq!(cmp_doc["divergent_seed_count"], 0);
    assert!(cmp_doc["first_divergent_seed"].is_null());
    assert!(cmp_doc["first_divergent_tick"].is_null());
    assert!(cmp_doc["first_divergent_column"].is_null());
}

#[test]
fn compare_reports_first_divergent_seed_tick_and_column() {
    let fixture = FixtureDir::new();
    let left = fixture.0.join("left.json");
    let right = fixture.0.join("right.json");

    let run_left = run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "8",
        "--ticks",
        "30",
        "--backend",
        "metal",
        "--out",
        left.to_str().unwrap(),
    ]);
    assert!(run_left.status.success(), "{}", stderr(&run_left));

    let mut mutated: Value = serde_json::from_slice(&fs::read(&left).unwrap()).unwrap();
    mutated["backend"] = Value::String("dx12".into());
    mutated["seeds"][2]["tick_columns"][11]["motion_hash"] =
        Value::String("deadbeef00001111".into());
    mutated["seeds"][4]["tick_columns"][2]["rng_hash"] = Value::String("cafebabe22223333".into());
    fs::write(&right, serde_json::to_vec(&mutated).unwrap()).unwrap();

    let cmp = run_cli(&[
        "determinism",
        "compare",
        "--left",
        left.to_str().unwrap(),
        "--right",
        right.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        !cmp.status.success(),
        "expected compare failure on divergence"
    );
    let cmp_doc: Value = serde_json::from_str(stdout(&cmp)).unwrap();
    assert_eq!(cmp_doc["equal"], false);
    assert_eq!(cmp_doc["first_divergent_seed"], 3);
    assert_eq!(cmp_doc["first_divergent_tick"], 11);
    assert_eq!(cmp_doc["first_divergent_column"], "motion_hash");
    assert_eq!(cmp_doc["right_value"], "deadbeef00001111");
    assert_eq!(cmp_doc["total_seeds"], 8);
    assert_eq!(cmp_doc["matched_seed_count"], 6);
    assert_eq!(cmp_doc["divergent_seed_count"], 2);
}

#[test]
fn compare_rejects_mismatched_seed_count_or_ticks() {
    let fixture = FixtureDir::new();
    let base = fixture.0.join("base.json");
    let other_seeds = fixture.0.join("other_seeds.json");
    let other_ticks = fixture.0.join("other_ticks.json");

    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "4",
        "--ticks",
        "12",
        "--out",
        base.to_str().unwrap(),
    ])
    .status
    .success());
    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "6",
        "--ticks",
        "12",
        "--out",
        other_seeds.to_str().unwrap(),
    ])
    .status
    .success());
    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "4",
        "--ticks",
        "16",
        "--out",
        other_ticks.to_str().unwrap(),
    ])
    .status
    .success());

    let cmp_seeds = run_cli(&[
        "determinism",
        "compare",
        "--left",
        base.to_str().unwrap(),
        "--right",
        other_seeds.to_str().unwrap(),
    ]);
    assert!(!cmp_seeds.status.success());
    assert!(stderr(&cmp_seeds).contains("metadata mismatch"));

    let cmp_ticks = run_cli(&[
        "determinism",
        "compare",
        "--left",
        base.to_str().unwrap(),
        "--right",
        other_ticks.to_str().unwrap(),
    ]);
    assert!(!cmp_ticks.status.success());
    assert!(stderr(&cmp_ticks).contains("metadata mismatch"));
}

#[test]
fn compare_rejects_self_inconsistent_reports() {
    let fixture = FixtureDir::new();
    let base = fixture.0.join("base.json");
    let empty_ticks = fixture.0.join("empty_ticks.json");
    let dup_seeds = fixture.0.join("dup_seeds.json");
    let bad_digest = fixture.0.join("bad_digest.json");

    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "4",
        "--ticks",
        "12",
        "--out",
        base.to_str().unwrap(),
    ])
    .status
    .success());
    let base_doc: Value = serde_json::from_slice(&fs::read(&base).unwrap()).unwrap();

    let mut empty_doc = base_doc.clone();
    for seed in empty_doc["seeds"].as_array_mut().unwrap() {
        seed["tick_columns"] = Value::Array(Vec::new());
    }
    fs::write(&empty_ticks, serde_json::to_vec(&empty_doc).unwrap()).unwrap();
    let cmp_empty = run_cli(&[
        "determinism",
        "compare",
        "--left",
        empty_ticks.to_str().unwrap(),
        "--right",
        empty_ticks.to_str().unwrap(),
    ]);
    assert!(!cmp_empty.status.success());
    assert!(stderr(&cmp_empty).contains("tick_columns length 0 does not match ticks 12"));

    let mut dup_doc = base_doc.clone();
    let first_seed = dup_doc["seeds"][0].clone();
    dup_doc["seeds"][1] = first_seed;
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325;
    let mut seeds_sorted: Vec<(u64, String)> = dup_doc["seeds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["seed"].as_u64().unwrap(),
                s["final_hash"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    seeds_sorted.sort_by_key(|(seed, _)| *seed);
    for (seed, hash) in seeds_sorted {
        for &b in seed.to_le_bytes().iter().chain(hash.as_bytes().iter()) {
            acc ^= u64::from(b);
            acc = acc.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    dup_doc["matrix_digest"] = Value::String(format!("{acc:016x}"));
    fs::write(&dup_seeds, serde_json::to_vec(&dup_doc).unwrap()).unwrap();
    let cmp_dup = run_cli(&[
        "determinism",
        "compare",
        "--left",
        dup_seeds.to_str().unwrap(),
        "--right",
        dup_seeds.to_str().unwrap(),
    ]);
    assert!(!cmp_dup.status.success());
    assert!(stderr(&cmp_dup).contains("contiguous range"));

    let mut digest_doc = base_doc;
    digest_doc["matrix_digest"] = Value::String("0000000000000000".into());
    fs::write(&bad_digest, serde_json::to_vec(&digest_doc).unwrap()).unwrap();
    let cmp_digest = run_cli(&[
        "determinism",
        "compare",
        "--left",
        bad_digest.to_str().unwrap(),
        "--right",
        bad_digest.to_str().unwrap(),
    ]);
    assert!(!cmp_digest.status.success());
    assert!(stderr(&cmp_digest).contains("matrix_digest"));
}

#[test]
fn compare_json_emits_structured_error_on_schema_metadata_and_consistency_failures() {
    let fixture = FixtureDir::new();
    let base = fixture.0.join("base.json");
    let other_ticks = fixture.0.join("other_ticks.json");
    let bad_schema = fixture.0.join("bad_schema.json");
    let bad_digest = fixture.0.join("bad_digest.json");

    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "4",
        "--ticks",
        "10",
        "--out",
        base.to_str().unwrap(),
    ])
    .status
    .success());
    assert!(run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "4",
        "--ticks",
        "12",
        "--out",
        other_ticks.to_str().unwrap(),
    ])
    .status
    .success());

    let base_doc: Value = serde_json::from_slice(&fs::read(&base).unwrap()).unwrap();
    let mut schema_doc = base_doc.clone();
    schema_doc["schema"] = Value::String("strata.determinism-report/v99".into());
    fs::write(&bad_schema, serde_json::to_vec(&schema_doc).unwrap()).unwrap();

    let mut digest_doc = base_doc;
    digest_doc["matrix_digest"] = Value::String("deadbeefcafebabe".into());
    fs::write(&bad_digest, serde_json::to_vec(&digest_doc).unwrap()).unwrap();

    for (left, right, expected_substr) in [
        (&bad_schema, &base, "expected schema"),
        (&base, &other_ticks, "metadata mismatch"),
        (&bad_digest, &base, "matrix_digest"),
    ] {
        let out = run_cli(&[
            "determinism",
            "compare",
            "--left",
            left.to_str().unwrap(),
            "--right",
            right.to_str().unwrap(),
            "--json",
        ]);
        assert!(!out.status.success());
        let doc: Value = serde_json::from_str(stdout(&out)).unwrap();
        assert_eq!(doc["schema"], "strata.determinism-compare/v1");
        assert_eq!(doc["ok"], false);
        assert!(doc["error"].as_str().unwrap().contains(expected_substr));
    }
}

#[test]
#[ignore]
fn run_1000_seeds_self_parity() {
    let fixture = FixtureDir::new();
    let left = fixture.0.join("left_1000.json");
    let right = fixture.0.join("right_1000.json");

    let run_left = run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "1000",
        "--ticks",
        "60",
        "--backend",
        "metal",
        "--out",
        left.to_str().unwrap(),
    ]);
    assert!(run_left.status.success(), "{}", stderr(&run_left));

    let run_right = run_cli(&[
        "determinism",
        "run",
        "--seeds",
        "1000",
        "--ticks",
        "60",
        "--backend",
        "vulkan",
        "--out",
        right.to_str().unwrap(),
    ]);
    assert!(run_right.status.success(), "{}", stderr(&run_right));

    let cmp = run_cli(&[
        "determinism",
        "compare",
        "--left",
        left.to_str().unwrap(),
        "--right",
        right.to_str().unwrap(),
        "--json",
    ]);
    assert!(cmp.status.success(), "{}", stderr(&cmp));
    let cmp_doc: Value = serde_json::from_str(stdout(&cmp)).unwrap();
    assert_eq!(cmp_doc["equal"], true);
    assert_eq!(cmp_doc["total_seeds"], 1000);
    assert_eq!(cmp_doc["matched_seed_count"], 1000);
    assert_eq!(cmp_doc["divergent_seed_count"], 0);
}
