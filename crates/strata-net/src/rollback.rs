//! Deterministic rollback session.
//!
//! The session owns prediction, correction and the confirmation cursor; the
//! caller owns the world and the transport.
//!
//! Tick `t` advances the world from the state after `t-1` to the state after
//! `t`. Tick zero is the starting checkpoint, so the first input tick is 1.
//!
//! * **Prediction.** An unconfirmed seat repeats its last used sample. Samples
//!   are levels (held buttons and axes) plus a change counter, so a seat that
//!   does not change its controls is predicted exactly.
//! * **Correction.** When a new authoritative fact changes the row a tick was
//!   simulated with, the session restores the snapshot taken after `m-1` for
//!   the earliest such tick `m` and replays `m..=current` with corrected rows.
//! * **Authority.** With [`InputAuthority::Peers`] every seat is active and a
//!   tick confirms once every seat's sample has arrived. With
//!   [`InputAuthority::Relay`] a tick confirms once a relay bundle seals it;
//!   seats without a record hold their previous sample, and enter/leave
//!   records change membership.

use crate::wire::{
    CompactInput8B, Generation, RecordOp, RedundantInputDatagram, RoomBundlePacket, RoomEpoch,
    RoomId, SeatId, SeatKey, StateHash, Tick, TickDigestVote, WireError, MAX_REDUNDANCY, MAX_SEATS,
};
use alloc::{collections::BTreeMap, vec, vec::Vec};

/// One seat's input for one tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeatInput {
    Active(CompactInput8B),
    Vacant,
}

/// A deterministic simulation the session can save, restore and replay.
pub trait RollbackWorld {
    type Snapshot: Clone;
    fn save(&self) -> Self::Snapshot;
    fn restore(&mut self, snapshot: &Self::Snapshot);
    /// Advances one tick. `inputs[i]` is seat `i`'s input, in seat order.
    fn advance(&mut self, tick: Tick, inputs: &[SeatInput]);
    fn state_hash(&self) -> StateHash;
    /// Writes the seat row the world last advanced with and returns `true`.
    ///
    /// Relay-authority late joins need this row: a sealed tick without a
    /// record for a seat holds that seat's previous sample. Worlds that do
    /// not store it keep the default and can only late-join peer sessions.
    fn held_inputs(&self, _out: &mut [SeatInput]) -> bool {
        false
    }
}

/// Who decides the input row of a tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputAuthority {
    /// Every seat is active from tick 1; tick `t` confirms once each seat's
    /// sample for `t` has arrived through [`RollbackSession::ingest_remote_input`].
    Peers,
    /// Every seat starts vacant; ticks confirm when a complete relay bundle
    /// arrives through [`RollbackSession::ingest_room_bundle`].
    Relay,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RollbackConfig {
    /// Seats in the room, `1..=1024`.
    pub max_seats: u16,
    pub local_seat: SeatId,
    /// Unconfirmed ticks the session may simulate ahead, `0..=120`.
    pub prediction_horizon: u8,
    /// Retained input rows and post-tick hashes. Must exceed the horizon by
    /// at least two; it also bounds how far ahead remote input is accepted.
    pub history_len: usize,
}

/// Largest prediction horizon a session accepts.
pub const MAX_PREDICTION_HORIZON: u8 = 120;
/// Largest retained history a session accepts.
pub const MAX_HISTORY_LEN: usize = 4096;

impl RollbackConfig {
    pub fn validate(&self) -> Result<(), RollbackError> {
        let seats_ok = (1..=MAX_SEATS).contains(&self.max_seats);
        let local_ok = self.local_seat.0 < self.max_seats;
        let horizon_ok = self.prediction_horizon <= MAX_PREDICTION_HORIZON;
        let history_ok = self.history_len >= usize::from(self.prediction_horizon) + 2
            && self.history_len >= MAX_REDUNDANCY
            && self.history_len <= MAX_HISTORY_LEN;
        if seats_ok && local_ok && horizon_ok && history_ok {
            Ok(())
        } else {
            Err(RollbackError::InvalidConfig)
        }
    }
}

/// Outcome of one session step.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RollbackStepStats {
    /// Ticks re-simulated by a correction in this step.
    pub rolled_back_ticks: u32,
    pub confirmed_up_to: Tick,
    pub current_tick: Tick,
    /// New authoritative samples or records stored by this step.
    pub accepted_samples: u32,
    /// Samples or bundle parts that were already known.
    pub duplicate_samples: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DigestCheckOutcome {
    Match,
    /// The tick is not confirmed locally yet.
    Pending,
    /// The local hash for the tick is no longer retained.
    Expired,
    Desync {
        tick: Tick,
        expected: StateHash,
        actual: StateHash,
        peer_seat: SeatId,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RollbackError {
    InvalidConfig,
    /// The call does not match the session's [`InputAuthority`].
    WrongAuthority,
    SeatOutOfRange(u16),
    GenerationMismatch {
        seat: SeatId,
    },
    /// The tick lies beyond the retained window ahead of the confirmed tick.
    BeyondWindow {
        tick: Tick,
    },
    /// A second, different sample arrived for the same seat and tick.
    ConflictingInput {
        tick: Tick,
        seat: SeatId,
    },
    /// A bundle part disagrees with parts already received.
    ConflictingBundle {
        tick: Tick,
    },
    /// The prediction horizon is exhausted; wait for confirmations.
    PredictionStalled,
    CheckpointHashMismatch {
        expected: StateHash,
        actual: StateHash,
    },
    /// A relay late join needs [`RollbackWorld::held_inputs`].
    MissingInputRow,
    Wire(WireError),
}

impl From<WireError> for RollbackError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

const NO_TICK: u64 = u64::MAX;

#[derive(Clone, Copy, Debug)]
struct PendingBundle {
    tick_count: u8,
    parts: u8,
    total_records: u16,
    received_parts: u64,
}

pub struct RollbackSession<W: RollbackWorld> {
    world: W,
    config: RollbackConfig,
    authority: InputAuthority,
    seats: usize,
    ring: usize,
    current: u64,
    confirmed: u64,
    /// Per row: the tick it holds, or `NO_TICK`.
    tags: Vec<u64>,
    /// Per row: post-tick hash once simulated.
    hashes: Vec<StateHash>,
    /// Per row: relay bundle sealed this tick.
    sealed: Vec<bool>,
    /// Per row: number of seats with a direct sample (peer authority).
    direct_count: Vec<u16>,
    /// Per cell (`row * seats + seat`): the row the world advanced with.
    used: Vec<SeatInput>,
    /// Per cell: sample received directly from the seat owner.
    direct: Vec<Option<CompactInput8B>>,
    /// Per cell: authoritative relay record.
    auth: Vec<Option<RecordOp>>,
    /// Snapshots after ticks `current - horizon - 1 ..= current`.
    snapshots: Vec<Option<(Tick, W::Snapshot, StateHash)>>,
    pending: BTreeMap<u64, PendingBundle>,
    local_recent: [(u64, CompactInput8B); MAX_REDUNDANCY],
}

impl<W: RollbackWorld> RollbackSession<W> {
    /// Starts at tick zero from the world's current state.
    pub fn new(
        world: W,
        config: RollbackConfig,
        authority: InputAuthority,
    ) -> Result<Self, RollbackError> {
        config.validate()?;
        let seats = usize::from(config.max_seats);
        let ring = config.history_len;
        let snapshot_len = usize::from(config.prediction_horizon) + 2;
        let mut session = Self {
            world,
            config,
            authority,
            seats,
            ring,
            current: 0,
            confirmed: 0,
            tags: vec![NO_TICK; ring],
            hashes: vec![StateHash(0); ring],
            sealed: vec![false; ring],
            direct_count: vec![0; ring],
            used: vec![SeatInput::Vacant; ring * seats],
            direct: vec![None; ring * seats],
            auth: vec![None; ring * seats],
            snapshots: (0..snapshot_len).map(|_| None).collect(),
            pending: BTreeMap::new(),
            local_recent: [(NO_TICK, CompactInput8B::NEUTRAL); MAX_REDUNDANCY],
        };
        let initial = match authority {
            InputAuthority::Peers => SeatInput::Active(CompactInput8B::NEUTRAL),
            InputAuthority::Relay => SeatInput::Vacant,
        };
        let hash = session.world.state_hash();
        session.install_baseline(0, None, hash, |row| row.fill(initial));
        Ok(session)
    }

    pub fn world(&self) -> &W {
        &self.world
    }

    pub fn config(&self) -> &RollbackConfig {
        &self.config
    }

    pub fn authority(&self) -> InputAuthority {
        self.authority
    }

    pub fn current_tick(&self) -> Tick {
        Tick(self.current)
    }

    pub fn confirmed_tick(&self) -> Tick {
        Tick(self.confirmed)
    }

    /// True when [`Self::advance_local`] would simulate another tick.
    pub fn can_advance(&self) -> bool {
        let next = self.current + 1;
        next - self.confirmed <= u64::from(self.config.prediction_horizon)
            || (self.confirmed == self.current && self.confirmable(next))
    }

    /// Records the local seat's sample for the next tick and simulates it,
    /// predicting every unconfirmed remote seat.
    pub fn advance_local(
        &mut self,
        local: CompactInput8B,
    ) -> Result<RollbackStepStats, RollbackError> {
        if !local.is_wire_valid() {
            return Err(WireError::AxisRange.into());
        }
        if !self.can_advance() {
            return Err(RollbackError::PredictionStalled);
        }
        let tick = self.current + 1;
        let seat = self.config.local_seat;
        if let Some(existing) = self.direct_cell(tick, seat.index()) {
            if existing != local {
                return Err(RollbackError::ConflictingInput {
                    tick: Tick(tick),
                    seat,
                });
            }
        }
        self.ensure_row(tick);
        self.store_direct(tick, seat.index(), local);
        self.local_recent[(tick % MAX_REDUNDANCY as u64) as usize] = (tick, local);
        self.simulate(tick);
        self.current = tick;
        self.advance_confirmed();
        Ok(self.stats(0, 0, 0))
    }

    /// Builds the local redundant datagram for the newest `redundancy` ticks.
    pub fn local_datagram(
        &self,
        room: RoomId,
        epoch: RoomEpoch,
        key: SeatKey,
        redundancy: u8,
    ) -> Option<RedundantInputDatagram> {
        let mut samples = [CompactInput8B::NEUTRAL; MAX_REDUNDANCY];
        let mut count = 0;
        let wanted = usize::from(redundancy).min(MAX_REDUNDANCY);
        for (age, slot) in samples[..wanted].iter_mut().enumerate() {
            let Some(tick) = self.current.checked_sub(age as u64).filter(|t| *t > 0) else {
                break;
            };
            let (tag, sample) = self.local_recent[(tick % MAX_REDUNDANCY as u64) as usize];
            if tag != tick {
                break;
            }
            *slot = sample;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        RedundantInputDatagram::new(room, epoch, key, Tick(self.current), &samples[..count]).ok()
    }

    /// Stores a peer's redundant samples and corrects any misprediction.
    ///
    /// Samples at or before the confirmed tick are counted as duplicates.
    /// The call validates every sample before mutating state.
    pub fn ingest_remote_input(
        &mut self,
        datagram: &RedundantInputDatagram,
    ) -> Result<RollbackStepStats, RollbackError> {
        if self.authority != InputAuthority::Peers {
            return Err(RollbackError::WrongAuthority);
        }
        let seat = datagram.seat.seat;
        if seat.index() >= self.seats {
            return Err(RollbackError::SeatOutOfRange(seat.0));
        }
        if datagram.seat.generation != Generation::FIRST {
            return Err(RollbackError::GenerationMismatch { seat });
        }
        for (tick, sample) in datagram.samples() {
            if tick.0 <= self.confirmed {
                continue;
            }
            self.check_window(tick.0)?;
            if self
                .direct_cell(tick.0, seat.index())
                .is_some_and(|known| known != sample)
            {
                return Err(RollbackError::ConflictingInput { tick, seat });
            }
        }
        let (mut accepted, mut duplicates) = (0, 0);
        let mut earliest: Option<u64> = None;
        for (tick, sample) in datagram.samples() {
            let tick = tick.0;
            if tick <= self.confirmed || self.direct_cell(tick, seat.index()).is_some() {
                duplicates += 1;
                continue;
            }
            self.ensure_row(tick);
            self.store_direct(tick, seat.index(), sample);
            accepted += 1;
            if tick <= self.current && self.cell_mispredicted(tick, seat.index()) {
                earliest = Some(earliest.map_or(tick, |e| e.min(tick)));
            }
        }
        let rolled = self.correct_from(earliest);
        self.advance_confirmed();
        Ok(self.stats(rolled, accepted, duplicates))
    }

    /// Stores one relay bundle part. Once every part of a bundle has arrived
    /// its ticks are sealed and any misprediction is corrected.
    pub fn ingest_room_bundle(
        &mut self,
        packet: &RoomBundlePacket,
    ) -> Result<RollbackStepStats, RollbackError> {
        if self.authority != InputAuthority::Relay {
            return Err(RollbackError::WrongAuthority);
        }
        packet.validate()?;
        let base = packet.base_tick.0;
        let last = packet.last_tick().0;
        if last <= self.confirmed {
            return Ok(self.stats(0, 0, 1));
        }
        self.check_window(last)?;
        for record in &packet.records {
            if record.seat.index() >= self.seats {
                return Err(RollbackError::SeatOutOfRange(record.seat.0));
            }
        }
        let shape = PendingBundle {
            tick_count: packet.tick_count,
            parts: packet.parts,
            total_records: packet.total_records,
            received_parts: 0,
        };
        let part_bit = 1u64 << packet.part;
        let entry = self.pending.get(&base).copied().unwrap_or(shape);
        if (entry.tick_count, entry.parts, entry.total_records)
            != (shape.tick_count, shape.parts, shape.total_records)
        {
            return Err(RollbackError::ConflictingBundle {
                tick: packet.base_tick,
            });
        }
        if entry.received_parts & part_bit != 0 {
            return Ok(self.stats(0, 0, 1));
        }
        for record in &packet.records {
            let tick = base + u64::from(record.tick_delta);
            if tick > self.confirmed && self.auth_cell(tick, record.seat.index()).is_some() {
                return Err(RollbackError::ConflictingBundle { tick: Tick(tick) });
            }
        }

        let mut accepted = 0;
        for record in &packet.records {
            let tick = base + u64::from(record.tick_delta);
            if tick <= self.confirmed {
                continue;
            }
            self.ensure_row(tick);
            let slot = self.slot(tick);
            self.auth[slot * self.seats + record.seat.index()] = Some(record.op);
            accepted += 1;
        }
        let received = entry.received_parts | part_bit;
        let all_parts = if entry.parts == 64 {
            u64::MAX
        } else {
            (1u64 << entry.parts) - 1
        };
        let mut earliest: Option<u64> = None;
        if received == all_parts {
            self.pending.remove(&base);
            for tick in base.max(self.confirmed + 1)..=last {
                self.ensure_row(tick);
                let slot = self.slot(tick);
                self.sealed[slot] = true;
                if tick <= self.current && earliest.is_none() {
                    let any = (0..self.seats).any(|seat| self.cell_mispredicted(tick, seat));
                    if any {
                        earliest = Some(tick);
                    }
                }
            }
        } else {
            self.pending.insert(
                base,
                PendingBundle {
                    received_parts: received,
                    ..entry
                },
            );
        }
        let rolled = self.correct_from(earliest);
        self.advance_confirmed();
        Ok(self.stats(rolled, accepted, 0))
    }

    /// Replaces the session state with a confirmed checkpoint taken after
    /// `tick`. The checkpoint is verified against `expected_hash` before any
    /// session state changes; on mismatch the world is restored unchanged.
    pub fn load_late_join_checkpoint(
        &mut self,
        tick: Tick,
        snapshot: W::Snapshot,
        expected_hash: StateHash,
    ) -> Result<(), RollbackError> {
        let backup = self.world.save();
        self.world.restore(&snapshot);
        let actual = self.world.state_hash();
        if actual != expected_hash {
            self.world.restore(&backup);
            return Err(RollbackError::CheckpointHashMismatch {
                expected: expected_hash,
                actual,
            });
        }
        let mut row = vec![SeatInput::Vacant; self.seats];
        if !self.world.held_inputs(&mut row) {
            match self.authority {
                InputAuthority::Peers => row.fill(SeatInput::Active(CompactInput8B::NEUTRAL)),
                InputAuthority::Relay => {
                    self.world.restore(&backup);
                    return Err(RollbackError::MissingInputRow);
                }
            }
        }
        self.tags.fill(NO_TICK);
        self.pending.clear();
        self.snapshots.iter_mut().for_each(|s| *s = None);
        self.local_recent = [(NO_TICK, CompactInput8B::NEUTRAL); MAX_REDUNDANCY];
        self.install_baseline(tick.0, Some(snapshot), actual, |dst| {
            dst.copy_from_slice(&row)
        });
        Ok(())
    }

    /// Compares a peer's post-tick hash with the local confirmed hash.
    pub fn verify_peer_digest(
        &self,
        tick: Tick,
        peer_seat: SeatId,
        peer_hash: StateHash,
    ) -> DigestCheckOutcome {
        if tick.0 > self.confirmed {
            return DigestCheckOutcome::Pending;
        }
        let Some(expected) = self.local_digest(tick) else {
            return DigestCheckOutcome::Expired;
        };
        if expected == peer_hash {
            DigestCheckOutcome::Match
        } else {
            DigestCheckOutcome::Desync {
                tick,
                expected,
                actual: peer_hash,
                peer_seat,
            }
        }
    }

    /// Local post-tick hash for a confirmed, retained tick.
    pub fn local_digest(&self, tick: Tick) -> Option<StateHash> {
        (tick.0 <= self.confirmed && self.has_row(tick.0)).then(|| self.hashes[self.slot(tick.0)])
    }

    /// Local digest report for a confirmed tick.
    pub fn digest_vote(
        &self,
        room: RoomId,
        epoch: RoomEpoch,
        seat: SeatKey,
        tick: Tick,
    ) -> Option<TickDigestVote> {
        self.local_digest(tick).map(|state_hash| TickDigestVote {
            room,
            epoch,
            seat,
            tick,
            state_hash,
        })
    }

    /// Snapshot after a confirmed tick, if still retained. Donors serve this
    /// to late joiners.
    pub fn checkpoint_at(&self, tick: Tick) -> Option<(&W::Snapshot, StateHash)> {
        if tick.0 > self.confirmed {
            return None;
        }
        match &self.snapshots[self.snapshot_slot(tick.0)] {
            Some((tag, snapshot, hash)) if *tag == tick => Some((snapshot, *hash)),
            _ => None,
        }
    }

    /// The row the world last advanced tick `tick` with, if retained.
    pub fn used_inputs(&self, tick: Tick) -> Option<&[SeatInput]> {
        (tick.0 <= self.current && self.has_row(tick.0)).then(|| {
            let slot = self.slot(tick.0);
            &self.used[slot * self.seats..(slot + 1) * self.seats]
        })
    }

    // -- internals ---------------------------------------------------------

    fn stats(&self, rolled: u64, accepted: u32, duplicates: u32) -> RollbackStepStats {
        RollbackStepStats {
            rolled_back_ticks: u32::try_from(rolled).unwrap_or(u32::MAX),
            confirmed_up_to: Tick(self.confirmed),
            current_tick: Tick(self.current),
            accepted_samples: accepted,
            duplicate_samples: duplicates,
        }
    }

    fn install_baseline(
        &mut self,
        tick: u64,
        snapshot: Option<W::Snapshot>,
        hash: StateHash,
        fill_row: impl FnOnce(&mut [SeatInput]),
    ) {
        self.current = tick;
        self.confirmed = tick;
        self.ensure_row(tick);
        let slot = self.slot(tick);
        fill_row(&mut self.used[slot * self.seats..(slot + 1) * self.seats]);
        self.sealed[slot] = true;
        self.hashes[slot] = hash;
        let snapshot = snapshot.unwrap_or_else(|| self.world.save());
        let index = self.snapshot_slot(tick);
        self.snapshots[index] = Some((Tick(tick), snapshot, hash));
    }

    fn slot(&self, tick: u64) -> usize {
        (tick % self.ring as u64) as usize
    }

    fn snapshot_slot(&self, tick: u64) -> usize {
        (tick % self.snapshots.len() as u64) as usize
    }

    fn has_row(&self, tick: u64) -> bool {
        self.tags[self.slot(tick)] == tick
    }

    fn check_window(&self, tick: u64) -> Result<(), RollbackError> {
        if tick - self.confirmed >= self.ring as u64 {
            Err(RollbackError::BeyondWindow { tick: Tick(tick) })
        } else {
            Ok(())
        }
    }

    /// Claims the row for `tick`. Callers keep `confirmed < tick <
    /// confirmed + ring` (or install a baseline), so any evicted row is older
    /// than the confirmed tick.
    fn ensure_row(&mut self, tick: u64) {
        let slot = self.slot(tick);
        if self.tags[slot] == tick {
            return;
        }
        self.tags[slot] = tick;
        self.sealed[slot] = false;
        self.direct_count[slot] = 0;
        self.hashes[slot] = StateHash(0);
        let cells = slot * self.seats..(slot + 1) * self.seats;
        self.direct[cells.clone()].fill(None);
        self.auth[cells].fill(None);
    }

    fn direct_cell(&self, tick: u64, seat: usize) -> Option<CompactInput8B> {
        if self.has_row(tick) {
            self.direct[self.slot(tick) * self.seats + seat]
        } else {
            None
        }
    }

    fn auth_cell(&self, tick: u64, seat: usize) -> Option<RecordOp> {
        if self.has_row(tick) {
            self.auth[self.slot(tick) * self.seats + seat]
        } else {
            None
        }
    }

    fn store_direct(&mut self, tick: u64, seat: usize, sample: CompactInput8B) {
        let slot = self.slot(tick);
        let cell = &mut self.direct[slot * self.seats + seat];
        if cell.is_none() {
            self.direct_count[slot] += 1;
        }
        *cell = Some(sample);
    }

    fn confirmable(&self, tick: u64) -> bool {
        if !self.has_row(tick) {
            return false;
        }
        let slot = self.slot(tick);
        match self.authority {
            InputAuthority::Peers => usize::from(self.direct_count[slot]) == self.seats,
            InputAuthority::Relay => self.sealed[slot],
        }
    }

    fn advance_confirmed(&mut self) {
        while self.confirmed < self.current && self.confirmable(self.confirmed + 1) {
            self.confirmed += 1;
        }
    }

    /// The input seat `seat` should use at `tick`, given its previous input.
    fn resolve_cell(&self, tick: u64, seat: usize, previous: SeatInput) -> SeatInput {
        let slot = self.slot(tick);
        let cell = slot * self.seats + seat;
        if self.authority == InputAuthority::Relay && self.sealed[slot] {
            return match self.auth[cell] {
                None => previous,
                Some(RecordOp::Sample(sample)) => SeatInput::Active(sample),
                Some(RecordOp::Enter(_)) => SeatInput::Active(CompactInput8B::NEUTRAL),
                Some(RecordOp::Leave(_)) => SeatInput::Vacant,
            };
        }
        match (previous, self.direct[cell]) {
            (SeatInput::Vacant, _) => SeatInput::Vacant,
            (SeatInput::Active(_), Some(sample)) => SeatInput::Active(sample),
            (active, None) => active,
        }
    }

    fn previous_cell(&self, tick: u64, seat: usize) -> SeatInput {
        self.used[self.slot(tick - 1) * self.seats + seat]
    }

    /// True when the facts now known for `(tick, seat)` differ from the
    /// input the world used. Valid while every earlier row is unchanged.
    fn cell_mispredicted(&self, tick: u64, seat: usize) -> bool {
        let previous = self.previous_cell(tick, seat);
        self.resolve_cell(tick, seat, previous) != self.used[self.slot(tick) * self.seats + seat]
    }

    fn simulate(&mut self, tick: u64) {
        let slot = self.slot(tick);
        for seat in 0..self.seats {
            let previous = self.previous_cell(tick, seat);
            let value = self.resolve_cell(tick, seat, previous);
            self.used[slot * self.seats + seat] = value;
        }
        let row = slot * self.seats..(slot + 1) * self.seats;
        self.world.advance(Tick(tick), &self.used[row]);
        let hash = self.world.state_hash();
        self.hashes[slot] = hash;
        let index = self.snapshot_slot(tick);
        self.snapshots[index] = Some((Tick(tick), self.world.save(), hash));
    }

    /// Restores the snapshot before `earliest` and replays to the current
    /// tick. Returns the number of replayed ticks.
    fn correct_from(&mut self, earliest: Option<u64>) -> u64 {
        let Some(first) = earliest else {
            return 0;
        };
        let index = self.snapshot_slot(first - 1);
        match &self.snapshots[index] {
            Some((tag, snapshot, _)) if tag.0 == first - 1 => self.world.restore(snapshot),
            // The horizon invariant keeps every tick after the confirmed one
            // within the snapshot ring.
            _ => unreachable!("snapshot for tick {} evicted inside the horizon", first - 1),
        }
        for tick in first..=self.current {
            self.simulate(tick);
        }
        self.current - first + 1
    }
}
