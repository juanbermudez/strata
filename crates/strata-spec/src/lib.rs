#![no_std]
extern crate alloc;
use alloc::{collections::BTreeSet, format, string::String, vec::Vec};
use serde::{de::DeserializeOwned, Deserialize};
pub use serde_json::Value;
pub fn decode<T: DeserializeOwned>(source: &str, bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("{source}: {e}"))
}
pub fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, b| {
        (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    })
}
#[derive(Deserialize)]
pub struct Bundle<T> {
    pub version: u32,
    pub records: Vec<T>,
}
pub trait Record {
    fn id(&self) -> &str;
    fn validate(&self) -> Result<(), String>;
}
pub fn load<T: Record + DeserializeOwned>(
    source: &str,
    bytes: &[u8],
    version: u32,
) -> Result<Bundle<T>, String> {
    let b: Bundle<T> = decode(source, bytes)?;
    if b.version != version {
        return Err(format!("{source}: version {}", b.version));
    }
    let mut ids = BTreeSet::new();
    for r in &b.records {
        if !ids.insert(r.id()) {
            return Err(format!("{source}: duplicate {}", r.id()));
        }
        r.validate()
            .map_err(|e| format!("{source}: {}: {e}", r.id()))?;
    }
    Ok(b)
}
pub fn finite_range(field: &str, value: f64, min: f64, max: f64) -> Result<(), String> {
    if value.is_finite() && (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(format!("{field}: {value} outside [{min}, {max}]"))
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
