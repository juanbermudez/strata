use serde_json::Value;
use std::process::Command;

fn run(args: &[&str], success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args(["determinism", "run", "--suite", "organic", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn eight_seed_replay() {
    let report = run(
        &["--seeds", "8", "--ticks", "60", "--backend", "smoke"],
        true,
    );
    assert_eq!(report["backend"], "smoke");
    assert_eq!(report["parity"], true);
    assert_eq!(report["divergences"], 0);
    assert_eq!(
        report["asset_sha256"]["clip-rotations"],
        "3477573c717c2db94805a63b9b608401bd7f2f9dec25abcd9a2aee85bb641645"
    );
    assert_eq!(
        report["matrix_digest"],
        "720f6826a012c7e22f54844e096fde2bf4a19f58d0359a1c80a72b44be24b5df"
    );
    let seeds = report["seeds"].as_array().unwrap();
    assert_eq!(seeds.len(), 8);
    for (i, seed) in seeds.iter().enumerate() {
        assert_eq!(seed["seed"], i + 1);
        let rows = seed["tick_columns"].as_array().unwrap();
        assert_eq!(rows.len(), 60);
        for (tick, row) in rows.iter().enumerate() {
            assert_eq!(row["tick"], tick);
            for name in ["world_hash", "fate_hash", "presentation_hash", "codec_hash"] {
                let hash = row[name].as_str().unwrap();
                assert_eq!(hash.len(), 16);
                assert!(u64::from_str_radix(hash, 16).is_ok());
            }
        }
        for name in ["world_hash", "fate_hash", "presentation_hash"] {
            assert_ne!(rows[0][name], rows[12][name]);
        }
    }
}

#[test]
fn shards_partition_the_requested_range() {
    let args = ["--start-seed", "37", "--seeds", "7", "--ticks", "15"];
    let full = run(&args, true);
    let mut combined = Vec::new();
    for shard in ["0/2", "1/2"] {
        let part = run(&[args.as_slice(), &["--shard", shard]].concat(), true);
        combined.extend_from_slice(part["seeds"].as_array().unwrap());
    }
    combined.sort_by_key(|row| row["seed"].as_u64().unwrap());
    assert_eq!(combined[0]["seed"], 37);
    assert_eq!(combined[6]["seed"], 43);
    assert_eq!(combined, *full["seeds"].as_array().unwrap());
}

#[test]
fn reports_first_fault_in_shard() {
    let report = run(
        &[
            "--start-seed",
            "40",
            "--seeds",
            "8",
            "--ticks",
            "18",
            "--shard",
            "1/2",
            "--inject-fault",
        ],
        false,
    );
    assert_eq!(report["parity"], false);
    assert_eq!(report["first_divergent_seed"], 45);
    assert_eq!(report["first_divergent_tick"], 9);
    assert_eq!(report["first_divergent_column"], "presentation_hash");
    assert_ne!(report["left_value"], report["right_value"]);
}
