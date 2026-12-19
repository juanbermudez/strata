use strata_net::CompactInput8B;
use strata_server::edge::SealedInputBatch;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthorityMode {
    Rollback,
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportMode {
    Direct,
    Edge,
}

#[derive(Clone, Debug)]
pub struct ShellConfig {
    pub authority: AuthorityMode,
    pub transport: TransportMode,
    pub bind_addr: String,
    pub edge_addr: Option<String>,
    pub max_seats: usize,
    pub sim_hz: u32,
    pub net_hz: u32,
    pub keyframe_interval_ticks: u32,
    pub issuer_secret: [u8; 32],
    pub mutator_fuel_per_tick: u64,
}

impl Default for ShellConfig {
    fn default() -> Self {
        Self {
            authority: AuthorityMode::Server,
            transport: TransportMode::Direct,
            bind_addr: String::from("127.0.0.1:0"),
            edge_addr: None,
            max_seats: 128,
            sim_hz: 60,
            net_hz: 30,
            keyframe_interval_ticks: 600,
            issuer_secret: [0u8; 32],
            mutator_fuel_per_tick: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedTapeKeyframe {
    pub tick: u32,
    pub state_hash: u64,
    pub snapshot_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailoverReport {
    pub keyframe_tick: u32,
    pub target_tick: u32,
    pub replayed_ticks: u32,
    pub elapsed_us: u64,
    pub final_hash: u64,
}

pub trait MatchAdapter: Send {
    fn tick(&self) -> u32;
    fn state_hash(&self) -> u64;
    fn apply_seat_inputs(&mut self, tick: u32, inputs: &[(u16, CompactInput8B)]);
    fn step_tick(&mut self);
    fn capture_keyframe(&self) -> Vec<u8>;
    fn restore_keyframe(&mut self, tick: u32, bytes: &[u8]) -> Result<(), String>;
    fn build_seat_datagram(&mut self, seat_id: u16, out: &mut Vec<u8>) -> Result<usize, String>;
}

#[derive(Clone, Debug, Default)]
pub struct DefaultWorldAdapter {
    tick: u32,
}

impl MatchAdapter for DefaultWorldAdapter {
    fn tick(&self) -> u32 {
        self.tick
    }

    fn state_hash(&self) -> u64 {
        u64::from(self.tick)
    }

    fn apply_seat_inputs(&mut self, _tick: u32, _inputs: &[(u16, CompactInput8B)]) {}

    fn step_tick(&mut self) {
        self.tick = self.tick.saturating_add(1);
    }

    fn capture_keyframe(&self) -> Vec<u8> {
        self.tick.to_le_bytes().to_vec()
    }

    fn restore_keyframe(&mut self, tick: u32, _bytes: &[u8]) -> Result<(), String> {
        self.tick = tick;
        Ok(())
    }

    fn build_seat_datagram(&mut self, _seat_id: u16, out: &mut Vec<u8>) -> Result<usize, String> {
        out.clear();
        Ok(0)
    }
}

pub struct ServerShell<A: MatchAdapter> {
    pub config: ShellConfig,
    pub adapter: A,
}

impl<A: MatchAdapter> ServerShell<A> {
    pub fn new(config: ShellConfig, adapter: A) -> Self {
        Self { config, adapter }
    }

    pub fn failover_recover(
        &mut self,
        _keyframe: &SealedTapeKeyframe,
        _tail_batches: &[SealedInputBatch],
        _edge_key: &[u8; 32],
    ) -> Result<FailoverReport, String> {
        Err(String::from("unimplemented"))
    }
}
