//! Typed error and diagnostic code definitions for `strata-asset`.

use alloc::string::String;
use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetCode {
    Magic,
    Version,
    FileLen,
    DirBounds,
    Align,
    Overlap,
    Semantic,
    StrideCount,
    Codec,
    DecodeCap,
    SectionSet,
    Csr,
    Flags,
    RigJointLimit,
    RigWeightSum,
    RigWeightOrder,
    RigContractMismatch,
    RigDqsReserved,
    RigTwistAxis,
    RigSingularBlend,
    RigRestFallback,
    Unimplemented,
}

impl AssetCode {
    pub const fn code_str(self) -> &'static str {
        match self {
            Self::Magic => "ASSET_MAGIC",
            Self::Version => "ASSET_VERSION",
            Self::FileLen => "ASSET_FILE_LEN",
            Self::DirBounds => "ASSET_DIR_BOUNDS",
            Self::Align => "ASSET_ALIGN",
            Self::Overlap => "ASSET_OVERLAP",
            Self::Semantic => "ASSET_SEMANTIC",
            Self::StrideCount => "ASSET_STRIDE_COUNT",
            Self::Codec => "ASSET_CODEC",
            Self::DecodeCap => "ASSET_DECODE_CAP",
            Self::SectionSet => "ASSET_SECTION_SET",
            Self::Csr => "ASSET_CSR",
            Self::Flags => "ASSET_FLAGS",
            Self::RigJointLimit => "RIG_JOINT_LIMIT",
            Self::RigWeightSum => "RIG_WEIGHT_SUM",
            Self::RigWeightOrder => "RIG_WEIGHT_ORDER",
            Self::RigContractMismatch => "RIG_CONTRACT_MISMATCH",
            Self::RigDqsReserved => "RIG_DQS_RESERVED",
            Self::RigTwistAxis => "RIG_TWIST_AXIS",
            Self::RigSingularBlend => "RIG_SINGULAR_BLEND",
            Self::RigRestFallback => "RIG_REST_FALLBACK",
            Self::Unimplemented => "UNIMPLEMENTED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Str2Error {
    Code { code: AssetCode, message: String },
    Unimplemented(&'static str),
}

impl Str2Error {
    pub fn code(&self) -> AssetCode {
        match self {
            Self::Code { code, .. } => *code,
            Self::Unimplemented(_) => AssetCode::Unimplemented,
        }
    }
}

impl fmt::Display for Str2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code { code, message } => write!(f, "{}: {message}", code.code_str()),
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
        }
    }
}

impl core::error::Error for Str2Error {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RigError {
    Code { code: AssetCode, message: String },
    Unimplemented(&'static str),
}

impl RigError {
    pub fn code(&self) -> AssetCode {
        match self {
            Self::Code { code, .. } => *code,
            Self::Unimplemented(_) => AssetCode::Unimplemented,
        }
    }
}

impl fmt::Display for RigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code { code, message } => write!(f, "{}: {message}", code.code_str()),
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
        }
    }
}

impl core::error::Error for RigError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeshoptError {
    UnsupportedCodec,
    InvalidFilter,
    InvalidStride,
    Truncated,
    TrailingBytes,
    Overflow,
    Malformed,
    Unimplemented(&'static str),
}

impl MeshoptError {
    pub const fn code(self) -> AssetCode {
        match self {
            Self::UnsupportedCodec | Self::InvalidFilter | Self::InvalidStride => AssetCode::Codec,
            Self::Truncated | Self::TrailingBytes | Self::Overflow | Self::Malformed => {
                AssetCode::StrideCount
            }
            Self::Unimplemented(_) => AssetCode::Unimplemented,
        }
    }
}

impl fmt::Display for MeshoptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
            other => write!(f, "{}: {other:?}", other.code().code_str()),
        }
    }
}

impl core::error::Error for MeshoptError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeformError {
    InvalidLod(u32),
    PaletteLength { expected: usize, actual: usize },
    MorphWeightsShort { expected: usize, actual: usize },
    InfluenceWords(u32),
    OutOfBounds(&'static str),
    Unimplemented(&'static str),
}

impl fmt::Display for DeformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLod(lod) => write!(f, "invalid lod {lod}"),
            Self::PaletteLength { expected, actual } => {
                write!(f, "palette length {actual}, expected {expected}")
            }
            Self::MorphWeightsShort { expected, actual } => {
                write!(f, "morph weights length {actual}, expected >= {expected}")
            }
            Self::InfluenceWords(words) => write!(f, "invalid influence_words {words}"),
            Self::OutOfBounds(what) => write!(f, "deform index out of bounds: {what}"),
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
        }
    }
}

impl core::error::Error for DeformError {}
