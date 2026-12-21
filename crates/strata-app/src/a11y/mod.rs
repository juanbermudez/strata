//! Native desktop accessibility adapter (`[SPEC-ORG-44]`).

/// Placeholder error returned until `WP-O4.5` wires native accessibility.
pub fn status() -> Result<(), String> {
    #[cfg(feature = "a11y-native")]
    {
        Err("UNIMPLEMENTED: strata-app a11y-native".into())
    }
    #[cfg(not(feature = "a11y-native"))]
    {
        Err("UNIMPLEMENTED: strata-app a11y-native disabled".into())
    }
}
