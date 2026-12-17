//! Typed decode/validation errors and runtime traps.

use alloc::string::String;

/// Rejection while decoding, validating or instantiating a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestError {
    BadMagic,
    UnsupportedVersion(u32),
    UnexpectedEof {
        offset: usize,
    },
    MalformedLeb {
        offset: usize,
    },
    InvalidUtf8 {
        offset: usize,
    },
    UnknownSection {
        id: u8,
    },
    SectionOutOfOrder {
        id: u8,
    },
    SectionSizeMismatch {
        id: u8,
    },
    InvalidValType {
        byte: u8,
    },
    InvalidLimits,
    /// A count exceeded a fixed safety limit.
    LimitExceeded {
        what: &'static str,
        value: u64,
        max: u64,
    },
    MemoryCapExceeded {
        requested_pages: u32,
        cap: u32,
    },
    Unsupported(&'static str),
    IndexOutOfRange {
        space: &'static str,
        index: u32,
    },
    DuplicateExport(String),
    InvalidConstExpr,
    FunctionCodeCountMismatch {
        functions: u32,
        bodies: u32,
    },
    /// Function body failed type or control-flow validation.
    Validation {
        func: u32,
        offset: usize,
        reason: &'static str,
    },
    UnknownOpcode {
        func: u32,
        offset: usize,
        opcode: u8,
    },
    DataSegmentOutOfBounds {
        segment: u32,
    },
    ElementSegmentOutOfBounds {
        segment: u32,
    },
}

/// Deterministic runtime fault. The instance stays usable after a trap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestTrap {
    /// Fuel reached zero before the next instruction.
    OutOfFuel,
    OutOfBoundsMemory,
    Unreachable,
    DivideByZero,
    IntegerOverflow,
    InvalidConversionToInteger,
    CallStackExhausted,
    ValueStackExhausted,
    UndefinedElement,
    UninitializedElement,
    IndirectCallTypeMismatch,
    ExportNotFound(String),
    ArgumentMismatch,
    UnknownImport {
        module: String,
        name: String,
    },
    HostSignatureMismatch {
        module: String,
        name: String,
    },
    /// Raised by a [`crate::HostHandler`].
    Host(String),
    SnapshotMismatch,
    /// Interpreter invariant broken (indicates a validator bug).
    Internal(&'static str),
}

impl core::fmt::Display for GuestError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "wasm guest rejected: {self:?}")
    }
}

impl core::fmt::Display for GuestTrap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "wasm guest trap: {self:?}")
    }
}
