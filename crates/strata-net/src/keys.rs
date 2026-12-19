use alloc::string::String;

pub use crate::crypto::ct_tag_eq_32;
use crate::crypto::{blake2s_256, zeroize_bytes};
use crate::wire_v2::SessionKeys;

pub const TICKET_VERSION: u8 = 1;
pub const TICKET_MAC_LEN: usize = 32;
pub const TICKET_BODY_LEN: usize = 52;
pub const TICKET_WIRE_LEN: usize = 84;
pub const MAX_SAFE_PN: u64 = (1u64 << 63) - 1;

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: SHA256_H0,
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for (slot, chunk) in w[..16].iter_mut().zip(block.chunks_exact(4)) {
            *slot = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                Self::compress(&mut self.state, &block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            Self::compress(&mut self.state, &block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            Self::compress(&mut self.state, &block);
            self.buf = [0u8; 64];
            self.buf_len = 0;
        } else {
            for b in &mut self.buf[self.buf_len..56] {
                *b = 0;
            }
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.state, &block);
        zeroize_bytes(&mut self.buf);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize()
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let mut hashed = sha256(key);
        k_block[..32].copy_from_slice(&hashed);
        zeroize_bytes(&mut hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let mut inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    let tag = outer.finalize();

    zeroize_bytes(&mut k_block);
    zeroize_bytes(&mut ipad);
    zeroize_bytes(&mut opad);
    zeroize_bytes(&mut inner_hash);
    tag
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyScheduleError {
    BadVersion,
    Truncated,
    BadMac,
    Expired,
    NonceExhausted,
    EpochRegression,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionTicket {
    pub version: u8,
    pub room_id: u64,
    pub seat_id: u16,
    pub conn_id: u32,
    pub issued_at_s: u64,
    pub expires_at_s: u64,
    pub restart_epoch: u32,
    pub salt: [u8; 16],
    pub flags: u8,
    pub mac: [u8; TICKET_MAC_LEN],
}

impl SessionTicket {
    fn encode_body(&self) -> [u8; TICKET_BODY_LEN] {
        let mut body = [0u8; TICKET_BODY_LEN];
        body[0] = self.version;
        body[1..9].copy_from_slice(&self.room_id.to_le_bytes());
        body[9..11].copy_from_slice(&self.seat_id.to_le_bytes());
        body[11..15].copy_from_slice(&self.conn_id.to_le_bytes());
        body[15..23].copy_from_slice(&self.issued_at_s.to_le_bytes());
        body[23..31].copy_from_slice(&self.expires_at_s.to_le_bytes());
        body[31..35].copy_from_slice(&self.restart_epoch.to_le_bytes());
        body[35..51].copy_from_slice(&self.salt);
        body[51] = self.flags;
        body
    }

    fn derive_dir_key(
        &self,
        issuer_secret: &[u8; 32],
        server_restart_epoch: u32,
        label: &[u8; 18],
    ) -> [u8; 32] {
        let mut ctx = [0u8; 52];
        ctx[0..18].copy_from_slice(label);
        ctx[18..34].copy_from_slice(&self.salt);
        ctx[34..42].copy_from_slice(&self.room_id.to_le_bytes());
        ctx[42..44].copy_from_slice(&self.seat_id.to_le_bytes());
        ctx[44..48].copy_from_slice(&self.conn_id.to_le_bytes());
        ctx[48..52].copy_from_slice(&server_restart_epoch.to_le_bytes());
        let key = blake2s_256(issuer_secret, &ctx);
        zeroize_bytes(&mut ctx);
        key
    }

    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        issuer_secret: &[u8; 32],
        room_id: u64,
        seat_id: u16,
        conn_id: u32,
        issued_at_s: u64,
        expires_at_s: u64,
        restart_epoch: u32,
        salt: [u8; 16],
        flags: u8,
    ) -> Self {
        let mut ticket = Self {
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
        let body = ticket.encode_body();
        ticket.mac = hmac_sha256(issuer_secret, &body);
        ticket
    }

    pub fn verify(&self, issuer_secret: &[u8; 32], now_s: u64) -> Result<(), KeyScheduleError> {
        if self.version != TICKET_VERSION {
            return Err(KeyScheduleError::BadVersion);
        }
        let body = self.encode_body();
        let expected_mac = hmac_sha256(issuer_secret, &body);
        if !ct_tag_eq_32(&self.mac, &expected_mac) {
            return Err(KeyScheduleError::BadMac);
        }
        if self.expires_at_s <= self.issued_at_s || now_s >= self.expires_at_s {
            return Err(KeyScheduleError::Expired);
        }
        Ok(())
    }

    pub fn derive_session_keys(
        &self,
        issuer_secret: &[u8; 32],
        server_restart_epoch: u32,
    ) -> SessionKeys {
        SessionKeys {
            c2s: self.derive_dir_key(issuer_secret, server_restart_epoch, b"strata-wire-v2-c2s"),
            s2c: self.derive_dir_key(issuer_secret, server_restart_epoch, b"strata-wire-v2-s2c"),
            e2h: self.derive_dir_key(issuer_secret, server_restart_epoch, b"strata-wire-v2-e2h"),
            h2e: self.derive_dir_key(issuer_secret, server_restart_epoch, b"strata-wire-v2-h2e"),
        }
    }

    pub fn encode(&self) -> [u8; TICKET_WIRE_LEN] {
        let mut out = [0u8; TICKET_WIRE_LEN];
        out[..TICKET_BODY_LEN].copy_from_slice(&self.encode_body());
        out[TICKET_BODY_LEN..TICKET_WIRE_LEN].copy_from_slice(&self.mac);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, KeyScheduleError> {
        if bytes.len() != TICKET_WIRE_LEN {
            return Err(KeyScheduleError::Truncated);
        }
        let version = bytes[0];
        if version != TICKET_VERSION {
            return Err(KeyScheduleError::BadVersion);
        }
        let room_id = u64::from_le_bytes([
            bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7], bytes[8],
        ]);
        let seat_id = u16::from_le_bytes([bytes[9], bytes[10]]);
        let conn_id = u32::from_le_bytes([bytes[11], bytes[12], bytes[13], bytes[14]]);
        let issued_at_s = u64::from_le_bytes([
            bytes[15], bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22],
        ]);
        let expires_at_s = u64::from_le_bytes([
            bytes[23], bytes[24], bytes[25], bytes[26], bytes[27], bytes[28], bytes[29], bytes[30],
        ]);
        let restart_epoch = u32::from_le_bytes([bytes[31], bytes[32], bytes[33], bytes[34]]);
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&bytes[35..51]);
        let flags = bytes[51];
        let mut mac = [0u8; TICKET_MAC_LEN];
        mac.copy_from_slice(&bytes[52..84]);

        Ok(Self {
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

    pub fn encode_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let raw = self.encode();
        let mut out = String::with_capacity(TICKET_WIRE_LEN * 2);
        for &byte in &raw {
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
        out
    }

    pub fn decode_hex(s: &str) -> Result<Self, KeyScheduleError> {
        let raw_chars = s.as_bytes();
        if raw_chars.len() != TICKET_WIRE_LEN * 2 {
            return Err(KeyScheduleError::Truncated);
        }
        let mut bytes = [0u8; TICKET_WIRE_LEN];
        for (i, pair) in raw_chars.chunks_exact(2).enumerate() {
            let hi = decode_hex_nibble(pair[0]).ok_or(KeyScheduleError::Truncated)?;
            let lo = decode_hex_nibble(pair[1]).ok_or(KeyScheduleError::Truncated)?;
            bytes[i] = (hi << 4) | lo;
        }
        Self::decode(&bytes)
    }
}

#[inline]
fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestartNonceGuard {
    epoch: u32,
    next_pn: u64,
}

impl RestartNonceGuard {
    pub const fn new(epoch: u32) -> Self {
        Self { epoch, next_pn: 1 }
    }

    pub fn from_state(epoch: u32, next_pn: u64) -> Result<Self, KeyScheduleError> {
        if next_pn == 0 || next_pn > MAX_SAFE_PN {
            return Err(KeyScheduleError::NonceExhausted);
        }
        Ok(Self { epoch, next_pn })
    }

    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    pub const fn peek_next_pn(&self) -> u64 {
        self.next_pn
    }

    pub fn advance_epoch(&mut self, new_epoch: u32) -> Result<(), KeyScheduleError> {
        if new_epoch <= self.epoch {
            return Err(KeyScheduleError::EpochRegression);
        }
        self.epoch = new_epoch;
        self.next_pn = 1;
        Ok(())
    }

    pub fn allocate_pn(&mut self) -> Result<(u32, u64), KeyScheduleError> {
        if self.next_pn == 0 || self.next_pn > MAX_SAFE_PN {
            return Err(KeyScheduleError::NonceExhausted);
        }
        let pn = self.next_pn;
        self.next_pn = self.next_pn.saturating_add(1);
        Ok((self.epoch, pn))
    }
}
