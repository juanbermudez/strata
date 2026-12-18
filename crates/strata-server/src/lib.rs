mod authority;
pub use authority::*;

pub mod edge;
pub mod encoder_pool;
pub mod gateway;
pub use gateway::*;

pub mod ledger;
pub use ledger::*;

pub mod relay;
pub use relay::*;
pub mod udp_v2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MigrationSpec {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MigrationError<E> {
    InvalidCatalog(u32),
    UnknownVersion(u32),
    Apply { version: u32, error: E },
}

/// Validates the entire catalog before applying unapplied migrations in order.
/// The backend callback applies each script and records its version atomically.
pub fn apply_migrations<E>(
    catalog: &[MigrationSpec],
    current_version: u32,
    mut apply: impl FnMut(&MigrationSpec) -> Result<(), E>,
) -> Result<u32, MigrationError<E>> {
    let mut previous = 0;
    let mut names = std::collections::BTreeSet::new();
    for migration in catalog {
        if migration.version <= previous
            || migration.name.trim().is_empty()
            || migration.sql.trim().is_empty()
            || !names.insert(migration.name)
        {
            return Err(MigrationError::InvalidCatalog(migration.version));
        }
        previous = migration.version;
    }
    if current_version != 0 && !catalog.iter().any(|m| m.version == current_version) {
        return Err(MigrationError::UnknownVersion(current_version));
    }
    for migration in catalog.iter().filter(|m| m.version > current_version) {
        apply(migration).map_err(|error| MigrationError::Apply {
            version: migration.version,
            error,
        })?;
    }
    Ok(previous)
}

/// Compatible with journals whose 64-bit draws consume the high word first.
#[derive(Clone, Debug)]
pub struct ServerPcg32(strata_core::Pcg32);

impl ServerPcg32 {
    pub fn seed_from_u64(seed: u64, stream: u64) -> Self {
        Self(strata_core::Pcg32::new(seed, stream))
    }

    pub fn next_u32(&mut self) -> u32 {
        self.0.next_u32()
    }

    pub fn next_u64(&mut self) -> u64 {
        let high = u64::from(self.next_u32());
        (high << 32) | u64::from(self.next_u32())
    }
}
