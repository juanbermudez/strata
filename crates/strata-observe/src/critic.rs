//! Static critic (`check`, `check_ui`) and headless playtester (`play`).
//!
//! `check` and `check_ui` read documents only. `play` drives the same
//! `World::step`, router and behavior VM as normal play, with no clock, and
//! attaches a causal blame to every failed goal.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use strata_core::math::sqrt_f32;
use strata_world::{
    scene::{validate_doc, ShapeKind},
    to_mm, ActionDef, ExternalEvent, FateRecord, HashMode, InputFate, InputFateLedger, JumpTrace,
    RuleTrigger, SceneDoc, ScenePatchOp, Stamp, TickInputs, TickProfile, Transform3D, TriggerEnter,
    VarsComponent, World,
};

use crate::codes::{
    code_for_run_fault, code_for_scene_error, code_for_step_fault, DiagCode, Severity,
};

/// A suggested fix, optionally as a ready-to-apply patch.
#[derive(Clone, Debug, PartialEq)]
pub struct FixHint {
    pub text: String,
    pub patch: Vec<ScenePatchOp>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiagnosticFinding {
    pub code: DiagCode,
    pub severity: Severity,
    pub entity: Option<String>,
    /// JSON pointer into the scene document.
    pub path: String,
    pub message: String,
    pub fix_hint: Option<FixHint>,
}

impl DiagnosticFinding {
    fn new(code: DiagCode, entity: Option<&str>, path: String, message: String) -> Self {
        Self {
            code,
            severity: code.severity(),
            entity: entity.map(Into::into),
            path,
            message,
            fix_hint: None,
        }
    }

    fn with_fix(mut self, text: String, patch: Vec<ScenePatchOp>) -> Self {
        self.fix_hint = Some(FixHint { text, patch });
        self
    }

    /// Wire form: `{"code","sev","entity","path","msg","fix"}`.
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "code": self.code.id(),
            "sev": self.severity.as_str(),
            "entity": self.entity,
            "path": self.path,
            "msg": self.message,
        });
        if let Some(fix) = &self.fix_hint {
            v["fix"] = json!({ "text": fix.text, "patch": serde_json::to_value(&fix.patch).unwrap_or(Value::Null) });
        }
        v
    }
}

fn sort_findings(v: &mut [DiagnosticFinding]) {
    v.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then(a.code.cmp(&b.code))
            .then(a.entity.cmp(&b.entity))
            .then(a.path.cmp(&b.path))
    });
}

#[derive(Copy, Clone, Debug)]
struct Aabb {
    min: [f32; 3],
    max: [f32; 3],
}

fn solid_boxes(doc: &SceneDoc) -> Vec<(&str, Aabb)> {
    doc.entities
        .iter()
        .filter_map(|(k, r)| {
            let c = &r.components;
            let (col, t) = (c.collider.as_ref()?, c.transform.as_ref()?);
            (col.shape == ShapeKind::Box && col.solid).then(|| {
                let h = col.half_extents;
                (
                    k.as_str(),
                    Aabb {
                        min: [t.pos[0] - h[0], t.pos[1] - h[1], t.pos[2] - h[2]],
                        max: [t.pos[0] + h[0], t.pos[1] + h[1], t.pos[2] + h[2]],
                    },
                )
            })
        })
        .collect()
}

/// Highest solid top below `foot` whose footprint contains `(x, z)`.
fn support_under<'a>(
    boxes: &[(&'a str, Aabb)],
    x: f32,
    foot: f32,
    z: f32,
) -> Option<(&'a str, f32)> {
    boxes
        .iter()
        .filter(|(_, b)| {
            x >= b.min[0]
                && x <= b.max[0]
                && z >= b.min[2]
                && z <= b.max[2]
                && b.max[1] <= foot + 0.01
        })
        .map(|(k, b)| (*k, b.max[1]))
        .fold(None, |best: Option<(&str, f32)>, c| match best {
            Some(b) if b.1 >= c.1 => Some(b),
            _ => Some(c),
        })
}

fn ceil_tenth(v: f32) -> f32 {
    let scaled = v * 10.0;
    let f = strata_core::math::floor_f32(scaled);
    (if f < scaled { f + 1.0 } else { f }) / 10.0
}

/// Static scene and behavior lints. Reads the document only.
pub fn check(doc: &SceneDoc) -> Vec<DiagnosticFinding> {
    let mut out = Vec::new();
    if let Err(errors) = validate_doc(doc) {
        for e in errors {
            out.push(DiagnosticFinding::new(
                code_for_scene_error(e.kind),
                e.entity.as_deref(),
                e.pointer,
                e.detail,
            ));
        }
    }
    let mut handled: BTreeSet<&str> = BTreeSet::new();
    let mut attached: BTreeSet<&str> = BTreeSet::new();
    let has_free_character = doc
        .entities
        .values()
        .any(|r| r.components.character.is_some() && r.components.behavior.is_none());
    if has_free_character {
        handled.insert("jump");
    }
    let ui_nodes: BTreeSet<&str> = doc
        .entities
        .values()
        .filter_map(|r| r.components.ui.as_ref().map(|u| u.node_id.as_str()))
        .collect();
    for r in doc.entities.values() {
        if let Some(b) = &r.components.behavior {
            attached.insert(b.as_str());
        }
        if let Some(u) = &r.components.ui {
            handled.extend(u.captures.iter().map(String::as_str));
        }
    }
    for (name, def) in &doc.behaviors {
        if !attached.contains(name.as_str()) {
            out.push(DiagnosticFinding::new(
                DiagCode::BEHAVIOR_UNUSED,
                None,
                format!("/behaviors/{name}"),
                format!("Behavior '{name}' is not attached to any entity."),
            ));
        }
        for (ri, rule) in def.rules.iter().enumerate() {
            if let RuleTrigger::OnAction { action, .. } = &rule.on {
                handled.insert(action.as_str());
            }
            for (ai, a) in rule.actions.iter().enumerate() {
                if let ActionDef::SetUiVisible { node, .. } = a {
                    if !ui_nodes.contains(node.as_str()) {
                        out.push(DiagnosticFinding::new(
                            DiagCode::UI_TARGET_MISSING,
                            None,
                            format!("/behaviors/{name}/rules/{ri}/do/{ai}"),
                            format!(
                                "Behavior '{name}' targets UI node '{node}', which does not exist."
                            ),
                        ));
                    }
                }
            }
        }
    }
    for (i, a) in doc.actions.iter().enumerate() {
        if !handled.contains(a.as_str()) {
            out.push(DiagnosticFinding::new(
                DiagCode::ACTION_UNHANDLED,
                None,
                format!("/actions/{i}"),
                format!("Action '{a}' has no handler."),
            ));
        }
    }
    let gameplay_actions: Vec<&str> = doc
        .behaviors
        .iter()
        .filter(|(n, _)| {
            doc.entities.values().any(|r| {
                r.components.behavior.as_deref() == Some(n.as_str()) && r.components.ui.is_none()
            })
        })
        .flat_map(|(_, d)| d.rules.iter())
        .filter_map(|r| match &r.on {
            RuleTrigger::OnAction { action, .. } => Some(action.as_str()),
            _ => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for (k, r) in &doc.entities {
        if let Some(u) = &r.components.ui {
            if u.modal && u.visible && !gameplay_actions.is_empty() {
                out.push(DiagnosticFinding::new(
                    DiagCode::ACTION_SHADOWED_BY_MODAL,
                    Some(k),
                    format!("/entities/{k}/components/ui"),
                    format!(
                        "Modal '{}' is visible at start and captures gameplay actions: {}.",
                        u.node_id,
                        gameplay_actions.join(", ")
                    ),
                ));
            }
        }
    }
    let boxes = solid_boxes(doc);
    for (k, r) in &doc.entities {
        let c = &r.components;
        if c.trigger.is_some() && c.transform.is_none() {
            out.push(DiagnosticFinding::new(
                DiagCode::TRIGGER_MISSING_TRANSFORM,
                Some(k),
                format!("/entities/{k}/components"),
                format!("Trigger '{k}' has no transform."),
            ));
        }
        let Some(ch) = &c.character else { continue };
        let Some(t) = &c.transform else {
            out.push(DiagnosticFinding::new(
                DiagCode::CHARACTER_MISSING_TRANSFORM,
                Some(k),
                format!("/entities/{k}/components"),
                format!("Character '{k}' has no transform."),
            ));
            continue;
        };
        let foot = t.pos[1] - ch.half_height;
        if support_under(&boxes, t.pos[0], foot, t.pos[2]).is_none() {
            out.push(DiagnosticFinding::new(
                DiagCode::SPAWN_WITHOUT_SUPPORT,
                Some(k),
                format!("/entities/{k}/components/transform"),
                format!("Character '{k}' spawns above no solid support."),
            ));
        }
    }
    check_smart_objects(doc, &mut out);
    for (i, (ka, a)) in boxes.iter().enumerate() {
        for (kb, b) in &boxes[i + 1..] {
            let depth = (0..3)
                .map(|ax| a.max[ax].min(b.max[ax]) - a.min[ax].max(b.min[ax]))
                .fold(f32::INFINITY, f32::min);
            if depth > 0.001 {
                out.push(DiagnosticFinding::new(
                    DiagCode::STATIC_COLLIDERS_OVERLAP,
                    Some(ka),
                    format!("/entities/{ka}/components/collider"),
                    format!(
                        "Solid boxes '{ka}' and '{kb}' interpenetrate by {} mm.",
                        to_mm(depth)
                    ),
                ));
            }
        }
    }
    let triggers: Vec<(&str, [f32; 3], [f32; 3])> = doc
        .entities
        .iter()
        .filter_map(|(k, r)| {
            Some((
                k.as_str(),
                r.components.transform.as_ref()?.pos,
                r.components.trigger.as_ref()?.half_extents,
            ))
        })
        .collect();
    for (ck, r) in &doc.entities {
        let (Some(ch), Some(t)) = (&r.components.character, &r.components.transform) else {
            continue;
        };
        let foot = t.pos[1] - ch.half_height;
        let base = support_under(&boxes, t.pos[0], foot, t.pos[2]).map_or(foot, |(_, top)| top);
        let apex = ch.jump_speed * ch.jump_speed / (2.0 * ch.gravity);
        for (pk, p) in &boxes {
            let top = p.max[1];
            let carries_trigger = triggers.iter().any(|(_, tp, th)| {
                tp[0] + th[0] >= p.min[0]
                    && tp[0] - th[0] <= p.max[0]
                    && tp[2] + th[2] >= p.min[2]
                    && tp[2] - th[2] <= p.max[2]
                    && tp[1] + th[1] >= top
                    && tp[1] - th[1] <= top + 0.5
            });
            let rise = top - base;
            if !carries_trigger || rise <= ch.step_height {
                continue;
            }
            let margin = to_mm(apex - rise);
            if margin < 0 {
                let needed = ceil_tenth(sqrt_f32(2.0 * ch.gravity * (rise + 0.05)));
                out.push(
                    DiagnosticFinding::new(
                        DiagCode::GAP_EXCEEDS_JUMP_ENVELOPE,
                        Some(pk),
                        format!("/entities/{pk}/components/transform"),
                        format!(
                            "Platform '{pk}' top is {} mm above '{ck}' support; jump apex is {} mm ({margin} mm).",
                            to_mm(rise),
                            to_mm(apex)
                        ),
                    )
                    .with_fix(
                        format!("Raise '{ck}' jump_speed to {needed:.1} m/s or lower '{pk}' by {} mm.", -margin),
                        vec![ScenePatchOp::SetComponent {
                            id: ck.clone(),
                            component: "character".into(),
                            value: json!({ "jump_speed": needed }),
                            merge: true,
                        }],
                    ),
                );
            }
        }
    }
    let lights: Vec<(&String, bool, bool)> = doc
        .entities
        .iter()
        .filter_map(|(k, r)| {
            r.components.light.as_ref().map(|l| {
                (
                    k,
                    l.kind != strata_world::scene::LightKindDoc::Directional,
                    l.shadows,
                )
            })
        })
        .collect();
    let local = lights.iter().filter(|l| l.1).count();
    let shadowed = lights.iter().filter(|l| l.2).count();
    if local > 8 || shadowed > 4 {
        out.push(DiagnosticFinding::new(
            DiagCode::LIGHT_BUDGET_EXCEEDED,
            None,
            "/entities".into(),
            format!("{local} local lights (max 8) and {shadowed} shadowed lights (max 4)."),
        ));
    }
    sort_findings(&mut out);
    out
}

/// UI layout lints for one viewport. Needs no GPU.
pub fn check_ui(doc: &SceneDoc, viewport_px: [u32; 2]) -> Vec<DiagnosticFinding> {
    let mut out = Vec::new();
    let closers: BTreeSet<&str> = doc
        .behaviors
        .iter()
        .filter(|(n, _)| {
            doc.entities
                .values()
                .any(|r| r.components.behavior.as_deref() == Some(n.as_str()))
        })
        .flat_map(|(_, d)| d.rules.iter().flat_map(|r| r.actions.iter()))
        .filter_map(|a| match a {
            ActionDef::SetUiVisible {
                node,
                visible: false,
            } => Some(node.as_str()),
            _ => None,
        })
        .collect();
    let (vw, vh) = (viewport_px[0] as i64, viewport_px[1] as i64);
    for (k, r) in &doc.entities {
        let Some(u) = &r.components.ui else { continue };
        let [x, y, w, h] = u.rect_px.map(i64::from);
        let path = format!("/entities/{k}/components/ui/rect_px");
        if w <= 0 || h <= 0 {
            out.push(DiagnosticFinding::new(
                DiagCode::UI_ZERO_AREA,
                Some(k),
                path.clone(),
                format!("UI node '{}' has zero area ({w}x{h}).", u.node_id),
            ));
        } else if x >= vw || y >= vh || x + w <= 0 || y + h <= 0 {
            out.push(DiagnosticFinding::new(
                DiagCode::UI_OFFSCREEN,
                Some(k),
                path.clone(),
                format!(
                    "UI node '{}' is fully outside the {vw}x{vh} viewport.",
                    u.node_id
                ),
            ));
        } else if x < 0 || y < 0 || x + w > vw || y + h > vh {
            out.push(DiagnosticFinding::new(
                DiagCode::UI_OFFSCREEN,
                Some(k),
                path.clone(),
                format!("UI node '{}' overflows the {vw}x{vh} viewport.", u.node_id),
            ));
        }
        if u.modal && !closers.contains(u.node_id.as_str()) {
            let mut f = DiagnosticFinding::new(
                DiagCode::UI_MODAL_WITHOUT_EXIT,
                Some(k),
                format!("/entities/{k}/components/ui"),
                format!(
                    "Modal '{}' has no rule that closes it; it would capture input forever.",
                    u.node_id
                ),
            );
            if let Some(cancel) = doc.actions.iter().find(|a| *a == "cancel" || *a == "back") {
                let name = format!("{}_close", u.node_id);
                let def: strata_world::BehaviorDef = serde_json::from_value(json!({
                    "rules": [ { "id": "close", "on": { "on_action": { "action": cancel } },
                                 "do": [ { "set_ui_visible": { "node": u.node_id, "visible": false } } ] } ]
                }))
                .unwrap_or_default();
                f = f.with_fix(
                    format!("Close '{}' on '{cancel}'.", u.node_id),
                    vec![
                        ScenePatchOp::DefineBehavior {
                            name: name.clone(),
                            def: Some(def),
                        },
                        ScenePatchOp::AttachBehavior {
                            id: k.clone(),
                            behavior: name,
                        },
                    ],
                );
            }
            out.push(f);
        }
    }
    sort_findings(&mut out);
    out
}

/// One scripted tick. `axes` persists until the next scripted value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptedInput {
    pub tick: u64,
    #[serde(default)]
    pub press: Vec<String>,
    #[serde(default)]
    pub release: Vec<String>,
    #[serde(default)]
    pub axes: Option<[f32; 3]>,
    #[serde(default)]
    pub external: Vec<ExternalEvent>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalSpec {
    ReachTrigger {
        entity: String,
        trigger: String,
    },
    VarAtLeast {
        entity: String,
        var: String,
        value: i64,
    },
    EntityNear {
        entity: String,
        target: String,
        within_mm: u32,
    },
    ActionConsumedByGameplay {
        action: String,
        #[serde(default)]
        tick: Option<u64>,
    },
    NoRuntimeFaults,
}

impl GoalSpec {
    pub fn label(&self) -> String {
        match self {
            Self::ReachTrigger { entity, trigger } => {
                format!("reach_trigger({entity} -> {trigger})")
            }
            Self::VarAtLeast { entity, var, value } => {
                format!("var_at_least({entity}.{var} >= {value})")
            }
            Self::EntityNear {
                entity,
                target,
                within_mm,
            } => format!("entity_near({entity} ~ {target} <= {within_mm} mm)"),
            Self::ActionConsumedByGameplay { action, .. } => {
                format!("action_consumed_by_gameplay({action})")
            }
            Self::NoRuntimeFaults => "no_runtime_faults".into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayScenario {
    #[serde(default)]
    pub seed: Option<u64>,
    pub max_ticks: u64,
    #[serde(default)]
    pub inputs: Vec<ScriptedInput>,
    pub goals: Vec<GoalSpec>,
}

/// Causal explanation of a failed goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blame {
    Fate {
        action: String,
        tick: u64,
        seq: u64,
        fate: InputFate,
        by: Option<String>,
    },
    JumpMiss {
        actor: String,
        target: Option<String>,
        vertical_gap_mm: i32,
        horizontal_gap_mm: i32,
        launch_tick: u64,
        end_tick: u64,
    },
    Closest {
        entity: String,
        target: String,
        tick: u64,
        distance_mm: i32,
    },
    Counter {
        entity: String,
        var: String,
        value: i64,
        needed: i64,
    },
    NeverPressed {
        action: String,
    },
    Fault {
        tick: u64,
        code: DiagCode,
        message: String,
    },
    MissingEntity {
        key: String,
    },
}

impl Blame {
    /// One-sentence description for agents and logs.
    pub fn describe(&self) -> String {
        match self {
            Self::Fate {
                action,
                tick,
                fate,
                by,
                ..
            } => {
                let by = by.as_deref().unwrap_or("?");
                match fate {
                    InputFate::ConsumedByUi { layer, .. } => format!("Action '{action}' at tick {tick} was ConsumedByUi('{by}', layer={layer})"),
                    InputFate::RejectedByGuard { guard_code, margin_mm, .. } => format!(
                        "Action '{action}' at tick {tick} was RejectedByGuard('{by}', {}, margin={margin_mm} {})",
                        guard_code.name(),
                        guard_code.unit()
                    ),
                    InputFate::ConsumedByGameplay { handler_idx, .. } => format!("Action '{action}' at tick {tick} was ConsumedByGameplay('{by}', handler={handler_idx})"),
                    InputFate::Unhandled => format!("Action '{action}' at tick {tick} was Unhandled"),
                }
            }
            Self::JumpMiss {
                actor,
                target,
                vertical_gap_mm,
                horizontal_gap_mm,
                ..
            } => {
                let target = target.as_deref().unwrap_or("nothing");
                if *vertical_gap_mm < 0 {
                    format!("Jump from '{actor}' missed '{target}' top by {vertical_gap_mm} mm vertical")
                } else {
                    format!("Jump from '{actor}' missed '{target}' footprint by {horizontal_gap_mm} mm horizontal")
                }
            }
            Self::Closest {
                entity,
                target,
                tick,
                distance_mm,
            } => format!("'{entity}' came within {distance_mm} mm of '{target}' at tick {tick}"),
            Self::Counter {
                entity,
                var,
                value,
                needed,
            } => format!("'{entity}'.{var} reached {value}, needed {needed}"),
            Self::NeverPressed { action } => format!("Action '{action}' was never pressed"),
            Self::Fault {
                tick,
                code,
                message,
            } => format!("{code} at tick {tick}: {message}"),
            Self::MissingEntity { key } => format!("Entity '{key}' does not exist"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GoalResult {
    pub goal: GoalSpec,
    pub pass: bool,
    pub pass_tick: Option<u64>,
    pub fail_tick: Option<u64>,
    pub blame: Option<Blame>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayVerdict {
    pub pass: bool,
    pub final_tick: u64,
    pub final_hash: u64,
    pub stamp: Stamp,
    pub goals: Vec<GoalResult>,
    /// One description per failed goal.
    pub blame: Vec<String>,
    pub findings: Vec<DiagnosticFinding>,
    pub fates: Vec<FateRecord>,
    pub jumps: Vec<JumpTrace>,
}

impl PlayVerdict {
    pub fn to_json(&self) -> Value {
        json!({
            "s": [self.stamp.revision.0, self.stamp.tick, format!("{:016x}", self.stamp.state_hash)],
            "pass": self.pass,
            "ticks": self.final_tick,
            "goals": self.goals.iter().map(|g| json!({
                "goal": g.goal.label(),
                "pass": g.pass,
                "pass_tick": g.pass_tick,
                "fail_tick": g.fail_tick,
                "blame": g.blame.as_ref().map(Blame::describe),
            })).collect::<Vec<_>>(),
            "findings": self.findings.iter().map(DiagnosticFinding::to_json).collect::<Vec<_>>(),
        })
    }
}

fn dist_mm(a: &Transform3D, b: &Transform3D) -> i32 {
    let d = a.pos - b.pos;
    to_mm(sqrt_f32(d.dot(d)))
}

fn fate_by(world: &World, fate: &InputFate) -> Option<String> {
    fate.entity()
        .and_then(|e| world.key_of(e))
        .map(String::from)
}

fn failed_verdict(findings: Vec<DiagnosticFinding>, scenario: &PlayScenario) -> PlayVerdict {
    let message = findings
        .first()
        .map(|f| f.message.clone())
        .unwrap_or_default();
    let code = findings
        .first()
        .map_or(DiagCode::SCENE_VERSION_UNSUPPORTED, |f| f.code);
    PlayVerdict {
        pass: false,
        final_tick: 0,
        final_hash: 0,
        stamp: Stamp::default(),
        goals: scenario
            .goals
            .iter()
            .map(|g| GoalResult {
                goal: g.clone(),
                pass: false,
                pass_tick: None,
                fail_tick: Some(0),
                blame: Some(Blame::Fault {
                    tick: 0,
                    code,
                    message: message.clone(),
                }),
            })
            .collect(),
        blame: vec![message],
        findings,
        fates: Vec::new(),
        jumps: Vec::new(),
    }
}

/// Runs a scripted scenario headlessly and returns a verdict with causal
/// blame for every failed goal.
pub fn play(doc: &SceneDoc, scenario: &PlayScenario) -> PlayVerdict {
    play_with_hash_mode(doc, scenario, HashMode::EveryTick)
}

/// Runs a headless scenario using the requested hash schedule.
pub fn play_with_hash_mode(
    doc: &SceneDoc,
    scenario: &PlayScenario,
    hash_mode: HashMode,
) -> PlayVerdict {
    let world = match World::from_scene(doc) {
        Ok(w) => w,
        Err(errors) => {
            let findings = errors
                .into_iter()
                .map(|e| {
                    DiagnosticFinding::new(
                        code_for_scene_error(e.kind),
                        e.entity.as_deref(),
                        e.pointer,
                        e.detail,
                    )
                })
                .collect();
            return failed_verdict(findings, scenario);
        }
    };
    play_world_with_hash_mode(world, scenario, hash_mode)
}

/// Same as [`play`] but starts from an existing world (for example a
/// snapshot shared by many swarm jobs).
pub fn play_world(world: World, scenario: &PlayScenario) -> PlayVerdict {
    play_world_with_hash_mode(world, scenario, HashMode::EveryTick)
}

/// Runs from an existing world using the requested hash schedule.
pub fn play_world_with_hash_mode(
    world: World,
    scenario: &PlayScenario,
    hash_mode: HashMode,
) -> PlayVerdict {
    play_world_profiled(world, scenario, hash_mode, |_| {})
}

/// Runs a scenario and delivers each successful tick's work profile to the caller.
pub fn play_world_profiled(
    mut world: World,
    scenario: &PlayScenario,
    hash_mode: HashMode,
    mut on_profile: impl FnMut(&TickProfile),
) -> PlayVerdict {
    if let Some(seed) = scenario.seed {
        world = world.with_seed(seed);
    }
    let start = world.tick();
    let script: BTreeMap<u64, &ScriptedInput> =
        scenario.inputs.iter().map(|i| (i.tick, i)).collect();
    let mut ledger = InputFateLedger::new(1 << 16);
    let mut jumps: Vec<JumpTrace> = Vec::new();
    let mut enters: Vec<TriggerEnter> = Vec::new();
    let mut findings = Vec::new();
    let mut pass_tick: Vec<Option<u64>> = vec![None; scenario.goals.len()];
    let mut closest: BTreeMap<usize, (i32, u64)> = BTreeMap::new();
    let mut axes = [0.0f32; 3];
    let mut fault_stop = None;
    let goal_entity = |w: &World, k: &str| w.entity_by_key(k);

    for _ in 0..scenario.max_ticks {
        let t = world.tick();
        let rel = t - start;
        let mut inputs = TickInputs::new();
        if let Some(s) = script.get(&rel) {
            if let Some(a) = s.axes {
                axes = a;
            }
            for p in &s.press {
                if let Some(id) = world.action_id(p) {
                    inputs = inputs.press(id);
                }
            }
            for r in &s.release {
                if let Some(id) = world.action_id(r) {
                    inputs = inputs.release(id);
                }
            }
            inputs.external = s.external.clone();
        }
        inputs.axes = axes;
        let report = match world.step_with_hash_mode(&inputs, hash_mode) {
            Ok(r) => r,
            Err(fault) => {
                let code = code_for_step_fault(&fault);
                findings.push(DiagnosticFinding::new(
                    code,
                    None,
                    String::new(),
                    format!("{fault:?}"),
                ));
                fault_stop = Some((t, code, format!("{fault:?}")));
                break;
            }
        };
        on_profile(&report.profile);
        ledger.extend(&report.fates);
        jumps.extend(report.jumps.iter().copied());
        enters.extend(report.trigger_enters.iter().cloned());
        for f in &report.faults {
            let key = world.key_of(f.entity()).map(String::from);
            findings.push(DiagnosticFinding::new(
                code_for_run_fault(f),
                key.as_deref(),
                String::new(),
                format!("tick {t}: {f:?}"),
            ));
        }
        for (gi, goal) in scenario.goals.iter().enumerate() {
            if pass_tick[gi].is_some() {
                continue;
            }
            let ok = match goal {
                GoalSpec::ReachTrigger { entity, trigger } => {
                    let (e, tr) = (goal_entity(&world, entity), goal_entity(&world, trigger));
                    report
                        .trigger_enters
                        .iter()
                        .any(|en| Some(en.other) == e && Some(en.trigger) == tr)
                }
                GoalSpec::VarAtLeast { entity, var, value } => goal_entity(&world, entity)
                    .and_then(|e| world.get::<VarsComponent>(e))
                    .and_then(|v| v.vars.get(var))
                    .is_some_and(|v| v >= value),
                GoalSpec::EntityNear {
                    entity,
                    target,
                    within_mm,
                } => {
                    let a = goal_entity(&world, entity).and_then(|e| world.get::<Transform3D>(e));
                    let b = goal_entity(&world, target).and_then(|e| world.get::<Transform3D>(e));
                    match (a, b) {
                        (Some(a), Some(b)) => {
                            let d = dist_mm(a, b);
                            let c = closest.entry(gi).or_insert((i32::MAX, t));
                            if d < c.0 {
                                *c = (d, t);
                            }
                            d >= 0 && (d as u32) <= *within_mm
                        }
                        _ => false,
                    }
                }
                GoalSpec::ActionConsumedByGameplay { action, tick } => {
                    let id = world.action_id(action);
                    report.fates.iter().any(|f| {
                        Some(f.action) == id
                            && f.pressed
                            && tick.is_none_or(|tk| tk == f.tick - start)
                            && matches!(f.fate, InputFate::ConsumedByGameplay { .. })
                    })
                }
                GoalSpec::NoRuntimeFaults => false,
            };
            if ok {
                pass_tick[gi] = Some(t);
            }
        }
        for (gi, goal) in scenario.goals.iter().enumerate() {
            if let GoalSpec::ReachTrigger { entity, trigger } = goal {
                let a = goal_entity(&world, entity).and_then(|e| world.get::<Transform3D>(e));
                let b = goal_entity(&world, trigger).and_then(|e| world.get::<Transform3D>(e));
                if let (Some(a), Some(b)) = (a, b) {
                    let d = dist_mm(a, b);
                    let c = closest.entry(gi).or_insert((i32::MAX, t));
                    if d < c.0 {
                        *c = (d, t);
                    }
                }
            }
        }
        let done = scenario
            .goals
            .iter()
            .zip(&pass_tick)
            .all(|(g, p)| p.is_some() || matches!(g, GoalSpec::NoRuntimeFaults));
        if done && !scenario.goals.is_empty() {
            break;
        }
    }
    let final_tick = world.tick();
    let fates: Vec<FateRecord> = ledger.iter().collect();
    let mut goals = Vec::new();
    for (gi, goal) in scenario.goals.iter().enumerate() {
        let mut result = GoalResult {
            goal: goal.clone(),
            pass: pass_tick[gi].is_some(),
            pass_tick: pass_tick[gi],
            fail_tick: None,
            blame: None,
        };
        if let GoalSpec::NoRuntimeFaults = goal {
            result.pass = findings.iter().all(|f| f.severity < Severity::Error);
            result.pass_tick = result.pass.then_some(final_tick);
        }
        if !result.pass {
            result.fail_tick = Some(final_tick);
            result.blame = Some(match &fault_stop {
                Some((tick, code, message)) => Blame::Fault {
                    tick: *tick,
                    code: *code,
                    message: message.clone(),
                },
                None => blame_for(&world, goal, gi, &fates, &jumps, &closest, &findings, start),
            });
        }
        goals.push(result);
    }
    let blame = goals
        .iter()
        .filter_map(|g| g.blame.as_ref().map(Blame::describe))
        .collect();
    let pass = goals.iter().all(|g| g.pass);
    let stamp = world.stamp();
    PlayVerdict {
        pass,
        final_tick,
        final_hash: stamp.state_hash,
        stamp,
        goals,
        blame,
        findings,
        fates,
        jumps,
    }
}

#[allow(clippy::too_many_arguments)]
fn blame_for(
    world: &World,
    goal: &GoalSpec,
    gi: usize,
    fates: &[FateRecord],
    jumps: &[JumpTrace],
    closest: &BTreeMap<usize, (i32, u64)>,
    findings: &[DiagnosticFinding],
    start: u64,
) -> Blame {
    let action_name = |id: u16| world.action_name(id).unwrap_or("?").to_string();
    let fate_blame = |f: &FateRecord| Blame::Fate {
        action: action_name(f.action),
        tick: f.tick - start,
        seq: f.seq,
        fate: f.fate,
        by: fate_by(world, &f.fate),
    };
    match goal {
        GoalSpec::ReachTrigger { entity, trigger } => {
            let Some(e) = world.entity_by_key(entity) else {
                return Blame::MissingEntity {
                    key: entity.clone(),
                };
            };
            if world.entity_by_key(trigger).is_none() {
                return Blame::MissingEntity {
                    key: trigger.clone(),
                };
            }
            if let Some(j) = jumps.iter().rev().find(|j| j.actor == e && !j.cleared) {
                return Blame::JumpMiss {
                    actor: entity.clone(),
                    target: j
                        .target_obstacle
                        .and_then(|t| world.key_of(t))
                        .map(String::from),
                    vertical_gap_mm: j.vertical_gap_mm,
                    horizontal_gap_mm: j.horizontal_gap_mm,
                    launch_tick: j.launch_tick - start,
                    end_tick: j.end_tick - start,
                };
            }
            if let Some(f) = fates.iter().rev().find(|f| {
                matches!(
                    f.fate,
                    InputFate::ConsumedByUi { .. } | InputFate::RejectedByGuard { .. }
                )
            }) {
                return fate_blame(f);
            }
            let (d, t) = closest.get(&gi).copied().unwrap_or((i32::MAX, 0));
            Blame::Closest {
                entity: entity.clone(),
                target: trigger.clone(),
                tick: t - start,
                distance_mm: d,
            }
        }
        GoalSpec::ActionConsumedByGameplay { action, tick } => {
            let id = world.action_id(action);
            fates
                .iter()
                .find(|f| {
                    Some(f.action) == id && f.pressed && tick.is_none_or(|tk| tk == f.tick - start)
                })
                .map(fate_blame)
                .unwrap_or(Blame::NeverPressed {
                    action: action.clone(),
                })
        }
        GoalSpec::VarAtLeast { entity, var, value } => {
            let have = world
                .entity_by_key(entity)
                .and_then(|e| world.get::<VarsComponent>(e))
                .and_then(|v| v.vars.get(var).copied())
                .unwrap_or(0);
            Blame::Counter {
                entity: entity.clone(),
                var: var.clone(),
                value: have,
                needed: *value,
            }
        }
        GoalSpec::EntityNear { entity, target, .. } => {
            let (d, t) = closest.get(&gi).copied().unwrap_or((i32::MAX, 0));
            Blame::Closest {
                entity: entity.clone(),
                target: target.clone(),
                tick: t - start,
                distance_mm: d,
            }
        }
        GoalSpec::NoRuntimeFaults => {
            let f = findings.iter().find(|f| f.severity == Severity::Error);
            Blame::Fault {
                tick: 0,
                code: f.map_or(DiagCode::NONFINITE_STATE, |f| f.code),
                message: f.map(|f| f.message.clone()).unwrap_or_default(),
            }
        }
    }
}

/// `RULE_0080` / `RULE_0081`: smart-object slots must be claimable.
fn check_smart_objects(doc: &SceneDoc, out: &mut Vec<DiagnosticFinding>) {
    for (k, r) in &doc.entities {
        let Some(so) = &r.components.smart_object else {
            continue;
        };
        if r.components.transform.is_none() {
            out.push(DiagnosticFinding::new(
                DiagCode::SMART_OBJECT_MISSING_TRANSFORM,
                Some(k),
                format!("/entities/{k}/components"),
                format!("Smart object '{k}' has no transform."),
            ));
        }
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        for (si, slot) in so.slots.iter().enumerate() {
            let path = format!("/entities/{k}/components/smart_object/slots/{si}");
            let empty_prefix = [
                &slot.required_tag_prefix,
                &slot.blocked_tag_prefix,
                &slot.granted_tag,
                &slot.cue_tag,
            ]
            .iter()
            .any(|p| p.as_deref() == Some(""));
            let problem = if slot.slot_id.is_empty() {
                Some(String::from("slot_id is empty"))
            } else if !ids.insert(slot.slot_id.as_str()) {
                Some(format!("slot_id '{}' is duplicated", slot.slot_id))
            } else if slot.activity_tag.is_empty()
                || slot.activity_tag.split('.').any(str::is_empty)
            {
                Some(format!(
                    "activity_tag '{}' is empty or has an empty segment",
                    slot.activity_tag
                ))
            } else if slot.claim_radius_mm <= 0 {
                Some(format!(
                    "claim_radius_mm is {} (must be > 0)",
                    slot.claim_radius_mm
                ))
            } else if empty_prefix {
                Some(String::from("a tag field is the empty string"))
            } else {
                None
            };
            if let Some(why) = problem {
                out.push(DiagnosticFinding::new(
                    DiagCode::SMART_OBJECT_INVALID,
                    Some(k),
                    path,
                    format!("Smart object '{k}' slot {si}: {why}."),
                ));
            }
        }
    }
}
