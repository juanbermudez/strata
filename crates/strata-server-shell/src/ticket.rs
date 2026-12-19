use core::hint::black_box;

use strata_guest::ModuleDigest;
use strata_net::crypto::blake2s_256;
use strata_net::keys::{
    KeyScheduleError, SessionTicket, TICKET_BODY_LEN, TICKET_MAC_LEN, TICKET_VERSION,
    TICKET_WIRE_LEN,
};
use strata_net::wire_v2::SessionKeys;

const HMAC_BLOCK_LEN: usize = 64;
const TICKET_KDF_DOMAIN: &[u8] = b"strata-ticket-kdf-v1:";

fn sha256(bytes: &[u8]) -> [u8; 32] {
    ModuleDigest::compute_sha256(bytes).0
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; HMAC_BLOCK_LEN];
    if key.len() > HMAC_BLOCK_LEN {
        let hashed = sha256(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(HMAC_BLOCK_LEN + msg.len());
    for &b in &k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; HMAC_BLOCK_LEN + 32];
    for i in 0..HMAC_BLOCK_LEN {
        outer[i] = k_block[i] ^ 0x5c;
    }
    outer[HMAC_BLOCK_LEN..].copy_from_slice(&inner_hash);
    sha256(&outer)
}

#[inline]
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= black_box(a[i] ^ b[i]);
    }
    black_box(diff) == 0
}

fn encode_body(ticket: &SessionTicket) -> [u8; TICKET_BODY_LEN] {
    let mut body = [0u8; TICKET_BODY_LEN];
    body[0] = ticket.version;
    body[1..9].copy_from_slice(&ticket.room_id.to_le_bytes());
    body[9..11].copy_from_slice(&ticket.seat_id.to_le_bytes());
    body[11..15].copy_from_slice(&ticket.conn_id.to_le_bytes());
    body[15..23].copy_from_slice(&ticket.issued_at_s.to_le_bytes());
    body[23..31].copy_from_slice(&ticket.expires_at_s.to_le_bytes());
    body[31..35].copy_from_slice(&ticket.restart_epoch.to_le_bytes());
    body[35..51].copy_from_slice(&ticket.salt);
    body[51] = ticket.flags;
    body
}

#[allow(clippy::too_many_arguments)]
pub fn issue_ticket(
    issuer_secret: &[u8; 32],
    room_id: u64,
    seat_id: u16,
    conn_id: u32,
    issued_at_s: u64,
    expires_at_s: u64,
    restart_epoch: u32,
    salt: [u8; 16],
    flags: u8,
) -> SessionTicket {
    let mut ticket = SessionTicket {
        version: TICKET_VERSION,
        room_id,
        seat_id,
        conn_id,
        issued_at_s,
        expires_at_s,
        restart_epoch,
        salt,
        flags,
        mac: [0u8; TICKET_MAC_LEN],
    };
    let body = encode_body(&ticket);
    ticket.mac = hmac_sha256(issuer_secret, &body);
    ticket
}

pub fn encode_ticket(ticket: &SessionTicket) -> [u8; TICKET_WIRE_LEN] {
    let mut out = [0u8; TICKET_WIRE_LEN];
    out[..TICKET_BODY_LEN].copy_from_slice(&encode_body(ticket));
    out[TICKET_BODY_LEN..].copy_from_slice(&ticket.mac);
    out
}

pub fn decode_ticket(bytes: &[u8]) -> Result<SessionTicket, KeyScheduleError> {
    if bytes.len() != TICKET_WIRE_LEN {
        return Err(KeyScheduleError::Truncated);
    }
    let version = bytes[0];
    if version != TICKET_VERSION {
        return Err(KeyScheduleError::BadVersion);
    }
    let room_id = u64::from_le_bytes(bytes[1..9].try_into().expect("8 bytes"));
    let seat_id = u16::from_le_bytes(bytes[9..11].try_into().expect("2 bytes"));
    let conn_id = u32::from_le_bytes(bytes[11..15].try_into().expect("4 bytes"));
    let issued_at_s = u64::from_le_bytes(bytes[15..23].try_into().expect("8 bytes"));
    let expires_at_s = u64::from_le_bytes(bytes[23..31].try_into().expect("8 bytes"));
    let restart_epoch = u32::from_le_bytes(bytes[31..35].try_into().expect("4 bytes"));
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&bytes[35..51]);
    let flags = bytes[51];
    let mut mac = [0u8; TICKET_MAC_LEN];
    mac.copy_from_slice(&bytes[52..84]);
    Ok(SessionTicket {
        version,
        room_id,
        seat_id,
        conn_id,
        issued_at_s,
        expires_at_s,
        restart_epoch,
        salt,
        flags,
        mac,
    })
}

pub fn verify_ticket(
    ticket: &SessionTicket,
    issuer_secret: &[u8; 32],
    now_s: u64,
) -> Result<(), KeyScheduleError> {
    if ticket.version != TICKET_VERSION {
        return Err(KeyScheduleError::BadVersion);
    }
    let body = encode_body(ticket);
    let expected = hmac_sha256(issuer_secret, &body);
    if !ct_eq_32(&expected, &ticket.mac) {
        return Err(KeyScheduleError::BadMac);
    }
    if ticket.expires_at_s <= ticket.issued_at_s || now_s >= ticket.expires_at_s {
        return Err(KeyScheduleError::Expired);
    }
    Ok(())
}

fn derive_dir_key(
    ticket: &SessionTicket,
    issuer_secret: &[u8; 32],
    server_restart_epoch: u32,
    dir: &[u8; 3],
) -> [u8; 32] {
    let mut info = [0u8; 64];
    let mut pos = 0usize;
    info[pos..pos + TICKET_KDF_DOMAIN.len()].copy_from_slice(TICKET_KDF_DOMAIN);
    pos += TICKET_KDF_DOMAIN.len();
    info[pos..pos + 16].copy_from_slice(&ticket.salt);
    pos += 16;
    info[pos..pos + 8].copy_from_slice(&ticket.room_id.to_le_bytes());
    pos += 8;
    info[pos..pos + 2].copy_from_slice(&ticket.seat_id.to_le_bytes());
    pos += 2;
    info[pos..pos + 4].copy_from_slice(&ticket.conn_id.to_le_bytes());
    pos += 4;
    info[pos..pos + 4].copy_from_slice(&server_restart_epoch.to_le_bytes());
    pos += 4;
    info[pos..pos + 3].copy_from_slice(dir);
    pos += 3;
    blake2s_256(issuer_secret, &info[..pos])
}

pub fn derive_ticket_session_keys(
    ticket: &SessionTicket,
    issuer_secret: &[u8; 32],
    server_restart_epoch: u32,
) -> SessionKeys {
    let from_net = ticket.derive_session_keys(issuer_secret, server_restart_epoch);
    if from_net != SessionKeys::default() {
        return from_net;
    }
    SessionKeys {
        c2s: derive_dir_key(ticket, issuer_secret, server_restart_epoch, b"c2s"),
        s2c: derive_dir_key(ticket, issuer_secret, server_restart_epoch, b"s2c"),
        e2h: derive_dir_key(ticket, issuer_secret, server_restart_epoch, b"e2h"),
        h2e: derive_dir_key(ticket, issuer_secret, server_restart_epoch, b"h2e"),
    }
}

pub fn encode_hex(bytes: &[u8]) -> String {
    const LUT: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(LUT[usize::from(b >> 4)] as char);
        out.push(LUT[usize::from(b & 0x0f)] as char);
    }
    out
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    let raw = s.trim().as_bytes();
    if raw.len() % 2 != 0 {
        return Err(String::from("odd hex length"));
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks_exact(2) {
        let hi = hex_nibble(pair[0]).ok_or_else(|| String::from("invalid hex character"))?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| String::from("invalid hex character"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

pub fn decode_hex_32(s: &str) -> Result<[u8; 32], String> {
    let bytes = decode_hex(s)?;
    if bytes.len() != 32 {
        return Err(format!("expected 32-byte hex secret, got {}", bytes.len()));
    }
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

pub fn encode_ticket_hex(ticket: &SessionTicket) -> String {
    encode_hex(&encode_ticket(ticket))
}

pub fn decode_ticket_hex(s: &str) -> Result<SessionTicket, KeyScheduleError> {
    let bytes = decode_hex(s).map_err(|_| KeyScheduleError::Truncated)?;
    decode_ticket(&bytes)
}

pub fn verify_ticket_hex(
    ticket_hex: &str,
    issuer_secret: &[u8; 32],
    now_s: u64,
    server_epoch: Option<u32>,
) -> Result<(SessionTicket, SessionKeys), KeyScheduleError> {
    let ticket = decode_ticket_hex(ticket_hex)?;
    verify_ticket(&ticket, issuer_secret, now_s)?;
    let epoch = server_epoch.unwrap_or(ticket.restart_epoch);
    let keys = derive_ticket_session_keys(&ticket, issuer_secret, epoch);
    Ok((ticket, keys))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4231_test_case_2_hmac_sha256() {
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            encode_hex(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn ticket_round_trip_and_tamper_rejection() {
        let secret = [0x4Au8; 32];
        let salt = [0x1Bu8; 16];
        let ticket = issue_ticket(&secret, 42, 7, 9001, 1_000, 1_300, 3, salt, 0x05);
        let hex = encode_ticket_hex(&ticket);
        assert_eq!(hex.len(), TICKET_WIRE_LEN * 2);

        let (parsed, keys) = verify_ticket_hex(&hex, &secret, 1_150, None).expect("valid");
        assert_eq!(parsed, ticket);
        assert_ne!(keys.c2s, [0u8; 32]);
        assert_ne!(keys.c2s, keys.s2c);

        assert_eq!(
            verify_ticket_hex(&hex, &secret, 1_300, None),
            Err(KeyScheduleError::Expired)
        );

        let mut bytes = encode_ticket(&ticket);
        bytes[10] ^= 0x01;
        let bad_hex = encode_hex(&bytes);
        assert_eq!(
            verify_ticket_hex(&bad_hex, &secret, 1_150, None),
            Err(KeyScheduleError::BadMac)
        );
    }
}
