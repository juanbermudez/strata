//! `World`: entity allocator, component columns, the six-phase step, state
//! hash, snapshots and structural diffs.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use strata_core::{DetHasher, Quat, Vec3};

use crate::{
    behavior::{BehaviorProgram, EdgeKind},
    components::*,
    delta::{ColumnDelta, DeltaError},
    diff_blame::TickWriterTrace,
    input::{BodyIntent, FateRecord, InputFate, TickInputs, BUILTIN_CHARACTER_HANDLER},
    motion::JumpTrace,
    scene::{
        validate_doc, EntityRecord, LightKindDoc, ProgramTable, SceneDoc, SceneEdit, SceneError,
        ShapeKind,
    },
    smart_object::{SmartObjectComponent, SmartObjectRuntime, SmartSlotState},
    storage::{str_digest, CommitStats, FieldDivergence, PagedColumn},
    tags::CueRecord,
    vm::{Accepted, Cause, RuleFiring, Scratch},
    Component, EntityId, RevisionId, Stamp,
};

pub const SCHEDULE_VERSION: u32 = 1;
pub const TICK_HZ: u32 = 60;
pub const DT: f32 = 1.0 / TICK_HZ as f32;
const HASH_DOMAIN: u64 = 0x5354_5241_5441_0001;

/// Step phases in execution order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Phase {
    Admit = 0,
    Route = 1,
    Behavior = 2,
    Motion = 3,
    Commit = 4,
}

impl Phase {
    pub const ALL: [Phase; 5] = [
        Phase::Admit,
        Phase::Route,
        Phase::Behavior,
        Phase::Motion,
        Phase::Commit,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::Admit => "admit",
            Self::Route => "route",
            Self::Behavior => "behavior",
            Self::Motion => "motion",
            Self::Commit => "commit",
        }
    }
}

/// Controls whether `World::step_with_hash_mode` folds `state_hash` every tick.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum HashMode {
    #[default]
    EveryTick,
    EndOnly,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct EntityAllocator {
    pub(crate) generations: Vec<u32>,
    pub(crate) alive: Vec<bool>,
    pub(crate) free: BTreeSet<u32>,
    pub(crate) live: u32,
    pub(crate) digest: u64,
}

impl EntityAllocator {
    fn alloc(&mut self) -> Option<EntityId> {
        let index = match self.free.pop_first() {
            Some(i) => i,
            None => {
                let i = self.generations.len() as u32;
                if i > EntityId::MAX_INDEX {
                    return None;
                }
                self.generations.push(0);
                self.alive.push(false);
                i
            }
        };
        self.alive[index as usize] = true;
        self.live += 1;
        self.refresh();
        Some(EntityId::new(index, self.generations[index as usize]))
    }

    fn free(&mut self, e: EntityId) {
        let i = e.index() as usize;
        if self.alive.get(i) == Some(&true) && self.generations[i] == e.generation() {
            self.alive[i] = false;
            self.generations[i] = (self.generations[i] + 1) & EntityId::GENERATION_MASK;
            self.free.insert(e.index());
            self.live -= 1;
            self.refresh();
        }
    }

    fn get(&self, index: u32) -> Option<EntityId> {
        let i = index as usize;
        (self.alive.get(i) == Some(&true)).then(|| EntityId::new(index, self.generations[i]))
    }

    pub(crate) fn refresh(&mut self) {
        let mut h = DetHasher::new();
        h.write_u64(self.generations.len() as u64);
        h.write_u64(self.live as u64);
        for (i, g) in self.generations.iter().enumerate() {
            if self.alive[i] {
                h.write_u64(i as u64);
                h.write_u64(*g as u64);
            }
        }
        self.digest = h.finish();
    }
}

/// Typed access to one column of [`Columns`].
pub trait ColumnAccess<T> {
    fn col(&self) -> &PagedColumn<T>;
    fn col_mut(&mut self) -> &mut PagedColumn<T>;
}

macro_rules! aligned_row {
    (parent, $worlds:expr, $location:expr, $values:expr, $out:expr) => {
        diff_reference_row(
            $location,
            $values,
            $out,
            ParentLink::NAME,
            "parent",
            |(a, b), l, r| (a.entity_ref(l.parent), b.entity_ref(r.parent)),
            $worlds,
        )
    };
    (character_rt, $worlds:expr, $location:expr, $values:expr, $out:expr) => {
        diff_character_runtime($worlds, $location, $values, $out)
    };
    (smart_object_rt, $worlds:expr, $location:expr, $values:expr, $out:expr) => {
        diff_reference_row(
            $location,
            $values,
            $out,
            SmartObjectRuntime::NAME,
            "slots",
            |(a, b), l, r| (slot_refs(a, l), slot_refs(b, r)),
            $worlds,
        )
    };
    ($field:ident, $worlds:expr, $location:expr, $values:expr, $out:expr) => {
        diff_aligned_row($location, $values, $out)
    };
}

macro_rules! columns {
    ($($field:ident : $ty:ty),* $(,)?) => {
        /// One column per built-in component, in canonical component order.
        #[derive(Clone, Debug, Default)]
        pub struct Columns { $(pub(crate) $field: PagedColumn<$ty>,)* }

        $(impl ColumnAccess<$ty> for Columns {
            fn col(&self) -> &PagedColumn<$ty> { &self.$field }
            fn col_mut(&mut self) -> &mut PagedColumn<$ty> { &mut self.$field }
        })*

        /// Component names in canonical order.
        pub const COMPONENT_NAMES: &[&str] = &[$(<$ty as Component>::NAME,)*];

        impl Columns {
            fn remove_entity(&mut self, index: u32) { $( self.$field.remove(index); )* }
            pub(crate) fn commit(&mut self) -> CommitStats {
                let mut s = CommitStats::default();
                $( let c = self.$field.commit(); s.changed_pages += c.changed_pages; s.restored_pages += c.restored_pages; )*
                s
            }
            fn is_clean(&self) -> bool { true $( && self.$field.is_clean() )* }
            fn fold_hash(&self, h: &mut DetHasher) {
                $( h.write_u64(str_digest(<$ty as Component>::NAME)); self.$field.fold_hash(h); )*
            }
            fn first_nonfinite(&self) -> Option<(u32, &'static str, &'static str)> {
                $( if let Some((i, f)) = self.$field.first_nonfinite() { return Some((i, <$ty as Component>::NAME, f)); } )*
                None
            }
            fn names_at(&self, index: u32) -> Vec<&'static str> {
                let mut v = Vec::new();
                $( if self.$field.contains(index) { v.push(<$ty as Component>::NAME); } )*
                v
            }
            fn page_count(&self) -> usize { 0 $( + self.$field.page_count() )* }
            fn shared_pages(&self, other: &Self) -> usize { 0 $( + self.$field.shared_pages(&other.$field) )* }
            fn diff(&self, other: &Self, entity: &dyn Fn(u32) -> (Option<EntityId>, Option<String>), out: &mut Vec<FieldDivergence>) {
                $( self.$field.diff(&other.$field, |i, l, r| {
                    let (e, k) = entity(i);
                    FieldDivergence::rows::<$ty>(e, k, l, r, out);
                }); )*
            }
            fn diff_aligned(
                &self,
                other: &Self,
                pairs: &[(EntityId, EntityId, Option<&str>)],
                worlds: (&World, &World),
                out: &mut Vec<FieldDivergence>,
            ) {
                $( for &(a, b, key) in pairs {
                    aligned_row!(
                        $field,
                        worlds,
                        (a, key),
                        (self.$field.get(a.index()), other.$field.get(b.index())),
                        out
                    );
                } )*
            }
            /// Changed pages of every column relative to `base`.
            pub(crate) fn delta_from(&self, base: Option<&Self>, out: &mut Vec<ColumnDelta>) {
                $( if let Some(d) = crate::delta::diff_column(&self.$field, base.map(|b| &b.$field)) { out.push(d); } )*
            }
            /// Applies and commits one column delta.
            pub(crate) fn delta_apply(&mut self, d: &ColumnDelta) -> Result<(), DeltaError> {
                $( if d.column == crate::delta::column_id::<$ty>() { return crate::delta::apply_column(&mut self.$field, d); } )*
                Err(DeltaError::UnknownColumn(d.column))
            }
        }
    };
}

columns! {
    name: NameTag,
    transform: Transform3D,
    parent: ParentLink,
    velocity: Velocity3D,
    collider: ColliderComponent,
    character: CharacterComponent,
    character_rt: CharacterRuntime,
    trigger: TriggerComponent,
    ui: UiNodeComponent,
    light: LightComponent,
    mesh: MeshComponent,
    behavior: BehaviorComponent,
    behavior_rt: BehaviorRuntime,
    vars: VarsComponent,
    smart_object: SmartObjectComponent,
    smart_object_rt: SmartObjectRuntime,
}

/// Trigger entry discovered at tick T, delivered to behaviors at tick T + 1.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PendingEnter {
    pub trigger: EntityId,
    pub other: EntityId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TriggerEnter {
    pub tick: u64,
    pub trigger: EntityId,
    pub other: EntityId,
    pub event_tag: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedEvent {
    pub tick: u64,
    pub source: EntityId,
    pub channel: String,
    pub payload: i64,
}

/// Non-fatal runtime findings. `strata-observe` maps each to a `RUN_*` code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunFault {
    FellOutOfBounds { entity: EntityId },
    UiNodeMissing { entity: EntityId, node: String },
    BehaviorMissing { entity: EntityId, behavior: String },
    CharacterMissing { entity: EntityId },
}

impl RunFault {
    pub fn entity(&self) -> EntityId {
        match self {
            Self::FellOutOfBounds { entity }
            | Self::UiNodeMissing { entity, .. }
            | Self::BehaviorMissing { entity, .. }
            | Self::CharacterMissing { entity } => *entity,
        }
    }
}

/// A fault that aborts the tick. The world is left unchanged (`INV-07`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepFault {
    NonFinite {
        entity: EntityId,
        component: &'static str,
        field: &'static str,
    },
    StalePatch {
        edit_from: RevisionId,
        world: RevisionId,
    },
    EntityCapacity,
}

/// Deterministic work-unit counters for one tick. Never hashed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickProfile {
    pub tick: u64,
    pub phase_units: [u32; 5],
    /// Units per entity, ascending `EntityId`.
    pub entity_units: Vec<(EntityId, u32)>,
    pub dirty_pages: u32,
}

#[derive(Clone, Debug, Default)]
pub struct TickReport {
    /// Input tick processed by this step; the world is at `tick + 1` after it.
    pub tick: u64,
    pub revision: RevisionId,
    pub state_hash: u64,
    pub fates: Vec<FateRecord>,
    pub jumps: Vec<JumpTrace>,
    pub trigger_enters: Vec<TriggerEnter>,
    pub emitted: Vec<EmittedEvent>,
    pub firings: Vec<RuleFiring>,
    pub faults: Vec<RunFault>,
    /// Presentation cues in emission order. Never hashed.
    pub cues: Vec<CueRecord>,
    pub profile: TickProfile,
}

/// The deterministic simulation state.
///
/// Cloning is `O(pages)` pointer bumps. There is no public `&mut` component
/// access (`INV-06`); state changes only through [`World::step`].
#[derive(Clone, Debug)]
pub struct World {
    pub(crate) tick: u64,
    pub(crate) revision: RevisionId,
    pub(crate) seed: u64,
    pub(crate) next_input_seq: u64,
    pub(crate) alloc: Arc<EntityAllocator>,
    pub(crate) keys: Arc<BTreeMap<String, EntityId>>,
    pub(crate) doc: Arc<SceneDoc>,
    pub(crate) doc_digest: u64,
    pub(crate) programs: Arc<ProgramTable>,
    pub(crate) overlaps: Arc<BTreeSet<(EntityId, EntityId)>>,
    pub(crate) pending: Arc<Vec<PendingEnter>>,
    pub(crate) cols: Columns,
    pub(crate) body_intents: PagedColumn<crate::input::BodyIntent>,
}

/// Immutable world state. Clone and restore cost `O(pages)`.
#[derive(Clone, Debug)]
pub struct WorldSnapshot {
    pub(crate) world: World,
    pub(crate) hash: u64,
}

const _: fn() = || {
    fn ok<T: Send + Sync>() {}
    ok::<WorldSnapshot>();
};

impl WorldSnapshot {
    pub fn stamp(&self) -> Stamp {
        Stamp {
            revision: self.world.revision,
            tick: self.world.tick,
            state_hash: self.hash,
        }
    }
    pub fn tick(&self) -> u64 {
        self.world.tick
    }
    pub fn state_hash(&self) -> u64 {
        self.hash
    }
    pub fn world(&self) -> &World {
        &self.world
    }
    /// A runnable world equal to the snapshot.
    pub fn to_world(&self) -> World {
        self.world.clone()
    }
}

impl AsRef<World> for World {
    fn as_ref(&self) -> &World {
        self
    }
}
impl AsRef<World> for WorldSnapshot {
    fn as_ref(&self) -> &World {
        &self.world
    }
}

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}

impl World {
    /// Validates the document, compiles behaviors and spawns entities in
    /// ascending key order.
    pub fn from_scene(doc: &SceneDoc) -> Result<World, Vec<SceneError>> {
        let programs = validate_doc(doc)?;
        Ok(Self::instantiate(
            Arc::new(doc.clone()),
            Arc::new(programs),
            RevisionId(0),
        ))
    }

    /// World at the head of a revision history.
    pub fn from_history(history: &crate::scene::RevisionHistory) -> World {
        let e = history.entry(history.head()).expect("head exists");
        Self::instantiate(e.doc.clone(), e.programs.clone(), e.rev)
    }

    /// Builds two fresh worlds, sharing candidate pages whose starting rows match.
    pub fn pair_from_histories(
        base: &crate::scene::RevisionHistory,
        candidate: &crate::scene::RevisionHistory,
    ) -> (Self, Self) {
        let base = Self::from_history(base);
        let entry = candidate.entry(candidate.head()).expect("head exists");
        let mut next = base.clone();
        next.seed = entry.doc.seed;
        next.revision = entry.rev;
        next.doc = entry.doc.clone();
        next.doc_digest = entry.digest;
        next.programs = entry.programs.clone();
        if !base.keys.keys().eq(next.doc.entities.keys()) {
            let mut alloc = EntityAllocator::default();
            next.keys = Arc::new(
                next.doc
                    .entities
                    .keys()
                    .filter_map(|key| alloc.alloc().map(|entity| (key.clone(), entity)))
                    .collect(),
            );
            next.alloc = Arc::new(alloc);

            for entity in base.entities() {
                if next.entity_at(entity.index()).is_none() {
                    next.cols.remove_entity(entity.index());
                }
            }
        }
        let actions_changed = base.doc.actions != next.doc.actions;
        for (key, &entity) in next.keys.clone().iter() {
            let index = entity.index();
            let record = &entry.doc.entities[key];
            let same_slot = base.entity_by_key(key) == Some(entity);
            let same_program = record.components.behavior.as_ref().is_none_or(|name| {
                base.program(name).map(|p| p.digest) == next.program(name).map(|p| p.digest)
            });
            if !same_slot
                || base.doc.entities.get(key) != Some(record)
                || !same_program
                || (actions_changed && record.components.ui.is_some())
            {
                next.cols.remove_entity(index);
                next.cols.name.insert(
                    index,
                    NameTag {
                        key: key.clone(),
                        tags: Vec::new(),
                    },
                );
                next.write_record(
                    entity,
                    None,
                    record,
                    &entry.doc,
                    &entry.programs,
                    actions_changed,
                );
            }
            let parent = record.parent.as_ref().and_then(|p| next.entity_by_key(p));
            if next.cols.parent.get(index).map(|p| p.parent) != parent {
                if let Some(parent) = parent {
                    next.cols.parent.insert(index, ParentLink { parent });
                } else {
                    next.cols.parent.remove(index);
                }
            }
        }
        next.cols.commit();
        (base, next)
    }

    fn instantiate(doc: Arc<SceneDoc>, programs: Arc<ProgramTable>, rev: RevisionId) -> World {
        let edit = SceneEdit::initial(doc.clone(), programs);
        let mut w = World {
            tick: 0,
            revision: RevisionId(0),
            seed: doc.seed,
            next_input_seq: 0,
            alloc: Arc::new(EntityAllocator::default()),
            keys: Arc::new(BTreeMap::new()),
            doc_digest: 0,
            doc,
            programs: Arc::new(ProgramTable::new()),
            overlaps: Arc::new(BTreeSet::new()),
            pending: Arc::new(Vec::new()),
            cols: Columns::default(),
            body_intents: PagedColumn::default(),
        };
        w.apply_edit(&edit);
        w.revision = rev;
        w.cols.commit();
        w
    }

    /// Replaces the simulation seed (only before the first tick is meaningful).
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }
    pub fn revision(&self) -> RevisionId {
        self.revision
    }
    pub fn seed(&self) -> u64 {
        self.seed
    }
    pub fn doc(&self) -> &Arc<SceneDoc> {
        &self.doc
    }
    pub fn doc_digest(&self) -> u64 {
        self.doc_digest
    }
    pub fn programs(&self) -> &Arc<ProgramTable> {
        &self.programs
    }
    pub fn program(&self, name: &str) -> Option<&Arc<BehaviorProgram>> {
        self.programs.get(name)
    }
    pub fn stamp(&self) -> Stamp {
        Stamp {
            revision: self.revision,
            tick: self.tick,
            state_hash: self.state_hash(),
        }
    }
    pub fn action_id(&self, name: &str) -> Option<u16> {
        self.doc.action_id(name)
    }
    pub fn action_name(&self, id: u16) -> Option<&str> {
        self.doc.actions.get(id as usize).map(String::as_str)
    }
    pub fn entity_by_key(&self, key: &str) -> Option<EntityId> {
        self.keys.get(key).copied()
    }
    pub fn key_of(&self, e: EntityId) -> Option<&str> {
        self.is_alive(e)
            .then(|| self.cols.name.get(e.index()).map(|n| n.key.as_str()))?
    }
    pub fn is_alive(&self, e: EntityId) -> bool {
        self.alloc.get(e.index()) == Some(e)
    }
    pub fn entity_at(&self, index: u32) -> Option<EntityId> {
        self.alloc.get(index)
    }
    pub fn entity_count(&self) -> u32 {
        self.alloc.live
    }
    /// Live entities in ascending order.
    pub fn entities(&self) -> impl Iterator<Item = EntityId> + '_ {
        (0..self.alloc.generations.len() as u32).filter_map(|i| self.alloc.get(i))
    }
    pub fn get<T: Component>(&self, e: EntityId) -> Option<&T>
    where
        Columns: ColumnAccess<T>,
    {
        if !self.is_alive(e) {
            return None;
        }
        ColumnAccess::<T>::col(&self.cols).get(e.index())
    }
    pub fn column<T: Component>(&self) -> &PagedColumn<T>
    where
        Columns: ColumnAccess<T>,
    {
        ColumnAccess::<T>::col(&self.cols)
    }
    pub fn body_intents(&self) -> &PagedColumn<crate::input::BodyIntent> {
        &self.body_intents
    }
    pub fn get_body_intent(&self, e: EntityId) -> Option<&crate::input::BodyIntent> {
        if !self.is_alive(e) {
            return None;
        }
        self.body_intents.get(e.index())
    }
    /// Names of the components an entity holds, canonical order.
    pub fn component_names(&self, e: EntityId) -> Vec<&'static str> {
        if self.is_alive(e) {
            self.cols.names_at(e.index())
        } else {
            Vec::new()
        }
    }
    /// Total allocated pages over all columns.
    pub fn page_count(&self) -> usize {
        self.cols.page_count()
    }
    /// Pages pointer-shared with another world (snapshot sharing metric).
    pub fn shared_pages(&self, other: &World) -> usize {
        self.cols.shared_pages(&other.cols)
    }

    /// Folds cached page digests and header words. Cost `O(pages)`.
    pub fn state_hash(&self) -> u64 {
        debug_assert!(self.cols.is_clean());
        let mut h = DetHasher::new();
        h.write_u64(HASH_DOMAIN);
        h.write_u64(SCHEDULE_VERSION as u64);
        h.write_u64(self.doc_digest);
        h.write_u64(self.revision.0);
        h.write_u64(self.tick);
        h.write_u64(self.seed);
        h.write_u64(self.next_input_seq);
        h.write_u64(self.alloc.digest);
        self.cols.fold_hash(&mut h);
        if self.body_intents.iter().next().is_some() {
            self.body_intents.fold_hash(&mut h);
        }
        h.write_u64(self.overlaps.len() as u64);
        for (a, b) in self.overlaps.iter() {
            h.write_u64(a.to_bits());
            h.write_u64(b.to_bits());
        }
        h.write_u64(self.pending.len() as u64);
        for p in self.pending.iter() {
            h.write_u64(p.trigger.to_bits());
            h.write_u64(p.other.to_bits());
        }
        h.finish()
    }

    pub fn snapshot(&self) -> WorldSnapshot {
        WorldSnapshot {
            world: self.clone(),
            hash: self.state_hash(),
        }
    }

    /// Restores exactly (`INV-09`).
    pub fn restore(&mut self, snapshot: &WorldSnapshot) {
        *self = snapshot.world.clone();
    }

    fn spawn(&mut self, key: &str) -> Option<EntityId> {
        let e = Arc::make_mut(&mut self.alloc).alloc()?;
        Arc::make_mut(&mut self.keys).insert(key.into(), e);
        self.cols.name.insert(
            e.index(),
            NameTag {
                key: key.into(),
                tags: Vec::new(),
            },
        );
        Some(e)
    }

    pub(crate) fn despawn_now(&mut self, e: EntityId) {
        if !self.is_alive(e) {
            return;
        }
        if let Some(n) = self.cols.name.get(e.index()) {
            let key = n.key.clone();
            Arc::make_mut(&mut self.keys).remove(&key);
        }
        self.cols.remove_entity(e.index());
        self.body_intents.remove(e.index());
        Arc::make_mut(&mut self.alloc).free(e);
        if self.overlaps.iter().any(|(a, b)| *a == e || *b == e) {
            Arc::make_mut(&mut self.overlaps).retain(|(a, b)| *a != e && *b != e);
        }
    }

    /// Reconciles the world with an edit. Unchanged entities keep their
    /// `EntityId` and every row (`INV-15`); changed entities get only their
    /// changed authored components rewritten, keeping runtime state.
    pub(crate) fn apply_edit(&mut self, edit: &SceneEdit) -> u32 {
        let (prev, next) = (edit.prev.clone(), edit.doc.clone());
        let actions_changed = prev.actions != next.actions;
        let mut units = 0;
        for key in prev.entities.keys() {
            if !next.entities.contains_key(key) {
                if let Some(e) = self.entity_by_key(key) {
                    self.despawn_now(e);
                    units += 1;
                }
            }
        }
        let mut relink = Vec::new();
        for (key, rec) in &next.entities {
            let existing = if prev.entities.contains_key(key) {
                self.entity_by_key(key)
            } else {
                None
            };
            let (e, old) = match existing {
                Some(e) => (e, prev.entities.get(key)),
                None => match self.spawn(key) {
                    Some(e) => (e, None),
                    None => continue,
                },
            };
            let behavior_changed = rec.components.behavior.as_ref().is_some_and(|b| {
                edit.programs.get(b).map(|p| p.digest) != self.programs.get(b).map(|p| p.digest)
            });
            if old != Some(rec)
                || (actions_changed && rec.components.ui.is_some())
                || behavior_changed
            {
                self.write_record(e, old, rec, &next, &edit.programs, actions_changed);
                relink.push((e, rec.parent.clone()));
                units += 1;
            }
        }
        for (e, parent) in relink {
            match parent.and_then(|p| self.entity_by_key(&p)) {
                Some(p) => {
                    self.cols.parent.insert(e.index(), ParentLink { parent: p });
                }
                None => {
                    self.cols.parent.remove(e.index());
                }
            }
        }
        self.programs = edit.programs.clone();
        self.doc = next;
        self.doc_digest = edit.digest;
        self.revision = edit.to;
        units
    }

    fn write_record(
        &mut self,
        e: EntityId,
        old: Option<&EntityRecord>,
        rec: &EntityRecord,
        doc: &SceneDoc,
        programs: &ProgramTable,
        actions_changed: bool,
    ) {
        let i = e.index();
        let oc = old.map(|o| &o.components);
        let c = &rec.components;
        macro_rules! changed {
            ($f:ident) => {
                oc.map(|o| &o.$f) != Some(&c.$f)
            };
        }
        if old.map(|o| &o.tags) != Some(&rec.tags) {
            if let Some(n) = self.cols.name.get_mut(i) {
                n.tags = rec.tags.clone();
            }
        }
        if changed!(transform) {
            match &c.transform {
                Some(t) => {
                    let q = Quat::new(t.rot[0], t.rot[1], t.rot[2], t.rot[3]);
                    self.cols.transform.insert(
                        i,
                        Transform3D {
                            pos: v3(t.pos),
                            rot: q,
                            scale: v3(t.scale),
                        },
                    );
                }
                None => {
                    self.cols.transform.remove(i);
                }
            }
        }
        if changed!(collider) {
            match &c.collider {
                Some(col) => {
                    let shape = match col.shape {
                        ShapeKind::Box => ColliderShape::Box {
                            half_extents: v3(col.half_extents),
                        },
                        ShapeKind::Capsule => ColliderShape::Capsule {
                            radius: col.radius,
                            half_height: col.half_height,
                        },
                        ShapeKind::Sphere => ColliderShape::Sphere { radius: col.radius },
                    };
                    self.cols.collider.insert(
                        i,
                        ColliderComponent {
                            shape,
                            solid: col.solid,
                        },
                    );
                }
                None => {
                    self.cols.collider.remove(i);
                }
            }
        }
        if changed!(character) {
            match &c.character {
                Some(ch) => {
                    self.cols.character.insert(
                        i,
                        CharacterComponent {
                            move_speed: ch.move_speed,
                            jump_speed: ch.jump_speed,
                            gravity: ch.gravity,
                            radius: ch.radius,
                            half_height: ch.half_height,
                            step_height: ch.step_height,
                        },
                    );
                    if !self.cols.character_rt.contains(i) {
                        self.cols
                            .character_rt
                            .insert(i, CharacterRuntime::default());
                    }
                    if !self.cols.velocity.contains(i) {
                        self.cols.velocity.insert(i, Velocity3D::default());
                    }
                }
                None => {
                    self.cols.character.remove(i);
                    self.cols.character_rt.remove(i);
                    self.cols.velocity.remove(i);
                }
            }
        }
        if changed!(trigger) {
            match &c.trigger {
                Some(t) => {
                    self.cols.trigger.insert(
                        i,
                        TriggerComponent {
                            half_extents: v3(t.half_extents),
                            event_tag: t.event_tag.clone(),
                        },
                    );
                }
                None => {
                    self.cols.trigger.remove(i);
                }
            }
        }
        if changed!(ui) || actions_changed {
            match &c.ui {
                Some(u) => {
                    let mask = u
                        .captures
                        .iter()
                        .filter_map(|a| doc.action_id(a))
                        .filter(|id| *id < 64)
                        .fold(0u64, |m, id| m | (1u64 << id));
                    self.cols.ui.insert(
                        i,
                        UiNodeComponent {
                            node_id: u.node_id.clone(),
                            rect_px: u.rect_px,
                            z_layer: u.z_layer,
                            visible: u.visible,
                            modal: u.modal,
                            captures_actions: mask,
                        },
                    );
                }
                None => {
                    self.cols.ui.remove(i);
                }
            }
        }
        if changed!(light) {
            match &c.light {
                Some(l) => {
                    let kind = match l.kind {
                        LightKindDoc::Point => LightKind::Point,
                        LightKindDoc::Spot => LightKind::Spot {
                            cone_deg: l.cone_deg,
                        },
                        LightKindDoc::Directional => LightKind::Directional,
                    };
                    self.cols.light.insert(
                        i,
                        LightComponent {
                            kind,
                            color: v3(l.color),
                            intensity: l.intensity,
                            range: l.range,
                            shadows: l.shadows,
                        },
                    );
                }
                None => {
                    self.cols.light.remove(i);
                }
            }
        }
        if changed!(mesh) {
            match &c.mesh {
                Some(m) => {
                    self.cols.mesh.insert(
                        i,
                        MeshComponent {
                            asset: m.asset.clone(),
                            visible: m.visible,
                        },
                    );
                }
                None => {
                    self.cols.mesh.remove(i);
                }
            }
        }
        if changed!(smart_object) {
            match &c.smart_object {
                Some(so) => {
                    self.cols.smart_object.insert(i, so.clone());
                    let mut rt = self
                        .cols
                        .smart_object_rt
                        .get(i)
                        .cloned()
                        .unwrap_or_default();
                    if rt.slots.len() != so.slots.len() || !self.cols.smart_object_rt.contains(i) {
                        rt.slots.resize(so.slots.len(), SmartSlotState::default());
                        self.cols.smart_object_rt.insert(i, rt);
                    }
                }
                None => {
                    self.cols.smart_object.remove(i);
                    self.cols.smart_object_rt.remove(i);
                }
            }
        }
        if changed!(vars) {
            if let Some(vars) = &c.vars {
                let mut cur = self.cols.vars.get(i).cloned().unwrap_or_default();
                for (k, v) in vars {
                    cur.vars.insert(k.clone(), *v);
                }
                self.cols.vars.insert(i, cur);
            }
        }
        match &c.behavior {
            Some(name) => {
                let program = programs.get(name);
                let rules = program.map_or(0, |p| p.rules.len());
                self.cols.behavior.insert(
                    i,
                    BehaviorComponent {
                        behavior_name: name.clone(),
                    },
                );
                let mut rt = self.cols.behavior_rt.get(i).cloned().unwrap_or_default();
                if rt.last_fired.len() != rules {
                    rt.last_fired.resize(rules, -1);
                    self.cols.behavior_rt.insert(i, rt);
                } else if !self.cols.behavior_rt.contains(i) {
                    self.cols.behavior_rt.insert(i, rt);
                }
                if let Some(p) = program {
                    if !p.initial_vars.is_empty() {
                        let mut cur = self.cols.vars.get(i).cloned().unwrap_or_default();
                        let before = cur.clone();
                        for (k, v) in &p.initial_vars {
                            cur.vars.entry(k.clone()).or_insert(*v);
                        }
                        if cur != before || !self.cols.vars.contains(i) {
                            self.cols.vars.insert(i, cur);
                        }
                    }
                }
            }
            None => {
                self.cols.behavior.remove(i);
                self.cols.behavior_rt.remove(i);
            }
        }
    }

    /// Advances one tick. On a fault the world is left exactly as before the
    /// call (`INV-07`) and no column holds dirty pages afterwards (`INV-08`).
    pub fn step(&mut self, inputs: &TickInputs) -> Result<TickReport, StepFault> {
        self.step_with_hash_mode(inputs, HashMode::EveryTick)
    }

    /// Advances one tick, optionally deferring `state_hash` folding until end of run.
    pub fn step_with_hash_mode(
        &mut self,
        inputs: &TickInputs,
        hash_mode: HashMode,
    ) -> Result<TickReport, StepFault> {
        self.step_traced(inputs, hash_mode, None)
    }

    pub(crate) fn step_traced(
        &mut self,
        inputs: &TickInputs,
        hash_mode: HashMode,
        trace: Option<&mut TickWriterTrace>,
    ) -> Result<TickReport, StepFault> {
        let backup = self.clone();
        match self.step_inner(inputs, hash_mode, trace) {
            Ok(r) => Ok(r),
            Err(f) => {
                *self = backup;
                Err(f)
            }
        }
    }

    fn step_inner(
        &mut self,
        inputs: &TickInputs,
        hash_mode: HashMode,
        mut trace: Option<&mut TickWriterTrace>,
    ) -> Result<TickReport, StepFault> {
        let t = self.tick;
        let mut report = TickReport {
            tick: t,
            ..TickReport::default()
        };
        let mut scratch = Scratch::default();

        for edit in &inputs.edits {
            if edit.from != self.revision {
                return Err(StepFault::StalePatch {
                    edit_from: edit.from,
                    world: self.revision,
                });
            }
            scratch.units[Phase::Admit as usize] += 1 + self.apply_edit(edit);
            if let Some(trace) = &mut trace {
                trace.scene_edit(self);
            }
        }
        let mut captures = Vec::with_capacity(inputs.edges.len());
        for edge in &inputs.edges {
            captures.push((self.next_input_seq, *edge));
            self.next_input_seq += 1;
        }
        scratch.units[Phase::Admit as usize] += captures.len() as u32;
        let jump_reset: Vec<u32> = self
            .body_intents
            .iter()
            .filter_map(|(idx, intent)| intent.jump.then_some(idx))
            .collect();
        for idx in jump_reset {
            if let Some(intent) = self.body_intents.get_mut(idx) {
                intent.jump = false;
            }
        }
        if !inputs.body_intents.is_empty() {
            let mut sorted = inputs.body_intents.clone();
            sorted.sort_by_key(|(e, _)| *e);
            for (entity, intent) in sorted {
                if self.is_alive(entity) {
                    self.body_intents.insert(entity.index(), intent);
                    scratch.units[Phase::Admit as usize] += 1;
                }
            }
        }

        let ui_order = self.ui_order();
        let modal_active = ui_order
            .iter()
            .any(|&(e, _)| self.cols.ui.get(e.index()).is_some_and(|u| u.modal));
        scratch.axes = if modal_active { [0.0; 3] } else { inputs.axes };
        let mut accepted = Vec::new();
        for (seq, edge) in captures {
            let fate = self.route(
                seq,
                edge.action,
                edge.pressed,
                &ui_order,
                &mut accepted,
                &mut scratch,
            );
            report.fates.push(FateRecord {
                tick: t,
                seq,
                action: edge.action,
                pressed: edge.pressed,
                fate,
            });
        }

        if let Some(trace) = &mut trace {
            trace.admit_inputs(self, &report.fates);
        }
        self.release_expired_smart_slots(&mut scratch);
        let pending = core::mem::take(Arc::make_mut(&mut self.pending));
        self.run_behaviors(
            inputs,
            &accepted,
            &pending,
            &mut scratch,
            trace.as_deref_mut(),
        );
        if let Some(trace) = &mut trace {
            trace.before_motion(self);
        }

        self.run_motion(&mut scratch, &mut report);
        if let Some(trace) = &mut trace {
            trace.motion(self);
        }

        for e in core::mem::take(&mut scratch.despawn) {
            self.despawn_now(e);
            scratch.units[Phase::Commit as usize] += 1;
        }
        if let Some((index, component, field)) = self.cols.first_nonfinite() {
            let entity = self.entity_at(index).unwrap_or_default();
            return Err(StepFault::NonFinite {
                entity,
                component,
                field,
            });
        }
        if let Some((index, field)) = self.body_intents.first_nonfinite() {
            let entity = self.entity_at(index).unwrap_or_default();
            return Err(StepFault::NonFinite {
                entity,
                component: "body_intent",
                field,
            });
        }
        let mut stats = self.cols.commit();
        let intent_stats = self.body_intents.commit();
        stats.changed_pages += intent_stats.changed_pages;
        stats.restored_pages += intent_stats.restored_pages;
        scratch.units[Phase::Commit as usize] += stats.changed_pages;
        self.tick += 1;

        report.revision = self.revision;
        report.state_hash = match hash_mode {
            HashMode::EveryTick => self.state_hash(),
            HashMode::EndOnly => 0,
        };
        report.emitted = core::mem::take(&mut scratch.emitted);
        report.faults = core::mem::take(&mut scratch.faults);
        report.firings = core::mem::take(&mut scratch.firings);
        report.cues = core::mem::take(&mut scratch.cues);
        report.profile = TickProfile {
            tick: t,
            phase_units: scratch.units,
            entity_units: scratch.entity_units.into_iter().collect(),
            dirty_pages: stats.changed_pages,
        };
        Ok(report)
    }

    /// Visible UI nodes, topmost first: `z_layer` descending, then `EntityId`.
    pub fn ui_order(&self) -> Vec<(EntityId, i32)> {
        let mut v: Vec<(EntityId, i32)> = self
            .cols
            .ui
            .iter()
            .filter(|(_, u)| u.visible)
            .filter_map(|(i, u)| self.entity_at(i).map(|e| (e, u.z_layer)))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        v
    }

    fn route(
        &self,
        seq: u64,
        action: u16,
        pressed: bool,
        ui_order: &[(EntityId, i32)],
        accepted: &mut Vec<Accepted>,
        scratch: &mut Scratch,
    ) -> InputFate {
        let edge = if pressed {
            EdgeKind::Press
        } else {
            EdgeKind::Release
        };
        scratch.units[Phase::Route as usize] += 1;
        for &(e, layer) in ui_order {
            scratch.units[Phase::Route as usize] += 1;
            let Some(ui) = self.cols.ui.get(e.index()) else {
                continue;
            };
            let rules: Vec<usize> = self
                .program_of(e)
                .map(|p| p.action_rules(action, edge).collect())
                .unwrap_or_default();
            let captures = action < 64 && ui.captures_actions & (1u64 << action) != 0;
            if !rules.is_empty() || captures {
                for r in rules {
                    accepted.push(Accepted {
                        entity: e,
                        rule: Some(r),
                        seq,
                        guards_checked: false,
                    });
                }
                return InputFate::ConsumedByUi {
                    ui_entity: e,
                    layer,
                };
            }
            if ui.modal {
                return InputFate::ConsumedByUi {
                    ui_entity: e,
                    layer,
                };
            }
        }
        let mut candidates: Vec<u32> = self
            .cols
            .behavior
            .iter()
            .map(|(i, _)| i)
            .chain(self.cols.character.iter().map(|(i, _)| i))
            .filter(|i| !self.cols.ui.contains(*i))
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        let mut first_reject = None;
        for i in candidates {
            let Some(e) = self.entity_at(i) else { continue };
            if let Some(program) = self.program_of(e) {
                for r in program.action_rules(action, edge) {
                    scratch.units[Phase::Route as usize] += 1;
                    match self.eval_guards(e, program, r, scratch) {
                        Ok(()) => {
                            accepted.push(Accepted {
                                entity: e,
                                rule: Some(r),
                                seq,
                                guards_checked: true,
                            });
                            return InputFate::ConsumedByGameplay {
                                entity: e,
                                handler_idx: r as u16,
                            };
                        }
                        Err((guard_code, margin_mm)) => {
                            first_reject.get_or_insert(InputFate::RejectedByGuard {
                                entity: e,
                                guard_code,
                                margin_mm,
                            });
                        }
                    }
                }
            } else if !self.cols.behavior.contains(i)
                && self.cols.character.contains(i)
                && pressed
                && self.action_name(action) == Some("jump")
            {
                scratch.units[Phase::Route as usize] += 1;
                match self.grounded_margin(e, 0) {
                    Ok(()) => {
                        accepted.push(Accepted {
                            entity: e,
                            rule: None,
                            seq,
                            guards_checked: true,
                        });
                        return InputFate::ConsumedByGameplay {
                            entity: e,
                            handler_idx: BUILTIN_CHARACTER_HANDLER,
                        };
                    }
                    Err(margin_mm) => {
                        first_reject.get_or_insert(InputFate::RejectedByGuard {
                            entity: e,
                            guard_code: crate::behavior::GuardCode::Grounded,
                            margin_mm,
                        });
                    }
                }
            }
        }
        first_reject.unwrap_or(InputFate::Unhandled)
    }

    pub(crate) fn program_of(&self, e: EntityId) -> Option<&Arc<BehaviorProgram>> {
        let b = self.cols.behavior.get(e.index())?;
        self.programs.get(&b.behavior_name)
    }

    fn run_behaviors(
        &mut self,
        inputs: &TickInputs,
        accepted: &[Accepted],
        pending: &[PendingEnter],
        scratch: &mut Scratch,
        mut trace: Option<&mut TickWriterTrace>,
    ) {
        let t = self.tick;
        let bound: Vec<(u32, String)> = self
            .cols
            .behavior
            .iter()
            .map(|(i, b)| (i, b.behavior_name.clone()))
            .collect();
        for (i, name) in bound {
            let Some(e) = self.entity_at(i) else { continue };
            let Some(program) = self.programs.get(&name).cloned() else {
                scratch.faults.push(RunFault::BehaviorMissing {
                    entity: e,
                    behavior: name,
                });
                continue;
            };
            let key = self.key_of(e).map(String::from);
            for (ri, rule) in program.rules.iter().enumerate() {
                if scratch.despawn.contains(&e) {
                    break;
                }
                use crate::behavior::CompiledTrigger as T;
                match &rule.trigger {
                    T::Action { .. } => {
                        for acc in accepted
                            .iter()
                            .filter(|a| a.entity == e && a.rule == Some(ri))
                        {
                            self.fire(
                                e,
                                &program,
                                ri,
                                Cause::Input(acc.seq),
                                !acc.guards_checked,
                                (scratch, trace.as_mut().map(|t| &mut t.vm)),
                            );
                        }
                    }
                    T::TriggerEnter { tag } => {
                        for p in pending.iter().filter(|p| p.trigger == e || p.other == e) {
                            let trig_tag = self
                                .cols
                                .trigger
                                .get(p.trigger.index())
                                .map(|tr| tr.event_tag.as_str());
                            if let Some(tag) = tag {
                                if trig_tag != Some(program.string(*tag)) {
                                    continue;
                                }
                            }
                            let other = if p.trigger == e { p.other } else { p.trigger };
                            self.fire(
                                e,
                                &program,
                                ri,
                                Cause::Enter(other),
                                true,
                                (scratch, trace.as_mut().map(|t| &mut t.vm)),
                            );
                        }
                    }
                    T::Tick { every } => {
                        if t % (*every as u64) == 0 {
                            self.fire(
                                e,
                                &program,
                                ri,
                                Cause::Tick,
                                true,
                                (scratch, trace.as_mut().map(|t| &mut t.vm)),
                            );
                        }
                    }
                    T::External { channel } => {
                        let ch = program.string(*channel);
                        for ev in inputs.external.iter().filter(|ev| {
                            ev.channel == ch
                                && ev
                                    .target
                                    .as_deref()
                                    .is_none_or(|k| Some(k) == key.as_deref())
                        }) {
                            self.fire(
                                e,
                                &program,
                                ri,
                                Cause::External(ev.payload_i64),
                                true,
                                (scratch, trace.as_mut().map(|t| &mut t.vm)),
                            );
                        }
                    }
                }
            }
        }
        for acc in accepted.iter().filter(|a| a.rule.is_none()) {
            scratch.intent(acc.entity).jump = true;
        }
        let axes = scratch.axes;
        let free: Vec<(u32, f32)> = self
            .cols
            .character
            .iter()
            .filter(|(i, _)| !self.cols.behavior.contains(*i) && !self.body_intents.contains(*i))
            .map(|(i, c)| (i, c.move_speed))
            .collect();
        for (i, speed) in free {
            if let Some(e) = self.entity_at(i) {
                scratch.intent(e).movement = [axes[0] * speed, axes[2] * speed];
            }
        }
    }

    /// Structural diff of two worlds (see [`diff_worlds`]).
    pub fn diff(&self, other: &World) -> Vec<FieldDivergence> {
        diff_worlds(self, other)
    }
}

/// Locates every `(entity, component, field)` that differs between two
/// worlds. Matching key maps use page-level comparisons. Different key maps
/// align authored entities by stable key and compare keyless entities by slot.
pub fn diff_worlds(a: impl AsRef<World>, b: impl AsRef<World>) -> Vec<FieldDivergence> {
    let (a, b) = (a.as_ref(), b.as_ref());
    let mut out = Vec::new();
    let mut header = |field: &str, l: String, r: String| {
        if l != r {
            out.push(FieldDivergence {
                entity: None,
                key: None,
                component: "world",
                field: field.into(),
                left: l,
                right: r,
            });
        }
    };
    header("tick", a.tick.to_string(), b.tick.to_string());
    header(
        "revision",
        a.revision.0.to_string(),
        b.revision.0.to_string(),
    );
    header("seed", a.seed.to_string(), b.seed.to_string());
    header(
        "doc_digest",
        format!("{:016x}", a.doc_digest),
        format!("{:016x}", b.doc_digest),
    );
    header(
        "next_input_seq",
        a.next_input_seq.to_string(),
        b.next_input_seq.to_string(),
    );
    header(
        "allocator",
        format!("{:016x}", a.alloc.digest),
        format!("{:016x}", b.alloc.digest),
    );
    if a.keys == b.keys {
        if a.overlaps != b.overlaps {
            header(
                "overlaps",
                format!("{:?}", a.overlaps),
                format!("{:?}", b.overlaps),
            );
        }
        if a.pending != b.pending {
            header(
                "pending",
                format!("{:?}", a.pending),
                format!("{:?}", b.pending),
            );
        }
    } else {
        let (al, bl) = (a.overlap_refs(), b.overlap_refs());
        if al != bl {
            header("overlaps", format!("{al:?}"), format!("{bl:?}"));
        }
        let (al, bl) = (a.pending_refs(), b.pending_refs());
        if al != bl {
            header("pending", format!("{al:?}"), format!("{bl:?}"));
        }
    }
    let entity = |i: u32| {
        let e = a.entity_at(i).or_else(|| b.entity_at(i));
        let k = e
            .and_then(|e| a.key_of(e).or_else(|| b.key_of(e)))
            .map(String::from);
        (e.or(Some(EntityId::new(i, 0))), k)
    };
    if a.keys == b.keys {
        a.cols.diff(&b.cols, &entity, &mut out);
        a.body_intents.diff(&b.body_intents, |index, left, right| {
            diff_body_intent(entity(index), left, right, &mut out);
        });
        return out;
    }

    let mut pairs = Vec::new();
    for key in a
        .keys
        .keys()
        .chain(b.keys.keys().filter(|key| !a.keys.contains_key(*key)))
    {
        let left = a.entity_by_key(key);
        let right = b.entity_by_key(key);
        if let (Some(left), Some(right)) = (left, right) {
            pairs.push((left, right, Some(key.as_str())));
        } else {
            out.push(presence(
                left.or(right),
                Some(key.clone()),
                "entity",
                left.is_some(),
                right.is_some(),
            ));
        }
    }

    let keyless = |world: &World| {
        let keyed: BTreeSet<_> = world.keys.values().copied().collect();
        world
            .entities()
            .filter(|e| !keyed.contains(e))
            .map(|e| (e.index(), e))
            .collect::<BTreeMap<_, _>>()
    };
    let (left, right) = (keyless(a), keyless(b));
    let indices: BTreeSet<_> = left.keys().chain(right.keys()).collect();
    for index in indices {
        match (left.get(index), right.get(index)) {
            (Some(&l), Some(&r)) => pairs.push((l, r, None)),
            (l, r) => out.push(presence(
                l.or(r).copied(),
                None,
                "entity",
                l.is_some(),
                r.is_some(),
            )),
        }
    }

    a.cols.diff_aligned(&b.cols, &pairs, (a, b), &mut out);
    for (left, right, key) in pairs {
        diff_body_intent(
            (Some(left), key.map(String::from)),
            a.get_body_intent(left),
            b.get_body_intent(right),
            &mut out,
        );
    }
    out
}

fn presence(
    entity: Option<EntityId>,
    key: Option<String>,
    component: &'static str,
    left: bool,
    right: bool,
) -> FieldDivergence {
    FieldDivergence {
        entity,
        key,
        component,
        field: "<present>".into(),
        left: left.to_string(),
        right: right.to_string(),
    }
}

fn diff_body_intent(
    (entity, key): (Option<EntityId>, Option<String>),
    left: Option<&BodyIntent>,
    right: Option<&BodyIntent>,
    out: &mut Vec<FieldDivergence>,
) {
    if left == right {
        return;
    }
    if let (Some(left), Some(right)) = (left, right) {
        macro_rules! field {
            ($name:ident) => {
                if left.$name != right.$name {
                    out.push(FieldDivergence {
                        entity,
                        key: key.clone(),
                        component: BodyIntent::NAME,
                        field: stringify!($name).into(),
                        left: format!("{:?}", left.$name),
                        right: format!("{:?}", right.$name),
                    });
                }
            };
        }
        field!(move_xz);
        field!(aim_yaw_pitch);
        field!(jump);
        field!(buttons);
    } else {
        out.push(presence(
            entity,
            key,
            BodyIntent::NAME,
            left.is_some(),
            right.is_some(),
        ));
    }
}

fn diff_aligned_row<T: Component>(
    (entity, key): (EntityId, Option<&str>),
    (left, right): (Option<&T>, Option<&T>),
    out: &mut Vec<FieldDivergence>,
) {
    if left != right {
        FieldDivergence::rows(Some(entity), key.map(String::from), left, right, out);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum EntityRef<'a> {
    Key(&'a str),
    Id(EntityId),
}

impl World {
    fn entity_ref(&self, e: EntityId) -> EntityRef<'_> {
        self.key_of(e).map_or(EntityRef::Id(e), EntityRef::Key)
    }

    fn overlap_refs(&self) -> BTreeSet<(EntityRef<'_>, EntityRef<'_>)> {
        self.overlaps
            .iter()
            .map(|(trigger, other)| (self.entity_ref(*trigger), self.entity_ref(*other)))
            .collect()
    }

    fn pending_refs(&self) -> Vec<(EntityRef<'_>, EntityRef<'_>)> {
        self.pending
            .iter()
            .map(|p| (self.entity_ref(p.trigger), self.entity_ref(p.other)))
            .collect()
    }
}

fn slot_refs<'a>(
    world: &'a World,
    runtime: &SmartObjectRuntime,
) -> Vec<(Option<EntityRef<'a>>, u64, bool)> {
    runtime
        .slots
        .iter()
        .map(|s| {
            (
                s.claimed_by.map(|e| world.entity_ref(e)),
                s.expires_tick,
                s.enabled,
            )
        })
        .collect()
}

fn diff_ref_field(
    (entity, key): (EntityId, Option<&str>),
    component: &'static str,
    field: &str,
    (left, right): (impl core::fmt::Debug, impl core::fmt::Debug),
    out: &mut Vec<FieldDivergence>,
) {
    out.push(FieldDivergence {
        entity: Some(entity),
        key: key.map(String::from),
        component,
        field: field.into(),
        left: format!("{left:?}"),
        right: format!("{right:?}"),
    });
}

fn diff_reference_row<'a, T: Component, R: PartialEq + core::fmt::Debug>(
    location: (EntityId, Option<&str>),
    values: (Option<&T>, Option<&T>),
    out: &mut Vec<FieldDivergence>,
    component: &'static str,
    field: &str,
    refs: impl FnOnce((&'a World, &'a World), &T, &T) -> (R, R),
    worlds: (&'a World, &'a World),
) {
    if let (Some(left), Some(right)) = values {
        let (left, right) = refs(worlds, left, right);
        if left != right {
            diff_ref_field(location, component, field, (left, right), out);
        }
    } else {
        diff_aligned_row(location, values, out);
    }
}

fn diff_character_runtime(
    (a, b): (&World, &World),
    location: (EntityId, Option<&str>),
    values: (Option<&CharacterRuntime>, Option<&CharacterRuntime>),
    out: &mut Vec<FieldDivergence>,
) {
    if let (Some(left), Some(right)) = values {
        let (mut left, mut right) = (*left, *right);
        let jump_ref = |world, mut jump: JumpState| {
            let target = jump
                .target
                .take()
                .map(|target| World::entity_ref(world, target));
            (jump, target)
        };
        let left_jump = left.jump.take().map(|jump| jump_ref(a, jump));
        let right_jump = right.jump.take().map(|jump| jump_ref(b, jump));
        diff_aligned_row(location, (Some(&left), Some(&right)), out);
        if left_jump != right_jump {
            diff_ref_field(
                location,
                CharacterRuntime::NAME,
                "jump",
                (left_jump, right_jump),
                out,
            );
        }
    } else {
        diff_aligned_row(location, values, out);
    }
}

impl World {
    pub(crate) fn grounded_margin(&self, e: EntityId, max_gap_mm: i32) -> Result<(), i32> {
        let Some(rt) = self.cols.character_rt.get(e.index()) else {
            return Err(-1);
        };
        let gap = if rt.grounded {
            0
        } else {
            rt.ground_gap_mm.max(1)
        };
        let margin = max_gap_mm.saturating_sub(gap);
        if rt.grounded || margin >= 0 {
            Ok(())
        } else {
            Err(margin)
        }
    }
}
