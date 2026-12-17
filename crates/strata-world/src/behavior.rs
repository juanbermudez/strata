//! Declarative behavior rules compiled to forward-jump bytecode.
//!
//! A [`BehaviorDef`] is JSON data: triggers, declarative guards and actions.
//! [`compile`] lowers it to a [`BehaviorProgram`] whose instructions only ever
//! jump forward (`INV-20`), so every rule terminates within its own length.
//! The interpreter lives in `vm.rs` and holds no state of its own.

use alloc::{collections::BTreeMap, format, string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_core::DetHasher;

use crate::{storage::hash_str, tags::CuePhase};

/// Which edge of an action fires a rule.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    #[default]
    Press,
    Release,
}

fn one() -> u32 {
    1
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RuleTrigger {
    OnAction {
        action: String,
        #[serde(default)]
        edge: EdgeKind,
    },
    /// Fires on the trigger entity and on the entering entity. `tag` filters
    /// by the trigger's `event_tag`.
    OnTriggerEnter {
        #[serde(default)]
        tag: Option<String>,
    },
    OnTick {
        #[serde(default = "one")]
        every: u32,
    },
    /// Recorded external decision (for example an in-game AI model output).
    OnExternalEvent { channel: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum GuardDef {
    /// Passes when grounded, or when the foot gap is at most `max_gap_mm`.
    RequireGrounded {
        #[serde(default)]
        max_gap_mm: i32,
    },
    RequireVarAtLeast {
        var: String,
        value: i64,
    },
    RequireTag {
        tag: String,
    },
    /// Passes when this rule last fired at least `ticks` ticks ago.
    RequireCooldownReady {
        ticks: u32,
    },
    /// Passes when any tag equals `prefix` or extends it by dot segments
    /// (`status.stun` matches `status.stun.emp`, not `status.stunned`).
    RequireTagPrefix {
        prefix: String,
    },
    /// Fails when any tag equals `prefix` or extends it by dot segments.
    BlockTagPrefix {
        prefix: String,
    },
}

fn thousand() -> i64 {
    1000
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ActionDef {
    /// Launches the entity's character with its `jump_speed`.
    CharacterJump {},
    /// Sets horizontal intent from the tick's input axes times `move_speed`.
    CharacterMoveAxes {
        #[serde(default = "thousand")]
        scale_milli: i64,
    },
    SetVar {
        var: String,
        #[serde(default)]
        value: i64,
        /// Use the triggering external event payload instead of `value`.
        #[serde(default)]
        from_payload: bool,
    },
    AddVar {
        var: String,
        #[serde(default)]
        delta: i64,
        #[serde(default)]
        from_payload: bool,
    },
    SetUiVisible {
        node: String,
        visible: bool,
    },
    EmitEvent {
        channel: String,
        #[serde(default)]
        payload: i64,
    },
    DespawnSelf {},
    Teleport {
        pos: [f32; 3],
    },
    /// Adds a tag to the entity unless already present.
    GrantTag {
        tag: String,
    },
    /// Removes a tag (exact match) from the entity.
    RevokeTag {
        tag: String,
    },
    /// Emits a presentation cue at the entity's position (`TickReport::cues`).
    EmitCue {
        cue: String,
        #[serde(default)]
        phase: CuePhase,
        #[serde(default)]
        magnitude_milli: i32,
    },
    /// Claims the nearest free smart-object slot whose activity matches.
    ClaimSmartSlot {
        activity_prefix: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDef {
    #[serde(default)]
    pub id: String,
    pub on: RuleTrigger,
    #[serde(default)]
    pub guards: Vec<GuardDef>,
    #[serde(rename = "do", default)]
    pub actions: Vec<ActionDef>,
}

/// Document form of one behavior.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorDef {
    /// Initial variables merged into the entity's `vars` on attach.
    #[serde(default)]
    pub vars: BTreeMap<String, i64>,
    #[serde(default)]
    pub rules: Vec<RuleDef>,
}

/// Guard family recorded in a rejected input fate.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum GuardCode {
    None = 0,
    Grounded = 1,
    VarAtLeast = 2,
    Tag = 3,
    CooldownReady = 4,
    TagPrefix = 5,
    TagBlocked = 6,
}

impl GuardCode {
    pub fn from_u8(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::None,
            1 => Self::Grounded,
            2 => Self::VarAtLeast,
            3 => Self::Tag,
            4 => Self::CooldownReady,
            5 => Self::TagPrefix,
            6 => Self::TagBlocked,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Grounded => "require_grounded",
            Self::VarAtLeast => "require_var_at_least",
            Self::Tag => "require_tag",
            Self::CooldownReady => "require_cooldown_ready",
            Self::TagPrefix => "require_tag_prefix",
            Self::TagBlocked => "block_tag_prefix",
        }
    }
    /// Unit of the signed margin reported with a rejection.
    pub fn unit(self) -> &'static str {
        match self {
            Self::Grounded => "mm",
            Self::VarAtLeast => "count",
            Self::Tag | Self::TagPrefix | Self::TagBlocked => "none",
            Self::CooldownReady => "ticks",
            Self::None => "none",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OpCode {
    End = 0,
    GuardGrounded = 1,
    GuardVarAtLeast = 2,
    GuardTag = 3,
    GuardCooldown = 4,
    GuardTagPrefix = 5,
    GuardTagBlock = 6,
    Jump = 16,
    MoveAxes = 17,
    SetVar = 18,
    AddVar = 19,
    SetUiVisible = 20,
    Emit = 21,
    Despawn = 22,
    Teleport = 23,
    GrantTag = 24,
    RevokeTag = 25,
    Cue = 26,
    ClaimSlot = 27,
}

/// One instruction. `jump` is the absolute forward target taken when a guard
/// fails; it is always greater than the instruction's own index.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Instr {
    pub op: OpCode,
    pub flags: u8,
    pub jump: u16,
    /// String or constant-pool index.
    pub a: u32,
    pub b: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompiledTrigger {
    Action { action: u16, edge: EdgeKind },
    TriggerEnter { tag: Option<u32> },
    Tick { every: u32 },
    External { channel: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleEntry {
    pub id: String,
    pub trigger: CompiledTrigger,
    pub guard_start: u16,
    pub body_start: u16,
    /// Index of the rule's `End` instruction.
    pub end: u16,
}

/// Compiled, immutable behavior. Only [`compile`] builds it.
#[derive(Clone, Debug, PartialEq)]
pub struct BehaviorProgram {
    pub name: String,
    pub digest: u64,
    pub code: Vec<Instr>,
    pub strings: Vec<String>,
    pub consts: Vec<f32>,
    pub rules: Vec<RuleEntry>,
    pub initial_vars: BTreeMap<String, i64>,
}

pub const MAX_INSTRUCTIONS: usize = 4096;
pub const MAX_RULES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BehaviorError {
    pub behavior: String,
    pub rule: usize,
    pub detail: String,
    pub unknown_action: Option<String>,
}

impl BehaviorProgram {
    pub fn string(&self, idx: u32) -> &str {
        self.strings.get(idx as usize).map_or("", String::as_str)
    }

    /// `INV-20`: every guard jump targets a strictly later instruction inside
    /// its own rule, and every rule ends with `End`.
    pub fn verify_forward_only(&self) -> bool {
        self.rules.iter().all(|r| {
            let end = r.end as usize;
            end < self.code.len()
                && self.code[end].op == OpCode::End
                && (r.guard_start..r.end).all(|pc| {
                    let ins = self.code[pc as usize];
                    let is_guard = matches!(
                        ins.op,
                        OpCode::GuardGrounded
                            | OpCode::GuardVarAtLeast
                            | OpCode::GuardTag
                            | OpCode::GuardCooldown
                            | OpCode::GuardTagPrefix
                            | OpCode::GuardTagBlock
                    );
                    !is_guard || (ins.jump > pc && ins.jump <= r.end)
                })
        })
    }

    /// Indices of rules bound to an action edge, in rule order.
    pub fn action_rules(&self, action: u16, edge: EdgeKind) -> impl Iterator<Item = usize> + '_ {
        self.rules.iter().enumerate().filter_map(move |(i, r)| {
            matches!(r.trigger, CompiledTrigger::Action { action: a, edge: e } if a == action && e == edge)
                .then_some(i)
        })
    }
}

struct Builder {
    code: Vec<Instr>,
    strings: Vec<String>,
    consts: Vec<f32>,
}

impl Builder {
    fn intern(&mut self, s: &str) -> u32 {
        if let Some(i) = self.strings.iter().position(|x| x == s) {
            return i as u32;
        }
        self.strings.push(s.into());
        (self.strings.len() - 1) as u32
    }
    fn emit(&mut self, op: OpCode, flags: u8, a: u32, b: i64) {
        self.code.push(Instr {
            op,
            flags,
            jump: 0,
            a,
            b,
        });
    }
}

/// Compiles a behavior against the scene action table.
pub fn compile(
    name: &str,
    def: &BehaviorDef,
    actions: &[String],
) -> Result<BehaviorProgram, BehaviorError> {
    let err = |rule: usize, detail: String, unknown_action: Option<String>| BehaviorError {
        behavior: name.into(),
        rule,
        detail,
        unknown_action,
    };
    if def.rules.len() > MAX_RULES {
        return Err(err(
            0,
            format!("{} rules exceed the limit of {MAX_RULES}", def.rules.len()),
            None,
        ));
    }
    let mut b = Builder {
        code: Vec::new(),
        strings: Vec::new(),
        consts: Vec::new(),
    };
    let mut rules = Vec::new();
    for (ri, rule) in def.rules.iter().enumerate() {
        let trigger = match &rule.on {
            RuleTrigger::OnAction { action, edge } => {
                let Some(id) = actions.iter().position(|a| a == action) else {
                    return Err(err(
                        ri,
                        format!("unknown action '{action}'"),
                        Some(action.clone()),
                    ));
                };
                CompiledTrigger::Action {
                    action: id as u16,
                    edge: *edge,
                }
            }
            RuleTrigger::OnTriggerEnter { tag } => CompiledTrigger::TriggerEnter {
                tag: tag.as_deref().map(|t| b.intern(t)),
            },
            RuleTrigger::OnTick { every } => {
                if *every == 0 {
                    return Err(err(ri, "on_tick.every must be at least 1".into(), None));
                }
                CompiledTrigger::Tick { every: *every }
            }
            RuleTrigger::OnExternalEvent { channel } => CompiledTrigger::External {
                channel: b.intern(channel),
            },
        };
        let guard_start = b.code.len();
        for g in &rule.guards {
            match g {
                GuardDef::RequireGrounded { max_gap_mm } => {
                    if *max_gap_mm < 0 {
                        return Err(err(
                            ri,
                            "require_grounded.max_gap_mm must be >= 0".into(),
                            None,
                        ));
                    }
                    b.emit(OpCode::GuardGrounded, 0, 0, *max_gap_mm as i64)
                }
                GuardDef::RequireVarAtLeast { var, value } => {
                    let a = b.intern(var);
                    b.emit(OpCode::GuardVarAtLeast, 0, a, *value)
                }
                GuardDef::RequireTag { tag } => {
                    let a = b.intern(tag);
                    b.emit(OpCode::GuardTag, 0, a, 0)
                }
                GuardDef::RequireCooldownReady { ticks } => {
                    b.emit(OpCode::GuardCooldown, 0, 0, *ticks as i64)
                }
                GuardDef::RequireTagPrefix { prefix } | GuardDef::BlockTagPrefix { prefix } => {
                    if prefix.is_empty() {
                        return Err(err(ri, "tag prefix must not be empty".into(), None));
                    }
                    let a = b.intern(prefix);
                    let op = if matches!(g, GuardDef::RequireTagPrefix { .. }) {
                        OpCode::GuardTagPrefix
                    } else {
                        OpCode::GuardTagBlock
                    };
                    b.emit(op, 0, a, 0)
                }
            }
        }
        let body_start = b.code.len();
        for act in &rule.actions {
            match act {
                ActionDef::CharacterJump {} => b.emit(OpCode::Jump, 0, 0, 0),
                ActionDef::CharacterMoveAxes { scale_milli } => {
                    b.emit(OpCode::MoveAxes, 0, 0, *scale_milli)
                }
                ActionDef::SetVar {
                    var,
                    value,
                    from_payload,
                } => {
                    let a = b.intern(var);
                    b.emit(OpCode::SetVar, *from_payload as u8, a, *value)
                }
                ActionDef::AddVar {
                    var,
                    delta,
                    from_payload,
                } => {
                    let a = b.intern(var);
                    b.emit(OpCode::AddVar, *from_payload as u8, a, *delta)
                }
                ActionDef::SetUiVisible { node, visible } => {
                    let a = b.intern(node);
                    b.emit(OpCode::SetUiVisible, 0, a, *visible as i64)
                }
                ActionDef::EmitEvent { channel, payload } => {
                    let a = b.intern(channel);
                    b.emit(OpCode::Emit, 0, a, *payload)
                }
                ActionDef::DespawnSelf {} => b.emit(OpCode::Despawn, 0, 0, 0),
                ActionDef::Teleport { pos } => {
                    if !pos.iter().all(|v| v.is_finite()) {
                        return Err(err(ri, "teleport.pos must be finite".into(), None));
                    }
                    let a = b.consts.len() as u32;
                    b.consts.extend_from_slice(pos);
                    b.emit(OpCode::Teleport, 0, a, 0)
                }
                ActionDef::GrantTag { tag } | ActionDef::RevokeTag { tag } => {
                    if tag.is_empty() {
                        return Err(err(ri, "tag must not be empty".into(), None));
                    }
                    let a = b.intern(tag);
                    let op = if matches!(act, ActionDef::GrantTag { .. }) {
                        OpCode::GrantTag
                    } else {
                        OpCode::RevokeTag
                    };
                    b.emit(op, 0, a, 0)
                }
                ActionDef::EmitCue {
                    cue,
                    phase,
                    magnitude_milli,
                } => {
                    let a = b.intern(cue);
                    b.emit(OpCode::Cue, *phase as u8, a, *magnitude_milli as i64)
                }
                ActionDef::ClaimSmartSlot { activity_prefix } => {
                    let a = b.intern(activity_prefix);
                    b.emit(OpCode::ClaimSlot, 0, a, 0)
                }
            }
        }
        let end = b.code.len();
        b.emit(OpCode::End, 0, 0, 0);
        for ins in &mut b.code[guard_start..body_start] {
            ins.jump = end as u16;
        }
        if b.code.len() > MAX_INSTRUCTIONS {
            return Err(err(
                ri,
                format!("program exceeds {MAX_INSTRUCTIONS} instructions"),
                None,
            ));
        }
        rules.push(RuleEntry {
            id: if rule.id.is_empty() {
                format!("rule{ri}")
            } else {
                rule.id.clone()
            },
            trigger,
            guard_start: guard_start as u16,
            body_start: body_start as u16,
            end: end as u16,
        });
    }
    let mut program = BehaviorProgram {
        name: name.into(),
        digest: 0,
        code: b.code,
        strings: b.strings,
        consts: b.consts,
        rules,
        initial_vars: def.vars.clone(),
    };
    program.digest = program_digest(&program);
    debug_assert!(program.verify_forward_only());
    Ok(program)
}

fn program_digest(p: &BehaviorProgram) -> u64 {
    let mut h = DetHasher::new();
    hash_str(&mut h, &p.name);
    for i in &p.code {
        h.write_u64(
            i.op as u64 | (i.flags as u64) << 8 | (i.jump as u64) << 16 | (i.a as u64) << 32,
        );
        h.write_u64(i.b as u64);
    }
    for s in &p.strings {
        hash_str(&mut h, s);
    }
    for c in &p.consts {
        h.write_f32(*c);
    }
    for (k, v) in &p.initial_vars {
        hash_str(&mut h, k);
        h.write_u64(*v as u64);
    }
    h.finish()
}
