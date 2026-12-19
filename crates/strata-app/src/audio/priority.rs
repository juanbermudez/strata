use std::cmp::Ordering;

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

    pub const fn precedence(self) -> u8 {
        match self {
            Self::LocalAlarm => 3,
            Self::CockpitCue => 2,
            Self::Music => 1,
            Self::Remote => 0,
        }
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
        if !self.gain.is_finite() || self.gain <= 0.0 {
            return 0.0;
        }
        if self.distance_m.is_nan() || (self.distance_m.is_infinite() && self.distance_m > 0.0) {
            return 0.0;
        }
        let dist = if self.distance_m > 0.0 {
            f64::from(self.distance_m)
        } else {
            0.0
        };
        let prio_weight = 1.0 + f64::from(self.priority) * 0.25;
        let score = (f64::from(self.gain) * prio_weight) / (1.0 + dist * dist * 0.0025);
        if !score.is_finite() || score <= 0.0 {
            0.0
        } else {
            score.min(f64::from(f32::MAX)) as f32
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioAdmissionStats {
    pub admitted_remote: usize,
    pub dropped_remote: usize,
    pub admitted_exempt: usize,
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
        self.admit_with_stats(candidates).0
    }

    pub fn admit_with_stats(
        &self,
        candidates: &[AudioPriorityCandidate],
    ) -> (Vec<usize>, AudioAdmissionStats) {
        self.admit_capped(candidates, None)
    }

    pub fn admit_within_cap(
        &self,
        candidates: &[AudioPriorityCandidate],
        total_cap: usize,
    ) -> Vec<usize> {
        self.admit_capped(candidates, Some(total_cap)).0
    }

    fn admit_capped(
        &self,
        candidates: &[AudioPriorityCandidate],
        total_cap: Option<usize>,
    ) -> (Vec<usize>, AudioAdmissionStats) {
        let mut exempt: Vec<(usize, f32)> = Vec::new();
        let mut remote: Vec<(usize, f32)> = Vec::new();

        for (idx, candidate) in candidates.iter().enumerate() {
            let score = candidate.acoustic_score();
            if candidate.class.is_exempt() {
                exempt.push((idx, score));
            } else {
                remote.push((idx, score));
            }
        }

        exempt.sort_by(|&(ai, ascore), &(bi, bscore)| {
            let a = &candidates[ai];
            let b = &candidates[bi];
            compare_exempt(a, ascore, ai, b, bscore, bi)
        });

        remote.sort_by(|&(ai, ascore), &(bi, bscore)| {
            let a = &candidates[ai];
            let b = &candidates[bi];
            compare_remote(a, ascore, ai, b, bscore, bi)
        });

        let exempt_limit = total_cap.map_or(exempt.len(), |cap| exempt.len().min(cap));
        let remaining_cap = total_cap.map_or(self.remote_budget, |cap| {
            cap.saturating_sub(exempt_limit).min(self.remote_budget)
        });
        let remote_limit = remote.len().min(remaining_cap);

        let mut admitted = Vec::with_capacity(exempt_limit + remote_limit);
        admitted.extend(exempt.iter().take(exempt_limit).map(|&(idx, _)| idx));
        admitted.extend(remote.iter().take(remote_limit).map(|&(idx, _)| idx));

        let stats = AudioAdmissionStats {
            admitted_remote: remote_limit,
            dropped_remote: remote.len().saturating_sub(remote_limit),
            admitted_exempt: exempt_limit,
        };
        (admitted, stats)
    }
}

fn compare_exempt(
    a: &AudioPriorityCandidate,
    a_score: f32,
    a_idx: usize,
    b: &AudioPriorityCandidate,
    b_score: f32,
    b_idx: usize,
) -> Ordering {
    b.class
        .precedence()
        .cmp(&a.class.precedence())
        .then_with(|| b_score.total_cmp(&a_score))
        .then_with(|| b.order.cmp(&a.order))
        .then_with(|| a.emitter.cmp(&b.emitter))
        .then_with(|| a.cue.cmp(&b.cue))
        .then_with(|| a_idx.cmp(&b_idx))
}

fn compare_remote(
    a: &AudioPriorityCandidate,
    a_score: f32,
    a_idx: usize,
    b: &AudioPriorityCandidate,
    b_score: f32,
    b_idx: usize,
) -> Ordering {
    b_score
        .total_cmp(&a_score)
        .then_with(|| b.priority.cmp(&a.priority))
        .then_with(|| b.order.cmp(&a.order))
        .then_with(|| a.emitter.cmp(&b.emitter))
        .then_with(|| a.cue.cmp(&b.cue))
        .then_with(|| a_idx.cmp(&b_idx))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::SPATIAL_VOICE_CAP;

    fn remote_candidate(
        emitter: u32,
        cue: u16,
        gain: f32,
        distance_m: f32,
        priority: u8,
        order: u64,
    ) -> AudioPriorityCandidate {
        AudioPriorityCandidate {
            emitter,
            cue,
            class: AudioVoiceClass::Remote,
            gain,
            distance_m,
            priority,
            order,
        }
    }

    #[test]
    fn acoustic_score_handles_non_finite_and_distance_attenuation() {
        for bad_gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -0.5] {
            let c = remote_candidate(1, 1, bad_gain, 5.0, 2, 1);
            assert_eq!(c.acoustic_score(), 0.0);
        }
        for bad_dist in [f32::NAN, f32::INFINITY] {
            let c = remote_candidate(1, 1, 1.0, bad_dist, 2, 1);
            assert_eq!(c.acoustic_score(), 0.0);
        }

        let near = remote_candidate(1, 1, 1.0, 4.0, 0, 1).acoustic_score();
        let far = remote_candidate(2, 1, 1.0, 40.0, 0, 2).acoustic_score();
        let high_prio = remote_candidate(3, 1, 1.0, 40.0, 4, 3).acoustic_score();
        assert!(near > far);
        assert!(high_prio > far);
        assert!((high_prio - far * 2.0).abs() < 1e-6);
    }

    #[test]
    fn culler_admits_top_24_of_128_remote_deterministically() {
        let culler = AudioPriorityCuller::default();
        assert_eq!(culler.remote_budget(), REMOTE_VOICE_BUDGET);

        let candidates: Vec<AudioPriorityCandidate> = (0..128u32)
            .map(|i| {
                let distance_m = ((i.wrapping_mul(37) % 128) as f32) * 1.5 + 1.0;
                let gain = 0.25 + ((i % 7) as f32) * 0.15;
                let priority = (i % 5) as u8;
                remote_candidate(i, (i % 16) as u16, gain, distance_m, priority, u64::from(i))
            })
            .collect();

        let (admitted, stats) = culler.admit_with_stats(&candidates);
        assert_eq!(admitted.len(), REMOTE_VOICE_BUDGET);
        assert_eq!(
            stats,
            AudioAdmissionStats {
                admitted_remote: 24,
                dropped_remote: 104,
                admitted_exempt: 0,
            }
        );

        let repeat = culler.admit_indices(&candidates);
        assert_eq!(admitted, repeat);

        for window in admitted.windows(2) {
            let s0 = candidates[window[0]].acoustic_score();
            let s1 = candidates[window[1]].acoustic_score();
            assert!(s0 >= s1);
        }

        let min_admitted_score = admitted
            .iter()
            .map(|&idx| candidates[idx].acoustic_score())
            .fold(f32::INFINITY, f32::min);
        for (idx, cand) in candidates.iter().enumerate() {
            if !admitted.contains(&idx) {
                assert!(
                    cand.acoustic_score() <= min_admitted_score,
                    "dropped candidate {idx} outscored admitted minimum"
                );
            }
        }
    }

    #[test]
    fn culler_remote_tiebreak_order_is_deterministic() {
        let culler = AudioPriorityCuller::new(3);
        let candidates = vec![
            remote_candidate(10, 5, 1.0, 10.0, 0, 100),
            remote_candidate(2, 5, 1.0, 10.0, 0, 100),
            remote_candidate(2, 1, 1.0, 10.0, 0, 100),
            remote_candidate(50, 9, 1.0, 10.0, 0, 200),
            remote_candidate(99, 9, 0.8, 10.0, 1, 10),
        ];
        let admitted = culler.admit_indices(&candidates);
        assert_eq!(admitted, vec![4, 3, 2]);
    }

    #[test]
    fn culler_exempts_alarms_cockpit_and_music_within_spatial_cap() {
        let culler = AudioPriorityCuller::default();
        let mut candidates = Vec::with_capacity(136);
        for i in 0..128u32 {
            candidates.push(remote_candidate(
                1000 + i,
                (i % 10) as u16,
                1.0,
                (i + 1) as f32,
                0,
                u64::from(i),
            ));
        }
        candidates.push(AudioPriorityCandidate {
            emitter: 1,
            cue: 42,
            class: AudioVoiceClass::Music,
            gain: 0.25,
            distance_m: 0.0,
            priority: 0,
            order: 1,
        });
        for i in 0..3u32 {
            candidates.push(AudioPriorityCandidate {
                emitter: 10 + i,
                cue: 30 + i as u16,
                class: AudioVoiceClass::CockpitCue,
                gain: 0.5,
                distance_m: 0.0,
                priority: 1,
                order: 10 + u64::from(i),
            });
        }
        for i in 0..4u32 {
            candidates.push(AudioPriorityCandidate {
                emitter: 20 + i,
                cue: 49 + i as u16,
                class: AudioVoiceClass::LocalAlarm,
                gain: 0.4,
                distance_m: 0.0,
                priority: 0,
                order: 20 + u64::from(i),
            });
        }

        let (admitted, stats) = culler.admit_with_stats(&candidates);
        assert_eq!(stats.admitted_exempt, 8);
        assert_eq!(stats.admitted_remote, 24);
        assert_eq!(stats.dropped_remote, 104);
        assert_eq!(admitted.len(), SPATIAL_VOICE_CAP);

        let capped = culler.admit_within_cap(&candidates, SPATIAL_VOICE_CAP);
        assert_eq!(capped, admitted);
        assert!(capped.len() <= SPATIAL_VOICE_CAP);

        let classes: Vec<AudioVoiceClass> =
            capped.iter().map(|&idx| candidates[idx].class).collect();
        assert!(classes[0..4]
            .iter()
            .all(|&c| c == AudioVoiceClass::LocalAlarm));
        assert!(classes[4..7]
            .iter()
            .all(|&c| c == AudioVoiceClass::CockpitCue));
        assert_eq!(classes[7], AudioVoiceClass::Music);
        assert!(classes[8..].iter().all(|&c| c == AudioVoiceClass::Remote));
        assert_eq!(classes[8..].len(), REMOTE_VOICE_BUDGET);

        let tighter = culler.admit_within_cap(&candidates, 12);
        assert_eq!(tighter.len(), 12);
        let tighter_exempt = tighter
            .iter()
            .filter(|&&idx| candidates[idx].class.is_exempt())
            .count();
        let tighter_remote = tighter
            .iter()
            .filter(|&&idx| candidates[idx].class.is_remote())
            .count();
        assert_eq!(tighter_exempt, 8);
        assert_eq!(tighter_remote, 4);
    }
}
