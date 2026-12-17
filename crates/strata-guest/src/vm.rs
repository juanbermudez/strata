//! Fuel-metered deterministic interpreter, host bridge and rollback snapshots.

use alloc::string::String;
use alloc::vec::Vec;
use strata_core::DetHasher;

use crate::error::{GuestError, GuestTrap};
use crate::wasm_decode::{mem_op_info, Instr, Module, ValType};
use crate::{op, MAX_CALL_DEPTH, MAX_VALUE_STACK, PAGE_SIZE};

const CANON_NAN_F32: u32 = 0x7FC0_0000;
const CANON_NAN_F64: u64 = 0x7FF8_0000_0000_0000;

/// A WebAssembly value. Floats are stored as raw bits; every float produced by
/// arithmetic is NaN-canonicalized so results are bit-identical on all hosts.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Val {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
}

impl Val {
    pub fn ty(self) -> ValType {
        match self {
            Self::I32(_) => ValType::I32,
            Self::I64(_) => ValType::I64,
            Self::F32(_) => ValType::F32,
            Self::F64(_) => ValType::F64,
        }
    }

    pub fn zero(ty: ValType) -> Self {
        match ty {
            ValType::I32 => Self::I32(0),
            ValType::I64 => Self::I64(0),
            ValType::F32 => Self::F32(0),
            ValType::F64 => Self::F64(0),
        }
    }

    /// Canonical-NaN `f32` value.
    pub fn from_f32(v: f32) -> Self {
        Self::F32(canon32(v))
    }

    /// Canonical-NaN `f64` value.
    pub fn from_f64(v: f64) -> Self {
        Self::F64(canon64(v))
    }

    pub fn as_i32(self) -> Option<i32> {
        match self {
            Self::I32(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_i64(self) -> Option<i64> {
        match self {
            Self::I64(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_f32(self) -> Option<f32> {
        match self {
            Self::F32(v) => Some(f32::from_bits(v)),
            _ => None,
        }
    }

    pub fn as_f64(self) -> Option<f64> {
        match self {
            Self::F64(v) => Some(f64::from_bits(v)),
            _ => None,
        }
    }

    /// Same value with any NaN payload replaced by the canonical quiet NaN.
    pub fn canonical(self) -> Self {
        match self {
            Self::F32(b) => Self::from_f32(f32::from_bits(b)),
            Self::F64(b) => Self::from_f64(f64::from_bits(b)),
            v => v,
        }
    }

    fn hash_into(self, h: &mut DetHasher) {
        match self {
            Self::I32(v) => {
                h.write_u32(0);
                h.write_u32(v as u32);
            }
            Self::I64(v) => {
                h.write_u32(1);
                h.write_u64(v as u64);
            }
            Self::F32(v) => {
                h.write_u32(2);
                h.write_u32(v);
            }
            Self::F64(v) => {
                h.write_u32(3);
                h.write_u64(v);
            }
        }
    }
}

#[inline]
fn canon32(v: f32) -> u32 {
    if v.is_nan() {
        CANON_NAN_F32
    } else {
        v.to_bits()
    }
}

#[inline]
fn canon64(v: f64) -> u64 {
    if v.is_nan() {
        CANON_NAN_F64
    } else {
        v.to_bits()
    }
}

/// Host side of guest imports. `memory` is the guest's linear memory.
pub trait HostHandler {
    fn call_host(
        &mut self,
        module: &str,
        name: &str,
        args: &[Val],
        memory: &mut [u8],
    ) -> Result<Option<Val>, GuestTrap>;
}

/// Host with no imports: every call traps with [`GuestTrap::UnknownImport`].
#[derive(Copy, Clone, Debug, Default)]
pub struct NoHost;

impl HostHandler for NoHost {
    fn call_host(
        &mut self,
        module: &str,
        name: &str,
        _args: &[Val],
        _memory: &mut [u8],
    ) -> Result<Option<Val>, GuestTrap> {
        Err(GuestTrap::UnknownImport {
            module: module.into(),
            name: name.into(),
        })
    }
}

/// Rollback image of all mutable guest state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestSnapshot {
    pub memory: Vec<u8>,
    pub globals: Vec<Val>,
    pub table: Vec<Option<u32>>,
    pub fuel_remaining: u64,
    pub fuel_consumed: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Store {
    memory: Vec<u8>,
    max_pages: u32,
    globals: Vec<Val>,
    table: Vec<Option<u32>>,
    fuel_remaining: u64,
    fuel_consumed: u64,
}

/// An instantiated module plus its mutable state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestInstance {
    module: Module,
    store: Store,
}

impl GuestInstance {
    /// Decodes, validates and instantiates `wasm` with an initial fuel budget.
    pub fn from_wasm(wasm: &[u8], fuel: u64) -> Result<Self, GuestError> {
        Self::instantiate(Module::decode(wasm)?, fuel)
    }

    /// Allocates memory/globals/table and applies data and element segments.
    /// The start function (if any) is not run; see [`GuestInstance::run_start`].
    pub fn instantiate(module: Module, fuel: u64) -> Result<Self, GuestError> {
        let (pages, max_pages) = module
            .memory
            .map_or((0, 0), |l| (l.min, l.max.unwrap_or(l.min)));
        let mut memory = alloc::vec![0u8; pages as usize * PAGE_SIZE];
        for (i, seg) in module.data.iter().enumerate() {
            let start = seg.offset as usize;
            let end = start
                .checked_add(seg.bytes.len())
                .filter(|&e| e <= memory.len())
                .ok_or(GuestError::DataSegmentOutOfBounds { segment: i as u32 })?;
            memory[start..end].copy_from_slice(&seg.bytes);
        }
        let mut table = alloc::vec![None; module.table.map_or(0, |t| t.min as usize)];
        for (i, seg) in module.elems.iter().enumerate() {
            let start = seg.offset as usize;
            let end = start
                .checked_add(seg.funcs.len())
                .filter(|&e| e <= table.len())
                .ok_or(GuestError::ElementSegmentOutOfBounds { segment: i as u32 })?;
            for (slot, &f) in table[start..end].iter_mut().zip(seg.funcs.iter()) {
                *slot = Some(f);
            }
        }
        let globals = module.globals.iter().map(|g| g.init.canonical()).collect();
        Ok(Self {
            module,
            store: Store {
                memory,
                max_pages,
                globals,
                table,
                fuel_remaining: fuel,
                fuel_consumed: 0,
            },
        })
    }

    pub fn module(&self) -> &Module {
        &self.module
    }

    pub fn memory(&self) -> &[u8] {
        &self.store.memory
    }

    pub fn memory_mut(&mut self) -> &mut [u8] {
        &mut self.store.memory
    }

    pub fn globals(&self) -> &[Val] {
        &self.store.globals
    }

    /// Value of an exported global.
    pub fn exported_global(&self, name: &str) -> Option<Val> {
        let e = self.module.export(name)?;
        if e.kind != crate::wasm_decode::ExportKind::Global {
            return None;
        }
        self.store.globals.get(e.index as usize).copied()
    }

    pub fn fuel_remaining(&self) -> u64 {
        self.store.fuel_remaining
    }

    pub fn fuel_consumed(&self) -> u64 {
        self.store.fuel_consumed
    }

    pub fn set_fuel(&mut self, fuel: u64) {
        self.store.fuel_remaining = fuel;
    }

    pub fn add_fuel(&mut self, fuel: u64) {
        self.store.fuel_remaining = self.store.fuel_remaining.saturating_add(fuel);
    }

    /// Runs the module's start function, if declared.
    pub fn run_start(&mut self, host: &mut dyn HostHandler) -> Result<(), GuestTrap> {
        match self.module.start {
            Some(f) => self.call(f, &[], host).map(|_| ()),
            None => Ok(()),
        }
    }

    /// Calls an exported function by name.
    pub fn invoke(
        &mut self,
        export: &str,
        args: &[Val],
        host: &mut dyn HostHandler,
    ) -> Result<Vec<Val>, GuestTrap> {
        let f = self
            .module
            .exported_func(export)
            .ok_or_else(|| GuestTrap::ExportNotFound(export.into()))?;
        self.call(f, args, host)
    }

    /// Calls a function by index. Arguments must match its signature exactly.
    pub fn call(
        &mut self,
        func: u32,
        args: &[Val],
        host: &mut dyn HostHandler,
    ) -> Result<Vec<Val>, GuestTrap> {
        let ft = self
            .module
            .func_type(func)
            .ok_or(GuestTrap::ArgumentMismatch)?;
        if ft.params.len() != args.len() || ft.params.iter().zip(args).any(|(t, a)| a.ty() != *t) {
            return Err(GuestTrap::ArgumentMismatch);
        }
        let args: Vec<Val> = args.iter().map(|a| a.canonical()).collect();
        execute(&self.module, &mut self.store, func, args, host)
    }

    pub fn snapshot(&self) -> GuestSnapshot {
        GuestSnapshot {
            memory: self.store.memory.clone(),
            globals: self.store.globals.clone(),
            table: self.store.table.clone(),
            fuel_remaining: self.store.fuel_remaining,
            fuel_consumed: self.store.fuel_consumed,
        }
    }

    /// Restores a snapshot taken from an instance of the same module.
    pub fn restore(&mut self, snap: &GuestSnapshot) -> Result<(), GuestTrap> {
        let s = &self.store;
        let shape_ok = snap.globals.len() == s.globals.len()
            && snap
                .globals
                .iter()
                .zip(s.globals.iter())
                .all(|(a, b)| a.ty() == b.ty())
            && snap.table.len() == s.table.len()
            && snap.memory.len() % PAGE_SIZE == 0
            && snap.memory.len() <= s.max_pages as usize * PAGE_SIZE;
        if !shape_ok {
            return Err(GuestTrap::SnapshotMismatch);
        }
        let st = &mut self.store;
        st.memory.clear();
        st.memory.extend_from_slice(&snap.memory);
        st.globals.copy_from_slice(&snap.globals);
        st.table.copy_from_slice(&snap.table);
        st.fuel_remaining = snap.fuel_remaining;
        st.fuel_consumed = snap.fuel_consumed;
        Ok(())
    }

    /// Deterministic digest of memory, globals, table and fuel.
    pub fn state_hash(&self) -> u64 {
        let mut h = DetHasher::new();
        self.hash_into(&mut h);
        h.finish()
    }

    pub fn hash_into(&self, h: &mut DetHasher) {
        let st = &self.store;
        h.write_u64(st.memory.len() as u64);
        let mut chunks = st.memory.chunks_exact(8);
        for c in &mut chunks {
            let mut a = [0u8; 8];
            a.copy_from_slice(c);
            h.write_u64(u64::from_le_bytes(a));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut a = [0u8; 8];
            a[..rem.len()].copy_from_slice(rem);
            h.write_u64(u64::from_le_bytes(a));
        }
        h.write_u64(st.globals.len() as u64);
        for g in &st.globals {
            g.hash_into(h);
        }
        h.write_u64(st.table.len() as u64);
        for t in &st.table {
            h.write_u64(t.map_or(0, |f| f as u64 + 1));
        }
        h.write_u64(st.fuel_remaining);
        h.write_u64(st.fuel_consumed);
    }
}

// ---------------------------------------------------------------------------
// Interpreter
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug)]
struct Label {
    height: u32,
    arity: u8,
    cont: u32,
}

#[derive(Copy, Clone, Debug)]
struct Frame {
    body: u32,
    pc: u32,
    locals_base: u32,
    label_base: u32,
    stack_base: u32,
    arity: u8,
}

#[derive(Default)]
struct Machine {
    stack: Vec<Val>,
    locals: Vec<Val>,
    labels: Vec<Label>,
    frames: Vec<Frame>,
}

const UNDERFLOW: GuestTrap = GuestTrap::Internal("operand stack underflow");
const BAD_TYPE: GuestTrap = GuestTrap::Internal("operand type mismatch");

impl Machine {
    #[inline]
    fn pop(&mut self) -> Result<Val, GuestTrap> {
        self.stack.pop().ok_or(UNDERFLOW)
    }

    #[inline]
    fn pop_i32(&mut self) -> Result<i32, GuestTrap> {
        match self.pop()? {
            Val::I32(v) => Ok(v),
            _ => Err(BAD_TYPE),
        }
    }

    #[inline]
    fn pop_i64(&mut self) -> Result<i64, GuestTrap> {
        match self.pop()? {
            Val::I64(v) => Ok(v),
            _ => Err(BAD_TYPE),
        }
    }

    #[inline]
    fn pop_f32(&mut self) -> Result<f32, GuestTrap> {
        match self.pop()? {
            Val::F32(v) => Ok(f32::from_bits(v)),
            _ => Err(BAD_TYPE),
        }
    }

    #[inline]
    fn pop_f64(&mut self) -> Result<f64, GuestTrap> {
        match self.pop()? {
            Val::F64(v) => Ok(f64::from_bits(v)),
            _ => Err(BAD_TYPE),
        }
    }

    #[inline]
    fn push(&mut self, v: Val) {
        self.stack.push(v);
    }

    fn push_frame(&mut self, module: &Module, func: u32) -> Result<(), GuestTrap> {
        let body_idx = func as usize - module.imports.len();
        let body = module
            .bodies
            .get(body_idx)
            .ok_or(GuestTrap::Internal("missing body"))?;
        let ft = &module.types[body.type_idx as usize];
        if self.frames.len() >= MAX_CALL_DEPTH {
            return Err(GuestTrap::CallStackExhausted);
        }
        let need =
            self.stack.len() + self.locals.len() + body.locals.len() + body.max_operands as usize;
        if need > MAX_VALUE_STACK {
            return Err(GuestTrap::ValueStackExhausted);
        }
        let np = ft.params.len();
        let split = self.stack.len().checked_sub(np).ok_or(UNDERFLOW)?;
        let locals_base = self.locals.len() as u32;
        self.locals.extend(self.stack.drain(split..));
        self.locals
            .extend(body.locals.iter().map(|&t| Val::zero(t)));
        let arity = ft.results.len() as u8;
        let stack_base = self.stack.len() as u32;
        let label_base = self.labels.len() as u32;
        self.labels.push(Label {
            height: stack_base,
            arity,
            cont: body.code.len() as u32,
        });
        self.frames.push(Frame {
            body: body_idx as u32,
            pc: 0,
            locals_base,
            label_base,
            stack_base,
            arity,
        });
        Ok(())
    }

    fn pop_frame(&mut self) -> Result<(), GuestTrap> {
        let fr = self.frames.pop().ok_or(GuestTrap::Internal("no frame"))?;
        let top = self
            .stack
            .len()
            .checked_sub(fr.arity as usize)
            .filter(|&t| t >= fr.stack_base as usize)
            .ok_or(UNDERFLOW)?;
        self.stack.drain(fr.stack_base as usize..top);
        self.labels.truncate(fr.label_base as usize);
        self.locals.truncate(fr.locals_base as usize);
        Ok(())
    }

    /// Unwinds to the label `depth` levels up and returns its continuation pc.
    fn branch(&mut self, depth: u32) -> Result<u32, GuestTrap> {
        let li = self
            .labels
            .len()
            .checked_sub(1 + depth as usize)
            .ok_or(GuestTrap::Internal("label underflow"))?;
        let l = self.labels[li];
        let top = self
            .stack
            .len()
            .checked_sub(l.arity as usize)
            .filter(|&t| t >= l.height as usize)
            .ok_or(UNDERFLOW)?;
        self.stack.drain(l.height as usize..top);
        self.labels.truncate(li);
        Ok(l.cont)
    }
}

fn call_host(
    module: &Module,
    st: &mut Store,
    m: &mut Machine,
    func: u32,
    host: &mut dyn HostHandler,
) -> Result<(), GuestTrap> {
    let imp = &module.imports[func as usize];
    let ft = &module.types[imp.type_idx as usize];
    let split = m
        .stack
        .len()
        .checked_sub(ft.params.len())
        .ok_or(UNDERFLOW)?;
    let args: Vec<Val> = m.stack.drain(split..).collect();
    let ret = host.call_host(&imp.module, &imp.name, &args, &mut st.memory)?;
    match (ret, ft.result()) {
        (None, None) => Ok(()),
        (Some(v), Some(t)) if v.ty() == t => {
            m.push(v.canonical());
            Ok(())
        }
        _ => Err(GuestTrap::HostSignatureMismatch {
            module: imp.module.clone(),
            name: imp.name.clone(),
        }),
    }
}

#[inline]
fn effective_addr(base: i32, offset: u32, size: u32, len: usize) -> Result<usize, GuestTrap> {
    let a = base as u32 as u64 + offset as u64;
    if a + size as u64 > len as u64 {
        Err(GuestTrap::OutOfBoundsMemory)
    } else {
        Ok(a as usize)
    }
}

fn execute(
    module: &Module,
    st: &mut Store,
    func: u32,
    args: Vec<Val>,
    host: &mut dyn HostHandler,
) -> Result<Vec<Val>, GuestTrap> {
    let mut m = Machine {
        stack: args,
        ..Machine::default()
    };
    let n_imports = module.imports.len() as u32;
    if func < n_imports {
        if st.fuel_remaining == 0 {
            return Err(GuestTrap::OutOfFuel);
        }
        st.fuel_remaining -= 1;
        st.fuel_consumed += 1;
        call_host(module, st, &mut m, func, host)?;
        return Ok(m.stack);
    }
    m.push_frame(module, func)?;

    while let Some(fi) = m.frames.len().checked_sub(1) {
        let Frame { body, pc, .. } = m.frames[fi];
        let fb = &module.bodies[body as usize];
        let code = &fb.code;
        if pc as usize >= code.len() {
            m.pop_frame()?;
            continue;
        }
        if st.fuel_remaining == 0 {
            return Err(GuestTrap::OutOfFuel);
        }
        st.fuel_remaining -= 1;
        st.fuel_consumed += 1;
        let ins = code[pc as usize];
        let mut next = pc + 1;
        match ins {
            Instr::Unreachable => return Err(GuestTrap::Unreachable),
            Instr::Nop => {}
            Instr::Block { end, arity } => m.labels.push(Label {
                height: m.stack.len() as u32,
                arity,
                cont: end + 1,
            }),
            Instr::Loop => m.labels.push(Label {
                height: m.stack.len() as u32,
                arity: 0,
                cont: pc,
            }),
            Instr::If {
                else_at,
                end,
                arity,
            } => {
                let c = m.pop_i32()?;
                m.labels.push(Label {
                    height: m.stack.len() as u32,
                    arity,
                    cont: end + 1,
                });
                if c == 0 {
                    next = if else_at != end { else_at + 1 } else { end };
                }
            }
            Instr::Else { end } => next = end,
            Instr::End => {
                m.labels.pop();
            }
            Instr::Br(d) => next = m.branch(d)?,
            Instr::BrIf(d) => {
                if m.pop_i32()? != 0 {
                    next = m.branch(d)?;
                }
            }
            Instr::BrTable(t) => {
                let i = m.pop_i32()? as u32 as usize;
                let table = &fb.br_tables[t as usize];
                let last = table.len() - 1;
                next = m.branch(table[i.min(last)])?;
            }
            Instr::Return => {
                let depth = m.labels.len() as u32 - m.frames[fi].label_base - 1;
                next = m.branch(depth)?;
            }
            Instr::Call(f) => {
                m.frames[fi].pc = next;
                if f < n_imports {
                    call_host(module, st, &mut m, f, host)?;
                } else {
                    m.push_frame(module, f)?;
                }
                continue;
            }
            Instr::CallIndirect(type_idx) => {
                let i = m.pop_i32()? as u32 as usize;
                let f = match st.table.get(i) {
                    None => return Err(GuestTrap::UndefinedElement),
                    Some(None) => return Err(GuestTrap::UninitializedElement),
                    Some(Some(f)) => *f,
                };
                let want = &module.types[type_idx as usize];
                if module.func_type(f) != Some(want) {
                    return Err(GuestTrap::IndirectCallTypeMismatch);
                }
                m.frames[fi].pc = next;
                if f < n_imports {
                    call_host(module, st, &mut m, f, host)?;
                } else {
                    m.push_frame(module, f)?;
                }
                continue;
            }
            Instr::Drop => {
                m.pop()?;
            }
            Instr::Select => {
                let c = m.pop_i32()?;
                let b = m.pop()?;
                let a = m.pop()?;
                m.push(if c != 0 { a } else { b });
            }
            Instr::LocalGet(i) => {
                let v = m.locals[(m.frames[fi].locals_base + i) as usize];
                m.push(v);
            }
            Instr::LocalSet(i) => {
                let v = m.pop()?;
                m.locals[(m.frames[fi].locals_base + i) as usize] = v;
            }
            Instr::LocalTee(i) => {
                let v = *m.stack.last().ok_or(UNDERFLOW)?;
                m.locals[(m.frames[fi].locals_base + i) as usize] = v;
            }
            Instr::GlobalGet(i) => m.push(st.globals[i as usize]),
            Instr::GlobalSet(i) => st.globals[i as usize] = m.pop()?,
            Instr::Load { op, offset } => {
                let (size, _, _) = mem_op_info(op).ok_or(GuestTrap::Internal("load op"))?;
                let base = m.pop_i32()?;
                let a = effective_addr(base, offset, size, st.memory.len())?;
                let mut buf = [0u8; 8];
                buf[..size as usize].copy_from_slice(&st.memory[a..a + size as usize]);
                let raw = u64::from_le_bytes(buf);
                m.push(load_value(op, raw));
            }
            Instr::Store { op, offset } => {
                let (size, _, _) = mem_op_info(op).ok_or(GuestTrap::Internal("store op"))?;
                let raw = match m.pop()? {
                    Val::I32(v) => v as u32 as u64,
                    Val::I64(v) => v as u64,
                    Val::F32(v) => v as u64,
                    Val::F64(v) => v,
                };
                let base = m.pop_i32()?;
                let a = effective_addr(base, offset, size, st.memory.len())?;
                st.memory[a..a + size as usize]
                    .copy_from_slice(&raw.to_le_bytes()[..size as usize]);
            }
            Instr::MemorySize => m.push(Val::I32((st.memory.len() / PAGE_SIZE) as i32)),
            Instr::MemoryGrow => {
                let delta = m.pop_i32()? as u32 as u64;
                let cur = (st.memory.len() / PAGE_SIZE) as u64;
                if cur + delta <= st.max_pages as u64 {
                    st.memory.resize(((cur + delta) as usize) * PAGE_SIZE, 0);
                    m.push(Val::I32(cur as i32));
                } else {
                    m.push(Val::I32(-1));
                }
            }
            Instr::I32Const(v) => m.push(Val::I32(v)),
            Instr::I64Const(v) => m.push(Val::I64(v)),
            Instr::F32Const(v) => m.push(Val::F32(v)),
            Instr::F64Const(v) => m.push(Val::F64(v)),
            Instr::Num(o) => numeric(&mut m, o)?,
        }
        if let Some(fr) = m.frames.get_mut(fi) {
            fr.pc = next;
        }
    }
    Ok(m.stack)
}

fn load_value(opcode: u8, raw: u64) -> Val {
    match opcode {
        op::I32_LOAD => Val::I32(raw as u32 as i32),
        op::I64_LOAD => Val::I64(raw as i64),
        op::F32_LOAD => Val::F32(raw as u32),
        op::F64_LOAD => Val::F64(raw),
        op::I32_LOAD8_S => Val::I32(raw as u8 as i8 as i32),
        op::I32_LOAD8_U => Val::I32(raw as u8 as i32),
        op::I32_LOAD16_S => Val::I32(raw as u16 as i16 as i32),
        op::I32_LOAD16_U => Val::I32(raw as u16 as i32),
        op::I64_LOAD8_S => Val::I64(raw as u8 as i8 as i64),
        op::I64_LOAD8_U => Val::I64(raw as u8 as i64),
        op::I64_LOAD16_S => Val::I64(raw as u16 as i16 as i64),
        op::I64_LOAD16_U => Val::I64(raw as u16 as i64),
        op::I64_LOAD32_S => Val::I64(raw as u32 as i32 as i64),
        _ => Val::I64(raw as u32 as i64), // I64_LOAD32_U
    }
}

// ---------------------------------------------------------------------------
// Deterministic float helpers (no libm)
// ---------------------------------------------------------------------------

fn copysign32(mag: f32, sign: f32) -> f32 {
    f32::from_bits((mag.to_bits() & 0x7FFF_FFFF) | (sign.to_bits() & 0x8000_0000))
}

fn copysign64(mag: f64, sign: f64) -> f64 {
    f64::from_bits((mag.to_bits() & !(1u64 << 63)) | (sign.to_bits() & (1u64 << 63)))
}

fn trunc32(x: f32) -> f32 {
    if !x.is_finite() || f32::from_bits(x.to_bits() & 0x7FFF_FFFF) >= 8_388_608.0 {
        return x;
    }
    copysign32((x as i32) as f32, x)
}

fn floor32(x: f32) -> f32 {
    let t = trunc32(x);
    if t > x {
        t - 1.0
    } else {
        t
    }
}

fn ceil32(x: f32) -> f32 {
    let t = trunc32(x);
    if t < x {
        copysign32(t + 1.0, x)
    } else {
        t
    }
}

fn nearest32(x: f32) -> f32 {
    const C: f32 = 8_388_608.0;
    if !x.is_finite() || f32::from_bits(x.to_bits() & 0x7FFF_FFFF) >= C {
        return x;
    }
    let r = if x >= 0.0 { (x + C) - C } else { (x - C) + C };
    copysign32(r, x)
}

fn trunc64(x: f64) -> f64 {
    if !x.is_finite() || f64::from_bits(x.to_bits() & !(1u64 << 63)) >= 4_503_599_627_370_496.0 {
        return x;
    }
    copysign64((x as i64) as f64, x)
}

fn floor64(x: f64) -> f64 {
    let t = trunc64(x);
    if t > x {
        t - 1.0
    } else {
        t
    }
}

fn ceil64(x: f64) -> f64 {
    let t = trunc64(x);
    if t < x {
        copysign64(t + 1.0, x)
    } else {
        t
    }
}

fn nearest64(x: f64) -> f64 {
    const C: f64 = 4_503_599_627_370_496.0;
    if !x.is_finite() || f64::from_bits(x.to_bits() & !(1u64 << 63)) >= C {
        return x;
    }
    let r = if x >= 0.0 { (x + C) - C } else { (x - C) + C };
    copysign64(r, x)
}

/// `f32.sqrt` with WebAssembly edge cases; finite positives use `strata_core::math::sqrt_f32`.
fn sqrt32(x: f32) -> f32 {
    if x.is_nan() || x < 0.0 {
        f32::NAN
    } else if x == 0.0 || x == f32::INFINITY {
        x
    } else {
        strata_core::math::sqrt_f32(x)
    }
}

/// Deterministic Newton-Raphson `f64` square root.
fn sqrt64(x: f64) -> f64 {
    if x.is_nan() || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || x == f64::INFINITY {
        return x;
    }
    let mut y = f64::from_bits((x.to_bits() >> 1) + 0x1FF8_0000_0000_0000);
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

fn fmin32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}

fn fmax32(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        f32::NAN
    } else if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}

fn fmin64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        f64::from_bits(a.to_bits() | b.to_bits())
    } else if a < b {
        a
    } else {
        b
    }
}

fn fmax64(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a == b {
        f64::from_bits(a.to_bits() & b.to_bits())
    } else if a > b {
        a
    } else {
        b
    }
}

/// Range-checks a float before truncation to an integer.
fn trunc_check(v: f64, lo_exclusive: f64, hi_exclusive: f64) -> Result<(), GuestTrap> {
    if v.is_nan() {
        Err(GuestTrap::InvalidConversionToInteger)
    } else if v > lo_exclusive && v < hi_exclusive {
        Ok(())
    } else {
        Err(GuestTrap::IntegerOverflow)
    }
}

const I32_LO: f64 = -2_147_483_649.0;
const I32_HI: f64 = 2_147_483_648.0;
const U32_HI: f64 = 4_294_967_296.0;
const I64_HI: f64 = 9_223_372_036_854_775_808.0;
const U64_HI: f64 = 18_446_744_073_709_551_616.0;

fn i64_trunc_check(v: f64) -> Result<(), GuestTrap> {
    if v.is_nan() {
        Err(GuestTrap::InvalidConversionToInteger)
    } else if (-I64_HI..I64_HI).contains(&v) {
        Ok(())
    } else {
        Err(GuestTrap::IntegerOverflow)
    }
}

#[inline]
fn b(v: bool) -> Val {
    Val::I32(v as i32)
}

fn numeric(m: &mut Machine, o: u8) -> Result<(), GuestTrap> {
    macro_rules! un {
        ($pop:ident, |$a:ident| $e:expr) => {{
            let $a = m.$pop()?;
            m.push($e);
        }};
    }
    macro_rules! bin {
        ($pop:ident, |$a:ident, $b:ident| $e:expr) => {{
            let $b = m.$pop()?;
            let $a = m.$pop()?;
            m.push($e);
        }};
    }
    match o {
        op::I32_EQZ => un!(pop_i32, |a| b(a == 0)),
        op::I32_EQ => bin!(pop_i32, |a, c| b(a == c)),
        op::I32_NE => bin!(pop_i32, |a, c| b(a != c)),
        op::I32_LT_S => bin!(pop_i32, |a, c| b(a < c)),
        op::I32_LT_U => bin!(pop_i32, |a, c| b((a as u32) < (c as u32))),
        op::I32_GT_S => bin!(pop_i32, |a, c| b(a > c)),
        op::I32_GT_U => bin!(pop_i32, |a, c| b((a as u32) > (c as u32))),
        op::I32_LE_S => bin!(pop_i32, |a, c| b(a <= c)),
        op::I32_LE_U => bin!(pop_i32, |a, c| b((a as u32) <= (c as u32))),
        op::I32_GE_S => bin!(pop_i32, |a, c| b(a >= c)),
        op::I32_GE_U => bin!(pop_i32, |a, c| b((a as u32) >= (c as u32))),
        op::I64_EQZ => un!(pop_i64, |a| b(a == 0)),
        op::I64_EQ => bin!(pop_i64, |a, c| b(a == c)),
        op::I64_NE => bin!(pop_i64, |a, c| b(a != c)),
        op::I64_LT_S => bin!(pop_i64, |a, c| b(a < c)),
        op::I64_LT_U => bin!(pop_i64, |a, c| b((a as u64) < (c as u64))),
        op::I64_GT_S => bin!(pop_i64, |a, c| b(a > c)),
        op::I64_GT_U => bin!(pop_i64, |a, c| b((a as u64) > (c as u64))),
        op::I64_LE_S => bin!(pop_i64, |a, c| b(a <= c)),
        op::I64_LE_U => bin!(pop_i64, |a, c| b((a as u64) <= (c as u64))),
        op::I64_GE_S => bin!(pop_i64, |a, c| b(a >= c)),
        op::I64_GE_U => bin!(pop_i64, |a, c| b((a as u64) >= (c as u64))),
        op::F32_EQ => bin!(pop_f32, |a, c| b(a == c)),
        op::F32_NE => bin!(pop_f32, |a, c| b(a != c)),
        op::F32_LT => bin!(pop_f32, |a, c| b(a < c)),
        op::F32_GT => bin!(pop_f32, |a, c| b(a > c)),
        op::F32_LE => bin!(pop_f32, |a, c| b(a <= c)),
        op::F32_GE => bin!(pop_f32, |a, c| b(a >= c)),
        op::F64_EQ => bin!(pop_f64, |a, c| b(a == c)),
        op::F64_NE => bin!(pop_f64, |a, c| b(a != c)),
        op::F64_LT => bin!(pop_f64, |a, c| b(a < c)),
        op::F64_GT => bin!(pop_f64, |a, c| b(a > c)),
        op::F64_LE => bin!(pop_f64, |a, c| b(a <= c)),
        op::F64_GE => bin!(pop_f64, |a, c| b(a >= c)),

        op::I32_CLZ => un!(pop_i32, |a| Val::I32(a.leading_zeros() as i32)),
        op::I32_CTZ => un!(pop_i32, |a| Val::I32(a.trailing_zeros() as i32)),
        op::I32_POPCNT => un!(pop_i32, |a| Val::I32(a.count_ones() as i32)),
        op::I32_ADD => bin!(pop_i32, |a, c| Val::I32(a.wrapping_add(c))),
        op::I32_SUB => bin!(pop_i32, |a, c| Val::I32(a.wrapping_sub(c))),
        op::I32_MUL => bin!(pop_i32, |a, c| Val::I32(a.wrapping_mul(c))),
        op::I32_DIV_S => bin!(pop_i32, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            if a == i32::MIN && c == -1 {
                return Err(GuestTrap::IntegerOverflow);
            }
            Val::I32(a / c)
        }),
        op::I32_DIV_U => bin!(pop_i32, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I32(((a as u32) / (c as u32)) as i32)
        }),
        op::I32_REM_S => bin!(pop_i32, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I32(a.wrapping_rem(c))
        }),
        op::I32_REM_U => bin!(pop_i32, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I32(((a as u32) % (c as u32)) as i32)
        }),
        op::I32_AND => bin!(pop_i32, |a, c| Val::I32(a & c)),
        op::I32_OR => bin!(pop_i32, |a, c| Val::I32(a | c)),
        op::I32_XOR => bin!(pop_i32, |a, c| Val::I32(a ^ c)),
        op::I32_SHL => bin!(pop_i32, |a, c| Val::I32(a.wrapping_shl(c as u32))),
        op::I32_SHR_S => bin!(pop_i32, |a, c| Val::I32(a.wrapping_shr(c as u32))),
        op::I32_SHR_U => bin!(pop_i32, |a, c| Val::I32(
            (a as u32).wrapping_shr(c as u32) as i32
        )),
        op::I32_ROTL => bin!(pop_i32, |a, c| Val::I32(
            (a as u32).rotate_left(c as u32 & 31) as i32
        )),
        op::I32_ROTR => bin!(pop_i32, |a, c| Val::I32(
            (a as u32).rotate_right(c as u32 & 31) as i32
        )),

        op::I64_CLZ => un!(pop_i64, |a| Val::I64(a.leading_zeros() as i64)),
        op::I64_CTZ => un!(pop_i64, |a| Val::I64(a.trailing_zeros() as i64)),
        op::I64_POPCNT => un!(pop_i64, |a| Val::I64(a.count_ones() as i64)),
        op::I64_ADD => bin!(pop_i64, |a, c| Val::I64(a.wrapping_add(c))),
        op::I64_SUB => bin!(pop_i64, |a, c| Val::I64(a.wrapping_sub(c))),
        op::I64_MUL => bin!(pop_i64, |a, c| Val::I64(a.wrapping_mul(c))),
        op::I64_DIV_S => bin!(pop_i64, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            if a == i64::MIN && c == -1 {
                return Err(GuestTrap::IntegerOverflow);
            }
            Val::I64(a / c)
        }),
        op::I64_DIV_U => bin!(pop_i64, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I64(((a as u64) / (c as u64)) as i64)
        }),
        op::I64_REM_S => bin!(pop_i64, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I64(a.wrapping_rem(c))
        }),
        op::I64_REM_U => bin!(pop_i64, |a, c| {
            if c == 0 {
                return Err(GuestTrap::DivideByZero);
            }
            Val::I64(((a as u64) % (c as u64)) as i64)
        }),
        op::I64_AND => bin!(pop_i64, |a, c| Val::I64(a & c)),
        op::I64_OR => bin!(pop_i64, |a, c| Val::I64(a | c)),
        op::I64_XOR => bin!(pop_i64, |a, c| Val::I64(a ^ c)),
        op::I64_SHL => bin!(pop_i64, |a, c| Val::I64(a.wrapping_shl(c as u32))),
        op::I64_SHR_S => bin!(pop_i64, |a, c| Val::I64(a.wrapping_shr(c as u32))),
        op::I64_SHR_U => bin!(pop_i64, |a, c| Val::I64(
            (a as u64).wrapping_shr(c as u32) as i64
        )),
        op::I64_ROTL => bin!(pop_i64, |a, c| Val::I64(
            (a as u64).rotate_left(c as u32 & 63) as i64
        )),
        op::I64_ROTR => bin!(pop_i64, |a, c| Val::I64(
            (a as u64).rotate_right(c as u32 & 63) as i64
        )),

        op::F32_ABS => un!(pop_f32, |a| Val::F32(a.to_bits() & 0x7FFF_FFFF)),
        op::F32_NEG => un!(pop_f32, |a| Val::F32(a.to_bits() ^ 0x8000_0000)),
        op::F32_CEIL => un!(pop_f32, |a| Val::from_f32(ceil32(a))),
        op::F32_FLOOR => un!(pop_f32, |a| Val::from_f32(floor32(a))),
        op::F32_TRUNC => un!(pop_f32, |a| Val::from_f32(trunc32(a))),
        op::F32_NEAREST => un!(pop_f32, |a| Val::from_f32(nearest32(a))),
        op::F32_SQRT => un!(pop_f32, |a| Val::from_f32(sqrt32(a))),
        op::F32_ADD => bin!(pop_f32, |a, c| Val::from_f32(a + c)),
        op::F32_SUB => bin!(pop_f32, |a, c| Val::from_f32(a - c)),
        op::F32_MUL => bin!(pop_f32, |a, c| Val::from_f32(a * c)),
        op::F32_DIV => bin!(pop_f32, |a, c| Val::from_f32(a / c)),
        op::F32_MIN => bin!(pop_f32, |a, c| Val::from_f32(fmin32(a, c))),
        op::F32_MAX => bin!(pop_f32, |a, c| Val::from_f32(fmax32(a, c))),
        op::F32_COPYSIGN => bin!(pop_f32, |a, c| Val::F32(copysign32(a, c).to_bits())),

        op::F64_ABS => un!(pop_f64, |a| Val::F64(a.to_bits() & !(1u64 << 63))),
        op::F64_NEG => un!(pop_f64, |a| Val::F64(a.to_bits() ^ (1u64 << 63))),
        op::F64_CEIL => un!(pop_f64, |a| Val::from_f64(ceil64(a))),
        op::F64_FLOOR => un!(pop_f64, |a| Val::from_f64(floor64(a))),
        op::F64_TRUNC => un!(pop_f64, |a| Val::from_f64(trunc64(a))),
        op::F64_NEAREST => un!(pop_f64, |a| Val::from_f64(nearest64(a))),
        op::F64_SQRT => un!(pop_f64, |a| Val::from_f64(sqrt64(a))),
        op::F64_ADD => bin!(pop_f64, |a, c| Val::from_f64(a + c)),
        op::F64_SUB => bin!(pop_f64, |a, c| Val::from_f64(a - c)),
        op::F64_MUL => bin!(pop_f64, |a, c| Val::from_f64(a * c)),
        op::F64_DIV => bin!(pop_f64, |a, c| Val::from_f64(a / c)),
        op::F64_MIN => bin!(pop_f64, |a, c| Val::from_f64(fmin64(a, c))),
        op::F64_MAX => bin!(pop_f64, |a, c| Val::from_f64(fmax64(a, c))),
        op::F64_COPYSIGN => bin!(pop_f64, |a, c| Val::F64(copysign64(a, c).to_bits())),

        op::I32_WRAP_I64 => un!(pop_i64, |a| Val::I32(a as i32)),
        op::I32_TRUNC_F32_S => un!(pop_f32, |a| {
            trunc_check(a as f64, I32_LO, I32_HI)?;
            Val::I32(a as i32)
        }),
        op::I32_TRUNC_F32_U => un!(pop_f32, |a| {
            trunc_check(a as f64, -1.0, U32_HI)?;
            Val::I32(a as u32 as i32)
        }),
        op::I32_TRUNC_F64_S => un!(pop_f64, |a| {
            trunc_check(a, I32_LO, I32_HI)?;
            Val::I32(a as i32)
        }),
        op::I32_TRUNC_F64_U => un!(pop_f64, |a| {
            trunc_check(a, -1.0, U32_HI)?;
            Val::I32(a as u32 as i32)
        }),
        op::I64_EXTEND_I32_S => un!(pop_i32, |a| Val::I64(a as i64)),
        op::I64_EXTEND_I32_U => un!(pop_i32, |a| Val::I64(a as u32 as i64)),
        op::I64_TRUNC_F32_S => un!(pop_f32, |a| {
            i64_trunc_check(a as f64)?;
            Val::I64(a as i64)
        }),
        op::I64_TRUNC_F32_U => un!(pop_f32, |a| {
            trunc_check(a as f64, -1.0, U64_HI)?;
            Val::I64(a as u64 as i64)
        }),
        op::I64_TRUNC_F64_S => un!(pop_f64, |a| {
            i64_trunc_check(a)?;
            Val::I64(a as i64)
        }),
        op::I64_TRUNC_F64_U => un!(pop_f64, |a| {
            trunc_check(a, -1.0, U64_HI)?;
            Val::I64(a as u64 as i64)
        }),
        op::F32_CONVERT_I32_S => un!(pop_i32, |a| Val::from_f32(a as f32)),
        op::F32_CONVERT_I32_U => un!(pop_i32, |a| Val::from_f32(a as u32 as f32)),
        op::F32_CONVERT_I64_S => un!(pop_i64, |a| Val::from_f32(a as f32)),
        op::F32_CONVERT_I64_U => un!(pop_i64, |a| Val::from_f32(a as u64 as f32)),
        op::F32_DEMOTE_F64 => un!(pop_f64, |a| Val::from_f32(a as f32)),
        op::F64_CONVERT_I32_S => un!(pop_i32, |a| Val::from_f64(a as f64)),
        op::F64_CONVERT_I32_U => un!(pop_i32, |a| Val::from_f64(a as u32 as f64)),
        op::F64_CONVERT_I64_S => un!(pop_i64, |a| Val::from_f64(a as f64)),
        op::F64_CONVERT_I64_U => un!(pop_i64, |a| Val::from_f64(a as u64 as f64)),
        op::F64_PROMOTE_F32 => un!(pop_f32, |a| Val::from_f64(a as f64)),
        op::I32_REINTERPRET_F32 => un!(pop_f32, |a| Val::I32(a.to_bits() as i32)),
        op::I64_REINTERPRET_F64 => un!(pop_f64, |a| Val::I64(a.to_bits() as i64)),
        op::F32_REINTERPRET_I32 => un!(pop_i32, |a| Val::F32(a as u32)),
        op::F64_REINTERPRET_I64 => un!(pop_i64, |a| Val::F64(a as u64)),
        op::I32_EXTEND8_S => un!(pop_i32, |a| Val::I32(a as i8 as i32)),
        op::I32_EXTEND16_S => un!(pop_i32, |a| Val::I32(a as i16 as i32)),
        op::I64_EXTEND8_S => un!(pop_i64, |a| Val::I64(a as i8 as i64)),
        op::I64_EXTEND16_S => un!(pop_i64, |a| Val::I64(a as i16 as i64)),
        op::I64_EXTEND32_S => un!(pop_i64, |a| Val::I64(a as i32 as i64)),
        _ => return Err(GuestTrap::Internal("unknown numeric opcode")),
    }
    Ok(())
}

/// Convenience: an owned `String` for host errors.
pub fn host_error(msg: &str) -> GuestTrap {
    GuestTrap::Host(String::from(msg))
}
