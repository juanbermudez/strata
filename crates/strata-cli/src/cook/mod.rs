//! Deterministic offline asset cooker (`WP-O5.2`–`WP-O5.3`, `[SPEC-ORG-45]`).

pub mod bake_surface;
pub mod bc5;
pub mod budget;
pub mod coverage;
pub mod emit;
pub mod identity;
pub mod ktx2;
pub mod license;
pub mod lock;
pub mod pose_suite;
pub mod textures;

/// CLI entry point for `strata cook`.
pub fn run(_args: &[&str]) -> Result<(), String> {
    Err("UNIMPLEMENTED: strata cook".into())
}
