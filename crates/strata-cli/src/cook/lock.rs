//! Candidate generation and read-only lock verification.

use super::{
    identity::{check_id, product_id},
    Result,
};
use std::{fs, path::Path};
use strata_asset::{read_str2, ReadProfile};
use strata_spec::assets::{decode_asset_lock_v1, AssetLockV1};

pub const CANDIDATE: &str = "strata.assets.candidate.lock.json";
pub const SHIPPING: &str = "strata.assets.lock.json";
pub const CACHE: &str = ".strata/cache";

fn read_lock(path: &Path) -> Result<AssetLockV1> {
    let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(decode_asset_lock_v1(&path.to_string_lossy(), &bytes)?)
}

pub fn generation(root: &Path) -> Result<u64> {
    for name in [CANDIDATE, SHIPPING] {
        let path = root.join(name);
        if path.try_exists()? {
            return Ok(read_lock(&path)?.generation);
        }
    }
    Ok(0)
}

pub fn check_generation(root: &Path, expected: u64) -> Result<()> {
    let actual = generation(root)?;
    if actual != expected {
        return Err(
            format!("ASSET_LOCK_RACE: expected generation {expected}, found {actual}").into(),
        );
    }
    Ok(())
}

/// Verification never acquires a writer guard or creates a cache directory.
pub fn verify_lock(root: &Path, lock_path: &Path) -> Result<AssetLockV1> {
    let lock = read_lock(&root.join(lock_path))?;
    for entry in &lock.assets {
        check_id(&entry.asset_id)?;
        let path = root.join(CACHE).join(format!("{}.str2", entry.product));
        let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if product_id(&entry.asset_id, &bytes) != entry.product {
            return Err(format!("product digest mismatch: {}", entry.product).into());
        }
        read_str2(&bytes, ReadProfile::Web)?;
    }
    Ok(lock)
}
