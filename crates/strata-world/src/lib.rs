//! Agent-first deterministic world for STRATA.
//!
//! * [`storage`]: 64-row copy-on-write pages with cached digests.
//! * [`World`]: six-phase step (admit, route, behavior, motion, commit),
//!   `state_hash`, `O(pages)` snapshots and [`diff_worlds`].
//! * [`scene`]: `SceneDoc`, seven-op `ScenePatchOp`, `RevisionHistory`.
//! * [`behavior`]: declarative rules compiled to forward-jump bytecode.
//! * [`input`]: routing outcomes as 12-byte `InputFate` records.
//! * [`motion`]: capsule character motion and millimeter `JumpTrace`.
//! * [`replay`]: `ReplayTape` with keyframes, `seek` and segment checks.
//! * [`delta`]: CoW page-digest baseline-delta snapshots and a 32-slot
//!   `SnapshotBaselineRing`.
//! * [`tags`]: hierarchical tag ranges, tag containers and queries, and the
//!   rollback-idempotent `CueDeduplicator`.
//! * [`smart_object`]: declarative interaction stations with deterministic
//!   slot claims.
//! * [`visual_spring`]: client presentation error decay after rollback.
//!
//! `#![no_std] + alloc`; no hash maps; every state-affecting loop runs in
//! ascending `EntityId` order.
#![no_std]
extern crate alloc;

pub mod behavior;
pub mod components;
pub mod delta;
pub mod diff_blame;
pub mod id;
pub mod input;
pub mod motion;
pub mod presentation;
pub mod replay;
pub mod scene;
pub mod smart_object;
pub mod storage;
pub mod tags;
pub mod ui_fate_adapter;
pub mod visual_spring;
mod vm;
pub use vm::{Cause as FiringCause, RuleFiring};
pub mod wetness;
pub mod world;

pub use behavior::{
    compile, ActionDef, BehaviorDef, BehaviorProgram, EdgeKind, GuardCode, GuardDef, RuleDef,
    RuleTrigger,
};
pub use components::*;
pub use delta::{
    ColumnDelta, DeltaError, PageDelta, SnapshotBaselineRing, WorldSnapshotDelta,
    BASELINE_RING_SLOTS,
};
pub use id::{to_mm, EntityId, RevisionId, Stamp};
pub use input::{
    BodyIntent, ExternalEvent, FateRecord, InputFate, InputFateLedger, TickInputs,
    BUILTIN_CHARACTER_HANDLER,
};
pub use motion::JumpTrace;
pub use replay::{Mismatch, ReplayError, ReplayTape, ReplayVerdict, SegmentVerdict};
pub use scene::{
    PatchOutcome, PatchRejection, RevisionHistory, SceneDoc, SceneEdit, SceneError, SceneErrorKind,
    ScenePatchOp,
};
pub use smart_object::{
    SlotClaimFailure, SmartObjectComponent, SmartObjectRuntime, SmartSlotClaim, SmartSlotSpec,
    SmartSlotState,
};
pub use storage::{Component, FieldDelta, FieldDivergence, FieldValue, PagedColumn, PAGE_ROWS};
pub use tags::{
    any_tag_matches, matches_hierarchical_prefix, CueDeduplicator, CuePhase, CueRecord,
    TagContainer, TagQuery, TagRange, TagRegistry,
};
pub use visual_spring::RollbackVisualSpring;
pub use world::{
    diff_worlds, EmittedEvent, HashMode, Phase, RunFault, StepFault, TickProfile, TickReport,
    TriggerEnter, World, WorldSnapshot, COMPONENT_NAMES,
};
