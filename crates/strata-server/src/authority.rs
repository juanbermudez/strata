use std::{collections::BTreeMap, fmt, net::SocketAddr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShardDrainState {
    Ok,
    MaintenanceSoon { drain_seconds_remaining: u32 },
    ReadOnly,
}

impl ShardDrainState {
    pub fn admits_sessions(self) -> bool {
        self == Self::Ok
    }

    pub fn permits_writes(self) -> bool {
        match self {
            Self::Ok => true,
            Self::MaintenanceSoon {
                drain_seconds_remaining,
            } => drain_seconds_remaining > 0,
            Self::ReadOnly => false,
        }
    }

    pub fn advance(self, elapsed_seconds: u32) -> Self {
        if let Self::MaintenanceSoon {
            drain_seconds_remaining,
        } = self
        {
            let remaining = drain_seconds_remaining.saturating_sub(elapsed_seconds);
            if remaining == 0 {
                Self::ReadOnly
            } else {
                Self::MaintenanceSoon {
                    drain_seconds_remaining: remaining,
                }
            }
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ServerConfig {
    pub bind: SocketAddr,
    pub max_clients: u32,
    pub drain: ShardDrainState,
}

pub const RESERVED_PORT: u16 = 8742;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    ReservedPort,
    NoClients,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedPort => write!(f, "reserved port {RESERVED_PORT}"),
            Self::NoClients => f.write_str("max_clients must be positive"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl ServerConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.bind.port() == RESERVED_PORT {
            return Err(ConfigError::ReservedPort);
        }
        if self.max_clients == 0 {
            return Err(ConfigError::NoClients);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InputEnvelope<'a> {
    pub session: u64,
    pub sequence: u64,
    pub tick: u64,
    pub version: u16,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    Drain,
    Capacity,
    UnknownSession,
    DuplicateSession,
    Version,
    Payload,
    Tick,
    Sequence,
}

pub struct InputOrder<const MAX_PAYLOAD: usize> {
    config: ServerConfig,
    version: u16,
    sessions: BTreeMap<u64, (u64, u64)>,
}

impl<const MAX_PAYLOAD: usize> InputOrder<MAX_PAYLOAD> {
    pub fn new(config: ServerConfig, version: u16) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self {
            config,
            version,
            sessions: BTreeMap::new(),
        })
    }

    pub fn set_drain(&mut self, drain: ShardDrainState) {
        self.config.drain = drain;
    }

    pub fn admit(&mut self, session: u64) -> Result<(), InputError> {
        if !self.config.drain.admits_sessions() {
            return Err(InputError::Drain);
        }
        if self.sessions.contains_key(&session) {
            return Err(InputError::DuplicateSession);
        }
        if self.sessions.len() >= self.config.max_clients as usize {
            return Err(InputError::Capacity);
        }
        self.sessions.insert(session, (0, 0));
        Ok(())
    }

    pub fn close(&mut self, session: u64) {
        self.sessions.remove(&session);
    }

    /// Sequence numbers begin at one and must be strictly contiguous.
    /// Rejected input leaves the session cursor unchanged.
    pub fn accept(
        &mut self,
        input: InputEnvelope<'_>,
        ticks: std::ops::RangeInclusive<u64>,
    ) -> Result<(), InputError> {
        if !self.config.drain.permits_writes() {
            return Err(InputError::Drain);
        }
        if input.version != self.version {
            return Err(InputError::Version);
        }
        if input.payload.len() > MAX_PAYLOAD {
            return Err(InputError::Payload);
        }
        let cursor = self
            .sessions
            .get_mut(&input.session)
            .ok_or(InputError::UnknownSession)?;
        if cursor.0.checked_add(1) != Some(input.sequence) {
            return Err(InputError::Sequence);
        }
        if !ticks.contains(&input.tick) || input.tick < cursor.1 {
            return Err(InputError::Tick);
        }
        *cursor = (input.sequence, input.tick);
        Ok(())
    }
}
