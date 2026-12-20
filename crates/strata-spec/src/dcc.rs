//! Offline DCC recipe schema stub.

use alloc::string::String;
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ErrorKind};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DccRecipeV1 {
    pub schema: String,
    pub recipe_id: String,
    pub script_sha256: String,
}

pub fn decode_dcc_recipe_v1(source: &str, _bytes: &[u8]) -> Result<DccRecipeV1, Diagnostic> {
    Err(Diagnostic::new(
        source,
        "$".into(),
        ErrorKind::InvalidField,
        "Unimplemented: decode_dcc_recipe_v1".into(),
    ))
}
