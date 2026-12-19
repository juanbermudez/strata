pub mod endpoint;
pub mod h3;

use std::fmt;

pub const H3_ALPN: &[u8] = b"h3";
pub const SETTINGS_H3_DATAGRAM: u64 = 0x33;
pub const SETTINGS_ENABLE_WEBTRANSPORT: u64 = 0x2b60_3742;
pub const DEFAULT_MAX_DATAGRAM_LEN: usize = 1200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EdgeQuicError {
    Unimplemented,
    InvalidFrame,
    TicketRejected,
    DatagramTooLarge(usize),
    Io(String),
}

impl fmt::Display for EdgeQuicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unimplemented => write!(f, "unimplemented"),
            Self::InvalidFrame => write!(f, "invalid HTTP/3 or WebTransport frame"),
            Self::TicketRejected => write!(f, "session ticket rejected"),
            Self::DatagramTooLarge(len) => write!(f, "datagram size {len} exceeds maximum"),
            Self::Io(msg) => write!(f, "transport io error: {msg}"),
        }
    }
}

impl std::error::Error for EdgeQuicError {}

pub use endpoint::{
    EdgeQuicClient, EdgeQuicClientConfig, EdgeQuicConfig, EdgeQuicServer, EdgeQuicSession,
    DEFAULT_ADMISSION_TIMEOUT,
};
pub use h3::{
    H3Settings, capsule_to_h3_datagram, decode_h3_datagram, decode_varint, encode_h3_datagram,
    encode_varint, h3_datagram_to_capsule, quarter_stream_id, unwrap_datagram_capsule, varint_len,
    wrap_datagram_capsule,
};
