//! Model proposal validation and the zero-stall utility fallback.
//!
//! A model never touches the world. Its JSON output is decoded into an
//! [`AiDecisionProposal`], checked against the agent's [`MindAgentSpec`] and
//! the perception it was shown, and only then becomes a
//! [`ValidatedDecision`]. When the model is late, offline or wrong, the
//! integer [`UtilityFallbackPolicy`] answers on the same tick.

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};
use strata_world::ExternalEvent;

use crate::{MindAgentSpec, PerceptionPacket};

/// Raw structured output requested from a model.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiDecisionProposal {
    pub request_id: u64,
    pub action: String,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub value_i64: i64,
    #[serde(default)]
    pub utterance: String,
}

/// Why a proposal (or a fallback) could not become a decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MindRejectReason {
    /// Not valid proposal JSON.
    MalformedJson,
    /// No pending request carries this id, or it was already settled.
    UnknownRequest,
    /// The action is not in `allowed_actions`.
    DisallowedAction,
    /// The target is not the agent or an entity it perceived.
    UnknownTarget,
    /// The target string is empty, too long or has disallowed characters.
    InvalidTarget,
    /// No fallback rule can produce an allowed action.
    NoFallback,
}

/// Bounds applied to every accepted proposal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecisionLimits {
    pub max_utterance_bytes: usize,
    pub max_target_bytes: usize,
    pub value_min: i64,
    pub value_max: i64,
}

impl Default for DecisionLimits {
    fn default() -> Self {
        Self {
            max_utterance_bytes: 280,
            max_target_bytes: 64,
            value_min: -1_000_000,
            value_max: 1_000_000,
        }
    }
}

/// Where a committed decision came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionSource {
    Model,
    Fallback,
}

/// A decision safe to commit into the simulation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidatedDecision {
    pub request_id: u64,
    pub action: String,
    pub target: Option<String>,
    pub value_i64: i64,
    pub utterance: String,
    pub source: DecisionSource,
    /// `value_i64` was clamped into the limits.
    pub clamped: bool,
}

/// Presentation data carried in the event label. The simulation reads only
/// `channel`, `target` and `payload_i64`; the label replays verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionLabel {
    pub agent: String,
    pub request_id: u64,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub say: String,
    pub src: Option<DecisionSource>,
}

impl ValidatedDecision {
    /// The recorded tape form: delivered to the agent's own entity on the
    /// channel named by the action.
    pub fn to_external_event(&self, spec: &MindAgentSpec) -> ExternalEvent {
        let label = DecisionLabel {
            agent: spec.agent_id.clone(),
            request_id: self.request_id,
            target: self.target.clone(),
            say: self.utterance.clone(),
            src: Some(self.source),
        };
        ExternalEvent {
            channel: self.action.clone(),
            target: Some(spec.entity_name.clone()),
            payload_i64: self.value_i64,
            label: serde_json::to_string(&label).unwrap_or_default(),
            payload_bytes: Vec::new(),
        }
    }
}

/// Decodes a recorded event label written by
/// [`ValidatedDecision::to_external_event`].
pub fn decode_label(event: &ExternalEvent) -> Option<DecisionLabel> {
    serde_json::from_str(&event.label).ok()
}

/// Decodes model output. Unknown fields are rejected.
pub fn decode_proposal(json: &str) -> Result<AiDecisionProposal, MindRejectReason> {
    serde_json::from_str(json.trim()).map_err(|_| MindRejectReason::MalformedJson)
}

fn valid_key(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/'))
}

/// Strips control characters and cuts to `max` bytes on a char boundary.
pub fn sanitize_utterance(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// Structural validation against the spec with default limits.
pub fn validate_proposal(
    proposal: &AiDecisionProposal,
    spec: &MindAgentSpec,
) -> Result<ValidatedDecision, MindRejectReason> {
    validate_proposal_with(proposal, spec, None, &DecisionLimits::default())
}

/// Full validation. With `perceived`, a target must be the agent itself or
/// an entity in that packet; anything else is a hallucination.
pub fn validate_proposal_with(
    proposal: &AiDecisionProposal,
    spec: &MindAgentSpec,
    perceived: Option<&PerceptionPacket>,
    limits: &DecisionLimits,
) -> Result<ValidatedDecision, MindRejectReason> {
    if !spec.allowed_actions.contains(&proposal.action) {
        return Err(MindRejectReason::DisallowedAction);
    }
    if let Some(target) = &proposal.target {
        if !valid_key(target, limits.max_target_bytes) {
            return Err(MindRejectReason::InvalidTarget);
        }
        if let Some(packet) = perceived {
            if !packet.knows(target) {
                return Err(MindRejectReason::UnknownTarget);
            }
        }
    }
    let value = proposal.value_i64.clamp(limits.value_min, limits.value_max);
    Ok(ValidatedDecision {
        request_id: proposal.request_id,
        action: proposal.action.clone(),
        target: proposal.target.clone(),
        value_i64: value,
        utterance: sanitize_utterance(&proposal.utterance, limits.max_utterance_bytes),
        source: DecisionSource::Model,
        clamped: value != proposal.value_i64,
    })
}

// ---------------------------------------------------------------------------
// Utility fallback
// ---------------------------------------------------------------------------

/// One integer scoring term. Weights are in thousandths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ScoreFactor {
    Constant {
        score: i64,
    },
    /// `var * weight_milli / 1000`; a missing var counts as 0.
    SelfVar {
        var: String,
        weight_milli: i64,
    },
    /// `bonus` when the agent's var is at least `threshold`.
    VarAtLeast {
        var: String,
        threshold: i64,
        bonus: i64,
    },
    /// `bonus` when a perceived entity carries `tag`.
    NearbyTag {
        tag: String,
        bonus: i64,
    },
    /// `distance_mm * weight_milli / 1000` to the nearest entity with `tag`;
    /// `missing` when none is perceived. Negative weights favor proximity.
    NearestTagDistance {
        tag: String,
        weight_milli: i64,
        missing: i64,
    },
}

impl ScoreFactor {
    fn score(&self, packet: &PerceptionPacket) -> i64 {
        match self {
            Self::Constant { score } => *score,
            Self::SelfVar { var, weight_milli } => {
                packet
                    .self_var(var)
                    .unwrap_or(0)
                    .saturating_mul(*weight_milli)
                    / 1000
            }
            Self::VarAtLeast {
                var,
                threshold,
                bonus,
            } => {
                if packet.self_var(var).unwrap_or(i64::MIN) >= *threshold {
                    *bonus
                } else {
                    0
                }
            }
            Self::NearbyTag { tag, bonus } => {
                if packet.nearest_with_tag(tag).is_some() {
                    *bonus
                } else {
                    0
                }
            }
            Self::NearestTagDistance {
                tag,
                weight_milli,
                missing,
            } => match packet.nearest_with_tag(tag) {
                Some(e) => e.distance_mm.saturating_mul(*weight_milli) / 1000,
                None => *missing,
            },
        }
    }
}

/// One candidate action and how it scores.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UtilityRule {
    pub action: String,
    /// Target the nearest perceived entity with this tag.
    #[serde(default)]
    pub target_tag: Option<String>,
    #[serde(default)]
    pub value_i64: i64,
    #[serde(default)]
    pub utterance: String,
    #[serde(default)]
    pub factors: Vec<ScoreFactor>,
}

impl UtilityRule {
    pub fn score(&self, packet: &PerceptionPacket) -> i64 {
        self.factors
            .iter()
            .fold(0i64, |acc, f| acc.saturating_add(f.score(packet)))
    }
}

/// Deterministic scorer used whenever a model cannot answer in time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UtilityFallbackPolicy {
    pub rules: Vec<UtilityRule>,
}

impl UtilityFallbackPolicy {
    /// Highest-scoring allowed rule, first rule on ties. Rules whose
    /// `target_tag` has no perceived match are skipped. With no eligible
    /// rule the first allowed action is chosen with no target.
    pub fn decide(
        &self,
        request_id: u64,
        spec: &MindAgentSpec,
        packet: &PerceptionPacket,
    ) -> Result<ValidatedDecision, MindRejectReason> {
        let mut best: Option<(i64, &UtilityRule, Option<String>)> = None;
        for rule in &self.rules {
            if !spec.allowed_actions.contains(&rule.action) {
                continue;
            }
            let target = match &rule.target_tag {
                Some(tag) => match packet.nearest_with_tag(tag) {
                    Some(e) => Some(e.key.clone()),
                    None => continue,
                },
                None => None,
            };
            let score = rule.score(packet);
            if best.as_ref().is_none_or(|(s, _, _)| score > *s) {
                best = Some((score, rule, target));
            }
        }
        let limits = DecisionLimits::default();
        let (action, target, value, utterance) = match best {
            Some((_, rule, target)) => (
                rule.action.clone(),
                target,
                rule.value_i64,
                rule.utterance.as_str(),
            ),
            None => (
                spec.allowed_actions
                    .first()
                    .ok_or(MindRejectReason::NoFallback)?
                    .clone(),
                None,
                0,
                "",
            ),
        };
        let value_i64 = value.clamp(limits.value_min, limits.value_max);
        Ok(ValidatedDecision {
            request_id,
            action,
            target,
            value_i64,
            utterance: sanitize_utterance(utterance, limits.max_utterance_bytes),
            source: DecisionSource::Fallback,
            clamped: value_i64 != value,
        })
    }
}
