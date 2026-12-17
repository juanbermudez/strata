//! Declarative interaction stations ("smart objects").
//!
//! A station entity carries an authored [`SmartObjectComponent`]: a list of
//! [`SmartSlotSpec`] slots, each offering one hierarchical activity tag (for
//! example `interact.station.repair`) at an entry point near the station.
//! The runtime [`SmartObjectRuntime`] holds one [`SmartSlotState`] per slot.
//!
//! [`World::try_claim_nearest_smart_slot`] claims the nearest free slot whose
//! activity matches a dot-prefix, breaking ties by
//! `(dist_sq_mm2, station EntityId, slot_index)`. `World::step` releases a
//! claim once `tick >= expires_tick`, granting the slot's `granted_tag` to the
//! user and emitting its `cue_tag` cue.

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_core::{DetHasher, Vec3};

use crate::{
    plain_component,
    tags::{any_tag_matches, matches_hierarchical_prefix, CuePhase},
    to_mm,
    vm::Scratch,
    world::World,
    EntityId, FieldValue,
};

fn is_zero3(v: &[i32; 3]) -> bool {
    *v == [0; 3]
}

/// One authored interaction slot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSlotSpec {
    pub slot_id: String,
    /// Hierarchical activity tag, for example `interact.station.repair`.
    pub activity_tag: String,
    /// Entry point relative to the station, rotated by the station rotation.
    #[serde(default, skip_serializing_if = "is_zero3")]
    pub entry_offset_mm: [i32; 3],
    /// A user must stand within this distance of the entry point.
    pub claim_radius_mm: i32,
    /// Claim duration in ticks (0 is treated as 1).
    #[serde(default)]
    pub active_ticks: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_tag_prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_tag_prefix: Option<String>,
    /// Tag added to the user when the claim completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub granted_tag: Option<String>,
    /// Cue emitted on claim (`activated`) and release (`removed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cue_tag: Option<String>,
}

impl FieldValue for SmartSlotSpec {
    fn hash_field(&self, h: &mut DetHasher) {
        self.slot_id.hash_field(h);
        self.activity_tag.hash_field(h);
        self.entry_offset_mm.hash_field(h);
        self.claim_radius_mm.hash_field(h);
        self.active_ticks.hash_field(h);
        self.required_tag_prefix.hash_field(h);
        self.blocked_tag_prefix.hash_field(h);
        self.granted_tag.hash_field(h);
        self.cue_tag.hash_field(h);
    }
}

/// Authored station: its slots in index order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartObjectComponent {
    pub slots: Vec<SmartSlotSpec>,
}
plain_component!(
    SmartObjectComponent,
    "smart_object",
    authored = true,
    [slots]
);

/// Runtime state of one slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SmartSlotState {
    pub claimed_by: Option<EntityId>,
    pub expires_tick: u64,
    pub enabled: bool,
}

impl Default for SmartSlotState {
    fn default() -> Self {
        Self {
            claimed_by: None,
            expires_tick: 0,
            enabled: true,
        }
    }
}

impl FieldValue for SmartSlotState {
    fn hash_field(&self, h: &mut DetHasher) {
        self.claimed_by.hash_field(h);
        self.expires_tick.hash_field(h);
        self.enabled.hash_field(h);
    }
}

/// Runtime slot states, parallel to [`SmartObjectComponent::slots`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmartObjectRuntime {
    pub slots: Vec<SmartSlotState>,
}
plain_component!(
    SmartObjectRuntime,
    "smart_object_runtime",
    authored = false,
    [slots]
);

/// A successful claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmartSlotClaim {
    pub station: EntityId,
    pub slot_index: u16,
    pub slot_id: String,
    pub activity_tag: String,
    pub entry_mm: [i32; 3],
    pub dist_sq_mm2: i64,
    pub expires_tick: u64,
}

/// Why no slot was claimed. Reports the furthest stage any slot reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotClaimFailure {
    UserMissing,
    UserHasNoTransform,
    AlreadyClaiming {
        station: EntityId,
        slot_index: u16,
    },
    /// No slot offers an activity under the prefix.
    NoMatchingActivity,
    /// Every matching slot is disabled or claimed.
    AllOccupied,
    /// Free slots exist but the user's tags fail their requirements.
    TagRequirementUnmet,
    /// Eligible slots exist but none is within its claim radius.
    OutOfRange {
        nearest_dist_sq_mm2: i64,
    },
}

fn add_mm(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [
        a[0].saturating_add(b[0]),
        a[1].saturating_add(b[1]),
        a[2].saturating_add(b[2]),
    ]
}

fn pos_mm(p: Vec3) -> [i32; 3] {
    [to_mm(p.x), to_mm(p.y), to_mm(p.z)]
}

fn dist_sq(a: [i32; 3], b: [i32; 3]) -> i64 {
    (0..3)
        .map(|k| {
            let d = a[k] as i64 - b[k] as i64;
            d * d
        })
        .sum()
}

impl World {
    /// Claims the nearest free slot whose activity matches `activity_prefix`
    /// by dot segments. Ties break by `(dist_sq_mm2, station, slot_index)`.
    ///
    /// Like a scene edit, this is an admission between ticks: the columns are
    /// committed before it returns, so `state_hash` covers the claim.
    pub fn try_claim_nearest_smart_slot(
        &mut self,
        user: EntityId,
        activity_prefix: &str,
    ) -> Result<SmartSlotClaim, SlotClaimFailure> {
        let claim = self.claim_smart_slot(user, activity_prefix)?;
        self.cols.commit();
        Ok(claim)
    }

    /// Station entry point in millimeters.
    pub fn smart_slot_entry_mm(&self, station: EntityId, slot_index: usize) -> Option<[i32; 3]> {
        let i = station.index();
        let t = self.cols.transform.get(i)?;
        let spec = self.cols.smart_object.get(i)?.slots.get(slot_index)?;
        let o = spec.entry_offset_mm;
        let offset = Vec3::new(o[0] as f32, o[1] as f32, o[2] as f32).scale(0.001);
        let rotated = t.rot.rotate_vec3(offset);
        Some(add_mm(pos_mm(t.pos), pos_mm(rotated)))
    }

    /// Selection without mutation.
    pub fn find_nearest_smart_slot(
        &self,
        user: EntityId,
        activity_prefix: &str,
    ) -> Result<SmartSlotClaim, SlotClaimFailure> {
        if !self.is_alive(user) {
            return Err(SlotClaimFailure::UserMissing);
        }
        let Some(user_pos) = self.cols.transform.get(user.index()).map(|t| pos_mm(t.pos)) else {
            return Err(SlotClaimFailure::UserHasNoTransform);
        };
        for (i, rt) in self.cols.smart_object_rt.iter() {
            if let Some(si) = rt.slots.iter().position(|s| s.claimed_by == Some(user)) {
                if let Some(station) = self.entity_at(i) {
                    return Err(SlotClaimFailure::AlreadyClaiming {
                        station,
                        slot_index: si as u16,
                    });
                }
            }
        }
        let no_tags = Vec::new();
        let user_tags = self
            .cols
            .name
            .get(user.index())
            .map_or(&no_tags, |n| &n.tags);
        let mut stage = 0u8;
        let mut nearest = i64::MAX;
        let mut best: Option<SmartSlotClaim> = None;
        for (i, so) in self.cols.smart_object.iter() {
            let Some(station) = self.entity_at(i) else {
                continue;
            };
            let rt = self.cols.smart_object_rt.get(i);
            for (si, spec) in so.slots.iter().enumerate() {
                if !matches_hierarchical_prefix(&spec.activity_tag, activity_prefix) {
                    continue;
                }
                stage = stage.max(1);
                let state = rt
                    .and_then(|r| r.slots.get(si))
                    .copied()
                    .unwrap_or_default();
                if !state.enabled || state.claimed_by.is_some() {
                    continue;
                }
                stage = stage.max(2);
                let required_ok = spec
                    .required_tag_prefix
                    .as_deref()
                    .is_none_or(|p| any_tag_matches(user_tags, p));
                let blocked = spec
                    .blocked_tag_prefix
                    .as_deref()
                    .is_some_and(|p| any_tag_matches(user_tags, p));
                if !required_ok || blocked {
                    continue;
                }
                stage = stage.max(3);
                let Some(entry) = self.smart_slot_entry_mm(station, si) else {
                    continue;
                };
                let d = dist_sq(user_pos, entry);
                let r = spec.claim_radius_mm.max(0) as i64;
                if d > r * r {
                    nearest = nearest.min(d);
                    continue;
                }
                let better = best.as_ref().is_none_or(|b| {
                    (d, station, si as u16) < (b.dist_sq_mm2, b.station, b.slot_index)
                });
                if better {
                    best = Some(SmartSlotClaim {
                        station,
                        slot_index: si as u16,
                        slot_id: spec.slot_id.clone(),
                        activity_tag: spec.activity_tag.clone(),
                        entry_mm: entry,
                        dist_sq_mm2: d,
                        expires_tick: self.tick + spec.active_ticks.max(1) as u64,
                    });
                }
            }
        }
        best.ok_or(match stage {
            0 => SlotClaimFailure::NoMatchingActivity,
            1 => SlotClaimFailure::AllOccupied,
            2 => SlotClaimFailure::TagRequirementUnmet,
            _ => SlotClaimFailure::OutOfRange {
                nearest_dist_sq_mm2: nearest,
            },
        })
    }

    /// Selects and writes a claim without committing.
    pub(crate) fn claim_smart_slot(
        &mut self,
        user: EntityId,
        activity_prefix: &str,
    ) -> Result<SmartSlotClaim, SlotClaimFailure> {
        let claim = self.find_nearest_smart_slot(user, activity_prefix)?;
        let i = claim.station.index();
        let n = self.cols.smart_object.get(i).map_or(0, |s| s.slots.len());
        let mut rt = self
            .cols
            .smart_object_rt
            .get(i)
            .cloned()
            .unwrap_or_default();
        rt.slots.resize(n, SmartSlotState::default());
        rt.slots[claim.slot_index as usize] = SmartSlotState {
            claimed_by: Some(user),
            expires_tick: claim.expires_tick,
            enabled: true,
        };
        self.cols.smart_object_rt.insert(i, rt);
        Ok(claim)
    }

    /// Step hook: releases claims that expired or whose user is gone, grants
    /// `granted_tag` to live users and emits `cue_tag` as a `removed` cue.
    pub(crate) fn release_expired_smart_slots(&mut self, scratch: &mut Scratch) {
        let tick = self.tick;
        let mut due: Vec<(u32, usize, EntityId)> = Vec::new();
        for (i, rt) in self.cols.smart_object_rt.iter() {
            for (si, s) in rt.slots.iter().enumerate() {
                if let Some(user) = s.claimed_by {
                    if tick >= s.expires_tick || !self.is_alive(user) {
                        due.push((i, si, user));
                    }
                }
            }
        }
        for (i, si, user) in due {
            if let Some(rt) = self.cols.smart_object_rt.get_mut(i) {
                rt.slots[si].claimed_by = None;
                rt.slots[si].expires_tick = 0;
            }
            let Some(station) = self.entity_at(i) else {
                continue;
            };
            let spec = self
                .cols
                .smart_object
                .get(i)
                .and_then(|s| s.slots.get(si))
                .cloned()
                .unwrap_or_default();
            let alive = self.is_alive(user);
            if let (true, Some(tag)) = (alive, spec.granted_tag.as_ref()) {
                self.grant_tag(user, tag);
            }
            if let Some(cue) = spec.cue_tag.as_deref() {
                self.push_cue(scratch, station, cue, CuePhase::Removed, 0);
            }
        }
    }

    /// Adds a tag to the entity's `NameTag` unless already present.
    pub(crate) fn grant_tag(&mut self, e: EntityId, tag: &str) {
        let i = e.index();
        if self
            .cols
            .name
            .get(i)
            .is_some_and(|n| !n.tags.iter().any(|t| t == tag))
        {
            if let Some(n) = self.cols.name.get_mut(i) {
                n.tags.push(tag.into());
            }
        }
    }

    /// Removes every exact copy of a tag from the entity's `NameTag`.
    pub(crate) fn revoke_tag(&mut self, e: EntityId, tag: &str) {
        let i = e.index();
        if self
            .cols
            .name
            .get(i)
            .is_some_and(|n| n.tags.iter().any(|t| t == tag))
        {
            if let Some(n) = self.cols.name.get_mut(i) {
                n.tags.retain(|t| t != tag);
            }
        }
    }
}
