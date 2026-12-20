//! Deterministic `ClipBankV1` codec for inline raw channels.
//!
//! The little-endian stream starts with `CLP1` and a u32 clip count. Each clip
//! contains a length-prefixed UTF-8 name, an f32 duration, a u8 loop flag,
//! a u32 track count and the tracks, then a u32 event count and the events.
//! Tracks start with a u16 joint ID and store translation, rotation, then scale.
//! Each channel has a u8 interpolation tag (STEP=0, LINEAR=1, CUBICSPLINE=2)
//! and a u32 key count. Keys contain an f32 time and either one value or
//! an (incoming tangent, value, outgoing tangent) triplet. Vectors use xyz
//! and quaternions xyzw. Events contain an f32 normalized time, a
//! length-prefixed UTF-8 name and an i32 payload. String lengths are u32.

use alloc::string::String;
use alloc::vec::Vec;
use core::{fmt, str};
use strata_core::{canon_f32, DetHasher, Quat, Vec3};

use crate::clip::{AnimClip, AnimClipEvent, AnimTrack, ChannelInterpolation, Key, SplineTangents};
use crate::skeleton::JointId;
use crate::xform::hash_str;

const MAGIC: [u8; 4] = *b"CLP1";
const MIN_CLIP_BYTES: usize = 17;
const MIN_TRACK_BYTES: usize = 17;
const MIN_EVENT_BYTES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipBankError {
    Malformed(&'static str),
}

impl fmt::Display for ClipBankError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(msg) => write!(f, "malformed clip bank: {msg}"),
        }
    }
}

impl core::error::Error for ClipBankError {}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClipBankV1 {
    pub clips: Vec<AnimClip>,
    /// Derived from the decoded content, with canonical float bits.
    pub digest: u64,
}

type BankResult<T> = Result<T, ClipBankError>;

/// Encodes the clips. The derived digest is independent of the input digest field.
pub fn encode_bank(bank: &ClipBankV1) -> BankResult<Vec<u8>> {
    let mut bytes = MAGIC.to_vec();
    write_count(&mut bytes, bank.clips.len())?;
    for clip in &bank.clips {
        validate_duration(clip.duration_sec)?;
        write_string(&mut bytes, &clip.name)?;
        write_float(&mut bytes, clip.duration_sec);
        bytes.push(u8::from(clip.looping));
        write_count(&mut bytes, clip.tracks.len())?;
        for track in &clip.tracks {
            bytes.extend_from_slice(&track.joint.0.to_le_bytes());
            write_channel(
                &mut bytes,
                &track.translation,
                &track.translation_interpolation,
            )?;
            write_channel(&mut bytes, &track.rotation, &track.rotation_interpolation)?;
            write_channel(&mut bytes, &track.scale, &track.scale_interpolation)?;
        }
        write_count(&mut bytes, clip.events().len())?;
        let mut prev = 0.0;
        for event in clip.events() {
            let time = event.normalized_time;
            validate_event_time(time, prev, clip.looping)?;
            prev = time;
            write_float(&mut bytes, time);
            write_string(&mut bytes, &event.event_name)?;
            bytes.extend_from_slice(&event.payload_i32.to_le_bytes());
        }
    }
    Ok(bytes)
}

/// Decodes exactly one bank and derives its digest from the parsed fields.
pub fn decode_bank(bytes: &[u8]) -> BankResult<ClipBankV1> {
    let mut reader = BankReader {
        tail: bytes,
        hash: DetHasher::new(),
    };
    if reader.raw::<4>()? != MAGIC {
        return Err(ClipBankError::Malformed("invalid header"));
    }
    reader.hash.write_u32(u32::from_le_bytes(MAGIC));
    let mut clips = Vec::new();
    for _ in 0..reader.count(MIN_CLIP_BYTES)? {
        let name = reader.string()?;
        let duration = reader.float()?;
        validate_duration(duration)?;
        let looping = match reader.byte()? {
            0 => false,
            1 => true,
            _ => return Err(ClipBankError::Malformed("invalid loop flag")),
        };
        let mut clip = AnimClip::new(name, duration, looping);
        for _ in 0..reader.count(MIN_TRACK_BYTES)? {
            let joint = u16::from_le_bytes(reader.raw()?);
            reader.hash.write_u32(u32::from(joint));
            let (translation, translation_interpolation) = reader.channel()?;
            let (rotation, rotation_interpolation) = reader.channel()?;
            let (scale, scale_interpolation) = reader.channel()?;
            clip.tracks.push(AnimTrack {
                joint: JointId(joint),
                translation,
                rotation,
                scale,
                translation_interpolation,
                rotation_interpolation,
                scale_interpolation,
            });
        }
        let mut prev = 0.0;
        for _ in 0..reader.count(MIN_EVENT_BYTES)? {
            let normalized_time = reader.float()?;
            validate_event_time(normalized_time, prev, looping)?;
            prev = normalized_time;
            let event_name = reader.string()?;
            let payload_i32 = reader.word()? as i32;
            clip.events.push(AnimClipEvent {
                normalized_time,
                event_name,
                payload_i32,
            });
        }
        clips.push(clip);
    }
    if !reader.tail.is_empty() {
        return Err(ClipBankError::Malformed("trailing data"));
    }
    Ok(ClipBankV1 {
        clips,
        digest: reader.hash.finish(),
    })
}

fn validate_duration(duration: f32) -> BankResult<()> {
    if !duration.is_finite() || duration < 1e-6 {
        return Err(ClipBankError::Malformed("invalid clip duration"));
    }
    Ok(())
}

fn validate_event_time(time: f32, prev: f32, looping: bool) -> BankResult<()> {
    if !(prev..=1.0).contains(&time) || (looping && time == 1.0) {
        return Err(ClipBankError::Malformed("invalid event time"));
    }
    Ok(())
}

fn validate_key_time(time: f32, last: Option<f32>, cubic: bool) -> BankResult<()> {
    if !time.is_finite() || last.is_some_and(|prev| time < prev || (cubic && time == prev)) {
        return Err(ClipBankError::Malformed("invalid key time"));
    }
    Ok(())
}

fn write_count(bytes: &mut Vec<u8>, count: usize) -> BankResult<()> {
    let count = u32::try_from(count).map_err(|_| ClipBankError::Malformed("count exceeds u32"))?;
    bytes.extend_from_slice(&count.to_le_bytes());
    Ok(())
}

fn write_string(bytes: &mut Vec<u8>, value: &str) -> BankResult<()> {
    write_count(bytes, value.len())?;
    bytes.extend_from_slice(value.as_bytes());
    Ok(())
}

fn write_float(bytes: &mut Vec<u8>, value: f32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn write_channel<T: WireValue>(
    bytes: &mut Vec<u8>,
    keys: &[Key<T>],
    interpolation: &ChannelInterpolation<T>,
) -> BankResult<()> {
    let (tag, tangents) = match interpolation {
        ChannelInterpolation::Step => (0, None),
        ChannelInterpolation::Linear => (1, None),
        ChannelInterpolation::CubicSpline(tangents) => {
            if tangents.len() != keys.len() {
                return Err(ClipBankError::Malformed("invalid cubic tangent count"));
            }
            (2, Some(tangents.as_slice()))
        }
    };
    bytes.push(tag);
    write_count(bytes, keys.len())?;
    let mut prev = None;
    for (i, key) in keys.iter().enumerate() {
        validate_key_time(key.time, prev, tangents.is_some())?;
        prev = Some(key.time);
        write_float(bytes, key.time);
        if let Some(tangents) = tangents {
            tangents[i].incoming.write(bytes);
            key.value.write(bytes);
            tangents[i].outgoing.write(bytes);
        } else {
            key.value.write(bytes);
        }
    }
    Ok(())
}

struct BankReader<'a> {
    tail: &'a [u8],
    hash: DetHasher,
}

impl<'a> BankReader<'a> {
    fn take(&mut self, len: usize) -> BankResult<&'a [u8]> {
        let (bytes, tail) = self
            .tail
            .split_at_checked(len)
            .ok_or(ClipBankError::Malformed("truncated input"))?;
        self.tail = tail;
        Ok(bytes)
    }

    fn raw<const N: usize>(&mut self) -> BankResult<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| ClipBankError::Malformed("truncated field"))
    }

    fn byte(&mut self) -> BankResult<u8> {
        let [value] = self.raw()?;
        self.hash.write_u32(u32::from(value));
        Ok(value)
    }

    fn word(&mut self) -> BankResult<u32> {
        let value = u32::from_le_bytes(self.raw()?);
        self.hash.write_u32(value);
        Ok(value)
    }

    fn float(&mut self) -> BankResult<f32> {
        let value = f32::from_le_bytes(self.raw()?);
        self.hash.write_u32(canon_f32(value));
        Ok(value)
    }

    fn count(&mut self, min_size: usize) -> BankResult<usize> {
        let count = self.word()? as usize;
        if count > self.tail.len() / min_size {
            return Err(ClipBankError::Malformed("truncated items"));
        }
        Ok(count)
    }

    fn string(&mut self) -> BankResult<String> {
        let len = self.word()? as usize;
        let value = str::from_utf8(self.take(len)?)
            .map_err(|_| ClipBankError::Malformed("invalid UTF-8"))?;
        hash_str(&mut self.hash, value);
        Ok(String::from(value))
    }

    fn channel<T: WireValue>(&mut self) -> BankResult<(Vec<Key<T>>, ChannelInterpolation<T>)> {
        let tag = self.byte()?;
        let cubic = match tag {
            0 | 1 => false,
            2 => true,
            _ => return Err(ClipBankError::Malformed("invalid interpolation tag")),
        };
        let stride = if cubic { 3 } else { 1 };
        let count = self.count(4 + T::SIZE * stride)?;
        let mut keys = Vec::with_capacity(count);
        let mut tangents = if cubic {
            Vec::with_capacity(count)
        } else {
            Vec::new()
        };
        let mut prev = None;
        for _ in 0..count {
            let time = self.float()?;
            validate_key_time(time, prev, cubic)?;
            prev = Some(time);
            let value = if cubic {
                let incoming = T::read(self)?;
                let value = T::read(self)?;
                let outgoing = T::read(self)?;
                tangents.push(SplineTangents { incoming, outgoing });
                value
            } else {
                T::read(self)?
            };
            keys.push(Key { time, value });
        }
        let interpolation = match tag {
            0 => ChannelInterpolation::Step,
            1 => ChannelInterpolation::Linear,
            _ => ChannelInterpolation::CubicSpline(tangents),
        };
        Ok((keys, interpolation))
    }
}

trait WireValue: Copy {
    const SIZE: usize;

    fn write(self, bytes: &mut Vec<u8>);
    fn read(reader: &mut BankReader<'_>) -> BankResult<Self>;
}

impl WireValue for Vec3 {
    const SIZE: usize = 12;

    fn write(self, bytes: &mut Vec<u8>) {
        for lane in [self.x, self.y, self.z] {
            write_float(bytes, lane);
        }
    }

    fn read(reader: &mut BankReader<'_>) -> BankResult<Self> {
        Ok(Self::new(reader.float()?, reader.float()?, reader.float()?))
    }
}

impl WireValue for Quat {
    const SIZE: usize = 16;

    fn write(self, bytes: &mut Vec<u8>) {
        for lane in [self.x, self.y, self.z, self.w] {
            write_float(bytes, lane);
        }
    }

    fn read(reader: &mut BankReader<'_>) -> BankResult<Self> {
        Ok(Self::new(
            reader.float()?,
            reader.float()?,
            reader.float()?,
            reader.float()?,
        ))
    }
}
