use serde::Deserialize;
use strata_spec::{
    decode_diagnostic, digest, finite_range, load_diagnostic, Candidate, ErrorKind, Record,
};

#[derive(Debug, Deserialize)]
struct Item {
    id: String,
    settings: Settings,
}

#[derive(Debug, Deserialize)]
struct Settings {
    weight: f64,
}

impl Record for Item {
    fn id(&self) -> &str {
        &self.id
    }

    fn validate(&self) -> Result<(), String> {
        finite_range("settings.weight", self.settings.weight, 0.0, 1.0)
    }
}

const VALID: &[u8] = br#"{"version":1,"records":[{"id":"one","settings":{"weight":0.5}}]}"#;

#[test]
fn typed_bundle_retains_the_digest_of_the_source_bytes() {
    let candidate = Candidate::<Item>::decode("inventory.json", VALID, 1).unwrap();
    assert_eq!(candidate.bundle().records[0].settings.weight, 0.5);
    assert_eq!(candidate.content_digest(), digest(VALID));
    assert_eq!(digest(b"hello"), 0xa430_d846_80aa_bd0b);
    assert_ne!(digest(VALID), digest(&[VALID, b"\n"].concat()));
}

#[test]
fn json_errors_report_nested_paths_source_and_location() {
    let bad = br#"{
    "version":1,
    "records":[
        {"id":"one","settings":{"weight":0.5}},
        {"id":"two","settings":{"weight":"wrong"}}
    ]}"#;
    let error = load_diagnostic::<Item>("inventory.json", bad, 1).unwrap_err();
    assert_eq!(error.source, "inventory.json");
    assert_eq!(error.path, "$.records[1].settings.weight");
    assert_eq!(error.line, Some(5));
    assert!(error.column.unwrap() > 30);
    assert_eq!(error.kind, ErrorKind::Json);

    let missing = br#"{"version":1,"records":[{"id":"one","settings":{"other":true}}]}"#;
    let error = load_diagnostic::<Item>("inventory.json", missing, 1).unwrap_err();
    assert_eq!(error.path, "$.records[0].settings.weight");

    let bad = br#"{"weight":0.5,"weight":0.8}"#;
    assert!(decode_diagnostic::<Settings>("duplicate.json", bad)
        .unwrap_err()
        .message
        .contains("duplicate field"));
}

#[test]
fn semantic_errors_report_version_duplicate_id_and_finite_range() {
    let cases: &[(&[u8], ErrorKind, &str)] = &[
        (br#"{"version":3,"records":[]}"#, ErrorKind::Version, "$.version"),
        (br#"{"version":1,"records":[{"id":"same","settings":{"weight":0}},{"id":"same","settings":{"weight":1}}]}"#, ErrorKind::DuplicateId, "$.records[1].id"),
        (br#"{"version":1,"records":[{"id":"one","settings":{"weight":2}}]}"#, ErrorKind::InvalidField, "$.records[0].settings.weight"),
    ];
    for (bytes, kind, path) in cases {
        let error = load_diagnostic::<Item>("bundle.json", bytes, 1).unwrap_err();
        assert_eq!((error.kind, error.path.as_str()), (*kind, *path));
    }
    assert!(finite_range("speed", f64::NAN, -1., 1.).is_err());
    assert!(finite_range("speed", f64::INFINITY, 0., f64::INFINITY).is_err());
}

#[cfg(feature = "std")]
#[test]
fn malformed_reload_retains_the_last_good_candidate() {
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };
    use strata_spec::BundleSlot;

    let dir = std::env::temp_dir().join(format!(
        "strata-bundle-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("bundle.json");
    let mut slot = BundleSlot::new(Candidate::<Item>::decode("initial", VALID, 1).unwrap());
    fs::write(&path, b"{").unwrap();
    assert!(slot.try_reload(&path).is_err());
    assert_eq!(slot.current().content_digest(), digest(VALID));
    let next = br#"{"version":1,"records":[{"id":"two","settings":{"weight":0}}]}"#;
    fs::write(&path, next).unwrap();
    let candidate = slot.read_candidate(&path).unwrap();
    assert_eq!(slot.current().bundle().records[0].id, "one");
    slot.swap(candidate).unwrap();
    assert_eq!(slot.current().content_digest(), digest(next));
    assert_eq!(slot.current().bundle().records[0].id, "two");
    fs::remove_dir_all(dir).unwrap();
}
