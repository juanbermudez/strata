pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    TagMismatch,
    BufferTooSmall,
}

pub fn ct_tag_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

pub fn chacha20_xor(_key: &[u8; 32], _counter: u32, _nonce: &[u8; 12], _data: &mut [u8]) {}

pub fn poly1305_mac(_one_time_key: &[u8; 32], _msg: &[u8]) -> [u8; 16] {
    [0u8; 16]
}

pub fn aead_seal_in_place(
    _key: &[u8; 32],
    _nonce: &[u8; 12],
    _aad: &[u8],
    _buffer: &mut [u8],
) -> [u8; 16] {
    [0u8; 16]
}

pub fn aead_open_in_place(
    _key: &[u8; 32],
    _nonce: &[u8; 12],
    _aad: &[u8],
    _buffer: &mut [u8],
    _tag: &[u8; 16],
) -> Result<(), CryptoError> {
    Err(CryptoError::TagMismatch)
}
