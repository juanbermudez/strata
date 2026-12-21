use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};
use strata_spec::assets::decode_asset_lock_v1;

const CANDIDATE: &str = "strata.assets.candidate.lock.json";
const SHIPPING: &str = "strata.assets.lock.json";
const AXES: [&str; 5] = [
    "proportions",
    "deformation",
    "materials_groom",
    "delighting",
    "reference_match",
];

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

struct Project {
    root: PathBuf,
    product: String,
}

impl Project {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("strata-qa-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join(".strata/cache")).unwrap();
        fs::create_dir(root.join("sheets")).unwrap();
        let product_hash = sha(b"product");
        let project = Self {
            root,
            product: format!("surface_a@{product_hash}"),
        };
        for (path, data) in [
            (project.blob(), "product"),
            ("recipe.json".into(), "{}"),
            ("reference.png".into(), "approved"),
            ("sheets/poses.png".into(), "poses"),
            ("sheets/studio.png".into(), "studio"),
        ] {
            fs::write(project.root.join(path), data).unwrap();
        }
        let sheets = json!({"poses": sha(b"poses"), "studio": sha(b"studio")});
        project.write(
            "receipt.json",
            &json!({
                "schema": "strata.qa_receipt.v1",
                "asset_id": "surface_a",
                "build_key_sha256": sha(b"build"),
                "product_sha256": product_hash,
                "license_classes": ["permissive"],
                "backend": "Metal",
                "tier1_numeric": {
                    "status": "pass",
                    "route_cold_bytes": 100,
                    "route_cold_ceiling": 200,
                    "gpu_vs_cpu_max_err_mm_per_m": 0.01,
                    "protected_landmark_err_mm_per_m": 0.1,
                    "pose_unapproved_intersections": 0,
                    "eyelid_seal_complete": true,
                    "silhouette_iou_turnaround_min": 0.95,
                    "silhouette_iou_golden_min": 0.99,
                    "baked_shadow_abs_r_ao": 0.1,
                    "baked_shadow_abs_r_up": 0.1,
                    "canopy_green_excess_delta": 0.01,
                    "dark_mask_luma_p05": 0.02,
                    "motion_compensated_shimmer": 0.01
                },
                "sheet_digests_sha256": sheets
            }),
        );
        project.write(
            "verdict.json",
            &json!({
                "schema": "strata.vlm_verdict.v1",
                "product_sha256": product_hash,
                "recipe_sha256": sha(b"{}"),
                "reference_sha256": sha(b"approved"),
                "sheet_digests_sha256": sheets,
                "scores": {
                    "proportions": 4.0,
                    "deformation": 4.0,
                    "materials_groom": 4.0,
                    "delighting": 4.0,
                    "reference_match": 4.0
                },
                "unresolved_majors": 0,
                "repair_iteration": 2
            }),
        );
        project.write(
            CANDIDATE,
            &json!({
                "schema": "strata.assets.lock.v1",
                "generation": 7,
                "assets": [{
                    "asset_id": "surface_a",
                    "product": project.product,
                    "build_key_sha256": sha(b"build"),
                    "target": "web-bc",
                    "license_classes": ["permissive"]
                }]
            }),
        );
        project
    }

    fn three_assets() -> Self {
        let project = Self::new();
        project.edit(CANDIDATE, |lock| {
            lock["generation"] = json!(5);
            lock["assets"] = json!(["asset_a", "asset_b", "asset_c"].map(|id| {
                let product = format!("{id}@{}", sha(id.as_bytes()));
                fs::write(
                    project.root.join(format!(".strata/cache/{product}.str2")),
                    id,
                )
                .unwrap();
                let mut entry = lock["assets"][0].clone();
                entry["asset_id"] = json!(id);
                entry["product"] = json!(product);
                entry
            }));
        });
        project
    }

    fn promote_asset(&self, id: &str) -> String {
        let digest = sha(id.as_bytes());
        self.edit("receipt.json", |receipt| {
            receipt["asset_id"] = json!(id);
            receipt["product_sha256"] = json!(digest);
        });
        self.edit("verdict.json", |verdict| {
            verdict["product_sha256"] = json!(digest)
        });
        let receipt = sha(&self.read("receipt.json"));
        self.pass(true);
        receipt
    }

    fn blob(&self) -> String {
        format!(".strata/cache/{}.str2", self.product)
    }

    fn read(&self, path: &str) -> Vec<u8> {
        fs::read(self.root.join(path)).unwrap()
    }

    fn write(&self, path: &str, data: &Value) {
        fs::write(
            self.root.join(path),
            serde_json::to_vec_pretty(data).unwrap(),
        )
        .unwrap();
    }

    fn edit(&self, path: &str, change: impl FnOnce(&mut Value)) {
        let mut data = serde_json::from_slice(&self.read(path)).unwrap();
        change(&mut data);
        self.write(path, &data);
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
        let mut pending = vec![self.root.clone()];
        let mut files = BTreeMap::new();
        while let Some(path) = pending.pop() {
            let metadata = path.metadata().unwrap();
            let bytes = if metadata.is_dir() {
                pending.extend(
                    fs::read_dir(&path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            files.insert(path, (metadata.modified().unwrap(), bytes));
        }
        files
    }

    fn run(&self, promote: bool) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_strata"));
        command.current_dir(&self.root).args([
            "qa-gate",
            "--project",
            ".",
            "--receipt",
            "receipt.json",
            "--verdict",
            "verdict.json",
            "--recipe",
            "recipe.json",
            "--reference",
            "reference.png",
            "--sheets-dir",
            "sheets",
        ]);
        if promote {
            command.arg("--promote");
        }
        command.output().unwrap()
    }

    fn pass(&self, promote: bool) -> Value {
        let output = self.run(promote);
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn reject(&self, expected: &str) {
        let shipping = || {
            self.root
                .join(SHIPPING)
                .try_exists()
                .unwrap()
                .then(|| self.read(SHIPPING))
        };
        let before = shipping();
        let output = self.run(true);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{output:?}"
        );
        assert!(output.stdout.is_empty());
        assert_eq!(shipping(), before);
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).unwrap();
    }
}

#[test]
fn read_only_is_deterministic_without_a_candidate() {
    let project = Project::new();
    fs::remove_file(project.root.join(CANDIDATE)).unwrap();
    let before = project.snapshot();
    let summary = project.pass(false);
    assert_eq!(
        summary,
        json!({
            "status": "pass",
            "asset_id": "surface_a",
            "product": project.product,
            "receipt_sha256": sha(&project.read("receipt.json")),
            "promoted": false
        })
    );
    assert_eq!(project.pass(false), summary);
    assert_eq!(project.snapshot(), before);
    assert!(!project.root.join(SHIPPING).exists());
}

#[test]
fn promote_stamps_raw_receipt_and_leaves_no_temp_files() {
    let project = Project::new();
    let candidate = project.read(CANDIDATE);
    let digest = sha(&project.read("receipt.json"));
    let summary = project.pass(true);
    assert_eq!(summary["promoted"], true);
    assert_eq!(summary["generation"], 7);
    assert_eq!(summary["qa_receipt_sha256"], digest);
    let lock = decode_asset_lock_v1(SHIPPING, &project.read(SHIPPING)).unwrap();
    assert_eq!(lock.generation, 7);
    assert_eq!(lock.assets[0].product, project.product);
    assert_eq!(lock.assets[0].qa_receipt_sha256.as_ref(), Some(&digest));
    assert_eq!(project.read(CANDIDATE), candidate);
    assert!(!project
        .snapshot()
        .keys()
        .any(|p| p.extension().is_some_and(|e| e == "tmp")));
}

#[test]
fn shipping_generation_advances_and_stale_candidate_is_rejected() {
    let project = Project::new();
    fs::copy(project.root.join(CANDIDATE), project.root.join(SHIPPING)).unwrap();
    project.edit(SHIPPING, |lock| lock["generation"] = json!(3));
    assert_eq!(project.pass(true)["generation"], 7);
    let shipping = project.read(SHIPPING);
    assert_eq!(project.pass(true)["generation"], 7);
    assert_eq!(project.read(SHIPPING), shipping);
    project.edit("receipt.json", |receipt| {
        receipt["tier1_numeric"]["route_cold_bytes"] = json!(101);
    });
    assert_eq!(project.pass(true)["generation"], 7);
    let lock = decode_asset_lock_v1(SHIPPING, &project.read(SHIPPING)).unwrap();
    assert_eq!(
        lock.assets[0].qa_receipt_sha256,
        Some(sha(&project.read("receipt.json")))
    );
    project.edit(CANDIDATE, |lock| lock["generation"] = json!(6));
    project.reject("ASSET_LOCK_RACE");
}

#[test]
fn sequential_promotions_preserve_all_receipts_at_one_generation() {
    let project = Project::three_assets();
    let expected = ["asset_a", "asset_b", "asset_c"].map(|id| (id, project.promote_asset(id)));
    let shipping = project.read(SHIPPING);
    let lock = decode_asset_lock_v1(SHIPPING, &shipping).unwrap();
    assert_eq!(lock.generation, 5);
    assert_eq!(lock.assets.len(), expected.len());
    for (entry, (id, digest)) in lock.assets.iter().zip(expected) {
        assert_eq!(entry.asset_id, id);
        assert_eq!(entry.qa_receipt_sha256.as_ref(), Some(&digest));
    }
    project.promote_asset("asset_a");
    assert_eq!(project.read(SHIPPING), shipping);
}

#[test]
fn newer_candidate_preserves_receipts_only_for_unchanged_products() {
    let project = Project::three_assets();
    let receipt_b = project.promote_asset("asset_b");
    let receipt_a = project.promote_asset("asset_a");
    let prior = decode_asset_lock_v1(SHIPPING, &project.read(SHIPPING)).unwrap();
    assert_eq!(prior.assets[0].qa_receipt_sha256, Some(receipt_a));
    let changed = format!("asset_a@{}", sha(b"changed"));
    project.edit(CANDIDATE, |lock| {
        lock["generation"] = json!(6);
        lock["assets"][0]["product"] = json!(changed);
    });
    let receipt_c = project.promote_asset("asset_c");
    let lock = decode_asset_lock_v1(SHIPPING, &project.read(SHIPPING)).unwrap();
    assert_eq!(lock.generation, 6);
    assert_eq!(lock.assets[0].product, changed);
    assert_eq!(lock.assets[0].qa_receipt_sha256, None);
    assert_eq!(lock.assets[1].qa_receipt_sha256.as_ref(), Some(&receipt_b));
    assert_eq!(lock.assets[2].qa_receipt_sha256.as_ref(), Some(&receipt_c));
}

#[test]
fn candidate_must_identify_one_matching_product() {
    let project = Project::new();
    project.edit(CANDIDATE, |lock| {
        let entry = lock["assets"][0].clone();
        lock["assets"].as_array_mut().unwrap().push(entry);
    });
    project.reject("ASSET_DIGEST");
    project.edit(CANDIDATE, |lock| {
        lock["assets"].as_array_mut().unwrap().truncate(1);
        lock["assets"][0]["product"] = json!(format!("surface_a@{}", sha(b"other")));
    });
    project.reject("ASSET_DIGEST");
    project.edit(CANDIDATE, |lock| lock["assets"] = json!([]));
    project.reject("ASSET_DIGEST");
}

#[test]
fn tampered_disk_inputs_block_promotion() {
    let project = Project::new();
    for path in [
        "sheets/studio.png",
        "sheets/poses.png",
        &project.blob(),
        "recipe.json",
        "reference.png",
    ] {
        let original = project.read(path);
        fs::write(project.root.join(path), b"changed").unwrap();
        project.reject("ASSET_DIGEST");
        fs::write(project.root.join(path), original).unwrap();
    }
}

#[test]
fn missing_or_ambiguous_sheet_blocks_promotion() {
    let project = Project::new();
    fs::write(project.root.join("sheets/poses.jpg"), b"poses").unwrap();
    project.reject("ASSET_DIGEST");
    fs::remove_file(project.root.join("sheets/poses.png")).unwrap();
    project.reject("ASSET_DIGEST");
}

#[test]
fn sheet_maps_and_product_digests_must_agree() {
    for path in ["receipt.json", "verdict.json"] {
        let project = Project::new();
        let original = project.read(path);
        project.edit(path, |data| {
            data["sheet_digests_sha256"]
                .as_object_mut()
                .unwrap()
                .remove("studio");
        });
        project.reject("ASSET_DIGEST");
        fs::write(project.root.join(path), &original).unwrap();
        project.edit(path, |data| {
            data["sheet_digests_sha256"]["poses"] = json!(sha(b"other"))
        });
        project.reject("ASSET_DIGEST");
        fs::write(project.root.join(path), &original).unwrap();
        project.edit(path, |data| data["product_sha256"] = json!(sha(b"other")));
        project.reject("ASSET_DIGEST");
    }
}

#[test]
fn optional_vision_digest_binds_the_raw_verdict() {
    let project = Project::new();
    let bytes = project.read("verdict.json");
    let verdict: Value = serde_json::from_slice(&bytes).unwrap();
    project.edit("receipt.json", |receipt| {
        receipt["tier2_vision"] = json!({
            "mode": "strict_verified",
            "verdict_sha256": sha(&bytes),
            "scores": verdict["scores"],
            "major_defects": 0,
            "repair_iteration": 2
        });
    });
    project.pass(false);
    fs::write(
        project.root.join("verdict.json"),
        serde_json::to_vec(&verdict).unwrap(),
    )
    .unwrap();
    project.reject("ASSET_DIGEST");
}

#[test]
fn traversal_in_ids_is_rejected() {
    let project = Project::new();
    fs::write(project.root.join("poses.png"), b"poses").unwrap();
    for path in ["receipt.json", "verdict.json"] {
        project.edit(path, |data| {
            data["sheet_digests_sha256"]["../poses"] = json!(sha(b"poses"))
        });
    }
    project.reject("ASSET_DIGEST");
    let project = Project::new();
    project.edit("receipt.json", |data| {
        data["asset_id"] = json!("../surface_a")
    });
    project.reject("invalid asset id");
}

#[test]
fn tier_one_fail_and_hold_override_perfect_scores() {
    let project = Project::new();
    project.edit("verdict.json", |verdict| {
        for axis in AXES {
            verdict["scores"][axis] = json!(5.0);
        }
        verdict["repair_iteration"] = json!(0);
    });
    for status in ["fail", "hold"] {
        project.edit("receipt.json", |receipt| {
            receipt["tier1_numeric"]["status"] = json!(status)
        });
        project.reject("Tier-1");
    }
}

#[test]
fn each_axis_must_reach_four() {
    let project = Project::new();
    project.pass(false);
    for axis in AXES {
        project.edit("verdict.json", |verdict| {
            verdict["scores"][axis] = json!(3.99)
        });
        project.reject(axis);
        project.edit("verdict.json", |verdict| {
            verdict["scores"][axis] = json!(4.0)
        });
    }
}

#[test]
fn no_unresolved_majors_and_at_most_two_repairs() {
    let project = Project::new();
    project.edit("verdict.json", |verdict| {
        verdict["unresolved_majors"] = json!(1)
    });
    project.reject("unresolved_majors");
    project.edit("verdict.json", |verdict| {
        verdict["unresolved_majors"] = json!(0);
        verdict["repair_iteration"] = json!(3);
    });
    project.reject("repair_iteration");
    project.edit("verdict.json", |verdict| {
        verdict["repair_iteration"] = json!(2)
    });
    project.pass(false);
}
