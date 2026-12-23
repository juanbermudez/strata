//! The twelve core tools.

use std::{collections::BTreeMap, fs};

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use strata_observe::{
    check, codes::code_for_scene_error, codes::code_for_step_fault, explain_code, swarm, DiagCode,
    DiagnosticFinding, PlayVerdict, Query, ScriptedInput, Select, Severity,
};
use strata_world::{
    any_tag_matches, scene::SceneErrorKind, BehaviorDef, InputFate, JumpTrace, NameTag,
    PatchRejection, RevisionId, SceneDoc, ScenePatchOp, TickInputs, World,
};

use super::{
    find_tool,
    session::{
        fail, fate_row, inside, pretty, read_json, valid_name, PlaySession, DEFAULT_ACTIONS,
        FATE_COLS, MANIFEST,
    },
    Session, ToolError, ToolResult, Toolset,
};

// ------------------------------------------------------------------ helpers

fn hint_for(arg: &str) -> &'static str {
    match arg {
        "ops" => "Read resources/read strata://schema/patch or explain_code op:<name>.",
        "source" => "Read resources/read strata://schema/behavior.",
        "scenario" => "Read resources/read strata://schema/play.",
        _ => "Check the argument type against the tool's inputSchema.",
    }
}

fn bad_arg(arg: &str, detail: impl std::fmt::Display) -> ToolError {
    ToolError(json!({
        "error": "invalid_arguments",
        "arg": arg,
        "detail": detail.to_string(),
        "hint": hint_for(arg),
    }))
}

pub fn opt<T: DeserializeOwned>(args: &Value, key: &str) -> Result<Option<T>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| bad_arg(key, e)),
    }
}

pub fn req<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T, ToolError> {
    opt(args, key)?.ok_or_else(|| bad_arg(key, "missing required argument"))
}

/// A string or an array of strings.
fn names(args: &Value, key: &str) -> Result<Vec<String>, ToolError> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        _ => Ok(opt(args, key)?.unwrap_or_default()),
    }
}

fn hex(v: u64) -> String {
    format!("{v:016x}")
}

fn rejection(r: PatchRejection, want: Option<u64>) -> ToolError {
    let have = r.head.0;
    if r.errors
        .iter()
        .any(|e| e.kind == SceneErrorKind::StaleRevision)
    {
        return ToolError(json!({
            "error": "stale_revision",
            "code": DiagCode::PATCH_STALE_REVISION.id(),
            "want": want,
            "have": have,
            "hint": format!("Read revision {have} and send the patch again."),
        }));
    }
    let errors: Vec<Value> = r
        .errors
        .iter()
        .map(|e| {
            json!({ "code": code_for_scene_error(e.kind).id(), "entity": e.entity, "path": e.pointer, "msg": e.detail })
        })
        .collect();
    ToolError(json!({
        "error": "patch_rejected",
        "code": errors[0]["code"],
        "head": have,
        "errors": errors,
        "hint": "Nothing was applied. Fix the op at the path; explain_code <code> describes it.",
    }))
}

/// Error-level findings in full, plus counts.
fn finding_summary(findings: &[DiagnosticFinding]) -> Value {
    let count = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
    json!({
        "errors": count(Severity::Error),
        "warnings": count(Severity::Warn),
        "findings": findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .map(DiagnosticFinding::to_json)
            .collect::<Vec<_>>(),
    })
}

fn merge(mut base: Value, extra: Value) -> Value {
    if let (Some(b), Value::Object(e)) = (base.as_object_mut(), extra) {
        b.extend(e);
    }
    base
}

fn jump_row(world: Option<&World>, j: &JumpTrace) -> Value {
    let key = |e| world.and_then(|w| w.key_of(e));
    json!({
        "actor": key(j.actor),
        "target": j.target_obstacle.and_then(key),
        "vertical_gap_mm": j.vertical_gap_mm,
        "horizontal_gap_mm": j.horizontal_gap_mm,
        "cleared": j.cleared,
        "launch_tick": j.launch_tick,
        "end_tick": j.end_tick,
        "apex_foot_mm": j.apex_foot_mm,
    })
}

fn blocked(f: &InputFate) -> bool {
    matches!(
        f,
        InputFate::ConsumedByUi { .. } | InputFate::RejectedByGuard { .. } | InputFate::Unhandled
    )
}

/// `[scene_rev, tick, hash]` of the live world.
fn stamp(p: &PlaySession) -> Value {
    let s = p.world.stamp();
    json!([p.scene_rev(s.revision.0), s.tick, hex(s.state_hash)])
}

// -------------------------------------------------------------- project_init

pub fn project_init(s: &mut Session, a: &Value) -> ToolResult {
    if let Some(p) = opt::<String>(a, "path")? {
        let root = inside(s.root(), &p)?;
        s.set_root(root);
    }
    let mut files = Vec::new();
    if !s.has_manifest() {
        let name: String = opt(a, "name")?.unwrap_or_else(|| "project".into());
        let scene: String = opt(a, "scene")?.unwrap_or_else(|| "main".into());
        let actions: Vec<String> = opt(a, "actions")?
            .unwrap_or_else(|| DEFAULT_ACTIONS.iter().map(|s| s.to_string()).collect());
        if !valid_name(&scene) {
            return Err(fail(
                "invalid_name",
                None,
                "Scene names use [a-z0-9_-], 1..=64 bytes.",
            ));
        }
        if actions.len() > strata_world::scene::MAX_ACTIONS {
            return Err(fail(
                "action_table_too_large",
                Some(DiagCode::ACTION_TABLE_TOO_LARGE),
                "List at most 64 actions.",
            ));
        }
        let mut sorted = actions.clone();
        sorted.sort();
        if sorted.windows(2).any(|w| w[0] == w[1]) {
            return Err(fail(
                "duplicate_action",
                Some(DiagCode::DUPLICATE_ACTION),
                "List each action once.",
            ));
        }
        let root = s.root().to_owned();
        for dir in ["scenes", "behaviors", "plays", "assets", ".strata"] {
            fs::create_dir_all(root.join(dir))
                .map_err(|e| fail("io_error", None, &e.to_string()))?;
        }
        let manifest = json!({
            "strata_project": 1, "name": name, "startup_scene": scene, "tick_hz": 60, "actions": actions,
        });
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(MANIFEST))
            .and_then(|mut f| std::io::Write::write_all(&mut f, pretty(&manifest).as_bytes()))
            .map_err(|e| fail("io_error", None, &e.to_string()))?;
        let _ = fs::write(root.join(".strata/.gitignore"), "*\n");
        files.push(MANIFEST.to_string());
    }
    let project = s.project()?;
    let startup = project.manifest.startup_scene.clone();
    if !project
        .root
        .join(format!("scenes/{startup}.scene.json"))
        .exists()
    {
        let mut doc = SceneDoc::new(&startup);
        doc.actions = project.manifest.actions.clone();
        project.create_scene(doc)?;
        files.push(format!("scenes/{startup}.scene.json"));
    }
    let (pname, actions) = (
        project.manifest.name.clone(),
        project.manifest.actions.clone(),
    );
    let (scene, st) = project.scene(None)?;
    let rev = st.history.head().0;
    let enabled: Vec<&str> = Toolset::OPTIONAL
        .iter()
        .filter(|t| s.is_enabled(**t))
        .map(|t| t.name())
        .collect();
    Ok(json!({
        "created": !files.is_empty(),
        "files": files,
        "project": pname,
        "scene": scene,
        "rev": rev,
        "actions": actions,
        "toolsets": { "enabled": enabled, "optional": Toolset::OPTIONAL.map(Toolset::name) },
    }))
}

// ---------------------------------------------------------------- scene_read

pub fn scene_read(s: &mut Session, a: &Value) -> ToolResult {
    let scene: Option<String> = opt(a, "scene")?;
    let ids = names(a, "ids")?;
    let component: Option<String> = opt(a, "component")?;
    let summary = opt::<bool>(a, "summary")?.unwrap_or(false);
    let diff_from: Option<u64> = opt(a, "diff_from")?;
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let h = &st.history;
    let doc = h.head_doc();
    let head = json!({ "scene": name, "rev": h.head().0, "digest": hex(doc.digest()) });
    if let Some(from) = diff_from {
        let ops = h.diff_revisions(RevisionId(from), h.head()).map_err(|_| {
            fail(
                "unknown_revision",
                Some(DiagCode::PATCH_STALE_REVISION),
                &format!("Use a revision between 0 and {}.", h.head().0),
            )
        })?;
        return Ok(merge(head, json!({ "from": from, "ops": ops })));
    }
    if summary {
        let entities: Vec<Value> = doc
            .entities
            .iter()
            .map(|(k, r)| {
                let comps: Vec<&str> = strata_world::scene::COMPONENT_KEYS
                    .iter()
                    .copied()
                    .filter(|c| *c != "tags" && r.component_json(c).is_some())
                    .collect();
                json!([k, comps])
            })
            .collect();
        return Ok(merge(
            head,
            json!({
                "actions": doc.actions,
                "entities": entities,
                "behaviors": doc.behaviors.keys().collect::<Vec<_>>(),
            }),
        ));
    }
    if !ids.is_empty() || component.is_some() {
        let mut out = serde_json::Map::new();
        for (k, r) in &doc.entities {
            if !ids.is_empty() && !ids.contains(k) {
                continue;
            }
            let v = match &component {
                Some(c) => match r.component_json(c) {
                    Some(v) => v,
                    None => continue,
                },
                None => serde_json::to_value(r).unwrap_or(Value::Null),
            };
            out.insert(k.clone(), v);
        }
        return Ok(merge(head, json!({ "entities": out })));
    }
    Ok(merge(head, json!({ "doc": **doc })))
}

// --------------------------------------------------------------- scene_patch

/// Applies ops through the scene history and commits files and live edits.
fn apply_patch(
    s: &mut Session,
    scene: Option<&str>,
    label: &str,
    ops: Vec<ScenePatchOp>,
    expect: Option<u64>,
    dry_run: bool,
) -> ToolResult {
    let (name, st) = s.project()?.scene(scene)?;
    let base = expect.map(RevisionId).unwrap_or(st.history.head());
    if dry_run {
        let mut trial = st.history.clone();
        let out = trial
            .apply(base, label, &ops)
            .map_err(|r| rejection(r, expect))?;
        let findings = check(trial.head_doc());
        return Ok(merge(
            json!({ "dry_run": true, "scene": name, "rev": out.rev.0, "touched": out.touched }),
            finding_summary(&findings),
        ));
    }
    let out = st
        .history
        .apply(base, label, &ops)
        .map_err(|r| rejection(r, expect))?;
    let findings = check(st.history.head_doc());
    let applied = ops.len();
    let live = s.commit(&name, label, ops, &out)?;
    Ok(merge(
        json!({
            "scene": name, "rev": out.rev.0, "digest": hex(out.digest), "applied": applied,
            "touched": out.touched, "live_tick": live,
        }),
        finding_summary(&findings),
    ))
}

pub fn scene_patch(s: &mut Session, a: &Value) -> ToolResult {
    let ops: Vec<ScenePatchOp> = req(a, "ops")?;
    let scene: Option<String> = opt(a, "scene")?;
    let label: String = opt(a, "label")?.unwrap_or_else(|| "patch".into());
    let expect: Option<u64> = opt(a, "expect_rev")?;
    let dry_run = opt::<bool>(a, "dry_run")?.unwrap_or(false);
    apply_patch(s, scene.as_deref(), &label, ops, expect, dry_run)
}

pub fn scene_revert(s: &mut Session, a: &Value) -> ToolResult {
    let to: u64 = req(a, "to_rev")?;
    let scene: Option<String> = opt(a, "scene")?;
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let out = st
        .history
        .revert_to(RevisionId(to))
        .map_err(|r| rejection(r, None))?;
    let entry = st.history.entries().last().expect("revert appended");
    let (label, ops) = (entry.label.clone(), entry.ops.clone());
    let reverted = ops.len();
    let live = s.commit(&name, &label, ops, &out)?;
    Ok(json!({
        "scene": name, "rev": out.rev.0, "to_rev": to, "digest": hex(out.digest),
        "reverted_ops": reverted, "touched": out.touched, "live_tick": live,
    }))
}

// ------------------------------------------------------------ behavior_write

pub fn behavior_write(s: &mut Session, a: &Value) -> ToolResult {
    let name: String = req(a, "name")?;
    if !valid_name(&name) {
        return Err(fail(
            "invalid_name",
            None,
            "Behavior names use [a-z0-9_-], 1..=64 bytes.",
        ));
    }
    let source: Value = req(a, "source")?;
    let def: BehaviorDef = serde_json::from_value(source).map_err(|e| {
        ToolError(json!({
            "error": "behavior_invalid",
            "code": DiagCode::BEHAVIOR_INVALID.id(),
            "detail": e.to_string(),
            "hint": hint_for("source"),
        }))
    })?;
    let attach = names(a, "attach_to")?;
    let dry_run = opt::<bool>(a, "dry_run")?.unwrap_or(false);
    let rules = def.rules.len();
    let mut ops = vec![ScenePatchOp::DefineBehavior {
        name: name.clone(),
        def: Some(def),
    }];
    ops.extend(attach.iter().map(|id| ScenePatchOp::AttachBehavior {
        id: id.clone(),
        behavior: name.clone(),
    }));
    let out = apply_patch(s, None, &format!("behavior {name}"), ops, None, dry_run)?;
    Ok(merge(
        out,
        json!({ "behavior": name, "rules": rules, "attached": attach,
                "file": format!("behaviors/{name}.behavior.json") }),
    ))
}

// -------------------------------------------------------------- critic_check

pub fn critic_check(s: &mut Session, a: &Value) -> ToolResult {
    let scene: Option<String> = opt(a, "scene")?;
    let only = names(a, "only")?;
    let limit = opt::<usize>(a, "limit")?.unwrap_or(50);
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let findings: Vec<DiagnosticFinding> = check(st.history.head_doc())
        .into_iter()
        .filter(|f| only.is_empty() || only.iter().any(|c| c.eq_ignore_ascii_case(&f.code.id())))
        .collect();
    let count = |sev: Severity| findings.iter().filter(|f| f.severity == sev).count();
    Ok(json!({
        "scene": name,
        "rev": st.history.head().0,
        "errors": count(Severity::Error),
        "warnings": count(Severity::Warn),
        "info": count(Severity::Info),
        "findings": findings.iter().take(limit).map(DiagnosticFinding::to_json).collect::<Vec<_>>(),
    }))
}

// --------------------------------------------------------------- critic_play

fn verdict_json(v: &PlayVerdict, world: Option<&World>) -> Value {
    let blocked_rows: Vec<Value> = match world {
        Some(w) => v
            .fates
            .iter()
            .filter(|f| f.pressed && blocked(&f.fate))
            .take(8)
            .map(|f| fate_row(w, f))
            .collect(),
        None => Vec::new(),
    };
    merge(
        v.to_json(),
        json!({
            "blame": v.blame,
            "jumps": v.jumps.iter().map(|j| jump_row(world, j)).collect::<Vec<_>>(),
            "fates": v.fates.len(),
            "blocked": blocked_rows,
        }),
    )
}

pub fn critic_play(s: &mut Session, a: &Value) -> ToolResult {
    use strata_observe::*;

    let raw: Value = req(a, "scenario")?;
    let snapshot = if let Some(tick) = opt::<u64>(a, "from_tick")? {
        let p = s.play.as_ref().ok_or_else(no_play)?;
        let snap = if tick == p.world.tick() {
            p.world.snapshot()
        } else {
            p.tape
                .seek(tick)
                .map_err(|err| bad_arg("from_tick", format!("{err:?}")))?
                .snapshot()
        };
        Some((p.scene_rev(snap.stamp().revision.0), snap))
    } else {
        None
    };
    let save: Option<String> = opt(a, "save")?;
    let seeds: Option<Vec<u64>> = opt(a, "seeds")?;
    let expect: Option<u64> = opt(a, "expect_rev")?;
    let project = s.project()?;
    let scenario: PlayScenario = match &raw {
        Value::String(n) if valid_name(n) => read_json(
            &project.root.join(format!("plays/{n}.play.json")),
            &format!("plays/{n}.play.json"),
        )?,
        Value::String(_) => {
            return Err(fail(
                "invalid_name",
                None,
                "Scenario names use [a-z0-9_-], 1..=64 bytes.",
            ))
        }
        v => serde_json::from_value(v.clone()).map_err(|e| bad_arg("scenario", e))?,
    };
    if let Some(n) = &save {
        if !valid_name(n) {
            return Err(fail(
                "invalid_name",
                None,
                "Scenario names use [a-z0-9_-], 1..=64 bytes.",
            ));
        }
        let dir = project.root.join("plays");
        fs::create_dir_all(&dir)
            .and_then(|_| fs::write(dir.join(format!("{n}.play.json")), pretty(&scenario)))
            .map_err(|e| fail("io_error", None, &e.to_string()))?;
    }
    let (name, st) = project.scene(None)?;
    let head = snapshot
        .as_ref()
        .map_or_else(|| st.history.head().0, |(rev, _)| *rev);
    if let Some(want) = expect.filter(|w| *w != head) {
        return Err(ToolError(json!({
            "error": "stale_revision", "code": DiagCode::PATCH_STALE_REVISION.id(), "want": want, "have": head,
            "hint": format!("Read revision {head} and run again."),
        })));
    }
    let doc = st.history.head_doc().clone();
    let snapshot = snapshot.map(|(_, snap)| snap);
    if let Some(seeds) = seeds.filter(|s| !s.is_empty()) {
        let start = match snapshot {
            Some(snap) => swarm::SwarmStart::Snapshot(Box::new(snap)),
            None => swarm::SwarmStart::Scene(doc),
        };
        let jobs: Vec<_> = seeds
            .iter()
            .map(|&seed| swarm::SwarmJob {
                start: start.clone(),
                scenario: PlayScenario {
                    seed: Some(seed),
                    ..scenario.clone()
                },
            })
            .collect();
        let verdicts = swarm::run_swarm_scenarios(&jobs, super::workers());
        let runs: Vec<Value> = seeds.iter().zip(verdicts)
            .map(|(seed, v)| {
                json!({ "seed": seed, "pass": v.pass, "ticks": v.final_tick, "blame": v.blame })
            })
            .collect();
        let passed = runs.iter().filter(|r| r["pass"] == true).count();
        return Ok(json!({
            "scene": name, "rev": head, "pass": passed == runs.len(),
            "passed": passed, "runs": runs,
        }));
    }
    let (world, verdict) = match snapshot {
        Some(snap) => (
            Some(snap.to_world()),
            play_world(snap.to_world(), &scenario),
        ),
        None => (World::from_scene(&doc).ok(), play(&doc, &scenario)),
    };
    s.critic_fates = match &world {
        Some(w) => verdict.fates.iter().map(|f| fate_row(w, f)).collect(),
        None => Vec::new(),
    };
    Ok(merge(
        json!({ "scene": name, "rev": head }),
        verdict_json(&verdict, world.as_ref()),
    ))
}

// ------------------------------------------------------------------- play_*

fn parse_select(name: &str) -> Result<Select, ToolError> {
    Ok(match name {
        "entities" => Select::Entities,
        "ui" => Select::Ui,
        "fates" => Select::Fates,
        "jumps" => Select::Jumps,
        "triggers" => Select::Triggers,
        "vars" => Select::Vars,
        "smart_slots" => Select::SmartSlots,
        _ => {
            return Err(bad_arg(
                "select",
                "use entities|ui|fates|jumps|triggers|vars|smart_slots",
            ))
        }
    })
}

pub fn no_play() -> ToolError {
    fail("no_play_session", None, "Call play_step first.")
}

fn run_query(p: &PlaySession, q: &Query) -> ToolResult {
    let table = p
        .engine
        .run(q)
        .map_err(|e| fail("query_failed", None, &format!("{e:?}")))?;
    let mut v: Value = serde_json::from_str(&table.to_json())
        .map_err(|e| fail("query_failed", None, &e.to_string()))?;
    if let Some(rev) = v["s"][0].as_u64() {
        v["s"][0] = json!(p.scene_rev(rev));
    }
    Ok(v)
}

pub fn play_step(s: &mut Session, a: &Value) -> ToolResult {
    let reset = opt::<bool>(a, "reset")?.unwrap_or(false);
    let ticks: u64 = opt(a, "ticks")?.unwrap_or(1);
    let inputs: Vec<ScriptedInput> = opt(a, "inputs")?.unwrap_or_default();
    let select: Option<String> = opt(a, "select")?;
    if ticks > 100_000 {
        return Err(bad_arg("ticks", "at most 100000 per call"));
    }
    let select = select.as_deref().map(parse_select).transpose()?;
    if reset || s.play.is_none() {
        let (name, st) = s.project()?.scene(None)?;
        s.play = Some(PlaySession::new(name, &st.history));
    }
    let p = s.play.as_mut().expect("play session");
    for i in &inputs {
        if let Some(bad) = i
            .press
            .iter()
            .chain(&i.release)
            .find(|n| p.world.action_id(n).is_none())
        {
            return Err(fail(
                "unknown_action",
                Some(DiagCode::ACTION_UNKNOWN),
                &format!("'{bad}' is not in the scene action table."),
            ));
        }
    }
    let script: BTreeMap<u64, &ScriptedInput> = inputs.iter().map(|i| (i.tick, i)).collect();
    let mut edits = 0;
    let mut blocked_rows = Vec::new();
    let mut jumps = Vec::new();
    for i in 0..ticks {
        let mut tick_inputs = TickInputs::new();
        if i == 0 {
            edits = p.pending.len();
            for e in p.pending.drain(..) {
                tick_inputs = tick_inputs.edit(e);
            }
        }
        if let Some(si) = script.get(&i) {
            if let Some(ax) = si.axes {
                p.axes = ax;
            }
            for n in &si.press {
                tick_inputs = tick_inputs.press(p.world.action_id(n).expect("checked"));
            }
            for n in &si.release {
                tick_inputs = tick_inputs.release(p.world.action_id(n).expect("checked"));
            }
            tick_inputs.external = si.external.clone();
        }
        tick_inputs.axes = p.axes;
        let report = p.world.step(&tick_inputs).map_err(|f| {
            fail(
                "step_fault",
                Some(code_for_step_fault(&f)),
                "Reset with play_step {\"reset\":true}.",
            )
        })?;
        p.tape.record_step(&tick_inputs, &p.world, &report);
        p.engine.commit(&p.world, &report);
        for f in report
            .fates
            .iter()
            .filter(|f| f.pressed && blocked(&f.fate))
        {
            if blocked_rows.len() < 8 {
                blocked_rows.push(fate_row(&p.world, f));
            }
        }
        jumps.extend(report.jumps.iter().map(|j| jump_row(Some(&p.world), j)));
    }
    let mut out = json!({
        "s": stamp(p), "stepped": ticks, "edits": edits, "blocked": blocked_rows, "jumps": jumps,
    });
    if let Some(sel) = select {
        out["q"] = run_query(p, &Query::new(sel))?;
    }
    Ok(out)
}

pub fn play_query(s: &mut Session, a: &Value) -> ToolResult {
    let select = parse_select(&req::<String>(a, "select")?)?;
    let tag_prefix: Option<String> = opt(a, "tag_prefix")?;
    let limit = opt::<u16>(a, "limit")?.unwrap_or(0);
    if tag_prefix.is_some()
        && !matches!(
            select,
            Select::Entities | Select::Ui | Select::Vars | Select::SmartSlots
        )
    {
        return Err(bad_arg(
            "tag_prefix",
            "applies to entities|ui|vars|smart_slots",
        ));
    }
    let q = Query {
        select: Some(select),
        at_tick: opt(a, "at_tick")?,
        since_tick: opt(a, "since")?,
        ids: names(a, "ids")?,
        // Filter the whole table first, then apply the limit.
        limit: if tag_prefix.is_some() {
            u16::MAX
        } else {
            limit
        },
    };
    let p = s.play.as_ref().ok_or_else(no_play)?;
    let mut v = run_query(p, &q)?;
    if let Some(prefix) = tag_prefix {
        filter_by_tag(p, &q, &mut v, &prefix, limit);
    }
    Ok(v)
}

/// Keeps rows whose entity (column 0) carries a tag equal to `prefix` or
/// below it in the dot hierarchy, using the tags of the queried tick.
fn filter_by_tag(p: &PlaySession, q: &Query, table: &mut Value, prefix: &str, limit: u16) {
    let history = p.engine.history();
    let snap = q
        .at_tick
        .and_then(|t| history.get(t))
        .or_else(|| history.latest());
    let world = snap.map_or(&p.world, |s| s.world());
    let tagged = |key: &str| {
        world
            .entity_by_key(key)
            .and_then(|e| world.get::<NameTag>(e))
            .is_some_and(|n| any_tag_matches(&n.tags, prefix))
    };
    let rows: Vec<Value> = table["rows"]
        .as_array()
        .map(|r| {
            r.iter()
                .filter(|row| row[0].as_str().is_some_and(tagged))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let keep = if limit == 0 { 50 } else { usize::from(limit) };
    table["total"] = json!(rows.len());
    table["rows"] = Value::Array(rows.into_iter().take(keep).collect());
    table["tag_prefix"] = json!(prefix);
}

pub fn play_fates(s: &mut Session, a: &Value) -> ToolResult {
    let source: String = opt(a, "source")?
        .unwrap_or_else(|| if s.play.is_some() { "play" } else { "critic" }.into());
    let action: Option<String> = opt(a, "action")?;
    let from: u64 = opt(a, "from")?.unwrap_or(0);
    let to: u64 = opt(a, "to")?.unwrap_or(u64::MAX);
    let limit = opt::<usize>(a, "limit")?.unwrap_or(50);
    let rows: Vec<Value> = match source.as_str() {
        "play" => {
            let p = s.play.as_ref().ok_or_else(no_play)?;
            p.engine
                .ledger()
                .iter()
                .map(|f| fate_row(&p.world, &f))
                .collect()
        }
        "critic" => s.critic_fates.clone(),
        _ => return Err(bad_arg("source", "use play or critic")),
    };
    let rows: Vec<Value> = rows
        .into_iter()
        .filter(|r| {
            let t = r[0].as_u64().unwrap_or(0);
            t >= from && t <= to && action.as_deref().is_none_or(|n| r[2] == n)
        })
        .collect();
    let total = rows.len();
    Ok(json!({
        "source": source,
        "cols": FATE_COLS,
        "rows": rows.into_iter().take(limit).collect::<Vec<_>>(),
        "total": total,
    }))
}

// ---------------------------------------------------------- explain / enable

pub fn explain(_: &mut Session, a: &Value) -> ToolResult {
    let code: String = req(a, "code")?;
    if let Some(name) = code.trim().strip_prefix("tool:") {
        let t = find_tool(name)
            .ok_or_else(|| fail("unknown_topic", None, "Use a tool name from tools/list."))?;
        return Ok(json!({
            "id": format!("tool:{}", t.name), "kind": "tool", "toolset": t.toolset.name(),
            "summary": t.summary, "schema": t.input_schema,
        }));
    }
    let d = explain_code(&code).ok_or_else(|| {
        fail(
            "unknown_topic",
            None,
            "Use a code like RULE_0062, or component:<name>, op:<name>, guard:<name>, tool:<name>.",
        )
    })?;
    Ok(json!({
        "id": d.id, "kind": d.kind, "title": d.title, "severity": d.severity.map(Severity::as_str),
        "summary": d.summary, "schema": d.schema, "fix": d.fix_hint,
    }))
}

pub fn tools_enable(s: &mut Session, a: &Value) -> ToolResult {
    let wanted = names(a, "toolsets")?;
    let mut unknown = Vec::new();
    for w in &wanted {
        match (w.as_str(), Toolset::parse(w)) {
            ("all", _) => Toolset::OPTIONAL
                .iter()
                .filter(|t| !matches!(t, Toolset::Asset | Toolset::Dcc))
                .for_each(|t| {
                    s.enable(*t);
                }),
            (_, Some(t)) => {
                s.enable(t);
            }
            (_, None) => unknown.push(w.clone()),
        }
    }
    let enabled: Vec<&str> = Toolset::OPTIONAL
        .iter()
        .filter(|t| s.is_enabled(**t))
        .map(|t| t.name())
        .collect();
    Ok(json!({
        "enabled": enabled,
        "unavailable": [],
        "unknown": unknown,
        "listed": s.listed_tools().count(),
    }))
}
