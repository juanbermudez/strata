use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
use strata_spec::qa::{decode_qa_receipt_v1, QaReceiptV1, QaStatusV1};

struct Capture(PathBuf);
impl Drop for Capture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap()
    }
}
impl Capture {
    fn read(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }
    fn data(&self, name: &str) -> Value {
        serde_json::from_slice(&self.read(name)).unwrap()
    }
}
fn run(flags: &[&str], expected: QaStatusV1) -> (Capture, QaReceiptV1) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "strict-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args([
            "lookdev",
            "--gate-strict",
            "--asset",
            "subject_family_a",
            "--out",
        ])
        .arg(&dir)
        .args(flags)
        .output()
        .unwrap();
    let capture = Capture(dir);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = match expected {
        QaStatusV1::Pass => 0,
        QaStatusV1::Fail => 1,
        QaStatusV1::Hold => 2,
    };
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    let receipt =
        decode_qa_receipt_v1("qa_receipt.json", &capture.read("qa_receipt.json")).unwrap();
    assert_eq!(receipt.tier1_numeric.status, expected);
    if expected != QaStatusV1::Pass {
        let summary: Value = serde_json::from_str(stderr.lines().last().unwrap()).unwrap();
        let explanation = capture.data("explain_region.json");
        let regions = explanation["regions"].as_array().unwrap();
        assert!(!regions.is_empty());
        assert_eq!(summary["explain_region"]["count"], regions.len());
        assert_eq!(
            summary["explain_region"]["path"],
            capture.0.join("explain_region.json").to_str().unwrap()
        );
    }
    (capture, receipt)
}
#[test]
fn missing_adapter_holds() {
    run(&["--simulate-no-adapter"], QaStatusV1::Hold);
}
#[test]
fn missing_timestamps_hold() {
    run(&["--simulate-no-timestamps"], QaStatusV1::Hold);
}
#[test]
fn missing_references_hold() {
    run(&["--simulate-missing-ref"], QaStatusV1::Hold);
    run(
        &["--ref", "missing-lookdev-approval-directory"],
        QaStatusV1::Hold,
    );
}

#[cfg(target_os = "macos")]
mod metal {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeMap;

    #[test]
    fn correlation_holds_for_opposing_key() {
        let (out, r) = run(&["--simulate-delight-corr"], QaStatusV1::Hold);
        assert!(
            out.data("lookdev_details.json")["uniform_material_texels"]
                .as_u64()
                .unwrap()
                >= 1024
        );
        let n = r.tier1_numeric;
        assert!(n.baked_shadow_abs_r_ao >= 0.45 || n.baked_shadow_abs_r_up >= 0.35);
        let issue = &out.data("explain_region.json")["regions"][0];
        assert_eq!(issue["check"], "delight_correlation");
        assert!(issue["top_draws"][0]["pixels"].as_u64().unwrap() > 0);
    }

    #[test]
    fn failing_region_matches_saved_draws() {
        let (out, _) = run(&["--simulate-region-fail"], QaStatusV1::Fail);
        let masks = out.data("masks_meta.json");
        let region = &out.data("explain_region.json")["regions"][0];
        assert_eq!(region["check"], "simulated_region");
        let side = masks["tile_size"].as_u64().unwrap();
        let [x, y, w, h]: [u64; 4] = serde_json::from_value(region["bounds"].clone()).unwrap();
        assert_eq!(region["total_pixels"], w * h);
        let spans: Vec<[u64; 6]> =
            serde_json::from_value(masks["tiles"][region["tile"].as_str().unwrap()].clone())
                .unwrap();
        let mut counts = BTreeMap::new();
        for [start, len, object, material, lod, pass] in spans {
            for i in start..start + len {
                if (x..x + w).contains(&(i % side)) && (y..y + h).contains(&(i / side)) {
                    *counts.entry([object, material, lod, pass]).or_insert(0u64) += 1;
                }
            }
        }
        let mut ranked: Vec<_> = counts.into_iter().collect();
        ranked.sort_by_key(|&(id, n)| (std::cmp::Reverse(n), id));
        assert!(ranked.len() > 1);
        let actual = region["top_draws"].as_array().unwrap();
        assert_eq!(actual.len(), ranked.len().min(8));
        for (row, ([object, material, lod, pass], pixels)) in actual.iter().zip(ranked) {
            assert_eq!(
                *row,
                serde_json::json!({"object":object,"material":material,"lod":lod,"pass":pass,"pixels":pixels})
            );
        }
    }

    #[test]
    fn metal_stress_and_contact_sheet_receipts() {
        let (out, receipt) = run(&[], QaStatusV1::Pass);
        let details = out.data("lookdev_details.json");
        assert!(details["singular_blend_vertices"].as_u64().unwrap() >= 1);
        assert_eq!(details["rig_rest_fallback"], 0);
        assert_eq!(details["timer_source"], "GpuBoundary");
        assert!(details["min_normal_dot"].as_f64().unwrap() > 0.);
        assert!(details["lod_reversal_ms"].as_f64().unwrap() <= 196.67);
        assert_eq!(details["lod_single_discard_free"], true);
        let n = receipt.tier1_numeric;
        assert!(n.gpu_vs_cpu_max_err_mm_per_m <= 0.05 && n.protected_landmark_err_mm_per_m <= 0.5);
        assert_eq!(n.pose_unapproved_intersections, 0);
        assert!(n.eyelid_seal_complete && n.canopy_green_excess_delta <= 0.05);
        assert!(n.silhouette_iou_turnaround_min >= 0.85 && n.silhouette_iou_golden_min >= 0.97);
        assert_eq!(receipt.sheet_digests_sha256.len(), 4);
        for stem in [
            "turntable_masks",
            "portrait_closeup",
            "studio_canopy_keys",
            "wetness_matrix",
        ] {
            let png = out.read(&format!("{stem}.png"));
            assert_eq!(
                receipt.sheet_digests_sha256[stem],
                format!("{:x}", Sha256::digest(&png))
            );
            let image = image::load_from_memory(&png).unwrap().into_rgba8();
            assert!(image.pixels().any(|p| p != image.get_pixel(0, 0)));
        }
    }
}

#[test]
fn project_products_are_read_and_validated_before_fallback() {
    use bytemuck::Zeroable;
    use sha2::{Digest, Sha256};
    use strata_asset::{
        LodRange48B, MaterialRef48B, Str2Mesh, Str2Writer, Submesh16B, Vertex44B,
        STR2_KIND_RIGID_MESH,
    };
    let bytes = Str2Writer::encode_mesh(&Str2Mesh {
        kind: STR2_KIND_RIGID_MESH,
        vertices: vec![Vertex44B::zeroed(); 3],
        indices: vec![0, 1, 2],
        lods: vec![LodRange48B {
            index_count: 3,
            vertex_count: 3,
            ..Zeroable::zeroed()
        }],
        materials: vec![MaterialRef48B::zeroed()],
        submeshes: vec![Submesh16B {
            index_count: 3,
            ..Zeroable::zeroed()
        }],
        ..Default::default()
    })
    .unwrap();
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let root = std::env::temp_dir().join(format!("lookdev-products-{}", std::process::id()));
    let cache = root.join(".strata/cache");
    fs::create_dir_all(&cache).unwrap();
    let project = Capture(root);
    let root = project.0.to_str().unwrap();
    let direct = project.0.join("subject_family_a.str2");
    let cached = cache.join(format!("subject_family_a@{digest}.str2"));
    fs::write(&direct, &bytes).unwrap();
    for path in [&direct, &cached] {
        if path == &cached {
            fs::rename(&direct, &cached).unwrap()
        }
        let (_, r) = run(&["--project", root], QaStatusV1::Hold);
        assert_eq!(r.product_sha256, digest);
    }
    fs::write(&cached, b"not a container").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_strata"))
        .args([
            "lookdev",
            "--gate-strict",
            "--project",
            root,
            "--asset",
            "subject_family_a",
            "--out",
            root,
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!project.0.join("qa_receipt.json").exists());
}
