#![no_std]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

use alloc::{
    collections::BTreeSet,
    format,
    string::{String, ToString},
    vec::Vec,
};
use core::fmt;
use serde::{de::DeserializeOwned, Deserialize};
pub use serde_json::Value;

pub mod assets;
pub mod dcc;
pub mod font_metrics;
mod location;
pub mod qa;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Json,
    Version,
    DuplicateId,
    InvalidField,
    Io,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub source: String,
    pub path: String,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub kind: ErrorKind,
    pub message: String,
}

impl Diagnostic {
    pub(crate) fn new(source: &str, path: String, kind: ErrorKind, message: String) -> Self {
        Self {
            source: source.into(),
            path,
            line: None,
            column: None,
            kind,
            message,
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.source, self.path, self.message)
    }
}

impl core::error::Error for Diagnostic {}

pub fn decode_diagnostic<T: DeserializeOwned>(source: &str, bytes: &[u8]) -> Result<T, Diagnostic> {
    serde_json::from_slice(bytes).map_err(|error| {
        let (line, column) = (error.line(), error.column());
        let message = error.to_string();
        let missing = message
            .strip_prefix("missing field `")
            .and_then(|rest| rest.split_once('`'))
            .map(|(field, _)| field);
        Diagnostic {
            source: source.into(),
            path: location::path_at(bytes, line, column, missing),
            line: Some(line),
            column: Some(column),
            kind: ErrorKind::Json,
            message,
        }
    })
}

pub fn decode<T: DeserializeOwned>(source: &str, bytes: &[u8]) -> Result<T, String> {
    decode_diagnostic(source, bytes).map_err(|error| error.to_string())
}

/// FNV-1a over the original bytes, including formatting.
pub fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}

#[derive(Debug, Deserialize)]
pub struct Bundle<T> {
    pub version: u32,
    pub records: Vec<T>,
}

pub trait Record {
    fn id(&self) -> &str;
    /// A diagnostic may begin with a dot-separated field path and ": ".
    fn validate(&self) -> Result<(), String>;
}

pub fn load<T: Record + DeserializeOwned>(
    source: &str,
    bytes: &[u8],
    version: u32,
) -> Result<Bundle<T>, String> {
    load_diagnostic(source, bytes, version).map_err(|error| error.to_string())
}

pub fn load_diagnostic<T: Record + DeserializeOwned>(
    source: &str,
    bytes: &[u8],
    version: u32,
) -> Result<Bundle<T>, Diagnostic> {
    let bundle: Bundle<T> = decode_diagnostic(source, bytes)?;
    if bundle.version != version {
        return Err(Diagnostic::new(
            source,
            "$.version".into(),
            ErrorKind::Version,
            format!("version {}, expected {version}", bundle.version),
        ));
    }
    let mut ids = BTreeSet::new();
    for (index, record) in bundle.records.iter().enumerate() {
        let id = record.id();
        check_unique_id(&mut ids, id).map_err(|message| {
            Diagnostic::new(
                source,
                format!("$.records[{index}].id"),
                ErrorKind::DuplicateId,
                message,
            )
        })?;
        if let Err(message) = record.validate() {
            let mut path = format!("$.records[{index}]");
            if let Some((field, _)) = message.split_once(": ") {
                for segment in field.split('.') {
                    location::append_field(&mut path, segment);
                }
            }
            return Err(Diagnostic::new(
                source,
                path,
                ErrorKind::InvalidField,
                format!("{id}: {message}"),
            ));
        }
    }
    Ok(bundle)
}

pub fn check_unique_id<'a>(ids: &mut BTreeSet<&'a str>, id: &'a str) -> Result<(), String> {
    if ids.insert(id) {
        Ok(())
    } else {
        Err(format!("duplicate {id}"))
    }
}

pub fn finite_range(field: &str, value: f64, min: f64, max: f64) -> Result<(), String> {
    if value.is_finite() && (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(format!("{field}: {value} outside [{min}, {max}]"))
    }
}

#[derive(Debug)]
pub struct Candidate<T> {
    bundle: Bundle<T>,
    digest: u64,
}

impl<T> Candidate<T> {
    pub fn bundle(&self) -> &Bundle<T> {
        &self.bundle
    }
    pub fn content_digest(&self) -> u64 {
        self.digest
    }
    pub fn into_bundle(self) -> Bundle<T> {
        self.bundle
    }
}

impl<T: Record + DeserializeOwned> Candidate<T> {
    pub fn decode(source: &str, bytes: &[u8], version: u32) -> Result<Self, Diagnostic> {
        let bundle = load_diagnostic(source, bytes, version)?;
        Ok(Self {
            bundle,
            digest: digest(bytes),
        })
    }
}

#[cfg(feature = "std")]
pub struct BundleSlot<T> {
    current: Candidate<T>,
}

#[cfg(feature = "std")]
impl<T: Record + DeserializeOwned> BundleSlot<T> {
    pub fn new(current: Candidate<T>) -> Self {
        Self { current }
    }

    pub fn current(&self) -> &Candidate<T> {
        &self.current
    }

    pub fn read_candidate(&self, path: &std::path::Path) -> Result<Candidate<T>, Diagnostic> {
        let source = path.display().to_string();
        let bytes = std::fs::read(path).map_err(|error| {
            Diagnostic::new(&source, "$".into(), ErrorKind::Io, error.to_string())
        })?;
        Candidate::decode(&source, &bytes, self.current.bundle.version)
    }

    /// Commit a fully validated candidate at the caller's tick or reset boundary.
    pub fn swap(&mut self, candidate: Candidate<T>) -> Result<Candidate<T>, Diagnostic> {
        let version = self.current.bundle.version;
        if candidate.bundle.version != version {
            return Err(Diagnostic::new(
                "candidate",
                "$.version".into(),
                ErrorKind::Version,
                format!("version {}, expected {version}", candidate.bundle.version),
            ));
        }
        Ok(core::mem::replace(&mut self.current, candidate))
    }

    pub fn try_reload(&mut self, path: &std::path::Path) -> Result<(), Diagnostic> {
        let candidate = self.read_candidate(path)?;
        self.swap(candidate)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Deserialize)]
    struct Item {
        id: String,
        weight: f64,
    }
    impl Record for Item {
        fn id(&self) -> &str {
            &self.id
        }
        fn validate(&self) -> Result<(), String> {
            finite_range("weight", self.weight, 0., 1.)
        }
    }
    #[test]
    fn rejects_invalid_bundles() {
        for (input, error) in [
            (r#"{"version":2,"records":[]}"#, "version"),
            (
                r#"{"version":1,"records":[{"id":"a","weight":1},{"id":"a","weight":0}]}"#,
                "duplicate a",
            ),
            (
                r#"{"version":1,"records":[{"id":"a","weight":-1}]}"#,
                "weight",
            ),
        ] {
            let diagnostic = load::<Item>("fixture", input.as_bytes(), 1).err().unwrap();
            assert!(diagnostic.contains("fixture") && diagnostic.contains(error));
        }
    }
}
