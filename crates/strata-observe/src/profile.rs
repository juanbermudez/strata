//! Deterministic per-tick work-unit profiles and blame tables.
//!
//! Units are counts (VM instructions, sweeps, routed handlers, dirty pages),
//! so two runs of one tape produce identical profiles. Profiles never enter
//! `state_hash`.

use alloc::{
    collections::{BTreeMap, VecDeque},
    format,
    string::String,
    vec::Vec,
};
use strata_world::{Phase, TickProfile, World};

#[derive(Clone, Debug)]
pub struct TickProfileRing {
    capacity: usize,
    ticks: VecDeque<TickProfile>,
}

impl Default for TickProfileRing {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl TickProfileRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            ticks: VecDeque::new(),
        }
    }
    pub fn push(&mut self, p: TickProfile) {
        if self.ticks.len() == self.capacity {
            self.ticks.pop_front();
        }
        self.ticks.push_back(p);
    }
    pub fn truncate_after(&mut self, tick: u64) {
        while self.ticks.back().is_some_and(|p| p.tick > tick) {
            self.ticks.pop_back();
        }
    }
    pub fn len(&self) -> usize {
        self.ticks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ticks.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = &TickProfile> {
        self.ticks.iter()
    }
    pub fn range(&self, from: u64, to: u64) -> impl Iterator<Item = &TickProfile> {
        self.ticks
            .iter()
            .filter(move |p| p.tick >= from && p.tick <= to)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkSummary {
    pub ticks: u64,
    pub total_phase_units: u64,
    pub total_dirty_pages: u64,
    pub peak_tick_units: u64,
    pub peak_tick: u64,
}

impl WorkSummary {
    /// Adds one tick, keeping the earliest tick on a tie for peak work.
    pub fn record(&mut self, profile: &TickProfile) {
        let units: u64 = profile.phase_units.into_iter().map(u64::from).sum();
        if self.ticks == 0
            || units > self.peak_tick_units
            || (units == self.peak_tick_units && profile.tick < self.peak_tick)
        {
            self.peak_tick_units = units;
            self.peak_tick = profile.tick;
        }
        self.ticks += 1;
        self.total_phase_units += units;
        self.total_dirty_pages += u64::from(profile.dirty_pages);
    }
}

/// Summarizes retained tick profiles in the inclusive range `[from, to]`.
pub fn summarize_work(ring: &TickProfileRing, from: u64, to: u64) -> WorkSummary {
    let mut summary = WorkSummary::default();
    for profile in ring.range(from, to) {
        summary.record(profile);
    }
    summary
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BlameBy {
    Phase,
    Entity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameRow {
    pub key: String,
    pub total: u64,
    pub peak: u32,
    pub peak_tick: u64,
    /// Share of the total in 1/10,000.
    pub share_e4: u16,
}

/// Ranks phases or entities by work units over `[from, to]`. Ties break by
/// key, so the table is deterministic.
pub fn profile_blame(
    ring: &TickProfileRing,
    from: u64,
    to: u64,
    by: BlameBy,
    world: Option<&World>,
    limit: usize,
) -> Vec<BlameRow> {
    let mut acc: BTreeMap<String, (u64, u32, u64)> = BTreeMap::new();
    let mut add = |key: String, units: u32, tick: u64| {
        let e = acc.entry(key).or_insert((0, 0, tick));
        e.0 += units as u64;
        if units > e.1 {
            e.1 = units;
            e.2 = tick;
        }
    };
    for p in ring.range(from, to) {
        match by {
            BlameBy::Phase => {
                for ph in Phase::ALL {
                    add(ph.name().into(), p.phase_units[ph as usize], p.tick);
                }
            }
            BlameBy::Entity => {
                for (e, u) in &p.entity_units {
                    let key = world
                        .and_then(|w| w.key_of(*e))
                        .map_or_else(|| format!("{e}"), String::from);
                    add(key, *u, p.tick);
                }
            }
        }
    }
    let grand: u64 = acc.values().map(|v| v.0).sum::<u64>().max(1);
    let mut rows: Vec<BlameRow> = acc
        .into_iter()
        .map(|(key, (total, peak, peak_tick))| BlameRow {
            key,
            total,
            peak,
            peak_tick,
            share_e4: (total * 10_000 / grand) as u16,
        })
        .collect();
    rows.sort_by(|a, b| b.total.cmp(&a.total).then(a.key.cmp(&b.key)));
    rows.truncate(limit.max(1));
    rows
}
