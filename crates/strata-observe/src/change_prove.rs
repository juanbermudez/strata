//! Copy-on-write in-memory change verification.

use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};
use serde::{de, Deserialize, Deserializer, Serialize};
use strata_world::{
    diff_blame::{
        diff_tick_reports, explain_tick_divergence, trace_step_fault_writer, BlamedDivergence,
        WriterCause,
    },
    diff_worlds, FieldDivergence, HashMode, RevisionHistory, RevisionId, ScenePatchOp, StepFault,
    TickInputs, VarsComponent, World,
};

use crate::{PlayScenario, ScriptedInput};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AllowedPart {
    pub key: Option<String>,
    pub component: Option<String>,
    pub field: Option<String>,
    pub from_tick: u64,
}

/// Parses a component, key and component, or key, component and field.
pub fn parse_part(raw: &str) -> Result<AllowedPart, &'static str> {
    let (part, from_tick) = match raw.rsplit_once('@') {
        Some((part, tick)) => (part, tick.parse().map_err(|_| "invalid allowance tick")?),
        None => (raw, 0),
    };
    let mut parts = part.splitn(3, '.');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    let field = parts.next();
    if [Some(first), second, field]
        .into_iter()
        .flatten()
        .any(|s| s.is_empty() || s.contains('@') || s.chars().any(char::is_whitespace))
    {
        return Err("expected component, key.component, or key.component.field");
    }
    Ok(AllowedPart {
        key: second.map(|_| first.into()),
        component: Some(second.unwrap_or(first).into()),
        field: field.map(String::from),
        from_tick,
    })
}

impl<'de> Deserialize<'de> for AllowedPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Part {
            Text(String),
            Object(Object),
        }

        #[derive(Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct Object {
            key: Option<String>,
            component: Option<String>,
            field: Option<String>,
            from_tick: u64,
        }

        match Part::deserialize(deserializer)? {
            Part::Text(raw) => parse_part(&raw).map_err(de::Error::custom),
            Part::Object(part) => Ok(Self {
                key: part.key,
                component: part.component,
                field: part.field,
                from_tick: part.from_tick,
            }),
        }
    }
}

impl AllowedPart {
    fn matches(&self, row: &FieldDivergence, tick: u64) -> bool {
        tick >= self.from_tick
            && self
                .key
                .as_deref()
                .is_none_or(|key| row.key.as_deref() == Some(key))
            && self
                .component
                .as_deref()
                .is_none_or(|component| row.component == component)
            && self.field.as_deref().is_none_or(|field| row.field == field)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndAssertion {
    pub entity: String,
    pub var: String,
    pub before: Option<i64>,
    pub after: i64,
}

#[derive(Clone, Debug)]
pub struct ChangeProveRequest {
    pub expect_rev: Option<RevisionId>,
    pub ops: Vec<ScenePatchOp>,
    pub scenario: PlayScenario,
    pub allow: Vec<AllowedPart>,
    pub expect_end: Vec<EndAssertion>,
}

impl Default for ChangeProveRequest {
    fn default() -> Self {
        Self {
            expect_rev: None,
            ops: Vec::new(),
            scenario: PlayScenario {
                max_ticks: 60,
                ..PlayScenario::default()
            },
            allow: Vec::new(),
            expect_end: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeProveStatus {
    #[default]
    Pass,
    Unexpected,
    Unmet,
    Stale,
    Fault,
}

pub type BlamedDiff = BlamedDivergence;

#[derive(Clone, Debug, Default)]
pub struct ChangeProveVerdict {
    pub status: ChangeProveStatus,
    pub ticks_compared: u64,
    pub parted_at: Option<u64>,
    pub shared_pages_initial: usize,
    pub unexpected: Vec<BlamedDiff>,
    pub unused_allowances: Vec<AllowedPart>,
    pub unmet_assertions: Vec<EndAssertion>,
    pub work_units: [u64; 2],
    pub base_hash: u64,
    pub candidate_hash: u64,
    pub base_rev: u64,
    pub candidate_rev: Option<u64>,
    pub errors: Vec<String>,
}

fn scripted_inputs(world: &World, script: Option<&&ScriptedInput>, axes: [f32; 3]) -> TickInputs {
    let mut inputs = TickInputs::new().with_axes(axes);
    if let Some(script) = script {
        for id in script.press.iter().filter_map(|p| world.action_id(p)) {
            inputs = inputs.press(id);
        }
        for id in script.release.iter().filter_map(|r| world.action_id(r)) {
            inputs = inputs.release(id);
        }
        inputs.external.clone_from(&script.external);
    }
    inputs
}

fn step_fault_row(world: &World, fault: &StepFault, left: bool) -> BlamedDiff {
    let (entity, field) = match fault {
        StepFault::NonFinite { entity, .. } => (Some(*entity), "nonfinite"),
        StepFault::StalePatch { .. } => (None, "stale_patch"),
        StepFault::EntityCapacity => (None, "entity_capacity"),
    };
    let key = entity.and_then(|e| world.key_of(e)).map(String::from);
    let value = match fault {
        StepFault::NonFinite {
            component, field, ..
        } => format!("{component}.{field}"),
        other => format!("{other:?}"),
    };
    let absent = "<absent>".into();
    let (left_value, right_value) = if left {
        (value, absent)
    } else {
        (absent, value)
    };
    BlamedDiff {
        divergence: FieldDivergence {
            entity,
            key,
            component: "step_fault",
            field: field.into(),
            left: left_value,
            right: right_value,
        },
        left_writer: left.then_some(WriterCause::Unknown),
        right_writer: (!left).then_some(WriterCause::Unknown),
    }
}

fn var(world: &World, assertion: &EndAssertion) -> Option<i64> {
    world
        .get::<VarsComponent>(world.entity_by_key(&assertion.entity)?)?
        .vars
        .get(&assertion.var)
        .copied()
}

/// Compares a candidate patch against the current head, without changing the history.
pub fn prove_change(history: &RevisionHistory, req: &ChangeProveRequest) -> ChangeProveVerdict {
    let head = history.head();
    let mut verdict = ChangeProveVerdict {
        base_rev: head.0,
        ..ChangeProveVerdict::default()
    };
    if req.expect_rev.is_some_and(|revision| revision != head) {
        verdict.status = ChangeProveStatus::Stale;
        return verdict;
    }
    let mut candidate_history = history.clone();
    if let Err(rejection) = candidate_history.apply(head, "prove change", &req.ops) {
        verdict.status = ChangeProveStatus::Fault;
        verdict.errors = rejection.errors.into_iter().map(|e| e.detail).collect();
        return verdict;
    }

    let (mut base, mut candidate) = World::pair_from_histories(history, &candidate_history);
    verdict.candidate_rev = Some(candidate.revision().0);
    verdict.shared_pages_initial = base.shared_pages(&candidate);
    if let Some(seed) = req.scenario.seed {
        base = base.with_seed(seed);
        candidate = candidate.with_seed(seed);
    }
    let initial = diff_worlds(&base, &candidate);
    let script: BTreeMap<_, _> = req.scenario.inputs.iter().map(|i| (i.tick, i)).collect();
    let mut axes = [0.0; 3];
    let mut used = vec![false; req.allow.len()];
    for tick in 0..req.scenario.max_ticks.min(2000) {
        let frame = script.get(&tick);
        if let Some(a) = frame.and_then(|s| s.axes) {
            axes = a;
        }
        let inputs = [
            scripted_inputs(&base, frame, axes),
            scripted_inputs(&candidate, frame, axes),
        ];
        let pre = [base.clone(), candidate.clone()];
        let left = base.step_with_hash_mode(&inputs[0], HashMode::EndOnly);
        let right = candidate.step_with_hash_mode(&inputs[1], HashMode::EndOnly);
        for (side, report) in [&left, &right].into_iter().enumerate() {
            if let Ok(report) = report {
                verdict.work_units[side] += report
                    .profile
                    .phase_units
                    .into_iter()
                    .map(u64::from)
                    .sum::<u64>();
            }
        }
        verdict.ticks_compared += 1;
        let mut rows: Vec<_> = diff_worlds(&base, &candidate)
            .into_iter()
            .filter(|d| {
                d.component != "world" || !matches!(d.field.as_str(), "revision" | "doc_digest")
            })
            .map(|divergence| BlamedDiff {
                divergence,
                left_writer: None,
                right_writer: None,
            })
            .collect();
        rows.extend(diff_tick_reports(
            (&pre[0], &base, left.as_ref().ok()),
            (&pre[1], &candidate, right.as_ref().ok()),
        ));
        let left_fault = left
            .as_ref()
            .err()
            .map(|fault| step_fault_row(&base, fault, true));
        let right_fault = right
            .as_ref()
            .err()
            .map(|fault| step_fault_row(&candidate, fault, false));
        let same_fault = matches!((&left_fault, &right_fault), (Some(l), Some(r))
            if l.divergence.key == r.divergence.key
                && (l.divergence.key.is_some() || l.divergence.entity == r.divergence.entity)
                && l.divergence.field == r.divergence.field && l.divergence.left == r.divergence.right);
        if !same_fault {
            rows.extend(left_fault);
            rows.extend(right_fault);
        }
        rows.retain(|row| {
            let mut allowed = false;
            for (part, used) in req.allow.iter().zip(&mut used) {
                if part.matches(&row.divergence, tick) {
                    allowed = true;
                    *used = true;
                }
            }
            !allowed
        });
        if !rows.is_empty() {
            let snaps = [pre[0].snapshot(), pre[1].snapshot()];
            let traced = explain_tick_divergence(&snaps[0], &inputs[0], &snaps[1], &inputs[1])
                .unwrap_or_default();
            for row in &mut rows {
                if let Some(blamed) = traced.iter().find(|r| r.divergence == row.divergence) {
                    row.left_writer = blamed.left_writer.clone();
                    row.right_writer = blamed.right_writer.clone();
                }
                if row.divergence.component == "step_fault" {
                    if row.left_writer.is_some() {
                        row.left_writer = trace_step_fault_writer(&snaps[0], &inputs[0])
                            .or(row.left_writer.take());
                    }
                    if row.right_writer.is_some() {
                        row.right_writer = trace_step_fault_writer(&snaps[1], &inputs[1])
                            .or(row.right_writer.take());
                    }
                }
                if row.right_writer.is_none()
                    && initial.iter().any(|d| {
                        d.key == row.divergence.key
                            && d.component == row.divergence.component
                            && d.field == row.divergence.field
                    })
                {
                    row.right_writer = Some(WriterCause::SceneEdit);
                }
            }
            verdict.status = ChangeProveStatus::Unexpected;
            verdict.parted_at = Some(tick);
            verdict.unexpected = rows;
            break;
        }
        if same_fault {
            verdict.status = ChangeProveStatus::Fault;
            verdict.errors.push(format!(
                "both worlds stopped at tick {tick}: {:?}",
                left.as_ref().err()
            ));
        }
        if left.is_err() || right.is_err() {
            break;
        }
    }
    verdict.base_hash = base.state_hash();
    verdict.candidate_hash = candidate.state_hash();
    verdict.unused_allowances = req
        .allow
        .iter()
        .zip(used)
        .filter(|(_, used)| !used)
        .map(|(part, _)| part.clone())
        .collect();
    verdict.unmet_assertions = req
        .expect_end
        .iter()
        .filter(|assertion| {
            assertion
                .before
                .is_some_and(|before| var(&base, assertion) != Some(before))
                || var(&candidate, assertion) != Some(assertion.after)
        })
        .cloned()
        .collect();
    if verdict.status == ChangeProveStatus::Pass && !verdict.unmet_assertions.is_empty() {
        verdict.status = ChangeProveStatus::Unmet;
    }
    verdict
}
