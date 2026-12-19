use std::sync::OnceLock;

use strata_net::{
    crypto::blake2s_256,
    keys::{
        KeyScheduleError, SessionTicket, TICKET_BODY_LEN, TICKET_MAC_LEN, TICKET_VERSION,
        TICKET_WIRE_LEN,
    },
    wire_v2::SessionKeys,
};

// Detects whether the sibling strata-net ticket implementation is live or still the Phase 4 stub.
fn upstream_tickets_live() -> bool {
    static LIVE: OnceLock<bool> = OnceLock::new();
    *LIVE.get_or_init(|| {
        let secret = [0xA5u8; 32];
        let salt = [0x5Au8; 16];
        let probe = SessionTicket::issue(&secret, 1, 1, 1, 10, 100, 1, salt, 0);
        let encoded = probe.encode();
        probe.verify(&secret, 50).is_ok()
            && SessionTicket::decode(&encoded).is_ok_and(|decoded| decoded == probe)
    })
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

fn compute_ticket_mac(issuer_secret: &[u8; 32], body: &[u8; TICKET_BODY_LEN]) -> [u8; TICKET_MAC_LEN] {
    let mut input = [0u8; 18 + TICKET_BODY_LEN];
    input[..18].copy_from_slice(b"strata-ticket-v1:\0");
    input[18..].copy_from_slice(body);
    blake2s_256(issuer_secret, &input)
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    std::hint::black_box(diff) == 0
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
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
    if upstream_tickets_live() {
        return SessionTicket::issue(
            issuer_secret,
            room_id,
            seat_id,
            conn_id,
            issued_at_s,
            expires_at_s,
            restart_epoch,
            salt,
            flags,
        );
    }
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
    ticket.mac = compute_ticket_mac(issuer_secret, &body);
    ticket
}

pub fn encode_ticket(ticket: &SessionTicket) -> [u8; TICKET_WIRE_LEN] {
    if upstream_tickets_live() {
        return ticket.encode();
    }
    let mut out = [0u8; TICKET_WIRE_LEN];
    let body = encode_body(ticket);
    out[..TICKET_BODY_LEN].copy_from_slice(&body);
    out[TICKET_BODY_LEN..].copy_from_slice(&ticket.mac);
    out
}

pub fn encode_ticket_hex(ticket: &SessionTicket) -> String {
    if upstream_tickets_live() {
        return ticket.encode_hex();
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let raw = encode_ticket(ticket);
    let mut out = String::with_capacity(TICKET_WIRE_LEN * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn decode_ticket_binary(bytes: &[u8]) -> Result<SessionTicket, KeyScheduleError> {
    if upstream_tickets_live() {
        return SessionTicket::decode(bytes);
    }
    if bytes.len() != TICKET_WIRE_LEN {
        return Err(KeyScheduleError::Truncated);
    }
    let version = bytes[0];
    if version != TICKET_VERSION {
        return Err(KeyScheduleError::BadVersion);
    }
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&bytes[35..51]);
    let mut mac = [0u8; TICKET_MAC_LEN];
    mac.copy_from_slice(&bytes[TICKET_BODY_LEN..TICKET_WIRE_LEN]);
    Ok(SessionTicket {
        version,
        room_id: u64::from_le_bytes(bytes[1..9].try_into().unwrap()),
        seat_id: u16::from_le_bytes(bytes[9..11].try_into().unwrap()),
        conn_id: u32::from_le_bytes(bytes[11..15].try_into().unwrap()),
        issued_at_s: u64::from_le_bytes(bytes[15..23].try_into().unwrap()),
        expires_at_s: u64::from_le_bytes(bytes[23..31].try_into().unwrap()),
        restart_epoch: u32::from_le_bytes(bytes[31..35].try_into().unwrap()),
        salt,
        flags: bytes[51],
        mac,
    })
}

pub fn decode_ticket_hex(hex_str: &str) -> Result<SessionTicket, KeyScheduleError> {
    if upstream_tickets_live() {
        return SessionTicket::decode_hex(hex_str);
    }
    let trimmed = hex_str.trim().as_bytes();
    if trimmed.len() != TICKET_WIRE_LEN * 2 {
        return Err(KeyScheduleError::Truncated);
    }
    let mut raw = [0u8; TICKET_WIRE_LEN];
    for i in 0..TICKET_WIRE_LEN {
        let hi = hex_nibble(trimmed[i * 2]).ok_or(KeyScheduleError::Truncated)?;
        let lo = hex_nibble(trimmed[i * 2 + 1]).ok_or(KeyScheduleError::Truncated)?;
        raw[i] = (hi << 4) | lo;
    }
    decode_ticket_binary(&raw)
}

pub fn decode_ticket_payload(payload: &[u8]) -> Result<SessionTicket, KeyScheduleError> {
    if payload.len() == TICKET_WIRE_LEN {
        decode_ticket_binary(payload)
    } else if let Ok(text) = std::str::from_utf8(payload) {
        if text.trim().len() == TICKET_WIRE_LEN * 2 {
            decode_ticket_hex(text)
        } else {
            Err(KeyScheduleError::Truncated)
        }
    } else {
        Err(KeyScheduleError::Truncated)
    }
}

pub fn verify_ticket(
    ticket: &SessionTicket,
    issuer_secret: &[u8; 32],
    now_s: u64,
) -> Result<(), KeyScheduleError> {
    if upstream_tickets_live() {
        return ticket.verify(issuer_secret, now_s);
    }
    if ticket.version != TICKET_VERSION {
        return Err(KeyScheduleError::BadVersion);
    }
    let body = encode_body(ticket);
    let expected = compute_ticket_mac(issuer_secret, &body);
    if !ct_eq_32(&expected, &ticket.mac) {
        return Err(KeyScheduleError::BadMac);
    }
    if now_s > ticket.expires_at_s || ticket.expires_at_s < ticket.issued_at_s {
        return Err(KeyScheduleError::Expired);
    }
    Ok(())
}

pub fn derive_session_keys(
    ticket: &SessionTicket,
    issuer_secret: &[u8; 32],
    server_restart_epoch: u32,
) -> SessionKeys {
    if upstream_tickets_live() {
        return ticket.derive_session_keys(issuer_secret, server_restart_epoch);
    }
    let mut info = [0u8; 56];
    info[..16].copy_from_slice(b"strata-sess-key:");
    info[16..24].copy_from_slice(&ticket.room_id.to_le_bytes());
    info[24..26].copy_from_slice(&ticket.seat_id.to_le_bytes());
    info[26..30].copy_from_slice(&ticket.conn_id.to_le_bytes());
    info[30..34].copy_from_slice(&ticket.restart_epoch.to_le_bytes());
    info[34..38].copy_from_slice(&server_restart_epoch.to_le_bytes());
    info[38..54].copy_from_slice(&ticket.salt);
    info[54] = ticket.flags;
    info[55] = ticket.version;
    let psk = blake2s_256(issuer_secret, &info);
    SessionKeys::from_psk(&psk, &ticket.salt, ticket.conn_id)
}
