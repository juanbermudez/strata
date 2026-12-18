//! Baseline-delta world snapshots over copy-on-write pages.
//!
//! The server keeps the last 32 snapshots in a [`SnapshotBaselineRing`]
//! (slot `tick & 31`). For each client it encodes a [`WorldSnapshotDelta`]
//! against the newest snapshot that client acknowledged. Pages that are
//! pointer-equal, or have equal occupancy masks and cached digests, are
//! skipped in `O(1)` without reading a row; a changed page carries only its
//! spawned, mutated and removed rows. With no baseline the same format is a
//! full snapshot.
//!
//! The wire format is explicit little-endian. Floats travel as raw IEEE-754
//! bits, so [`WorldSnapshotDelta::apply_to`] rebuilds a world whose
//! `state_hash` equals the target's bit for bit; it checks that before
//! returning.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use strata_core::{Quat, Vec3};

use crate::{
    components::*,
    scene::{validate_doc, SceneDoc},
    smart_object::{SmartObjectComponent, SmartObjectRuntime, SmartSlotSpec, SmartSlotState},
    storage::{Component, PagedColumn, PAGE_ROWS},
    world::{EntityAllocator, PendingEnter, World, WorldSnapshot, COMPONENT_NAMES},
    EntityId, RevisionId,
};

/// Slots in a [`SnapshotBaselineRing`].
pub const BASELINE_RING_SLOTS: usize = 32;
const MAGIC: [u8; 4] = *b"SWD1";
const VERSION: u8 = 1;

const F_BASELINE: u8 = 1;
const F_DOC: u8 = 1 << 1;
const F_ALLOC: u8 = 1 << 2;
const F_KEYS: u8 = 1 << 3;
const F_OVERLAPS: u8 = 1 << 4;
const F_PENDING: u8 = 1 << 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u8),
    TrailingBytes(usize),
    InvalidValue(&'static str),
    /// The delta needs a baseline but none was given.
    BaselineMissing,
    /// The given baseline is not the one the delta was encoded against.
    BaselineMismatch {
        expected: u64,
        found: u64,
    },
    /// A full snapshot must carry the scene document.
    DocMissing,
    DocInvalid(String),
    UnknownColumn(u8),
    /// The rebuilt world does not hash to the target.
    HashMismatch {
        expected: u64,
        found: u64,
    },
}

// ------------------------------------------------------------------ codec

/// Little-endian byte reader.
pub struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DeltaError> {
        let end = self.pos.checked_add(n).ok_or(DeltaError::Truncated)?;
        let s = self.bytes.get(self.pos..end).ok_or(DeltaError::Truncated)?;
        self.pos = end;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], DeltaError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }
    /// Length prefix, bounded by the bytes left so corrupt input cannot
    /// trigger a huge allocation.
    fn len(&mut self) -> Result<usize, DeltaError> {
        let n = u32::get(self)? as usize;
        if n > self.remaining() {
            return Err(DeltaError::Truncated);
        }
        Ok(n)
    }
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }
}

/// Explicit little-endian binary encoding of one value.
pub trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError>;
}

macro_rules! wire_int {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) { out.extend_from_slice(&self.to_le_bytes()); }
            fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
                Ok(<$t>::from_le_bytes(r.array()?))
            }
        }
    )*};
}
wire_int!(u8, u16, u32, u64, i32, i64);

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        match u8::get(r)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DeltaError::InvalidValue("bool")),
        }
    }
}
impl Wire for f32 {
    fn put(&self, out: &mut Vec<u8>) {
        self.to_bits().put(out);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(f32::from_bits(u32::get(r)?))
    }
}
impl Wire for Vec3 {
    fn put(&self, out: &mut Vec<u8>) {
        self.x.put(out);
        self.y.put(out);
        self.z.put(out);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(Vec3::new(f32::get(r)?, f32::get(r)?, f32::get(r)?))
    }
}
impl Wire for Quat {
    fn put(&self, out: &mut Vec<u8>) {
        self.x.put(out);
        self.y.put(out);
        self.z.put(out);
        self.w.put(out);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(Quat::new(
            f32::get(r)?,
            f32::get(r)?,
            f32::get(r)?,
            f32::get(r)?,
        ))
    }
}
impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        let n = r.len()?;
        core::str::from_utf8(r.take(n)?)
            .map(String::from)
            .map_err(|_| DeltaError::InvalidValue("utf8"))
    }
}
impl Wire for EntityId {
    fn put(&self, out: &mut Vec<u8>) {
        self.to_bits().put(out);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(EntityId::from_bits(u64::get(r)?))
    }
}
impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(v) => {
                out.push(1);
                v.put(out);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        match u8::get(r)? {
            0 => Ok(None),
            1 => Ok(Some(T::get(r)?)),
            _ => Err(DeltaError::InvalidValue("option tag")),
        }
    }
}
impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        for v in self {
            v.put(out);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        let n = r.len()?;
        (0..n).map(|_| T::get(r)).collect()
    }
}
impl<T: Wire + Copy + Default, const N: usize> Wire for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for v in self {
            v.put(out);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        let mut a = [T::default(); N];
        for v in &mut a {
            *v = T::get(r)?;
        }
        Ok(a)
    }
}
impl<A: Wire, B: Wire> Wire for (A, B) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok((A::get(r)?, B::get(r)?))
    }
}

macro_rules! wire_struct {
    ($($ty:ident { $($f:ident),* $(,)? })*) => {$(
        impl Wire for $ty {
            fn put(&self, out: &mut Vec<u8>) { $( self.$f.put(out); )* }
            fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
                Ok(Self { $( $f: Wire::get(r)?, )* })
            }
        }
    )*};
}

wire_struct! {
    NameTag { key, tags }
    Transform3D { pos, rot, scale }
    ParentLink { parent }
    Velocity3D { lin }
    ColliderComponent { shape, solid }
    CharacterComponent { move_speed, jump_speed, gravity, radius, half_height, step_height }
    JumpState { launch_tick, launch_pos, launch_foot_y, apex_foot_y, target, target_top_y, best_horizontal_mm }
    CharacterRuntime { grounded, ground_gap_mm, last_ledge_gap_mm, air_ticks, jump }
    TriggerComponent { half_extents, event_tag }
    UiNodeComponent { node_id, rect_px, z_layer, visible, modal, captures_actions }
    LightComponent { kind, color, intensity, range, shadows }
    MeshComponent { asset, visible }
    BehaviorComponent { behavior_name }
    BehaviorRuntime { last_fired }
    SmartSlotSpec { slot_id, activity_tag, entry_offset_mm, claim_radius_mm, active_ticks,
        required_tag_prefix, blocked_tag_prefix, granted_tag, cue_tag }
    SmartObjectComponent { slots }
    SmartSlotState { claimed_by, expires_tick, enabled }
    SmartObjectRuntime { slots }
}

impl Wire for ColliderShape {
    fn put(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Box { half_extents } => {
                out.push(1);
                half_extents.put(out);
            }
            Self::Capsule {
                radius,
                half_height,
            } => {
                out.push(2);
                radius.put(out);
                half_height.put(out);
            }
            Self::Sphere { radius } => {
                out.push(3);
                radius.put(out);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(match u8::get(r)? {
            1 => Self::Box {
                half_extents: Vec3::get(r)?,
            },
            2 => Self::Capsule {
                radius: f32::get(r)?,
                half_height: f32::get(r)?,
            },
            3 => Self::Sphere {
                radius: f32::get(r)?,
            },
            _ => return Err(DeltaError::InvalidValue("collider shape")),
        })
    }
}

impl Wire for LightKind {
    fn put(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Point => out.push(1),
            Self::Spot { cone_deg } => {
                out.push(2);
                cone_deg.put(out);
            }
            Self::Directional => out.push(3),
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        Ok(match u8::get(r)? {
            1 => Self::Point,
            2 => Self::Spot {
                cone_deg: f32::get(r)?,
            },
            3 => Self::Directional,
            _ => return Err(DeltaError::InvalidValue("light kind")),
        })
    }
}

impl Wire for VarsComponent {
    fn put(&self, out: &mut Vec<u8>) {
        (self.vars.len() as u32).put(out);
        for (k, v) in &self.vars {
            k.put(out);
            v.put(out);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DeltaError> {
        let n = r.len()?;
        let mut vars = BTreeMap::new();
        for _ in 0..n {
            let k = String::get(r)?;
            vars.insert(k, i64::get(r)?);
        }
        Ok(Self { vars })
    }
}

// --------------------------------------------------------------- columns

/// Changed rows of one 64-row page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageDelta {
    pub page: u32,
    /// Rows present in the baseline and absent in the target.
    pub removed: u64,
    /// Rows spawned or mutated; their encodings follow in ascending row order.
    pub upserted: u64,
    pub rows: Vec<u8>,
}

/// Changed pages of one component column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnDelta {
    /// Index into [`COMPONENT_NAMES`].
    pub column: u8,
    pub pages: Vec<PageDelta>,
}

/// Position of a component in [`COMPONENT_NAMES`].
pub fn column_id<T: Component>() -> u8 {
    COMPONENT_NAMES
        .iter()
        .position(|n| *n == T::NAME)
        .unwrap_or(u8::MAX as usize) as u8
}

/// Rows of `target` that differ from `base`, skipping equal pages in `O(1)`.
pub(crate) fn diff_column<T: Component + Wire>(
    target: &PagedColumn<T>,
    base: Option<&PagedColumn<T>>,
) -> Option<ColumnDelta> {
    let n = target
        .page_count()
        .max(base.map_or(0, PagedColumn::page_count));
    let mut pages = Vec::new();
    for p in 0..n {
        let t = target.page(p);
        let b = base.and_then(|c| c.page(p));
        match (t, b) {
            (None, None) => continue,
            (Some(t), Some(b)) if Arc::ptr_eq(t, b) => continue,
            (Some(t), Some(b)) if t.occupied() == b.occupied() && t.digest() == b.digest() => {
                continue
            }
            _ => {}
        }
        let mut d = PageDelta {
            page: p as u32,
            removed: 0,
            upserted: 0,
            rows: Vec::new(),
        };
        for r in 0..PAGE_ROWS {
            let rt = t.and_then(|pg| pg.row(r));
            let rb = b.and_then(|pg| pg.row(r));
            match (rt, rb) {
                (None, Some(_)) => d.removed |= 1 << r,
                (Some(v), rb) if rb != Some(v) => {
                    d.upserted |= 1 << r;
                    v.put(&mut d.rows);
                }
                _ => {}
            }
        }
        if d.removed | d.upserted != 0 {
            pages.push(d);
        }
    }
    (!pages.is_empty()).then(|| ColumnDelta {
        column: column_id::<T>(),
        pages,
    })
}

/// Applies one column delta and commits the column.
pub(crate) fn apply_column<T: Component + Wire>(
    col: &mut PagedColumn<T>,
    d: &ColumnDelta,
) -> Result<(), DeltaError> {
    for p in &d.pages {
        let base = p.page as usize * PAGE_ROWS;
        let mut bits = p.removed;
        while bits != 0 {
            let r = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            col.remove((base + r) as u32);
        }
        let mut rd = Reader::new(&p.rows);
        let mut bits = p.upserted;
        while bits != 0 {
            let r = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            col.insert((base + r) as u32, T::get(&mut rd)?);
        }
        if rd.remaining() != 0 {
            return Err(DeltaError::TrailingBytes(rd.remaining()));
        }
    }
    col.commit();
    Ok(())
}

// ----------------------------------------------------------------- delta

/// Allocator state: generation and liveness per slot index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocDelta {
    pub generations: Vec<u32>,
    pub alive: Vec<bool>,
}

/// Target world state encoded against an optional baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSnapshotDelta {
    /// `(tick, state_hash)` of the baseline, `None` for a full snapshot.
    pub baseline: Option<(u64, u64)>,
    pub tick: u64,
    pub revision: u64,
    pub seed: u64,
    pub next_input_seq: u64,
    pub doc_digest: u64,
    pub target_hash: u64,
    /// Canonical scene JSON when the document differs from the baseline.
    pub doc_json: Option<String>,
    pub alloc: Option<AllocDelta>,
    pub keys: Option<Vec<(String, EntityId)>>,
    pub overlaps: Option<Vec<(EntityId, EntityId)>>,
    pub pending: Option<Vec<(EntityId, EntityId)>>,
    pub columns: Vec<ColumnDelta>,
}

fn changed<T: PartialEq>(target: &Arc<T>, base: Option<&Arc<T>>) -> bool {
    base.is_none_or(|b| !Arc::ptr_eq(target, b) && **target != **b)
}

impl WorldSnapshotDelta {
    /// Encodes `target` against `baseline` (`None`: full snapshot).
    pub fn between(baseline: Option<&WorldSnapshot>, target: &WorldSnapshot) -> Self {
        let t = &target.world;
        let b = baseline.map(|s| &s.world);
        let doc_json = b
            .is_none_or(|b| b.doc_digest != t.doc_digest)
            .then(|| t.doc.to_canonical_json());
        let alloc_changed = b.is_none_or(|b| {
            !Arc::ptr_eq(&t.alloc, &b.alloc)
                && (t.alloc.digest != b.alloc.digest
                    || t.alloc.generations.len() != b.alloc.generations.len())
        });
        let alloc = alloc_changed.then(|| AllocDelta {
            generations: t.alloc.generations.clone(),
            alive: t.alloc.alive.clone(),
        });
        let keys = changed(&t.keys, b.map(|b| &b.keys))
            .then(|| t.keys.iter().map(|(k, e)| (k.clone(), *e)).collect());
        let overlaps = changed(&t.overlaps, b.map(|b| &b.overlaps))
            .then(|| t.overlaps.iter().copied().collect());
        let pending = changed(&t.pending, b.map(|b| &b.pending))
            .then(|| t.pending.iter().map(|p| (p.trigger, p.other)).collect());
        let mut columns = Vec::new();
        t.cols.delta_from(b.map(|b| &b.cols), &mut columns);
        Self {
            baseline: baseline.map(|s| (s.tick(), s.state_hash())),
            tick: t.tick,
            revision: t.revision.0,
            seed: t.seed,
            next_input_seq: t.next_input_seq,
            doc_digest: t.doc_digest,
            target_hash: target.hash,
            doc_json,
            alloc,
            keys,
            overlaps,
            pending,
            columns,
        }
    }

    /// Number of spawned, mutated or removed rows carried.
    pub fn row_count(&self) -> u32 {
        self.columns
            .iter()
            .flat_map(|c| &c.pages)
            .map(|p| (p.removed | p.upserted).count_ones())
            .sum()
    }

    /// Number of changed pages carried.
    pub fn page_count(&self) -> usize {
        self.columns.iter().map(|c| c.pages.len()).sum()
    }

    pub fn encode_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        let mut flags = 0u8;
        for (bit, on) in [
            (F_BASELINE, self.baseline.is_some()),
            (F_DOC, self.doc_json.is_some()),
            (F_ALLOC, self.alloc.is_some()),
            (F_KEYS, self.keys.is_some()),
            (F_OVERLAPS, self.overlaps.is_some()),
            (F_PENDING, self.pending.is_some()),
        ] {
            if on {
                flags |= bit;
            }
        }
        out.push(flags);
        if let Some((tick, hash)) = self.baseline {
            tick.put(&mut out);
            hash.put(&mut out);
        }
        for v in [
            self.tick,
            self.revision,
            self.seed,
            self.next_input_seq,
            self.doc_digest,
            self.target_hash,
        ] {
            v.put(&mut out);
        }
        if let Some(doc) = &self.doc_json {
            doc.put(&mut out);
        }
        if let Some(a) = &self.alloc {
            a.generations.put(&mut out);
            (a.alive.len() as u32).put(&mut out);
            for chunk in a.alive.chunks(8) {
                let byte = chunk
                    .iter()
                    .enumerate()
                    .fold(0u8, |m, (i, &on)| m | ((on as u8) << i));
                out.push(byte);
            }
        }
        if let Some(k) = &self.keys {
            k.put(&mut out);
        }
        if let Some(o) = &self.overlaps {
            o.put(&mut out);
        }
        if let Some(p) = &self.pending {
            p.put(&mut out);
        }
        (self.columns.len() as u8).put(&mut out);
        for c in &self.columns {
            c.column.put(&mut out);
            (c.pages.len() as u32).put(&mut out);
            for p in &c.pages {
                p.page.put(&mut out);
                p.removed.put(&mut out);
                p.upserted.put(&mut out);
                (p.rows.len() as u32).put(&mut out);
                out.extend_from_slice(&p.rows);
            }
        }
        out
    }

    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, DeltaError> {
        let mut r = Reader::new(bytes);
        if r.take(4)? != MAGIC {
            return Err(DeltaError::BadMagic);
        }
        let version = u8::get(&mut r)?;
        if version != VERSION {
            return Err(DeltaError::UnsupportedVersion(version));
        }
        let flags = u8::get(&mut r)?;
        let has = |bit: u8| flags & bit != 0;
        let baseline = if has(F_BASELINE) {
            Some((u64::get(&mut r)?, u64::get(&mut r)?))
        } else {
            None
        };
        let tick = u64::get(&mut r)?;
        let revision = u64::get(&mut r)?;
        let seed = u64::get(&mut r)?;
        let next_input_seq = u64::get(&mut r)?;
        let doc_digest = u64::get(&mut r)?;
        let target_hash = u64::get(&mut r)?;
        let doc_json = if has(F_DOC) {
            Some(String::get(&mut r)?)
        } else {
            None
        };
        let alloc = if has(F_ALLOC) {
            let generations = Vec::<u32>::get(&mut r)?;
            let n = u32::get(&mut r)? as usize;
            if n != generations.len() {
                return Err(DeltaError::InvalidValue("allocator length"));
            }
            let packed = r.take(n.div_ceil(8))?;
            let alive = (0..n)
                .map(|i| packed[i / 8] & (1 << (i % 8)) != 0)
                .collect();
            Some(AllocDelta { generations, alive })
        } else {
            None
        };
        let keys = if has(F_KEYS) {
            Some(Wire::get(&mut r)?)
        } else {
            None
        };
        let overlaps = if has(F_OVERLAPS) {
            Some(Wire::get(&mut r)?)
        } else {
            None
        };
        let pending = if has(F_PENDING) {
            Some(Wire::get(&mut r)?)
        } else {
            None
        };
        let ncols = u8::get(&mut r)?;
        let mut columns = Vec::with_capacity(ncols as usize);
        for _ in 0..ncols {
            let column = u8::get(&mut r)?;
            let npages = r.len()?;
            let mut pages = Vec::new();
            for _ in 0..npages {
                let page = u32::get(&mut r)?;
                let removed = u64::get(&mut r)?;
                let upserted = u64::get(&mut r)?;
                if removed & upserted != 0 {
                    return Err(DeltaError::InvalidValue("row both removed and upserted"));
                }
                let n = r.len()?;
                pages.push(PageDelta {
                    page,
                    removed,
                    upserted,
                    rows: r.take(n)?.to_vec(),
                });
            }
            columns.push(ColumnDelta { column, pages });
        }
        if r.remaining() != 0 {
            return Err(DeltaError::TrailingBytes(r.remaining()));
        }
        Ok(Self {
            baseline,
            tick,
            revision,
            seed,
            next_input_seq,
            doc_digest,
            target_hash,
            doc_json,
            alloc,
            keys,
            overlaps,
            pending,
            columns,
        })
    }

    /// Rebuilds the target snapshot. Fails unless the rebuilt world hashes to
    /// the target hash.
    pub fn apply_to(&self, baseline: Option<&WorldSnapshot>) -> Result<WorldSnapshot, DeltaError> {
        let mut w = match (self.baseline, baseline) {
            (Some((_, expected)), Some(b)) => {
                if b.state_hash() != expected {
                    return Err(DeltaError::BaselineMismatch {
                        expected,
                        found: b.state_hash(),
                    });
                }
                b.to_world()
            }
            (Some(_), None) => return Err(DeltaError::BaselineMissing),
            // A full snapshot ignores any baseline offered.
            (None, _) => empty_world(),
        };
        if let Some(json) = &self.doc_json {
            let doc: SceneDoc =
                serde_json::from_str(json).map_err(|e| DeltaError::DocInvalid(e.to_string()))?;
            if doc.digest() != self.doc_digest {
                return Err(DeltaError::DocInvalid("document digest mismatch".into()));
            }
            let programs = validate_doc(&doc)
                .map_err(|e| DeltaError::DocInvalid(alloc::format!("{} scene errors", e.len())))?;
            w.doc = Arc::new(doc);
            w.programs = Arc::new(programs);
        } else if self.baseline.is_none() {
            return Err(DeltaError::DocMissing);
        }
        w.doc_digest = self.doc_digest;
        w.tick = self.tick;
        w.revision = RevisionId(self.revision);
        w.seed = self.seed;
        w.next_input_seq = self.next_input_seq;
        if let Some(a) = &self.alloc {
            if a.generations.len() != a.alive.len() {
                return Err(DeltaError::InvalidValue("allocator length"));
            }
            let free: BTreeSet<u32> = (0..a.alive.len() as u32)
                .filter(|i| !a.alive[*i as usize])
                .collect();
            let mut alloc = EntityAllocator {
                generations: a.generations.clone(),
                alive: a.alive.clone(),
                live: a.alive.iter().filter(|x| **x).count() as u32,
                free,
                digest: 0,
            };
            alloc.refresh();
            w.alloc = Arc::new(alloc);
        }
        if let Some(k) = &self.keys {
            w.keys = Arc::new(k.iter().cloned().collect());
        }
        if let Some(o) = &self.overlaps {
            w.overlaps = Arc::new(o.iter().copied().collect());
        }
        if let Some(p) = &self.pending {
            w.pending = Arc::new(
                p.iter()
                    .map(|&(trigger, other)| PendingEnter { trigger, other })
                    .collect(),
            );
        }
        for c in &self.columns {
            w.cols.delta_apply(c)?;
        }
        let found = w.state_hash();
        if found != self.target_hash {
            return Err(DeltaError::HashMismatch {
                expected: self.target_hash,
                found,
            });
        }
        Ok(WorldSnapshot {
            world: w,
            hash: found,
        })
    }
}

fn empty_world() -> World {
    World {
        tick: 0,
        revision: RevisionId(0),
        seed: 0,
        next_input_seq: 0,
        alloc: Arc::new(EntityAllocator::default()),
        keys: Arc::new(BTreeMap::new()),
        doc: Arc::new(SceneDoc::new("")),
        doc_digest: 0,
        programs: Arc::new(BTreeMap::new()),
        overlaps: Arc::new(BTreeSet::new()),
        pending: Arc::new(Vec::new()),
        cols: Default::default(),
        body_intents: Default::default(),
    }
}

// ------------------------------------------------------------------ ring

/// Last 32 snapshots, slot `tick & 31`.
#[derive(Clone, Debug)]
pub struct SnapshotBaselineRing {
    slots: [Option<(u64, WorldSnapshot)>; BASELINE_RING_SLOTS],
}

impl Default for SnapshotBaselineRing {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotBaselineRing {
    pub fn new() -> Self {
        Self {
            slots: core::array::from_fn(|_| None),
        }
    }

    fn slot(tick: u64) -> usize {
        (tick & (BASELINE_RING_SLOTS as u64 - 1)) as usize
    }

    /// Stores a snapshot under its own tick, evicting `tick - 32`.
    pub fn push(&mut self, snapshot: WorldSnapshot) {
        let tick = snapshot.tick();
        self.slots[Self::slot(tick)] = Some((tick, snapshot));
    }

    /// Snapshot of exactly `tick`, if still retained.
    pub fn get(&self, tick: u64) -> Option<&WorldSnapshot> {
        match &self.slots[Self::slot(tick)] {
            Some((t, s)) if *t == tick => Some(s),
            _ => None,
        }
    }

    /// Delta of `target` against the acknowledged tick, or a full snapshot
    /// when that baseline has left the ring.
    pub fn delta_for(&self, acked_tick: Option<u64>, target: &WorldSnapshot) -> WorldSnapshotDelta {
        WorldSnapshotDelta::between(acked_tick.and_then(|t| self.get(t)), target)
    }

    /// Retained ticks in ascending order.
    pub fn ticks(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.slots.iter().flatten().map(|(t, _)| *t).collect();
        v.sort_unstable();
        v
    }
}

impl World {
    /// Snapshot rebuilt from an encoded delta (see [`WorldSnapshotDelta`]).
    pub fn from_delta_bytes(
        bytes: &[u8],
        baseline: Option<&WorldSnapshot>,
    ) -> Result<World, DeltaError> {
        Ok(WorldSnapshotDelta::decode_bytes(bytes)?
            .apply_to(baseline)?
            .to_world())
    }
}
