//! Single-tick writer blame for world divergences.

use alloc::{format, string::String, vec::Vec};

use crate::{
    diff_worlds, vm::VmWriteRecord, EntityId, FateRecord, FieldDivergence, FiringCause, HashMode,
    InputFate, RunFault, StepFault, TickInputs, TickReport, World, WorldSnapshot,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriterCause {
    BehaviorRule {
        behavior: String,
        rule: u16,
        pc: u32,
        cause: FiringCause,
    },
    InputFate {
        seq: u64,
        action: u16,
        fate: InputFate,
    },
    Motion,
    SceneEdit,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterTraceEntry {
    pub entity: Option<EntityId>,
    pub key: Option<String>,
    pub component: &'static str,
    pub field: String,
    pub writer: WriterCause,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlamedDivergence {
    pub divergence: FieldDivergence,
    pub left_writer: Option<WriterCause>,
    pub right_writer: Option<WriterCause>,
}

pub(crate) struct TickWriterTrace {
    pub vm: Vec<VmWriteRecord>,
    entries: Vec<WriterTraceEntry>,
    checkpoint: World,
}

impl TickWriterTrace {
    fn new(pre: &WorldSnapshot) -> Self {
        Self {
            vm: Vec::new(),
            entries: Vec::new(),
            checkpoint: pre.to_world(),
        }
    }

    fn advance(&mut self, world: &World, writer: WriterCause) {
        self.advance_skipping(world, writer, &[]);
    }

    fn advance_skipping(
        &mut self,
        world: &World,
        writer: WriterCause,
        covered: &[WriterTraceEntry],
    ) {
        let mut current = world.clone();
        current.cols.commit();
        current.body_intents.commit();
        self.entries.extend(
            diff_worlds(&self.checkpoint, &current)
                .into_iter()
                .filter(|d| {
                    !covered.iter().any(|entry| {
                        entry.component == d.component
                            && entry.field == d.field
                            && match d.key.as_deref() {
                                Some(k) => entry.key.as_deref() == Some(k),
                                None => entry.entity == d.entity,
                            }
                    })
                })
                .map(|d| WriterTraceEntry {
                    entity: d.entity,
                    key: d.key,
                    component: d.component,
                    field: d.field,
                    writer: writer.clone(),
                }),
        );
        self.checkpoint = current;
    }

    pub(crate) fn scene_edit(&mut self, world: &World) {
        self.advance(world, WriterCause::SceneEdit);
    }

    pub(crate) fn admit_inputs(&mut self, world: &World, fates: &[FateRecord]) {
        self.advance(world, WriterCause::Unknown);
        for f in fates {
            let entity = f.fate.entity();
            self.entries.push(WriterTraceEntry {
                entity,
                key: entity.and_then(|e| world.key_of(e)).map(String::from),
                component: "input_fate",
                field: fate_field(world, f),
                writer: fate_writer(f),
            });
        }
    }

    pub(crate) fn before_motion(&mut self, world: &World) {
        let vm_entries: Vec<_> = self
            .vm
            .drain(..)
            .map(|write| WriterTraceEntry {
                entity: Some(write.entity),
                key: world.key_of(write.entity).map(String::from),
                component: write.component,
                field: write.field,
                writer: WriterCause::BehaviorRule {
                    behavior: write.behavior,
                    rule: write.rule,
                    pc: write.pc,
                    cause: write.cause,
                },
            })
            .collect();
        self.advance_skipping(world, WriterCause::Unknown, &vm_entries);
        self.entries.extend(vm_entries);
    }

    pub(crate) fn motion(&mut self, world: &World) {
        self.advance(world, WriterCause::Motion);
    }
}

fn replay(
    pre: &WorldSnapshot,
    inputs: &TickInputs,
) -> (World, Result<TickReport, StepFault>, Vec<WriterTraceEntry>) {
    let mut world = pre.to_world();
    let mut trace = TickWriterTrace::new(pre);
    let report = world.step_traced(inputs, HashMode::EveryTick, Some(&mut trace));
    (world, report, trace.entries)
}

/// Replays one tick with write tracing enabled.
pub fn trace_tick_writers(
    pre: &WorldSnapshot,
    inputs: &TickInputs,
) -> Result<(TickReport, Vec<WriterTraceEntry>), StepFault> {
    let (_, report, entries) = replay(pre, inputs);
    Ok((report?, entries))
}

/// Compares the two post-tick worlds and attributes fields written during the tick.
pub fn explain_tick_divergence(
    pre_left: &WorldSnapshot,
    inputs_left: &TickInputs,
    pre_right: &WorldSnapshot,
    inputs_right: &TickInputs,
) -> Result<Vec<BlamedDivergence>, StepFault> {
    let (left, lr, lw) = replay(pre_left, inputs_left);
    let (right, rr, rw) = replay(pre_right, inputs_right);
    let (lr, rr) = (lr?, rr?);
    let mut diffs: Vec<_> = diff_worlds(&left, &right)
        .into_iter()
        .map(|d| {
            let l = d
                .key
                .as_deref()
                .and_then(|k| left.entity_by_key(k))
                .or(d.entity);
            let r = d
                .key
                .as_deref()
                .and_then(|k| right.entity_by_key(k))
                .or(d.entity);
            BlamedDivergence {
                left_writer: writer_for(&lw, l, d.key.as_deref(), d.component, &d.field),
                right_writer: writer_for(&rw, r, d.key.as_deref(), d.component, &d.field),
                divergence: d,
            }
        })
        .collect();
    let mut reports = diff_tick_reports(
        (pre_left.world(), &left, Some(&lr)),
        (pre_right.world(), &right, Some(&rr)),
    );
    for row in &mut reports {
        let d = &row.divergence;
        if d.component == "run_fault" {
            if d.left != "<absent>" {
                row.left_writer =
                    writer_for(&lw, d.entity, d.key.as_deref(), d.component, &d.field)
                        .or(row.left_writer.take());
            }
            if d.right != "<absent>" {
                row.right_writer =
                    writer_for(&rw, d.entity, d.key.as_deref(), d.component, &d.field)
                        .or(row.right_writer.take());
            }
        }
    }
    diffs.extend(reports);
    Ok(diffs)
}

fn writer_for(
    entries: &[WriterTraceEntry],
    entity: Option<EntityId>,
    key: Option<&str>,
    component: &str,
    field: &str,
) -> Option<WriterCause> {
    entries
        .iter()
        .rev()
        .find(|entry| {
            entry.component == component
                && entry.field == field
                && match key {
                    Some(_) => entry.key.as_deref() == key,
                    None => entry.entity == entity,
                }
        })
        .map(|entry| entry.writer.clone())
}

/// Replays an aborted tick to attribute the invalid field when it has a writer.
pub fn trace_step_fault_writer(pre: &WorldSnapshot, inputs: &TickInputs) -> Option<WriterCause> {
    let (_, result, entries) = replay(pre, inputs);
    let StepFault::NonFinite {
        entity,
        component,
        field,
    } = result.err()?
    else {
        return None;
    };
    writer_for(
        &entries,
        Some(entity),
        pre.world().key_of(entity),
        component,
        field,
    )
}

fn fate_field(world: &World, f: &FateRecord) -> String {
    world
        .action_name(f.action)
        .map_or_else(|| format!("#{}", f.action), String::from)
}

fn fate_writer(f: &FateRecord) -> WriterCause {
    WriterCause::InputFate {
        seq: f.seq,
        action: f.action,
        fate: f.fate,
    }
}

fn fault_parts(fault: &RunFault) -> (&'static str, String, WriterCause) {
    match fault {
        RunFault::FellOutOfBounds { .. } => {
            ("fell_out_of_bounds", "true".into(), WriterCause::Motion)
        }
        RunFault::UiNodeMissing { node, .. } => {
            ("ui_node_missing", node.clone(), WriterCause::Unknown)
        }
        RunFault::BehaviorMissing { behavior, .. } => {
            ("behavior_missing", behavior.clone(), WriterCause::Unknown)
        }
        RunFault::CharacterMissing { .. } => {
            ("character_missing", "true".into(), WriterCause::Unknown)
        }
    }
}

fn report_row(
    worlds: (&World, &World),
    entity: Option<EntityId>,
    component: &'static str,
    field: String,
    left: String,
    right: String,
) -> FieldDivergence {
    FieldDivergence {
        entity,
        key: entity
            .and_then(|id| report_key(worlds, id))
            .map(String::from),
        component,
        field,
        left,
        right,
    }
}

fn report_key<'a>((before, after): (&'a World, &'a World), entity: EntityId) -> Option<&'a str> {
    after.key_of(entity).or_else(|| before.key_of(entity))
}

/// Compares terminal input outcomes and runtime findings by stable entity identity.
/// Each side supplies the world before and after the tick and its report.
pub fn diff_tick_reports(
    (left_before, left, lr): (&World, &World, Option<&TickReport>),
    (right_before, right, rr): (&World, &World, Option<&TickReport>),
) -> Vec<BlamedDivergence> {
    let left_worlds = (left_before, left);
    let right_worlds = (right_before, right);
    let mut diffs = Vec::new();
    let lf = lr.map_or(&[][..], |r| &r.fates);
    let rf = rr.map_or(&[][..], |r| &r.fates);
    let mut l = lf.iter().peekable();
    let mut r = rf.iter().peekable();
    while let Some(seq) = match (l.peek(), r.peek()) {
        (Some(l), Some(r)) => Some(l.seq.min(r.seq)),
        (Some(f), None) | (None, Some(f)) => Some(f.seq),
        (None, None) => None,
    } {
        let a = l.next_if(|f| f.seq == seq);
        let b = r.next_if(|f| f.seq == seq);
        let value = |worlds: (&World, &World), fate: Option<&FateRecord>| {
            fate.map_or_else(
                || "<absent>".into(),
                |f| {
                    let bytes = f.fate.to_bytes();
                    let recipient = f.fate.entity().map(|e| {
                        report_key(worlds, e).map_or_else(|| format!("{e:?}"), String::from)
                    });
                    format!(
                        "{} {} {} by {recipient:?} {:?}",
                        fate_field(worlds.1, f),
                        if f.pressed { "press" } else { "release" },
                        f.fate.kind_name(),
                        &bytes[7..]
                    )
                },
            )
        };
        let (lv, rv) = (value(left_worlds, a), value(right_worlds, b));
        if lv != rv {
            let (worlds, f) = if let Some(f) = b.filter(|f| f.fate.entity().is_some()) {
                (right_worlds, f)
            } else if let Some(f) = a {
                (left_worlds, f)
            } else {
                (right_worlds, b.expect("at least one fate"))
            };
            diffs.push(BlamedDivergence {
                divergence: report_row(
                    worlds,
                    f.fate.entity(),
                    "input_fate",
                    fate_field(worlds.1, f),
                    lv,
                    rv,
                ),
                left_writer: a.map(fate_writer),
                right_writer: b.map(fate_writer),
            });
        }
    }

    let left_faults = lr.map_or(&[][..], |r| &r.faults);
    let mut right_faults: Vec<_> = rr.into_iter().flat_map(|r| &r.faults).map(Some).collect();
    for f in left_faults {
        let (field, value, writer) = fault_parts(f);
        let entity = f.entity();
        let key = report_key(left_worlds, entity);
        let matched = right_faults.iter_mut().find(|slot| {
            slot.is_some_and(|g| {
                let (other_field, other_value, _) = fault_parts(g);
                let same_entity = match (key, report_key(right_worlds, g.entity())) {
                    (None, None) => entity == g.entity(),
                    (l, r) => l == r,
                };
                same_entity && field == other_field && value == other_value
            })
        });
        if let Some(slot) = matched {
            *slot = None;
        } else {
            diffs.push(BlamedDivergence {
                divergence: report_row(
                    left_worlds,
                    Some(entity),
                    "run_fault",
                    field.into(),
                    value,
                    "<absent>".into(),
                ),
                left_writer: Some(writer),
                right_writer: None,
            });
        }
    }
    for f in right_faults.into_iter().flatten() {
        let (field, value, writer) = fault_parts(f);
        diffs.push(BlamedDivergence {
            divergence: report_row(
                right_worlds,
                Some(f.entity()),
                "run_fault",
                field.into(),
                "<absent>".into(),
                value,
            ),
            left_writer: None,
            right_writer: Some(writer),
        });
    }
    diffs
}
