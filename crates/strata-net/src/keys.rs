use alloc::string::String;

use crate::wire_v2::SessionKeys;

pub const TICKET_VERSION: u8 = 1;
pub const TICKET_MAC_LEN: usize = 32;
pub const TICKET_BODY_LEN: usize = 52;
pub const TICKET_WIRE_LEN: usize = 84;
pub const MAX_SAFE_PN: u64 = (1u64 << 63) - 1;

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
        let _ = issuer_secret;
        Self {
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
        }
    }

    pub fn verify(&self, issuer_secret: &[u8; 32], now_s: u64) -> Result<(), KeyScheduleError> {
        let _ = (issuer_secret, now_s);
        Err(KeyScheduleError::BadMac)
    }

    pub fn derive_session_keys(
        &self,
        issuer_secret: &[u8; 32],
        server_restart_epoch: u32,
    ) -> SessionKeys {
        let _ = (issuer_secret, server_restart_epoch);
        SessionKeys::default()
    }

    pub fn encode(&self) -> [u8; TICKET_WIRE_LEN] {
        [0u8; TICKET_WIRE_LEN]
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, KeyScheduleError> {
        let _ = bytes;
        Err(KeyScheduleError::Truncated)
    }

    pub fn encode_hex(&self) -> String {
        String::new()
    }

    pub fn decode_hex(s: &str) -> Result<Self, KeyScheduleError> {
        let _ = s;
        Err(KeyScheduleError::Truncated)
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
        if self.next_pn > MAX_SAFE_PN {
            return Err(KeyScheduleError::NonceExhausted);
        }
        let pn = self.next_pn;
        self.next_pn = self.next_pn.saturating_add(1);
        Ok((self.epoch, pn))
    }
}
