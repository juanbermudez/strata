//! Offline DCC recipe declarations.

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::assets::{identifier, identifiers, schema_codec, sha256, Validation};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DccRecipeV1 {
    pub schema: String,
    pub recipe_id: String,
    pub executable_sha256: String,
    pub script_sha256: String,
    pub args_schema_version: u32,
    /// Logical inputs the runner must mount read-only.
    pub read_only_inputs: Vec<String>,
    /// Logical outputs the runner must confine to its scratch directory.
    pub scratch_outputs: Vec<String>,
}

impl DccRecipeV1 {
    fn validate(&self) -> Validation {
        identifier("recipe_id", &self.recipe_id)?;
        sha256("executable_sha256", &self.executable_sha256)?;
        sha256("script_sha256", &self.script_sha256)?;
        identifiers("read_only_inputs", &self.read_only_inputs)?;
        identifiers("scratch_outputs", &self.scratch_outputs)
    }
}

schema_codec!(
    DccRecipeV1,
    "strata.dcc_recipe.v1",
    decode_dcc_recipe_v1,
    encode_dcc_recipe_v1
);
