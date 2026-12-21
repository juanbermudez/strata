//! RFC 8878 frame and sequence bounds for a single KTX2 level.
//! Only lengths are decoded here. Literal contents, offsets and match copies
//! stay with the streaming decoder after every block has passed preflight.

use super::Ktx2Error::{self, InvalidZstd, LengthMismatch, LevelTooLarge};

const BLOCK_MAX_BYTES: usize = 128 * 1024;

pub(super) fn validate_zstd_bounds(
    mut data: &[u8],
    expected: usize,
    max_bytes: usize,
) -> Result<(), Ktx2Error> {
    if expected > max_bytes {
        return Err(LevelTooLarge);
    }
    let (limit, checksum) = frame_header(&mut data, expected, max_bytes)?;
    let mut tables = Tables::default();
    let mut total = 0usize;
    loop {
        let header = le(&mut data, 3)? as usize;
        let kind = (header >> 1) & 3;
        let size = header >> 3;
        if kind == 3 {
            return Err(InvalidZstd);
        }
        if size > limit {
            return Err(LevelTooLarge);
        }
        let payload = take(&mut data, if kind == 1 { 1 } else { size })?;
        let decoded = if kind == 2 {
            tables.compressed_size(payload, limit, total, expected)?
        } else {
            size
        };
        total = total.checked_add(decoded).ok_or(LevelTooLarge)?;
        if total > max_bytes {
            return Err(LevelTooLarge);
        }
        if total > expected {
            return Err(LengthMismatch);
        }
        if header & 1 != 0 {
            break;
        }
    }
    if total != expected {
        return Err(LengthMismatch);
    }
    if checksum {
        take(&mut data, 4)?;
    }
    if !data.is_empty() {
        return Err(LengthMismatch);
    }
    Ok(())
}

fn take<'a>(data: &mut &'a [u8], len: usize) -> Result<&'a [u8], Ktx2Error> {
    let (head, tail) = data.split_at_checked(len).ok_or(InvalidZstd)?;
    *data = tail;
    Ok(head)
}

fn byte(data: &mut &[u8]) -> Result<u8, Ktx2Error> {
    Ok(take(data, 1)?[0])
}

fn le(data: &mut &[u8], len: usize) -> Result<u64, Ktx2Error> {
    let mut bytes = [0; 8];
    bytes[..len].copy_from_slice(take(data, len)?);
    Ok(u64::from_le_bytes(bytes))
}

/// RFC 8878 §3.1.1.2.4 limits both block sizes to the smaller of the
/// window size and 128 KiB. A single segment uses its content size as window.
fn frame_header(
    data: &mut &[u8],
    expected: usize,
    max_bytes: usize,
) -> Result<(usize, bool), Ktx2Error> {
    if le(data, 4)? != 0xfd2f_b528 {
        return Err(InvalidZstd);
    }
    let descriptor = byte(data)?;
    if descriptor & 0x1b != 0 {
        return Err(InvalidZstd);
    }
    let single = descriptor & 0x20 != 0;
    let window = if single {
        expected
    } else {
        let w = byte(data)?;
        let base = 1u64 << (10 + (w >> 3));
        let extra = (base >> 3)
            .checked_mul(u64::from(w & 7))
            .ok_or(LevelTooLarge)?;
        let size = base.checked_add(extra).ok_or(LevelTooLarge)?;
        if size > max_bytes as u64 {
            return Err(LevelTooLarge);
        }
        size as usize
    };
    let flag = descriptor >> 6;
    if single || flag != 0 {
        let mut declared = le(data, 1 << flag)?;
        if flag == 1 {
            declared = declared.checked_add(256).ok_or(LengthMismatch)?;
        }
        if declared != expected as u64 {
            return Err(LengthMismatch);
        }
    }
    Ok((window.min(BLOCK_MAX_BYTES), descriptor & 4 != 0))
}

fn literals(data: &mut &[u8], limit: usize) -> Result<usize, Ktx2Error> {
    let first = *data.first().ok_or(InvalidZstd)?;
    let kind = first & 3;
    let format = (first >> 2) & 3;
    let (regen, payload) = if kind < 2 {
        let size = match format {
            1 => le(data, 2)? >> 4,
            3 => le(data, 3)? >> 4,
            _ => u64::from(byte(data)? >> 3),
        };
        (size, if kind == 1 { 1 } else { size })
    } else {
        let (len, width) = match format {
            2 => (4, 14),
            3 => (5, 18),
            _ => (3, 10),
        };
        let sizes = le(data, len)? >> 4;
        (sizes & ((1 << width) - 1), sizes >> width)
    };
    if regen > limit as u64 {
        return Err(LevelTooLarge);
    }
    take(data, payload as usize)?;
    Ok(regen as usize)
}

#[derive(Default)]
struct Tables {
    ll: Table,
    of: Table,
    ml: Table,
}

impl Tables {
    fn compressed_size(
        &mut self,
        mut data: &[u8],
        limit: usize,
        total: usize,
        expected: usize,
    ) -> Result<usize, Ktx2Error> {
        let regen = literals(&mut data, limit)?;
        let count = match byte(&mut data)? {
            n @ 0..=127 => usize::from(n),
            255 => 0x7f00usize
                .checked_add(le(&mut data, 2)? as usize)
                .ok_or(InvalidZstd)?,
            n => usize::from(u16::from_be_bytes([n & 127, byte(&mut data)?])),
        };
        if count == 0 {
            return if data.is_empty() {
                Ok(regen)
            } else {
                Err(InvalidZstd)
            };
        }
        let modes = byte(&mut data)?;
        if modes & 3 != 0 {
            return Err(InvalidZstd);
        }
        self.ll.read(&mut data, modes >> 6, &LL)?;
        self.of.read(&mut data, (modes >> 4) & 3, &OF)?;
        self.ml.read(&mut data, (modes >> 2) & 3, &ML)?;

        let mut bits = Bits::reverse_stream(data)?;
        let mut ll = self.ll.initial(&mut bits)?;
        let mut of = self.of.initial(&mut bits)?;
        let mut ml = self.ml.initial(&mut bits)?;
        let mut used = 0usize;
        let mut decoded = regen;
        for remaining in (0..count).rev() {
            bits.back(of.symbol)?;
            let matched = bits.length(ml.symbol, &MATCH_LENGTHS)?;
            let copied = bits.length(ll.symbol, &LITERAL_LENGTHS)?;
            used = used.checked_add(copied).ok_or(InvalidZstd)?;
            if used > regen {
                return Err(InvalidZstd);
            }
            decoded = decoded.checked_add(matched).ok_or(LevelTooLarge)?;
            if decoded > limit {
                return Err(LevelTooLarge);
            }
            if total.checked_add(decoded).ok_or(LevelTooLarge)? > expected {
                return Err(LengthMismatch);
            }
            if remaining != 0 {
                ll = self.ll.advance(ll, &mut bits)?;
                ml = self.ml.advance(ml, &mut bits)?;
                of = self.of.advance(of, &mut bits)?;
            }
        }
        if bits.pos != 0 {
            return Err(InvalidZstd);
        }
        Ok(decoded)
    }
}

/// RFC 8878 tables 16 and 17 give contiguous length ranges. Each range
/// occupies 2^width values, starting at 0 for literals and 3 for matches.
const fn lengths<const N: usize>(mut base: usize, widths: [u8; N]) -> [(usize, u8); N] {
    let mut result = [(0, 0); N];
    let mut i = 0;
    while i < N {
        result[i] = (base, widths[i]);
        base += 1 << widths[i];
        i += 1;
    }
    result
}

const LITERAL_LENGTHS: [(usize, u8); 36] = lengths(
    0,
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10,
        11, 12, 13, 14, 15, 16,
    ],
);

const MATCH_LENGTHS: [(usize, u8); 53] = lengths(
    3,
    [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
    ],
);

/// Distribution headers run forward. The sequence stream runs backward
/// from the high set bit of the final byte. Both encode fields little-endian.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn reverse_stream(data: &'a [u8]) -> Result<Self, Ktx2Error> {
        let (last, rest) = data.split_last().ok_or(InvalidZstd)?;
        let marker = last.checked_ilog2().ok_or(InvalidZstd)? as usize;
        let pos = rest
            .len()
            .checked_mul(8)
            .and_then(|n| n.checked_add(marker))
            .ok_or(InvalidZstd)?;
        Ok(Self { data, pos })
    }

    fn field(&self, width: u8) -> Result<usize, Ktx2Error> {
        if width == 0 {
            return Ok(0);
        }
        let mut data = self.data.get(self.pos / 8..).ok_or(InvalidZstd)?;
        let shift = self.pos % 8;
        let bytes = (shift + usize::from(width)).div_ceil(8);
        let value = le(&mut data, bytes)? >> shift;
        Ok((value & ((1 << width) - 1)) as usize)
    }

    fn forward(&mut self, width: u8) -> Result<usize, Ktx2Error> {
        let value = self.field(width)?;
        self.pos = self.pos.checked_add(width.into()).ok_or(InvalidZstd)?;
        Ok(value)
    }

    fn back(&mut self, width: u8) -> Result<usize, Ktx2Error> {
        self.pos = self.pos.checked_sub(width.into()).ok_or(InvalidZstd)?;
        self.field(width)
    }

    fn length(&mut self, code: u8, ranges: &[(usize, u8)]) -> Result<usize, Ktx2Error> {
        let &(base, width) = ranges.get(usize::from(code)).ok_or(InvalidZstd)?;
        base.checked_add(self.back(width)?).ok_or(InvalidZstd)
    }
}

/// RFC 8878 §3.1.1.3.2.2 predefined normalized counts and per-alphabet limits.
struct Alphabet {
    max_symbol: u8,
    max_log: u8,
    default_log: u8,
    counts: &'static [i16],
}

const LL: Alphabet = Alphabet {
    max_symbol: 35,
    max_log: 9,
    default_log: 6,
    counts: &[
        4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1,
        1, 1, -1, -1, -1, -1,
    ],
};

const OF: Alphabet = Alphabet {
    max_symbol: 31,
    max_log: 8,
    default_log: 5,
    counts: &[
        1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
    ],
};

const ML: Alphabet = Alphabet {
    max_symbol: 52,
    max_log: 9,
    default_log: 6,
    counts: &[
        1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
    ],
};

/// RFC 8878 §4.1.1 uses truncated binary for count + 1. A count of -1
/// reserves one state at the top of the table. Zero starts a run of skips.
fn distribution(data: &mut &[u8], max_log: u8, mut counts: &mut [i16]) -> Result<u8, Ktx2Error> {
    let mut bits = Bits { data, pos: 0 };
    let log = 5 + bits.forward(4)? as u8;
    if log > max_log {
        return Err(InvalidZstd);
    }
    let mut remaining = 1usize << log;
    while remaining != 0 {
        let (count, tail) = counts.split_first_mut().ok_or(InvalidZstd)?;
        counts = tail;
        let width = (remaining + 1).ilog2() as u8;
        let half = 1usize << width;
        let threshold = (half << 1) - (remaining + 2);
        let mut value = bits.forward(width)?;
        if value >= threshold && bits.forward(1)? != 0 {
            value += half - threshold;
        }
        *count = value as i16 - 1;
        remaining = remaining
            .checked_sub(usize::from(count.unsigned_abs()))
            .ok_or(InvalidZstd)?;
        if *count == 0 {
            loop {
                let skip = bits.forward(2)?;
                counts = counts.get_mut(skip..).ok_or(InvalidZstd)?;
                if skip < 3 {
                    break;
                }
            }
        }
    }
    take(data, bits.pos.div_ceil(8))?;
    Ok(log)
}

#[derive(Clone, Copy, Default)]
struct Entry {
    symbol: u8,
    width: u8,
    base: u16,
}

/// An RLE table has a single state with log zero. None means that no
/// sequence in this frame has supplied a table for this alphabet yet.
struct Table {
    log: Option<u8>,
    entries: [Entry; 1 << 9],
}

impl Default for Table {
    fn default() -> Self {
        Self {
            log: None,
            entries: [Entry::default(); 1 << 9],
        }
    }
}

impl Table {
    fn read(&mut self, data: &mut &[u8], mode: u8, alphabet: &Alphabet) -> Result<(), Ktx2Error> {
        match mode {
            0 => self.build(alphabet.default_log, alphabet.counts),
            1 => {
                let symbol = byte(data)?;
                if symbol > alphabet.max_symbol {
                    return Err(InvalidZstd);
                }
                self.entries[0] = Entry {
                    symbol,
                    ..Entry::default()
                };
                self.log = Some(0);
                Ok(())
            }
            2 => {
                let mut counts = [0; 53];
                let counts = &mut counts[..=usize::from(alphabet.max_symbol)];
                let log = distribution(data, alphabet.max_log, counts)?;
                self.build(log, counts)
            }
            3 if self.log.is_some() => Ok(()),
            _ => Err(InvalidZstd),
        }
    }

    /// Spread positive counts by the RFC stride, skipping the reserved
    /// suffix. Each occurrence then owns one contiguous next-state range.
    fn build(&mut self, log: u8, counts: &[i16]) -> Result<(), Ktx2Error> {
        let size = 1usize << log;
        let mut high = size;
        let mut next = [0u16; 53];
        for (symbol, &count) in counts.iter().enumerate() {
            if count == -1 {
                high = high.checked_sub(1).ok_or(InvalidZstd)?;
                self.entries[high].symbol = symbol as u8;
            }
            next[symbol] = count.unsigned_abs();
        }
        let stride = (size >> 1) + (size >> 3) + 3;
        let mut pos = 0;
        for (symbol, &count) in counts.iter().enumerate() {
            for _ in 0..count {
                self.entries[pos].symbol = symbol as u8;
                loop {
                    pos = (pos + stride) & (size - 1);
                    if pos < high {
                        break;
                    }
                }
            }
        }
        for entry in &mut self.entries[..size] {
            let state = &mut next[usize::from(entry.symbol)];
            let bits = state.checked_ilog2().ok_or(InvalidZstd)? as u8;
            entry.width = log.checked_sub(bits).ok_or(InvalidZstd)?;
            entry.base = (*state << entry.width)
                .checked_sub(size as u16)
                .ok_or(InvalidZstd)?;
            *state = state.checked_add(1).ok_or(InvalidZstd)?;
        }
        self.log = Some(log);
        Ok(())
    }

    fn initial(&self, bits: &mut Bits<'_>) -> Result<Entry, Ktx2Error> {
        let index = bits.back(self.log.ok_or(InvalidZstd)?)?;
        Ok(self.entries[index])
    }

    fn advance(&self, entry: Entry, bits: &mut Bits<'_>) -> Result<Entry, Ktx2Error> {
        let index = usize::from(entry.base)
            .checked_add(bits.back(entry.width)?)
            .ok_or(InvalidZstd)?;
        self.entries.get(index).copied().ok_or(InvalidZstd)
    }
}
