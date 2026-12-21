//! Cooked font metrics for deterministic LTR wrapping.

use alloc::{collections::BTreeMap, string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::assets::{identifier, schema_codec, FieldError, Validation};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FontMetricsTableV1 {
    pub schema: String,
    pub family: String,
    pub units_per_em: u16,
    /// Pairs of glyph ID and unhinted advance in font units.
    pub advances: Vec<(u32, i32)>,
    /// Left glyph ID, right glyph ID, and adjustment in font units.
    pub kern: Vec<(u32, u32, i32)>,
    pub gsub: GsubFeaturesV1,
}

/// Each map substitutes one input glyph ID with one output glyph ID.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GsubFeaturesV1 {
    pub kern: BTreeMap<u32, u32>,
    pub tnum: BTreeMap<u32, u32>,
    pub lnum: BTreeMap<u32, u32>,
    pub zero: BTreeMap<u32, u32>,
    pub case: BTreeMap<u32, u32>,
}

impl FontMetricsTableV1 {
    fn validate(&self) -> Validation {
        identifier("family", &self.family)?;
        if self.units_per_em == 0 {
            return Err(FieldError::invalid(
                "units_per_em",
                "expected a positive value",
            ));
        }
        Ok(())
    }
}

schema_codec!(
    FontMetricsTableV1,
    "strata.font_metrics.v1",
    decode_font_metrics_table_v1,
    encode_font_metrics_table_v1
);
