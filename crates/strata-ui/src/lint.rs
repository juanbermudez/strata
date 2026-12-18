use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};
use crate::tokens::UiThemeTokens;

pub const FLOOR_PRIMARY_BODY_CONTRAST: f32 = 7.0;
pub const FLOOR_READBACK_CONTRAST: f32 = 5.5;
pub const FLOOR_MUTED_CONTRAST: f32 = 4.5;
pub const FLOOR_ACTIVE_BORDER_CONTRAST: f32 = 3.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeLintIssue {
    pub token_pair: String,
    pub ratio: f32,
    pub required: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ThemeLintSummary {
    pub checked_pairs: usize,
    pub min_ratio: f32,
}

pub fn verify_theme(_tokens: &UiThemeTokens) -> Result<ThemeLintSummary, Vec<ThemeLintIssue>> {
    Ok(ThemeLintSummary::default())
}
