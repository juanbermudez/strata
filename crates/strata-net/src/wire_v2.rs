use alloc::vec::Vec;
use strata_core::Pcg32;

pub const WIRE_V2_VERSION: u8 = 2;
pub const V2_HEADER_LEN: usize = 8;
pub const V2_ENVELOPE_OVERHEAD: usize = 24;
pub const V2_MAX_PLAINTEXT_LEN: usize = 1176;
pub const MAX_HISTORY_TICKS: usize = 128;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum V2PacketKind {
    Input = 1,
    Bundle = 2,
    Ack = 3,
    RepairReq = 4,
    RepairData = 5,
    Keyframe = 6,
    Layer = 7,
    Control = 8,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonceDirection {
    ClientToServer = 0,
    ServerToClient = 1,
    EdgeToHost = 2,
    HostToEdge = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireV2Error {
    Truncated,
    BufferTooSmall,
    BadVersion(u8),
    BadKind(u8),
    ReplayOrStale,
    AuthFailed,
    PayloadTooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct V2Header {
    pub kind: V2PacketKind,
    pub conn_id: u32,
    pub pn: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SessionKeys {
    pub c2s: [u8; 32],
    pub s2c: [u8; 32],
    pub e2h: [u8; 32],
    pub h2e: [u8; 32],
}

impl SessionKeys {
    pub fn from_psk(psk: &[u8; 32], _salt: &[u8; 16], _conn_id: u32) -> Self {
        Self {
            c2s: *psk,
            s2c: *psk,
            e2h: *psk,
            h2e: *psk,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PacketNumberWindow {
    pub highest: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownlinkRepairHeader {
    pub ack_tick: u32,
    pub ack_mask: u32,
    pub parts_mask: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepairOutcome {
    Parts(Vec<Vec<u8>>),
    ExpiredNeedsKeyframe { oldest_retained: u32 },
}

#[derive(Clone, Debug, Default)]
pub struct PublicationHistory128 {
    pub oldest_tick: u32,
}

impl PublicationHistory128 {
    pub fn request(&self, _tick: u32, _parts_mask: u64) -> RepairOutcome {
        RepairOutcome::ExpiredNeedsKeyframe {
            oldest_retained: self.oldest_tick,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TapCounters32(pub u32);

#[derive(Clone, Debug)]
pub struct GilbertElliottChannel {
    pub p: f32,
    pub r: f32,
    pub h: f32,
    pub k: f32,
    pub in_bad: bool,
    pub rng: Pcg32,
}

pub fn seal_v2_datagram(
    _kind: V2PacketKind,
    _conn_id: u32,
    _pn: u64,
    _dir: NonceDirection,
    _key: &[u8; 32],
    _plaintext: &[u8],
    _out: &mut Vec<u8>,
) -> Result<(), WireV2Error> {
    Err(WireV2Error::PayloadTooLarge)
}

pub fn open_v2_datagram(
    _datagram: &[u8],
    _dir: NonceDirection,
    _key: &[u8; 32],
    _window: &mut PacketNumberWindow,
    _plaintext_out: &mut Vec<u8>,
) -> Result<V2Header, WireV2Error> {
    Err(WireV2Error::AuthFailed)
}
