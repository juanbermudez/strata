//! `strata determinism run|compare`: cross-backend simulation determinism
//! harness reporting exact `first_divergent_seed`, `first_divergent_tick`, and
//! `first_divergent_column`.

mod organic;

use std::{
    fs,
    io::Write,
    mem::size_of,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use strata_core::{
    Bitboard64, BuildingState16B, DetHasher, EntityDelta24B, FxEvent32B, Pcg32, Planar8x8,
    PoseInstance80B,
};
use strata_world::{
    BehaviorRuntime, CharacterRuntime, ExternalEvent, FiringCause, InputFate, NameTag, SceneDoc,
    TickInputs, TickReport, Transform3D, VarsComponent, Velocity3D, World,
};

const REPORT_SCHEMA: &str = "strata.determinism-report/v1";
const COMPARE_SCHEMA: &str = "strata.determinism-compare/v1";
const DEFAULT_START_SEED: u64 = 1;
const DEFAULT_TICKS: u32 = 120;
const MAX_SEEDS: u64 = 100_000;
const MAX_TICKS: u32 = 100_000;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

const USAGE: &str = "usage: strata determinism run --seeds N [--start-seed S] [--ticks T] [--backend NAME] [--out FILE] [--json] [--suite organic] [--shard K/N] | compare --left FILE --right FILE [--json]";

const COLUMN_NAMES: [&str; 5] = [
    "world_hash",
    "rng_hash",
    "motion_hash",
    "entity_hash",
    "event_hash",
];

const CANONICAL_SCENE_JSON: &str = r#"{
  "version": 1,
  "name": "determinism-fixture",
  "seed": 0,
  "actions": ["jump", "pulse"],
  "behaviors": {
    "runner": {
      "vars": { "score": 0, "pulses": 0, "entries": 0 },
      "rules": [
        { "id": "move", "on": { "on_tick": {} }, "do": [ { "character_move_axes": {} } ] },
        { "id": "jump", "on": { "on_action": { "action": "jump" } },
          "guards": [ { "require_grounded": {} } ],
          "do": [ { "character_jump": {} } ] },
        { "id": "pulse", "on": { "on_action": { "action": "pulse" } },
          "do": [
            { "add_var": { "var": "pulses", "delta": 1 } },
            { "emit_event": { "channel": "pulse", "payload": 1 } }
          ] },
        { "id": "score", "on": { "on_external_event": { "channel": "decision" } },
          "do": [
            { "set_var": { "var": "score", "from_payload": true } },
            { "emit_event": { "channel": "scored", "payload": 2 } }
          ] },
        { "id": "goal", "on": { "on_trigger_enter": { "tag": "zone" } },
          "do": [
            { "add_var": { "var": "entries", "delta": 1 } },
            { "emit_event": { "channel": "entered", "payload": 3 } }
          ] }
      ]
    }
  },
  "entities": {
    "actor": {
      "tags": ["unit"],
      "components": {
        "transform": { "pos": [0.0, 0.9001, 0.0] },
        "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
        "character": {
          "move_speed": 4.0,
          "jump_speed": 5.0,
          "gravity": 9.81,
          "radius": 0.3,
          "half_height": 0.9,
          "step_height": 0.3
        },
        "behavior": "runner"
      }
    },
    "beacon": {
      "components": {
        "transform": { "pos": [0.0, 5.0, 0.0] },
        "light": { "kind": "point", "intensity": 20.0, "range": 12.0 }
      }
    },
    "floor": {
      "components": {
        "transform": { "pos": [0.0, -0.5, 0.0] },
        "collider": { "shape": "box", "half_extents": [40.0, 0.5, 40.0] }
      }
    },
    "platform": {
      "components": {
        "transform": { "pos": [4.0, 0.4, 0.0] },
        "collider": { "shape": "box", "half_extents": [2.0, 0.4, 2.0] }
      }
    },
    "zone": {
      "components": {
        "transform": { "pos": [4.0, 1.3, 0.0] },
        "trigger": { "half_extents": [0.8, 0.6, 0.8], "event_tag": "zone" }
      }
    }
  }
}"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct TickColumns {
    tick: u64,
    world_hash: String,
    rng_hash: String,
    motion_hash: String,
    entity_hash: String,
    event_hash: String,
}

impl TickColumns {
    fn column(&self, name: &str) -> &str {
        match name {
            "world_hash" => &self.world_hash,
            "rng_hash" => &self.rng_hash,
            "motion_hash" => &self.motion_hash,
            "entity_hash" => &self.entity_hash,
            "event_hash" => &self.event_hash,
            _ => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SeedReport {
    seed: u64,
    final_hash: String,
    tick_columns: Vec<TickColumns>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DeterminismReport {
    schema: String,
    backend: String,
    target_triple: String,
    start_seed: u64,
    seed_count: u64,
    ticks: u32,
    matrix_digest: String,
    seeds: Vec<SeedReport>,
}

#[derive(Clone, Debug)]
struct Divergence {
    seed: u64,
    tick: Option<u64>,
    column: String,
    left_value: String,
    right_value: String,
}

fn default_backend() -> &'static str {
    if cfg!(target_os = "macos") {
        "metal"
    } else if cfg!(target_os = "windows") {
        "dx12"
    } else if cfg!(target_os = "linux") {
        "vulkan"
    } else {
        "generic"
    }
}

fn target_triple() -> String {
    if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        "aarch64-apple-darwin".into()
    } else if cfg!(all(target_arch = "x86_64", target_os = "macos")) {
        "x86_64-apple-darwin".into()
    } else if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
        if cfg!(target_env = "msvc") {
            "x86_64-pc-windows-msvc".into()
        } else {
            "x86_64-pc-windows-gnu".into()
        }
    } else if cfg!(all(target_arch = "aarch64", target_os = "windows")) {
        "aarch64-pc-windows-msvc".into()
    } else if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
        "x86_64-unknown-linux-gnu".into()
    } else if cfg!(all(target_arch = "aarch64", target_os = "linux")) {
        "aarch64-unknown-linux-gnu".into()
    } else if cfg!(target_arch = "wasm32") {
        "wasm32-unknown-unknown".into()
    } else {
        format!(
            "{}-unknown-{}",
            std::env::consts::ARCH,
            std::env::consts::OS
        )
    }
}

fn hex64(value: u64) -> String {
    format!("{value:016x}")
}

fn hash_str(h: &mut DetHasher, s: &str) {
    h.write_u64(s.len() as u64);
    for chunk in s.as_bytes().chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        h.write_u64(u64::from_le_bytes(buf));
    }
}

fn fnv1a_update(mut acc: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        acc ^= u64::from(b);
        acc = acc.wrapping_mul(FNV_PRIME);
    }
    acc
}

fn compute_matrix_digest(sorted_seeds: &[SeedReport]) -> String {
    let mut matrix_acc = FNV_OFFSET;
    for sr in sorted_seeds {
        matrix_acc = fnv1a_update(matrix_acc, &sr.seed.to_le_bytes());
        matrix_acc = fnv1a_update(matrix_acc, sr.final_hash.as_bytes());
    }
    hex64(matrix_acc)
}

fn core_fixture_digest() -> Result<u64, String> {
    let mut occupancy = BuildingState16B::new_planar(1, 2, Bitboard64::<Planar8x8>::full().bits);
    let damage = occupancy.damage_and_collapse(0xff00);
    let delta = EntityDelta24B {
        entity_id: 0xaabb_ccdd,
        pos_x_mm: -42,
        ..EntityDelta24B::default()
    };
    let bytes = delta.to_bytes();
    if size_of::<PoseInstance80B>() != 80
        || size_of::<FxEvent32B>() != 32
        || size_of::<BuildingState16B>() != 16
        || size_of::<EntityDelta24B>() != 24
        || bytes[..8] != [0xdd, 0xcc, 0xbb, 0xaa, 0xd6, 0xff, 0xff, 0xff]
        || EntityDelta24B::from_bytes(bytes) != delta
        || (damage, occupancy.occupancy) != ((8, 48), 0xff)
    {
        return Err("core fixture invariant failed".into());
    }
    let mut h = DetHasher::new();
    h.write_u64(occupancy.occupancy);
    h.write_u64(u64::from(damage.0));
    h.write_u64(u64::from(damage.1));
    for chunk in bytes.chunks_exact(8) {
        let mut buf = [0u8; 8];
        buf.copy_from_slice(chunk);
        h.write_u64(u64::from_le_bytes(buf));
    }
    Ok(h.finish())
}

fn hash_motion_column(world: &World, report: &TickReport) -> u64 {
    let mut h = DetHasher::new();
    for entity in world.entities() {
        h.write_u64(entity.to_bits());
        if let Some(tr) = world.get::<Transform3D>(entity) {
            h.write_u64(1);
            h.write_f32(tr.pos.x);
            h.write_f32(tr.pos.y);
            h.write_f32(tr.pos.z);
            h.write_f32(tr.rot.x);
            h.write_f32(tr.rot.y);
            h.write_f32(tr.rot.z);
            h.write_f32(tr.rot.w);
            h.write_f32(tr.scale.x);
            h.write_f32(tr.scale.y);
            h.write_f32(tr.scale.z);
        } else {
            h.write_u64(0);
        }
        if let Some(vel) = world.get::<Velocity3D>(entity) {
            h.write_u64(1);
            h.write_f32(vel.lin.x);
            h.write_f32(vel.lin.y);
            h.write_f32(vel.lin.z);
        } else {
            h.write_u64(0);
        }
        if let Some(ch) = world.get::<CharacterRuntime>(entity) {
            h.write_u64(1);
            h.write_u64(u64::from(ch.grounded));
            h.write_u32(ch.ground_gap_mm as u32);
            h.write_u32(ch.last_ledge_gap_mm as u32);
            h.write_u32(ch.air_ticks);
            match ch.jump {
                Some(j) => {
                    h.write_u64(1);
                    h.write_u64(j.launch_tick);
                    h.write_f32(j.launch_foot_y);
                    h.write_f32(j.apex_foot_y);
                    h.write_u32(j.best_horizontal_mm as u32);
                }
                None => h.write_u64(0),
            }
        } else {
            h.write_u64(0);
        }
    }
    h.write_u64(report.jumps.len() as u64);
    for jump in &report.jumps {
        h.write_u64(jump.actor.to_bits());
        h.write_u64(jump.target_obstacle.map_or(0, |e| e.to_bits()));
        h.write_u32(jump.horizontal_gap_mm as u32);
        h.write_u32(jump.vertical_gap_mm as u32);
        h.write_u64(u64::from(jump.cleared));
        h.write_u64(jump.launch_tick);
        h.write_u64(jump.end_tick);
        h.write_u32(jump.apex_foot_mm as u32);
    }
    h.finish()
}

fn hash_entity_column(world: &World) -> u64 {
    let mut h = DetHasher::new();
    h.write_u32(world.entity_count());
    for entity in world.entities() {
        h.write_u64(entity.to_bits());
        if let Some(name) = world.get::<NameTag>(entity) {
            hash_str(&mut h, &name.key);
            h.write_u64(name.tags.len() as u64);
            for tag in &name.tags {
                hash_str(&mut h, tag);
            }
        } else {
            h.write_u64(0);
        }
        if let Some(vars) = world.get::<VarsComponent>(entity) {
            h.write_u64(vars.vars.len() as u64);
            for (k, v) in &vars.vars {
                hash_str(&mut h, k);
                h.write_u64(*v as u64);
            }
        } else {
            h.write_u64(0);
        }
        if let Some(rt) = world.get::<BehaviorRuntime>(entity) {
            h.write_u64(rt.last_fired.len() as u64);
            for tick in &rt.last_fired {
                h.write_u64(*tick as u64);
            }
        } else {
            h.write_u64(0);
        }
    }
    h.finish()
}

fn hash_event_column(report: &TickReport) -> u64 {
    let mut h = DetHasher::new();
    h.write_u64(report.emitted.len() as u64);
    for ev in &report.emitted {
        h.write_u64(ev.tick);
        h.write_u64(ev.source.to_bits());
        hash_str(&mut h, &ev.channel);
        h.write_u64(ev.payload as u64);
    }
    h.write_u64(report.trigger_enters.len() as u64);
    for tr in &report.trigger_enters {
        h.write_u64(tr.tick);
        h.write_u64(tr.trigger.to_bits());
        h.write_u64(tr.other.to_bits());
        hash_str(&mut h, &tr.event_tag);
    }
    h.write_u64(report.fates.len() as u64);
    for rec in &report.fates {
        h.write_u64(rec.tick);
        h.write_u64(rec.seq);
        h.write_u64(u64::from(rec.action));
        h.write_u64(u64::from(rec.pressed));
        match rec.fate {
            InputFate::Unhandled => h.write_u64(0),
            InputFate::ConsumedByUi { ui_entity, layer } => {
                h.write_u64(1);
                h.write_u64(ui_entity.to_bits());
                h.write_u32(layer as u32);
            }
            InputFate::ConsumedByGameplay {
                entity,
                handler_idx,
            } => {
                h.write_u64(2);
                h.write_u64(entity.to_bits());
                h.write_u64(u64::from(handler_idx));
            }
            InputFate::RejectedByGuard {
                entity,
                guard_code,
                margin_mm,
            } => {
                h.write_u64(3);
                h.write_u64(entity.to_bits());
                h.write_u64(guard_code as u64);
                h.write_u32(margin_mm as u32);
            }
        }
    }
    h.write_u64(report.firings.len() as u64);
    for firing in &report.firings {
        h.write_u64(firing.tick);
        h.write_u64(firing.entity.to_bits());
        hash_str(&mut h, &firing.behavior);
        h.write_u64(u64::from(firing.rule));
        match firing.cause {
            FiringCause::Input(seq) => {
                h.write_u64(1);
                h.write_u64(seq);
            }
            FiringCause::Enter(ent) => {
                h.write_u64(2);
                h.write_u64(ent.to_bits());
            }
            FiringCause::Tick => h.write_u64(3),
            FiringCause::External(val) => {
                h.write_u64(4);
                h.write_u64(val as u64);
            }
        }
    }
    h.finish()
}

fn run_seed(doc: &SceneDoc, core_digest: u64, seed: u64, ticks: u32) -> Result<SeedReport, String> {
    let mut world = World::from_scene(doc)
        .map_err(|errs| format!("scene validation failed: {errs:?}"))?
        .with_seed(seed);
    let actor_idx = world
        .entity_by_key("actor")
        .ok_or("canonical scene missing 'actor' entity")?
        .index();
    let jump_action = world
        .action_id("jump")
        .ok_or("canonical scene missing 'jump' action")?;
    let pulse_action = world
        .action_id("pulse")
        .ok_or("canonical scene missing 'pulse' action")?;

    let mut rng = Pcg32::from_seed(seed);
    let mut tick_columns = Vec::with_capacity(ticks as usize);

    for t in 0..ticks {
        let ax = rng.range_f32(-1.0, 1.0);
        let az = rng.range_f32(-1.0, 1.0);
        let jump_roll = rng.range_u32(16);
        let pulse_roll = rng.range_u32(8);
        let step_mix = Pcg32::step_hash(seed, t, actor_idx, jump_roll ^ pulse_roll);

        let mut inputs = TickInputs::new().with_axes([ax, 0.0, az]);
        if t % 12 == 0 || jump_roll == 0 {
            inputs = inputs.press(jump_action);
        }
        if t % 8 == 0 && pulse_roll < 4 {
            inputs = inputs.press(pulse_action);
        }
        let ext_payload = if t % 10 == 0 {
            let val = i64::from(rng.next_u32() % 1000);
            inputs = inputs.event(ExternalEvent {
                channel: "decision".into(),
                target: None,
                payload_i64: val,
                label: String::new(),
                payload_bytes: Vec::new(),
            });
            Some(val)
        } else {
            None
        };

        let report = world
            .step(&inputs)
            .map_err(|fault| format!("seed {seed} tick {t} step fault: {fault:?}"))?;

        let mut rng_h = DetHasher::new();
        rng_h.write_u64(core_digest);
        rng_h.write_u64(seed);
        rng_h.write_u32(t);
        rng_h.write_f32(ax);
        rng_h.write_f32(az);
        rng_h.write_u32(jump_roll);
        rng_h.write_u32(pulse_roll);
        rng_h.write_u32(step_mix);
        if let Some(val) = ext_payload {
            rng_h.write_u64(1);
            rng_h.write_u64(val as u64);
        } else {
            rng_h.write_u64(0);
        }

        let motion_h = hash_motion_column(&world, &report);
        let entity_h = hash_entity_column(&world);
        let event_h = hash_event_column(&report);

        tick_columns.push(TickColumns {
            tick: report.tick,
            world_hash: hex64(report.state_hash),
            rng_hash: hex64(rng_h.finish()),
            motion_hash: hex64(motion_h),
            entity_hash: hex64(entity_h),
            event_hash: hex64(event_h),
        });
    }

    Ok(SeedReport {
        seed,
        final_hash: hex64(world.state_hash()),
        tick_columns,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("{}: invalid output file name", path.display()))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock error: {e}"))?
        .as_nanos();
    let tmp_path = parent.join(format!(".{name}.tmp.{}.{nanos}", std::process::id()));
    let write_res = (|| -> Result<(), String> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        file.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        file.flush()
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        drop(file);
        fs::rename(&tmp_path, path)
            .map_err(|e| format!("{} -> {}: {e}", tmp_path.display(), path.display()))
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn run_cmd(mut args: &[&str]) -> Result<(), String> {
    let mut seeds: Option<u64> = None;
    let mut start_seed: Option<u64> = None;
    let mut ticks: Option<u32> = None;
    let mut backend: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut as_json = false;

    while !args.is_empty() {
        args = match args {
            ["--seeds", v, rest @ ..] if seeds.is_none() => {
                seeds = Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("invalid --seeds value '{v}'"))?,
                );
                rest
            }
            ["--start-seed", v, rest @ ..] if start_seed.is_none() => {
                start_seed = Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("invalid --start-seed value '{v}'"))?,
                );
                rest
            }
            ["--ticks", v, rest @ ..] if ticks.is_none() => {
                ticks = Some(
                    v.parse::<u32>()
                        .map_err(|_| format!("invalid --ticks value '{v}'"))?,
                );
                rest
            }
            ["--backend", v, rest @ ..] if backend.is_none() => {
                let trimmed = v.trim();
                if trimmed.is_empty() {
                    return Err("--backend must not be empty".into());
                }
                backend = Some(trimmed.to_string());
                rest
            }
            ["--out", v, rest @ ..] if out_path.is_none() => {
                if v.trim().is_empty() {
                    return Err("--out must not be empty".into());
                }
                out_path = Some((*v).to_string());
                rest
            }
            ["--json", rest @ ..] if !as_json => {
                as_json = true;
                rest
            }
            _ => return Err(USAGE.into()),
        };
    }

    let seed_count = seeds.ok_or(USAGE)?;
    if seed_count == 0 || seed_count > MAX_SEEDS {
        return Err(format!("seeds must be 1..={MAX_SEEDS}, got {seed_count}"));
    }
    let start = start_seed.unwrap_or(DEFAULT_START_SEED);
    start
        .checked_add(seed_count - 1)
        .ok_or("start_seed + seeds overflows u64")?;
    let tick_count = ticks.unwrap_or(DEFAULT_TICKS);
    if tick_count == 0 || tick_count > MAX_TICKS {
        return Err(format!("ticks must be 1..={MAX_TICKS}, got {tick_count}"));
    }
    let backend_name = backend.unwrap_or_else(|| default_backend().to_string());
    let target = target_triple();

    let core_digest = core_fixture_digest()?;
    let doc: SceneDoc = serde_json::from_str(CANONICAL_SCENE_JSON)
        .map_err(|e| format!("failed to parse canonical scene: {e}"))?;

    let mut seed_reports = Vec::with_capacity(seed_count as usize);
    for offset in 0..seed_count {
        let seed = start + offset;
        let sr = run_seed(&doc, core_digest, seed, tick_count)?;
        seed_reports.push(sr);
    }
    let matrix_digest = compute_matrix_digest(&seed_reports);

    let report = DeterminismReport {
        schema: REPORT_SCHEMA.into(),
        backend: backend_name,
        target_triple: target,
        start_seed: start,
        seed_count,
        ticks: tick_count,
        matrix_digest,
        seeds: seed_reports,
    };

    let encoded = serde_json::to_string(&report)
        .map_err(|e| format!("failed to serialize determinism report: {e}"))?;
    if let Some(ref path) = out_path {
        write_atomic(Path::new(path), encoded.as_bytes())?;
    }
    if as_json {
        println!("{encoded}");
    } else {
        println!(
            "determinism run backend={} target={} start_seed={} seed_count={} ticks={} matrix_digest={}",
            report.backend,
            report.target_triple,
            report.start_seed,
            report.seed_count,
            report.ticks,
            report.matrix_digest
        );
    }
    Ok(())
}

fn load_report(path: &str) -> Result<DeterminismReport, String> {
    let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let mut report: DeterminismReport =
        serde_json::from_slice(&bytes).map_err(|e| format!("{path}: invalid report JSON: {e}"))?;
    if report.schema != REPORT_SCHEMA {
        return Err(format!(
            "{path}: expected schema '{REPORT_SCHEMA}', got '{}'",
            report.schema
        ));
    }
    if report.seed_count == 0 {
        return Err(format!("{path}: seed_count must be >= 1"));
    }
    let last_seed = report
        .start_seed
        .checked_add(report.seed_count - 1)
        .ok_or_else(|| format!("{path}: start_seed + seed_count overflows u64"))?;
    if report.seeds.len() as u64 != report.seed_count {
        return Err(format!(
            "{path}: seed_count {} does not match seeds array length {}",
            report.seed_count,
            report.seeds.len()
        ));
    }
    report.seeds.sort_by_key(|s| s.seed);
    let expected_ticks = report.ticks as usize;
    for (offset, sr) in report.seeds.iter().enumerate() {
        let expected_seed = report.start_seed + offset as u64;
        if sr.seed != expected_seed {
            return Err(format!(
                "{path}: seed IDs must form contiguous range {}..={last_seed}; expected seed {expected_seed}, got {}",
                report.start_seed, sr.seed
            ));
        }
        if sr.tick_columns.len() != expected_ticks {
            return Err(format!(
                "{path}: seed {} tick_columns length {} does not match ticks {}",
                sr.seed,
                sr.tick_columns.len(),
                report.ticks
            ));
        }
    }
    let expected_digest = compute_matrix_digest(&report.seeds);
    if report.matrix_digest != expected_digest {
        return Err(format!(
            "{path}: matrix_digest '{}' does not match recomputed digest '{expected_digest}'",
            report.matrix_digest
        ));
    }
    Ok(report)
}

fn emit_compare_error_json(as_json: bool, msg: String) -> String {
    if as_json {
        let payload = json!({
            "schema": COMPARE_SCHEMA,
            "ok": false,
            "error": msg,
        });
        println!("{payload}");
    }
    msg
}

fn compare_seed(left: &SeedReport, right: &SeedReport) -> Option<Divergence> {
    for (lt, rt) in left.tick_columns.iter().zip(right.tick_columns.iter()) {
        if lt.tick != rt.tick {
            return Some(Divergence {
                seed: left.seed,
                tick: Some(lt.tick),
                column: "tick".into(),
                left_value: lt.tick.to_string(),
                right_value: rt.tick.to_string(),
            });
        }
        for col in COLUMN_NAMES {
            let lv = lt.column(col);
            let rv = rt.column(col);
            if lv != rv {
                return Some(Divergence {
                    seed: left.seed,
                    tick: Some(lt.tick),
                    column: col.into(),
                    left_value: lv.into(),
                    right_value: rv.into(),
                });
            }
        }
    }
    if left.tick_columns.len() != right.tick_columns.len() {
        return Some(Divergence {
            seed: left.seed,
            tick: None,
            column: "tick_columns_len".into(),
            left_value: left.tick_columns.len().to_string(),
            right_value: right.tick_columns.len().to_string(),
        });
    }
    if left.final_hash != right.final_hash {
        return Some(Divergence {
            seed: left.seed,
            tick: None,
            column: "final_hash".into(),
            left_value: left.final_hash.clone(),
            right_value: right.final_hash.clone(),
        });
    }
    None
}

fn compare_cmd(mut args: &[&str]) -> Result<(), String> {
    let mut left_path: Option<&str> = None;
    let mut right_path: Option<&str> = None;
    let mut as_json = false;

    while !args.is_empty() {
        args = match args {
            ["--left", v, rest @ ..] if left_path.is_none() => {
                left_path = Some(v);
                rest
            }
            ["--right", v, rest @ ..] if right_path.is_none() => {
                right_path = Some(v);
                rest
            }
            ["--json", rest @ ..] if !as_json => {
                as_json = true;
                rest
            }
            _ => return Err(USAGE.into()),
        };
    }

    let left_path = left_path.ok_or(USAGE)?;
    let right_path = right_path.ok_or(USAGE)?;
    let mut left = load_report(left_path).map_err(|e| emit_compare_error_json(as_json, e))?;
    let mut right = load_report(right_path).map_err(|e| emit_compare_error_json(as_json, e))?;

    if left.start_seed != right.start_seed
        || left.seed_count != right.seed_count
        || left.ticks != right.ticks
    {
        return Err(emit_compare_error_json(
            as_json,
            format!(
                "metadata mismatch: left(start_seed={}, seed_count={}, ticks={}) != right(start_seed={}, seed_count={}, ticks={})",
                left.start_seed,
                left.seed_count,
                left.ticks,
                right.start_seed,
                right.seed_count,
                right.ticks
            ),
        ));
    }

    for sr in &mut left.seeds {
        sr.tick_columns.sort_by_key(|t| t.tick);
    }
    for sr in &mut right.seeds {
        sr.tick_columns.sort_by_key(|t| t.tick);
    }

    let total_seeds = left.seed_count;
    let mut divergent_seed_count = 0u64;
    let mut first_div: Option<Divergence> = None;

    for (ls, rs) in left.seeds.iter().zip(right.seeds.iter()) {
        if ls.seed != rs.seed {
            divergent_seed_count += 1;
            if first_div.is_none() {
                first_div = Some(Divergence {
                    seed: ls.seed.min(rs.seed),
                    tick: None,
                    column: "seed".into(),
                    left_value: ls.seed.to_string(),
                    right_value: rs.seed.to_string(),
                });
            }
            continue;
        }
        if let Some(div) = compare_seed(ls, rs) {
            divergent_seed_count += 1;
            if first_div.is_none() {
                first_div = Some(div);
            }
        }
    }

    let matched_seed_count = total_seeds - divergent_seed_count;
    let equal = divergent_seed_count == 0;

    if as_json {
        let payload = json!({
            "schema": COMPARE_SCHEMA,
            "equal": equal,
            "left_backend": left.backend,
            "right_backend": right.backend,
            "left_matrix_digest": left.matrix_digest,
            "right_matrix_digest": right.matrix_digest,
            "start_seed": left.start_seed,
            "seed_count": left.seed_count,
            "ticks": left.ticks,
            "total_seeds": total_seeds,
            "matched_seed_count": matched_seed_count,
            "divergent_seed_count": divergent_seed_count,
            "first_divergent_seed": first_div.as_ref().map(|d| d.seed),
            "first_divergent_tick": first_div.as_ref().and_then(|d| d.tick),
            "first_divergent_column": first_div.as_ref().map(|d| d.column.as_str()),
            "left_value": first_div.as_ref().map(|d| d.left_value.as_str()),
            "right_value": first_div.as_ref().map(|d| d.right_value.as_str()),
        });
        println!("{payload}");
    }

    if let Some(div) = first_div {
        let tick_text = div.tick.map_or_else(|| "none".into(), |t| t.to_string());
        if !as_json {
            println!(
                "determinism compare DIVERGED first_divergent_seed={} first_divergent_tick={} first_divergent_column={} left_value={} right_value={} matched_seed_count={} divergent_seed_count={} total_seeds={}",
                div.seed,
                tick_text,
                div.column,
                div.left_value,
                div.right_value,
                matched_seed_count,
                divergent_seed_count,
                total_seeds
            );
        }
        return Err(format!(
            "determinism divergence: seed={} tick={} column={} left={} right={}",
            div.seed, tick_text, div.column, div.left_value, div.right_value
        ));
    }

    if !as_json {
        println!(
            "determinism compare MATCH left_backend={} right_backend={} matched_seed_count={} divergent_seed_count=0 total_seeds={} matrix_digest={}",
            left.backend, right.backend, matched_seed_count, total_seeds, left.matrix_digest
        );
    }
    Ok(())
}

/// Dispatches `strata determinism run|compare`.
pub fn run(args: &[&str]) -> Result<(), String> {
    if args.first() == Some(&"run")
        && args
            .windows(2)
            .any(|pair| matches!(pair, ["--suite", "organic"]))
    {
        return organic::run(&args[1..]);
    }
    match args {
        ["run", rest @ ..] => run_cmd(rest),
        ["compare", rest @ ..] => compare_cmd(rest),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tick(tick: u64, tag: &str) -> TickColumns {
        TickColumns {
            tick,
            world_hash: format!("w{tag}"),
            rng_hash: format!("r{tag}"),
            motion_hash: format!("m{tag}"),
            entity_hash: format!("e{tag}"),
            event_hash: format!("v{tag}"),
        }
    }

    #[test]
    fn compare_seed_scans_common_prefix_before_len_mismatch() {
        let left = SeedReport {
            seed: 7,
            final_hash: "0000000000000001".into(),
            tick_columns: (0..6).map(|t| sample_tick(t, "a")).collect(),
        };
        let mut right = SeedReport {
            seed: 7,
            final_hash: "0000000000000001".into(),
            tick_columns: (0..4).map(|t| sample_tick(t, "a")).collect(),
        };
        let len_div = compare_seed(&left, &right).expect("expected length divergence");
        assert_eq!(len_div.tick, None);
        assert_eq!(len_div.column, "tick_columns_len");
        assert_eq!(len_div.left_value, "6");
        assert_eq!(len_div.right_value, "4");

        right.tick_columns[2].event_hash = "tampered".into();
        let prefix_div = compare_seed(&left, &right).expect("expected prefix divergence");
        assert_eq!(prefix_div.seed, 7);
        assert_eq!(prefix_div.tick, Some(2));
        assert_eq!(prefix_div.column, "event_hash");
        assert_eq!(prefix_div.left_value, "va");
        assert_eq!(prefix_div.right_value, "tampered");
    }
}
