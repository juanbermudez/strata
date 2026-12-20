//! Deterministic, content-addressed parameter table adapters for `strata-mind`.

use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

use crate::{
    sanitize_utterance, DecisionLimits, DecisionSource, MindAgentSpec, MindRejectReason,
    PerceptionPacket, UtilityFallbackPolicy, ValidatedDecision,
};

pub const ADAPTER_SCHEMA_VERSION: u32 = 1;

const MAX_KEY_BYTES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterError {
    DigestMismatch { expected: String, actual: String },
    InvalidSchema(u32),
    DisallowedAction(String),
    InvalidKey(String),
    EmptyTable,
    InvalidJson,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterRuleEntry {
    pub bucket_key: String,
    #[serde(default)]
    pub var_name: Option<String>,
    pub min_value: i64,
    pub max_value: i64,
    pub action: String,
    #[serde(default)]
    pub target_tag: Option<String>,
    #[serde(default)]
    pub value_i64: i64,
    #[serde(default)]
    pub score_delta_milli: i64,
    #[serde(default)]
    pub utterance: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationAdapterTable {
    pub schema_version: u32,
    pub adapter_id: String,
    pub source_tape_digest: String,
    pub entries: Vec<AdapterRuleEntry>,
    pub sha256: String,
}

fn valid_key(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':' | b'/'))
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let n = a.len().max(b.len());
    for i in 0..n {
        let ab = if i < a.len() { a[i] } else { 0 };
        let bb = if i < b.len() { b[i] } else { 0 };
        diff |= usize::from(ab ^ bb);
    }
    diff == 0
}

fn sort_entries_canonical(entries: &mut [AdapterRuleEntry]) {
    entries.sort_by(|a, b| {
        a.bucket_key
            .cmp(&b.bucket_key)
            .then_with(|| a.var_name.cmp(&b.var_name))
            .then_with(|| a.min_value.cmp(&b.min_value))
            .then_with(|| a.max_value.cmp(&b.max_value))
            .then_with(|| a.action.cmp(&b.action))
            .then_with(|| a.target_tag.cmp(&b.target_tag))
            .then_with(|| a.value_i64.cmp(&b.value_i64))
            .then_with(|| a.score_delta_milli.cmp(&b.score_delta_milli))
            .then_with(|| a.utterance.cmp(&b.utterance))
    });
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn sha256_hex(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256_bytes(data);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

impl CalibrationAdapterTable {
    fn validate_structure(&self) -> Result<(), AdapterError> {
        if self.schema_version != ADAPTER_SCHEMA_VERSION {
            return Err(AdapterError::InvalidSchema(self.schema_version));
        }
        if self.entries.is_empty() {
            return Err(AdapterError::EmptyTable);
        }
        if !valid_key(&self.adapter_id, MAX_KEY_BYTES) {
            return Err(AdapterError::InvalidKey(self.adapter_id.clone()));
        }
        for entry in &self.entries {
            if entry.bucket_key != "*" && !valid_key(&entry.bucket_key, MAX_KEY_BYTES) {
                return Err(AdapterError::InvalidKey(entry.bucket_key.clone()));
            }
            if let Some(var_name) = &entry.var_name {
                if !valid_key(var_name, MAX_KEY_BYTES) {
                    return Err(AdapterError::InvalidKey(var_name.clone()));
                }
            }
            if let Some(target_tag) = &entry.target_tag {
                if !valid_key(target_tag, MAX_KEY_BYTES) {
                    return Err(AdapterError::InvalidKey(target_tag.clone()));
                }
            }
            if entry.min_value > entry.max_value {
                return Err(AdapterError::InvalidKey(entry.bucket_key.clone()));
            }
            if !valid_key(&entry.action, MAX_KEY_BYTES) {
                return Err(AdapterError::DisallowedAction(entry.action.clone()));
            }
        }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut payload = self.clone();
        payload.sha256.clear();
        sort_entries_canonical(&mut payload.entries);
        serde_json::to_vec(&payload).unwrap_or_default()
    }

    pub fn compute_digest(&self) -> String {
        sha256_hex(&self.canonical_bytes())
    }

    pub fn seal(mut self) -> Self {
        self.sha256 = self.compute_digest();
        self
    }

    pub fn verify_digest(&self) -> Result<(), AdapterError> {
        self.validate_structure()?;
        let actual = self.compute_digest();
        if !ct_eq(actual.as_bytes(), self.sha256.as_bytes()) {
            return Err(AdapterError::DigestMismatch {
                expected: self.sha256.clone(),
                actual,
            });
        }
        Ok(())
    }

    pub fn validate_for_spec(&self, spec: &MindAgentSpec) -> Result<(), AdapterError> {
        self.verify_digest()?;
        for entry in &self.entries {
            if !spec.allowed_actions.contains(&entry.action) {
                return Err(AdapterError::DisallowedAction(entry.action.clone()));
            }
        }
        Ok(())
    }

    pub fn from_json(raw: &str) -> Result<Self, AdapterError> {
        let table: Self =
            serde_json::from_str(raw.trim()).map_err(|_| AdapterError::InvalidJson)?;
        table.verify_digest()?;
        Ok(table)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

struct Candidate {
    score: i64,
    action: String,
    target: Option<String>,
    value_i64: i64,
    utterance: String,
}

pub struct AdapterLookupPolicy {
    table: CalibrationAdapterTable,
    fallback: UtilityFallbackPolicy,
    lookups: core::cell::Cell<u64>,
}

impl AdapterLookupPolicy {
    pub fn new(
        mut table: CalibrationAdapterTable,
        fallback: UtilityFallbackPolicy,
    ) -> Result<Self, AdapterError> {
        table.verify_digest()?;
        sort_entries_canonical(&mut table.entries);
        Ok(Self {
            table,
            fallback,
            lookups: core::cell::Cell::new(0),
        })
    }

    pub fn table_digest(&self) -> &str {
        &self.table.sha256
    }

    pub fn lookup_count(&self) -> u64 {
        self.lookups.get()
    }

    pub fn decide(
        &self,
        request_id: u64,
        spec: &MindAgentSpec,
        packet: &PerceptionPacket,
    ) -> Result<ValidatedDecision, MindRejectReason> {
        self.lookups.set(self.lookups.get().saturating_add(1));

        let mut candidates: Vec<Candidate> = Vec::new();
        for rule in &self.fallback.rules {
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
            candidates.push(Candidate {
                score: rule.score(packet),
                action: rule.action.clone(),
                target,
                value_i64: rule.value_i64,
                utterance: rule.utterance.clone(),
            });
        }

        for entry in &self.table.entries {
            if !spec.allowed_actions.contains(&entry.action) {
                continue;
            }
            let bucket_match = entry.bucket_key == "*"
                || entry.bucket_key == spec.agent_id
                || packet.knows(&entry.bucket_key)
                || packet.nearest_with_tag(&entry.bucket_key).is_some();
            if !bucket_match {
                continue;
            }
            let var_match = match &entry.var_name {
                None => true,
                Some(var_name) => {
                    let value = packet.self_var(var_name).unwrap_or(0);
                    value >= entry.min_value && value <= entry.max_value
                }
            };
            if !var_match {
                continue;
            }
            let resolved_target = match &entry.target_tag {
                Some(tag) => match packet.nearest_with_tag(tag) {
                    Some(e) => Some(e.key.clone()),
                    None => continue,
                },
                None => None,
            };

            let mut matched_existing = false;
            for candidate in &mut candidates {
                if candidate.action == entry.action {
                    candidate.score = candidate.score.saturating_add(entry.score_delta_milli);
                    if candidate.target.is_none() && resolved_target.is_some() {
                        candidate.target.clone_from(&resolved_target);
                    }
                    if entry.value_i64 != 0 {
                        candidate.value_i64 = entry.value_i64;
                    }
                    if !entry.utterance.is_empty() {
                        candidate.utterance.clone_from(&entry.utterance);
                    }
                    matched_existing = true;
                }
            }
            if !matched_existing {
                candidates.push(Candidate {
                    score: entry.score_delta_milli,
                    action: entry.action.clone(),
                    target: resolved_target,
                    value_i64: entry.value_i64,
                    utterance: entry.utterance.clone(),
                });
            }
        }

        candidates.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.action.cmp(&b.action))
                .then_with(|| a.target.cmp(&b.target))
        });

        let limits = DecisionLimits::default();
        let (action, target, raw_value, raw_utterance) = match candidates.into_iter().next() {
            Some(best) => (best.action, best.target, best.value_i64, best.utterance),
            None => (
                spec.allowed_actions
                    .first()
                    .ok_or(MindRejectReason::NoFallback)?
                    .clone(),
                None,
                0,
                String::new(),
            ),
        };
        let value_i64 = raw_value.clamp(limits.value_min, limits.value_max);
        Ok(ValidatedDecision {
            request_id,
            action,
            target,
            value_i64,
            utterance: sanitize_utterance(&raw_utterance, limits.max_utterance_bytes),
            source: DecisionSource::Fallback,
            clamped: value_i64 != raw_value,
        })
    }
}
