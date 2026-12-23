//! Copy-on-write change verification for MCP.

use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};
use strata_observe::{
    change_prove::{prove_change, AllowedPart, BlamedDiff, ChangeProveRequest},
    PlayScenario,
};
use strata_world::{
    diff_blame::WriterCause, scene::diff_docs, FiringCause, InputFate, RevisionHistory, RevisionId,
    SceneDoc, SceneError, ScenePatchOp,
};

use super::{
    base::{opt, req},
    session::{fail, inside, read_json, valid_name, Project},
    Session, ToolError, ToolResult,
};

#[derive(Deserialize)]
struct SceneJournal {
    initial: SceneDoc,
    revs: Vec<JournalEntry>,
}

#[derive(Deserialize)]
struct JournalEntry {
    label: String,
    ops: Vec<ScenePatchOp>,
}

fn invalid_scene(errors: Vec<SceneError>) -> ToolError {
    let mut error = fail("scene_invalid", None, "The scene history did not validate.");
    error.0["errors"] = json!(errors.into_iter().map(|e| e.detail).collect::<Vec<_>>());
    error
}

fn read_history(root: &Path, name: &str) -> Result<RevisionHistory, ToolError> {
    let scene = format!("scenes/{name}.scene.json");
    let mut disk: SceneDoc = read_json(&inside(root, &scene)?, &scene)?;
    let mut names: Vec<_> = disk.behaviors.keys().cloned().collect();
    names.extend(
        disk.entities
            .values()
            .filter_map(|r| r.components.behavior.clone()),
    );
    names.sort_unstable();
    names.dedup();
    for name in names.into_iter().filter(|name| valid_name(name)) {
        let rel = format!("behaviors/{name}.behavior.json");
        let path = inside(root, &rel)?;
        if path.is_file() {
            disk.behaviors.insert(name, read_json(&path, &rel)?);
        }
    }

    let rel = format!(".strata/journal/{name}.json");
    let path = inside(root, &rel)?;
    if !path.is_file() {
        return RevisionHistory::new(disk).map_err(invalid_scene);
    }
    let journal: SceneJournal = read_json(&path, &rel)?;
    let mut history = RevisionHistory::new(journal.initial).map_err(invalid_scene)?;
    for entry in journal.revs {
        history
            .apply(history.head(), &entry.label, &entry.ops)
            .map_err(|r| invalid_scene(r.errors))?;
    }
    if **history.head_doc() != disk {
        let ops = diff_docs(history.head_doc(), &disk);
        history
            .apply(history.head(), "external edit", &ops)
            .map_err(|r| invalid_scene(r.errors))?;
        if **history.head_doc() != disk {
            return Err(fail(
                "external_edit_rejected",
                None,
                "The scene differs from its journal in fields that a scene patch cannot change.",
            ));
        }
    }
    Ok(history)
}

fn read_scenario(root: &Path, raw: Value) -> Result<PlayScenario, ToolError> {
    let mut raw = match raw {
        Value::String(name) if valid_name(&name) => {
            let rel = format!("plays/{name}.play.json");
            read_json(&inside(root, &rel)?, &rel)?
        }
        Value::String(_) => {
            return Err(fail(
                "invalid_name",
                None,
                "Scenario names use [a-z0-9_-], 1..=64 bytes.",
            ))
        }
        raw => raw,
    };
    if let Some(obj) = raw.as_object_mut() {
        obj.entry("goals").or_insert_with(|| json!([]));
    }
    serde_json::from_value(raw).map_err(|e| {
        ToolError(json!({
            "error": "invalid_arguments", "arg": "scenario", "detail": e.to_string(),
        }))
    })
}

fn writer_json(writer: &WriterCause) -> Value {
    match writer {
        WriterCause::BehaviorRule {
            behavior,
            rule,
            pc,
            cause,
        } => {
            let cause = match cause {
                FiringCause::Tick => json!({"kind": "tick"}),
                FiringCause::Input(seq) => json!({"kind": "input", "seq": seq}),
                FiringCause::Enter(entity) => json!({"kind": "enter", "entity": entity.to_bits()}),
                FiringCause::External(payload) => json!({"kind": "external", "payload": payload}),
            };
            json!({"kind": "behavior_rule", "behavior": behavior, "rule": rule, "pc": pc, "cause": cause})
        }
        WriterCause::InputFate { seq, action, fate } => {
            let detail = match fate {
                InputFate::Unhandled => Value::Null,
                InputFate::ConsumedByUi { layer, .. } => json!({"layer": layer}),
                InputFate::ConsumedByGameplay { handler_idx, .. } => {
                    json!({"handler": handler_idx})
                }
                InputFate::RejectedByGuard {
                    guard_code,
                    margin_mm,
                    ..
                } => {
                    json!({"guard": guard_code.name(), "margin": margin_mm, "unit": guard_code.unit()})
                }
            };
            json!({"kind": "input_fate", "seq": seq, "action": action, "fate": fate.kind_name(),
                "entity": fate.entity().map(|e| e.to_bits()), "detail": detail})
        }
        WriterCause::Motion => json!({"kind": "motion"}),
        WriterCause::SceneEdit => json!({"kind": "scene_edit"}),
        WriterCause::Unknown => json!({"kind": "unknown"}),
    }
}

fn diff_json(row: &BlamedDiff) -> Value {
    let d = &row.divergence;
    json!({
        "entity": d.entity.map(|e| e.to_bits()), "key": d.key, "component": d.component,
        "field": d.field, "left": d.left, "right": d.right,
        "left_writer": row.left_writer.as_ref().map(writer_json),
        "right_writer": row.right_writer.as_ref().map(writer_json),
    })
}

pub fn change_prove(s: &mut Session, a: &Value) -> ToolResult {
    let mut request = ChangeProveRequest {
        ops: req(a, "ops")?,
        expect_rev: opt(a, "expect_rev")?.map(RevisionId),
        allow: opt(a, "allow")?.unwrap_or_default(),
        expect_end: opt(a, "expect_end")?.unwrap_or_default(),
        ..ChangeProveRequest::default()
    };
    request
        .allow
        .extend(opt::<Vec<AllowedPart>>(a, "says")?.unwrap_or_default());
    if let Some(raw) = opt(a, "scenario")? {
        request.scenario = read_scenario(s.root(), raw)?;
    }
    let limit = opt::<usize>(a, "limit")?.unwrap_or(64);
    let project = Project::open(s.root())?;
    let scene: Option<String> = opt(a, "scene")?;
    let scene = project.resolve_scene(scene.as_deref())?;
    let history = read_history(s.root(), &scene)?;
    let verdict = prove_change(&history, &request);
    Ok(json!({
        "status": verdict.status, "ticks_compared": verdict.ticks_compared,
        "parted_at": verdict.parted_at, "shared_pages_initial": verdict.shared_pages_initial,
        "unexpected": verdict.unexpected.iter().take(limit).map(diff_json).collect::<Vec<_>>(),
        "unexpected_total": verdict.unexpected.len(),
        "unused_allowances": verdict.unused_allowances, "unmet_assertions": verdict.unmet_assertions,
        "work_units": verdict.work_units, "base_hash": format!("{:016x}", verdict.base_hash),
        "candidate_hash": format!("{:016x}", verdict.candidate_hash),
        "base_rev": verdict.base_rev, "candidate_rev": verdict.candidate_rev, "errors": verdict.errors,
    }))
}
