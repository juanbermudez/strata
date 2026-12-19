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
