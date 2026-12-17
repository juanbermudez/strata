//! WebAssembly v1 binary decoder and validator.
//!
//! Decoding and validation happen in one pass. Each function body is
//! type-checked with the standard operand/control stack algorithm and lowered
//! to [`Instr`]s whose block targets are pre-resolved, so the interpreter never
//! scans bytecode and never sees an ill-typed stack.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

use crate::error::GuestError;
use crate::op;
use crate::vm::Val;
use crate::MAX_PAGES;

pub const MAX_TYPES: u32 = 4096;
pub const MAX_IMPORTS: u32 = 256;
pub const MAX_FUNCTIONS: u32 = 8192;
pub const MAX_GLOBALS: u32 = 1024;
pub const MAX_EXPORTS: u32 = 1024;
pub const MAX_PARAMS: u32 = 256;
pub const MAX_LOCALS: u64 = 4096;
pub const MAX_TABLE_ELEMS: u32 = 16_384;
pub const MAX_SEGMENTS: u32 = 4096;
pub const MAX_BR_TABLE: u32 = 4096;
pub const MAX_NESTING: usize = 1024;
pub const MAX_OPERAND_DEPTH: usize = 16_384;
pub const MAX_BODY_BYTES: u32 = 1 << 20;

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
}

impl ValType {
    pub fn from_byte(b: u8) -> Result<Self, GuestError> {
        match b {
            0x7F => Ok(Self::I32),
            0x7E => Ok(Self::I64),
            0x7D => Ok(Self::F32),
            0x7C => Ok(Self::F64),
            _ => Err(GuestError::InvalidValType { byte: b }),
        }
    }

    pub const fn to_byte(self) -> u8 {
        match self {
            Self::I32 => 0x7F,
            Self::I64 => 0x7E,
            Self::F32 => 0x7D,
            Self::F64 => 0x7C,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct FuncType {
    pub params: Vec<ValType>,
    /// At most one result (WebAssembly MVP).
    pub results: Vec<ValType>,
}

impl FuncType {
    pub fn result(&self) -> Option<ValType> {
        self.results.first().copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub module: String,
    pub name: String,
    pub type_idx: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExportKind {
    Func,
    Table,
    Memory,
    Global,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    pub kind: ExportKind,
    pub index: u32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub min: u32,
    pub max: Option<u32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct GlobalDef {
    pub ty: ValType,
    pub mutable: bool,
    pub init: Val,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataSegment {
    pub offset: u32,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElemSegment {
    pub offset: u32,
    pub funcs: Vec<u32>,
}

/// Lowered instruction with pre-resolved structured control flow.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Instr {
    Unreachable,
    Nop,
    /// `end` is the index of the matching `End`.
    Block {
        end: u32,
        arity: u8,
    },
    Loop,
    /// `else_at == end` when there is no `else` arm.
    If {
        else_at: u32,
        end: u32,
        arity: u8,
    },
    Else {
        end: u32,
    },
    End,
    Br(u32),
    BrIf(u32),
    /// Index into [`FuncBody::br_tables`]; the last entry is the default.
    BrTable(u32),
    Return,
    Call(u32),
    CallIndirect(u32),
    Drop,
    Select,
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    Load {
        op: u8,
        offset: u32,
    },
    Store {
        op: u8,
        offset: u32,
    },
    MemorySize,
    MemoryGrow,
    I32Const(i32),
    I64Const(i64),
    F32Const(u32),
    F64Const(u64),
    /// Stack-only numeric opcode (`0x45..=0xC4`).
    Num(u8),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuncBody {
    pub type_idx: u32,
    /// Declared locals (excluding parameters).
    pub locals: Vec<ValType>,
    pub code: Vec<Instr>,
    pub br_tables: Vec<Vec<u32>>,
    /// Peak operand-stack height found during validation.
    pub max_operands: u32,
}

/// A decoded and validated module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Module {
    pub types: Vec<FuncType>,
    pub imports: Vec<Import>,
    /// Type index of each defined (non-imported) function.
    pub funcs: Vec<u32>,
    pub table: Option<Limits>,
    /// Memory limits; `max` is always set and `<= MAX_PAGES`.
    pub memory: Option<Limits>,
    pub globals: Vec<GlobalDef>,
    pub exports: Vec<Export>,
    pub start: Option<u32>,
    pub elems: Vec<ElemSegment>,
    pub bodies: Vec<FuncBody>,
    pub data: Vec<DataSegment>,
}

impl Module {
    /// Decodes and validates a `.wasm` binary.
    pub fn decode(bytes: &[u8]) -> Result<Self, GuestError> {
        decode_module(bytes)
    }

    pub fn num_funcs(&self) -> u32 {
        (self.imports.len() + self.funcs.len()) as u32
    }

    pub fn func_type_idx(&self, func: u32) -> Option<u32> {
        let f = func as usize;
        let ni = self.imports.len();
        if f < ni {
            Some(self.imports[f].type_idx)
        } else {
            self.funcs.get(f - ni).copied()
        }
    }

    pub fn func_type(&self, func: u32) -> Option<&FuncType> {
        self.func_type_idx(func)
            .and_then(|t| self.types.get(t as usize))
    }

    pub fn export(&self, name: &str) -> Option<&Export> {
        self.exports.iter().find(|e| e.name == name)
    }

    pub fn exported_func(&self, name: &str) -> Option<u32> {
        self.export(name)
            .filter(|e| e.kind == ExportKind::Func)
            .map(|e| e.index)
    }
}

// ---------------------------------------------------------------------------
// Byte reader
// ---------------------------------------------------------------------------

pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8], base: usize) -> Self {
        Self {
            bytes,
            pos: 0,
            base,
        }
    }

    fn offset(&self) -> usize {
        self.base + self.pos
    }

    fn eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn u8(&mut self) -> Result<u8, GuestError> {
        let b = *self.bytes.get(self.pos).ok_or(GuestError::UnexpectedEof {
            offset: self.offset(),
        })?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], GuestError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&e| e <= self.bytes.len())
            .ok_or(GuestError::UnexpectedEof {
                offset: self.offset(),
            })?;
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn u32(&mut self) -> Result<u32, GuestError> {
        let start = self.offset();
        let mut result = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            result |= ((b & 0x7F) as u32) << (7 * i);
            if b & 0x80 == 0 {
                if i == 4 && b & 0x70 != 0 {
                    return Err(GuestError::MalformedLeb { offset: start });
                }
                return Ok(result);
            }
        }
        Err(GuestError::MalformedLeb { offset: start })
    }

    fn i32(&mut self) -> Result<i32, GuestError> {
        let start = self.offset();
        let mut result = 0i32;
        let mut shift = 0u32;
        for i in 0..5 {
            let b = self.u8()?;
            result |= ((b & 0x7F) as i32) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if i == 4 {
                    let rest = b & 0x78;
                    if rest != 0 && rest != 0x78 {
                        return Err(GuestError::MalformedLeb { offset: start });
                    }
                } else if b & 0x40 != 0 {
                    result |= -1i32 << shift;
                }
                return Ok(result);
            }
        }
        Err(GuestError::MalformedLeb { offset: start })
    }

    fn i64(&mut self) -> Result<i64, GuestError> {
        let start = self.offset();
        let mut result = 0i64;
        let mut shift = 0u32;
        for i in 0..10 {
            let b = self.u8()?;
            result |= ((b & 0x7F) as i64) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if i == 9 {
                    let rest = b & 0x7F;
                    if rest != 0 && rest != 0x7F {
                        return Err(GuestError::MalformedLeb { offset: start });
                    }
                } else if b & 0x40 != 0 {
                    result |= -1i64 << shift;
                }
                return Ok(result);
            }
        }
        Err(GuestError::MalformedLeb { offset: start })
    }

    fn f32_bits(&mut self) -> Result<u32, GuestError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn f64_bits(&mut self) -> Result<u64, GuestError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    fn name(&mut self) -> Result<String, GuestError> {
        let offset = self.offset();
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        core::str::from_utf8(b)
            .map(String::from)
            .map_err(|_| GuestError::InvalidUtf8 { offset })
    }

    fn count(&mut self, what: &'static str, max: u32) -> Result<u32, GuestError> {
        let n = self.u32()?;
        if n > max {
            return Err(GuestError::LimitExceeded {
                what,
                value: n as u64,
                max: max as u64,
            });
        }
        Ok(n)
    }

    fn val_type(&mut self) -> Result<ValType, GuestError> {
        ValType::from_byte(self.u8()?)
    }

    fn limits(&mut self) -> Result<Limits, GuestError> {
        match self.u8()? {
            0x00 => Ok(Limits {
                min: self.u32()?,
                max: None,
            }),
            0x01 => {
                let min = self.u32()?;
                let max = self.u32()?;
                if max < min {
                    return Err(GuestError::InvalidLimits);
                }
                Ok(Limits {
                    min,
                    max: Some(max),
                })
            }
            _ => Err(GuestError::InvalidLimits),
        }
    }

    /// Single-instruction constant expression followed by `end`.
    fn const_expr(&mut self) -> Result<Val, GuestError> {
        let v = match self.u8()? {
            op::I32_CONST => Val::I32(self.i32()?),
            op::I64_CONST => Val::I64(self.i64()?),
            op::F32_CONST => Val::F32(self.f32_bits()?),
            op::F64_CONST => Val::F64(self.f64_bits()?),
            op::GLOBAL_GET => return Err(GuestError::Unsupported("imported global in const expr")),
            _ => return Err(GuestError::InvalidConstExpr),
        };
        if self.u8()? != op::END {
            return Err(GuestError::InvalidConstExpr);
        }
        Ok(v)
    }

    fn offset_expr(&mut self) -> Result<u32, GuestError> {
        match self.const_expr()? {
            Val::I32(v) => Ok(v as u32),
            _ => Err(GuestError::InvalidConstExpr),
        }
    }
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

fn section_rank(id: u8) -> Result<u8, GuestError> {
    Ok(match id {
        1..=9 => id,
        12 => 10,
        10 => 11,
        11 => 12,
        _ => return Err(GuestError::UnknownSection { id }),
    })
}

fn decode_module(bytes: &[u8]) -> Result<Module, GuestError> {
    if bytes.len() < 8 {
        return Err(if bytes.len() >= 4 && &bytes[..4] != b"\0asm" {
            GuestError::BadMagic
        } else {
            GuestError::UnexpectedEof {
                offset: bytes.len(),
            }
        });
    }
    if &bytes[..4] != b"\0asm" {
        return Err(GuestError::BadMagic);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != 1 {
        return Err(GuestError::UnsupportedVersion(version));
    }

    let mut m = Module::default();
    let mut r = Reader::new(&bytes[8..], 8);
    let mut last_rank = 0u8;
    let mut saw_code = false;
    let mut data_count: Option<u32> = None;

    while !r.eof() {
        let id = r.u8()?;
        let size = r.u32()? as usize;
        let payload_base = r.offset();
        let payload = r.take(size)?;
        if id == 0 {
            // Custom section: must carry a valid name, otherwise ignored.
            let mut s = Reader::new(payload, payload_base);
            s.name()?;
            continue;
        }
        let rank = section_rank(id)?;
        if rank <= last_rank {
            return Err(GuestError::SectionOutOfOrder { id });
        }
        last_rank = rank;
        let mut s = Reader::new(payload, payload_base);
        match id {
            1 => read_types(&mut s, &mut m)?,
            2 => read_imports(&mut s, &mut m)?,
            3 => read_functions(&mut s, &mut m)?,
            4 => read_table(&mut s, &mut m)?,
            5 => read_memory(&mut s, &mut m)?,
            6 => read_globals(&mut s, &mut m)?,
            7 => read_exports(&mut s, &mut m)?,
            8 => read_start(&mut s, &mut m)?,
            9 => read_elems(&mut s, &mut m)?,
            12 => data_count = Some(s.u32()?),
            10 => {
                read_code(&mut s, &mut m)?;
                saw_code = true;
            }
            11 => read_data(&mut s, &mut m)?,
            _ => return Err(GuestError::UnknownSection { id }),
        }
        if !s.eof() {
            return Err(GuestError::SectionSizeMismatch { id });
        }
    }

    if !saw_code && !m.funcs.is_empty() {
        return Err(GuestError::FunctionCodeCountMismatch {
            functions: m.funcs.len() as u32,
            bodies: 0,
        });
    }
    if let Some(n) = data_count {
        if n as usize != m.data.len() {
            return Err(GuestError::Unsupported("data count mismatch"));
        }
    }
    Ok(m)
}

fn read_types(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("types", MAX_TYPES)?;
    for _ in 0..n {
        if s.u8()? != 0x60 {
            return Err(GuestError::Unsupported("non-function type"));
        }
        let np = s.count("params", MAX_PARAMS)?;
        let params = (0..np)
            .map(|_| s.val_type())
            .collect::<Result<Vec<_>, _>>()?;
        let nr = s.u32()?;
        if nr > 1 {
            return Err(GuestError::Unsupported("multi-value results"));
        }
        let results = (0..nr)
            .map(|_| s.val_type())
            .collect::<Result<Vec<_>, _>>()?;
        m.types.push(FuncType { params, results });
    }
    Ok(())
}

fn check_type_idx(m: &Module, idx: u32) -> Result<(), GuestError> {
    if (idx as usize) < m.types.len() {
        Ok(())
    } else {
        Err(GuestError::IndexOutOfRange {
            space: "type",
            index: idx,
        })
    }
}

fn read_imports(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("imports", MAX_IMPORTS)?;
    for _ in 0..n {
        let module = s.name()?;
        let name = s.name()?;
        match s.u8()? {
            0x00 => {
                let type_idx = s.u32()?;
                check_type_idx(m, type_idx)?;
                m.imports.push(Import {
                    module,
                    name,
                    type_idx,
                });
            }
            0x01 => return Err(GuestError::Unsupported("table import")),
            0x02 => return Err(GuestError::Unsupported("memory import")),
            0x03 => return Err(GuestError::Unsupported("global import")),
            _ => return Err(GuestError::Unsupported("unknown import kind")),
        }
    }
    Ok(())
}

fn read_functions(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("functions", MAX_FUNCTIONS)?;
    for _ in 0..n {
        let t = s.u32()?;
        check_type_idx(m, t)?;
        m.funcs.push(t);
    }
    Ok(())
}

fn read_table(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.u32()?;
    if n > 1 {
        return Err(GuestError::Unsupported("multiple tables"));
    }
    if n == 1 {
        if s.u8()? != 0x70 {
            return Err(GuestError::Unsupported("non-funcref table"));
        }
        let mut lim = s.limits()?;
        if lim.min > MAX_TABLE_ELEMS {
            return Err(GuestError::LimitExceeded {
                what: "table elements",
                value: lim.min as u64,
                max: MAX_TABLE_ELEMS as u64,
            });
        }
        lim.max = Some(lim.max.unwrap_or(lim.min).min(MAX_TABLE_ELEMS));
        m.table = Some(lim);
    }
    Ok(())
}

fn read_memory(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.u32()?;
    if n > 1 {
        return Err(GuestError::Unsupported("multiple memories"));
    }
    if n == 1 {
        let lim = s.limits()?;
        if lim.min > MAX_PAGES {
            return Err(GuestError::MemoryCapExceeded {
                requested_pages: lim.min,
                cap: MAX_PAGES,
            });
        }
        // Absent or larger maxima are clamped to the deterministic cap.
        let max = lim.max.unwrap_or(MAX_PAGES).min(MAX_PAGES);
        m.memory = Some(Limits {
            min: lim.min,
            max: Some(max),
        });
    }
    Ok(())
}

fn read_globals(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("globals", MAX_GLOBALS)?;
    for _ in 0..n {
        let ty = s.val_type()?;
        let mutable = match s.u8()? {
            0 => false,
            1 => true,
            _ => return Err(GuestError::Unsupported("global mutability flag")),
        };
        let init = s.const_expr()?;
        if init.ty() != ty {
            return Err(GuestError::InvalidConstExpr);
        }
        m.globals.push(GlobalDef { ty, mutable, init });
    }
    Ok(())
}

fn read_exports(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("exports", MAX_EXPORTS)?;
    let mut seen = BTreeSet::new();
    for _ in 0..n {
        let name = s.name()?;
        let kind = s.u8()?;
        let index = s.u32()?;
        let (kind, ok, space) = match kind {
            0 => (ExportKind::Func, index < m.num_funcs(), "func"),
            1 => (ExportKind::Table, index == 0 && m.table.is_some(), "table"),
            2 => (
                ExportKind::Memory,
                index == 0 && m.memory.is_some(),
                "memory",
            ),
            3 => (
                ExportKind::Global,
                (index as usize) < m.globals.len(),
                "global",
            ),
            _ => return Err(GuestError::Unsupported("export kind")),
        };
        if !ok {
            return Err(GuestError::IndexOutOfRange { space, index });
        }
        if !seen.insert(name.clone()) {
            return Err(GuestError::DuplicateExport(name));
        }
        m.exports.push(Export { name, kind, index });
    }
    Ok(())
}

fn read_start(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let f = s.u32()?;
    let ft = m.func_type(f).ok_or(GuestError::IndexOutOfRange {
        space: "func",
        index: f,
    })?;
    if !ft.params.is_empty() || !ft.results.is_empty() {
        return Err(GuestError::Validation {
            func: f,
            offset: s.offset(),
            reason: "start function must be [] -> []",
        });
    }
    m.start = Some(f);
    Ok(())
}

fn read_elems(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("element segments", MAX_SEGMENTS)?;
    for _ in 0..n {
        if s.u32()? != 0 {
            return Err(GuestError::Unsupported("non-active element segment"));
        }
        if m.table.is_none() {
            return Err(GuestError::IndexOutOfRange {
                space: "table",
                index: 0,
            });
        }
        let offset = s.offset_expr()?;
        let k = s.count("element segment length", MAX_TABLE_ELEMS)?;
        let mut funcs = Vec::with_capacity(k as usize);
        for _ in 0..k {
            let f = s.u32()?;
            if f >= m.num_funcs() {
                return Err(GuestError::IndexOutOfRange {
                    space: "func",
                    index: f,
                });
            }
            funcs.push(f);
        }
        m.elems.push(ElemSegment { offset, funcs });
    }
    Ok(())
}

fn read_data(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.count("data segments", MAX_SEGMENTS)?;
    for _ in 0..n {
        let flags = s.u32()?;
        match flags {
            0 => {}
            2 => {
                if s.u32()? != 0 {
                    return Err(GuestError::IndexOutOfRange {
                        space: "memory",
                        index: 1,
                    });
                }
            }
            _ => return Err(GuestError::Unsupported("passive data segment")),
        }
        if m.memory.is_none() {
            return Err(GuestError::IndexOutOfRange {
                space: "memory",
                index: 0,
            });
        }
        let offset = s.offset_expr()?;
        let len = s.u32()? as usize;
        let bytes = s.take(len)?.to_vec();
        m.data.push(DataSegment { offset, bytes });
    }
    Ok(())
}

fn read_code(s: &mut Reader, m: &mut Module) -> Result<(), GuestError> {
    let n = s.u32()?;
    if n as usize != m.funcs.len() {
        return Err(GuestError::FunctionCodeCountMismatch {
            functions: m.funcs.len() as u32,
            bodies: n,
        });
    }
    for i in 0..n {
        let size = s.u32()?;
        if size > MAX_BODY_BYTES {
            return Err(GuestError::LimitExceeded {
                what: "function body bytes",
                value: size as u64,
                max: MAX_BODY_BYTES as u64,
            });
        }
        let base = s.offset();
        let body_bytes = s.take(size as usize)?;
        let mut b = Reader::new(body_bytes, base);
        let groups = b.u32()?;
        let mut total = 0u64;
        let mut locals = Vec::new();
        for _ in 0..groups {
            let cnt = b.u32()? as u64;
            let ty = b.val_type()?;
            total += cnt;
            if total > MAX_LOCALS {
                return Err(GuestError::LimitExceeded {
                    what: "locals",
                    value: total,
                    max: MAX_LOCALS,
                });
            }
            locals.extend(core::iter::repeat_n(ty, cnt as usize));
        }
        let func_idx = m.imports.len() as u32 + i;
        let type_idx = m.funcs[i as usize];
        let body = Validator::run(m, func_idx, type_idx, locals, &mut b)?;
        m.bodies.push(body);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Function body validation + lowering
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CtrlKind {
    Func,
    Block,
    Loop,
    If,
    Else,
}

#[derive(Clone, Debug)]
struct Ctrl {
    kind: CtrlKind,
    result: Option<ValType>,
    height: usize,
    unreachable: bool,
    /// Index of the opening `Block`/`Loop`/`If` instruction.
    start: usize,
    else_at: Option<usize>,
}

impl Ctrl {
    fn label_type(&self) -> Option<ValType> {
        if self.kind == CtrlKind::Loop {
            None
        } else {
            self.result
        }
    }
}

/// `(inputs, output)` for stack-only numeric opcodes.
pub(crate) fn numeric_sig(opcode: u8) -> Option<(&'static [ValType], ValType)> {
    use ValType::*;
    const I: &[ValType] = &[I32];
    const II: &[ValType] = &[I32, I32];
    const L: &[ValType] = &[I64];
    const LL: &[ValType] = &[I64, I64];
    const F: &[ValType] = &[F32];
    const FF: &[ValType] = &[F32, F32];
    const D: &[ValType] = &[F64];
    const DD: &[ValType] = &[F64, F64];
    Some(match opcode {
        0x45 => (I, I32),
        0x46..=0x4F => (II, I32),
        0x50 => (L, I32),
        0x51..=0x5A => (LL, I32),
        0x5B..=0x60 => (FF, I32),
        0x61..=0x66 => (DD, I32),
        0x67..=0x69 => (I, I32),
        0x6A..=0x78 => (II, I32),
        0x79..=0x7B => (L, I64),
        0x7C..=0x8A => (LL, I64),
        0x8B..=0x91 => (F, F32),
        0x92..=0x98 => (FF, F32),
        0x99..=0x9F => (D, F64),
        0xA0..=0xA6 => (DD, F64),
        0xA7 => (L, I32),
        0xA8 | 0xA9 => (F, I32),
        0xAA | 0xAB => (D, I32),
        0xAC | 0xAD => (I, I64),
        0xAE | 0xAF => (F, I64),
        0xB0 | 0xB1 => (D, I64),
        0xB2 | 0xB3 => (I, F32),
        0xB4 | 0xB5 => (L, F32),
        0xB6 => (D, F32),
        0xB7 | 0xB8 => (I, F64),
        0xB9 | 0xBA => (L, F64),
        0xBB => (F, F64),
        0xBC => (F, I32),
        0xBD => (D, I64),
        0xBE => (I, F32),
        0xBF => (L, F64),
        0xC0 | 0xC1 => (I, I32),
        0xC2..=0xC4 => (L, I64),
        _ => return None,
    })
}

/// `(access bytes, value type, is_store)` for memory opcodes `0x28..=0x3E`.
pub(crate) fn mem_op_info(opcode: u8) -> Option<(u32, ValType, bool)> {
    use ValType::*;
    Some(match opcode {
        op::I32_LOAD => (4, I32, false),
        op::I64_LOAD => (8, I64, false),
        op::F32_LOAD => (4, F32, false),
        op::F64_LOAD => (8, F64, false),
        op::I32_LOAD8_S | op::I32_LOAD8_U => (1, I32, false),
        op::I32_LOAD16_S | op::I32_LOAD16_U => (2, I32, false),
        op::I64_LOAD8_S | op::I64_LOAD8_U => (1, I64, false),
        op::I64_LOAD16_S | op::I64_LOAD16_U => (2, I64, false),
        op::I64_LOAD32_S | op::I64_LOAD32_U => (4, I64, false),
        op::I32_STORE => (4, I32, true),
        op::I64_STORE => (8, I64, true),
        op::F32_STORE => (4, F32, true),
        op::F64_STORE => (8, F64, true),
        op::I32_STORE8 => (1, I32, true),
        op::I32_STORE16 => (2, I32, true),
        op::I64_STORE8 => (1, I64, true),
        op::I64_STORE16 => (2, I64, true),
        op::I64_STORE32 => (4, I64, true),
        _ => return None,
    })
}

struct Validator<'m> {
    m: &'m Module,
    func: u32,
    locals: Vec<ValType>,
    result: Option<ValType>,
    vals: Vec<Option<ValType>>,
    ctrls: Vec<Ctrl>,
    code: Vec<Instr>,
    br_tables: Vec<Vec<u32>>,
    max_operands: usize,
    offset: usize,
}

impl<'m> Validator<'m> {
    fn run(
        m: &'m Module,
        func: u32,
        type_idx: u32,
        declared: Vec<ValType>,
        r: &mut Reader,
    ) -> Result<FuncBody, GuestError> {
        let ft = &m.types[type_idx as usize];
        let mut locals = ft.params.clone();
        locals.extend_from_slice(&declared);
        if locals.len() as u64 > MAX_LOCALS {
            return Err(GuestError::LimitExceeded {
                what: "locals",
                value: locals.len() as u64,
                max: MAX_LOCALS,
            });
        }
        let mut v = Validator {
            m,
            func,
            locals,
            result: ft.result(),
            vals: Vec::new(),
            ctrls: Vec::new(),
            code: Vec::new(),
            br_tables: Vec::new(),
            max_operands: 0,
            offset: r.offset(),
        };
        v.ctrls.push(Ctrl {
            kind: CtrlKind::Func,
            result: ft.result(),
            height: 0,
            unreachable: false,
            start: 0,
            else_at: None,
        });
        v.body(r)?;
        Ok(FuncBody {
            type_idx,
            locals: declared,
            code: v.code,
            br_tables: v.br_tables,
            max_operands: v.max_operands as u32,
        })
    }

    fn err(&self, reason: &'static str) -> GuestError {
        GuestError::Validation {
            func: self.func,
            offset: self.offset,
            reason,
        }
    }

    fn push(&mut self, t: Option<ValType>) -> Result<(), GuestError> {
        self.vals.push(t);
        if self.vals.len() > MAX_OPERAND_DEPTH {
            return Err(self.err("operand stack too deep"));
        }
        self.max_operands = self.max_operands.max(self.vals.len());
        Ok(())
    }

    fn pop(&mut self) -> Result<Option<ValType>, GuestError> {
        let c = self
            .ctrls
            .last()
            .ok_or_else(|| self.err("no control frame"))?;
        if self.vals.len() == c.height {
            if c.unreachable {
                return Ok(None);
            }
            return Err(self.err("operand stack underflow"));
        }
        Ok(self.vals.pop().flatten())
    }

    fn pop_expect(&mut self, want: ValType) -> Result<(), GuestError> {
        match self.pop()? {
            Some(t) if t != want => Err(self.err("type mismatch")),
            _ => Ok(()),
        }
    }

    fn pop_opt(&mut self, want: Option<ValType>) -> Result<(), GuestError> {
        match want {
            Some(t) => self.pop_expect(t),
            None => Ok(()),
        }
    }

    fn set_unreachable(&mut self) {
        if let Some(c) = self.ctrls.last_mut() {
            self.vals.truncate(c.height);
            c.unreachable = true;
        }
    }

    fn label(&self, depth: u32) -> Result<Option<ValType>, GuestError> {
        let n = self.ctrls.len();
        if depth as usize >= n {
            return Err(self.err("branch depth out of range"));
        }
        Ok(self.ctrls[n - 1 - depth as usize].label_type())
    }

    fn emit(&mut self, i: Instr) -> usize {
        self.code.push(i);
        self.code.len() - 1
    }

    fn block_type(&mut self, r: &mut Reader) -> Result<Option<ValType>, GuestError> {
        let b = r.u8()?;
        if b == 0x40 {
            return Ok(None);
        }
        ValType::from_byte(b)
            .map(Some)
            .map_err(|_| GuestError::Unsupported("type-indexed block type"))
    }

    fn local(&self, idx: u32) -> Result<ValType, GuestError> {
        self.locals
            .get(idx as usize)
            .copied()
            .ok_or_else(|| self.err("local index out of range"))
    }

    fn global(&self, idx: u32) -> Result<crate::wasm_decode::GlobalDef, GuestError> {
        self.m
            .globals
            .get(idx as usize)
            .copied()
            .ok_or_else(|| self.err("global index out of range"))
    }

    fn call_sig(&mut self, ft: &FuncType) -> Result<(), GuestError> {
        for &p in ft.params.iter().rev() {
            self.pop_expect(p)?;
        }
        if let Some(t) = ft.result() {
            self.push(Some(t))?;
        }
        Ok(())
    }

    fn body(&mut self, r: &mut Reader) -> Result<(), GuestError> {
        loop {
            self.offset = r.offset();
            let opcode = r.u8()?;
            match opcode {
                op::UNREACHABLE => {
                    self.emit(Instr::Unreachable);
                    self.set_unreachable();
                }
                op::NOP => {
                    self.emit(Instr::Nop);
                }
                op::BLOCK | op::LOOP | op::IF => {
                    let bt = self.block_type(r)?;
                    if opcode == op::IF {
                        self.pop_expect(ValType::I32)?;
                    }
                    if self.ctrls.len() >= MAX_NESTING {
                        return Err(self.err("blocks nested too deeply"));
                    }
                    let arity = bt.is_some() as u8;
                    let (kind, ins) = match opcode {
                        op::BLOCK => (CtrlKind::Block, Instr::Block { end: 0, arity }),
                        op::LOOP => (CtrlKind::Loop, Instr::Loop),
                        _ => (
                            CtrlKind::If,
                            Instr::If {
                                else_at: 0,
                                end: 0,
                                arity,
                            },
                        ),
                    };
                    let start = self.emit(ins);
                    self.ctrls.push(Ctrl {
                        kind,
                        result: bt,
                        height: self.vals.len(),
                        unreachable: false,
                        start,
                        else_at: None,
                    });
                }
                op::ELSE => {
                    let c = self
                        .ctrls
                        .last()
                        .ok_or_else(|| self.err("else outside if"))?;
                    if c.kind != CtrlKind::If {
                        return Err(self.err("else without matching if"));
                    }
                    let (res, height) = (c.result, c.height);
                    self.pop_opt(res)?;
                    if self.vals.len() != height {
                        return Err(self.err("values left on stack at else"));
                    }
                    let at = self.emit(Instr::Else { end: 0 });
                    let c = self.ctrls.last_mut().expect("checked above");
                    c.kind = CtrlKind::Else;
                    c.unreachable = false;
                    c.else_at = Some(at);
                }
                op::END => {
                    let c = self
                        .ctrls
                        .last()
                        .ok_or_else(|| self.err("unbalanced end"))?;
                    let (res, height, kind) = (c.result, c.height, c.kind);
                    self.pop_opt(res)?;
                    if self.vals.len() != height {
                        return Err(self.err("values left on stack at end"));
                    }
                    if kind == CtrlKind::If && res.is_some() {
                        return Err(self.err("if with result requires else"));
                    }
                    let c = self.ctrls.pop().expect("checked above");
                    let end = self.emit(Instr::End) as u32;
                    match c.kind {
                        CtrlKind::Block => {
                            if let Instr::Block { arity, .. } = self.code[c.start] {
                                self.code[c.start] = Instr::Block { end, arity };
                            }
                        }
                        CtrlKind::If | CtrlKind::Else => {
                            let else_at = c.else_at.map_or(end, |e| e as u32);
                            if let Instr::If { arity, .. } = self.code[c.start] {
                                self.code[c.start] = Instr::If {
                                    else_at,
                                    end,
                                    arity,
                                };
                            }
                            if let Some(e) = c.else_at {
                                self.code[e] = Instr::Else { end };
                            }
                        }
                        CtrlKind::Loop | CtrlKind::Func => {}
                    }
                    if let Some(t) = res {
                        self.push(Some(t))?;
                    }
                    if c.kind == CtrlKind::Func {
                        if !r.eof() {
                            return Err(self.err("bytes after final end"));
                        }
                        return Ok(());
                    }
                }
                op::BR => {
                    let d = r.u32()?;
                    let lt = self.label(d)?;
                    self.pop_opt(lt)?;
                    self.emit(Instr::Br(d));
                    self.set_unreachable();
                }
                op::BR_IF => {
                    let d = r.u32()?;
                    self.pop_expect(ValType::I32)?;
                    let lt = self.label(d)?;
                    self.pop_opt(lt)?;
                    if let Some(t) = lt {
                        self.push(Some(t))?;
                    }
                    self.emit(Instr::BrIf(d));
                }
                op::BR_TABLE => {
                    let n = r.count("br_table targets", MAX_BR_TABLE)?;
                    let mut targets = Vec::with_capacity(n as usize + 1);
                    for _ in 0..=n {
                        targets.push(r.u32()?);
                    }
                    let default = *targets.last().expect("n + 1 >= 1 entries");
                    let dt = self.label(default)?;
                    for &t in &targets {
                        if self.label(t)? != dt {
                            return Err(self.err("br_table label types differ"));
                        }
                    }
                    self.pop_expect(ValType::I32)?;
                    self.pop_opt(dt)?;
                    let idx = self.br_tables.len() as u32;
                    self.br_tables.push(targets);
                    self.emit(Instr::BrTable(idx));
                    self.set_unreachable();
                }
                op::RETURN => {
                    self.pop_opt(self.result)?;
                    self.emit(Instr::Return);
                    self.set_unreachable();
                }
                op::CALL => {
                    let f = r.u32()?;
                    let ft = self
                        .m
                        .func_type(f)
                        .ok_or_else(|| self.err("call target out of range"))?
                        .clone();
                    self.call_sig(&ft)?;
                    self.emit(Instr::Call(f));
                }
                op::CALL_INDIRECT => {
                    let t = r.u32()?;
                    if r.u8()? != 0 {
                        return Err(self.err("call_indirect reserved byte"));
                    }
                    if self.m.table.is_none() {
                        return Err(self.err("call_indirect without table"));
                    }
                    let ft = self
                        .m
                        .types
                        .get(t as usize)
                        .ok_or_else(|| self.err("call_indirect type out of range"))?
                        .clone();
                    self.pop_expect(ValType::I32)?;
                    self.call_sig(&ft)?;
                    self.emit(Instr::CallIndirect(t));
                }
                op::DROP => {
                    self.pop()?;
                    self.emit(Instr::Drop);
                }
                op::SELECT => {
                    self.pop_expect(ValType::I32)?;
                    let a = self.pop()?;
                    let b = self.pop()?;
                    if let (Some(x), Some(y)) = (a, b) {
                        if x != y {
                            return Err(self.err("select operand types differ"));
                        }
                    }
                    self.push(a.or(b))?;
                    self.emit(Instr::Select);
                }
                op::LOCAL_GET => {
                    let i = r.u32()?;
                    let t = self.local(i)?;
                    self.push(Some(t))?;
                    self.emit(Instr::LocalGet(i));
                }
                op::LOCAL_SET => {
                    let i = r.u32()?;
                    let t = self.local(i)?;
                    self.pop_expect(t)?;
                    self.emit(Instr::LocalSet(i));
                }
                op::LOCAL_TEE => {
                    let i = r.u32()?;
                    let t = self.local(i)?;
                    self.pop_expect(t)?;
                    self.push(Some(t))?;
                    self.emit(Instr::LocalTee(i));
                }
                op::GLOBAL_GET => {
                    let i = r.u32()?;
                    let g = self.global(i)?;
                    self.push(Some(g.ty))?;
                    self.emit(Instr::GlobalGet(i));
                }
                op::GLOBAL_SET => {
                    let i = r.u32()?;
                    let g = self.global(i)?;
                    if !g.mutable {
                        return Err(self.err("global.set on immutable global"));
                    }
                    self.pop_expect(g.ty)?;
                    self.emit(Instr::GlobalSet(i));
                }
                op::I32_LOAD..=op::I64_STORE32 => {
                    let (size, ty, is_store) = mem_op_info(opcode).expect("range covered");
                    let align = r.u32()?;
                    let offset = r.u32()?;
                    if self.m.memory.is_none() {
                        return Err(self.err("memory access without memory"));
                    }
                    if align >= 32 || (1u64 << align) > size as u64 {
                        return Err(self.err("alignment larger than natural"));
                    }
                    if is_store {
                        self.pop_expect(ty)?;
                        self.pop_expect(ValType::I32)?;
                        self.emit(Instr::Store { op: opcode, offset });
                    } else {
                        self.pop_expect(ValType::I32)?;
                        self.push(Some(ty))?;
                        self.emit(Instr::Load { op: opcode, offset });
                    }
                }
                op::MEMORY_SIZE | op::MEMORY_GROW => {
                    if r.u8()? != 0 {
                        return Err(self.err("memory reserved byte"));
                    }
                    if self.m.memory.is_none() {
                        return Err(self.err("memory instruction without memory"));
                    }
                    if opcode == op::MEMORY_GROW {
                        self.pop_expect(ValType::I32)?;
                        self.emit(Instr::MemoryGrow);
                    } else {
                        self.emit(Instr::MemorySize);
                    }
                    self.push(Some(ValType::I32))?;
                }
                op::I32_CONST => {
                    let v = r.i32()?;
                    self.push(Some(ValType::I32))?;
                    self.emit(Instr::I32Const(v));
                }
                op::I64_CONST => {
                    let v = r.i64()?;
                    self.push(Some(ValType::I64))?;
                    self.emit(Instr::I64Const(v));
                }
                op::F32_CONST => {
                    let v = r.f32_bits()?;
                    self.push(Some(ValType::F32))?;
                    self.emit(Instr::F32Const(v));
                }
                op::F64_CONST => {
                    let v = r.f64_bits()?;
                    self.push(Some(ValType::F64))?;
                    self.emit(Instr::F64Const(v));
                }
                _ => {
                    let (ins, out) = numeric_sig(opcode).ok_or(GuestError::UnknownOpcode {
                        func: self.func,
                        offset: self.offset,
                        opcode,
                    })?;
                    for &t in ins.iter().rev() {
                        self.pop_expect(t)?;
                    }
                    self.push(Some(out))?;
                    self.emit(Instr::Num(opcode));
                }
            }
        }
    }
}
