//! Parallel headless worlds (`std` only).
//!
//! Each job runs on its own world; worlds share the scene `Arc` and every
//! unwritten page of a shared base snapshot. Result order equals job order
//! for every worker count, and each verdict equals the serial verdict.

extern crate std;

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use std::thread;
use strata_world::{ReplayTape, ReplayVerdict, SceneDoc, SegmentVerdict, WorldSnapshot};

use crate::critic::{play, play_world, PlayScenario, PlayVerdict};

#[derive(Clone, Debug)]
pub enum SwarmStart {
    Scene(Arc<SceneDoc>),
    Snapshot(Box<WorldSnapshot>),
}

#[derive(Clone, Debug)]
pub struct SwarmJob {
    pub start: SwarmStart,
    pub scenario: PlayScenario,
}

impl SwarmJob {
    pub fn scene(doc: Arc<SceneDoc>, scenario: PlayScenario) -> Self {
        Self {
            start: SwarmStart::Scene(doc),
            scenario,
        }
    }

    pub fn run(&self) -> PlayVerdict {
        match &self.start {
            SwarmStart::Scene(doc) => play(doc, &self.scenario),
            SwarmStart::Snapshot(s) => play_world(s.to_world(), &self.scenario),
        }
    }
}

/// Runs every job across up to `workers` OS threads (`std::thread::scope`).
pub fn run_swarm_scenarios(jobs: &[SwarmJob], workers: usize) -> Vec<PlayVerdict> {
    let workers = workers.clamp(1, jobs.len().max(1));
    let mut slots: Vec<Option<PlayVerdict>> = (0..jobs.len()).map(|_| None).collect();
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                scope.spawn(move || {
                    jobs.iter()
                        .enumerate()
                        .skip(w)
                        .step_by(workers)
                        .map(|(i, job)| (i, job.run()))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            for (i, v) in h.join().expect("swarm worker panicked") {
                slots[i] = Some(v);
            }
        }
    });
    slots
        .into_iter()
        .map(|v| v.expect("every job ran"))
        .collect()
}

/// Verifies every tape segment in parallel; equals `tape.verify()` (`INV-12`).
pub fn verify_tape_parallel(tape: &ReplayTape, workers: usize) -> ReplayVerdict {
    let n = tape.segment_count();
    let workers = workers.clamp(1, n.max(1));
    let mut slots: Vec<Option<SegmentVerdict>> = (0..n).map(|_| None).collect();
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                scope.spawn(move || {
                    (w..n)
                        .step_by(workers)
                        .map(|i| (i, tape.verify_segment(i)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in handles {
            for (i, v) in h.join().expect("verify worker panicked") {
                slots[i] = Some(v);
            }
        }
    });
    let segments: Vec<SegmentVerdict> = slots
        .into_iter()
        .map(|v| v.expect("every segment ran"))
        .collect();
    ReplayVerdict::from_segments(tape.end_tick(), &segments)
}
