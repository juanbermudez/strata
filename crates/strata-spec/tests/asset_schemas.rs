use std::fmt::Debug;

use strata_spec::{
    assets::{
        decode_asset_lock_v1, decode_asset_manifest_v2, decode_asset_sidecar_v1,
        decode_provenance_v1, encode_asset_lock_v1, encode_asset_manifest_v2,
        encode_asset_sidecar_v1, encode_provenance_v1, LicenseClass,
    },
    dcc::{decode_dcc_recipe_v1, encode_dcc_recipe_v1},
    font_metrics::{decode_font_metrics_table_v1, encode_font_metrics_table_v1},
    qa::{
        decode_qa_receipt_v1, decode_vlm_verdict_v1, encode_qa_receipt_v1, encode_vlm_verdict_v1,
        QaStatusV1,
    },
    Diagnostic, ErrorKind,
};

const SOURCE: &str = "fixtures/asset.json";
const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const MANIFEST: &str = r#"{
  "schema": "strata.assets.v2",
  "assets": ["surface_a", "surface_b"]
}"#;
const SIDECAR: &str = r#"{
  "schema": "strata.asset.v1",
  "asset_id": "surface_a"
}"#;
const PROVENANCE: &str = r#"{
  "schema": "strata.provenance.v1",
  "asset_id": "surface_a",
  "license_classes": ["permissive", "copyleft-tool", "commercial-api", "restricted", "unknown"]
}"#;
const LOCK: &str = r#"{
  "schema": "strata.assets.lock.v1",
  "generation": 4294967296,
  "assets": [
    {
      "asset_id": "surface_a",
      "product": "surface_a@DIGEST",
      "build_key_sha256": "DIGEST",
      "target": "web-bc",
      "license_classes": ["permissive"],
      "qa_receipt_sha256": "DIGEST"
    },
    {
      "asset_id": "surface_b",
      "product": "surface_b@DIGEST",
      "build_key_sha256": "DIGEST",
      "target": "web-bc",
      "license_classes": ["copyleft-tool"]
    }
  ]
}"#;
const RECEIPT: &str = r#"{
  "schema": "strata.qa_receipt.v1",
  "asset_id": "surface_a",
  "build_key_sha256": "DIGEST",
  "product_sha256": "DIGEST",
  "license_classes": ["permissive", "copyleft-tool"],
  "backend": "Metal",
  "tier1_numeric": {
    "status": "pass",
    "route_cold_bytes": 2418900,
    "route_cold_ceiling": 2860000,
    "gpu_vs_cpu_max_err_mm_per_m": 0.018,
    "protected_landmark_err_mm_per_m": 0.31,
    "pose_unapproved_intersections": 0,
    "eyelid_seal_complete": true,
    "silhouette_iou_turnaround_min": 0.892,
    "silhouette_iou_golden_min": 0.984,
    "baked_shadow_abs_r_ao": 0.18,
    "baked_shadow_abs_r_up": 0.14,
    "canopy_green_excess_delta": 0.021,
    "dark_mask_luma_p05": 0.019,
    "motion_compensated_shimmer": 0.007
  },
  "sheet_digests_sha256": {
    "lighting_4x2": "DIGEST",
    "poses_4x2": "DIGEST",
    "diag_1x8": "DIGEST"
  },
  "tier2_vision": {
    "mode": "strict_verified",
    "verdict_sha256": "DIGEST",
    "scores": {
      "proportions": 4.5, "deformation": 4.5, "materials_groom": 4.5,
      "delighting": 5.0, "reference_match": 4.5
    },
    "major_defects": 0,
    "repair_iteration": 0
  }
}"#;
const VERDICT: &str = r#"{
  "schema": "strata.vlm_verdict.v1",
  "product_sha256": "DIGEST",
  "recipe_sha256": "DIGEST",
  "reference_sha256": "DIGEST",
  "sheet_digests_sha256": {"views/pose": "DIGEST"},
  "scores": {
    "proportions": 4.5,
    "deformation": 5,
    "materials_groom": 1,
    "delighting": 4,
    "reference_match": 3.75
  },
  "unresolved_majors": 1,
  "repair_iteration": 3
}"#;
const DCC: &str = r#"{
  "schema": "strata.dcc_recipe.v1",
  "recipe_id": "extract_surface",
  "executable_sha256": "DIGEST",
  "script_sha256": "DIGEST",
  "args_schema_version": 1,
  "read_only_inputs": ["source_mesh"],
  "scratch_outputs": ["baked_mesh"]
}"#;
const FONT: &str = r#"{
  "schema": "strata.font_metrics.v1",
  "family": "Example Sans",
  "units_per_em": 1000,
  "advances": [[5, 512], [12, 600]],
  "kern": [[5, 12, -32]],
  "gsub": {
    "kern": {"5": 42},
    "tnum": {"12": 112},
    "lnum": {"12": 212},
    "zero": {"12": 312},
    "case": {"5": 24}
  }
}"#;

fn round_trip<T: Debug + PartialEq>(
    fixture: &str,
    decode: fn(&str, &[u8]) -> Result<T, Diagnostic>,
    encode: fn(&T) -> Result<Vec<u8>, Diagnostic>,
) -> T {
    let input = fixture.replace("DIGEST", SHA);
    let decoded = decode(SOURCE, input.as_bytes()).unwrap();
    let encoded = encode(&decoded).unwrap();
    assert_eq!(decode(SOURCE, &encoded).unwrap(), decoded);
    decoded
}

fn assert_diagnostic(error: Diagnostic, kind: ErrorKind, path: &str, line: usize, column: usize) {
    assert_eq!(error.source, SOURCE);
    assert_eq!(error.kind, kind);
    assert_eq!(error.path, path);
    assert_eq!((error.line, error.column), (Some(line), Some(column)));
}

#[test]
fn round_trips_asset_documents() {
    let manifest = round_trip(MANIFEST, decode_asset_manifest_v2, encode_asset_manifest_v2);
    assert_eq!(manifest.assets, ["surface_a", "surface_b"]);
    let sidecar = round_trip(SIDECAR, decode_asset_sidecar_v1, encode_asset_sidecar_v1);
    assert_eq!(sidecar.asset_id, manifest.assets[0]);
    let provenance = round_trip(PROVENANCE, decode_provenance_v1, encode_provenance_v1);
    assert_eq!(
        provenance.license_classes,
        [
            LicenseClass::Permissive,
            LicenseClass::CopyleftTool,
            LicenseClass::CommercialApi,
            LicenseClass::Restricted,
            LicenseClass::Unknown,
        ]
    );
    let lock = round_trip(LOCK, decode_asset_lock_v1, encode_asset_lock_v1);
    assert_eq!(lock.generation, 4_294_967_296);
    assert_eq!(lock.assets[0].qa_receipt_sha256.as_deref(), Some(SHA));
    assert_eq!(lock.assets[1].qa_receipt_sha256, None);
}

#[test]
fn round_trips_qa_documents() {
    let receipt = round_trip(RECEIPT, decode_qa_receipt_v1, encode_qa_receipt_v1);
    assert_eq!(receipt.tier1_numeric.status, QaStatusV1::Pass);
    assert_eq!(receipt.tier2_vision.unwrap().scores.proportions, 4.5);

    let held = RECEIPT
        .split_once(",\n  \"tier2_vision\"")
        .unwrap()
        .0
        .replace("\"pass\"", "\"hold\"");
    let receipt = round_trip(
        &format!("{held}\n}}"),
        decode_qa_receipt_v1,
        encode_qa_receipt_v1,
    );
    assert_eq!(receipt.tier1_numeric.status, QaStatusV1::Hold);
    assert_eq!(receipt.tier2_vision, None);

    let verdict = round_trip(VERDICT, decode_vlm_verdict_v1, encode_vlm_verdict_v1);
    assert_eq!(verdict.scores.proportions, 4.5);
    assert_eq!(verdict.scores.materials_groom, 1.0);
    assert_eq!(verdict.unresolved_majors, 1);
    assert_eq!(verdict.repair_iteration, 3);
}

#[test]
fn round_trips_dcc_and_font_documents() {
    let recipe = round_trip(DCC, decode_dcc_recipe_v1, encode_dcc_recipe_v1);
    assert_eq!(recipe.read_only_inputs, ["source_mesh"]);
    assert_eq!(recipe.scratch_outputs, ["baked_mesh"]);
    let metrics = round_trip(
        FONT,
        decode_font_metrics_table_v1,
        encode_font_metrics_table_v1,
    );
    assert_eq!(metrics.advances, [(5, 512), (12, 600)]);
    assert_eq!(metrics.kern, [(5, 12, -32)]);
    assert_eq!(metrics.gsub.tnum[&12], 112);
}

#[test]
fn all_decoders_reject_wrong_schema_tags_at_the_tag_value() {
    macro_rules! wrong_tag {
        ($fixture:expr, $decode:ident) => {{
            let body = $fixture.split_once(",\n").unwrap().1;
            let input = format!("{{\n  \"schema\": \"wrong\",\n{body}").replace("DIGEST", SHA);
            assert_diagnostic(
                $decode(SOURCE, input.as_bytes()).unwrap_err(),
                ErrorKind::Version,
                "$.schema",
                2,
                19,
            );
        }};
    }
    wrong_tag!(MANIFEST, decode_asset_manifest_v2);
    wrong_tag!(SIDECAR, decode_asset_sidecar_v1);
    wrong_tag!(PROVENANCE, decode_provenance_v1);
    wrong_tag!(LOCK, decode_asset_lock_v1);
    wrong_tag!(RECEIPT, decode_qa_receipt_v1);
    wrong_tag!(VERDICT, decode_vlm_verdict_v1);
    wrong_tag!(DCC, decode_dcc_recipe_v1);
    wrong_tag!(FONT, decode_font_metrics_table_v1);
}

#[test]
fn rejects_empty_identifiers_and_malformed_product_ids() {
    let empty_sidecar = SIDECAR.replace("surface_a", " ");
    assert_diagnostic(
        decode_asset_sidecar_v1(SOURCE, empty_sidecar.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        "$.asset_id",
        3,
        17,
    );
    let empty_manifest_id = MANIFEST.replace("surface_b", "");
    assert_diagnostic(
        decode_asset_manifest_v2(SOURCE, empty_manifest_id.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        "$.assets[1]",
        3,
        28,
    );

    for product in [
        "surface_b".to_owned(),
        format!("@{SHA}"),
        format!("surface_b@@{SHA}"),
        format!("surface_c@{SHA}"),
        format!("surface_b@{}", SHA.to_ascii_uppercase()),
    ] {
        let lock = LOCK
            .replace("surface_b@DIGEST", &product)
            .replace("DIGEST", SHA);
        assert_diagnostic(
            decode_asset_lock_v1(SOURCE, lock.as_bytes()).unwrap_err(),
            ErrorKind::InvalidField,
            "$.assets[1].product",
            15,
            19 + product.len(),
        );
    }
}

#[test]
fn rejects_short_and_uppercase_digests_at_nested_values() {
    let upper = SHA.to_ascii_uppercase();
    let lock = LOCK
        .replace(
            "\"qa_receipt_sha256\": \"DIGEST\"",
            "\"qa_receipt_sha256\": \"abc\"",
        )
        .replace("DIGEST", SHA);
    assert_diagnostic(
        decode_asset_lock_v1(SOURCE, lock.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        "$.assets[0].qa_receipt_sha256",
        11,
        32,
    );
    let verdict = VERDICT
        .replace(
            "\"views/pose\": \"DIGEST\"",
            &format!("\"views/pose\": \"{upper}\""),
        )
        .replace("DIGEST", SHA);
    assert_diagnostic(
        decode_vlm_verdict_v1(SOURCE, verdict.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        r#"$.sheet_digests_sha256["views/pose"]"#,
        6,
        107,
    );
    let receipt = RECEIPT
        .replace(
            "\"verdict_sha256\": \"DIGEST\"",
            "\"verdict_sha256\": \"00\"",
        )
        .replace("DIGEST", SHA);
    assert_diagnostic(
        decode_qa_receipt_v1(SOURCE, receipt.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        "$.tier2_vision.verdict_sha256",
        31,
        26,
    );
}

#[test]
fn rejects_duplicate_contact_sheet_identifiers() {
    let verdict = VERDICT
        .replace(
            r#"{"views/pose": "DIGEST"}"#,
            "{\n    \"views/pose\": \"abc\",\n    \"views/pose\": \"DIGEST\"\n  }",
        )
        .replace("DIGEST", SHA);
    assert_diagnostic(
        decode_vlm_verdict_v1(SOURCE, verdict.as_bytes()).unwrap_err(),
        ErrorKind::Json,
        r#"$.sheet_digests_sha256["views/pose"]"#,
        8,
        16,
    );
}

#[test]
fn rejects_unknown_fields_at_the_offending_keys() {
    for key in ["shell", "url"] {
        let recipe = DCC
            .replace(
                "\"args_schema_version\": 1,",
                &format!("\"{key}\": \"unexpected\","),
            )
            .replace("DIGEST", SHA);
        assert_diagnostic(
            decode_dcc_recipe_v1(SOURCE, recipe.as_bytes()).unwrap_err(),
            ErrorKind::Json,
            &format!("$.{key}"),
            6,
            4 + key.len(),
        );
    }
    let font = FONT.replace("\"case\":", "\"liga\":");
    assert_diagnostic(
        decode_font_metrics_table_v1(SOURCE, font.as_bytes()).unwrap_err(),
        ErrorKind::Json,
        "$.gsub.liga",
        12,
        10,
    );
}

#[test]
fn validates_font_units_and_vlm_scores_on_decode_and_encode() {
    let font = FONT.replace("1000", "0");
    assert_diagnostic(
        decode_font_metrics_table_v1(SOURCE, font.as_bytes()).unwrap_err(),
        ErrorKind::InvalidField,
        "$.units_per_em",
        4,
        19,
    );
    for score in ["0", "5.01"] {
        let verdict = VERDICT
            .replace("\"delighting\": 4", &format!("\"delighting\": {score}"))
            .replace("DIGEST", SHA);
        assert_diagnostic(
            decode_vlm_verdict_v1(SOURCE, verdict.as_bytes()).unwrap_err(),
            ErrorKind::InvalidField,
            "$.scores.delighting",
            11,
            18 + score.len(),
        );
    }

    let mut font = decode_font_metrics_table_v1(SOURCE, FONT.as_bytes()).unwrap();
    font.units_per_em = 0;
    let error = encode_font_metrics_table_v1(&font).unwrap_err();
    assert_eq!(error.source, "strata.font_metrics.v1");
    assert_eq!(error.path, "$.units_per_em");

    let valid_verdict = VERDICT.replace("DIGEST", SHA);
    let mut verdict = decode_vlm_verdict_v1(SOURCE, valid_verdict.as_bytes()).unwrap();
    verdict.scores.reference_match = f64::NAN;
    let error = encode_vlm_verdict_v1(&verdict).unwrap_err();
    assert_eq!(error.source, "strata.vlm_verdict.v1");
    assert_eq!(error.path, "$.scores.reference_match");
}
