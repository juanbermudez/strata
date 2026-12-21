//! Host service ports for native and browser runtimes (`[SPEC-ORG-37]`).

pub mod native;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProductId(pub [u8; 32]);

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
    fn write(&mut self, interleaved_stereo: &[f32]) -> usize;
    fn underruns(&self) -> u64;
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
