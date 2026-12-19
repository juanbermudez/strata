use std::collections::BTreeSet;

use strata_server::gateway::{CapsuleError, WebTransportCapsule};

use crate::{EdgeQuicError, SETTINGS_ENABLE_WEBTRANSPORT, SETTINGS_H3_DATAGRAM};

pub const MAX_VARINT: u64 = (1u64 << 62) - 1;
pub const H3_STREAM_CONTROL: u64 = 0x00;
pub const H3_FRAME_HEADERS: u64 = 0x01;
pub const H3_FRAME_SETTINGS: u64 = 0x04;
pub const MAX_SETTINGS_FRAME_LEN: usize = 4096;

pub const H3_NO_ERROR: u32 = 0x0100;
pub const H3_SETTINGS_ERROR: u32 = 0x0109;
pub const CLOSE_TICKET_REJECTED: u32 = 0x4001;
pub const CLOSE_TICKET_EXPIRED: u32 = 0x4002;
pub const CLOSE_TICKET_BAD_VERSION: u32 = 0x4003;
pub const CLOSE_TICKET_MALFORMED: u32 = 0x4004;
pub const CLOSE_SETTINGS_MISSING: u32 = 0x4005;
pub const CLOSE_ADMISSION_TIMEOUT: u32 = 0x4006;

pub fn varint_len(value: u64) -> Result<usize, EdgeQuicError> {
    match value {
        0..=63 => Ok(1),
        64..=16_383 => Ok(2),
        16_384..=1_073_741_823 => Ok(4),
        1_073_741_824..=MAX_VARINT => Ok(8),
        _ => Err(EdgeQuicError::InvalidFrame),
    }
}

pub fn encode_varint(value: u64, out: &mut Vec<u8>) -> Result<usize, EdgeQuicError> {
    let (n, tag) = match value {
        0..=63 => (1, 0x00u8),
        64..=16_383 => (2, 0x40u8),
        16_384..=1_073_741_823 => (4, 0x80u8),
        1_073_741_824..=MAX_VARINT => (8, 0xC0u8),
        _ => return Err(EdgeQuicError::InvalidFrame),
    };
    let raw = value.to_be_bytes();
    let start = out.len();
    out.extend_from_slice(&raw[8 - n..]);
    out[start] |= tag;
    Ok(n)
}

pub fn decode_varint(buf: &[u8]) -> Result<(u64, usize), EdgeQuicError> {
    let first = *buf.first().ok_or(EdgeQuicError::InvalidFrame)?;
    let n = 1usize << (first >> 6);
    let bytes = buf.get(..n).ok_or(EdgeQuicError::InvalidFrame)?;
    let mut value = u64::from(first & 0x3F);
    for &b in &bytes[1..] {
        value = (value << 8) | u64::from(b);
    }
    Ok((value, n))
}

fn map_read_exact_err(err: quinn::ReadExactError) -> EdgeQuicError {
    if let quinn::ReadExactError::ReadError(quinn::ReadError::ConnectionLost(
        quinn::ConnectionError::ApplicationClosed(close),
    )) = &err
    {
        if let Ok(code) = u32::try_from(close.error_code.into_inner()) {
            if matches!(
                code,
                CLOSE_TICKET_REJECTED
                    | CLOSE_TICKET_EXPIRED
                    | CLOSE_TICKET_BAD_VERSION
                    | CLOSE_TICKET_MALFORMED
            ) {
                return EdgeQuicError::TicketRejected;
            }
        }
    }
    EdgeQuicError::Io(err.to_string())
}

pub(crate) async fn read_varint_async(recv: &mut quinn::RecvStream) -> Result<u64, EdgeQuicError> {
    let mut first = [0u8; 1];
    recv.read_exact(&mut first)
        .await
        .map_err(map_read_exact_err)?;
    let n = 1usize << (first[0] >> 6);
    let mut buf = [0u8; 8];
    buf[0] = first[0];
    if n > 1 {
        recv.read_exact(&mut buf[1..n])
            .await
            .map_err(map_read_exact_err)?;
    }
    let (value, _) = decode_varint(&buf[..n])?;
    Ok(value)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct H3Settings {
    pub h3_datagram: bool,
    pub enable_webtransport: bool,
    pub extra: Vec<(u64, u64)>,
}

impl H3Settings {
    pub fn webtransport_default() -> Self {
        Self {
            h3_datagram: true,
            enable_webtransport: true,
            extra: Vec::new(),
        }
    }

    pub fn validate_webtransport(&self) -> Result<(), EdgeQuicError> {
        if self.h3_datagram && self.enable_webtransport {
            Ok(())
        } else {
            Err(EdgeQuicError::InvalidFrame)
        }
    }

    pub fn encode_frame(&self, out: &mut Vec<u8>) -> Result<usize, EdgeQuicError> {
        let mut payload = Vec::with_capacity(24 + self.extra.len() * 8);
        if self.h3_datagram {
            encode_varint(SETTINGS_H3_DATAGRAM, &mut payload)?;
            encode_varint(1, &mut payload)?;
        }
        if self.enable_webtransport {
            encode_varint(SETTINGS_ENABLE_WEBTRANSPORT, &mut payload)?;
            encode_varint(1, &mut payload)?;
        }
        for &(id, value) in &self.extra {
            if id == SETTINGS_H3_DATAGRAM || id == SETTINGS_ENABLE_WEBTRANSPORT {
                return Err(EdgeQuicError::InvalidFrame);
            }
            encode_varint(id, &mut payload)?;
            encode_varint(value, &mut payload)?;
        }

        let start = out.len();
        encode_varint(H3_FRAME_SETTINGS, out)?;
        encode_varint(payload.len() as u64, out)?;
        out.extend_from_slice(&payload);
        Ok(out.len() - start)
    }

    pub fn decode_frame(buf: &[u8]) -> Result<(Self, usize), EdgeQuicError> {
        let (frame_type, type_len) = decode_varint(buf)?;
        if frame_type != H3_FRAME_SETTINGS {
            return Err(EdgeQuicError::InvalidFrame);
        }
        let (payload_len_u64, len_bytes) = decode_varint(&buf[type_len..])?;
        let payload_len = usize::try_from(payload_len_u64).map_err(|_| EdgeQuicError::InvalidFrame)?;
        if payload_len > MAX_SETTINGS_FRAME_LEN {
            return Err(EdgeQuicError::InvalidFrame);
        }
        let header_len = type_len + len_bytes;
        let total = header_len
            .checked_add(payload_len)
            .ok_or(EdgeQuicError::InvalidFrame)?;
        let payload = buf
            .get(header_len..total)
            .ok_or(EdgeQuicError::InvalidFrame)?;

        let settings = Self::decode_payload(payload)?;
        Ok((settings, total))
    }

    pub(crate) fn decode_payload(payload: &[u8]) -> Result<Self, EdgeQuicError> {
        let mut seen = BTreeSet::new();
        let mut h3_datagram = false;
        let mut enable_webtransport = false;
        let mut extra = Vec::new();
        let mut pos = 0usize;

        while pos < payload.len() {
            let (id, id_len) = decode_varint(&payload[pos..])?;
            pos += id_len;
            let (value, val_len) = decode_varint(&payload[pos..])?;
            pos += val_len;
            if !seen.insert(id) {
                return Err(EdgeQuicError::InvalidFrame);
            }
            match id {
                SETTINGS_H3_DATAGRAM => match value {
                    0 => h3_datagram = false,
                    1 => h3_datagram = true,
                    _ => return Err(EdgeQuicError::InvalidFrame),
                },
                SETTINGS_ENABLE_WEBTRANSPORT => match value {
                    0 => enable_webtransport = false,
                    1 => enable_webtransport = true,
                    _ => return Err(EdgeQuicError::InvalidFrame),
                },
                _ => extra.push((id, value)),
            }
        }

        Ok(Self {
            h3_datagram,
            enable_webtransport,
            extra,
        })
    }

    pub fn encode_control_stream(&self, out: &mut Vec<u8>) -> Result<usize, EdgeQuicError> {
        let start = out.len();
        encode_varint(H3_STREAM_CONTROL, out)?;
        self.encode_frame(out)?;
        Ok(out.len() - start)
    }

    pub fn decode_control_stream(buf: &[u8]) -> Result<(Self, usize), EdgeQuicError> {
        let (stream_type, type_len) = decode_varint(buf)?;
        if stream_type != H3_STREAM_CONTROL {
            return Err(EdgeQuicError::InvalidFrame);
        }
        let (settings, frame_len) = Self::decode_frame(&buf[type_len..])?;
        Ok((settings, type_len + frame_len))
    }
}

pub(crate) async fn read_control_settings_async(
    recv: &mut quinn::RecvStream,
) -> Result<H3Settings, EdgeQuicError> {
    let stream_type = read_varint_async(recv).await?;
    if stream_type != H3_STREAM_CONTROL {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let frame_type = read_varint_async(recv).await?;
    if frame_type != H3_FRAME_SETTINGS {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let payload_len_u64 = read_varint_async(recv).await?;
    let payload_len = usize::try_from(payload_len_u64).map_err(|_| EdgeQuicError::InvalidFrame)?;
    if payload_len > MAX_SETTINGS_FRAME_LEN {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        recv.read_exact(&mut payload)
            .await
            .map_err(map_read_exact_err)?;
    }
    H3Settings::decode_payload(&payload)
}

pub(crate) fn encode_session_frame(
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<usize, EdgeQuicError> {
    let start = out.len();
    encode_varint(H3_FRAME_HEADERS, out)?;
    encode_varint(payload.len() as u64, out)?;
    out.extend_from_slice(payload);
    Ok(out.len() - start)
}

pub(crate) async fn read_session_frame_async(
    recv: &mut quinn::RecvStream,
    max_len: usize,
) -> Result<Vec<u8>, EdgeQuicError> {
    let frame_type = read_varint_async(recv).await?;
    if frame_type != H3_FRAME_HEADERS {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let payload_len_u64 = read_varint_async(recv).await?;
    let payload_len = usize::try_from(payload_len_u64).map_err(|_| EdgeQuicError::InvalidFrame)?;
    if payload_len > max_len {
        return Err(EdgeQuicError::InvalidFrame);
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        recv.read_exact(&mut payload)
            .await
            .map_err(map_read_exact_err)?;
    }
    Ok(payload)
}

pub fn quarter_stream_id(bidi_stream_id: u64) -> Result<u64, EdgeQuicError> {
    if bidi_stream_id % 4 != 0 {
        return Err(EdgeQuicError::InvalidFrame);
    }
    Ok(bidi_stream_id / 4)
}

pub fn encode_h3_datagram(
    qsid: u64,
    payload: &[u8],
    max_datagram_len: usize,
    out: &mut Vec<u8>,
) -> Result<usize, EdgeQuicError> {
    let prefix_len = varint_len(qsid)?;
    let total = prefix_len
        .checked_add(payload.len())
        .ok_or(EdgeQuicError::InvalidFrame)?;
    if total > max_datagram_len {
        return Err(EdgeQuicError::DatagramTooLarge(total));
    }
    out.clear();
    out.reserve(total);
    encode_varint(qsid, out)?;
    out.extend_from_slice(payload);
    Ok(total)
}

pub fn decode_h3_datagram(
    datagram: &[u8],
    max_datagram_len: usize,
) -> Result<(u64, &[u8]), EdgeQuicError> {
    if datagram.len() > max_datagram_len {
        return Err(EdgeQuicError::DatagramTooLarge(datagram.len()));
    }
    let (qsid, prefix_len) = decode_varint(datagram)?;
    Ok((qsid, &datagram[prefix_len..]))
}

pub fn wrap_datagram_capsule(
    payload: &[u8],
    max_datagram_len: usize,
    out: &mut Vec<u8>,
) -> Result<usize, EdgeQuicError> {
    if payload.len() > max_datagram_len {
        return Err(EdgeQuicError::DatagramTooLarge(payload.len()));
    }
    let start = out.len();
    WebTransportCapsule::Datagram(payload)
        .encode(out)
        .map_err(|_| EdgeQuicError::InvalidFrame)?;
    Ok(out.len() - start)
}

pub fn unwrap_datagram_capsule(
    buf: &[u8],
    max_datagram_len: usize,
) -> Result<(&[u8], usize), EdgeQuicError> {
    match WebTransportCapsule::decode(buf, max_datagram_len) {
        Ok(Some((WebTransportCapsule::Datagram(payload), consumed))) => Ok((payload, consumed)),
        Ok(Some((WebTransportCapsule::Unknown { .. }, _))) | Ok(None) => {
            Err(EdgeQuicError::InvalidFrame)
        }
        Err(CapsuleError::TooLarge { len, .. }) => Err(EdgeQuicError::DatagramTooLarge(len as usize)),
        Err(CapsuleError::VarintRange) => Err(EdgeQuicError::InvalidFrame),
    }
}

pub fn h3_datagram_to_capsule(
    h3_datagram: &[u8],
    max_datagram_len: usize,
    out: &mut Vec<u8>,
) -> Result<(u64, usize), EdgeQuicError> {
    let (qsid, payload) = decode_h3_datagram(h3_datagram, max_datagram_len)?;
    let written = wrap_datagram_capsule(payload, max_datagram_len, out)?;
    Ok((qsid, written))
}

pub fn capsule_to_h3_datagram(
    qsid: u64,
    capsule_bytes: &[u8],
    max_datagram_len: usize,
    out: &mut Vec<u8>,
) -> Result<(usize, usize), EdgeQuicError> {
    let (payload, consumed) = unwrap_datagram_capsule(capsule_bytes, max_datagram_len)?;
    let written = encode_h3_datagram(qsid, payload, max_datagram_len, out)?;
    Ok((written, consumed))
}
