//! Token-budgeted deterministic perception.
//!
//! [`extract_perception`] reads a [`World`] and produces the exact context a
//! model sees: one canonical JSON line for the agent itself, then nearby
//! entities sorted by `(distance_mm, EntityId)`, then recent events newest
//! first. Lines are appended whole until `max_context_bytes` would be
//! exceeded, so truncation never splits a record. Every quantity is an
//! integer millimeter or an integer variable, so two runs on any target
//! produce byte-identical context and the same `context_hash`.

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_core::DetHasher;
use strata_world::{to_mm, EntityId, NameTag, Transform3D, VarsComponent, World};

/// Authoring contract of one in-game AI agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MindAgentSpec {
    /// Stable agent identifier, also the coordinator's issue order key.
    pub agent_id: String,
    /// Scene key of the entity the agent embodies.
    pub entity_name: String,
    /// Host routing hint (for example `local_small` or `hosted_large`).
    pub model_tier: String,
    pub perception_radius_m: f32,
    pub max_context_bytes: usize,
    /// Ticks between a committed decision and the next request.
    pub cooldown_ticks: u32,
    /// Ticks a model may take before the utility fallback answers.
    pub deadline_ticks: u32,
    /// Actions the model may choose; anything else is rejected.
    pub allowed_actions: Vec<String>,
}

/// Why a spec cannot drive an agent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecError {
    EmptyAgentId,
    EmptyEntityName,
    /// `deadline_ticks` must be at least 1 so a response can land.
    ZeroDeadline,
    NoAllowedActions,
    /// Radius is negative or not finite.
    BadRadius,
}

impl MindAgentSpec {
    pub fn validate(&self) -> Result<(), SpecError> {
        if self.agent_id.is_empty() {
            return Err(SpecError::EmptyAgentId);
        }
        if self.entity_name.is_empty() {
            return Err(SpecError::EmptyEntityName);
        }
        if self.deadline_ticks == 0 {
            return Err(SpecError::ZeroDeadline);
        }
        if self.allowed_actions.is_empty() {
            return Err(SpecError::NoAllowedActions);
        }
        if !self.perception_radius_m.is_finite() || self.perception_radius_m < 0.0 {
            return Err(SpecError::BadRadius);
        }
        Ok(())
    }

    /// Perception radius quantized to millimeters.
    pub fn radius_mm(&self) -> i64 {
        i64::from(to_mm(self.perception_radius_m))
    }
}

/// The agent's own state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfState {
    pub key: String,
    pub pos_mm: [i32; 3],
    pub tags: Vec<String>,
    /// Ascending by name.
    pub vars: Vec<(String, i64)>,
}

/// One entity inside the perception radius.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerceivedEntity {
    #[serde(skip)]
    pub id: EntityId,
    pub key: String,
    pub distance_mm: i64,
    pub pos_mm: [i32; 3],
    pub tags: Vec<String>,
}

/// A recent event the host chose to show the agent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerceivedEvent {
    pub tick: u64,
    pub channel: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub payload: i64,
}

/// Canonical, budgeted model context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerceptionPacket {
    pub agent_id: String,
    pub tick: u64,
    /// `None` when the embodied entity is missing or its line did not fit.
    pub self_state: Option<SelfState>,
    /// Included entities, ascending `(distance_mm, EntityId)`.
    pub nearby: Vec<PerceivedEntity>,
    /// Included events, newest first.
    pub events: Vec<PerceivedEvent>,
    /// Newline-terminated JSON lines; `context.len() <= max_context_bytes`.
    pub context: String,
    pub context_hash: u64,
    /// Entities and events dropped by the byte budget.
    pub dropped: u32,
}

impl PerceptionPacket {
    pub fn truncated(&self) -> bool {
        self.dropped > 0
    }

    /// Whether `key` is the agent itself or an included nearby entity, the
    /// only targets a model can legitimately name.
    pub fn knows(&self, key: &str) -> bool {
        self.self_state.as_ref().is_some_and(|s| s.key == key)
            || self.nearby.iter().any(|e| e.key == key)
    }

    /// Nearest included entity carrying `tag`.
    pub fn nearest_with_tag(&self, tag: &str) -> Option<&PerceivedEntity> {
        self.nearby.iter().find(|e| e.tags.iter().any(|t| t == tag))
    }

    pub fn self_var(&self, var: &str) -> Option<i64> {
        let state = self.self_state.as_ref()?;
        state
            .vars
            .binary_search_by(|(k, _)| k.as_str().cmp(var))
            .ok()
            .map(|i| state.vars[i].1)
    }
}

/// Integer square root (floor) for exact millimeter distances.
pub fn isqrt_u128(n: u128) -> u64 {
    if n == 0 {
        return 0;
    }
    // Newton iteration from an upper bound; monotonically decreasing.
    let mut x: u128 = 1u128 << (128 - n.leading_zeros()).div_ceil(2);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x as u64;
        }
        x = y;
    }
}

fn pos_mm(world: &World, e: EntityId) -> Option<[i32; 3]> {
    let t = world.get::<Transform3D>(e)?;
    Some([to_mm(t.pos.x), to_mm(t.pos.y), to_mm(t.pos.z)])
}

fn distance_mm(a: [i32; 3], b: [i32; 3]) -> i64 {
    let sq: u128 = (0..3)
        .map(|i| {
            let d = (i64::from(a[i]) - i64::from(b[i])).unsigned_abs() as u128;
            d * d
        })
        .sum();
    isqrt_u128(sq) as i64
}

fn tags_of(world: &World, e: EntityId) -> Vec<String> {
    let mut tags = world
        .get::<NameTag>(e)
        .map(|n| n.tags.clone())
        .unwrap_or_default();
    tags.sort();
    tags.dedup();
    tags
}

#[derive(Serialize)]
struct Line<'a, T: Serialize> {
    k: &'a str,
    #[serde(flatten)]
    v: &'a T,
}

fn line<T: Serialize>(kind: &str, value: &T) -> String {
    let mut s = serde_json::to_string(&Line { k: kind, v: value }).unwrap_or_default();
    s.push('\n');
    s
}

/// [`extract_perception_with_events`] with no recent events.
pub fn extract_perception(world: &World, spec: &MindAgentSpec) -> PerceptionPacket {
    extract_perception_with_events(world, spec, &[])
}

/// Builds the canonical context for `spec` at the world's current tick.
/// `recent` is oldest first; the newest events are offered first.
pub fn extract_perception_with_events(
    world: &World,
    spec: &MindAgentSpec,
    recent: &[PerceivedEvent],
) -> PerceptionPacket {
    let budget = spec.max_context_bytes;
    let mut context = String::new();
    let mut dropped = 0u32;
    let me = world.entity_by_key(&spec.entity_name);
    let origin = me.and_then(|e| pos_mm(world, e));

    let mut self_state = me.map(|e| SelfState {
        key: spec.entity_name.clone(),
        pos_mm: origin.unwrap_or_default(),
        tags: tags_of(world, e),
        // `BTreeMap` iteration is already ascending by name.
        vars: world
            .get::<VarsComponent>(e)
            .map(|v| v.vars.iter().map(|(k, v)| (k.clone(), *v)).collect())
            .unwrap_or_default(),
    });
    if let Some(state) = &self_state {
        let l = line("self", state);
        if l.len() <= budget {
            context.push_str(&l);
        } else {
            self_state = None;
            dropped += 1;
        }
    }

    let mut nearby: Vec<PerceivedEntity> = Vec::new();
    if let Some(origin) = origin {
        let radius = spec.radius_mm();
        for e in world.entities() {
            if Some(e) == me {
                continue;
            }
            let (Some(p), Some(key)) = (pos_mm(world, e), world.key_of(e)) else {
                continue;
            };
            let d = distance_mm(origin, p);
            if d <= radius {
                nearby.push(PerceivedEntity {
                    id: e,
                    key: key.into(),
                    distance_mm: d,
                    pos_mm: p,
                    tags: tags_of(world, e),
                });
            }
        }
    }
    nearby.sort_by_key(|e| (e.distance_mm, e.id));
    let mut included = Vec::with_capacity(nearby.len());
    let mut full = false;
    for entity in nearby {
        let l = line("near", &entity);
        if !full && context.len() + l.len() <= budget {
            context.push_str(&l);
            included.push(entity);
        } else {
            // Keep strict distance order: once one entity is cut, all farther
            // ones are cut too.
            full = true;
            dropped += 1;
        }
    }

    let mut events = Vec::new();
    for event in recent.iter().rev() {
        let l = line("event", event);
        if !full && context.len() + l.len() <= budget {
            context.push_str(&l);
            events.push(event.clone());
        } else {
            full = true;
            dropped += 1;
        }
    }

    let mut h = DetHasher::new();
    h.write_u64(context.len() as u64);
    for chunk in context.as_bytes().chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        h.write_u64(u64::from_le_bytes(word));
    }
    PerceptionPacket {
        agent_id: spec.agent_id.clone(),
        tick: world.tick(),
        self_state,
        nearby: included,
        events,
        context_hash: h.finish(),
        context,
        dropped,
    }
}
