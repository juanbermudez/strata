//! Replay tape: initial scene, per-tick inputs, per-tick hashes and periodic
//! keyframes. Keyframes split the tape into independently verifiable
//! segments; all segments passing proves the whole chain by induction.

use alloc::{sync::Arc, vec::Vec};

use crate::{
    diff_worlds,
    presentation::{presentation_digest, PresentationState},
    scene::{validate_doc, SceneDoc},
    FieldDivergence, StepFault, TickInputs, World, WorldSnapshot,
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
    /// Exact fields that differ from the next recorded keyframe.
    pub divergences: Vec<FieldDivergence>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentVerdict {
    pub segment: usize,
    pub from_tick: u64,
    pub to_tick: u64,
    pub ok: bool,
    pub mismatch: Option<Mismatch>,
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
            ok: first_mismatch.is_none(),
            ticks,
            first_mismatch,
        }
    }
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
            presentation_keyframes: Vec::new(),
        }
    }

    /// Records one step: the inputs and the world after the step.
    pub fn record(&mut self, inputs: &TickInputs, after: &World) {
        self.frames.push(inputs.clone());
        self.hashes.push(after.state_hash());
        if after.tick() % self.keyframe_every == 0 {
            self.keyframes.push(after.snapshot());
        }
    }

    /// Records one step along with its `TickReport` for downstream hash reuse and work tracking.
    pub fn record_step(&mut self, inputs: &TickInputs, after: &World, _report: &crate::TickReport) {
        self.record(inputs, after);
    }

    /// Adds a closing keyframe so the last segment can locate divergences.
    pub fn finish(&mut self, last: &World) {
        if self.keyframes.last().map(WorldSnapshot::tick) != Some(last.tick()) {
            self.keyframes.push(last.snapshot());
        }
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
            world
                .step(frame)
                .map_err(|fault| ReplayError::Step { tick: t, fault })?;
            let actual = world.state_hash();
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

    /// Re-runs segment `i` from its keyframe (segment 0 from a fresh
    /// instantiation) to the next keyframe, checking every tick hash.
    pub fn verify_segment(&self, i: usize) -> SegmentVerdict {
        let from = self.keyframes.get(i).map_or(0, WorldSnapshot::tick);
        let to = self
            .keyframes
            .get(i + 1)
            .map_or(self.end_tick(), WorldSnapshot::tick);
        let mut verdict = SegmentVerdict {
            segment: i,
            from_tick: from,
            to_tick: to,
            ok: true,
            mismatch: None,
        };
        let start = if i == 0 {
            self.instantiate()
        } else {
            Ok(self.keyframes[i].to_world())
        };
        let mut world = match start {
            Ok(w) => w,
            Err(_) => {
                verdict.ok = false;
                verdict.mismatch = Some(Mismatch {
                    tick: from,
                    expected: self.hashes[from as usize],
                    actual: 0,
                    divergences: Vec::new(),
                });
                return verdict;
            }
        };
        if world.state_hash() != self.hashes[from as usize] {
            verdict.ok = false;
            verdict.mismatch = Some(Mismatch {
                tick: from,
                expected: self.hashes[from as usize],
                actual: world.state_hash(),
                divergences: diff_worlds(&world, &self.keyframes[i]),
            });
            return verdict;
        }
        while world.tick() < to {
            let t = world.tick();
            if let Err(fault) = world.step(&self.frames[t as usize]) {
                verdict.ok = false;
                verdict.mismatch = Some(Mismatch {
                    tick: t,
                    expected: self.hashes[t as usize + 1],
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
                return verdict;
            }
            let actual = world.state_hash();
            let expected = self.hashes[t as usize + 1];
            if actual != expected && verdict.mismatch.is_none() {
                verdict.ok = false;
                verdict.mismatch = Some(Mismatch {
                    tick: t + 1,
                    expected,
                    actual,
                    divergences: Vec::new(),
                });
            }
        }
        if let (Some(m), Some(next)) = (verdict.mismatch.as_mut(), self.keyframes.get(i + 1)) {
            m.divergences = diff_worlds(&world, next);
        }
        verdict
    }

    /// Serial verification over every segment.
    pub fn verify(&self) -> ReplayVerdict {
        let segments: Vec<SegmentVerdict> = (0..self.segment_count())
            .map(|i| self.verify_segment(i))
            .collect();
        ReplayVerdict::from_segments(self.end_tick(), &segments)
    }
}
