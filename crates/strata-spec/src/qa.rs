//! Versioned numeric QA receipts and digest-bound vision verdicts.

use alloc::{
    collections::{btree_map::Entry, BTreeMap},
    string::String,
    vec::Vec,
};
use core::fmt;
use serde::{de, Deserialize, Deserializer, Serialize};

use crate::assets::{identifier, schema_codec, sha256, FieldError, LicenseClass, Validation};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaReceiptV1 {
    pub schema: String,
    pub asset_id: String,
    pub build_key_sha256: String,
    pub product_sha256: String,
    pub license_classes: Vec<LicenseClass>,
    pub backend: String,
    pub tier1_numeric: QaNumericV1,
    #[serde(deserialize_with = "deserialize_sheets")]
    pub sheet_digests_sha256: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier2_vision: Option<QaVisionV1>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QaStatusV1 {
    Pass,
    Fail,
    Hold,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaNumericV1 {
    pub status: QaStatusV1,
    pub route_cold_bytes: u64,
    pub route_cold_ceiling: u64,
    pub gpu_vs_cpu_max_err_mm_per_m: f64,
    pub protected_landmark_err_mm_per_m: f64,
    pub pose_unapproved_intersections: u32,
    pub eyelid_seal_complete: bool,
    pub silhouette_iou_turnaround_min: f64,
    pub silhouette_iou_golden_min: f64,
    pub baked_shadow_abs_r_ao: f64,
    pub baked_shadow_abs_r_up: f64,
    pub canopy_green_excess_delta: f64,
    pub dark_mask_luma_p05: f64,
    pub motion_compensated_shimmer: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QaVisionV1 {
    pub mode: String,
    pub verdict_sha256: String,
    pub scores: VlmScoresV1,
    pub major_defects: u32,
    pub repair_iteration: u32,
}

/// The gate compares these recorded digests against its trusted inputs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VlmVerdictV1 {
    pub schema: String,
    pub product_sha256: String,
    pub recipe_sha256: String,
    pub reference_sha256: String,
    #[serde(deserialize_with = "deserialize_sheets")]
    pub sheet_digests_sha256: BTreeMap<String, String>,
    pub scores: VlmScoresV1,
    pub unresolved_majors: u32,
    pub repair_iteration: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VlmScoresV1 {
    pub proportions: f64,
    pub deformation: f64,
    pub materials_groom: f64,
    pub delighting: f64,
    pub reference_match: f64,
}

impl QaReceiptV1 {
    fn validate(&self) -> Validation {
        identifier("asset_id", &self.asset_id)?;
        sha256("build_key_sha256", &self.build_key_sha256)?;
        sha256("product_sha256", &self.product_sha256)?;
        identifier("backend", &self.backend)?;
        self.tier1_numeric
            .validate()
            .map_err(|error| error.in_field("tier1_numeric"))?;
        validate_sheets(&self.sheet_digests_sha256)?;
        if let Some(vision) = &self.tier2_vision {
            vision
                .validate()
                .map_err(|error| error.in_field("tier2_vision"))?;
        }
        Ok(())
    }
}

impl QaNumericV1 {
    fn validate(&self) -> Validation {
        for (field, value) in [
            (
                "gpu_vs_cpu_max_err_mm_per_m",
                self.gpu_vs_cpu_max_err_mm_per_m,
            ),
            (
                "protected_landmark_err_mm_per_m",
                self.protected_landmark_err_mm_per_m,
            ),
            (
                "silhouette_iou_turnaround_min",
                self.silhouette_iou_turnaround_min,
            ),
            ("silhouette_iou_golden_min", self.silhouette_iou_golden_min),
            ("baked_shadow_abs_r_ao", self.baked_shadow_abs_r_ao),
            ("baked_shadow_abs_r_up", self.baked_shadow_abs_r_up),
            ("canopy_green_excess_delta", self.canopy_green_excess_delta),
            ("dark_mask_luma_p05", self.dark_mask_luma_p05),
            (
                "motion_compensated_shimmer",
                self.motion_compensated_shimmer,
            ),
        ] {
            if !value.is_finite() {
                return Err(FieldError::invalid(field, "expected a finite measurement"));
            }
        }
        Ok(())
    }
}

impl QaVisionV1 {
    fn validate(&self) -> Validation {
        identifier("mode", &self.mode)?;
        sha256("verdict_sha256", &self.verdict_sha256)?;
        self.scores.validate()
    }
}

impl VlmVerdictV1 {
    fn validate(&self) -> Validation {
        sha256("product_sha256", &self.product_sha256)?;
        sha256("recipe_sha256", &self.recipe_sha256)?;
        sha256("reference_sha256", &self.reference_sha256)?;
        if self.sheet_digests_sha256.is_empty() {
            return Err(FieldError::invalid(
                "sheet_digests_sha256",
                "expected at least one contact-sheet digest",
            ));
        }
        validate_sheets(&self.sheet_digests_sha256)?;
        self.scores.validate()
    }
}

impl VlmScoresV1 {
    fn validate(&self) -> Validation {
        for (field, score) in [
            ("proportions", self.proportions),
            ("deformation", self.deformation),
            ("materials_groom", self.materials_groom),
            ("delighting", self.delighting),
            ("reference_match", self.reference_match),
        ] {
            if !(1.0..=5.0).contains(&score) {
                return Err(
                    FieldError::invalid(field, "expected a score in 1..=5").in_field("scores")
                );
            }
        }
        Ok(())
    }
}

fn validate_sheets(sheets: &BTreeMap<String, String>) -> Validation {
    for (sheet, digest) in sheets {
        identifier(sheet, sheet)
            .and_then(|()| sha256(sheet, digest))
            .map_err(|error| error.in_field("sheet_digests_sha256"))?;
    }
    Ok(())
}

fn deserialize_sheets<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    struct Sheets;

    impl<'de> de::Visitor<'de> for Sheets {
        type Value = BTreeMap<String, String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object mapping unique contact-sheet identifiers to digests")
        }

        fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
            let mut sheets = BTreeMap::new();
            while let Some(sheet) = map.next_key()? {
                match sheets.entry(sheet) {
                    Entry::Occupied(_) => {
                        return Err(de::Error::custom("duplicate contact-sheet identifier"));
                    }
                    Entry::Vacant(entry) => {
                        entry.insert(map.next_value()?);
                    }
                }
            }
            Ok(sheets)
        }
    }

    deserializer.deserialize_map(Sheets)
}

schema_codec!(
    QaReceiptV1,
    "strata.qa_receipt.v1",
    decode_qa_receipt_v1,
    encode_qa_receipt_v1
);
schema_codec!(
    VlmVerdictV1,
    "strata.vlm_verdict.v1",
    decode_vlm_verdict_v1,
    encode_vlm_verdict_v1
);
