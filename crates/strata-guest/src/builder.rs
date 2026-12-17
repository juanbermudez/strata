//! Programmatic `.wasm` assembler for tools, agents and tests.
//!
//! ```
//! use strata_guest::{op, Code, GuestInstance, NoHost, Val, ValType, WasmBuilder};
//!
//! let mut b = WasmBuilder::new();
//! let mut body = Code::new();
//! body.local_get(0).local_get(1).op(op::I32_ADD);
//! let add = b.func(&[ValType::I32, ValType::I32], &[ValType::I32], &[], &body);
//! b.export_func("add", add);
//! let mut g = GuestInstance::from_wasm(&b.build(), 100).unwrap();
//! let out = g.invoke("add", &[Val::I32(2), Val::I32(40)], &mut NoHost).unwrap();
//! assert_eq!(out, vec![Val::I32(42)]);
//! ```

use alloc::string::String;
use alloc::vec::Vec;

use crate::op;
use crate::vm::Val;
use crate::wasm_decode::{mem_op_info, FuncType, ValType};

/// Block signature for `block` / `loop` / `if`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BlockType {
    Empty,
    Value(ValType),
}

impl BlockType {
    fn byte(self) -> u8 {
        match self {
            Self::Empty => 0x40,
            Self::Value(t) => t.to_byte(),
        }
    }
}

pub fn write_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub fn write_i64(out: &mut Vec<u8>, mut v: i64) {
    loop {
        let byte = (v & 0x7F) as u8;
        v >>= 7;
        let done = (v == 0 && byte & 0x40 == 0) || (v == -1 && byte & 0x40 != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub fn write_i32(out: &mut Vec<u8>, v: i32) {
    write_i64(out, v as i64);
}

fn write_name(out: &mut Vec<u8>, s: &str) {
    write_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

/// Instruction stream for one function body (the final `end` is added by
/// [`WasmBuilder::func`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Code {
    bytes: Vec<u8>,
}

impl Code {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Any opcode without immediates (numeric ops, `drop`, `select`, ...).
    pub fn op(&mut self, opcode: u8) -> &mut Self {
        self.bytes.push(opcode);
        self
    }

    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(bytes);
        self
    }

    fn with_u32(&mut self, opcode: u8, v: u32) -> &mut Self {
        self.bytes.push(opcode);
        write_u32(&mut self.bytes, v);
        self
    }

    pub fn unreachable(&mut self) -> &mut Self {
        self.op(op::UNREACHABLE)
    }

    pub fn nop(&mut self) -> &mut Self {
        self.op(op::NOP)
    }

    pub fn block(&mut self, bt: BlockType) -> &mut Self {
        self.bytes.extend_from_slice(&[op::BLOCK, bt.byte()]);
        self
    }

    pub fn loop_(&mut self, bt: BlockType) -> &mut Self {
        self.bytes.extend_from_slice(&[op::LOOP, bt.byte()]);
        self
    }

    pub fn if_(&mut self, bt: BlockType) -> &mut Self {
        self.bytes.extend_from_slice(&[op::IF, bt.byte()]);
        self
    }

    pub fn else_(&mut self) -> &mut Self {
        self.op(op::ELSE)
    }

    pub fn end(&mut self) -> &mut Self {
        self.op(op::END)
    }

    pub fn br(&mut self, depth: u32) -> &mut Self {
        self.with_u32(op::BR, depth)
    }

    pub fn br_if(&mut self, depth: u32) -> &mut Self {
        self.with_u32(op::BR_IF, depth)
    }

    pub fn br_table(&mut self, targets: &[u32], default: u32) -> &mut Self {
        self.with_u32(op::BR_TABLE, targets.len() as u32);
        for &t in targets {
            write_u32(&mut self.bytes, t);
        }
        write_u32(&mut self.bytes, default);
        self
    }

    pub fn return_(&mut self) -> &mut Self {
        self.op(op::RETURN)
    }

    pub fn call(&mut self, func: u32) -> &mut Self {
        self.with_u32(op::CALL, func)
    }

    pub fn call_indirect(&mut self, type_idx: u32) -> &mut Self {
        self.with_u32(op::CALL_INDIRECT, type_idx);
        self.bytes.push(0x00);
        self
    }

    pub fn drop_(&mut self) -> &mut Self {
        self.op(op::DROP)
    }

    pub fn select(&mut self) -> &mut Self {
        self.op(op::SELECT)
    }

    pub fn local_get(&mut self, i: u32) -> &mut Self {
        self.with_u32(op::LOCAL_GET, i)
    }

    pub fn local_set(&mut self, i: u32) -> &mut Self {
        self.with_u32(op::LOCAL_SET, i)
    }

    pub fn local_tee(&mut self, i: u32) -> &mut Self {
        self.with_u32(op::LOCAL_TEE, i)
    }

    pub fn global_get(&mut self, i: u32) -> &mut Self {
        self.with_u32(op::GLOBAL_GET, i)
    }

    pub fn global_set(&mut self, i: u32) -> &mut Self {
        self.with_u32(op::GLOBAL_SET, i)
    }

    /// Memory load/store with natural alignment and a constant byte offset.
    pub fn mem(&mut self, opcode: u8, offset: u32) -> &mut Self {
        let (size, _, _) = mem_op_info(opcode).unwrap_or((1, ValType::I32, false));
        self.bytes.push(opcode);
        write_u32(&mut self.bytes, size.trailing_zeros());
        write_u32(&mut self.bytes, offset);
        self
    }

    pub fn memory_size(&mut self) -> &mut Self {
        self.bytes.extend_from_slice(&[op::MEMORY_SIZE, 0x00]);
        self
    }

    pub fn memory_grow(&mut self) -> &mut Self {
        self.bytes.extend_from_slice(&[op::MEMORY_GROW, 0x00]);
        self
    }

    pub fn i32_const(&mut self, v: i32) -> &mut Self {
        self.bytes.push(op::I32_CONST);
        write_i32(&mut self.bytes, v);
        self
    }

    pub fn i64_const(&mut self, v: i64) -> &mut Self {
        self.bytes.push(op::I64_CONST);
        write_i64(&mut self.bytes, v);
        self
    }

    pub fn f32_const(&mut self, v: f32) -> &mut Self {
        self.bytes.push(op::F32_CONST);
        self.bytes.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }

    pub fn f64_const(&mut self, v: f64) -> &mut Self {
        self.bytes.push(op::F64_CONST);
        self.bytes.extend_from_slice(&v.to_bits().to_le_bytes());
        self
    }
}

#[derive(Clone, Debug)]
struct BuiltFunc {
    type_idx: u32,
    locals: Vec<ValType>,
    body: Vec<u8>,
}

/// Assembles a WebAssembly v1 module. Declare imports before functions.
#[derive(Clone, Debug, Default)]
pub struct WasmBuilder {
    types: Vec<FuncType>,
    imports: Vec<(String, String, u32)>,
    funcs: Vec<BuiltFunc>,
    table: Option<(u32, Option<u32>)>,
    memory: Option<(u32, Option<u32>)>,
    globals: Vec<(ValType, bool, Val)>,
    exports: Vec<(String, u8, u32)>,
    start: Option<u32>,
    elems: Vec<(u32, Vec<u32>)>,
    data: Vec<(u32, Vec<u8>)>,
}

impl WasmBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Interns a function type and returns its index.
    pub fn type_index(&mut self, params: &[ValType], results: &[ValType]) -> u32 {
        let ft = FuncType {
            params: params.to_vec(),
            results: results.to_vec(),
        };
        if let Some(i) = self.types.iter().position(|t| *t == ft) {
            return i as u32;
        }
        self.types.push(ft);
        (self.types.len() - 1) as u32
    }

    /// Declares an imported function and returns its function index.
    ///
    /// # Panics
    /// If called after [`WasmBuilder::func`] (imports precede definitions).
    pub fn import_func(
        &mut self,
        module: &str,
        name: &str,
        params: &[ValType],
        results: &[ValType],
    ) -> u32 {
        assert!(self.funcs.is_empty(), "declare imports before functions");
        let t = self.type_index(params, results);
        self.imports.push((module.into(), name.into(), t));
        (self.imports.len() - 1) as u32
    }

    /// Adds a function (appending the final `end`) and returns its index.
    pub fn func(
        &mut self,
        params: &[ValType],
        results: &[ValType],
        locals: &[ValType],
        code: &Code,
    ) -> u32 {
        let type_idx = self.type_index(params, results);
        let mut body = code.bytes.clone();
        body.push(op::END);
        self.funcs.push(BuiltFunc {
            type_idx,
            locals: locals.to_vec(),
            body,
        });
        (self.imports.len() + self.funcs.len() - 1) as u32
    }

    pub fn memory(&mut self, min_pages: u32, max_pages: Option<u32>) -> &mut Self {
        self.memory = Some((min_pages, max_pages));
        self
    }

    pub fn table(&mut self, min: u32, max: Option<u32>) -> &mut Self {
        self.table = Some((min, max));
        self
    }

    pub fn elem(&mut self, offset: u32, funcs: &[u32]) -> &mut Self {
        self.elems.push((offset, funcs.to_vec()));
        self
    }

    pub fn global(&mut self, ty: ValType, mutable: bool, init: Val) -> u32 {
        self.globals.push((ty, mutable, init));
        (self.globals.len() - 1) as u32
    }

    pub fn data(&mut self, offset: u32, bytes: &[u8]) -> &mut Self {
        self.data.push((offset, bytes.to_vec()));
        self
    }

    pub fn start(&mut self, func: u32) -> &mut Self {
        self.start = Some(func);
        self
    }

    pub fn export_func(&mut self, name: &str, func: u32) -> &mut Self {
        self.exports.push((name.into(), 0, func));
        self
    }

    pub fn export_memory(&mut self, name: &str) -> &mut Self {
        self.exports.push((name.into(), 2, 0));
        self
    }

    pub fn export_global(&mut self, name: &str, global: u32) -> &mut Self {
        self.exports.push((name.into(), 3, global));
        self
    }

    fn section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
        out.push(id);
        write_u32(out, payload.len() as u32);
        out.extend_from_slice(payload);
    }

    fn limits(out: &mut Vec<u8>, min: u32, max: Option<u32>) {
        match max {
            Some(m) => {
                out.push(0x01);
                write_u32(out, min);
                write_u32(out, m);
            }
            None => {
                out.push(0x00);
                write_u32(out, min);
            }
        }
    }

    fn const_expr(out: &mut Vec<u8>, v: Val) {
        match v {
            Val::I32(x) => {
                out.push(op::I32_CONST);
                write_i32(out, x);
            }
            Val::I64(x) => {
                out.push(op::I64_CONST);
                write_i64(out, x);
            }
            Val::F32(x) => {
                out.push(op::F32_CONST);
                out.extend_from_slice(&x.to_le_bytes());
            }
            Val::F64(x) => {
                out.push(op::F64_CONST);
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
        out.push(op::END);
    }

    /// Encodes the module as a `.wasm` binary.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::from(*b"\0asm\x01\0\0\0");
        let mut p = Vec::new();

        if !self.types.is_empty() {
            write_u32(&mut p, self.types.len() as u32);
            for t in &self.types {
                p.push(0x60);
                write_u32(&mut p, t.params.len() as u32);
                p.extend(t.params.iter().map(|v| v.to_byte()));
                write_u32(&mut p, t.results.len() as u32);
                p.extend(t.results.iter().map(|v| v.to_byte()));
            }
            Self::section(&mut out, 1, &p);
        }
        if !self.imports.is_empty() {
            p.clear();
            write_u32(&mut p, self.imports.len() as u32);
            for (m, n, t) in &self.imports {
                write_name(&mut p, m);
                write_name(&mut p, n);
                p.push(0x00);
                write_u32(&mut p, *t);
            }
            Self::section(&mut out, 2, &p);
        }
        if !self.funcs.is_empty() {
            p.clear();
            write_u32(&mut p, self.funcs.len() as u32);
            for f in &self.funcs {
                write_u32(&mut p, f.type_idx);
            }
            Self::section(&mut out, 3, &p);
        }
        if let Some((min, max)) = self.table {
            p.clear();
            p.extend_from_slice(&[0x01, 0x70]);
            Self::limits(&mut p, min, max);
            Self::section(&mut out, 4, &p);
        }
        if let Some((min, max)) = self.memory {
            p.clear();
            p.push(0x01);
            Self::limits(&mut p, min, max);
            Self::section(&mut out, 5, &p);
        }
        if !self.globals.is_empty() {
            p.clear();
            write_u32(&mut p, self.globals.len() as u32);
            for &(ty, mutable, init) in &self.globals {
                p.push(ty.to_byte());
                p.push(mutable as u8);
                Self::const_expr(&mut p, init);
            }
            Self::section(&mut out, 6, &p);
        }
        if !self.exports.is_empty() {
            p.clear();
            write_u32(&mut p, self.exports.len() as u32);
            for (name, kind, idx) in &self.exports {
                write_name(&mut p, name);
                p.push(*kind);
                write_u32(&mut p, *idx);
            }
            Self::section(&mut out, 7, &p);
        }
        if let Some(s) = self.start {
            p.clear();
            write_u32(&mut p, s);
            Self::section(&mut out, 8, &p);
        }
        if !self.elems.is_empty() {
            p.clear();
            write_u32(&mut p, self.elems.len() as u32);
            for (offset, funcs) in &self.elems {
                write_u32(&mut p, 0);
                Self::const_expr(&mut p, Val::I32(*offset as i32));
                write_u32(&mut p, funcs.len() as u32);
                for &f in funcs {
                    write_u32(&mut p, f);
                }
            }
            Self::section(&mut out, 9, &p);
        }
        if !self.funcs.is_empty() {
            p.clear();
            write_u32(&mut p, self.funcs.len() as u32);
            for f in &self.funcs {
                let mut body = Vec::new();
                let mut groups: Vec<(u32, ValType)> = Vec::new();
                for &l in &f.locals {
                    match groups.last_mut() {
                        Some((n, t)) if *t == l => *n += 1,
                        _ => groups.push((1, l)),
                    }
                }
                write_u32(&mut body, groups.len() as u32);
                for (n, t) in groups {
                    write_u32(&mut body, n);
                    body.push(t.to_byte());
                }
                body.extend_from_slice(&f.body);
                write_u32(&mut p, body.len() as u32);
                p.extend_from_slice(&body);
            }
            Self::section(&mut out, 10, &p);
        }
        if !self.data.is_empty() {
            p.clear();
            write_u32(&mut p, self.data.len() as u32);
            for (offset, bytes) in &self.data {
                write_u32(&mut p, 0);
                Self::const_expr(&mut p, Val::I32(*offset as i32));
                write_u32(&mut p, bytes.len() as u32);
                p.extend_from_slice(bytes);
            }
            Self::section(&mut out, 11, &p);
        }
        out
    }
}
