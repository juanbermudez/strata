//! Hierarchical dot-separated tags and a rollback-idempotent cue outbox.
//!
//! * [`TagRegistry`] interns tags such as `status`, `status.immobilized` and
//!   `status.immobilized.frozen` in segment-lexicographic pre-order, so every
//!   tag's descendants occupy the contiguous id range `[id, prefix_end)`.
//!   [`TagRange::contains`] is two integer compares.
//! * [`TagContainer`] is a sorted, ref-counted `(id, count)` multiset; a
//!   hierarchical query is one binary search (`O(log k)`).
//! * [`matches_hierarchical_prefix`] answers the same question directly on
//!   string tags (for example `NameTag::tags`) with a dot-segment boundary.
//! * [`CueRecord`] and [`CueDeduplicator`]: presentation cues keyed by
//!   `(tick, source, cue_name, ordinal, phase)`, so re-simulating ticks after a
//!   rollback never plays an already-played cue twice.

use alloc::{
    collections::{BTreeSet, VecDeque},
    string::String,
    vec::Vec,
};
use core::cmp::Ordering;
use serde::{Deserialize, Serialize};

use crate::EntityId;

/// True when `tag` equals `prefix` or extends it by whole dot segments.
///
/// `"status.stun"` matches `"status.stun"` and `"status.stun.emp"` but not
/// `"status.stunned"`. An empty prefix matches nothing.
pub fn matches_hierarchical_prefix(tag: &str, prefix: &str) -> bool {
    if prefix.is_empty() || !tag.starts_with(prefix) {
        return false;
    }
    tag.len() == prefix.len() || tag.as_bytes()[prefix.len()] == b'.'
}

/// True when any tag in `tags` matches `prefix` hierarchically.
pub fn any_tag_matches(tags: &[String], prefix: &str) -> bool {
    tags.iter().any(|t| matches_hierarchical_prefix(t, prefix))
}

/// Segment-lexicographic order: `a` < `a.b` < `a.c` < `ab`.
fn segment_cmp(a: &str, b: &str) -> Ordering {
    a.split('.').cmp(b.split('.'))
}

/// A tag and all of its descendants: ids `[id, prefix_end)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TagRange {
    pub id: u32,
    pub prefix_end: u32,
}

impl TagRange {
    /// `O(1)`: `tag_id` is this tag or one of its descendants.
    pub fn contains(&self, tag_id: u32) -> bool {
        self.id <= tag_id && tag_id < self.prefix_end
    }
}

/// Immutable interner of hierarchical tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagRegistry {
    names: Vec<String>,
    ends: Vec<u32>,
}

impl TagRegistry {
    /// Registers every tag and every ancestor of every tag. Empty tags and
    /// tags with empty segments are ignored.
    pub fn new<I, S>(tags: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut all: Vec<String> = Vec::new();
        for t in tags {
            let t = t.as_ref();
            if t.is_empty() || t.split('.').any(str::is_empty) {
                continue;
            }
            let mut end = 0;
            for seg in t.split('.') {
                end += seg.len();
                all.push(String::from(&t[..end]));
                end += 1;
            }
        }
        all.sort_by(|a, b| segment_cmp(a, b));
        all.dedup();
        let n = all.len();
        let mut ends = Vec::with_capacity(n);
        for i in 0..n {
            let mut j = i + 1;
            while j < n && matches_hierarchical_prefix(&all[j], &all[i]) {
                j += 1;
            }
            ends.push(j as u32);
        }
        Self { names: all, ends }
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }
    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Id of an exact registered tag. `O(log n)`.
    pub fn id(&self, tag: &str) -> Option<u32> {
        self.names
            .binary_search_by(|n| segment_cmp(n, tag))
            .ok()
            .map(|i| i as u32)
    }

    /// Range covering a tag and its descendants.
    pub fn range(&self, tag: &str) -> Option<TagRange> {
        let id = self.id(tag)?;
        Some(TagRange {
            id,
            prefix_end: self.ends[id as usize],
        })
    }

    pub fn name(&self, id: u32) -> Option<&str> {
        self.names.get(id as usize).map(String::as_str)
    }

    /// Registered tags in id order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Container holding each known tag of `tags` once.
    pub fn container_of(&self, tags: &[String]) -> TagContainer {
        let mut c = TagContainer::default();
        for t in tags {
            if let Some(id) = self.id(t) {
                c.add(id);
            }
        }
        c
    }
}

/// Sorted multiset of tag ids with 16-bit reference counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TagContainer {
    entries: Vec<(u32, u16)>,
}

impl TagContainer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one reference. Returns the new count.
    pub fn add(&mut self, id: u32) -> u16 {
        match self.entries.binary_search_by_key(&id, |e| e.0) {
            Ok(i) => {
                let c = &mut self.entries[i].1;
                *c = c.saturating_add(1);
                *c
            }
            Err(i) => {
                self.entries.insert(i, (id, 1));
                1
            }
        }
    }

    /// Drops one reference. Returns `false` when the tag was not held.
    pub fn remove(&mut self, id: u32) -> bool {
        match self.entries.binary_search_by_key(&id, |e| e.0) {
            Ok(i) => {
                if self.entries[i].1 <= 1 {
                    self.entries.remove(i);
                } else {
                    self.entries[i].1 -= 1;
                }
                true
            }
            Err(_) => false,
        }
    }

    pub fn count(&self, id: u32) -> u16 {
        self.entries
            .binary_search_by_key(&id, |e| e.0)
            .map_or(0, |i| self.entries[i].1)
    }

    pub fn has_exact(&self, id: u32) -> bool {
        self.count(id) > 0
    }

    /// `O(log k)`: holds the range's tag or any descendant.
    pub fn has_any_in(&self, range: TagRange) -> bool {
        let i = self.entries.partition_point(|e| e.0 < range.id);
        self.entries.get(i).is_some_and(|e| e.0 < range.prefix_end)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = (u32, u16)> + '_ {
        self.entries.iter().copied()
    }
}

/// Declarative tag requirement. Every range is hierarchical.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagQuery {
    pub require_all: Vec<TagRange>,
    pub require_any: Vec<TagRange>,
    pub block_any: Vec<TagRange>,
}

impl TagQuery {
    pub fn matches(&self, tags: &TagContainer) -> bool {
        self.require_all.iter().all(|r| tags.has_any_in(*r))
            && (self.require_any.is_empty() || self.require_any.iter().any(|r| tags.has_any_in(*r)))
            && !self.block_any.iter().any(|r| tags.has_any_in(*r))
    }
}

/// Lifecycle phase of a presentation cue.
#[derive(
    Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CuePhase {
    /// One-shot burst.
    #[default]
    Executed = 0,
    /// A looping cue starts.
    Activated = 1,
    /// A looping cue stops.
    Removed = 2,
}

/// One presentation cue produced by the simulation. Never hashed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CueRecord {
    pub tick: u64,
    pub source: EntityId,
    pub cue_name: String,
    /// Index among the cues `source` produced in `tick`.
    pub ordinal: u16,
    pub phase: CuePhase,
    pub pos_mm: [i32; 3],
    pub magnitude_milli: i32,
}

/// Identity of a cue across re-simulations.
pub type CueKey = (u64, EntityId, String, u16, CuePhase);

impl CueRecord {
    pub fn key(&self) -> CueKey {
        (
            self.tick,
            self.source,
            self.cue_name.clone(),
            self.ordinal,
            self.phase,
        )
    }
}

/// Client-side outbox filter. Remembers keys of played cues for a window of
/// ticks; re-simulated cues with a known key are suppressed.
#[derive(Clone, Debug)]
pub struct CueDeduplicator {
    window_ticks: u64,
    seen: BTreeSet<CueKey>,
    order: VecDeque<CueKey>,
    newest_tick: u64,
    suppressed: u64,
}

impl CueDeduplicator {
    /// `window_ticks` must cover the longest rollback distance.
    pub fn new(window_ticks: u64) -> Self {
        Self {
            window_ticks: window_ticks.max(1),
            seen: BTreeSet::new(),
            order: VecDeque::new(),
            newest_tick: 0,
            suppressed: 0,
        }
    }

    /// `true` when the cue is new and should play.
    pub fn admit(&mut self, cue: &CueRecord) -> bool {
        let key = cue.key();
        if self.seen.contains(&key) {
            self.suppressed += 1;
            return false;
        }
        if cue.tick < self.horizon() {
            // Older than any rollback can reach: already played or never will be.
            self.suppressed += 1;
            return false;
        }
        self.newest_tick = self.newest_tick.max(cue.tick);
        self.seen.insert(key.clone());
        self.order.push_back(key);
        self.prune();
        true
    }

    /// Cues that should play, in input order.
    pub fn filter<'a>(&mut self, cues: impl IntoIterator<Item = &'a CueRecord>) -> Vec<CueRecord> {
        cues.into_iter()
            .filter(|c| self.admit(c))
            .cloned()
            .collect()
    }

    /// Oldest tick a rollback can still re-simulate.
    fn horizon(&self) -> u64 {
        self.newest_tick.saturating_sub(self.window_ticks)
    }

    fn prune(&mut self) {
        let horizon = self.horizon();
        while let Some(k) = self.order.front() {
            if k.0 >= horizon {
                break;
            }
            if let Some(k) = self.order.pop_front() {
                self.seen.remove(&k);
            }
        }
    }

    pub fn remembered(&self) -> usize {
        self.seen.len()
    }
    pub fn suppressed(&self) -> u64 {
        self.suppressed
    }
}
