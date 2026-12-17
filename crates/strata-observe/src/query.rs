//! Stamped columnar queries over a ring of past world snapshots.
//!
//! Every table carries the `(revision, tick, state_hash)` stamp of the state
//! it read. `at_tick` reads a retained snapshot exactly (no rows copied, no
//! conflict errors). `since_tick` returns only rows that changed after that
//! tick, plus keys that disappeared. Too-old ticks return `expired` with the
//! oldest retained tick instead of an error. Identical queries on one stamp
//! return identical bytes (`INV-23`).

use alloc::{
    collections::{BTreeSet, VecDeque},
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use serde_json::{json, Value};
use strata_world::{
    diff_worlds, CharacterRuntime, FateRecord, InputFate, InputFateLedger, JumpTrace,
    SmartObjectComponent, SmartObjectRuntime, Stamp, TickReport, Transform3D, TriggerEnter,
    UiNodeComponent, VarsComponent, World, WorldSnapshot,
};

use crate::profile::TickProfileRing;

#[derive(Clone, Debug)]
pub struct WorldHistoryRing {
    capacity: usize,
    snapshots: VecDeque<WorldSnapshot>,
}

impl WorldHistoryRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            snapshots: VecDeque::new(),
        }
    }
    pub fn push(&mut self, world: &World) {
        if self
            .snapshots
            .back()
            .is_some_and(|s| s.tick() == world.tick())
        {
            self.snapshots.pop_back();
        }
        if self.snapshots.len() == self.capacity {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(world.snapshot());
    }
    pub fn get(&self, tick: u64) -> Option<&WorldSnapshot> {
        let first = self.snapshots.front()?.tick();
        let s = self.snapshots.get(tick.checked_sub(first)? as usize)?;
        (s.tick() == tick)
            .then_some(s)
            .or_else(|| self.snapshots.iter().find(|s| s.tick() == tick))
    }
    pub fn latest(&self) -> Option<&WorldSnapshot> {
        self.snapshots.back()
    }
    pub fn oldest_tick(&self) -> Option<u64> {
        self.snapshots.front().map(WorldSnapshot::tick)
    }
    pub fn newest_tick(&self) -> Option<u64> {
        self.snapshots.back().map(WorldSnapshot::tick)
    }
    pub fn len(&self) -> usize {
        self.snapshots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.snapshots.is_empty()
    }
    pub fn truncate_after(&mut self, tick: u64) {
        while self.snapshots.back().is_some_and(|s| s.tick() > tick) {
            self.snapshots.pop_back();
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Select {
    Entities,
    Ui,
    Fates,
    Jumps,
    Triggers,
    Vars,
    /// One row per smart-object slot: station, slot, activity and claim.
    SmartSlots,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub select: Option<Select>,
    /// Exact past world tick from the history ring.
    pub at_tick: Option<u64>,
    /// Delta: rows that changed after this world tick.
    pub since_tick: Option<u64>,
    /// Entity keys to keep; empty keeps all.
    pub ids: Vec<String>,
    /// 0 means 50.
    pub limit: u16,
}

impl Query {
    pub fn new(select: Select) -> Self {
        Self {
            select: Some(select),
            ..Self::default()
        }
    }
    pub fn at(mut self, tick: u64) -> Self {
        self.at_tick = Some(tick);
        self
    }
    pub fn since(mut self, tick: u64) -> Self {
        self.since_tick = Some(tick);
        self
    }
    pub fn ids(mut self, ids: &[&str]) -> Self {
        self.ids = ids.iter().map(|s| s.to_string()).collect();
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueryTable {
    pub stamp: Stamp,
    pub cols: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    /// Keys that existed at `since_tick` and are gone now.
    pub gone: Vec<String>,
    pub total: u32,
    /// Oldest retained tick when the requested tick is too old.
    pub expired: Option<u64>,
}

impl QueryTable {
    /// Canonical JSON (`"s":[rev,tick,"hash"]`, `cols`, `rows`).
    pub fn to_json(&self) -> String {
        let mut v = json!({
            "s": [self.stamp.revision.0, self.stamp.tick, format!("{:016x}", self.stamp.state_hash)],
            "cols": self.cols,
            "rows": self.rows,
            "total": self.total,
        });
        if !self.gone.is_empty() {
            v["gone"] = json!(self.gone);
        }
        if let Some(e) = self.expired {
            v["expired"] = json!(e);
        }
        v.to_string()
    }

    pub fn column(&self, name: &str) -> Option<usize> {
        self.cols.iter().position(|c| c == name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueryError {
    NoSelect,
    Empty,
}

/// Records committed ticks and answers stamped queries.
#[derive(Clone, Debug)]
pub struct QueryEngine {
    history: WorldHistoryRing,
    ledger: InputFateLedger,
    jumps: VecDeque<JumpTrace>,
    triggers: VecDeque<TriggerEnter>,
    profile: TickProfileRing,
    event_capacity: usize,
}

impl QueryEngine {
    pub fn new(history_ticks: usize) -> Self {
        Self {
            history: WorldHistoryRing::new(history_ticks),
            ledger: InputFateLedger::new(4096),
            jumps: VecDeque::new(),
            triggers: VecDeque::new(),
            profile: TickProfileRing::new(1024),
            event_capacity: 4096,
        }
    }

    /// Records the world before any step.
    pub fn observe(&mut self, world: &World) {
        self.history.push(world);
    }

    /// Records one committed step.
    pub fn commit(&mut self, world: &World, report: &TickReport) {
        self.history.push(world);
        self.ledger.extend(&report.fates);
        for j in &report.jumps {
            if self.jumps.len() == self.event_capacity {
                self.jumps.pop_front();
            }
            self.jumps.push_back(*j);
        }
        for t in &report.trigger_enters {
            if self.triggers.len() == self.event_capacity {
                self.triggers.pop_front();
            }
            self.triggers.push_back(t.clone());
        }
        self.profile.push(report.profile.clone());
    }

    /// Drops everything after a restored world's tick.
    pub fn branch(&mut self, restored: &World) {
        let t = restored.tick();
        self.history.truncate_after(t);
        self.history.push(restored);
        self.ledger.truncate_after(t.saturating_sub(1));
        while self.jumps.back().is_some_and(|j| j.end_tick >= t) {
            self.jumps.pop_back();
        }
        while self.triggers.back().is_some_and(|e| e.tick >= t) {
            self.triggers.pop_back();
        }
        self.profile.truncate_after(t.saturating_sub(1));
    }

    pub fn history(&self) -> &WorldHistoryRing {
        &self.history
    }
    pub fn ledger(&self) -> &InputFateLedger {
        &self.ledger
    }
    pub fn profile(&self) -> &TickProfileRing {
        &self.profile
    }
    pub fn jumps(&self) -> impl Iterator<Item = &JumpTrace> {
        self.jumps.iter()
    }

    pub fn run(&self, q: &Query) -> Result<QueryTable, QueryError> {
        let select = q.select.ok_or(QueryError::NoSelect)?;
        let latest = self.history.latest().ok_or(QueryError::Empty)?;
        let oldest = self.history.oldest_tick().unwrap_or(0);
        let limit = if q.limit == 0 { 50 } else { q.limit as usize };
        let target = match q.at_tick {
            Some(t) => match self.history.get(t) {
                Some(s) => s,
                None => {
                    return Ok(QueryTable {
                        stamp: latest.stamp(),
                        cols: columns(select),
                        rows: Vec::new(),
                        gone: Vec::new(),
                        total: 0,
                        expired: Some(oldest),
                    })
                }
            },
            None => latest,
        };
        let world = target.world();
        let mut table = QueryTable {
            stamp: target.stamp(),
            cols: columns(select),
            rows: Vec::new(),
            gone: Vec::new(),
            total: 0,
            expired: None,
        };
        let keep = |k: &str| q.ids.is_empty() || q.ids.iter().any(|i| i == k);
        // Entity delta set for world tables.
        let mut changed: Option<BTreeSet<String>> = None;
        if let Some(since) = q.since_tick {
            match self.history.get(since) {
                Some(base) => {
                    let mut set = BTreeSet::new();
                    for d in diff_worlds(base, target) {
                        if let Some(k) = d.key {
                            set.insert(k);
                        }
                    }
                    for e in base.world().entities() {
                        if let Some(k) = base.world().key_of(e) {
                            if world.entity_by_key(k).is_none() && keep(k) {
                                table.gone.push(k.into());
                            }
                        }
                    }
                    changed = Some(set);
                }
                None => table.expired = Some(oldest),
            }
        }
        let in_delta = |k: &str| changed.as_ref().is_none_or(|s| s.contains(k));
        let event_tick_ok = |t: u64| match (q.at_tick, q.since_tick) {
            (Some(at), _) => t + 1 == at,
            (None, Some(since)) => t >= since,
            (None, None) => true,
        };
        let key = |e| {
            world
                .key_of(e)
                .map_or(Value::Null, |k| Value::String(k.into()))
        };
        let mut rows = Vec::new();
        match select {
            Select::Entities => {
                for e in world.entities() {
                    let k = world.key_of(e).unwrap_or("");
                    if !keep(k) || !in_delta(k) {
                        continue;
                    }
                    let pos = world
                        .get::<Transform3D>(e)
                        .map_or(Value::Null, |t| json!([t.pos.x, t.pos.y, t.pos.z]));
                    let grounded = world
                        .get::<CharacterRuntime>(e)
                        .map_or(Value::Null, |r| json!(r.grounded));
                    rows.push(vec![
                        json!(k),
                        json!(e.index()),
                        json!(e.generation()),
                        json!(world.component_names(e)),
                        pos,
                        grounded,
                    ]);
                }
            }
            Select::Ui => {
                for e in world.entities() {
                    let (Some(k), Some(u)) = (world.key_of(e), world.get::<UiNodeComponent>(e))
                    else {
                        continue;
                    };
                    if keep(k) && in_delta(k) {
                        rows.push(vec![
                            json!(k),
                            json!(u.node_id),
                            json!(u.rect_px),
                            json!(u.z_layer),
                            json!(u.visible),
                            json!(u.modal),
                        ]);
                    }
                }
            }
            Select::Vars => {
                for e in world.entities() {
                    let (Some(k), Some(v)) = (world.key_of(e), world.get::<VarsComponent>(e))
                    else {
                        continue;
                    };
                    if keep(k) && in_delta(k) {
                        for (name, value) in &v.vars {
                            rows.push(vec![json!(k), json!(name), json!(value)]);
                        }
                    }
                }
            }
            Select::SmartSlots => {
                for e in world.entities() {
                    let (Some(k), Some(so)) =
                        (world.key_of(e), world.get::<SmartObjectComponent>(e))
                    else {
                        continue;
                    };
                    if !keep(k) || !in_delta(k) {
                        continue;
                    }
                    let rt = world.get::<SmartObjectRuntime>(e);
                    for (si, spec) in so.slots.iter().enumerate() {
                        let state = rt
                            .and_then(|r| r.slots.get(si))
                            .copied()
                            .unwrap_or_default();
                        rows.push(vec![
                            json!(k),
                            json!(si),
                            json!(spec.slot_id),
                            json!(spec.activity_tag),
                            world
                                .smart_slot_entry_mm(e, si)
                                .map_or(Value::Null, |p| json!(p)),
                            json!(spec.claim_radius_mm),
                            json!(state.enabled),
                            state.claimed_by.map_or(Value::Null, key),
                            json!(state.expires_tick),
                        ]);
                    }
                }
            }
            Select::Fates => {
                for f in self.ledger.iter().filter(|f| event_tick_ok(f.tick)) {
                    rows.push(fate_row(world, &f));
                }
            }
            Select::Jumps => {
                for j in self.jumps.iter().filter(|j| event_tick_ok(j.end_tick)) {
                    rows.push(vec![
                        key(j.actor),
                        j.target_obstacle.map_or(Value::Null, key),
                        json!(j.launch_tick),
                        json!(j.end_tick),
                        json!(j.vertical_gap_mm),
                        json!(j.horizontal_gap_mm),
                        json!(j.cleared),
                    ]);
                }
            }
            Select::Triggers => {
                for t in self.triggers.iter().filter(|t| event_tick_ok(t.tick)) {
                    rows.push(vec![
                        json!(t.tick),
                        key(t.trigger),
                        key(t.other),
                        json!(t.event_tag),
                    ]);
                }
            }
        }
        table.total = rows.len() as u32;
        rows.truncate(limit);
        table.rows = rows;
        Ok(table)
    }
}

fn columns(select: Select) -> Vec<String> {
    let c: &[&str] = match select {
        Select::Entities => &[
            "id",
            "index",
            "generation",
            "components",
            "transform.pos",
            "character_runtime.grounded",
        ],
        Select::Ui => &["id", "node_id", "rect_px", "z_layer", "visible", "modal"],
        Select::Vars => &["id", "var", "value"],
        Select::Fates => &["tick", "seq", "action", "edge", "fate", "by", "detail"],
        Select::Jumps => &[
            "actor",
            "target",
            "launch_tick",
            "end_tick",
            "vertical_gap_mm",
            "horizontal_gap_mm",
            "cleared",
        ],
        Select::Triggers => &["tick", "trigger", "other", "event_tag"],
        Select::SmartSlots => &[
            "id",
            "slot_index",
            "slot_id",
            "activity_tag",
            "entry_mm",
            "claim_radius_mm",
            "enabled",
            "claimed_by",
            "expires_tick",
        ],
    };
    c.iter().map(|s| s.to_string()).collect()
}

fn fate_row(world: &World, f: &FateRecord) -> Vec<Value> {
    let by = f
        .fate
        .entity()
        .and_then(|e| world.key_of(e))
        .map_or(Value::Null, |k| json!(k));
    let detail = match f.fate {
        InputFate::Unhandled => Value::Null,
        InputFate::ConsumedByUi { layer, .. } => json!({ "layer": layer }),
        InputFate::ConsumedByGameplay { handler_idx, .. } => json!({ "handler": handler_idx }),
        InputFate::RejectedByGuard {
            guard_code,
            margin_mm,
            ..
        } => {
            json!({ "guard": guard_code.name(), "margin": margin_mm, "unit": guard_code.unit() })
        }
    };
    vec![
        json!(f.tick),
        json!(f.seq),
        json!(world.action_name(f.action).unwrap_or("?")),
        json!(if f.pressed { "press" } else { "release" }),
        json!(f.fate.kind_name()),
        by,
        detail,
    ]
}
