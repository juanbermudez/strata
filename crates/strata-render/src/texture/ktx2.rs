//! KTX2 runtime header reader and payload validation (`[SPEC-ORG-38]`).

use ktx2::{Header, LevelIndex, Reader, SupercompressionScheme};
use strata_asset::AssetCode;

const ALLOW_ZSTD: bool = cfg!(all(feature = "ktx2-zstd", not(target_arch = "wasm32")));
const MAX_DECODED_LEVEL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ktx2Error {
    Parse(String),
    SupercompressionUnsupported,
    EmptyPayload,
    LevelTooLarge,
    LengthMismatch,
    InvalidZstd,
}

impl Ktx2Error {
    pub const fn code(&self) -> AssetCode {
        match self {
            Self::SupercompressionUnsupported | Self::InvalidZstd => AssetCode::Codec,
            Self::LevelTooLarge => AssetCode::DecodeCap,
            Self::EmptyPayload | Self::LengthMismatch => AssetCode::FileLen,
            Self::Parse(_) => AssetCode::Semantic,
        }
    }
}

impl std::fmt::Display for Ktx2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {self:?}", self.code().code_str())
    }
}

impl std::error::Error for Ktx2Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ktx2HeaderInfo {
    pub width: u32,
    pub height: u32,
    pub mip_levels: u32,
    pub layer_count: u32,
    pub supercompression_scheme: u32,
    pub vk_format: u32,
    /// File ranges in mip order, starting at the largest resolution.
    pub levels: Vec<LevelIndex>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ktx2Image {
    pub header: Ktx2HeaderInfo,
    /// Each mip retains its cooked GPU format after removing supercompression.
    pub levels: Vec<Vec<u8>>,
}

pub fn parse_ktx2_header(bytes: &[u8]) -> Result<Ktx2HeaderInfo, Ktx2Error> {
    read_ktx2(bytes, ALLOW_ZSTD).map(|(header, _)| header)
}

fn read_ktx2(bytes: &[u8], allow_zstd: bool) -> Result<(Ktx2HeaderInfo, Reader<&[u8]>), Ktx2Error> {
    let reader = Reader::new(bytes).map_err(|err| Ktx2Error::Parse(err.to_string()))?;
    let header = reader.header();
    let supercompression_scheme = match header.supercompression_scheme {
        None => 0,
        Some(SupercompressionScheme::Zstandard) if allow_zstd => 2,
        _ => return Err(Ktx2Error::SupercompressionUnsupported),
    };
    let format = header
        .format
        .ok_or(Ktx2Error::SupercompressionUnsupported)?;
    let width = header.pixel_width;
    let height = header.pixel_height;
    if width == 0 || height == 0 {
        return Err(Ktx2Error::Parse("zero texture dimension".into()));
    }
    let mip_levels = header.level_count.max(1);
    if mip_levels > width.max(height).max(header.pixel_depth).ilog2() + 1 {
        return Err(Ktx2Error::Parse("too many mip levels".into()));
    }

    let index = header.index;
    let payload_start = [
        (Header::LENGTH + mip_levels as usize * LevelIndex::LENGTH) as u64,
        u64::from(index.dfd_byte_offset) + u64::from(index.dfd_byte_length),
        u64::from(index.kvd_byte_offset) + u64::from(index.kvd_byte_length),
        index.sgd_byte_offset + index.sgd_byte_length,
    ]
    .into_iter()
    .max()
    .unwrap_or_default();
    let mut levels = Vec::with_capacity(mip_levels as usize);
    let mut previous_offset = bytes.len() as u64;
    for level in reader.levels() {
        let byte_length = level.data.len() as u64;
        let uncompressed_byte_length = level.uncompressed_byte_length;
        if byte_length == 0 || uncompressed_byte_length == 0 {
            return Err(Ktx2Error::EmptyPayload);
        }
        if supercompression_scheme == 0 && byte_length != uncompressed_byte_length {
            return Err(Ktx2Error::LengthMismatch);
        }
        if supercompression_scheme != 0 && uncompressed_byte_length > MAX_DECODED_LEVEL_BYTES {
            return Err(Ktx2Error::LevelTooLarge);
        }
        let byte_offset = (level.data.as_ptr().addr() - bytes.as_ptr().addr()) as u64;
        if byte_offset < payload_start || byte_offset + byte_length > previous_offset {
            return Err(Ktx2Error::Parse("overlapping or unordered mip data".into()));
        }
        previous_offset = byte_offset;
        levels.push(LevelIndex {
            byte_offset,
            byte_length,
            uncompressed_byte_length,
        });
    }
    let info = Ktx2HeaderInfo {
        width,
        height,
        mip_levels,
        layer_count: header.layer_count,
        supercompression_scheme,
        vk_format: format.value(),
        levels,
    };
    Ok((info, reader))
}

pub fn decode_ktx2_levels(bytes: &[u8]) -> Result<Ktx2Image, Ktx2Error> {
    decode_levels(bytes, ALLOW_ZSTD)
}

/// Web always disables Zstd, including when a native pack is supplied by mistake.
fn decode_levels(bytes: &[u8], allow_zstd: bool) -> Result<Ktx2Image, Ktx2Error> {
    let (header, reader) = read_ktx2(bytes, allow_zstd)?;
    let mut levels = Vec::with_capacity(header.levels.len());
    for level in reader.levels() {
        levels.push(match header.supercompression_scheme {
            0 => level.data.to_vec(),
            #[cfg(all(feature = "ktx2-zstd", not(target_arch = "wasm32")))]
            2 => decode_zstd(level.data, level.uncompressed_byte_length)?,
            _ => return Err(Ktx2Error::SupercompressionUnsupported),
        });
    }
    Ok(Ktx2Image { header, levels })
}

#[cfg(all(feature = "ktx2-zstd", not(target_arch = "wasm32")))]
/// Bound the history retained by the streaming decoder as well as the output.
/// Single-segment frames use the declared content size as their window.
fn decode_zstd(data: &[u8], expected: u64) -> Result<Vec<u8>, Ktx2Error> {
    use ruzstd::{decoding::StreamingDecoder, io::Read};

    const SINGLE_SEGMENT: u8 = 0x20;
    const MAX_WINDOW_DESCRIPTOR: u8 = ((MAX_DECODED_LEVEL_BYTES.ilog2() - 10) << 3) as u8;
    let [_, _, _, _, descriptor, window, ..] = data else {
        return Err(Ktx2Error::InvalidZstd);
    };
    if descriptor & SINGLE_SEGMENT == 0 && *window > MAX_WINDOW_DESCRIPTOR {
        return Err(Ktx2Error::LevelTooLarge);
    }
    let expected = usize::try_from(expected).map_err(|_| Ktx2Error::LevelTooLarge)?;
    std::panic::catch_unwind(|| {
        let mut decoder = StreamingDecoder::new(data).map_err(|_| Ktx2Error::InvalidZstd)?;
        let declared = decoder.decoder.content_size();
        if (declared != 0 || descriptor & SINGLE_SEGMENT != 0) && declared != expected as u64 {
            return Err(Ktx2Error::LengthMismatch);
        }
        let mut output = vec![0; expected];
        for chunk in output.chunks_mut(16 * 1024) {
            decoder
                .read_exact(chunk)
                .map_err(|_| Ktx2Error::InvalidZstd)?;
        }
        if decoder.read(&mut [0]).map_err(|_| Ktx2Error::InvalidZstd)? != 0
            || !decoder.get_ref().is_empty()
        {
            return Err(Ktx2Error::LengthMismatch);
        }
        Ok(output)
    })
    .map_err(|_| Ktx2Error::InvalidZstd)?
}
