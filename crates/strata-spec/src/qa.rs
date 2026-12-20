//! Tier-1 `QaReceiptV1` and Tier-2 `VlmVerdictV1` schema stubs.

use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ErrorKind};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QaReceiptV1 {
    pub schema: String,
    pub product_sha256: String,
    pub pass: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VlmVerdictV1 {
    pub schema: String,
    pub product_sha256: String,
    pub repair_iteration: u32,
}

pub fn decode_qa_receipt_v1(source: &str, _bytes: &[u8]) -> Result<QaReceiptV1, Diagnostic> {
    Err(Diagnostic::new(
        source,
        "$".into(),
        ErrorKind::InvalidField,
        "Unimplemented: decode_qa_receipt_v1".into(),
    ))
}
