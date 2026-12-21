use std::hash::{Hash, Hasher};

use strata_observe::{
    codes::{all_codes, DiagCode, Family, Severity},
    explain_code,
};

#[test]
fn legacy_catalog_is_the_unchanged_prefix() {
    struct Fnv1a(u64);

    impl Hasher for Fnv1a {
        fn finish(&self) -> u64 {
            self.0
        }

        fn write(&mut self, bytes: &[u8]) {
            for byte in bytes {
                self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
            }
        }

        fn write_u16(&mut self, value: u16) {
            self.write(&value.to_le_bytes());
        }
    }

    let legacy = &all_codes()[..47];
    let mut digest = Fnv1a(0xcbf29ce484222325);
    for doc in legacy {
        assert_ne!(doc.code.family(), Family::Asset);
        assert_eq!(doc.code.id(), doc.id);
        doc.code.hash(&mut digest);
        digest.write_u8(doc.severity as u8);
        for field in [doc.id, doc.name, doc.summary, doc.cause, doc.fix] {
            digest.write(field.as_bytes());
            digest.write_u8(0);
        }
    }
    assert_eq!(digest.finish(), 0xc37b6d3840925103);
}

#[test]
fn every_asset_symbol_and_id_resolves_with_its_spec_severity() {
    macro_rules! catalog_entries {
        ($($name:ident => $severity:ident),+ $(,)?) => {
            [$( (DiagCode::$name, stringify!($name), Severity::$severity) ),+]
        };
    }

    let expected = catalog_entries![
        ASSET_MAGIC => Error,
        ASSET_VERSION => Error,
        ASSET_FILE_LEN => Error,
        ASSET_DIR_BOUNDS => Error,
        ASSET_ALIGN => Error,
        ASSET_OVERLAP => Error,
        ASSET_SEMANTIC => Error,
        ASSET_STRIDE_COUNT => Error,
        ASSET_CODEC => Error,
        ASSET_DECODE_CAP => Error,
        ASSET_SECTION_SET => Error,
        ASSET_CSR => Error,
        ASSET_FLAGS => Error,
        ASSET_SPARSE_ORDER => Error,
        ASSET_GLTF_BOUNDS => Error,
        ASSET_EXT_REQUIRED => Error,
        ASSET_DIGEST => Error,
        ASSET_LOCK_RACE => Error,
        ASSET_LICENSE_CLASS => Error,
        ASSET_BC5_CHANNEL => Error,
        ASSET_COLD_BUDGET => Error,
        RIG_JOINT_LIMIT => Error,
        RIG_WEIGHT_SUM => Error,
        RIG_WEIGHT_ORDER => Error,
        RIG_CONTRACT_MISMATCH => Error,
        RIG_DQS_RESERVED => Error,
        RIG_TWIST_AXIS => Error,
        RIG_SINGULAR_BLEND => Warn,
        RIG_REST_FALLBACK => Error,
        UI_TEXT_METRICS_MISMATCH => Warn,
        UI_TEXT_FEATURE_NOT_WHITELISTED => Warn,
        UI_TEXT_GLYPH_BUDGET => Warn,
        DCC_NOT_ALLOWED => Error,
        DCC_SANDBOX_UNAVAILABLE => Error,
        DCC_DIGEST_MISMATCH => Error,
        ASSET_BLOCK_WRAP_PAD => Error,
    ];
    assert_eq!(Family::Asset as u8, 3);
    assert_eq!(Family::Asset.prefix(), "ASSET");
    let asset_docs = &all_codes()[47..];
    assert_eq!(asset_docs.len(), 36);
    assert_eq!(asset_docs.len(), expected.len());
    for (index, (doc, (code, symbol, severity))) in asset_docs.iter().zip(expected).enumerate() {
        let id = format!("ASSET_{:04}", index + 1);
        assert_eq!(doc.id, id);
        assert_eq!(code.id(), id);
        assert_eq!(doc.code, code);
        assert_eq!(doc.name, symbol.to_ascii_lowercase());
        assert_eq!(doc.code.family(), Family::Asset);
        assert_eq!(doc.code.severity(), severity);

        let explanation = explain_code(&id).unwrap();
        for query in [id.to_ascii_lowercase(), symbol.into(), doc.name.into()] {
            assert_eq!(explain_code(&query).unwrap(), explanation);
        }
        assert_eq!(explanation.severity, Some(severity));
        assert_eq!(explanation.summary, doc.summary);
        assert_eq!(explanation.fix_hint, format!("{} {}", doc.cause, doc.fix));
        for text in [doc.summary, doc.cause, doc.fix] {
            assert!(!text.trim().is_empty(), "{id}");
        }
    }
    assert!(explain_code("RIG_REST_FALLBACK")
        .unwrap()
        .summary
        .contains("hold"));
    assert!(explain_code("RIG_SINGULAR_BLEND")
        .unwrap()
        .summary
        .contains("vertices"));
}
