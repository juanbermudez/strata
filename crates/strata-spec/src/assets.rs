//! Asset manifest, sidecar, provenance, and lock schema stubs.

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ErrorKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseClass {
    Permissive,
    CopyleftTool,
    CommercialApi,
    Restricted,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetManifestV2 {
    pub schema: String,
    pub assets: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetSidecarV1 {
    pub schema: String,
    pub asset_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProvenanceV1 {
    pub schema: String,
    pub asset_id: String,
    pub license_classes: Vec<LicenseClass>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetLockEntryV1 {
    pub asset_id: String,
    pub product: String,
    pub build_key_sha256: String,
    pub target: String,
    pub license_classes: Vec<LicenseClass>,
    pub qa_receipt_sha256: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AssetLockV1 {
    pub schema: String,
    pub generation: u64,
    pub assets: Vec<AssetLockEntryV1>,
}

pub fn decode_asset_manifest_v2(
    source: &str,
    _bytes: &[u8],
) -> Result<AssetManifestV2, Diagnostic> {
    Err(Diagnostic::new(
        source,
        "$".into(),
        ErrorKind::InvalidField,
        "Unimplemented: decode_asset_manifest_v2".into(),
    ))
}
