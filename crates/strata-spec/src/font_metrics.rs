//! Cooked font metrics table schema stub for deterministic LTR wrapping.

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ErrorKind};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FontMetricsTableV1 {
    pub schema: String,
    pub family: String,
    pub units_per_em: u16,
    pub advances: Vec<(u32, i32)>,
}

pub fn decode_font_metrics_table_v1(
    source: &str,
    _bytes: &[u8],
) -> Result<FontMetricsTableV1, Diagnostic> {
    Err(Diagnostic::new(
        source,
        "$".into(),
        ErrorKind::InvalidField,
        "Unimplemented: decode_font_metrics_table_v1".into(),
    ))
}
