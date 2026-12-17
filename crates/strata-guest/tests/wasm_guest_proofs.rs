//! End-to-end proofs for the fuel-metered WebAssembly guest runtime.
//! Every module is assembled in-process with `WasmBuilder`; no binaries on disk.

use std::collections::VecDeque;

use strata_guest::op::*;
use strata_guest::{
    BlockType, Code, GuestError, GuestInstance, GuestTrap, HostHandler, Module, NoHost, Val,
    ValType, WasmBuilder, MAX_PAGES,
};

const I32: ValType = ValType::I32;
const I64: ValType = ValType::I64;
const E: BlockType = BlockType::Empty;

// ---------------------------------------------------------------------------
// Host bridge
// ---------------------------------------------------------------------------

const DIST: u32 = 4096;
const QUEUE: u32 = 1024;

#[derive(Default)]
struct VarHost {
    vars: [i32; 16],
    gets: u32,
    sets: u32,
    dist_seen_in_memory: Option<i32>,
}

impl HostHandler for VarHost {
    fn call_host(
        &mut self,
        module: &str,
        name: &str,
        args: &[Val],
        memory: &mut [u8],
    ) -> Result<Option<Val>, GuestTrap> {
        let slot = |v: &Val| {
            v.as_i32()
                .filter(|i| (0..16).contains(i))
                .map(|i| i as usize)
        };
        match (module, name, args) {
            ("env", "get_var", [k]) => {
                self.gets += 1;
                let k = slot(k).ok_or(GuestTrap::Host("bad var".into()))?;
                Ok(Some(Val::I32(self.vars[k])))
            }
            ("env", "set_var", [k, v]) => {
                self.sets += 1;
                let k = slot(k).ok_or(GuestTrap::Host("bad var".into()))?;
                self.vars[k] = v.as_i32().ok_or(GuestTrap::Host("bad value".into()))?;
                // The host sees the guest's linear memory during the call.
                let goal = self.vars[3] as usize;
                let at = DIST as usize + goal * 4;
                self.dist_seen_in_memory =
                    Some(i32::from_le_bytes(memory[at..at + 4].try_into().unwrap()));
                Ok(None)
            }
            _ => Err(GuestTrap::UnknownImport {
                module: module.into(),
                name: name.into(),
            }),
        }
    }
}

/// Breadth-first grid pathfinder: grid bytes at 0 (1 = wall), queue at
/// `QUEUE`, distances at `DIST`; width/height/start/goal come from `env.get_var`
/// and the result is reported through `env.set_var(10, dist)`.
fn pathfinder_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    let get_var = b.import_func("env", "get_var", &[I32], &[I32]);
    let set_var = b.import_func("env", "set_var", &[I32, I32], &[]);
    b.memory(1, Some(2)).export_memory("memory");
    let tail = b.global(I32, true, Val::I32(0));
    b.export_global("tail", tail);

    // visit(n, d): enqueue open, unvisited cells.
    let mut v = Code::new();
    v.local_get(0).mem(I32_LOAD8_U, 0).op(I32_EQZ).if_(E);
    v.local_get(0).i32_const(2).op(I32_SHL).mem(I32_LOAD, DIST);
    v.i32_const(-1).op(I32_EQ).if_(E);
    v.local_get(0)
        .i32_const(2)
        .op(I32_SHL)
        .local_get(1)
        .mem(I32_STORE, DIST);
    v.global_get(tail)
        .i32_const(2)
        .op(I32_SHL)
        .local_get(0)
        .mem(I32_STORE, QUEUE);
    v.global_get(tail).i32_const(1).op(I32_ADD).global_set(tail);
    v.end().end();
    let visit = b.func(&[I32, I32], &[], &[], &v);

    // Locals: w h start goal head cur cx cy d i n
    let (w, h, start, goal, head, cur, cx, cy, d, i, n) = (0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10);
    let mut c = Code::new();
    for (k, local) in [w, h, start, goal].into_iter().enumerate() {
        c.i32_const(k as i32).call(get_var).local_set(local);
    }
    c.local_get(w).local_get(h).op(I32_MUL).local_set(n);
    // dist[*] = -1
    c.i32_const(0).local_set(i);
    c.block(E).loop_(E);
    c.local_get(i).local_get(n).op(I32_GE_U).br_if(1);
    c.local_get(i)
        .i32_const(2)
        .op(I32_SHL)
        .i32_const(-1)
        .mem(I32_STORE, DIST);
    c.local_get(i).i32_const(1).op(I32_ADD).local_set(i);
    c.br(0).end().end();
    // seed
    c.local_get(start)
        .i32_const(2)
        .op(I32_SHL)
        .i32_const(0)
        .mem(I32_STORE, DIST);
    c.i32_const(0).local_get(start).mem(I32_STORE, QUEUE);
    c.i32_const(1).global_set(tail);
    c.i32_const(0).local_set(head);
    // main loop
    c.block(E).loop_(E);
    c.local_get(head).global_get(tail).op(I32_GE_U).br_if(1);
    c.local_get(head)
        .i32_const(2)
        .op(I32_SHL)
        .mem(I32_LOAD, QUEUE)
        .local_set(cur);
    c.local_get(head).i32_const(1).op(I32_ADD).local_set(head);
    c.local_get(cur).local_get(goal).op(I32_EQ).br_if(1);
    c.local_get(cur).local_get(w).op(I32_REM_U).local_set(cx);
    c.local_get(cur).local_get(w).op(I32_DIV_U).local_set(cy);
    c.local_get(cur)
        .i32_const(2)
        .op(I32_SHL)
        .mem(I32_LOAD, DIST);
    c.i32_const(1).op(I32_ADD).local_set(d);
    // west
    c.local_get(cx).if_(E);
    c.local_get(cur)
        .i32_const(1)
        .op(I32_SUB)
        .local_get(d)
        .call(visit);
    c.end();
    // east
    c.local_get(cx)
        .i32_const(1)
        .op(I32_ADD)
        .local_get(w)
        .op(I32_LT_U)
        .if_(E);
    c.local_get(cur)
        .i32_const(1)
        .op(I32_ADD)
        .local_get(d)
        .call(visit);
    c.end();
    // north
    c.local_get(cy).if_(E);
    c.local_get(cur)
        .local_get(w)
        .op(I32_SUB)
        .local_get(d)
        .call(visit);
    c.end();
    // south
    c.local_get(cy)
        .i32_const(1)
        .op(I32_ADD)
        .local_get(h)
        .op(I32_LT_U)
        .if_(E);
    c.local_get(cur)
        .local_get(w)
        .op(I32_ADD)
        .local_get(d)
        .call(visit);
    c.end();
    c.br(0).end().end();
    // report
    c.local_get(goal)
        .i32_const(2)
        .op(I32_SHL)
        .mem(I32_LOAD, DIST)
        .local_set(d);
    c.i32_const(10).local_get(d).call(set_var);
    c.local_get(d);
    let bfs = b.func(&[], &[I32], &[I32; 11], &c);
    b.export_func("find_path", bfs);
    b.build()
}

const GRID: [&str; 8] = [
    "..........",
    ".######.#.",
    ".#....#.#.",
    ".#.##.#.#.",
    ".#.#..#.#.",
    ".#.#.##.#.",
    "...#....#.",
    "####.####.",
];

fn grid_bytes(rows: &[&str]) -> Vec<u8> {
    rows.iter()
        .flat_map(|r| r.bytes().map(|c| (c == b'#') as u8))
        .collect()
}

fn reference_bfs(grid: &[u8], w: usize, h: usize, start: usize, goal: usize) -> i32 {
    let mut dist = vec![-1i32; w * h];
    let mut q = VecDeque::from([start]);
    dist[start] = 0;
    while let Some(c) = q.pop_front() {
        if c == goal {
            break;
        }
        let (x, y) = (c % w, c / w);
        let mut ns = Vec::new();
        if x > 0 {
            ns.push(c - 1);
        }
        if x + 1 < w {
            ns.push(c + 1);
        }
        if y > 0 {
            ns.push(c - w);
        }
        if y + 1 < h {
            ns.push(c + w);
        }
        for n in ns {
            if grid[n] == 0 && dist[n] == -1 {
                dist[n] = dist[c] + 1;
                q.push_back(n);
            }
        }
    }
    dist[goal]
}

fn run_pathfinder(start: usize, goal: usize) -> (i32, VarHost, GuestInstance) {
    let (w, h) = (GRID[0].len(), GRID.len());
    let grid = grid_bytes(&GRID);
    let mut g = GuestInstance::from_wasm(&pathfinder_wasm(), 1_000_000).expect("valid module");
    g.memory_mut()[..grid.len()].copy_from_slice(&grid);
    let mut host = VarHost::default();
    host.vars[..4].copy_from_slice(&[w as i32, h as i32, start as i32, goal as i32]);
    let out = g.invoke("find_path", &[], &mut host).expect("runs");
    let Val::I32(d) = out[0] else {
        panic!("i32 result")
    };
    (d, host, g)
}

#[test]
fn grid_pathfinder_uses_host_imports_and_linear_memory() {
    let (w, h) = (GRID[0].len(), GRID.len());
    let grid = grid_bytes(&GRID);
    let cases = [
        (0, 2 * w + 2),       // into the spiral
        (0, 4 * w + 4),       // deep inside the spiral
        (0, (h - 1) * w + 9), // down the east corridor
        (9, 6 * w + 4),
    ];
    for (start, goal) in cases {
        let expected = reference_bfs(&grid, w, h, start, goal);
        assert!(expected > 0, "case must be reachable");
        let (d, host, g) = run_pathfinder(start, goal);
        assert_eq!(d, expected, "start {start} goal {goal}");
        assert_eq!(host.vars[10], expected);
        assert_eq!(host.gets, 4);
        assert_eq!(host.sets, 1);
        assert_eq!(host.dist_seen_in_memory, Some(expected));
        assert!(matches!(g.exported_global("tail"), Some(Val::I32(t)) if t > 1));
        assert!(g.fuel_consumed() > 100);
    }
    // Walled-off cell (the wall at row 7 col 0) is unreachable.
    let (d, _, _) = run_pathfinder(0, 7 * w);
    assert_eq!(d, -1);

    // Same inputs, same fuel and state digest.
    let (_, _, a) = run_pathfinder(0, 4 * w + 4);
    let (_, _, b) = run_pathfinder(0, 4 * w + 4);
    assert_eq!(a.fuel_consumed(), b.fuel_consumed());
    assert_eq!(a.state_hash(), b.state_hash());
}

#[test]
fn fibonacci_loop_and_recursion() {
    let mut b = WasmBuilder::new();
    // fib_iter(n: i64) -> i64 with locals a, b, t
    let mut c = Code::new();
    c.i64_const(0).local_set(1).i64_const(1).local_set(2);
    c.block(E).loop_(E);
    c.local_get(0).op(I64_EQZ).br_if(1);
    c.local_get(1).local_get(2).op(I64_ADD).local_set(3);
    c.local_get(2).local_set(1).local_get(3).local_set(2);
    c.local_get(0).i64_const(1).op(I64_SUB).local_set(0);
    c.br(0).end().end();
    c.local_get(1);
    let it = b.func(&[I64], &[I64], &[I64, I64, I64], &c);
    b.export_func("fib_iter", it);

    // fib_rec(n: i32) -> i32
    let mut r = Code::new();
    let rec_idx = 1;
    r.local_get(0).i32_const(2).op(I32_LT_S);
    r.if_(BlockType::Value(I32)).local_get(0).else_();
    r.local_get(0).i32_const(1).op(I32_SUB).call(rec_idx);
    r.local_get(0).i32_const(2).op(I32_SUB).call(rec_idx);
    r.op(I32_ADD).end();
    let rec = b.func(&[I32], &[I32], &[], &r);
    assert_eq!(rec, rec_idx);
    b.export_func("fib_rec", rec);

    let mut g = GuestInstance::from_wasm(&b.build(), 10_000_000).unwrap();
    let out = g.invoke("fib_iter", &[Val::I64(90)], &mut NoHost).unwrap();
    assert_eq!(out, vec![Val::I64(2_880_067_194_370_816_120)]);
    let out = g.invoke("fib_rec", &[Val::I32(20)], &mut NoHost).unwrap();
    assert_eq!(out, vec![Val::I32(6765)]);
    assert_eq!(
        g.invoke("fib_rec", &[Val::I64(3)], &mut NoHost),
        Err(GuestTrap::ArgumentMismatch)
    );
    assert!(matches!(
        g.invoke("missing", &[], &mut NoHost),
        Err(GuestTrap::ExportNotFound(_))
    ));
}

#[test]
fn infinite_loop_traps_at_exact_fuel_limit() {
    let mut b = WasmBuilder::new();
    let mut spin = Code::new();
    spin.loop_(E).br(0).end();
    let s = b.func(&[], &[], &[], &spin);
    b.export_func("spin", s);
    let mut tiny = Code::new();
    tiny.nop(); // Nop + implicit End = exactly 2 instructions
    let t = b.func(&[], &[], &[], &tiny);
    b.export_func("tiny", t);
    let wasm = b.build();

    for limit in [1u64, 7, 10_000, 123_457] {
        let mut g = GuestInstance::from_wasm(&wasm, limit).unwrap();
        assert_eq!(
            g.invoke("spin", &[], &mut NoHost),
            Err(GuestTrap::OutOfFuel)
        );
        assert_eq!(g.fuel_remaining(), 0);
        assert_eq!(g.fuel_consumed(), limit);
        // Deterministic: a second instance burns the identical amount.
        let mut g2 = GuestInstance::from_wasm(&wasm, limit).unwrap();
        let _ = g2.invoke("spin", &[], &mut NoHost);
        assert_eq!(g.state_hash(), g2.state_hash());
        // The instance stays usable after the trap once refueled.
        g.set_fuel(2);
        assert_eq!(g.invoke("tiny", &[], &mut NoHost), Ok(vec![]));
        assert_eq!(g.fuel_remaining(), 0);
    }

    let mut g = GuestInstance::from_wasm(&wasm, 1).unwrap();
    assert_eq!(
        g.invoke("tiny", &[], &mut NoHost),
        Err(GuestTrap::OutOfFuel)
    );
}

#[test]
fn out_of_bounds_memory_traps_cleanly() {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(4));
    let mut load = Code::new();
    load.local_get(0).mem(I32_LOAD, 0);
    let l = b.func(&[I32], &[I32], &[], &load);
    b.export_func("load", l);
    let mut load_off = Code::new();
    load_off.local_get(0).mem(I32_LOAD8_U, 16);
    let lo = b.func(&[I32], &[I32], &[], &load_off);
    b.export_func("load_off", lo);
    let mut store = Code::new();
    store.local_get(0).i64_const(-1).mem(I64_STORE, 0);
    let s = b.func(&[I32], &[], &[], &store);
    b.export_func("store64", s);
    let mut grow = Code::new();
    grow.local_get(0).memory_grow();
    let gr = b.func(&[I32], &[I32], &[], &grow);
    b.export_func("grow", gr);
    let mut g = GuestInstance::from_wasm(&b.build(), 1_000_000).unwrap();

    let mut call = |name: &str, a: i32| g.invoke(name, &[Val::I32(a)], &mut NoHost);
    assert_eq!(call("load", 65_532), Ok(vec![Val::I32(0)]));
    assert_eq!(call("load", 65_533), Err(GuestTrap::OutOfBoundsMemory));
    assert_eq!(call("load", -1), Err(GuestTrap::OutOfBoundsMemory));
    assert_eq!(call("load_off", 65_519), Ok(vec![Val::I32(0)]));
    assert_eq!(call("load_off", 65_520), Err(GuestTrap::OutOfBoundsMemory));
    assert_eq!(call("store64", 65_528), Ok(vec![]));
    assert_eq!(call("store64", 65_529), Err(GuestTrap::OutOfBoundsMemory));
    // Growth respects the declared max, then succeeds within it.
    assert_eq!(call("grow", 4), Ok(vec![Val::I32(-1)]));
    assert_eq!(call("grow", 3), Ok(vec![Val::I32(1)]));
    // Bytes 65533..65535 hold the earlier i64 store (0xFF), 65536 is fresh.
    assert_eq!(call("load", 65_533), Ok(vec![Val::I32(0x00FF_FFFF)]));
    assert_eq!(
        call("load", 4 * 65_536 - 3),
        Err(GuestTrap::OutOfBoundsMemory)
    );

    // Memory larger than the deterministic cap is rejected at decode time.
    let mut big = WasmBuilder::new();
    big.memory(MAX_PAGES + 1, None);
    assert_eq!(
        Module::decode(&big.build()),
        Err(GuestError::MemoryCapExceeded {
            requested_pages: MAX_PAGES + 1,
            cap: MAX_PAGES
        })
    );
    // Unbounded declarations are clamped to the cap.
    let mut open = WasmBuilder::new();
    open.memory(1, None);
    let m = Module::decode(&open.build()).unwrap();
    assert_eq!(m.memory.unwrap().max, Some(MAX_PAGES));
}

/// Deterministic per-tick mutation of globals and memory.
fn ticker_wasm() -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1));
    let seed = b.global(I64, true, Val::I64(0x5EED));
    let count = b.global(I32, true, Val::I32(0));
    let mut c = Code::new();
    c.global_get(seed)
        .i64_const(6_364_136_223_846_793_005)
        .op(I64_MUL)
        .i64_const(1_442_695_040_888_963_407)
        .op(I64_ADD)
        .global_set(seed);
    // slot = ((seed >> 33) & 1023) * 4
    c.global_get(seed)
        .i64_const(33)
        .op(I64_SHR_U)
        .op(I32_WRAP_I64);
    c.i32_const(1023)
        .op(I32_AND)
        .i32_const(2)
        .op(I32_SHL)
        .local_tee(0);
    c.local_get(0).mem(I32_LOAD, 0);
    c.global_get(seed).op(I32_WRAP_I64).op(I32_ADD);
    c.mem(I32_STORE, 0);
    c.global_get(count)
        .i32_const(1)
        .op(I32_ADD)
        .global_set(count);
    c.global_get(count);
    let t = b.func(&[], &[I32], &[I32], &c);
    b.export_func("tick", t);
    b.build()
}

#[test]
fn snapshot_restore_matches_state_hash_bit_for_bit() {
    let mut g = GuestInstance::from_wasm(&ticker_wasm(), 1_000_000).unwrap();
    for _ in 0..5 {
        g.invoke("tick", &[], &mut NoHost).unwrap();
    }
    let snap = g.snapshot();
    let h0 = g.state_hash();

    let mut trail = Vec::new();
    for _ in 0..50 {
        g.invoke("tick", &[], &mut NoHost).unwrap();
        trail.push(g.state_hash());
    }
    let h50 = g.state_hash();
    assert_ne!(h0, h50);
    assert_eq!(g.globals()[1], Val::I32(55));

    g.restore(&snap).unwrap();
    assert_eq!(g.state_hash(), h0);
    assert_eq!(g.snapshot(), snap);
    assert_eq!(g.globals()[1], Val::I32(5));

    // Re-simulating from the restored state reproduces every tick.
    for want in &trail {
        g.invoke("tick", &[], &mut NoHost).unwrap();
        assert_eq!(g.state_hash(), *want);
    }
    assert_eq!(g.state_hash(), h50);

    // Snapshots from a different module shape are refused.
    let other = GuestInstance::from_wasm(&pathfinder_wasm(), 10).unwrap();
    assert_eq!(
        g.restore(&other.snapshot()),
        Err(GuestTrap::SnapshotMismatch)
    );
}

fn one_func(params: &[ValType], results: &[ValType], code: &Code) -> Vec<u8> {
    let mut b = WasmBuilder::new();
    b.memory(1, None);
    let f = b.func(params, results, &[], code);
    b.export_func("f", f);
    b.build()
}

#[test]
fn malformed_and_ill_typed_binaries_are_rejected() {
    assert_eq!(
        Module::decode(b"\0asx\x01\0\0\0"),
        Err(GuestError::BadMagic)
    );
    assert_eq!(
        Module::decode(b"\0asm\x02\0\0\0"),
        Err(GuestError::UnsupportedVersion(2))
    );
    let good = ticker_wasm();
    assert!(Module::decode(&good).is_ok());
    for cut in [9, good.len() / 2, good.len() - 1] {
        assert!(Module::decode(&good[..cut]).is_err(), "truncated at {cut}");
    }

    // Unclosed block: the function's `end` closes the block, then EOF.
    let mut c = Code::new();
    c.block(E);
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::UnexpectedEof { .. })
    ));
    // Stray end.
    let mut c = Code::new();
    c.end().nop();
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::Validation { .. })
    ));
    // Operand type mismatch.
    let mut c = Code::new();
    c.i64_const(1).i32_const(2).op(I32_ADD).drop_();
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::Validation {
            reason: "type mismatch",
            ..
        })
    ));
    // Missing result.
    assert!(matches!(
        Module::decode(&one_func(&[], &[I32], &Code::new())),
        Err(GuestError::Validation { .. })
    ));
    // Branch past the outermost label.
    let mut c = Code::new();
    c.block(E).br(2).end();
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::Validation {
            reason: "branch depth out of range",
            ..
        })
    ));
    // Else without if.
    let mut c = Code::new();
    c.block(E).else_().end();
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::Validation { .. })
    ));
    // Unknown / unsupported opcode.
    let mut c = Code::new();
    c.op(0xFC).raw(&[0x00]);
    assert!(matches!(
        Module::decode(&one_func(&[], &[], &c)),
        Err(GuestError::UnknownOpcode { opcode: 0xFC, .. })
    ));
    // Local out of range, immutable global write.
    let mut c = Code::new();
    c.local_get(3).drop_();
    assert!(Module::decode(&one_func(&[I32], &[], &c)).is_err());
    let mut b = WasmBuilder::new();
    let gi = b.global(I32, false, Val::I32(1));
    let mut c = Code::new();
    c.i32_const(2).global_set(gi);
    b.func(&[], &[], &[], &c);
    assert!(matches!(
        Module::decode(&b.build()),
        Err(GuestError::Validation {
            reason: "global.set on immutable global",
            ..
        })
    ));
    // Memory access without a memory.
    let mut b = WasmBuilder::new();
    let mut c = Code::new();
    c.i32_const(0).mem(I32_LOAD, 0).drop_();
    b.func(&[], &[], &[], &c);
    assert!(Module::decode(&b.build()).is_err());
    // Over-long LEB128 (6-byte u32 section size).
    let bad_leb = b"\0asm\x01\0\0\0\x01\x80\x80\x80\x80\x80\x00";
    assert!(matches!(
        Module::decode(bad_leb),
        Err(GuestError::MalformedLeb { .. })
    ));
    // Sections out of order (function section before type section).
    let mut ooo = Vec::from(*b"\0asm\x01\0\0\0");
    ooo.extend_from_slice(&[3, 1, 0, 1, 1, 0]);
    assert_eq!(
        Module::decode(&ooo),
        Err(GuestError::SectionOutOfOrder { id: 1 })
    );
}

#[test]
fn arithmetic_traps_floats_and_indirect_calls_are_deterministic() {
    let mut b = WasmBuilder::new();
    b.table(3, None);
    let mut div = Code::new();
    div.local_get(0).local_get(1).op(I32_DIV_S);
    let dv = b.func(&[I32, I32], &[I32], &[], &div);
    b.export_func("div", dv);
    let mut nan = Code::new();
    nan.f32_const(0.0)
        .f32_const(0.0)
        .op(F32_DIV)
        .op(I32_REINTERPRET_F32);
    let nn = b.func(&[], &[I32], &[], &nan);
    b.export_func("nan_bits", nn);
    let mut sq = Code::new();
    sq.local_get(0).op(F32_SQRT);
    let s = b.func(&[ValType::F32], &[ValType::F32], &[], &sq);
    b.export_func("sqrt", s);
    let mut tr = Code::new();
    tr.local_get(0).op(I32_TRUNC_F32_S);
    let t = b.func(&[ValType::F32], &[I32], &[], &tr);
    b.export_func("trunc", t);
    let mut unr = Code::new();
    unr.unreachable();
    let u = b.func(&[], &[], &[], &unr);
    b.export_func("boom", u);
    let mut deep = Code::new();
    deep.call(5);
    let dp = b.func(&[], &[], &[], &deep);
    assert_eq!(dp, 5);
    b.export_func("deep", dp);
    let mut ind = Code::new();
    ind.i32_const(84).i32_const(2).local_get(0).call_indirect(0);
    let ic = b.func(&[I32], &[I32], &[], &ind);
    b.export_func("indirect", ic);
    b.elem(0, &[dv, nn]);
    let mut g = GuestInstance::from_wasm(&b.build(), 10_000_000).unwrap();
    let mut call = |name: &str, args: &[Val]| g.invoke(name, args, &mut NoHost);

    assert_eq!(
        call("div", &[Val::I32(7), Val::I32(-2)]),
        Ok(vec![Val::I32(-3)])
    );
    assert_eq!(
        call("div", &[Val::I32(1), Val::I32(0)]),
        Err(GuestTrap::DivideByZero)
    );
    assert_eq!(
        call("div", &[Val::I32(i32::MIN), Val::I32(-1)]),
        Err(GuestTrap::IntegerOverflow)
    );
    assert_eq!(call("nan_bits", &[]), Ok(vec![Val::I32(0x7FC0_0000)]));
    assert_eq!(
        call("sqrt", &[Val::from_f32(2.0)]),
        Ok(vec![Val::from_f32(strata_core::math::sqrt_f32(2.0))])
    );
    assert_eq!(
        call("sqrt", &[Val::from_f32(-4.0)]),
        Ok(vec![Val::F32(0x7FC0_0000)])
    );
    assert_eq!(
        call("trunc", &[Val::from_f32(-7.9)]),
        Ok(vec![Val::I32(-7)])
    );
    assert_eq!(
        call("trunc", &[Val::from_f32(3.0e9)]),
        Err(GuestTrap::IntegerOverflow)
    );
    assert_eq!(
        call("trunc", &[Val::F32(0x7FC0_0000)]),
        Err(GuestTrap::InvalidConversionToInteger)
    );
    assert_eq!(call("boom", &[]), Err(GuestTrap::Unreachable));
    assert_eq!(call("deep", &[]), Err(GuestTrap::CallStackExhausted));
    assert_eq!(call("indirect", &[Val::I32(0)]), Ok(vec![Val::I32(42)]));
    assert_eq!(
        call("indirect", &[Val::I32(1)]),
        Err(GuestTrap::IndirectCallTypeMismatch)
    );
    assert_eq!(
        call("indirect", &[Val::I32(2)]),
        Err(GuestTrap::UninitializedElement)
    );
    assert_eq!(
        call("indirect", &[Val::I32(3)]),
        Err(GuestTrap::UndefinedElement)
    );
}

#[test]
fn br_table_select_and_block_results() {
    // classify(x) = [10, 20, 30][x] or 99, via br_table over nested blocks.
    let mut c = Code::new();
    c.block(E).block(E).block(E).block(E);
    c.local_get(0).br_table(&[0, 1, 2], 3);
    c.end().i32_const(10).return_();
    c.end().i32_const(20).return_();
    c.end().i32_const(30).return_();
    c.end().i32_const(99);
    let mut b = WasmBuilder::new();
    let f = b.func(&[I32], &[I32], &[], &c);
    b.export_func("classify", f);
    // max(a, b) via select inside a valued block.
    let mut s = Code::new();
    s.block(BlockType::Value(I32));
    s.local_get(0)
        .local_get(1)
        .local_get(0)
        .local_get(1)
        .op(I32_GT_S)
        .select();
    s.end();
    let m = b.func(&[I32, I32], &[I32], &[], &s);
    b.export_func("max", m);
    let mut g = GuestInstance::from_wasm(&b.build(), 100_000).unwrap();
    for (x, want) in [(0, 10), (1, 20), (2, 30), (3, 99), (-1, 99)] {
        assert_eq!(
            g.invoke("classify", &[Val::I32(x)], &mut NoHost),
            Ok(vec![Val::I32(want)])
        );
    }
    assert_eq!(
        g.invoke("max", &[Val::I32(-3), Val::I32(8)], &mut NoHost),
        Ok(vec![Val::I32(8)])
    );
}
