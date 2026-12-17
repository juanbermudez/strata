//! Wire v1: explicit little-endian packets with bounds checks on every field.
//!
//! Every packet starts with the same 16-byte header:
//!
//! | Offset | Type  | Field                                              |
//! |-------:|-------|----------------------------------------------------|
//! | 0      | `u8`  | version (`1`)                                      |
//! | 1      | `u8`  | kind (`1` input, `2` bundle, `3` digest, `4` chunk)|
//! | 2      | `u16` | total packet length including this header          |
//! | 4      | `u16` | room                                               |
//! | 6      | `u16` | room epoch (zero for checkpoint chunks)            |
//! | 8      | `u64` | tick (head, base, reported or checkpoint tick)     |
//!
//! Decoders reject unknown versions and kinds, length mismatches, trailing
//! bytes, nonzero reserved bytes, out-of-range seats and the `-128` axis value
//! before producing a value. Encoders apply the same validation, so a value
//! that encodes always decodes back to itself.

use alloc::vec::Vec;
use core::num::NonZeroU32;
use strata_core::{ControlBasis, InputCmd, Vec2, Vec3};

/// Wire format version carried in byte 0 of every packet.
pub const WIRE_VERSION: u8 = 1;
/// Common header length shared by all packet kinds.
pub const HEADER_LEN: usize = 16;
/// Largest UDP payload a STRATA endpoint emits.
pub const MAX_DATAGRAM_LEN: usize = 1200;
/// Inner payload budget after a 40-byte protected transport envelope.
pub const MAX_INNER_LEN: usize = 1160;
/// Largest seat count a single room or session may address.
pub const MAX_SEATS: u16 = 1024;
/// Largest number of samples one redundant input datagram may carry.
pub const MAX_REDUNDANCY: usize = 4;
/// Default number of samples (`t`, `t-1`, `t-2`) per input datagram.
pub const DEFAULT_REDUNDANCY: u8 = 3;
/// Fixed prefix of an input datagram before its samples.
pub const INPUT_PREFIX_LEN: usize = 24;
/// Fixed prefix of a bundle part before its records.
pub const BUNDLE_PREFIX_LEN: usize = 24;
/// Encoded size of one bundle record.
pub const BUNDLE_RECORD_LEN: usize = 12;
/// Records that fit one bundle part inside [`MAX_INNER_LEN`].
pub const MAX_RECORDS_PER_PART: usize = (MAX_INNER_LEN - BUNDLE_PREFIX_LEN) / BUNDLE_RECORD_LEN;
/// Largest tick span one bundle may cover.
pub const MAX_BUNDLE_SPAN: u8 = 4;
/// Largest part count of one bundle publication.
pub const MAX_BUNDLE_PARTS: u8 = 64;
/// Encoded size of a digest vote.
pub const DIGEST_LEN: usize = 32;
/// Fixed prefix of a checkpoint chunk before its payload.
pub const CHUNK_PREFIX_LEN: usize = 32;
/// Payload bytes carried by every non-final checkpoint chunk.
pub const CHECKPOINT_CHUNK_BYTES: usize = 1096;
/// Largest checkpoint a joiner will accept.
pub const MAX_CHECKPOINT_BYTES: usize = 16 * 1024 * 1024;

const _: () = assert!(MAX_RECORDS_PER_PART == 94);
const _: () =
    assert!(BUNDLE_PREFIX_LEN + MAX_RECORDS_PER_PART * BUNDLE_RECORD_LEN <= MAX_INNER_LEN);
const _: () = assert!(CHUNK_PREFIX_LEN + CHECKPOINT_CHUNK_BYTES <= MAX_INNER_LEN);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireError {
    /// Fewer bytes than the header or declared length requires.
    Truncated,
    /// The declared length differs from the bytes supplied.
    LengthMismatch {
        declared: usize,
        actual: usize,
    },
    /// The output buffer cannot hold the encoded packet.
    BufferTooSmall {
        needed: usize,
    },
    BadVersion(u8),
    BadKind(u8),
    /// A reserved byte or padding slot was not zero.
    ReservedNonZero,
    /// A generation of zero was encoded.
    ZeroGeneration,
    /// An axis byte held `-128`, which has no symmetric counterpart.
    AxisRange,
    /// A seat index was at or above the addressable seat count.
    SeatOutOfRange(u16),
    /// Input sample count outside `1..=4`.
    BadCount(u8),
    /// A sample would land on tick zero or before it.
    TickUnderflow,
    /// A tick computation overflowed `u64`.
    TickOverflow,
    /// Bundle span outside `1..=MAX_BUNDLE_SPAN`.
    BadSpan(u8),
    /// Bundle part numbering is inconsistent with its record total.
    BadParts,
    /// Bundle records are not strictly ordered by `(tick_delta, seat)`.
    RecordOrder,
    /// A record names a tick outside the bundle span.
    RecordTick,
    /// Unknown bundle record operation byte.
    BadOp(u8),
    /// More records than a part or a span can hold.
    TooManyRecords,
    /// Checkpoint chunk index, count or payload size is invalid.
    BadChunk,
    /// A non-finite control axis or unsupported control field.
    UnsupportedInput,
}

/// Packet discriminator stored in header byte 1.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PacketKind {
    Input = 1,
    Bundle = 2,
    Digest = 3,
    CheckpointChunk = 4,
}

impl PacketKind {
    pub fn from_u8(raw: u8) -> Result<Self, WireError> {
        match raw {
            1 => Ok(Self::Input),
            2 => Ok(Self::Bundle),
            3 => Ok(Self::Digest),
            4 => Ok(Self::CheckpointChunk),
            other => Err(WireError::BadKind(other)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RoomId(pub u16);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RoomEpoch(pub u16);

/// Seat index inside a room. Valid values are `< max_seats <= 1024`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SeatId(pub u16);

impl SeatId {
    /// Returns the seat when `raw < max_seats` and `max_seats <= MAX_SEATS`.
    pub fn checked(raw: u16, max_seats: u16) -> Result<Self, WireError> {
        if raw < max_seats && max_seats <= MAX_SEATS {
            Ok(Self(raw))
        } else {
            Err(WireError::SeatOutOfRange(raw))
        }
    }

    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

/// Lease generation of a seat. Zero is never a valid generation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Generation(pub NonZeroU32);

impl Generation {
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    pub fn new(raw: u32) -> Option<Self> {
        NonZeroU32::new(raw).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }

    /// The next lease generation, or `None` once the epoch is exhausted.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// Simulation tick. Tick zero is the starting checkpoint; inputs begin at 1.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Tick(pub u64);

/// Canonical post-tick state digest.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct StateHash(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SeatKey {
    pub seat: SeatId,
    pub generation: Generation,
}

/// Eight-byte control sample.
///
/// | Offset | Type      | Field                                         |
/// |-------:|-----------|-----------------------------------------------|
/// | 0      | `u16`     | held buttons, bit `i` = action `i`            |
/// | 2      | `[i8; 4]` | axes in units of 1/127 (`-128` is rejected)   |
/// | 6      | `u16`     | wrapping change counter                       |
///
/// `sequence` increments when the sampled control state changes, so a
/// repeated sample is byte-identical to its predecessor and repeat-last
/// prediction is exact during silence.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct CompactInput8B {
    pub buttons: u16,
    pub axes: [i8; 4],
    pub sequence: u16,
}

/// Axis lane carrying the [`ControlBasis`] in the [`InputCmd`] profile.
pub const BASIS_AXIS: usize = 3;

impl CompactInput8B {
    pub const NEUTRAL: Self = Self {
        buttons: 0,
        axes: [0; 4],
        sequence: 0,
    };

    pub fn to_bytes(&self) -> [u8; 8] {
        let b = self.buttons.to_le_bytes();
        let s = self.sequence.to_le_bytes();
        [
            b[0],
            b[1],
            self.axes[0] as u8,
            self.axes[1] as u8,
            self.axes[2] as u8,
            self.axes[3] as u8,
            s[0],
            s[1],
        ]
    }

    pub fn from_bytes(bytes: [u8; 8]) -> Self {
        Self {
            buttons: u16::from_le_bytes([bytes[0], bytes[1]]),
            axes: [
                bytes[2] as i8,
                bytes[3] as i8,
                bytes[4] as i8,
                bytes[5] as i8,
            ],
            sequence: u16::from_le_bytes([bytes[6], bytes[7]]),
        }
    }

    /// True when every axis is representable on the wire.
    pub fn is_wire_valid(&self) -> bool {
        self.axes.iter().all(|&a| a != i8::MIN)
    }

    /// Packs an [`InputCmd`] into the compact profile.
    ///
    /// Axes are clamped to `[-1, 1]` and rounded to the nearest 1/127 with
    /// ties away from zero. Held buttons map to bits 0..16; the basis goes in
    /// lane [`BASIS_AXIS`] (0 = screen, 1 = heading). Wider masks, pointers
    /// and non-finite axes are rejected rather than silently dropped. Press
    /// edges are derived from held transitions by [`Self::to_input_cmd`].
    pub fn from_input_cmd(cmd: &InputCmd, sequence: u16) -> Result<Self, WireError> {
        if cmd.held > u64::from(u16::MAX)
            || cmd.pressed & !cmd.held != 0
            || cmd.pointer.x != 0.0
            || cmd.pointer.y != 0.0
        {
            return Err(WireError::UnsupportedInput);
        }
        let x = quantize_axis(cmd.axes.x)?;
        let y = quantize_axis(cmd.axes.y)?;
        let z = quantize_axis(cmd.axes.z)?;
        let basis = match cmd.basis {
            ControlBasis::Screen => 0,
            ControlBasis::Heading => 1,
        };
        Ok(Self {
            buttons: cmd.held as u16,
            axes: [x, y, z, basis],
            sequence,
        })
    }

    /// Expands the sample into an [`InputCmd`]. `previous_buttons` is the
    /// held mask of the prior tick; newly set bits become press edges.
    pub fn to_input_cmd(&self, previous_buttons: u16) -> InputCmd {
        InputCmd {
            axes: Vec3::new(
                dequantize_axis(self.axes[0]),
                dequantize_axis(self.axes[1]),
                dequantize_axis(self.axes[2]),
            ),
            basis: if self.axes[BASIS_AXIS] == 1 {
                ControlBasis::Heading
            } else {
                ControlBasis::Screen
            },
            pointer: Vec2::default(),
            pressed: u64::from(self.buttons & !previous_buttons),
            held: u64::from(self.buttons),
        }
    }
}

fn quantize_axis(value: f32) -> Result<i8, WireError> {
    if !value.is_finite() {
        return Err(WireError::UnsupportedInput);
    }
    let scaled = value.clamp(-1.0, 1.0) * 127.0;
    // `as` truncates toward zero, so adding 0.5 rounds ties away from zero.
    let magnitude = (if scaled < 0.0 { -scaled } else { scaled } + 0.5) as i32;
    let q = if scaled < 0.0 { -magnitude } else { magnitude };
    Ok(q.clamp(-127, 127) as i8)
}

fn dequantize_axis(q: i8) -> f32 {
    f32::from(q) / 127.0
}

/// Decoded common header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WireHeader {
    pub kind: PacketKind,
    pub len: usize,
    pub room: RoomId,
    pub epoch: RoomEpoch,
    pub tick: Tick,
}

/// Validates the common header and that `bytes` is exactly one packet.
pub fn peek_header(bytes: &[u8]) -> Result<WireHeader, WireError> {
    if bytes.len() < HEADER_LEN {
        return Err(WireError::Truncated);
    }
    if bytes[0] != WIRE_VERSION {
        return Err(WireError::BadVersion(bytes[0]));
    }
    let kind = PacketKind::from_u8(bytes[1])?;
    let len = usize::from(read_u16(bytes, 2));
    if len < HEADER_LEN || len > bytes.len() {
        return Err(WireError::Truncated);
    }
    if len != bytes.len() {
        return Err(WireError::LengthMismatch {
            declared: len,
            actual: bytes.len(),
        });
    }
    Ok(WireHeader {
        kind,
        len,
        room: RoomId(read_u16(bytes, 4)),
        epoch: RoomEpoch(read_u16(bytes, 6)),
        tick: Tick(read_u64(bytes, 8)),
    })
}

fn expect_kind(bytes: &[u8], kind: PacketKind) -> Result<WireHeader, WireError> {
    let header = peek_header(bytes)?;
    if header.kind != kind {
        return Err(WireError::BadKind(header.kind as u8));
    }
    Ok(header)
}

fn write_header(
    out: &mut [u8],
    kind: PacketKind,
    len: usize,
    room: RoomId,
    epoch: RoomEpoch,
    tick: Tick,
) {
    out[0] = WIRE_VERSION;
    out[1] = kind as u8;
    write_u16(out, 2, len as u16);
    write_u16(out, 4, room.0);
    write_u16(out, 6, epoch.0);
    write_u64(out, 8, tick.0);
}

fn check_out(out: &[u8], needed: usize) -> Result<(), WireError> {
    if out.len() < needed {
        Err(WireError::BufferTooSmall { needed })
    } else {
        Ok(())
    }
}

fn read_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn read_u64(b: &[u8], at: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(raw)
}

fn read_8(b: &[u8], at: usize) -> [u8; 8] {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&b[at..at + 8]);
    raw
}

fn write_u16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn write_u32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_u64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn check_seat(raw: u16) -> Result<SeatId, WireError> {
    SeatId::checked(raw, MAX_SEATS)
}

fn decode_generation(raw: u32) -> Result<Generation, WireError> {
    Generation::new(raw).ok_or(WireError::ZeroGeneration)
}

fn decode_sample(raw: [u8; 8]) -> Result<CompactInput8B, WireError> {
    let sample = CompactInput8B::from_bytes(raw);
    if sample.is_wire_valid() {
        Ok(sample)
    } else {
        Err(WireError::AxisRange)
    }
}

// ---------------------------------------------------------------------------
// Kind 1: redundant input datagram
// ---------------------------------------------------------------------------

/// Redundant input datagram, kind 1, `24 + 8 * count` bytes.
///
/// | Offset | Type  | Field                                   |
/// |-------:|-------|-----------------------------------------|
/// | 0..16  |       | common header, tick = `head_tick`       |
/// | 16     | `u16` | seat                                    |
/// | 18     | `u8`  | sample count, `1..=4`                   |
/// | 19     | `u8`  | reserved zero                           |
/// | 20     | `u32` | seat generation, nonzero                |
/// | 24     |       | `count` samples; slot `i` is `head - i` |
///
/// Sending each sample at `t`, `t+1` and `t+2` (count 3) lets the receiver
/// lose any two consecutive datagrams without missing an input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RedundantInputDatagram {
    pub version: u8,
    pub count: u8,
    pub room: RoomId,
    pub epoch: RoomEpoch,
    pub seat: SeatKey,
    pub head_tick: Tick,
    /// `samples[i]` is the sample for `head_tick - i`; slots at or beyond
    /// `count` are zero.
    pub samples: [CompactInput8B; MAX_REDUNDANCY],
}

impl RedundantInputDatagram {
    /// Builds a datagram whose `samples[0]` belongs to `head_tick`.
    pub fn new(
        room: RoomId,
        epoch: RoomEpoch,
        seat: SeatKey,
        head_tick: Tick,
        newest_first: &[CompactInput8B],
    ) -> Result<Self, WireError> {
        let count = u8::try_from(newest_first.len()).map_err(|_| WireError::BadCount(u8::MAX))?;
        let mut samples = [CompactInput8B::NEUTRAL; MAX_REDUNDANCY];
        if newest_first.len() <= MAX_REDUNDANCY {
            samples[..newest_first.len()].copy_from_slice(newest_first);
        }
        let datagram = Self {
            version: WIRE_VERSION,
            count,
            room,
            epoch,
            seat,
            head_tick,
            samples,
        };
        datagram.validate()?;
        Ok(datagram)
    }

    pub fn encoded_len(&self) -> usize {
        INPUT_PREFIX_LEN + 8 * usize::from(self.count)
    }

    /// The `(tick, sample)` pairs carried, newest first.
    pub fn samples(&self) -> impl Iterator<Item = (Tick, CompactInput8B)> + '_ {
        let head = self.head_tick.0;
        self.samples[..usize::from(self.count)]
            .iter()
            .enumerate()
            .map(move |(i, s)| (Tick(head - i as u64), *s))
    }

    fn validate(&self) -> Result<(), WireError> {
        if self.version != WIRE_VERSION {
            return Err(WireError::BadVersion(self.version));
        }
        if self.count == 0 || usize::from(self.count) > MAX_REDUNDANCY {
            return Err(WireError::BadCount(self.count));
        }
        if self.head_tick.0 < u64::from(self.count) {
            return Err(WireError::TickUnderflow);
        }
        check_seat(self.seat.seat.0)?;
        let used = usize::from(self.count);
        if !self.samples[..used]
            .iter()
            .all(CompactInput8B::is_wire_valid)
        {
            return Err(WireError::AxisRange);
        }
        if self.samples[used..]
            .iter()
            .any(|s| *s != CompactInput8B::NEUTRAL)
        {
            return Err(WireError::ReservedNonZero);
        }
        Ok(())
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireError> {
        self.validate()?;
        let len = self.encoded_len();
        check_out(out, len)?;
        write_header(
            out,
            PacketKind::Input,
            len,
            self.room,
            self.epoch,
            self.head_tick,
        );
        write_u16(out, 16, self.seat.seat.0);
        out[18] = self.count;
        out[19] = 0;
        write_u32(out, 20, self.seat.generation.get());
        for (i, sample) in self.samples[..usize::from(self.count)].iter().enumerate() {
            let at = INPUT_PREFIX_LEN + 8 * i;
            out[at..at + 8].copy_from_slice(&sample.to_bytes());
        }
        Ok(len)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let header = expect_kind(bytes, PacketKind::Input)?;
        if bytes.len() < INPUT_PREFIX_LEN {
            return Err(WireError::Truncated);
        }
        let count = bytes[18];
        if count == 0 || usize::from(count) > MAX_REDUNDANCY {
            return Err(WireError::BadCount(count));
        }
        let expected = INPUT_PREFIX_LEN + 8 * usize::from(count);
        if header.len != expected {
            return Err(WireError::LengthMismatch {
                declared: header.len,
                actual: expected,
            });
        }
        if bytes[19] != 0 {
            return Err(WireError::ReservedNonZero);
        }
        let seat = SeatKey {
            seat: check_seat(read_u16(bytes, 16))?,
            generation: decode_generation(read_u32(bytes, 20))?,
        };
        let mut samples = [CompactInput8B::NEUTRAL; MAX_REDUNDANCY];
        for (i, slot) in samples[..usize::from(count)].iter_mut().enumerate() {
            *slot = decode_sample(read_8(bytes, INPUT_PREFIX_LEN + 8 * i))?;
        }
        let datagram = Self {
            version: WIRE_VERSION,
            count,
            room: header.room,
            epoch: header.epoch,
            seat,
            head_tick: header.tick,
            samples,
        };
        datagram.validate()?;
        Ok(datagram)
    }
}

// ---------------------------------------------------------------------------
// Kind 2: room bundle
// ---------------------------------------------------------------------------

/// Operation carried by one bundle record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordOp {
    /// Op 1: the seat's sample changed to this value at the record tick.
    Sample(CompactInput8B),
    /// Op 2: the seat becomes active at the record tick with neutral input.
    Enter(Generation),
    /// Op 3: the seat is vacated before the record tick advances.
    Leave(Generation),
}

/// One 12-byte seat record: `seat u16`, `tick_delta u8`, `op u8`, payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoomBundleRecord {
    pub seat: SeatId,
    pub tick_delta: u8,
    pub op: RecordOp,
}

impl RoomBundleRecord {
    pub fn encode_into(&self, out: &mut [u8]) {
        write_u16(out, 0, self.seat.0);
        out[2] = self.tick_delta;
        match self.op {
            RecordOp::Sample(sample) => {
                out[3] = 1;
                out[4..12].copy_from_slice(&sample.to_bytes());
            }
            RecordOp::Enter(generation) | RecordOp::Leave(generation) => {
                out[3] = if matches!(self.op, RecordOp::Enter(_)) {
                    2
                } else {
                    3
                };
                write_u32(out, 4, generation.get());
                write_u32(out, 8, 0);
            }
        }
    }

    pub fn decode_from(bytes: &[u8]) -> Result<Self, WireError> {
        let seat = check_seat(read_u16(bytes, 0))?;
        let tick_delta = bytes[2];
        let op = match bytes[3] {
            1 => RecordOp::Sample(decode_sample(read_8(bytes, 4))?),
            2 | 3 => {
                if read_u32(bytes, 8) != 0 {
                    return Err(WireError::ReservedNonZero);
                }
                let generation = decode_generation(read_u32(bytes, 4))?;
                if bytes[3] == 2 {
                    RecordOp::Enter(generation)
                } else {
                    RecordOp::Leave(generation)
                }
            }
            other => return Err(WireError::BadOp(other)),
        };
        Ok(Self {
            seat,
            tick_delta,
            op,
        })
    }

    fn validate(&self) -> Result<(), WireError> {
        check_seat(self.seat.0)?;
        if let RecordOp::Sample(sample) = self.op {
            if !sample.is_wire_valid() {
                return Err(WireError::AxisRange);
            }
        }
        Ok(())
    }

    fn order_key(&self) -> (u8, u16) {
        (self.tick_delta, self.seat.0)
    }
}

/// Header fields of one bundle part.
///
/// | Offset | Type  | Field                               |
/// |-------:|-------|-------------------------------------|
/// | 0..16  |       | common header, tick = `base_tick`   |
/// | 16     | `u16` | records in this part                |
/// | 18     | `u8`  | tick span, `1..=MAX_BUNDLE_SPAN`    |
/// | 19     | `u8`  | part index                          |
/// | 20     | `u8`  | part count                          |
/// | 21     | `u8`  | reserved zero                       |
/// | 22     | `u16` | records across all parts            |
/// | 24     |       | records, 12 bytes each              |
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BundleHeader {
    pub room: RoomId,
    pub epoch: RoomEpoch,
    pub base_tick: Tick,
    pub tick_count: u8,
    pub part: u8,
    pub parts: u8,
    pub record_count: u16,
    pub total_records: u16,
}

/// Number of parts a publication of `total` records occupies.
pub fn bundle_parts_for(total: usize) -> usize {
    total.div_ceil(MAX_RECORDS_PER_PART).max(1)
}

impl BundleHeader {
    fn validate(&self) -> Result<(), WireError> {
        if self.tick_count == 0 || self.tick_count > MAX_BUNDLE_SPAN {
            return Err(WireError::BadSpan(self.tick_count));
        }
        if self.base_tick.0 == 0 {
            return Err(WireError::TickUnderflow);
        }
        if self
            .base_tick
            .0
            .checked_add(u64::from(self.tick_count))
            .is_none()
        {
            return Err(WireError::TickOverflow);
        }
        let total = usize::from(self.total_records);
        if total > usize::from(self.tick_count) * usize::from(MAX_SEATS) {
            return Err(WireError::TooManyRecords);
        }
        if usize::from(self.record_count) > MAX_RECORDS_PER_PART {
            return Err(WireError::TooManyRecords);
        }
        let parts = bundle_parts_for(total);
        if parts > usize::from(MAX_BUNDLE_PARTS)
            || usize::from(self.parts) != parts
            || self.part >= self.parts
        {
            return Err(WireError::BadParts);
        }
        let before = usize::from(self.part) * MAX_RECORDS_PER_PART;
        let expected = (total - before.min(total)).min(MAX_RECORDS_PER_PART);
        if usize::from(self.record_count) != expected {
            return Err(WireError::BadParts);
        }
        Ok(())
    }

    pub fn encoded_len(&self) -> usize {
        BUNDLE_PREFIX_LEN + BUNDLE_RECORD_LEN * usize::from(self.record_count)
    }

    fn encode_prefix(&self, out: &mut [u8]) {
        write_header(
            out,
            PacketKind::Bundle,
            self.encoded_len(),
            self.room,
            self.epoch,
            self.base_tick,
        );
        write_u16(out, 16, self.record_count);
        out[18] = self.tick_count;
        out[19] = self.part;
        out[20] = self.parts;
        out[21] = 0;
        write_u16(out, 22, self.total_records);
    }
}

fn check_record_run(records: &[RoomBundleRecord], span: u8) -> Result<(), WireError> {
    let mut previous: Option<(u8, u16)> = None;
    for record in records {
        record.validate()?;
        if record.tick_delta >= span {
            return Err(WireError::RecordTick);
        }
        let key = record.order_key();
        if previous.is_some_and(|p| p >= key) {
            return Err(WireError::RecordOrder);
        }
        previous = Some(key);
    }
    Ok(())
}

/// Encodes a whole publication as consecutive bundle parts without
/// allocating. Records must be sorted by `(tick_delta, seat)`. Each part is a
/// self-contained datagram; walk them with [`split_datagrams`].
pub fn encode_bundle_parts(
    out: &mut [u8],
    room: RoomId,
    epoch: RoomEpoch,
    base_tick: Tick,
    tick_count: u8,
    records: &[RoomBundleRecord],
) -> Result<usize, WireError> {
    let total = u16::try_from(records.len()).map_err(|_| WireError::TooManyRecords)?;
    let parts = bundle_parts_for(records.len());
    if parts > usize::from(MAX_BUNDLE_PARTS) {
        return Err(WireError::TooManyRecords);
    }
    let needed = parts * BUNDLE_PREFIX_LEN + records.len() * BUNDLE_RECORD_LEN;
    check_out(out, needed)?;
    check_record_run(records, tick_count)?;
    let mut cursor = 0;
    for part in 0..parts {
        let start = part * MAX_RECORDS_PER_PART;
        let end = (start + MAX_RECORDS_PER_PART).min(records.len());
        let header = BundleHeader {
            room,
            epoch,
            base_tick,
            tick_count,
            part: part as u8,
            parts: parts as u8,
            record_count: (end - start) as u16,
            total_records: total,
        };
        header.validate()?;
        let len = header.encoded_len();
        let dst = &mut out[cursor..cursor + len];
        header.encode_prefix(dst);
        for (i, record) in records[start..end].iter().enumerate() {
            let at = BUNDLE_PREFIX_LEN + i * BUNDLE_RECORD_LEN;
            record.encode_into(&mut dst[at..at + BUNDLE_RECORD_LEN]);
        }
        cursor += len;
    }
    Ok(cursor)
}

/// Iterates the datagrams of a concatenated publication using each header's
/// length field. Yields `Err` once and stops on a malformed boundary.
pub fn split_datagrams(bytes: &[u8]) -> DatagramIter<'_> {
    DatagramIter { rest: bytes }
}

pub struct DatagramIter<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for DatagramIter<'a> {
    type Item = Result<&'a [u8], WireError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        if self.rest.len() < HEADER_LEN {
            self.rest = &[];
            return Some(Err(WireError::Truncated));
        }
        let len = usize::from(read_u16(self.rest, 2));
        if len < HEADER_LEN || len > self.rest.len() {
            self.rest = &[];
            return Some(Err(WireError::Truncated));
        }
        let (head, tail) = self.rest.split_at(len);
        self.rest = tail;
        Some(Ok(head))
    }
}

/// One decoded bundle part.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoomBundlePacket {
    pub room: RoomId,
    pub epoch: RoomEpoch,
    pub base_tick: Tick,
    pub tick_count: u8,
    pub part: u8,
    pub parts: u8,
    pub total_records: u16,
    pub records: Vec<RoomBundleRecord>,
}

impl RoomBundlePacket {
    /// A complete single-part bundle.
    pub fn single(
        room: RoomId,
        epoch: RoomEpoch,
        base_tick: Tick,
        tick_count: u8,
        records: Vec<RoomBundleRecord>,
    ) -> Result<Self, WireError> {
        let total = u16::try_from(records.len()).map_err(|_| WireError::TooManyRecords)?;
        let packet = Self {
            room,
            epoch,
            base_tick,
            tick_count,
            part: 0,
            parts: 1,
            total_records: total,
            records,
        };
        packet.header()?.validate()?;
        Ok(packet)
    }

    fn header(&self) -> Result<BundleHeader, WireError> {
        Ok(BundleHeader {
            room: self.room,
            epoch: self.epoch,
            base_tick: self.base_tick,
            tick_count: self.tick_count,
            part: self.part,
            parts: self.parts,
            record_count: u16::try_from(self.records.len())
                .map_err(|_| WireError::TooManyRecords)?,
            total_records: self.total_records,
        })
    }

    pub fn last_tick(&self) -> Tick {
        Tick(self.base_tick.0 + u64::from(self.tick_count) - 1)
    }

    pub fn encoded_len(&self) -> usize {
        BUNDLE_PREFIX_LEN + BUNDLE_RECORD_LEN * self.records.len()
    }

    /// Re-checks header consistency and record order of a hand-built packet.
    pub fn validate(&self) -> Result<(), WireError> {
        self.header()?.validate()?;
        check_record_run(&self.records, self.tick_count)
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireError> {
        let header = self.header()?;
        self.validate()?;
        let len = header.encoded_len();
        check_out(out, len)?;
        header.encode_prefix(out);
        for (i, record) in self.records.iter().enumerate() {
            let at = BUNDLE_PREFIX_LEN + i * BUNDLE_RECORD_LEN;
            record.encode_into(&mut out[at..at + BUNDLE_RECORD_LEN]);
        }
        Ok(len)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let wire = expect_kind(bytes, PacketKind::Bundle)?;
        if bytes.len() < BUNDLE_PREFIX_LEN {
            return Err(WireError::Truncated);
        }
        if bytes[21] != 0 {
            return Err(WireError::ReservedNonZero);
        }
        let header = BundleHeader {
            room: wire.room,
            epoch: wire.epoch,
            base_tick: wire.tick,
            record_count: read_u16(bytes, 16),
            tick_count: bytes[18],
            part: bytes[19],
            parts: bytes[20],
            total_records: read_u16(bytes, 22),
        };
        header.validate()?;
        if header.encoded_len() != wire.len {
            return Err(WireError::LengthMismatch {
                declared: wire.len,
                actual: header.encoded_len(),
            });
        }
        let mut records = Vec::with_capacity(usize::from(header.record_count));
        for i in 0..usize::from(header.record_count) {
            let at = BUNDLE_PREFIX_LEN + i * BUNDLE_RECORD_LEN;
            records.push(RoomBundleRecord::decode_from(
                &bytes[at..at + BUNDLE_RECORD_LEN],
            )?);
        }
        check_record_run(&records, header.tick_count)?;
        Ok(Self {
            room: header.room,
            epoch: header.epoch,
            base_tick: header.base_tick,
            tick_count: header.tick_count,
            part: header.part,
            parts: header.parts,
            total_records: header.total_records,
            records,
        })
    }
}

// ---------------------------------------------------------------------------
// Kind 3: digest vote
// ---------------------------------------------------------------------------

/// Post-tick state digest report, kind 3, 32 bytes.
///
/// `16:seat u16`, `18:zero u16`, `20:generation u32`, `24:state_hash u64`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TickDigestVote {
    pub room: RoomId,
    pub epoch: RoomEpoch,
    pub seat: SeatKey,
    pub tick: Tick,
    pub state_hash: StateHash,
}

impl TickDigestVote {
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireError> {
        check_seat(self.seat.seat.0)?;
        check_out(out, DIGEST_LEN)?;
        write_header(
            out,
            PacketKind::Digest,
            DIGEST_LEN,
            self.room,
            self.epoch,
            self.tick,
        );
        write_u16(out, 16, self.seat.seat.0);
        write_u16(out, 18, 0);
        write_u32(out, 20, self.seat.generation.get());
        write_u64(out, 24, self.state_hash.0);
        Ok(DIGEST_LEN)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let header = expect_kind(bytes, PacketKind::Digest)?;
        if header.len != DIGEST_LEN {
            return Err(WireError::LengthMismatch {
                declared: header.len,
                actual: DIGEST_LEN,
            });
        }
        if read_u16(bytes, 18) != 0 {
            return Err(WireError::ReservedNonZero);
        }
        Ok(Self {
            room: header.room,
            epoch: header.epoch,
            seat: SeatKey {
                seat: check_seat(read_u16(bytes, 16))?,
                generation: decode_generation(read_u32(bytes, 20))?,
            },
            tick: header.tick,
            state_hash: StateHash(read_u64(bytes, 24)),
        })
    }
}

// ---------------------------------------------------------------------------
// Kind 4: checkpoint chunk
// ---------------------------------------------------------------------------

/// Late-join checkpoint slice, kind 4, `32 + payload.len()` bytes.
///
/// `16:state_hash u64`, `24:chunk_index u16`, `26:total_chunks u16`,
/// `28:payload_len u16`, `30:zero u16`, `32:payload`. The header epoch is
/// zero. Non-final chunks carry exactly [`CHECKPOINT_CHUNK_BYTES`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CheckpointChunk {
    pub room: RoomId,
    pub tick: Tick,
    pub state_hash: StateHash,
    pub chunk_index: u16,
    pub total_chunks: u16,
    pub payload: Vec<u8>,
}

impl CheckpointChunk {
    fn validate(&self) -> Result<(), WireError> {
        let full = usize::from(self.chunk_index) + 1 < usize::from(self.total_chunks);
        if self.total_chunks == 0
            || self.chunk_index >= self.total_chunks
            || self.payload.is_empty()
            || self.payload.len() > CHECKPOINT_CHUNK_BYTES
            || (full && self.payload.len() != CHECKPOINT_CHUNK_BYTES)
            || usize::from(self.total_chunks)
                > MAX_CHECKPOINT_BYTES.div_ceil(CHECKPOINT_CHUNK_BYTES)
        {
            return Err(WireError::BadChunk);
        }
        Ok(())
    }

    pub fn encoded_len(&self) -> usize {
        CHUNK_PREFIX_LEN + self.payload.len()
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, WireError> {
        self.validate()?;
        let len = self.encoded_len();
        check_out(out, len)?;
        write_header(
            out,
            PacketKind::CheckpointChunk,
            len,
            self.room,
            RoomEpoch(0),
            self.tick,
        );
        write_u64(out, 16, self.state_hash.0);
        write_u16(out, 24, self.chunk_index);
        write_u16(out, 26, self.total_chunks);
        write_u16(out, 28, self.payload.len() as u16);
        write_u16(out, 30, 0);
        out[CHUNK_PREFIX_LEN..len].copy_from_slice(&self.payload);
        Ok(len)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let header = expect_kind(bytes, PacketKind::CheckpointChunk)?;
        if bytes.len() < CHUNK_PREFIX_LEN {
            return Err(WireError::Truncated);
        }
        if header.epoch.0 != 0 || read_u16(bytes, 30) != 0 {
            return Err(WireError::ReservedNonZero);
        }
        let payload_len = usize::from(read_u16(bytes, 28));
        if CHUNK_PREFIX_LEN + payload_len != header.len {
            return Err(WireError::LengthMismatch {
                declared: header.len,
                actual: CHUNK_PREFIX_LEN + payload_len,
            });
        }
        let chunk = Self {
            room: header.room,
            tick: header.tick,
            state_hash: StateHash(read_u64(bytes, 16)),
            chunk_index: read_u16(bytes, 24),
            total_chunks: read_u16(bytes, 26),
            payload: bytes[CHUNK_PREFIX_LEN..].to_vec(),
        };
        chunk.validate()?;
        Ok(chunk)
    }
}

/// Splits a serialized checkpoint into wire chunks.
pub fn split_checkpoint(
    room: RoomId,
    tick: Tick,
    state_hash: StateHash,
    bytes: &[u8],
) -> Result<Vec<CheckpointChunk>, WireError> {
    if bytes.is_empty() || bytes.len() > MAX_CHECKPOINT_BYTES {
        return Err(WireError::BadChunk);
    }
    let total = bytes.len().div_ceil(CHECKPOINT_CHUNK_BYTES) as u16;
    Ok(bytes
        .chunks(CHECKPOINT_CHUNK_BYTES)
        .enumerate()
        .map(|(i, payload)| CheckpointChunk {
            room,
            tick,
            state_hash,
            chunk_index: i as u16,
            total_chunks: total,
            payload: payload.to_vec(),
        })
        .collect())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssemblyError {
    /// The chunk belongs to a different room, tick, hash or chunk count.
    Mismatch,
    /// A chunk index was already received with different bytes.
    Conflict(u16),
}

/// Reassembles checkpoint chunks in any order. Identical duplicates are
/// ignored; conflicting duplicates and foreign chunks are rejected.
#[derive(Clone, Debug)]
pub struct CheckpointAssembler {
    room: RoomId,
    tick: Tick,
    state_hash: StateHash,
    total_chunks: u16,
    received: u16,
    chunks: Vec<Option<Vec<u8>>>,
}

impl CheckpointAssembler {
    pub fn new(first: &CheckpointChunk) -> Self {
        Self {
            room: first.room,
            tick: first.tick,
            state_hash: first.state_hash,
            total_chunks: first.total_chunks,
            received: 0,
            chunks: alloc::vec![None; usize::from(first.total_chunks)],
        }
    }

    pub fn tick(&self) -> Tick {
        self.tick
    }

    pub fn state_hash(&self) -> StateHash {
        self.state_hash
    }

    pub fn is_complete(&self) -> bool {
        self.received == self.total_chunks
    }

    pub fn insert(&mut self, chunk: &CheckpointChunk) -> Result<(), AssemblyError> {
        if chunk.room != self.room
            || chunk.tick != self.tick
            || chunk.state_hash != self.state_hash
            || chunk.total_chunks != self.total_chunks
            || chunk.chunk_index >= self.total_chunks
        {
            return Err(AssemblyError::Mismatch);
        }
        let slot = &mut self.chunks[usize::from(chunk.chunk_index)];
        match slot {
            Some(existing) if *existing == chunk.payload => Ok(()),
            Some(_) => Err(AssemblyError::Conflict(chunk.chunk_index)),
            None => {
                *slot = Some(chunk.payload.clone());
                self.received += 1;
                Ok(())
            }
        }
    }

    /// The concatenated checkpoint bytes once every chunk has arrived.
    pub fn finish(&self) -> Option<Vec<u8>> {
        if !self.is_complete() {
            return None;
        }
        let mut out = Vec::new();
        for chunk in self.chunks.iter().flatten() {
            out.extend_from_slice(chunk);
        }
        Some(out)
    }
}
