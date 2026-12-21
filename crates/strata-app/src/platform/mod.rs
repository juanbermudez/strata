//! Host service ports for native and browser runtimes (`[SPEC-ORG-37]`).

use sha2::{Digest, Sha256};

#[cfg(feature = "native")]
pub mod native;
#[cfg(feature = "web")]
pub mod web;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProductId(pub [u8; 32]);

pub fn sha256_product_id(bytes: &[u8]) -> ProductId {
    ProductId(Sha256::digest(bytes).into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TicketId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Unavailable(String),
    Io(String),
    DigestMismatch,
    QuotaExceeded,
    Unimplemented(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostInputEvent {
    PointerMove {
        x: f32,
        y: f32,
    },
    PointerButton {
        button: u8,
        pressed: bool,
        x: f32,
        y: f32,
    },
    Wheel {
        dx: f32,
        dy: f32,
    },
    Key {
        code: u32,
        pressed: bool,
        repeat: bool,
    },
    Text {
        text: String,
    },
    Resize {
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    VisibilityChanged {
        visible: bool,
    },
    FocusChanged {
        focused: bool,
    },
}

pub trait FrameClock {
    fn now_us(&self) -> u64;
    fn visible(&self) -> bool;
}

pub trait InputSource {
    fn drain(&mut self, out: &mut Vec<HostInputEvent>);
}

pub trait AudioOutput {
    fn sample_rate(&self) -> u32;
    /// Returns the number of complete stereo frames accepted.
    fn write(&mut self, interleaved_stereo: &[f32]) -> usize;
    fn underruns(&self) -> u64;
}

/// Discards mixed frames when running offline or without an audio device.
pub struct NullAudioOutput {
    sample_rate: u32,
}

impl NullAudioOutput {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
        }
    }
}

impl Default for NullAudioOutput {
    fn default() -> Self {
        Self::new(crate::MIX_SAMPLE_RATE)
    }
}

impl AudioOutput for NullAudioOutput {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn write(&mut self, interleaved_stereo: &[f32]) -> usize {
        interleaved_stereo.len() / 2
    }

    fn underruns(&self) -> u64 {
        0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetTicket {
    Pending,
    Ready(Vec<u8>),
    Failed(PlatformError),
}

pub trait AssetStore {
    fn request(&mut self, id: &ProductId) -> TicketId;
    fn poll(&mut self, ticket: TicketId) -> AssetTicket;
}

pub trait SaveStore {
    fn commit(&mut self, key: &str, bytes: &[u8]) -> TicketId;
    fn load(&mut self, key: &str) -> TicketId;
}

pub trait SessionTransport {
    fn send(&mut self, epoch: u32, bytes: &[u8]);
    fn poll(&mut self, out: &mut Vec<(u32, Vec<u8>)>);
}
