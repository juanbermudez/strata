pub mod ledger;
pub use ledger::*;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShardDrainState {
    Ok,
    MaintenanceSoon { drain_seconds_remaining: u32 },
    ReadOnly,
}
pub struct ServerConfig {
    pub bind: std::net::SocketAddr,
    pub max_clients: u32,
    pub drain: ShardDrainState,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MigrationSpec {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}
