#[cfg(feature = "std")]
extern crate std;

#[cfg(feature = "std")]
use alloc::boxed::Box;

pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
pub const TAG_LEN: usize = 16;

const CHACHA_CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

const BLAKE2S_IV: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const BLAKE2S_SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CryptoError {
    TagMismatch,
    BufferTooSmall,
    CounterOverflow,
}

#[inline(never)]
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe {
            core::ptr::write_volatile(b, 0);
        }
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[inline(never)]
fn zeroize_u32s(buf: &mut [u32]) {
    for w in buf.iter_mut() {
        unsafe {
            core::ptr::write_volatile(w, 0);
        }
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[inline(never)]
fn zeroize_u64s(buf: &mut [u64]) {
    for w in buf.iter_mut() {
        unsafe {
            core::ptr::write_volatile(w, 0);
        }
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

#[inline]
pub fn ct_tag_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= a[i] ^ b[i];
    }
    core::hint::black_box(diff) == 0
}

#[inline]
pub fn ct_tag_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    core::hint::black_box(diff) == 0
}

#[inline]
fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[inline]
fn quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);

    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);

    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);

    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut initial = [
        CHACHA_CONSTANTS[0],
        CHACHA_CONSTANTS[1],
        CHACHA_CONSTANTS[2],
        CHACHA_CONSTANTS[3],
        read_u32_le(key, 0),
        read_u32_le(key, 4),
        read_u32_le(key, 8),
        read_u32_le(key, 12),
        read_u32_le(key, 16),
        read_u32_le(key, 20),
        read_u32_le(key, 24),
        read_u32_le(key, 28),
        counter,
        read_u32_le(nonce, 0),
        read_u32_le(nonce, 4),
        read_u32_le(nonce, 8),
    ];

    let mut working = initial;
    for _ in 0..10 {
        quarter_round(&mut working, 0, 4, 8, 12);
        quarter_round(&mut working, 1, 5, 9, 13);
        quarter_round(&mut working, 2, 6, 10, 14);
        quarter_round(&mut working, 3, 7, 11, 15);
        quarter_round(&mut working, 0, 5, 10, 15);
        quarter_round(&mut working, 1, 6, 11, 12);
        quarter_round(&mut working, 2, 7, 8, 13);
        quarter_round(&mut working, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = working[i].wrapping_add(initial[i]).to_le_bytes();
        let base = i * 4;
        out[base..base + 4].copy_from_slice(&word);
    }
    zeroize_u32s(&mut working);
    zeroize_u32s(&mut initial);
    out
}

pub fn chacha20_xor_checked(
    key: &[u8; 32],
    counter: u32,
    nonce: &[u8; 12],
    data: &mut [u8],
) -> Result<(), CryptoError> {
    if data.is_empty() {
        return Ok(());
    }
    let blocks = ((data.len() as u64) - 1) / 64 + 1;
    let last_counter = u64::from(counter) + (blocks - 1);
    if last_counter > u64::from(u32::MAX) {
        return Err(CryptoError::CounterOverflow);
    }
    let mut block_counter = counter;
    for chunk in data.chunks_mut(64) {
        let mut keystream = chacha20_block(key, block_counter, nonce);
        for (byte, ks) in chunk.iter_mut().zip(keystream.iter()) {
            *byte ^= *ks;
        }
        zeroize_bytes(&mut keystream);
        block_counter = block_counter.wrapping_add(1);
    }
    Ok(())
}

pub fn chacha20_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    assert!(
        chacha20_xor_checked(key, counter, nonce, data).is_ok(),
        "chacha20 block counter overflow"
    );
}

struct Poly1305 {
    r: [u64; 5],
    s5: [u64; 4],
    pad: u128,
    h: [u64; 5],
    buf: [u8; 16],
    buf_len: usize,
}

impl Poly1305 {
    fn new(one_time_key: &[u8; 32]) -> Self {
        let mut rb = [0u8; 16];
        rb.copy_from_slice(&one_time_key[0..16]);
        rb[3] &= 15;
        rb[7] &= 15;
        rb[11] &= 15;
        rb[15] &= 15;
        rb[4] &= 252;
        rb[8] &= 252;
        rb[12] &= 252;

        let r_num = u128::from_le_bytes(rb);
        let r0 = (r_num & 0x03ff_ffff) as u64;
        let r1 = ((r_num >> 26) & 0x03ff_ffff) as u64;
        let r2 = ((r_num >> 52) & 0x03ff_ffff) as u64;
        let r3 = ((r_num >> 78) & 0x03ff_ffff) as u64;
        let r4 = ((r_num >> 104) & 0x03ff_ffff) as u64;

        let mut sb = [0u8; 16];
        sb.copy_from_slice(&one_time_key[16..32]);
        let pad = u128::from_le_bytes(sb);

        zeroize_bytes(&mut rb);
        zeroize_bytes(&mut sb);

        Self {
            r: [r0, r1, r2, r3, r4],
            s5: [r1 * 5, r2 * 5, r3 * 5, r4 * 5],
            pad,
            h: [0; 5],
            buf: [0; 16],
            buf_len: 0,
        }
    }

    fn process_block(&mut self, bytes: &[u8], full_block: bool) {
        let mut block = [0u8; 17];
        block[..bytes.len()].copy_from_slice(bytes);
        block[bytes.len()] = 1;

        let mut lo_bytes = [0u8; 16];
        lo_bytes.copy_from_slice(&block[0..16]);
        let lo = u128::from_le_bytes(lo_bytes);
        let hi = if full_block { 1u64 << 24 } else { 0u64 };

        let h0 = self.h[0] + (lo & 0x03ff_ffff) as u64;
        let h1 = self.h[1] + ((lo >> 26) & 0x03ff_ffff) as u64;
        let h2 = self.h[2] + ((lo >> 52) & 0x03ff_ffff) as u64;
        let h3 = self.h[3] + ((lo >> 78) & 0x03ff_ffff) as u64;
        let h4 = self.h[4] + (((lo >> 104) as u64) | hi);

        let [r0, r1, r2, r3, r4] = self.r;
        let [s1, s2, s3, s4] = self.s5;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut carry = d0 >> 26;
        let mut nh0 = d0 & 0x03ff_ffff;
        let d1 = d1 + carry;
        carry = d1 >> 26;
        let mut nh1 = d1 & 0x03ff_ffff;
        let d2 = d2 + carry;
        carry = d2 >> 26;
        let nh2 = d2 & 0x03ff_ffff;
        let d3 = d3 + carry;
        carry = d3 >> 26;
        let nh3 = d3 & 0x03ff_ffff;
        let d4 = d4 + carry;
        carry = d4 >> 26;
        let nh4 = d4 & 0x03ff_ffff;

        nh0 += carry * 5;
        carry = nh0 >> 26;
        nh0 &= 0x03ff_ffff;
        nh1 += carry;

        self.h = [nh0, nh1, nh2, nh3, nh4];
    }

    fn update(&mut self, mut data: &[u8]) {
        if self.buf_len > 0 {
            let take = (16 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 16 {
                let block = self.buf;
                self.buf_len = 0;
                self.process_block(&block, true);
            }
        }

        while data.len() >= 16 {
            self.process_block(&data[..16], true);
            data = &data[16..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn update_pad16(&mut self, len: usize) {
        let rem = len & 15;
        if rem != 0 {
            let zeros = [0u8; 16];
            self.update(&zeros[..16 - rem]);
        }
    }

    fn finish(mut self) -> [u8; 16] {
        if self.buf_len > 0 {
            let len = self.buf_len;
            let block = self.buf;
            self.buf_len = 0;
            self.process_block(&block[..len], false);
        }

        let [mut h0, mut h1, mut h2, mut h3, mut h4] = self.h;

        let mut carry = h1 >> 26;
        h1 &= 0x03ff_ffff;
        h2 += carry;
        carry = h2 >> 26;
        h2 &= 0x03ff_ffff;
        h3 += carry;
        carry = h3 >> 26;
        h3 &= 0x03ff_ffff;
        h4 += carry;
        carry = h4 >> 26;
        h4 &= 0x03ff_ffff;
        h0 += carry * 5;
        carry = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += carry;
        carry = h1 >> 26;
        h1 &= 0x03ff_ffff;
        h2 += carry;
        carry = h2 >> 26;
        h2 &= 0x03ff_ffff;
        h3 += carry;
        carry = h3 >> 26;
        h3 &= 0x03ff_ffff;
        h4 += carry;

        let mut g0 = h0 + 5;
        carry = g0 >> 26;
        g0 &= 0x03ff_ffff;
        let mut g1 = h1 + carry;
        carry = g1 >> 26;
        g1 &= 0x03ff_ffff;
        let mut g2 = h2 + carry;
        carry = g2 >> 26;
        g2 &= 0x03ff_ffff;
        let mut g3 = h3 + carry;
        carry = g3 >> 26;
        g3 &= 0x03ff_ffff;
        let g4 = h4.wrapping_add(carry).wrapping_sub(1 << 26);

        let use_g = core::hint::black_box((g4 >> 63).wrapping_sub(1));
        let keep_h = !use_g;

        h0 = (h0 & keep_h) | (g0 & use_g);
        h1 = (h1 & keep_h) | (g1 & use_g);
        h2 = (h2 & keep_h) | (g2 & use_g);
        h3 = (h3 & keep_h) | (g3 & use_g);
        h4 = (h4 & keep_h) | (g4 & use_g);

        let acc = (h0 as u128)
            .wrapping_add((h1 as u128) << 26)
            .wrapping_add((h2 as u128) << 52)
            .wrapping_add((h3 as u128) << 78)
            .wrapping_add((h4 as u128) << 104);

        let tag = acc.wrapping_add(self.pad).to_le_bytes();
        zeroize_u64s(&mut self.r);
        zeroize_u64s(&mut self.s5);
        zeroize_u64s(&mut self.h);
        zeroize_bytes(&mut self.buf);
        unsafe {
            core::ptr::write_volatile(&mut self.pad, 0);
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        tag
    }
}

pub fn poly1305_mac(one_time_key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let mut mac = Poly1305::new(one_time_key);
    mac.update(msg);
    mac.finish()
}

fn poly1305_aead_tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let mut block0 = chacha20_block(key, 0, nonce);
    let mut otk = [0u8; 32];
    otk.copy_from_slice(&block0[0..32]);
    zeroize_bytes(&mut block0);

    let mut mac = Poly1305::new(&otk);
    zeroize_bytes(&mut otk);
    mac.update(aad);
    mac.update_pad16(aad.len());
    mac.update(ciphertext);
    mac.update_pad16(ciphertext.len());
    mac.update(&(aad.len() as u64).to_le_bytes());
    mac.update(&(ciphertext.len() as u64).to_le_bytes());
    mac.finish()
}

pub fn aead_seal_in_place_checked(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    buffer: &mut [u8],
) -> Result<[u8; 16], CryptoError> {
    chacha20_xor_checked(key, 1, nonce, buffer)?;
    Ok(poly1305_aead_tag(key, nonce, aad, buffer))
}

pub fn aead_seal_in_place(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    buffer: &mut [u8],
) -> [u8; 16] {
    aead_seal_in_place_checked(key, nonce, aad, buffer).expect("chacha20 block counter overflow")
}

pub fn aead_open_in_place(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    buffer: &mut [u8],
    tag: &[u8; 16],
) -> Result<(), CryptoError> {
    if !buffer.is_empty() {
        let blocks = ((buffer.len() as u64) - 1) / 64 + 1;
        if 1u64 + (blocks - 1) > u64::from(u32::MAX) {
            return Err(CryptoError::CounterOverflow);
        }
    }
    let expected = poly1305_aead_tag(key, nonce, aad, buffer);
    if !ct_tag_eq(&expected, tag) {
        return Err(CryptoError::TagMismatch);
    }
    chacha20_xor_checked(key, 1, nonce, buffer)
}

pub trait AeadCipher {
    fn seal_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
    ) -> Result<[u8; TAG_LEN], CryptoError>;

    fn open_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
        tag: &[u8; TAG_LEN],
    ) -> Result<(), CryptoError>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChaCha20Poly1305Cipher;

impl AeadCipher for ChaCha20Poly1305Cipher {
    fn seal_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
    ) -> Result<[u8; TAG_LEN], CryptoError> {
        aead_seal_in_place_checked(key, nonce, aad, buffer)
    }

    fn open_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
        tag: &[u8; TAG_LEN],
    ) -> Result<(), CryptoError> {
        aead_open_in_place(key, nonce, aad, buffer, tag)
    }
}

#[cfg(feature = "std")]
pub struct StdCheckedAead {
    provider: Box<dyn AeadCipher + Send + Sync>,
    provider_name: &'static str,
}

#[cfg(feature = "std")]
impl StdCheckedAead {
    pub fn new() -> Self {
        Self::with_provider("strata-chacha20poly1305", ChaCha20Poly1305Cipher)
    }

    pub fn with_provider<P>(provider_name: &'static str, provider: P) -> Self
    where
        P: AeadCipher + Send + Sync + 'static,
    {
        Self {
            provider: Box::new(provider),
            provider_name,
        }
    }

    pub fn provider_name(&self) -> &'static str {
        self.provider_name
    }
}

#[cfg(feature = "std")]
impl Default for StdCheckedAead {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "std")]
impl AeadCipher for StdCheckedAead {
    fn seal_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
    ) -> Result<[u8; TAG_LEN], CryptoError> {
        self.provider.seal_in_place(key, nonce, aad, buffer)
    }

    fn open_in_place(
        &self,
        key: &[u8; KEY_LEN],
        nonce: &[u8; NONCE_LEN],
        aad: &[u8],
        buffer: &mut [u8],
        tag: &[u8; TAG_LEN],
    ) -> Result<(), CryptoError> {
        self.provider.open_in_place(key, nonce, aad, buffer, tag)
    }
}

#[inline]
fn blake2s_g(v: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(12);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(8);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(7);
}

fn blake2s_compress(h: &mut [u32; 8], block: &[u8; 64], t: u64, last: bool) {
    let mut m = [0u32; 16];
    for (i, word) in m.iter_mut().enumerate() {
        *word = read_u32_le(block, i * 4);
    }

    let mut v = [0u32; 16];
    v[0..8].copy_from_slice(h);
    v[8..16].copy_from_slice(&BLAKE2S_IV);
    v[12] ^= t as u32;
    v[13] ^= (t >> 32) as u32;
    if last {
        v[14] = !v[14];
    }

    for sigma in &BLAKE2S_SIGMA {
        blake2s_g(&mut v, 0, 4, 8, 12, m[sigma[0]], m[sigma[1]]);
        blake2s_g(&mut v, 1, 5, 9, 13, m[sigma[2]], m[sigma[3]]);
        blake2s_g(&mut v, 2, 6, 10, 14, m[sigma[4]], m[sigma[5]]);
        blake2s_g(&mut v, 3, 7, 11, 15, m[sigma[6]], m[sigma[7]]);
        blake2s_g(&mut v, 0, 5, 10, 15, m[sigma[8]], m[sigma[9]]);
        blake2s_g(&mut v, 1, 6, 11, 12, m[sigma[10]], m[sigma[11]]);
        blake2s_g(&mut v, 2, 7, 8, 13, m[sigma[12]], m[sigma[13]]);
        blake2s_g(&mut v, 3, 4, 9, 14, m[sigma[14]], m[sigma[15]]);
    }

    for i in 0..8 {
        h[i] ^= v[i] ^ v[i + 8];
    }
}

pub fn blake2s_256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let key_len = key.len().min(32);
    let mut h = BLAKE2S_IV;
    h[0] ^= 0x0101_0000 ^ ((key_len as u32) << 8) ^ 32u32;

    let mut buf = [0u8; 64];
    let mut buf_len = 0usize;
    let mut total_len = 0u64;

    if key_len > 0 {
        buf[..key_len].copy_from_slice(&key[..key_len]);
        buf_len = 64;
    }

    let mut offset = 0usize;
    while offset < data.len() {
        if buf_len == 64 {
            total_len += 64;
            blake2s_compress(&mut h, &buf, total_len, false);
            buf = [0u8; 64];
            buf_len = 0;
        }
        let take = (64 - buf_len).min(data.len() - offset);
        buf[buf_len..buf_len + take].copy_from_slice(&data[offset..offset + take]);
        buf_len += take;
        offset += take;
    }

    total_len += buf_len as u64;
    blake2s_compress(&mut h, &buf, total_len, true);
    zeroize_bytes(&mut buf);

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    zeroize_u32s(&mut h);
    out
}

pub fn derive_key(psk: &[u8; 32], salt: &[u8; 16], conn_id: u32, domain: &[u8]) -> [u8; 32] {
    let mut info = [0u8; 64];
    let mut pos = 0usize;
    let label = b"strata-v2-kdf:";
    info[pos..pos + label.len()].copy_from_slice(label);
    pos += label.len();
    info[pos..pos + 16].copy_from_slice(salt);
    pos += 16;
    info[pos..pos + 4].copy_from_slice(&conn_id.to_le_bytes());
    pos += 4;
    let domain_len = domain.len().min(info.len() - pos);
    info[pos..pos + domain_len].copy_from_slice(&domain[..domain_len]);
    pos += domain_len;
    blake2s_256(psk, &info[..pos])
}
