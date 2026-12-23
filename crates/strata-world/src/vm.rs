//! Stateless `BehaviorVm` interpreter. All state it touches lives in `World`.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    sync::Arc,
    vec::Vec,
};
use strata_core::Vec3;

use crate::{
    behavior::{BehaviorProgram, GuardCode, OpCode},
    tags::{any_tag_matches, CuePhase, CueRecord},
    to_mm,
    world::{EmittedEvent, Phase, RunFault, World},
    EntityId,
};

/// An input routed to a handler. `rule: None` is the built-in character jump.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Accepted {
    pub entity: EntityId,
    pub rule: Option<usize>,
    pub seq: u64,
    /// Gameplay handlers had their guards checked by the router.
    pub guards_checked: bool,
}

/// Why a rule fired. Links a firing back to an input sequence number.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cause {
    Input(u64),
    Enter(EntityId),
    Tick,
    External(i64),
}

impl Cause {
    fn payload(self) -> i64 {
        match self {
            Cause::External(p) => p,
            _ => 0,
        }
    }
}

/// Per-entity intent for this tick. Scratch only; never persisted.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct Intent {
    pub movement: [f32; 2],
    pub jump: bool,
}

/// A diagnostic write, collected only during a traced replay.
pub(crate) struct VmWriteRecord {
    pub entity: EntityId,
    pub behavior: String,
    pub rule: u16,
    pub pc: u32,
    pub component: &'static str,
    pub field: String,
    pub cause: Cause,
}

/// Per-step scratch space.
#[derive(Debug, Default)]
pub(crate) struct Scratch {
    pub axes: [f32; 3],
    pub intents: BTreeMap<EntityId, Intent>,
    pub despawn: BTreeSet<EntityId>,
    pub emitted: Vec<EmittedEvent>,
    pub faults: Vec<RunFault>,
    pub units: [u32; 5],
    pub entity_units: BTreeMap<EntityId, u32>,
    pub firings: Vec<RuleFiring>,
    pub cues: Vec<CueRecord>,
    /// Next cue ordinal per source this tick.
    pub cue_ordinals: BTreeMap<EntityId, u16>,
}

/// One executed rule body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleFiring {
    pub tick: u64,
    pub entity: EntityId,
    pub behavior: String,
    pub rule: u16,
    pub cause: Cause,
}

impl Scratch {
    pub fn intent(&mut self, e: EntityId) -> &mut Intent {
        self.intents.entry(e).or_default()
    }
    pub fn charge(&mut self, phase: Phase, e: EntityId, units: u32) {
        self.units[phase as usize] += units;
        *self.entity_units.entry(e).or_default() += units;
    }
}

impl World {
    /// Appends a cue at `source`'s position with the next per-tick ordinal.
    pub(crate) fn push_cue(
        &self,
        scratch: &mut Scratch,
        source: EntityId,
        cue: &str,
        phase: CuePhase,
        magnitude_milli: i32,
    ) {
        let ordinal = scratch.cue_ordinals.entry(source).or_insert(0);
        let this = *ordinal;
        *ordinal = ordinal.saturating_add(1);
        let pos_mm = self
            .cols
            .transform
            .get(source.index())
            .map_or([0; 3], |t| [to_mm(t.pos.x), to_mm(t.pos.y), to_mm(t.pos.z)]);
        scratch.cues.push(CueRecord {
            tick: self.tick,
            source,
            cue_name: cue.into(),
            ordinal: this,
            phase,
            pos_mm,
            magnitude_milli,
        });
    }
}

fn clamp_i32(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

impl World {
    /// Runs a rule's guard section. `Err((code, margin))` on the first
    /// failing guard; a margin below 0 fails by its absolute value.
    pub(crate) fn eval_guards(
        &self,
        e: EntityId,
        program: &BehaviorProgram,
        rule: usize,
        scratch: &mut Scratch,
    ) -> Result<(), (GuardCode, i32)> {
        let r = &program.rules[rule];
        let mut pc = r.guard_start as usize;
        let i = e.index();
        while pc < r.body_start as usize {
            let ins = program.code[pc];
            scratch.charge(Phase::Behavior, e, 1);
            let verdict = match ins.op {
                OpCode::GuardGrounded => self
                    .grounded_margin(e, clamp_i32(ins.b))
                    .map_err(|m| (GuardCode::Grounded, m)),
                OpCode::GuardVarAtLeast => {
                    let have = self
                        .cols
                        .vars
                        .get(i)
                        .and_then(|v| v.vars.get(program.string(ins.a)))
                        .copied()
                        .unwrap_or(0);
                    let margin = have.saturating_sub(ins.b);
                    if margin >= 0 {
                        Ok(())
                    } else {
                        Err((GuardCode::VarAtLeast, clamp_i32(margin)))
                    }
                }
                OpCode::GuardTag => {
                    let tag = program.string(ins.a);
                    if self
                        .cols
                        .name
                        .get(i)
                        .is_some_and(|n| n.tags.iter().any(|t| t == tag))
                    {
                        Ok(())
                    } else {
                        Err((GuardCode::Tag, -1))
                    }
                }
                OpCode::GuardTagPrefix | OpCode::GuardTagBlock => {
                    let prefix = program.string(ins.a);
                    let hit = self
                        .cols
                        .name
                        .get(i)
                        .is_some_and(|n| any_tag_matches(&n.tags, prefix));
                    match (ins.op == OpCode::GuardTagPrefix, hit) {
                        (true, true) | (false, false) => Ok(()),
                        (true, false) => Err((GuardCode::TagPrefix, -1)),
                        (false, true) => Err((GuardCode::TagBlocked, -1)),
                    }
                }
                OpCode::GuardCooldown => {
                    let last = self
                        .cols
                        .behavior_rt
                        .get(i)
                        .and_then(|rt| rt.last_fired.get(rule))
                        .copied()
                        .unwrap_or(-1);
                    if last < 0 {
                        Ok(())
                    } else {
                        let margin = (self.tick as i64 - last).saturating_sub(ins.b);
                        if margin >= 0 {
                            Ok(())
                        } else {
                            Err((GuardCode::CooldownReady, clamp_i32(margin)))
                        }
                    }
                }
                _ => Ok(()),
            };
            match verdict {
                Ok(()) => pc += 1,
                Err(rejection) => {
                    debug_assert!(ins.jump as usize > pc);
                    return Err(rejection);
                }
            }
        }
        Ok(())
    }

    /// Evaluates guards (unless already checked) and executes the body.
    pub(crate) fn fire(
        &mut self,
        e: EntityId,
        program: &Arc<BehaviorProgram>,
        rule: usize,
        cause: Cause,
        check_guards: bool,
        (scratch, mut writes): (&mut Scratch, Option<&mut Vec<VmWriteRecord>>),
    ) -> bool {
        if check_guards && self.eval_guards(e, program, rule, scratch).is_err() {
            return false;
        }
        let r = &program.rules[rule];
        let i = e.index();
        let tick = self.tick;
        let tracing = writes.is_some();
        let mut record = |entity, pc, component, field: &str| {
            if let Some(writes) = &mut writes {
                writes.push(VmWriteRecord {
                    entity,
                    behavior: program.name.clone(),
                    rule: rule as u16,
                    pc: u32::from(pc),
                    component,
                    field: field.into(),
                    cause,
                });
            }
        };
        for pc in r.body_start..r.end {
            let ins = program.code[pc as usize];
            scratch.charge(Phase::Behavior, e, 1);
            match ins.op {
                OpCode::Jump => {
                    if self.cols.character.contains(i) {
                        scratch.intent(e).jump = true;
                        record(e, pc, "character_intent", "jump");
                    } else {
                        scratch
                            .faults
                            .push(RunFault::CharacterMissing { entity: e });
                        record(e, pc, "run_fault", "character_missing");
                    }
                }
                OpCode::MoveAxes => {
                    if let Some(c) = self.cols.character.get(i) {
                        let s = c.move_speed * (ins.b as f32 / 1000.0);
                        let axes = scratch.axes;
                        scratch.intent(e).movement = [axes[0] * s, axes[2] * s];
                        record(e, pc, "character_intent", "movement");
                    } else {
                        scratch
                            .faults
                            .push(RunFault::CharacterMissing { entity: e });
                        record(e, pc, "run_fault", "character_missing");
                    }
                }
                OpCode::SetVar | OpCode::AddVar => {
                    let operand = if ins.flags & 1 != 0 {
                        cause.payload()
                    } else {
                        ins.b
                    };
                    let name = program.string(ins.a);
                    let previous = self.cols.vars.get(i);
                    let mut vars = previous.cloned().unwrap_or_default();
                    let slot = vars.vars.entry(name.into()).or_insert(0);
                    *slot = if ins.op == OpCode::SetVar {
                        operand
                    } else {
                        slot.saturating_add(operand)
                    };
                    if tracing {
                        if previous.and_then(|v| v.vars.get(name)) != Some(slot) {
                            record(e, pc, "vars", name);
                        }
                        if previous.is_none() {
                            record(e, pc, "vars", "<present>");
                        }
                    }
                    self.cols.vars.insert(i, vars);
                }
                OpCode::SetUiVisible => {
                    let node = program.string(ins.a);
                    let target = self
                        .cols
                        .ui
                        .iter()
                        .find(|(_, u)| u.node_id == node)
                        .map(|(j, _)| j);
                    match target {
                        Some(j) => {
                            if let Some(u) = self.cols.ui.get_mut(j) {
                                if u.visible != (ins.b != 0) {
                                    u.visible = ins.b != 0;
                                    if tracing {
                                        if let Some(target) = self.entity_at(j) {
                                            record(target, pc, "ui", "visible");
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            scratch.faults.push(RunFault::UiNodeMissing {
                                entity: e,
                                node: node.into(),
                            });
                            record(e, pc, "run_fault", "ui_node_missing");
                        }
                    }
                }
                OpCode::Emit => scratch.emitted.push(EmittedEvent {
                    tick,
                    source: e,
                    channel: program.string(ins.a).into(),
                    payload: ins.b,
                }),
                OpCode::Despawn => {
                    if scratch.despawn.insert(e) {
                        record(e, pc, "entity", "<present>");
                    }
                }
                OpCode::Teleport => {
                    let k = ins.a as usize;
                    let p = Vec3::new(
                        program.consts[k],
                        program.consts[k + 1],
                        program.consts[k + 2],
                    );
                    if let Some(t) = self.cols.transform.get_mut(i) {
                        if t.pos != p {
                            t.pos = p;
                            record(e, pc, "transform", "pos");
                        }
                    }
                    if let Some(v) = self.cols.velocity.get_mut(i) {
                        if v.lin != Vec3::ZERO {
                            v.lin = Vec3::ZERO;
                            record(e, pc, "velocity", "lin");
                        }
                    }
                }
                OpCode::GrantTag | OpCode::RevokeTag => {
                    let tag = program.string(ins.a);
                    let present = tracing
                        && self
                            .cols
                            .name
                            .get(i)
                            .is_some_and(|n| n.tags.iter().any(|t| t == tag));
                    if ins.op == OpCode::GrantTag {
                        self.grant_tag(e, tag);
                    } else {
                        self.revoke_tag(e, tag);
                    }
                    if tracing
                        && present != (ins.op == OpCode::GrantTag)
                        && self.cols.name.contains(i)
                    {
                        record(e, pc, "name", "tags");
                    }
                }
                OpCode::Cue => {
                    let phase = match ins.flags {
                        1 => CuePhase::Activated,
                        2 => CuePhase::Removed,
                        _ => CuePhase::Executed,
                    };
                    self.push_cue(scratch, e, program.string(ins.a), phase, clamp_i32(ins.b));
                }
                OpCode::ClaimSlot => {
                    if let Ok(claim) = self.claim_smart_slot(e, program.string(ins.a)) {
                        record(claim.station, pc, "smart_object_runtime", "slots");
                        let i = claim.station.index();
                        let cue = self
                            .cols
                            .smart_object
                            .get(i)
                            .and_then(|s| s.slots.get(claim.slot_index as usize))
                            .and_then(|s| s.cue_tag.clone());
                        if let Some(cue) = cue {
                            self.push_cue(scratch, claim.station, &cue, CuePhase::Activated, 0);
                        }
                    }
                }
                OpCode::End
                | OpCode::GuardGrounded
                | OpCode::GuardVarAtLeast
                | OpCode::GuardTag
                | OpCode::GuardCooldown
                | OpCode::GuardTagPrefix
                | OpCode::GuardTagBlock => {}
            }
        }
        if let Some(rt) = self.cols.behavior_rt.get_mut(i) {
            if let Some(slot) = rt.last_fired.get_mut(rule) {
                *slot = tick as i64;
                record(e, r.end, "behavior_runtime", "last_fired");
            }
        }
        scratch.firings.push(RuleFiring {
            tick,
            entity: e,
            behavior: program.name.clone(),
            rule: rule as u16,
            cause,
        });
        true
    }
}
