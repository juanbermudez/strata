//! Browser edge gateway: RFC 6455 WebSocket and RFC 9297 capsule framing in
//! front of [`InputRelay`].
//!
//! Browsers cannot open raw UDP sockets, so the gateway carries the exact
//! `strata-net` wire v1 datagrams ([`RedundantInputDatagram`],
//! [`RoomBundlePacket`], [`TickDigestVote`], [`CheckpointChunk`]) inside
//! either one binary WebSocket message or one HTTP `DATAGRAM` capsule each.
//! The payload bytes are identical on UDP, WebSocket and WebTransport.
//!
//! Every connection owns a preallocated, bounded outbound ring. When a
//! consumer stalls and its ring would overflow, the gateway evicts that
//! connection and releases its seat instead of buffering or blocking, so one
//! stalled socket never delays a room (`[OSS-NET-03]`). The client resyncs by
//! reconnecting with a fresh ticket.
//!
//! Zero third-party dependencies: SHA-1, Base64, the frame codec and QUIC
//! variable-length integers are implemented here.
//!
//! [`RedundantInputDatagram`]: strata_net::RedundantInputDatagram
//! [`RoomBundlePacket`]: strata_net::RoomBundlePacket
//! [`TickDigestVote`]: strata_net::TickDigestVote
//! [`CheckpointChunk`]: strata_net::CheckpointChunk

use crate::{InputRelay, RelayError, RelayLimits, ServerConfig};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
};
use strata_net::{peek_header, split_datagrams, RoomId, SeatId, Tick, MAX_DATAGRAM_LEN};

// ---------------------------------------------------------------------------
// SHA-1 and Base64
// ---------------------------------------------------------------------------

/// FIPS 180-4 SHA-1. Used only for the RFC 6455 accept key.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut tail = [0u8; 128];
    let rem = data.len() % 64;
    let full = data.len() - rem;
    tail[..rem].copy_from_slice(&data[full..]);
    tail[rem] = 0x80;
    let tail_len = if rem < 56 { 64 } else { 128 };
    tail[tail_len - 8..tail_len].copy_from_slice(&bit_len.to_be_bytes());
    for block in data[..full]
        .chunks_exact(64)
        .chain(tail[..tail_len].chunks_exact(64))
    {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (s, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, v) in out.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&v.to_be_bytes());
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// RFC 4648 standard Base64 with padding.
pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether `key` is Base64 of exactly 16 bytes, as RFC 6455 requires.
fn is_valid_client_key(key: &str) -> bool {
    let b = key.as_bytes();
    b.len() == 24
        && b[22..] == *b"=="
        && b[..22].iter().all(|c| B64.contains(c))
        // The last data character carries only 2 significant bits.
        && B64.iter().position(|c| *c == b[21]).is_some_and(|v| v & 0x0F == 0)
}

/// RFC 6455 GUID appended to the client key.
pub const WEBSOCKET_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// `Sec-WebSocket-Accept` for a `Sec-WebSocket-Key`.
pub fn compute_websocket_accept_key(sec_websocket_key: &str) -> String {
    let mut input = String::with_capacity(sec_websocket_key.len() + WEBSOCKET_GUID.len());
    input.push_str(sec_websocket_key.trim());
    input.push_str(WEBSOCKET_GUID);
    base64_encode(&sha1(input.as_bytes()))
}

// ---------------------------------------------------------------------------
// HTTP upgrade
// ---------------------------------------------------------------------------

/// Subprotocol advertised for wire v1 payloads.
pub const WEBSOCKET_SUBPROTOCOL: &str = "strata.wire.v1";
/// Subprotocol advertised for wire v2 payloads.
pub const WEBSOCKET_SUBPROTOCOL_V2: &str = "strata.wire.v2";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandshakeError {
    /// The header block exceeded the configured limit.
    TooLarge,
    /// Not UTF-8, or not an HTTP/1.1 request line.
    Malformed,
    /// Only `GET` may upgrade.
    Method,
    /// `Upgrade: websocket` and `Connection: Upgrade` are both required.
    NotUpgrade,
    /// `Sec-WebSocket-Version` is not 13.
    Version,
    /// `Sec-WebSocket-Key` is missing or not Base64 of 16 bytes.
    Key,
    /// The ticket is missing or unknown.
    Unauthorized,
    /// The shard is draining and admits no sessions.
    Draining,
    /// The seat could not be admitted.
    Admission(RelayError),
}

impl HandshakeError {
    fn status(self) -> &'static str {
        match self {
            Self::TooLarge => "431 Request Header Fields Too Large",
            Self::Method => "405 Method Not Allowed",
            Self::Version => "426 Upgrade Required",
            Self::Unauthorized => "401 Unauthorized",
            Self::Draining | Self::Admission(RelayError::Drain) => "503 Service Unavailable",
            Self::Admission(_) => "409 Conflict",
            Self::Malformed | Self::NotUpgrade | Self::Key => "400 Bad Request",
        }
    }
}

/// A parsed WebSocket upgrade request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpgradeRequest {
    pub path: String,
    pub key: String,
    /// The ticket from the `ticket` query parameter.
    pub ticket: Option<String>,
    /// The client offered a supported STRATA wire subprotocol (`v1` or `v2`).
    pub wants_subprotocol: bool,
    /// Negotiated wire subprotocol (`strata.wire.v2` preferred over `strata.wire.v1`).
    pub negotiated_subprotocol: Option<&'static str>,
}

fn header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn has_token(value: &str, token: &str) -> bool {
    value
        .split(',')
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

/// Parses an upgrade request from the start of `buf`. Returns `Ok(None)`
/// while the header block is incomplete, otherwise the request and the
/// bytes it used.
pub fn parse_upgrade_request(
    buf: &[u8],
    max_bytes: usize,
) -> Result<Option<(UpgradeRequest, usize)>, HandshakeError> {
    let Some(end) = header_end(&buf[..buf.len().min(max_bytes)]) else {
        return if buf.len() >= max_bytes {
            Err(HandshakeError::TooLarge)
        } else {
            Ok(None)
        };
    };
    let text = std::str::from_utf8(&buf[..end]).map_err(|_| HandshakeError::Malformed)?;
    let mut lines = text.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split(' ');
    let (method, path, http) = (
        request_line.next().unwrap_or(""),
        request_line.next().unwrap_or(""),
        request_line.next().unwrap_or(""),
    );
    if http != "HTTP/1.1" || !path.starts_with('/') || request_line.next().is_some() {
        return Err(HandshakeError::Malformed);
    }
    if method != "GET" {
        return Err(HandshakeError::Method);
    }
    let (mut upgrade, mut connection, mut version, mut key, mut offers_v1, mut offers_v2) =
        (false, false, None, None, false, false);
    for line in lines.filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').ok_or(HandshakeError::Malformed)?;
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "upgrade" => upgrade = has_token(value, "websocket"),
            "connection" => connection = has_token(value, "upgrade"),
            "sec-websocket-version" => version = Some(value),
            "sec-websocket-key" => key = Some(value),
            "sec-websocket-protocol" => {
                offers_v1 |= has_token(value, WEBSOCKET_SUBPROTOCOL);
                offers_v2 |= has_token(value, WEBSOCKET_SUBPROTOCOL_V2);
            }
            _ => {}
        }
    }
    if !upgrade || !connection {
        return Err(HandshakeError::NotUpgrade);
    }
    if version != Some("13") {
        return Err(HandshakeError::Version);
    }
    let key = key
        .filter(|k| is_valid_client_key(k))
        .ok_or(HandshakeError::Key)?;
    let ticket = path.split_once('?').and_then(|(_, query)| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix("ticket="))
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    });
    let negotiated_subprotocol = if offers_v2 {
        Some(WEBSOCKET_SUBPROTOCOL_V2)
    } else if offers_v1 {
        Some(WEBSOCKET_SUBPROTOCOL)
    } else {
        None
    };
    Ok(Some((
        UpgradeRequest {
            path: path.to_owned(),
            key: key.to_owned(),
            ticket,
            wants_subprotocol: negotiated_subprotocol.is_some(),
            negotiated_subprotocol,
        },
        end,
    )))
}

/// The `101 Switching Protocols` response.
pub fn upgrade_response(request: &UpgradeRequest) -> String {
    let mut out = String::from(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n",
    );
    out.push_str("Sec-WebSocket-Accept: ");
    out.push_str(&compute_websocket_accept_key(&request.key));
    out.push_str("\r\n");
    let subprotocol = request
        .negotiated_subprotocol
        .or_else(|| request.wants_subprotocol.then_some(WEBSOCKET_SUBPROTOCOL));
    if let Some(proto) = subprotocol {
        out.push_str("Sec-WebSocket-Protocol: ");
        out.push_str(proto);
        out.push_str("\r\n");
    }
    out.push_str("\r\n");
    out
}

/// A plain HTTP rejection that closes the connection.
pub fn rejection_response(error: HandshakeError) -> String {
    format!(
        "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        error.status()
    )
}

// ---------------------------------------------------------------------------
// RFC 6455 frames
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Opcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl Opcode {
    fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0x0 => Self::Continuation,
            0x1 => Self::Text,
            0x2 => Self::Binary,
            0x8 => Self::Close,
            0x9 => Self::Ping,
            0xA => Self::Pong,
            _ => return None,
        })
    }

    pub fn is_control(self) -> bool {
        (self as u8) & 0x8 != 0
    }
}

/// Which side decodes: servers require masked frames, clients unmasked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameRole {
    Server,
    Client,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    ReservedBits,
    UnknownOpcode(u8),
    /// A client frame arrived unmasked.
    Unmasked,
    /// A server frame arrived masked.
    Masked,
    /// Payload exceeds `max_frame_bytes`.
    TooLarge {
        len: u64,
        max: usize,
    },
    /// Control payload above 125 bytes or fragmented control frame.
    BadControl,
    /// Fragmented data messages are not used by the wire protocol.
    Fragmented,
}

impl FrameError {
    /// Close status code for this violation.
    pub fn close_code(self) -> u16 {
        match self {
            Self::TooLarge { .. } => 1009,
            _ => 1002,
        }
    }
}

/// A decoded frame whose payload is `buf[payload]` (already unmasked).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub fin: bool,
    pub opcode: Opcode,
    pub payload: std::ops::Range<usize>,
    /// Bytes of `buf` the frame occupied.
    pub consumed: usize,
}

/// Largest frame header: 2 + 8 (length) + 4 (mask).
pub const MAX_FRAME_HEADER: usize = 14;

/// Decodes one frame from the start of `buf`, unmasking in place. Returns
/// `Ok(None)` while incomplete. The length guard runs on the header alone,
/// so an oversized frame is rejected before its payload is buffered.
pub fn decode_frame(
    buf: &mut [u8],
    max_frame_bytes: usize,
    role: FrameRole,
) -> Result<Option<Frame>, FrameError> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let (b0, b1) = (buf[0], buf[1]);
    if b0 & 0x70 != 0 {
        return Err(FrameError::ReservedBits);
    }
    let opcode = Opcode::from_u8(b0 & 0x0F).ok_or(FrameError::UnknownOpcode(b0 & 0x0F))?;
    let fin = b0 & 0x80 != 0;
    let masked = b1 & 0x80 != 0;
    match (role, masked) {
        (FrameRole::Server, false) => return Err(FrameError::Unmasked),
        (FrameRole::Client, true) => return Err(FrameError::Masked),
        _ => {}
    }
    let (len, mut at) = match b1 & 0x7F {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (u64::from(u16::from_be_bytes([buf[2], buf[3]])), 4)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[2..10]);
            (u64::from_be_bytes(b), 10)
        }
        n => (u64::from(n), 2),
    };
    if opcode.is_control() && (len > 125 || !fin) {
        return Err(FrameError::BadControl);
    }
    if !opcode.is_control() && (!fin || opcode == Opcode::Continuation) {
        return Err(FrameError::Fragmented);
    }
    if len > max_frame_bytes as u64 {
        return Err(FrameError::TooLarge {
            len,
            max: max_frame_bytes,
        });
    }
    let len = len as usize;
    let mask = if masked {
        if buf.len() < at + 4 {
            return Ok(None);
        }
        let m = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
        at += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < at + len {
        return Ok(None);
    }
    if let Some(mask) = mask {
        for (i, b) in buf[at..at + len].iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
    }
    Ok(Some(Frame {
        fin,
        opcode,
        payload: at..at + len,
        consumed: at + len,
    }))
}

/// Writes a frame header into `out` and returns its length. With `mask`
/// the caller must XOR the payload (see [`apply_mask`]).
pub fn encode_frame_header(
    out: &mut [u8; MAX_FRAME_HEADER],
    opcode: Opcode,
    payload_len: usize,
    mask: Option<[u8; 4]>,
) -> usize {
    out[0] = 0x80 | opcode as u8;
    let mask_bit = if mask.is_some() { 0x80 } else { 0 };
    let mut n = if payload_len < 126 {
        out[1] = mask_bit | payload_len as u8;
        2
    } else if payload_len <= usize::from(u16::MAX) {
        out[1] = mask_bit | 126;
        out[2..4].copy_from_slice(&(payload_len as u16).to_be_bytes());
        4
    } else {
        out[1] = mask_bit | 127;
        out[2..10].copy_from_slice(&(payload_len as u64).to_be_bytes());
        10
    };
    if let Some(mask) = mask {
        out[n..n + 4].copy_from_slice(&mask);
        n += 4;
    }
    n
}

pub fn apply_mask(payload: &mut [u8], mask: [u8; 4]) {
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i & 3];
    }
}

/// Appends one complete frame (server frames pass `mask: None`).
pub fn encode_frame(out: &mut Vec<u8>, opcode: Opcode, payload: &[u8], mask: Option<[u8; 4]>) {
    let mut header = [0u8; MAX_FRAME_HEADER];
    let n = encode_frame_header(&mut header, opcode, payload.len(), mask);
    out.extend_from_slice(&header[..n]);
    let start = out.len();
    out.extend_from_slice(payload);
    if let Some(mask) = mask {
        apply_mask(&mut out[start..], mask);
    }
}

// ---------------------------------------------------------------------------
// RFC 9297 capsules (WebTransport / HTTP Datagrams)
// ---------------------------------------------------------------------------

/// RFC 9297 `DATAGRAM` capsule type.
pub const CAPSULE_DATAGRAM: u64 = 0x00;
/// Largest QUIC variable-length integer.
pub const MAX_VARINT: u64 = (1 << 62) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapsuleError {
    VarintRange,
    TooLarge { len: u64, max: usize },
}

/// Writes an RFC 9000 variable-length integer; returns its length.
pub fn encode_varint(value: u64, out: &mut [u8; 8]) -> Result<usize, CapsuleError> {
    let (n, tag) = match value {
        0..=63 => (1, 0x00),
        64..=16_383 => (2, 0x40),
        16_384..=1_073_741_823 => (4, 0x80),
        1_073_741_824..=MAX_VARINT => (8, 0xC0),
        _ => return Err(CapsuleError::VarintRange),
    };
    out[..n].copy_from_slice(&value.to_be_bytes()[8 - n..]);
    out[0] |= tag;
    Ok(n)
}

/// Reads a variable-length integer; `None` while incomplete.
pub fn decode_varint(buf: &[u8]) -> Option<(u64, usize)> {
    let first = *buf.first()?;
    let n = 1usize << (first >> 6);
    let bytes = buf.get(..n)?;
    let mut v = u64::from(first & 0x3F);
    for b in &bytes[1..] {
        v = (v << 8) | u64::from(*b);
    }
    Some((v, n))
}

/// One capsule. A `DATAGRAM` capsule carries exactly one wire datagram.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WebTransportCapsule<'a> {
    Datagram(&'a [u8]),
    /// Unknown types are skipped by receivers (RFC 9297 section 3.2).
    Unknown {
        capsule_type: u64,
        value: &'a [u8],
    },
}

impl<'a> WebTransportCapsule<'a> {
    fn parts(&self) -> (u64, &'a [u8]) {
        match *self {
            Self::Datagram(v) => (CAPSULE_DATAGRAM, v),
            Self::Unknown {
                capsule_type,
                value,
            } => (capsule_type, value),
        }
    }

    /// Writes type and length varints; returns the header length.
    pub fn encode_header(&self, out: &mut [u8; 16]) -> Result<usize, CapsuleError> {
        let (ty, value) = self.parts();
        let mut v = [0u8; 8];
        let a = encode_varint(ty, &mut v)?;
        out[..a].copy_from_slice(&v[..a]);
        let b = encode_varint(value.len() as u64, &mut v)?;
        out[a..a + b].copy_from_slice(&v[..b]);
        Ok(a + b)
    }

    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), CapsuleError> {
        let mut header = [0u8; 16];
        let n = self.encode_header(&mut header)?;
        out.extend_from_slice(&header[..n]);
        out.extend_from_slice(self.parts().1);
        Ok(())
    }

    /// Decodes one capsule from the start of `buf`; `Ok(None)` while
    /// incomplete. Returns the capsule and the bytes it used.
    pub fn decode(buf: &'a [u8], max_value: usize) -> Result<Option<(Self, usize)>, CapsuleError> {
        let Some((ty, a)) = decode_varint(buf) else {
            return Ok(None);
        };
        let Some((len, b)) = decode_varint(&buf[a..]) else {
            return Ok(None);
        };
        if len > max_value as u64 {
            return Err(CapsuleError::TooLarge {
                len,
                max: max_value,
            });
        }
        let start = a + b;
        let Some(value) = buf.get(start..start + len as usize) else {
            return Ok(None);
        };
        let capsule = if ty == CAPSULE_DATAGRAM {
            Self::Datagram(value)
        } else {
            Self::Unknown {
                capsule_type: ty,
                value,
            }
        };
        Ok(Some((capsule, start + len as usize)))
    }
}

// ---------------------------------------------------------------------------
// Bounded outbound ring
// ---------------------------------------------------------------------------

/// Fixed-capacity byte ring with a frame-count bound. Never reallocates.
#[derive(Debug)]
pub struct OutboundRing {
    buf: Vec<u8>,
    head: usize,
    len: usize,
    /// Remaining bytes of each queued frame, ring-indexed.
    frames: Vec<u32>,
    frame_head: usize,
    frame_len: usize,
}

impl OutboundRing {
    pub fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            buf: vec![0; max_bytes],
            head: 0,
            len: 0,
            frames: vec![0; max_frames],
            frame_head: 0,
            frame_len: 0,
        }
    }

    pub fn pending_bytes(&self) -> usize {
        self.len
    }

    pub fn pending_frames(&self) -> usize {
        self.frame_len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.frame_head = 0;
        self.frame_len = 0;
    }

    /// Queues the concatenation of `parts` as one frame. Fails without
    /// side effects when either bound would be exceeded.
    pub fn push(&mut self, parts: &[&[u8]]) -> bool {
        let total: usize = parts.iter().map(|p| p.len()).sum();
        if total == 0
            || self.frame_len == self.frames.len()
            || self.len + total > self.buf.len()
            || total > u32::MAX as usize
        {
            return false;
        }
        let cap = self.buf.len();
        let mut tail = (self.head + self.len) % cap;
        for part in parts {
            let first = part.len().min(cap - tail);
            self.buf[tail..tail + first].copy_from_slice(&part[..first]);
            self.buf[..part.len() - first].copy_from_slice(&part[first..]);
            tail = (tail + part.len()) % cap;
        }
        self.len += total;
        let slot = (self.frame_head + self.frame_len) % self.frames.len();
        self.frames[slot] = total as u32;
        self.frame_len += 1;
        true
    }

    /// Queued bytes as up to two contiguous slices.
    pub fn as_slices(&self) -> (&[u8], &[u8]) {
        let cap = self.buf.len();
        let first = self.len.min(cap - self.head);
        (
            &self.buf[self.head..self.head + first],
            &self.buf[..self.len - first],
        )
    }

    /// Drops `n` sent bytes from the front.
    pub fn consume(&mut self, mut n: usize) {
        n = n.min(self.len);
        self.len -= n;
        self.head = if self.len == 0 {
            0
        } else {
            (self.head + n) % self.buf.len()
        };
        while n > 0 && self.frame_len > 0 {
            let front = &mut self.frames[self.frame_head];
            let take = (*front as usize).min(n);
            *front -= take as u32;
            n -= take;
            if *front == 0 {
                self.frame_head = (self.frame_head + 1) % self.frames.len();
                self.frame_len -= 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Gateway core
// ---------------------------------------------------------------------------

/// Bounds of a gateway. Every per-connection buffer is sized from these.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GatewayLimits {
    pub max_connections: usize,
    /// Largest accepted inbound payload; wire datagrams are 1,200 bytes.
    pub max_frame_bytes: usize,
    pub max_handshake_bytes: usize,
    /// Outbound frames a connection may have queued before eviction.
    pub max_pending_frames: usize,
    /// Outbound bytes a connection may have queued before eviction.
    pub max_pending_bytes: usize,
}

impl Default for GatewayLimits {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            max_frame_bytes: MAX_DATAGRAM_LEN,
            max_handshake_bytes: 4096,
            max_pending_frames: 256,
            max_pending_bytes: 64 * 1024,
        }
    }
}

impl GatewayLimits {
    pub fn validate(&self) -> Result<(), GatewayError> {
        let ok = self.max_connections >= 1
            && self.max_connections < u32::MAX as usize
            && (16..=MAX_DATAGRAM_LEN).contains(&self.max_frame_bytes)
            && self.max_handshake_bytes >= 256
            && self.max_pending_frames >= 1
            && self.max_pending_bytes >= MAX_DATAGRAM_LEN + MAX_FRAME_HEADER;
        if ok {
            Ok(())
        } else {
            Err(GatewayError::InvalidLimits)
        }
    }

    fn inbound_capacity(&self) -> usize {
        self.max_handshake_bytes
            .max(self.max_frame_bytes + MAX_FRAME_HEADER)
    }
}

/// How a connection frames wire datagrams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Framing {
    /// One binary message per datagram after an HTTP/1.1 upgrade.
    WebSocket,
    /// One `DATAGRAM` capsule per datagram on an established WebTransport
    /// session (the HTTP/3 handshake is owned by the QUIC stack).
    WebTransport,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConnState {
    Free,
    /// Waiting for the HTTP upgrade request.
    Handshaking,
    Open,
    /// Flush queued bytes (a close frame or an HTTP rejection), then close.
    Closing,
    /// Evicted as a slow consumer: close immediately, nothing is flushed.
    Evicted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayError {
    InvalidLimits,
    Relay(RelayError),
    /// Every connection slot is in use.
    Capacity,
    UnknownConnection,
    Handshake(HandshakeError),
    Frame(FrameError),
    Capsule(CapsuleError),
    /// The connection's outbound ring overflowed; it was evicted.
    SlowConsumer,
    Io(io::ErrorKind),
}

impl From<RelayError> for GatewayError {
    fn from(e: RelayError) -> Self {
        Self::Relay(e)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GatewayCounters {
    pub handshakes: u64,
    pub rejected_handshakes: u64,
    pub frames_in: u64,
    pub datagrams_ingested: u64,
    pub datagrams_rejected: u64,
    pub frames_out: u64,
    pub bytes_queued: u64,
    pub pings: u64,
    pub closes: u64,
    pub protocol_errors: u64,
    pub evictions: u64,
}

/// One fanout's result.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FanoutStats {
    pub datagrams: usize,
    pub frames_queued: usize,
    pub evicted: usize,
}

struct Conn {
    state: ConnState,
    framing: Framing,
    negotiated_subprotocol: Option<&'static str>,
    session: Option<u32>,
    room: RoomId,
    seat: SeatId,
    inbound: Vec<u8>,
    in_len: usize,
    outbound: OutboundRing,
}

/// Transport-neutral gateway: feed it bytes, drain its output rings.
pub struct BrowserEdgeGateway {
    relay: InputRelay,
    limits: GatewayLimits,
    conns: Vec<Option<Conn>>,
    free: Vec<u32>,
    tickets: BTreeMap<String, (RoomId, SeatId)>,
    rooms: BTreeMap<RoomId, Vec<u32>>,
    scratch_members: Vec<u32>,
    counters: GatewayCounters,
}

impl BrowserEdgeGateway {
    /// Validates `config` (reserved port, client count) through
    /// [`InputRelay::new`] and both limit sets.
    pub fn new(
        config: ServerConfig,
        relay_limits: RelayLimits,
        limits: GatewayLimits,
    ) -> Result<Self, GatewayError> {
        limits.validate()?;
        let relay = InputRelay::new(config, relay_limits)?;
        Ok(Self {
            relay,
            limits,
            conns: (0..limits.max_connections).map(|_| None).collect(),
            free: (0..limits.max_connections as u32).rev().collect(),
            tickets: BTreeMap::new(),
            rooms: BTreeMap::new(),
            scratch_members: Vec::with_capacity(limits.max_connections),
            counters: GatewayCounters::default(),
        })
    }

    pub fn relay(&self) -> &InputRelay {
        &self.relay
    }

    pub fn relay_mut(&mut self) -> &mut InputRelay {
        &mut self.relay
    }

    pub fn limits(&self) -> GatewayLimits {
        self.limits
    }

    pub fn counters(&self) -> GatewayCounters {
        self.counters
    }

    /// Authorizes one connection for `(room, seat)`. Tickets are single-use;
    /// a resyncing client needs a new one.
    pub fn grant_ticket(&mut self, ticket: impl Into<String>, room: RoomId, seat: SeatId) {
        self.tickets.insert(ticket.into(), (room, seat));
    }

    pub fn conn_state(&self, conn: u32) -> ConnState {
        self.conns
            .get(conn as usize)
            .and_then(Option::as_ref)
            .map_or(ConnState::Free, |c| c.state)
    }

    /// The relay session of an open connection.
    pub fn conn_session(&self, conn: u32) -> Option<u32> {
        self.conn(conn).ok()?.session
    }

    /// The negotiated WebSocket subprotocol of an open connection, if any.
    pub fn conn_subprotocol(&self, conn: u32) -> Option<&'static str> {
        self.conn(conn).ok()?.negotiated_subprotocol
    }

    fn conn(&self, conn: u32) -> Result<&Conn, GatewayError> {
        self.conns
            .get(conn as usize)
            .and_then(Option::as_ref)
            .ok_or(GatewayError::UnknownConnection)
    }

    fn conn_mut(&mut self, conn: u32) -> Result<&mut Conn, GatewayError> {
        self.conns
            .get_mut(conn as usize)
            .and_then(Option::as_mut)
            .ok_or(GatewayError::UnknownConnection)
    }

    fn alloc(&mut self, framing: Framing, state: ConnState) -> Result<u32, GatewayError> {
        let id = self.free.pop().ok_or(GatewayError::Capacity)?;
        self.conns[id as usize] = Some(Conn {
            state,
            framing,
            negotiated_subprotocol: None,
            session: None,
            room: RoomId(0),
            seat: SeatId(0),
            inbound: vec![0; self.limits.inbound_capacity()],
            in_len: 0,
            outbound: OutboundRing::new(
                self.limits.max_pending_frames,
                self.limits.max_pending_bytes,
            ),
        });
        Ok(id)
    }

    /// A new WebSocket connection awaiting its upgrade request.
    pub fn open_websocket(&mut self) -> Result<u32, GatewayError> {
        self.alloc(Framing::WebSocket, ConnState::Handshaking)
    }

    /// Attaches an established WebTransport session presenting `ticket`.
    pub fn open_webtransport(&mut self, ticket: &str) -> Result<u32, GatewayError> {
        let id = self.alloc(Framing::WebTransport, ConnState::Handshaking)?;
        match self.authorize(id, Some(ticket)) {
            Ok(()) => {
                self.counters.handshakes += 1;
                Ok(id)
            }
            Err(e) => {
                self.counters.rejected_handshakes += 1;
                self.release_slot(id);
                Err(GatewayError::Handshake(e))
            }
        }
    }

    fn authorize(&mut self, id: u32, ticket: Option<&str>) -> Result<(), HandshakeError> {
        let (room, seat) = *ticket
            .and_then(|t| self.tickets.get(t))
            .ok_or(HandshakeError::Unauthorized)?;
        let admission = self.relay.admit(room, seat).map_err(|e| match e {
            RelayError::Drain => HandshakeError::Draining,
            e => HandshakeError::Admission(e),
        })?;
        if let Some(t) = ticket {
            self.tickets.remove(t);
        }
        let c = self.conns[id as usize].as_mut().expect("allocated");
        c.state = ConnState::Open;
        c.session = Some(admission.session_idx);
        c.room = room;
        c.seat = seat;
        self.rooms.entry(room).or_default().push(id);
        Ok(())
    }

    /// Ends the lease, if any, and leaves the room's fanout list.
    fn leave(&mut self, id: u32) {
        let Some(c) = self.conns[id as usize].as_mut() else {
            return;
        };
        if let Some(session) = c.session.take() {
            let room = c.room;
            let _ = self.relay.release(session);
            if let Some(members) = self.rooms.get_mut(&room) {
                members.retain(|m| *m != id);
            }
        }
    }

    fn release_slot(&mut self, id: u32) {
        self.leave(id);
        if self.conns[id as usize].take().is_some() {
            self.free.push(id);
        }
    }

    /// Frees the slot after the transport closed.
    pub fn close(&mut self, conn: u32) -> Result<(), GatewayError> {
        self.conn(conn)?;
        self.release_slot(conn);
        Ok(())
    }

    fn evict(&mut self, id: u32) {
        self.leave(id);
        if let Some(c) = self.conns[id as usize].as_mut() {
            c.state = ConnState::Evicted;
            c.outbound.clear();
        }
        self.counters.evictions += 1;
    }

    /// Queues raw bytes (HTTP responses) or one frame.
    fn queue(&mut self, id: u32, parts: &[&[u8]]) -> Result<(), GatewayError> {
        let c = self.conn_mut(id)?;
        if c.outbound.push(parts) {
            self.counters.frames_out += 1;
            self.counters.bytes_queued += parts.iter().map(|p| p.len() as u64).sum::<u64>();
            Ok(())
        } else {
            self.evict(id);
            Err(GatewayError::SlowConsumer)
        }
    }

    /// Queues one wire datagram in the connection's framing.
    fn queue_datagram(&mut self, id: u32, payload: &[u8]) -> Result<(), GatewayError> {
        match self.conn(id)?.framing {
            Framing::WebSocket => {
                let mut h = [0u8; MAX_FRAME_HEADER];
                let n = encode_frame_header(&mut h, Opcode::Binary, payload.len(), None);
                self.queue(id, &[&h[..n], payload])
            }
            Framing::WebTransport => {
                let mut h = [0u8; 16];
                let n = WebTransportCapsule::Datagram(payload)
                    .encode_header(&mut h)
                    .map_err(GatewayError::Capsule)?;
                self.queue(id, &[&h[..n], payload])
            }
        }
    }

    fn queue_control(
        &mut self,
        id: u32,
        opcode: Opcode,
        payload: &[u8],
    ) -> Result<(), GatewayError> {
        let mut h = [0u8; MAX_FRAME_HEADER];
        let n = encode_frame_header(&mut h, opcode, payload.len(), None);
        self.queue(id, &[&h[..n], payload])
    }

    /// Starts a close: queue a Close frame (WebSocket) and stop reading.
    fn begin_close(&mut self, id: u32, code: u16) {
        self.leave(id);
        let framing = self.conns[id as usize].as_ref().map(|c| c.framing);
        if framing == Some(Framing::WebSocket) {
            let _ = self.queue_control(id, Opcode::Close, &code.to_be_bytes());
        }
        if let Some(c) = self.conns[id as usize].as_mut() {
            if c.state != ConnState::Evicted {
                c.state = ConnState::Closing;
            }
        }
    }

    /// Feeds bytes received on `conn`. Protocol violations close the
    /// connection and are returned; rejected datagrams are only counted.
    pub fn on_bytes(&mut self, conn: u32, mut data: &[u8]) -> Result<(), GatewayError> {
        while !data.is_empty() {
            let c = self.conn_mut(conn)?;
            if !matches!(c.state, ConnState::Handshaking | ConnState::Open) {
                return Ok(());
            }
            let room = c.inbound.len() - c.in_len;
            let take = room.min(data.len());
            c.inbound[c.in_len..c.in_len + take].copy_from_slice(&data[..take]);
            c.in_len += take;
            data = &data[take..];
            self.process(conn)?;
            let c = self.conn(conn)?;
            if take == 0 && c.in_len == c.inbound.len() {
                // Defensive: the frame guards make this unreachable.
                let len = c.inbound.len() as u64;
                self.begin_close(conn, 1009);
                return Err(GatewayError::Frame(FrameError::TooLarge {
                    len,
                    max: self.limits.max_frame_bytes,
                }));
            }
        }
        Ok(())
    }

    fn process(&mut self, id: u32) -> Result<(), GatewayError> {
        let mut used = 0;
        let result = loop {
            let c = self.conns[id as usize].as_mut().expect("live connection");
            let (state, framing) = (c.state, c.framing);
            let max = self.limits.max_frame_bytes;
            let buf = &mut c.inbound[used..c.in_len];
            if buf.is_empty() {
                break Ok(());
            }
            match (state, framing) {
                (ConnState::Handshaking, _) => {
                    match parse_upgrade_request(buf, self.limits.max_handshake_bytes) {
                        Ok(None) => break Ok(()),
                        Ok(Some((request, n))) => {
                            used += n;
                            if let Err(e) = self.handshake(id, &request) {
                                break Err(e);
                            }
                        }
                        Err(e) => break Err(self.reject(id, e)),
                    }
                }
                (ConnState::Open, Framing::WebSocket) => {
                    match decode_frame(buf, max, FrameRole::Server) {
                        Ok(None) => break Ok(()),
                        Ok(Some(frame)) => {
                            let start = used;
                            used += frame.consumed;
                            self.counters.frames_in += 1;
                            self.on_frame(id, start, frame);
                        }
                        Err(e) => {
                            self.counters.protocol_errors += 1;
                            self.begin_close(id, e.close_code());
                            break Err(GatewayError::Frame(e));
                        }
                    }
                }
                (ConnState::Open, Framing::WebTransport) => {
                    match WebTransportCapsule::decode(buf, max) {
                        Ok(None) => break Ok(()),
                        Ok(Some((capsule, n))) => {
                            let start = used;
                            used += n;
                            self.counters.frames_in += 1;
                            let datagram = match capsule {
                                WebTransportCapsule::Datagram(v) => Some(v.len()),
                                WebTransportCapsule::Unknown { .. } => None,
                            };
                            if let Some(len) = datagram {
                                let at = start + (n - len);
                                self.ingest(id, at..at + len);
                            }
                        }
                        Err(e) => {
                            self.counters.protocol_errors += 1;
                            self.begin_close(id, 1009);
                            break Err(GatewayError::Capsule(e));
                        }
                    }
                }
                _ => break Ok(()),
            }
        };
        if let Some(c) = self.conns[id as usize].as_mut() {
            c.inbound.copy_within(used..c.in_len, 0);
            c.in_len -= used;
        }
        result
    }

    fn handshake(&mut self, id: u32, request: &UpgradeRequest) -> Result<(), GatewayError> {
        match self.authorize(id, request.ticket.as_deref()) {
            Ok(()) => {
                if let Some(c) = self.conns[id as usize].as_mut() {
                    c.negotiated_subprotocol = request.negotiated_subprotocol;
                }
                self.counters.handshakes += 1;
                self.queue(id, &[upgrade_response(request).as_bytes()])
            }
            Err(e) => Err(self.reject(id, e)),
        }
    }

    fn reject(&mut self, id: u32, error: HandshakeError) -> GatewayError {
        self.counters.rejected_handshakes += 1;
        let _ = self.queue(id, &[rejection_response(error).as_bytes()]);
        if let Some(c) = self.conns[id as usize].as_mut() {
            if c.state != ConnState::Evicted {
                c.state = ConnState::Closing;
            }
        }
        GatewayError::Handshake(error)
    }

    fn on_frame(&mut self, id: u32, start: usize, frame: Frame) {
        let payload = start + frame.payload.start..start + frame.payload.end;
        match frame.opcode {
            Opcode::Binary => self.ingest(id, payload),
            Opcode::Ping => {
                self.counters.pings += 1;
                let mut copy = [0u8; 125];
                let n = payload.len();
                if let Some(c) = self.conns[id as usize].as_ref() {
                    copy[..n].copy_from_slice(&c.inbound[payload]);
                }
                let _ = self.queue_control(id, Opcode::Pong, &copy[..n]);
            }
            Opcode::Pong => {}
            Opcode::Close => {
                self.counters.closes += 1;
                let code = self.conns[id as usize]
                    .as_ref()
                    .and_then(|c| c.inbound.get(payload.start..payload.start + 2))
                    .map_or(1000, |b| u16::from_be_bytes([b[0], b[1]]));
                self.begin_close(id, code);
            }
            Opcode::Text | Opcode::Continuation => {
                self.counters.protocol_errors += 1;
                self.begin_close(id, 1003);
            }
        }
    }

    /// Admits one wire datagram after checking it names the connection's
    /// own room and seat.
    fn ingest(&mut self, id: u32, range: std::ops::Range<usize>) {
        let Some(c) = self.conns[id as usize].as_ref() else {
            return;
        };
        let bytes = &c.inbound[range];
        let owned = match (c.session, peek_header(bytes)) {
            (Some(session), Ok(header)) if bytes.len() >= 18 => {
                let seat = SeatId(u16::from_le_bytes([bytes[16], bytes[17]]));
                (header.room == c.room && seat == c.seat).then_some(session)
            }
            _ => None,
        };
        let accepted =
            owned.is_some_and(|session| self.relay.ingest_datagram(session, bytes).is_ok());
        if accepted {
            self.counters.datagrams_ingested += 1;
        } else {
            self.counters.datagrams_rejected += 1;
        }
    }

    /// Seals `tick` and queues the shared publication to every open
    /// connection in the room. A connection whose ring is full is evicted;
    /// the others are unaffected.
    pub fn seal_and_fanout(
        &mut self,
        room: RoomId,
        tick: Tick,
    ) -> Result<FanoutStats, GatewayError> {
        self.relay.seal_tick(room, tick)?;
        let mut members = std::mem::take(&mut self.scratch_members);
        members.clear();
        members.extend_from_slice(self.rooms.get(&room).map_or(&[][..], Vec::as_slice));
        let mut stats = FanoutStats::default();
        let mut part = [0u8; MAX_DATAGRAM_LEN];
        let mut at = 0;
        let result = loop {
            // Copy one part out so the relay borrow ends before queueing.
            let len = match split_datagrams(&self.relay.last_publication()[at..]).next() {
                None => break Ok(stats),
                Some(Err(e)) => break Err(GatewayError::Relay(e.into())),
                Some(Ok(bytes)) => {
                    part[..bytes.len()].copy_from_slice(bytes);
                    bytes.len()
                }
            };
            at += len;
            stats.datagrams += 1;
            for &id in &members {
                if self.conn_state(id) != ConnState::Open {
                    continue;
                }
                match self.queue_datagram(id, &part[..len]) {
                    Ok(()) => stats.frames_queued += 1,
                    Err(GatewayError::SlowConsumer) => stats.evicted += 1,
                    Err(e) => return Err(e),
                }
            }
        };
        self.scratch_members = members;
        result
    }

    /// Queues one wire datagram to a single open connection, for example
    /// the [`CheckpointChunk`] stream of a late join or resync. Evicts the
    /// connection when its ring is full.
    ///
    /// [`CheckpointChunk`]: strata_net::CheckpointChunk
    pub fn send_datagram(&mut self, conn: u32, datagram: &[u8]) -> Result<(), GatewayError> {
        peek_header(datagram).map_err(|e| GatewayError::Relay(e.into()))?;
        if self.conn_state(conn) != ConnState::Open {
            return Err(GatewayError::UnknownConnection);
        }
        self.queue_datagram(conn, datagram)
    }

    /// Queued output of a connection as up to two slices.
    pub fn pending_output(&self, conn: u32) -> (&[u8], &[u8]) {
        match self.conn(conn) {
            Ok(c) => c.outbound.as_slices(),
            Err(_) => (&[], &[]),
        }
    }

    pub fn pending_frames(&self, conn: u32) -> usize {
        self.conn(conn).map_or(0, |c| c.outbound.pending_frames())
    }

    /// Marks `n` output bytes as written to the transport.
    pub fn consume_output(&mut self, conn: u32, n: usize) {
        if let Ok(c) = self.conn_mut(conn) {
            c.outbound.consume(n);
        }
    }

    /// Open connection ids in ascending order.
    pub fn connections(&self) -> impl Iterator<Item = u32> + '_ {
        self.conns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_some())
            .map(|(i, _)| i as u32)
    }
}

// ---------------------------------------------------------------------------
// Non-blocking TCP server
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GatewayPollStats {
    pub accepted: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub closed: u64,
}

/// [`BrowserEdgeGateway`] over a non-blocking [`TcpListener`].
pub struct TcpGatewayServer {
    listener: TcpListener,
    gateway: BrowserEdgeGateway,
    streams: Vec<Option<TcpStream>>,
    read_buf: Vec<u8>,
}

/// Bytes read from one connection per poll, so a flooding client cannot
/// monopolize a poll.
const READ_BUDGET: usize = 64 * 1024;

impl TcpGatewayServer {
    /// Binds `config.bind` after the `ServerConfig` guards, including the
    /// reserved port check.
    pub fn bind(
        config: ServerConfig,
        relay_limits: RelayLimits,
        limits: GatewayLimits,
    ) -> Result<Self, GatewayError> {
        let gateway = BrowserEdgeGateway::new(config, relay_limits, limits)?;
        let listener = TcpListener::bind(config.bind).map_err(|e| GatewayError::Io(e.kind()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| GatewayError::Io(e.kind()))?;
        Ok(Self {
            listener,
            gateway,
            streams: (0..limits.max_connections).map(|_| None).collect(),
            read_buf: vec![0; 16 * 1024],
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn gateway(&self) -> &BrowserEdgeGateway {
        &self.gateway
    }

    pub fn gateway_mut(&mut self) -> &mut BrowserEdgeGateway {
        &mut self.gateway
    }

    /// Accepts, reads and flushes until every socket would block.
    pub fn poll(&mut self) -> io::Result<GatewayPollStats> {
        let mut stats = GatewayPollStats::default();
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(true)?;
                    stream.set_nodelay(true)?;
                    match self.gateway.open_websocket() {
                        Ok(id) => {
                            self.streams[id as usize] = Some(stream);
                            stats.accepted += 1;
                        }
                        Err(_) => {
                            let _ = stream.shutdown(Shutdown::Both);
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        for id in 0..self.streams.len() as u32 {
            if self.streams[id as usize].is_some() {
                self.read_conn(id, &mut stats);
            }
        }
        self.flush_all(&mut stats);
        Ok(stats)
    }

    fn read_conn(&mut self, id: u32, stats: &mut GatewayPollStats) {
        let mut budget = READ_BUDGET;
        while budget > 0
            && matches!(
                self.gateway.conn_state(id),
                ConnState::Handshaking | ConnState::Open
            )
        {
            let Some(stream) = self.streams[id as usize].as_mut() else {
                return;
            };
            let cap = self.read_buf.len().min(budget);
            match stream.read(&mut self.read_buf[..cap]) {
                Ok(0) => {
                    self.drop_conn(id, stats);
                    return;
                }
                Ok(n) => {
                    budget -= n;
                    stats.bytes_in += n as u64;
                    // Violations close the connection inside the gateway.
                    let _ = self.gateway.on_bytes(id, &self.read_buf[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.drop_conn(id, stats);
                    return;
                }
            }
        }
    }

    fn drop_conn(&mut self, id: u32, stats: &mut GatewayPollStats) {
        if let Some(stream) = self.streams[id as usize].take() {
            let _ = stream.shutdown(Shutdown::Both);
            stats.closed += 1;
        }
        let _ = self.gateway.close(id);
    }

    /// Writes queued output without blocking. Never waits on a slow socket:
    /// unsent bytes stay in that connection's bounded ring.
    fn flush_all(&mut self, stats: &mut GatewayPollStats) {
        for id in 0..self.streams.len() as u32 {
            if self.streams[id as usize].is_none() {
                continue;
            }
            if self.gateway.conn_state(id) == ConnState::Evicted {
                self.drop_conn(id, stats);
                continue;
            }
            loop {
                let (a, _) = self.gateway.pending_output(id);
                if a.is_empty() {
                    break;
                }
                let stream = self.streams[id as usize].as_mut().expect("stream");
                match stream.write(a) {
                    Ok(0) => break,
                    Ok(n) => {
                        stats.bytes_out += n as u64;
                        self.gateway.consume_output(id, n);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        self.drop_conn(id, stats);
                        break;
                    }
                }
            }
            if self.gateway.conn_state(id) == ConnState::Closing
                && self.gateway.pending_output(id).0.is_empty()
            {
                self.drop_conn(id, stats);
            }
        }
    }

    /// Queues one datagram to one connection and flushes.
    pub fn send_datagram(&mut self, conn: u32, datagram: &[u8]) -> Result<(), GatewayError> {
        let result = self.gateway.send_datagram(conn, datagram);
        self.flush_all(&mut GatewayPollStats::default());
        result
    }

    /// Seals `tick`, queues the publication to the room and flushes.
    pub fn publish(&mut self, room: RoomId, tick: Tick) -> Result<FanoutStats, GatewayError> {
        let fanout = self.gateway.seal_and_fanout(room, tick)?;
        let mut stats = GatewayPollStats::default();
        self.flush_all(&mut stats);
        Ok(fanout)
    }
}
