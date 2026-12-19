//! Tick inputs, the external decision seam, terminal input fates and the ledger.

use alloc::{collections::VecDeque, string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_core::{ActionEdge, DetHasher};

use crate::{
    behavior::GuardCode,
    scene::SceneEdit,
    storage::{Component, FieldDelta, FieldValue},
    EntityId,
};

/// Per-entity locomotion and action intent admitted into a world tick.
///
/// `move_xz`, `aim_yaw_pitch`, and `buttons` remain latched across ticks until
/// replaced. `jump` is a one-tick edge cleared on every Admit step unless
/// re-asserted in `TickInputs`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyIntent {
    /// Desired planar velocity `[vx, vz]` in `m/s`; remains latched until replaced.
    pub move_xz: [f32; 2],
    /// Aim orientation `[yaw, pitch]` in radians; remains latched until replaced.
    pub aim_yaw_pitch: [f32; 2],
    /// One-tick jump edge; cleared on each Admit step unless re-asserted.
    pub jump: bool,
    /// Action button bitmask; remains latched until replaced.
    pub buttons: u16,
}

impl FieldValue for BodyIntent {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_f32(self.move_xz[0]);
        h.write_f32(self.move_xz[1]);
        h.write_f32(self.aim_yaw_pitch[0]);
        h.write_f32(self.aim_yaw_pitch[1]);
        h.write_u64(u64::from(self.jump));
        h.write_u64(u64::from(self.buttons));
    }

    fn all_finite(&self) -> bool {
        self.move_xz[0].is_finite()
            && self.move_xz[1].is_finite()
            && self.aim_yaw_pitch[0].is_finite()
            && self.aim_yaw_pitch[1].is_finite()
    }
}

impl Component for BodyIntent {
    const NAME: &'static str = "body_intent";
    const AUTHORED: bool = false;

    fn hash_into(&self, h: &mut DetHasher) {
        self.hash_field(h);
    }

    fn first_nonfinite(&self) -> Option<&'static str> {
        (!self.all_finite()).then_some("move_xz")
    }

    fn diff_fields(&self, other: &Self, out: &mut Vec<FieldDelta>) {
        if self != other {
            out.push(FieldDelta {
                field: String::from("intent"),
                left: alloc::format!("{self:?}"),
                right: alloc::format!("{other:?}"),
            });
        }
    }
}

/// Minimum length in bytes for a compact binary [`ExternalEvent`] payload.
pub const MIN_COMPACT_PAYLOAD_LEN: usize = 8;
/// Maximum length in bytes for a compact binary [`ExternalEvent`] payload.
pub const MAX_COMPACT_PAYLOAD_LEN: usize = 16;

/// A recorded external decision, for example the output of an in-game AI
/// model. The host produces it outside the step; the tape records it inside
/// [`TickInputs`], so a replay never calls a model (`INV-21`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalEvent {
    pub channel: String,
    /// Entity key; `None` delivers to every matching rule.
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub payload_i64: i64,
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payload_bytes: Vec<u8>,
}

impl ExternalEvent {
    /// Attaches a compact binary payload of `8..=16` bytes, returning `None` if
    /// the slice length is outside `[MIN_COMPACT_PAYLOAD_LEN, MAX_COMPACT_PAYLOAD_LEN]`.
    pub fn with_compact_payload(mut self, bytes: &[u8]) -> Option<Self> {
        if !(MIN_COMPACT_PAYLOAD_LEN..=MAX_COMPACT_PAYLOAD_LEN).contains(&bytes.len()) {
            return None;
        }
        self.payload_bytes = Vec::from(bytes);
        Some(self)
    }

    /// Returns the compact binary payload if its length is within `8..=16` bytes.
    pub fn compact_payload(&self) -> Option<&[u8]> {
        if (MIN_COMPACT_PAYLOAD_LEN..=MAX_COMPACT_PAYLOAD_LEN).contains(&self.payload_bytes.len()) {
            Some(&self.payload_bytes)
        } else {
            None
        }
    }
}

/// Everything that enters a world during one tick.
#[derive(Clone, Debug, Default)]
pub struct TickInputs {
    /// Move axes: right (x), up (y), forward (z).
    pub axes: [f32; 3],
    /// Action transitions in capture order.
    pub edges: Vec<ActionEdge>,
    /// Ascending by channel, then capture order.
    pub external: Vec<ExternalEvent>,
    /// Scene edits due this tick, in revision order. The only path by which a
    /// scene edit reaches a world (`INV-13`).
    pub edits: Vec<SceneEdit>,
    /// Per-entity body intents admitted in ascending `EntityId` order.
    pub body_intents: Vec<(EntityId, BodyIntent)>,
}

impl TickInputs {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_axes(mut self, axes: [f32; 3]) -> Self {
        self.axes = axes;
        self
    }
    pub fn with_body_intent(mut self, entity: EntityId, intent: BodyIntent) -> Self {
        self.body_intents.push((entity, intent));
        self
    }
    pub fn press(mut self, action: u16) -> Self {
        self.edges.push(ActionEdge {
            action,
            pressed: true,
        });
        self
    }
    pub fn release(mut self, action: u16) -> Self {
        self.edges.push(ActionEdge {
            action,
            pressed: false,
        });
        self
    }
    pub fn event(mut self, event: ExternalEvent) -> Self {
        self.external.push(event);
        self
    }
    pub fn edit(mut self, edit: SceneEdit) -> Self {
        self.edits.push(edit);
        self
    }
}

/// Exactly one terminal outcome per captured input (`INV-16`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InputFate {
    Unhandled,
    ConsumedByUi {
        ui_entity: EntityId,
        layer: i32,
    },
    ConsumedByGameplay {
        entity: EntityId,
        handler_idx: u16,
    },
    /// `margin_mm` is signed in the guard's unit; below 0 fails by its
    /// absolute value (`INV-18`).
    RejectedByGuard {
        entity: EntityId,
        guard_code: GuardCode,
        margin_mm: i32,
    },
}

/// Handler index reported for the built-in character jump handler.
pub const BUILTIN_CHARACTER_HANDLER: u16 = 0xFFFF;

impl InputFate {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Unhandled => "unhandled",
            Self::ConsumedByUi { .. } => "consumed_by_ui",
            Self::ConsumedByGameplay { .. } => "consumed_by_gameplay",
            Self::RejectedByGuard { .. } => "rejected_by_guard",
        }
    }

    pub fn entity(&self) -> Option<EntityId> {
        match *self {
            Self::Unhandled => None,
            Self::ConsumedByUi { ui_entity, .. } => Some(ui_entity),
            Self::ConsumedByGameplay { entity, .. } | Self::RejectedByGuard { entity, .. } => {
                Some(entity)
            }
        }
    }

    /// Packs into 12 bytes:
    /// `[0]` kind, `[1..4]` entity index (u24 LE), `[4..7]` generation
    /// (u24 LE), `[7]` guard code, `[8..12]` argument (i32 LE: UI layer,
    /// handler index or margin).
    pub fn to_bytes(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        let (kind, entity, code, arg): (u8, EntityId, u8, i32) = match *self {
            Self::Unhandled => (0, EntityId::default(), 0, 0),
            Self::ConsumedByUi { ui_entity, layer } => (1, ui_entity, 0, layer),
            Self::ConsumedByGameplay {
                entity,
                handler_idx,
            } => (2, entity, 0, handler_idx as i32),
            Self::RejectedByGuard {
                entity,
                guard_code,
                margin_mm,
            } => (3, entity, guard_code as u8, margin_mm),
        };
        debug_assert!(
            entity.index() <= EntityId::MAX_INDEX
                && entity.generation() <= EntityId::GENERATION_MASK
        );
        out[0] = kind;
        out[1..4].copy_from_slice(&entity.index().to_le_bytes()[..3]);
        out[4..7].copy_from_slice(&entity.generation().to_le_bytes()[..3]);
        out[7] = code;
        out[8..12].copy_from_slice(&arg.to_le_bytes());
        out
    }

    /// Inverse of [`InputFate::to_bytes`]; `None` for an invalid record.
    pub fn from_bytes(b: [u8; 12]) -> Option<Self> {
        let index = u32::from_le_bytes([b[1], b[2], b[3], 0]);
        let generation = u32::from_le_bytes([b[4], b[5], b[6], 0]);
        let entity = EntityId::new(index, generation);
        let arg = i32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        Some(match b[0] {
            0 => Self::Unhandled,
            1 => Self::ConsumedByUi {
                ui_entity: entity,
                layer: arg,
            },
            2 => Self::ConsumedByGameplay {
                entity,
                handler_idx: u16::try_from(arg).ok()?,
            },
            3 => Self::RejectedByGuard {
                entity,
                guard_code: GuardCode::from_u8(b[7])?,
                margin_mm: arg,
            },
            _ => return None,
        })
    }
}

/// One resolved input.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FateRecord {
    pub tick: u64,
    pub seq: u64,
    pub action: u16,
    pub pressed: bool,
    pub fate: InputFate,
}

/// Packed ledger row: 8 B tick, 8 B seq, 2 B action, 1 B edge, 12 B fate.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LedgerEntry {
    pub tick: u64,
    pub seq: u64,
    pub action: u16,
    pub pressed: bool,
    pub packed: [u8; 12],
}

impl LedgerEntry {
    pub fn record(&self) -> FateRecord {
        FateRecord {
            tick: self.tick,
            seq: self.seq,
            action: self.action,
            pressed: self.pressed,
            fate: InputFate::from_bytes(self.packed).unwrap_or(InputFate::Unhandled),
        }
    }
}

/// Bounded ring of terminal fates. Deterministic output, never part of
/// `state_hash` (`INV-19`).
#[derive(Clone, Debug)]
pub struct InputFateLedger {
    capacity: usize,
    entries: VecDeque<LedgerEntry>,
    dropped: u64,
}

impl Default for InputFateLedger {
    fn default() -> Self {
        Self::new(4096)
    }
}

impl InputFateLedger {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
            dropped: 0,
        }
    }

    pub fn push(&mut self, rec: &FateRecord) {
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
            self.dropped += 1;
        }
        self.entries.push_back(LedgerEntry {
            tick: rec.tick,
            seq: rec.seq,
            action: rec.action,
            pressed: rec.pressed,
            packed: rec.fate.to_bytes(),
        });
    }

    pub fn extend(&mut self, recs: &[FateRecord]) {
        recs.iter().for_each(|r| self.push(r));
    }

    /// Drops records after `tick` (rollback to a restored state).
    pub fn truncate_after(&mut self, tick: u64) {
        while self.entries.back().is_some_and(|e| e.tick > tick) {
            self.entries.pop_back();
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    pub fn oldest_tick(&self) -> Option<u64> {
        self.entries.front().map(|e| e.tick)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = FateRecord> + '_ {
        self.entries.iter().map(LedgerEntry::record)
    }

    pub fn fates_at(&self, tick: u64) -> impl Iterator<Item = FateRecord> + '_ {
        self.iter().filter(move |r| r.tick == tick)
    }

    pub fn since(&self, tick: u64) -> impl Iterator<Item = FateRecord> + '_ {
        self.iter().filter(move |r| r.tick > tick)
    }

    pub fn fate_of(&self, seq: u64) -> Option<FateRecord> {
        self.iter().find(|r| r.seq == seq)
    }
}
