//! Versioned asset manifests, sidecars, provenance, and locks.

use alloc::{format, string::String, vec, vec::Vec};
use serde::{de::IgnoredAny, Deserialize, Serialize};

use crate::{location::append_field, Diagnostic, ErrorKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LicenseClass {
    Permissive,
    CopyleftTool,
    CommercialApi,
    Restricted,
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetManifestV2 {
    pub schema: String,
    pub assets: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetSidecarV1 {
    pub schema: String,
    pub asset_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvenanceV1 {
    pub schema: String,
    pub asset_id: String,
    pub license_classes: Vec<LicenseClass>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetLockEntryV1 {
    pub asset_id: String,
    pub product: String,
    pub build_key_sha256: String,
    pub target: String,
    pub license_classes: Vec<LicenseClass>,
    pub qa_receipt_sha256: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetLockV1 {
    pub schema: String,
    pub generation: u64,
    pub assets: Vec<AssetLockEntryV1>,
}

impl AssetManifestV2 {
    fn validate(&self) -> Validation {
        identifiers("assets", &self.assets)
    }
}

impl AssetSidecarV1 {
    fn validate(&self) -> Validation {
        identifier("asset_id", &self.asset_id)
    }
}

impl ProvenanceV1 {
    fn validate(&self) -> Validation {
        identifier("asset_id", &self.asset_id)
    }
}

impl AssetLockEntryV1 {
    fn validate(&self) -> Validation {
        identifier("asset_id", &self.asset_id)?;
        if self
            .product
            .split_once('@')
            .is_none_or(|(id, digest)| id != self.asset_id || !is_sha256(digest))
        {
            return Err(FieldError::invalid(
                "product",
                "expected this entry's asset_id followed by @ and 64 lowercase hexadecimal digits",
            ));
        }
        sha256("build_key_sha256", &self.build_key_sha256)?;
        identifier("target", &self.target)?;
        if let Some(digest) = &self.qa_receipt_sha256 {
            sha256("qa_receipt_sha256", digest)?;
        }
        Ok(())
    }
}

impl AssetLockV1 {
    fn validate(&self) -> Validation {
        for (index, entry) in self.assets.iter().enumerate() {
            entry
                .validate()
                .map_err(|error| error.in_item(index).in_field("assets"))?;
        }
        Ok(())
    }
}

macro_rules! schema_codec {
    ($ty:ty, $schema:literal, $decode:ident, $encode:ident) => {
        impl $ty {
            fn validate_document(
                &self,
                source: &str,
                bytes: &[u8],
            ) -> Result<(), $crate::Diagnostic> {
                if self.schema != $schema {
                    return Err(
                        $crate::assets::FieldError::version($schema).diagnostic(source, bytes)
                    );
                }
                self.validate()
                    .map_err(|error| error.diagnostic(source, bytes))
            }
        }

        pub fn $decode(source: &str, bytes: &[u8]) -> Result<$ty, $crate::Diagnostic> {
            let value: $ty = $crate::decode_diagnostic(source, bytes)?;
            value.validate_document(source, bytes)?;
            Ok(value)
        }

        pub fn $encode(value: &$ty) -> Result<alloc::vec::Vec<u8>, $crate::Diagnostic> {
            let bytes = serde_json::to_vec(value).map_err(|error| {
                $crate::Diagnostic::new(
                    $schema,
                    "$".into(),
                    $crate::ErrorKind::Json,
                    alloc::string::ToString::to_string(&error),
                )
            })?;
            value.validate_document($schema, &bytes)?;
            Ok(bytes)
        }
    };
}
pub(crate) use schema_codec;

schema_codec!(
    AssetManifestV2,
    "strata.assets.v2",
    decode_asset_manifest_v2,
    encode_asset_manifest_v2
);
schema_codec!(
    AssetSidecarV1,
    "strata.asset.v1",
    decode_asset_sidecar_v1,
    encode_asset_sidecar_v1
);
schema_codec!(
    ProvenanceV1,
    "strata.provenance.v1",
    decode_provenance_v1,
    encode_provenance_v1
);
schema_codec!(
    AssetLockV1,
    "strata.assets.lock.v1",
    decode_asset_lock_v1,
    encode_asset_lock_v1
);

enum PathPart {
    Field(String),
    Index(usize),
}

pub(crate) type Validation = Result<(), FieldError>;

pub(crate) struct FieldError {
    path: Vec<PathPart>,
    kind: ErrorKind,
    message: String,
}

impl FieldError {
    pub(crate) fn invalid(field: &str, message: &str) -> Self {
        Self {
            path: vec![PathPart::Field(field.into())],
            kind: ErrorKind::InvalidField,
            message: message.into(),
        }
    }

    pub(crate) fn version(expected: &str) -> Self {
        Self {
            path: vec![PathPart::Field("schema".into())],
            kind: ErrorKind::Version,
            message: format!("expected schema {expected}"),
        }
    }

    pub(crate) fn in_field(mut self, field: &str) -> Self {
        self.path.insert(0, PathPart::Field(field.into()));
        self
    }

    fn in_item(mut self, index: usize) -> Self {
        self.path.insert(0, PathPart::Index(index));
        self
    }

    pub(crate) fn diagnostic(self, source: &str, bytes: &[u8]) -> Diagnostic {
        let mut path = String::from("$");
        for part in &self.path {
            match part {
                PathPart::Field(field) => append_field(&mut path, field),
                PathPart::Index(index) => path.push_str(&format!("[{index}]")),
            }
        }
        let mut diagnostic = Diagnostic::new(source, path, self.kind, self.message);
        if let Some(end) = field_end(bytes, &self.path) {
            let prefix = &bytes[..end];
            diagnostic.line = Some(prefix.iter().filter(|&&byte| byte == b'\n').count() + 1);
            diagnostic.column = Some(
                prefix
                    .iter()
                    .rposition(|&byte| byte == b'\n')
                    .map_or(end, |newline| end - newline - 1),
            );
        }
        diagnostic
    }
}

pub(crate) fn identifier(field: &str, value: &str) -> Validation {
    if value.trim().is_empty() {
        return Err(FieldError::invalid(
            field,
            "expected a non-empty identifier",
        ));
    }
    Ok(())
}

pub(crate) fn identifiers(field: &str, values: &[String]) -> Validation {
    for (index, value) in values.iter().enumerate() {
        if value.trim().is_empty() {
            return Err(FieldError {
                path: vec![PathPart::Field(field.into()), PathPart::Index(index)],
                kind: ErrorKind::InvalidField,
                message: "expected a non-empty identifier".into(),
            });
        }
    }
    Ok(())
}

pub(crate) fn sha256(field: &str, digest: &str) -> Validation {
    if !is_sha256(digest) {
        return Err(FieldError::invalid(
            field,
            "expected 64 lowercase hexadecimal digits",
        ));
    }
    Ok(())
}

fn is_sha256(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Locate the last byte of a semantic error's value in already decoded JSON.
fn field_end(bytes: &[u8], path: &[PathPart]) -> Option<usize> {
    let mut rest = next_token(bytes);
    for part in path {
        match part {
            PathPart::Field(field) => {
                rest = next_token(rest.strip_prefix(b"{")?);
                loop {
                    let mut key = serde_json::Deserializer::from_slice(rest).into_iter::<String>();
                    let name = key.next()?.ok()?;
                    rest = next_token(&rest[key.byte_offset()..]);
                    if name == *field {
                        break;
                    }
                    rest = next_token(&rest[value_len(rest)?..]);
                }
            }
            PathPart::Index(index) => {
                rest = next_token(rest.strip_prefix(b"[")?);
                for _ in 0..*index {
                    rest = next_token(&rest[value_len(rest)?..]);
                }
            }
        }
    }
    Some(bytes.len() - rest.len() + value_len(rest)?)
}

fn value_len(bytes: &[u8]) -> Option<usize> {
    let mut value = serde_json::Deserializer::from_slice(bytes).into_iter::<IgnoredAny>();
    value.next()?.ok()?;
    Some(value.byte_offset())
}

fn next_token(bytes: &[u8]) -> &[u8] {
    let offset = bytes
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b',' | b':'))
        .unwrap_or(bytes.len());
    &bytes[offset..]
}
