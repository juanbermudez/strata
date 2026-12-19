pub const REMOTE_VOICE_BUDGET: usize = 24;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AudioVoiceClass {
    #[default]
    Remote,
    LocalAlarm,
    CockpitCue,
    Music,
}

impl AudioVoiceClass {
    pub const fn is_remote(self) -> bool {
        matches!(self, Self::Remote)
    }

    pub const fn is_exempt(self) -> bool {
        !self.is_remote()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioPriorityCandidate {
    pub emitter: u32,
    pub cue: u16,
    pub class: AudioVoiceClass,
    pub gain: f32,
    pub distance_m: f32,
    pub priority: u8,
    pub order: u64,
}

impl AudioPriorityCandidate {
    pub fn acoustic_score(&self) -> f32 {
        let base = if self.gain.is_finite() && self.gain > 0.0 {
            self.gain
        } else {
            0.0
        };
        let dist = if self.distance_m.is_finite() && self.distance_m > 0.0 {
            self.distance_m
        } else {
            0.0
        };
        let prio_weight = 1.0 + f32::from(self.priority) * 0.25;
        (base * prio_weight) / (1.0 + dist * dist * 0.0025)
    }
}

#[derive(Clone, Debug)]
pub struct AudioPriorityCuller {
    remote_budget: usize,
}

impl Default for AudioPriorityCuller {
    fn default() -> Self {
        Self::new(REMOTE_VOICE_BUDGET)
    }
}

impl AudioPriorityCuller {
    pub const fn new(remote_budget: usize) -> Self {
        Self { remote_budget }
    }

    pub const fn remote_budget(&self) -> usize {
        self.remote_budget
    }

    pub fn admit_indices(&self, candidates: &[AudioPriorityCandidate]) -> Vec<usize> {
        let mut out = Vec::with_capacity(candidates.len());
        let mut remote_kept = 0usize;
        for (idx, c) in candidates.iter().enumerate() {
            if c.class.is_exempt() {
                out.push(idx);
            } else if remote_kept < self.remote_budget {
                out.push(idx);
                remote_kept += 1;
            }
        }
        out
    }
}
