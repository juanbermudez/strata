//! Native fallback for the workspace's default, no-std strata-observe dependency.
//! The handlers' block-local observe imports select its swarm module when enabled.

use std::sync::Arc;
use strata_observe::{play, play_world, PlayScenario, PlayVerdict};
use strata_world::{ReplayTape, ReplayVerdict, SceneDoc, WorldSnapshot};

#[derive(Clone)]
pub enum SwarmStart {
    Scene(Arc<SceneDoc>),
    Snapshot(Box<WorldSnapshot>),
}

pub struct SwarmJob {
    pub start: SwarmStart,
    pub scenario: PlayScenario,
}

fn ordered<T: Send>(count: usize, workers: usize, run: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if count <= 1 || workers <= 1 {
        return (0..count).map(run).collect();
    }
    std::thread::scope(|scope| {
        let run = &run;
        let chunk = count.div_ceil(workers);
        let handles: Vec<_> = (0..count)
            .step_by(chunk)
            .map(|i| scope.spawn(move || (i..(i + chunk).min(count)).map(run).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("swarm worker panicked"))
            .collect()
    })
}

pub fn run_swarm_scenarios(jobs: &[SwarmJob], workers: usize) -> Vec<PlayVerdict> {
    ordered(jobs.len(), workers, |i| {
        let job = &jobs[i];
        match &job.start {
            SwarmStart::Scene(doc) => play(doc, &job.scenario),
            SwarmStart::Snapshot(snapshot) => play_world(snapshot.to_world(), &job.scenario),
        }
    })
}

pub fn verify_tape_parallel(tape: &ReplayTape, workers: usize) -> ReplayVerdict {
    let segments = ordered(tape.segment_count(), workers, |i| tape.verify_segment(i));
    ReplayVerdict::from_segments(tape.end_tick(), &segments)
}
