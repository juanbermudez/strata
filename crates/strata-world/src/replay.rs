//! Replay tape: initial scene, per-tick inputs, per-tick hashes and periodic
//! keyframes. Keyframes split the tape into independently verifiable
//! segments; all segments passing proves the whole chain by induction.

use alloc::{sync::Arc, vec::Vec};

use crate::{
    diff_worlds,
    presentation::{presentation_digest, PresentationState},
    scene::{validate_doc, SceneDoc},
    FieldDivergence, StepFault, TickInputs, TickReport, World, WorldSnapshot,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayError {
    TickOutOfRange {
        tick: u64,
        end: u64,
    },
    InvalidScene,
    Step {
        tick: u64,
        fault: StepFault,
    },
    Desync {
        tick: u64,
        expected: u64,
        actual: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeekStats {
    pub target_tick: u64,
    pub keyframe_tick: u64,
    pub keyframe_index: usize,
    pub replayed_ticks: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// World tick whose hash differs.
    pub tick: u64,
    pub expected: u64,
    pub actual: u64,
    /// Exact fields at the mismatch when a reference is available. Otherwise,
    /// fields at the next keyframe or a hash witness for transient divergence.
    pub divergences: Vec<FieldDivergence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentVerdict {
    pub segment: usize,
    pub from_tick: u64,
    pub to_tick: u64,
    pub ok: bool,
    pub mismatch: Option<Mismatch>,
    pub work_mismatch: Option<(u64, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayVerdict {
    pub ok: bool,
    pub ticks: u64,
    pub first_mismatch: Option<Mismatch>,
}

impl ReplayVerdict {
    /// Folds segment verdicts in order; equals the serial verdict (`INV-12`).
    pub fn from_segments(ticks: u64, segments: &[SegmentVerdict]) -> Self {
        let first_mismatch = segments.iter().find_map(|s| s.mismatch.clone());
        Self {
            ok: segments.iter().all(|s| s.ok),
            ticks,
            first_mismatch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkMismatch {
    pub tick: u64,
    pub expected: u64,
    pub actual: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkCheckOutcome {
    pub ok: bool,
    pub ticks: u64,
    pub first_mismatch: Option<Mismatch>,
    /// Absent when work was unchecked or the recording lacks enough samples.
    pub work_ok: Option<bool>,
    pub first_work_mismatch: Option<WorkMismatch>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PresentationKeyframe {
    pub tick: u64,
    pub digest: u64,
    pub state: PresentationState,
}

/// Recorded run. `frames[t]` moves the world from tick `t` to `t + 1` and
/// `hashes[t]` is the state hash at world tick `t`.
#[derive(Clone, Debug)]
pub struct ReplayTape {
    initial: Arc<SceneDoc>,
    seed: u64,
    keyframe_every: u64,
    frames: Vec<TickInputs>,
    hashes: Vec<u64>,
    keyframes: Vec<WorldSnapshot>,
    work_at_keyframe: Vec<Option<u64>>,
    cumulative_work: Option<u64>,
    presentation_keyframes: Vec<PresentationKeyframe>,
}

impl ReplayTape {
    /// Starts recording from a world at tick 0 built by `World::from_scene`.
    pub fn start(world: &World, keyframe_every: u64) -> Self {
        Self {
            initial: world.doc().clone(),
            seed: world.seed(),
            keyframe_every: keyframe_every.max(1),
            frames: Vec::new(),
            hashes: alloc::vec![world.state_hash()],
            keyframes: alloc::vec![world.snapshot()],
            work_at_keyframe: alloc::vec![Some(0)],
            cumulative_work: Some(0),
            presentation_keyframes: Vec::new(),
        }
    }

    /// Records one step without a work sample. Subsequent cumulative totals
    /// are unknown because a tick's work cannot be recovered from its world.
    pub fn record(&mut self, inputs: &TickInputs, after: &World) {
        self.cumulative_work = None;
        self.record_frame(inputs, after, after.state_hash());
    }

    /// Records one step, reusing the hash when the report includes it.
    pub fn record_step(&mut self, inputs: &TickInputs, after: &World, report: &TickReport) {
        self.record_step_with_fuel(inputs, after, report, 0);
    }

    /// Records the step's deterministic work, including externally measured guest fuel.
    pub fn record_step_with_fuel(
        &mut self,
        inputs: &TickInputs,
        after: &World,
        report: &TickReport,
        guest_fuel: u64,
    ) {
        self.cumulative_work = self.cumulative_work.map(|work| {
            work.saturating_add(phase_work(report))
                .saturating_add(guest_fuel)
        });
        let hash = if report.state_hash == 0 {
            after.state_hash()
        } else {
            report.state_hash
        };
        self.record_frame(inputs, after, hash);
    }

    fn record_frame(&mut self, inputs: &TickInputs, after: &World, hash: u64) {
        self.frames.push(inputs.clone());
        self.hashes.push(hash);
        if after.tick() % self.keyframe_every == 0 {
            self.push_keyframe(after, hash);
        }
    }

    fn push_keyframe(&mut self, world: &World, hash: u64) {
        self.keyframes.push(WorldSnapshot {
            world: world.clone(),
            hash,
        });
        self.work_at_keyframe.push(self.cumulative_work);
    }

    /// Adds a closing keyframe so the last segment can locate divergences.
    pub fn finish(&mut self, last: &World) {
        if self.keyframes.last().map(WorldSnapshot::tick) != Some(last.tick()) {
            self.push_keyframe(last, last.state_hash());
        }
    }

    /// Cumulative work samples in keyframe order, with unknown totals marked absent.
    pub fn work_at_keyframe(&self) -> &[Option<u64>] {
        &self.work_at_keyframe
    }

    /// Supplies or replaces an independently measured cumulative sample at a keyframe.
    pub fn record_work_sample(&mut self, tick: u64, work: u64) -> bool {
        let Ok(i) = self
            .keyframes
            .binary_search_by_key(&tick, WorldSnapshot::tick)
        else {
            return false;
        };
        if tick == 0 {
            return work == 0;
        }
        self.work_at_keyframe[i] = Some(work);
        true
    }

    /// Records presentation state at `tick`, replacing any previous entry at that tick.
    pub fn record_presentation(&mut self, tick: u64, state: &PresentationState) {
        let keyframe = PresentationKeyframe {
            tick,
            digest: presentation_digest(state),
            state: state.clone(),
        };
        match self
            .presentation_keyframes
            .binary_search_by_key(&tick, |frame| frame.tick)
        {
            Ok(index) => self.presentation_keyframes[index] = keyframe,
            Err(index) => self.presentation_keyframes.insert(index, keyframe),
        }
    }

    /// Returns the presentation keyframes in tick order.
    pub fn presentation_keyframes(&self) -> &[PresentationKeyframe] {
        &self.presentation_keyframes
    }

    /// Returns the digest recorded at exactly `tick`, if present.
    pub fn presentation_digest_at(&self, tick: u64) -> Option<u64> {
        let index = self
            .presentation_keyframes
            .binary_search_by_key(&tick, |frame| frame.tick)
            .ok()?;
        Some(self.presentation_keyframes[index].digest)
    }

    pub fn end_tick(&self) -> u64 {
        self.frames.len() as u64
    }
    pub fn initial_doc(&self) -> &Arc<SceneDoc> {
        &self.initial
    }
    pub fn hash_at(&self, tick: u64) -> Option<u64> {
        self.hashes.get(tick as usize).copied()
    }
    pub fn frame(&self, tick: u64) -> Option<&TickInputs> {
        self.frames.get(tick as usize)
    }
    /// Mutable access for fault-injection tools and tests.
    pub fn frame_mut(&mut self, tick: u64) -> Option<&mut TickInputs> {
        self.frames.get_mut(tick as usize)
    }
    pub fn keyframe_interval(&self) -> u64 {
        self.keyframe_every
    }
    pub fn keyframe_count(&self) -> usize {
        self.keyframes.len()
    }
    pub fn keyframe_ticks(&self) -> Vec<u64> {
        self.keyframes.iter().map(WorldSnapshot::tick).collect()
    }
    pub fn nearest_keyframe_tick(&self, tick: u64) -> Option<u64> {
        if tick > self.end_tick() {
            return None;
        }
        let idx = self.nearest_keyframe_index(tick);
        self.keyframes.get(idx).map(WorldSnapshot::tick)
    }
    pub fn segment_count(&self) -> usize {
        self.keyframes.len().saturating_sub(1).max(1)
    }

    fn nearest_keyframe_index(&self, tick: u64) -> usize {
        let after = self.keyframes.partition_point(|k| k.tick() <= tick);
        after.saturating_sub(1)
    }

    /// Fresh world from the initial scene, without any keyframe.
    pub fn instantiate(&self) -> Result<World, ReplayError> {
        validate_doc(&self.initial).map_err(|_| ReplayError::InvalidScene)?;
        let world = World::from_scene(&self.initial).map_err(|_| ReplayError::InvalidScene)?;
        Ok(world.with_seed(self.seed))
    }

    fn run(&self, world: &mut World, to: u64) -> Result<(), ReplayError> {
        while world.tick() < to {
            let t = world.tick();
            let frame = &self.frames[t as usize];
            let report = world
                .step(frame)
                .map_err(|fault| ReplayError::Step { tick: t, fault })?;
            let actual = report.state_hash;
            let expected = self.hashes[t as usize + 1];
            if actual != expected {
                return Err(ReplayError::Desync {
                    tick: t + 1,
                    expected,
                    actual,
                });
            }
        }
        Ok(())
    }

    /// World at `tick` together with seek statistics: finds the newest
    /// keyframe at or before `tick` via binary search, then steps forward,
    /// checking every recorded hash.
    pub fn seek_with_stats(&self, tick: u64) -> Result<(World, SeekStats), ReplayError> {
        if tick > self.end_tick() {
            return Err(ReplayError::TickOutOfRange {
                tick,
                end: self.end_tick(),
            });
        }
        let keyframe_index = self.nearest_keyframe_index(tick);
        let key = &self.keyframes[keyframe_index];
        let keyframe_tick = key.tick();
        let mut world = key.to_world();
        self.run(&mut world, tick)?;
        Ok((
            world,
            SeekStats {
                target_tick: tick,
                keyframe_tick,
                keyframe_index,
                replayed_ticks: tick - keyframe_tick,
            },
        ))
    }

    /// Moves `current` to `tick` and returns seek statistics. Steps forward
    /// directly without cloning a keyframe snapshot when `current` sits in
    /// `[nearest_keyframe_tick(tick), tick]` with a matching recorded hash;
    /// otherwise restores the nearest keyframe and steps forward.
    pub fn seek_from(&self, current: &mut World, tick: u64) -> Result<SeekStats, ReplayError> {
        if tick > self.end_tick() {
            return Err(ReplayError::TickOutOfRange {
                tick,
                end: self.end_tick(),
            });
        }
        let keyframe_index = self.nearest_keyframe_index(tick);
        let key = &self.keyframes[keyframe_index];
        let keyframe_tick = key.tick();
        let cur_tick = current.tick();
        let start_tick = if cur_tick <= tick
            && cur_tick >= keyframe_tick
            && self.hashes.get(cur_tick as usize).copied() == Some(current.state_hash())
        {
            cur_tick
        } else {
            current.restore(key);
            keyframe_tick
        };
        self.run(current, tick)?;
        Ok(SeekStats {
            target_tick: tick,
            keyframe_tick: start_tick,
            keyframe_index,
            replayed_ticks: tick - start_tick,
        })
    }

    /// World at `tick`: restores the newest keyframe at or before it, then
    /// steps forward, checking every recorded hash.
    pub fn seek(&self, tick: u64) -> Result<World, ReplayError> {
        self.seek_with_stats(tick).map(|(world, _)| world)
    }

    /// Re-runs a segment from its starting keyframe, checking every tick hash.
    pub fn verify_segment(&self, i: usize) -> SegmentVerdict {
        self.verify_segment_with_work(i, false)
    }

    /// Optionally compares recorded work against work performed by the world
    /// replay. The replay executes world steps and consumes no external guest fuel.
    pub fn verify_segment_with_work(&self, i: usize, check_work: bool) -> SegmentVerdict {
        self.verify_segment_inner(i, check_work, self, |_| None)
    }

    /// Compares a segment to a reference recording and reconstructs its first
    /// mismatching tick from the reference keyframe.
    pub fn verify_segment_against(&self, i: usize, reference: &ReplayTape) -> SegmentVerdict {
        self.verify_segment_inner(i, false, reference, |tick| {
            let from = self.keyframes[i].tick();
            let key = &reference.keyframes[reference.nearest_keyframe_index(from)];
            let mut world = key.to_world();
            reference.run(&mut world, tick).ok()?;
            Some(WorldSnapshot {
                world,
                hash: reference.hash_at(tick)?,
            })
        })
    }

    /// Uses an exact recorded snapshot when one is available at the first bad tick.
    pub fn verify_segment_with_snapshots(
        &self,
        i: usize,
        snapshot_at: impl Fn(u64) -> Option<WorldSnapshot>,
    ) -> SegmentVerdict {
        self.verify_segment_inner(i, false, self, snapshot_at)
    }

    fn verify_segment_inner(
        &self,
        i: usize,
        check_work: bool,
        reference: &ReplayTape,
        snapshot_at: impl Fn(u64) -> Option<WorldSnapshot>,
    ) -> SegmentVerdict {
        let from = self.keyframes[i].tick();
        let next = self.keyframes.get(i + 1);
        let to = next.map_or(self.end_tick(), WorldSnapshot::tick);
        let mut verdict = SegmentVerdict {
            segment: i,
            from_tick: from,
            to_tick: to,
            ok: true,
            mismatch: None,
            work_mismatch: None,
        };
        let start = if i == 0 {
            self.instantiate()
        } else {
            Ok(self.keyframes[i].to_world())
        };
        let expected = reference.hash_at(from).unwrap_or_default();
        let mut world = match start {
            Ok(w) => w,
            Err(_) => {
                verdict.ok = false;
                verdict.mismatch = Some(Mismatch {
                    tick: from,
                    expected,
                    actual: 0,
                    divergences: Vec::new(),
                });
                return verdict;
            }
        };
        let actual = if i == 0 {
            world.state_hash()
        } else {
            self.keyframes[i].state_hash()
        };
        if Some(actual) != reference.hash_at(from) {
            verdict.ok = false;
            verdict.mismatch = Some(Mismatch {
                tick: from,
                expected,
                actual,
                divergences: snapshot_at(from)
                    .filter(|s| s.tick() == from && s.state_hash() == expected)
                    .map_or_else(
                        || diff_worlds(&world, &self.keyframes[i]),
                        |s| diff_worlds(&world, s),
                    ),
            });
            return verdict;
        }

        let mut work = if check_work {
            self.work_at_keyframe[i]
        } else {
            None
        };
        while world.tick() < to {
            let t = world.tick();
            let expected_hash = reference.hash_at(t + 1);
            let expected = expected_hash.unwrap_or_default();
            let report = match world.step(&self.frames[t as usize]) {
                Ok(report) => report,
                Err(fault) => {
                    verdict.ok = false;
                    let mismatch = verdict.mismatch.get_or_insert_with(|| Mismatch {
                        tick: t,
                        expected,
                        actual: 0,
                        divergences: alloc::vec![FieldDivergence {
                            entity: None,
                            key: None,
                            component: "world",
                            field: "step_fault".into(),
                            left: alloc::format!("{fault:?}"),
                            right: "ok".into(),
                        }],
                    });
                    add_hash_witness(mismatch);
                    return verdict;
                }
            };
            work = work.map(|total| total.saturating_add(phase_work(&report)));
            let actual = report.state_hash;
            if Some(actual) != expected_hash && verdict.mismatch.is_none() {
                verdict.ok = false;
                let mut mismatch = Mismatch {
                    tick: t + 1,
                    expected,
                    actual,
                    divergences: Vec::new(),
                };
                if let Some(snapshot) = snapshot_at(mismatch.tick)
                    .filter(|s| s.tick() == mismatch.tick && Some(s.state_hash()) == expected_hash)
                {
                    mismatch.divergences = diff_worlds(&world, snapshot);
                    add_hash_witness(&mut mismatch);
                    verdict.mismatch = Some(mismatch);
                    return verdict;
                }
                verdict.mismatch = Some(mismatch);
            }
        }
        if let Some(m) = verdict.mismatch.as_mut() {
            if let Some(next) = next.filter(|s| Some(s.state_hash()) == reference.hash_at(to)) {
                m.divergences = diff_worlds(&world, next);
            }
            add_hash_witness(m);
        }
        if let (Some(actual), Some(Some(expected))) = (work, self.work_at_keyframe.get(i + 1)) {
            if *expected != actual {
                verdict.ok = false;
                verdict.work_mismatch = Some((*expected, actual));
            }
        }
        verdict
    }

    /// Serial verification over every segment.
    pub fn verify(&self) -> ReplayVerdict {
        self.fold_segments(|i| self.verify_segment(i))
    }

    /// Serial verification against a reference, stopping at the first mismatch.
    pub fn verify_against(&self, reference: &ReplayTape) -> ReplayVerdict {
        let first_mismatch = (0..self.segment_count())
            .find_map(|i| self.verify_segment_against(i, reference).mismatch);
        ReplayVerdict {
            ok: first_mismatch.is_none(),
            ticks: self.end_tick(),
            first_mismatch,
        }
    }

    fn fold_segments(&self, verify: impl Fn(usize) -> SegmentVerdict) -> ReplayVerdict {
        let segments: Vec<_> = (0..self.segment_count()).map(verify).collect();
        ReplayVerdict::from_segments(self.end_tick(), &segments)
    }

    /// Checks the recorded hashes and optionally the cumulative work at each keyframe.
    pub fn verify_with_work(&self, check_work: bool) -> WorkCheckOutcome {
        let segments: Vec<_> = (0..self.segment_count())
            .map(|i| self.verify_segment_with_work(i, check_work))
            .collect();
        let first_work_mismatch = segments.iter().find_map(|s| {
            s.work_mismatch.map(|(expected, actual)| WorkMismatch {
                tick: s.to_tick,
                expected,
                actual,
            })
        });
        let hashes = ReplayVerdict::from_segments(self.end_tick(), &segments);
        let work_ok = if first_work_mismatch.is_some() {
            Some(false)
        } else if check_work
            && hashes.ok
            && self.keyframes.last().map(WorldSnapshot::tick) == Some(self.end_tick())
            && self.work_at_keyframe.iter().all(Option::is_some)
        {
            Some(true)
        } else {
            None
        };
        WorkCheckOutcome {
            ok: hashes.ok,
            ticks: hashes.ticks,
            first_mismatch: hashes.first_mismatch,
            work_ok,
            first_work_mismatch,
        }
    }
}

fn phase_work(report: &TickReport) -> u64 {
    report.profile.phase_units.into_iter().map(u64::from).sum()
}

fn add_hash_witness(m: &mut Mismatch) {
    if m.divergences.is_empty() {
        m.divergences.push(FieldDivergence {
            entity: None,
            key: None,
            component: "world",
            field: "transient_hash".into(),
            left: alloc::format!("{:016x}", m.actual),
            right: alloc::format!("{:016x}", m.expected),
        });
    }
}
