use std::io;
use std::net::{SocketAddr, UdpSocket};
use strata_net::wire_v2::PublicationHistory128;

#[derive(Clone, Debug)]
pub struct UdpV2Config {
    pub bind: SocketAddr,
    pub recv_budget: usize,
    pub so_rcvbuf: usize,
    pub so_sndbuf: usize,
}

impl Default for UdpV2Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            recv_budget: 4096,
            so_rcvbuf: 4 * 1024 * 1024,
            so_sndbuf: 4 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SocketBufferReadback {
    pub requested_rcvbuf: usize,
    pub actual_rcvbuf: usize,
    pub requested_sndbuf: usize,
    pub actual_sndbuf: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndpointSendOutcome {
    pub conn_id: u32,
    pub bytes_sent: usize,
    pub err: Option<io::ErrorKind>,
}

pub struct UdpV2Transport {
    pub socket: UdpSocket,
    pub history: PublicationHistory128,
}
