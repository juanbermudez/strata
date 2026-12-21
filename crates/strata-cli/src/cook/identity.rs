//! Build inputs predict reuse. Only the installed bytes identify a product.

use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub struct BuildInputs {
    pub profile: String,
    pub sources: Vec<(String, [u8; 32])>,
    pub dependencies: Vec<String>,
    pub seed: u64,
    pub cooker_semver: String,
    pub encoder_flags: Vec<String>,
    pub tool_digests: Vec<[u8; 32]>,
    pub target: String,
}

/// Each field has a little-endian u64 byte length. Lists start with a u64
/// item count, so boundaries remain unambiguous even for empty items.
pub fn build_key(inputs: &BuildInputs) -> String {
    fn field(hash: &mut Sha256, bytes: &[u8]) {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    let mut hash = Sha256::new();
    field(&mut hash, b"strata.build_key.v1");
    field(&mut hash, inputs.profile.as_bytes());
    let mut sources: Vec<_> = inputs.sources.iter().collect();
    sources.sort_unstable();
    hash.update((sources.len() as u64).to_le_bytes());
    for (path, digest) in sources {
        field(&mut hash, path.as_bytes());
        field(&mut hash, digest);
    }
    hash.update((inputs.dependencies.len() as u64).to_le_bytes());
    for product in &inputs.dependencies {
        field(&mut hash, product.as_bytes());
    }
    field(&mut hash, &inputs.seed.to_le_bytes());
    field(&mut hash, inputs.cooker_semver.as_bytes());
    hash.update((inputs.encoder_flags.len() as u64).to_le_bytes());
    for flag in &inputs.encoder_flags {
        field(&mut hash, flag.as_bytes());
    }
    hash.update((inputs.tool_digests.len() as u64).to_le_bytes());
    for digest in &inputs.tool_digests {
        field(&mut hash, digest);
    }
    field(&mut hash, inputs.target.as_bytes());
    format!("{:x}", hash.finalize())
}

pub fn product_id(asset_id: &str, bytes: &[u8]) -> String {
    format!("{asset_id}@{:x}", Sha256::digest(bytes))
}

pub fn check_id(id: &str) -> super::Result<()> {
    if id.trim().is_empty() || matches!(id, "." | "..") || id.contains(['/', '\\', ':', '@', '\0'])
    {
        return Err(format!("invalid asset id {id:?}").into());
    }
    Ok(())
}
