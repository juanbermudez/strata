//! Preallocated pure input relay.
//!
//! The relay admits seats, deduplicates redundant input datagrams into a
//! fixed tick ring, seals each tick into one encoded [`RoomBundlePacket`]
//! publication shared by every recipient, and tallies post-tick digest votes.
//! It never runs the simulation.
//!
//! Every table is sized from [`RelayLimits`] at construction. Ingestion,
//! sealing and vote evaluation index those tables directly and never allocate.

use crate::{ConfigError, ServerConfig, ShardDrainState};
use std::{
    io,
    net::{SocketAddr, UdpSocket},
    time::Instant,
};
use strata_core::Pcg32;
use strata_net::{
    encode_bundle_parts, peek_header, split_datagrams, CompactInput8B, Generation, PacketKind,
    RecordOp, RedundantInputDatagram, RoomBundleRecord, RoomEpoch, RoomId, SeatId, SeatKey,
    StateHash, Tick, TickDigestVote, WireError, BUNDLE_PREFIX_LEN, BUNDLE_RECORD_LEN,
    MAX_DATAGRAM_LEN, MAX_RECORDS_PER_PART, MAX_SEATS,
};

const NO_SESSION: u32 = u32::MAX;
const NO_TICK: u64 = u64::MAX;
const MEMBER_STEADY: u8 = 0;
const MEMBER_ENTER: u8 = 1;
const MEMBER_LEAVE: u8 = 2;
/// Vote rounds retained per room.
pub const VOTE_PLANES: usize = 8;

/// Capacity of a relay. Every table is reserved from these numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RelayLimits {
    pub max_sessions: usize,
    pub max_rooms: usize,
    pub max_seats_per_room: usize,
    /// Open ticks per room the sample ring can hold ahead of the next seal.
    pub tick_ring_len: usize,
}

impl RelayLimits {
    /// 256 rooms of 20 seats: 5,120 sessions.
    pub const fn massive_5k_rooms() -> Self {
        Self {
            max_sessions: 5120,
            max_rooms: 256,
            max_seats_per_room: 20,
            tick_ring_len: 128,
        }
    }

    /// One room of 1,024 seats.
    pub const fn single_room_1024() -> Self {
        Self {
            max_sessions: 1024,
            max_rooms: 1,
            max_seats_per_room: 1024,
            tick_ring_len: 128,
        }
    }

    pub fn validate(&self) -> Result<(), RelayError> {
        let ok = self.max_sessions >= 1
            && self.max_sessions < NO_SESSION as usize
            && (1..=usize::from(u16::MAX)).contains(&self.max_rooms)
            && (1..=usize::from(MAX_SEATS)).contains(&self.max_seats_per_room)
            && (4..=4096).contains(&self.tick_ring_len);
        if ok {
            Ok(())
        } else {
            Err(RelayError::InvalidLimits)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RelayError {
    Config(ConfigError),
    InvalidLimits,
    /// The shard drain state forbids this operation.
    Drain,
    /// No free session slot, or `ServerConfig::max_clients` reached.
    Capacity,
    /// Every room slot is in use.
    RoomCapacity,
    RoomExists,
    UnknownRoom,
    SeatOutOfRange,
    /// The seat is occupied or its departure has not been sealed yet.
    SeatBusy,
    /// The seat's generation counter is exhausted for this relay.
    GenerationExhausted,
    UnknownSession,
    /// The packet names a different room or epoch than the session's lease.
    WrongRoom,
    /// The packet names a different seat or an older generation.
    StaleSeat,
    UnexpectedKind(PacketKind),
    /// Ticks seal strictly in order.
    SealOutOfOrder {
        expected: Tick,
    },
    /// Votes are accepted only for sealed ticks inside the lease.
    VoteOutOfRange,
    /// The datagram arrived from an endpoint other than the session's.
    EndpointMismatch,
    Wire(WireError),
    Io(io::ErrorKind),
}

impl From<WireError> for RelayError {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

impl From<ConfigError> for RelayError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionState {
    Free,
    Active,
}

/// One preallocated session row.
#[derive(Clone, Copy, Debug)]
pub struct SessionSlot {
    pub state: SessionState,
    pub room_slot: u16,
    pub seat: SeatId,
    pub generation: u32,
    /// The tick whose bundle carries this lease's `Enter` record. Samples at
    /// or before it are ignored.
    pub enter_tick: Tick,
    pub endpoint: Option<SocketAddr>,
}

impl SessionSlot {
    const FREE: Self = Self {
        state: SessionState::Free,
        room_slot: 0,
        seat: SeatId(0),
        generation: 0,
        enter_tick: Tick(0),
        endpoint: None,
    };
}

#[derive(Clone, Copy, Debug)]
struct RoomSlot {
    open: bool,
    id: RoomId,
    epoch: RoomEpoch,
    seats: u16,
    next_seal: u64,
}

/// A granted lease.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Admission {
    pub session_idx: u32,
    pub key: SeatKey,
    pub enter_tick: Tick,
}

/// Per-datagram ingestion result. Each redundant slot is classified
/// independently.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct IngestOutcome {
    /// New samples stored for an open tick.
    pub accepted: u8,
    /// Byte-identical repeats of a stored sample.
    pub duplicates: u8,
    /// Different bytes for a stored sample; the first value is kept.
    pub conflicts: u8,
    /// Samples for ticks already sealed.
    pub late: u8,
    /// Samples beyond the open tick ring.
    pub early: u8,
    /// Samples at or before the lease's enter tick.
    pub inactive: u8,
    pub vote: Option<VoteRecord>,
}

/// Running totals since construction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RelayCounters {
    pub datagrams: u64,
    pub accepted_samples: u64,
    pub duplicate_samples: u64,
    pub conflicting_samples: u64,
    pub late_samples: u64,
    pub early_samples: u64,
    pub inactive_samples: u64,
    pub votes: u64,
    pub sealed_ticks: u64,
    pub records_emitted: u64,
    pub publication_bytes: u64,
}

// ---------------------------------------------------------------------------
// Quorum hash checker
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VoteRecord {
    Accepted,
    /// The same seat already reported the same hash for the tick.
    Duplicate,
    /// The seat reported two different hashes; its vote is discarded.
    Equivocation,
    /// The tick's vote plane was already reused by a newer round.
    Expired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuorumVerdict {
    /// A strict majority of eligible voters agree and nobody dissents.
    Agreement {
        tick: Tick,
        hash: StateHash,
        votes: u16,
    },
    /// A strict majority agree; [`QuorumHashChecker::dissenters`] lists
    /// every seat that reported another hash, in seat order.
    Desync {
        tick: Tick,
        majority: StateHash,
        dissenting: u16,
    },
    /// Too few identical votes, a tie, or an expired round.
    NoQuorum {
        tick: Tick,
        votes: u16,
        eligible: u16,
    },
}

#[derive(Clone, Copy, Debug)]
struct VoteCell {
    hash: u64,
    generation: u32,
    status: u8,
}

const VOTE_EMPTY: u8 = 0;
const VOTE_CAST: u8 = 1;
const VOTE_EQUIVOCATED: u8 = 2;

/// Fixed vote planes per room. Never runs physics: it only compares the
/// hashes peers report for confirmed ticks.
///
/// A majority cannot identify a faulty input owner; it only names the
/// reporters whose state diverged from the majority.
pub struct QuorumHashChecker {
    seats: usize,
    plane_ticks: Vec<u64>,
    cells: Vec<VoteCell>,
    dissent: Vec<SeatKey>,
}

impl QuorumHashChecker {
    pub fn new(rooms: usize, seats_per_room: usize) -> Self {
        Self {
            seats: seats_per_room,
            plane_ticks: vec![NO_TICK; rooms * VOTE_PLANES],
            cells: vec![
                VoteCell {
                    hash: 0,
                    generation: 0,
                    status: VOTE_EMPTY
                };
                rooms * VOTE_PLANES * seats_per_room
            ],
            dissent: Vec::with_capacity(seats_per_room),
        }
    }

    pub fn provisioned_bytes(&self) -> usize {
        bytes_of(&self.plane_ticks) + bytes_of(&self.cells) + bytes_of(&self.dissent)
    }

    fn plane(&self, room_slot: usize, tick: u64) -> usize {
        room_slot * VOTE_PLANES + (tick % VOTE_PLANES as u64) as usize
    }

    pub fn record(
        &mut self,
        room_slot: usize,
        seat: SeatId,
        generation: Generation,
        tick: Tick,
        hash: StateHash,
    ) -> VoteRecord {
        let plane = self.plane(room_slot, tick.0);
        let tag = self.plane_ticks[plane];
        if tag != tick.0 {
            if tag != NO_TICK && tag > tick.0 {
                return VoteRecord::Expired;
            }
            self.plane_ticks[plane] = tick.0;
            for cell in &mut self.cells[plane * self.seats..(plane + 1) * self.seats] {
                cell.status = VOTE_EMPTY;
            }
        }
        let cell = &mut self.cells[plane * self.seats + seat.index()];
        match cell.status {
            VOTE_EMPTY => {
                *cell = VoteCell {
                    hash: hash.0,
                    generation: generation.get(),
                    status: VOTE_CAST,
                };
                VoteRecord::Accepted
            }
            VOTE_CAST if cell.hash == hash.0 && cell.generation == generation.get() => {
                VoteRecord::Duplicate
            }
            _ => {
                cell.status = VOTE_EQUIVOCATED;
                VoteRecord::Equivocation
            }
        }
    }

    /// Evaluates the round for `tick` over `eligible` voters. Equivocators
    /// count in the denominator but their votes are discarded.
    pub fn evaluate(&mut self, room_slot: usize, tick: Tick, eligible: usize) -> QuorumVerdict {
        self.dissent.clear();
        let plane = self.plane(room_slot, tick.0);
        let eligible_u16 = eligible.min(usize::from(u16::MAX)) as u16;
        if self.plane_ticks[plane] != tick.0 || eligible == 0 {
            return QuorumVerdict::NoQuorum {
                tick,
                votes: 0,
                eligible: eligible_u16,
            };
        }
        let cells = &self.cells[plane * self.seats..(plane + 1) * self.seats];
        // Boyer-Moore candidate, then an exact count.
        let (mut candidate, mut weight, mut votes) = (0u64, 0u32, 0u16);
        for cell in cells.iter().filter(|c| c.status == VOTE_CAST) {
            votes += 1;
            if weight == 0 {
                candidate = cell.hash;
                weight = 1;
            } else if cell.hash == candidate {
                weight += 1;
            } else {
                weight -= 1;
            }
        }
        let support = cells
            .iter()
            .filter(|c| c.status == VOTE_CAST && c.hash == candidate)
            .count();
        if votes == 0 || support < eligible / 2 + 1 {
            return QuorumVerdict::NoQuorum {
                tick,
                votes,
                eligible: eligible_u16,
            };
        }
        for (seat, cell) in cells.iter().enumerate() {
            if cell.status == VOTE_CAST && cell.hash != candidate {
                if let Some(generation) = Generation::new(cell.generation) {
                    self.dissent.push(SeatKey {
                        seat: SeatId(seat as u16),
                        generation,
                    });
                }
            }
        }
        if self.dissent.is_empty() {
            QuorumVerdict::Agreement {
                tick,
                hash: StateHash(candidate),
                votes: support as u16,
            }
        } else {
            QuorumVerdict::Desync {
                tick,
                majority: StateHash(candidate),
                dissenting: self.dissent.len() as u16,
            }
        }
    }

    /// Dissenting seats of the last evaluated round, in seat order.
    pub fn dissenters(&self) -> &[SeatKey] {
        &self.dissent
    }
}

fn bytes_of<T>(v: &Vec<T>) -> usize {
    v.capacity() * std::mem::size_of::<T>()
}

// ---------------------------------------------------------------------------
// Relay
// ---------------------------------------------------------------------------

/// Generational slab relay with preallocated per-room tick rings.
pub struct InputRelay {
    config: ServerConfig,
    limits: RelayLimits,
    active_sessions: usize,
    sessions: Vec<SessionSlot>,
    free_sessions: Vec<u32>,
    rooms: Vec<RoomSlot>,
    /// `RoomId` → room slot + 1, zero when closed.
    room_lookup: Vec<u16>,
    /// Per column (`room_slot * max_seats_per_room + seat`).
    column_owner: Vec<u32>,
    column_generation: Vec<u32>,
    column_membership: Vec<u8>,
    column_held: Vec<[u8; 8]>,
    /// Per cell (`(room_slot * ring + tick % ring) * seats + seat`).
    samples: Vec<[u8; 8]>,
    received: Vec<u64>,
    votes: QuorumHashChecker,
    records: Vec<RoomBundleRecord>,
    publication: Vec<u8>,
    publication_len: usize,
    counters: RelayCounters,
}

fn publication_capacity(seats: usize) -> usize {
    let parts = seats.div_ceil(MAX_RECORDS_PER_PART).max(1);
    parts * BUNDLE_PREFIX_LEN + seats * BUNDLE_RECORD_LEN
}

impl InputRelay {
    /// Validates the server configuration (including the reserved-port
    /// guard) and reserves every table.
    pub fn new(config: ServerConfig, limits: RelayLimits) -> Result<Self, RelayError> {
        config.validate()?;
        limits.validate()?;
        let seats = limits.max_seats_per_room;
        let columns = limits.max_rooms * seats;
        let cells = columns * limits.tick_ring_len;
        Ok(Self {
            config,
            limits,
            active_sessions: 0,
            sessions: vec![SessionSlot::FREE; limits.max_sessions],
            free_sessions: (0..limits.max_sessions as u32).rev().collect(),
            rooms: vec![
                RoomSlot {
                    open: false,
                    id: RoomId(0),
                    epoch: RoomEpoch(0),
                    seats: 0,
                    next_seal: 1,
                };
                limits.max_rooms
            ],
            room_lookup: vec![0; usize::from(u16::MAX) + 1],
            column_owner: vec![NO_SESSION; columns],
            column_generation: vec![0; columns],
            column_membership: vec![MEMBER_STEADY; columns],
            column_held: vec![[0; 8]; columns],
            samples: vec![[0; 8]; cells],
            received: vec![0; cells.div_ceil(64)],
            votes: QuorumHashChecker::new(limits.max_rooms, seats),
            records: Vec::with_capacity(seats),
            publication: vec![0; publication_capacity(seats)],
            publication_len: 0,
            counters: RelayCounters::default(),
        })
    }

    pub fn limits(&self) -> RelayLimits {
        self.limits
    }

    pub fn counters(&self) -> RelayCounters {
        self.counters
    }

    pub fn active_sessions(&self) -> usize {
        self.active_sessions
    }

    pub fn set_drain(&mut self, drain: ShardDrainState) {
        self.config.drain = drain;
    }

    pub fn session(&self, session_idx: u32) -> Option<&SessionSlot> {
        self.sessions
            .get(session_idx as usize)
            .filter(|s| s.state == SessionState::Active)
    }

    /// Exact heap bytes reserved by every relay table.
    pub fn provisioned_bytes(&self) -> usize {
        bytes_of(&self.sessions)
            + bytes_of(&self.free_sessions)
            + bytes_of(&self.rooms)
            + bytes_of(&self.room_lookup)
            + bytes_of(&self.column_owner)
            + bytes_of(&self.column_generation)
            + bytes_of(&self.column_membership)
            + bytes_of(&self.column_held)
            + bytes_of(&self.samples)
            + bytes_of(&self.received)
            + self.votes.provisioned_bytes()
            + bytes_of(&self.records)
            + bytes_of(&self.publication)
    }

    fn room_slot(&self, room: RoomId) -> Result<usize, RelayError> {
        match self.room_lookup[usize::from(room.0)] {
            0 => Err(RelayError::UnknownRoom),
            slot => Ok(usize::from(slot - 1)),
        }
    }

    fn column(&self, room_slot: usize, seat: SeatId) -> usize {
        room_slot * self.limits.max_seats_per_room + seat.index()
    }

    fn cell(&self, room_slot: usize, tick: u64, seat: SeatId) -> usize {
        let row = (tick % self.limits.tick_ring_len as u64) as usize;
        (room_slot * self.limits.tick_ring_len + row) * self.limits.max_seats_per_room
            + seat.index()
    }

    fn bit(&self, cell: usize) -> bool {
        self.received[cell >> 6] >> (cell & 63) & 1 == 1
    }

    fn set_bit(&mut self, cell: usize) {
        self.received[cell >> 6] |= 1 << (cell & 63);
    }

    fn clear_bit(&mut self, cell: usize) {
        self.received[cell >> 6] &= !(1 << (cell & 63));
    }

    /// Opens a room whose first sealed tick is 1.
    pub fn open_room(
        &mut self,
        room: RoomId,
        epoch: RoomEpoch,
        seats: u16,
    ) -> Result<(), RelayError> {
        if seats == 0 || usize::from(seats) > self.limits.max_seats_per_room {
            return Err(RelayError::SeatOutOfRange);
        }
        if self.room_lookup[usize::from(room.0)] != 0 {
            return Err(RelayError::RoomExists);
        }
        let slot = self
            .rooms
            .iter()
            .position(|r| !r.open)
            .ok_or(RelayError::RoomCapacity)?;
        self.rooms[slot] = RoomSlot {
            open: true,
            id: room,
            epoch,
            seats,
            next_seal: 1,
        };
        self.room_lookup[usize::from(room.0)] = slot as u16 + 1;
        for seat in 0..self.limits.max_seats_per_room {
            let column = self.column(slot, SeatId(seat as u16));
            self.column_owner[column] = NO_SESSION;
            self.column_membership[column] = MEMBER_STEADY;
            self.column_held[column] = [0; 8];
            for row in 0..self.limits.tick_ring_len as u64 {
                let cell = self.cell(slot, row, SeatId(seat as u16));
                self.clear_bit(cell);
            }
        }
        Ok(())
    }

    /// The tick the room seals next.
    pub fn next_seal(&self, room: RoomId) -> Result<Tick, RelayError> {
        Ok(Tick(self.rooms[self.room_slot(room)?].next_seal))
    }

    /// Grants a seat. Its `Enter` record is published with the next sealed
    /// tick, so the client starts sending samples after `enter_tick`.
    pub fn admit(&mut self, room: RoomId, seat: SeatId) -> Result<Admission, RelayError> {
        if !self.config.drain.admits_sessions() {
            return Err(RelayError::Drain);
        }
        if self.active_sessions >= self.config.max_clients as usize {
            return Err(RelayError::Capacity);
        }
        let room_slot = self.room_slot(room)?;
        let room_state = self.rooms[room_slot];
        if seat.0 >= room_state.seats {
            return Err(RelayError::SeatOutOfRange);
        }
        let column = self.column(room_slot, seat);
        if self.column_owner[column] != NO_SESSION
            || self.column_membership[column] != MEMBER_STEADY
        {
            return Err(RelayError::SeatBusy);
        }
        let generation = self.column_generation[column]
            .checked_add(1)
            .and_then(Generation::new)
            .ok_or(RelayError::GenerationExhausted)?;
        let session_idx = self.free_sessions.pop().ok_or(RelayError::Capacity)?;
        self.column_generation[column] = generation.get();
        self.column_owner[column] = session_idx;
        self.column_membership[column] = MEMBER_ENTER;
        let enter_tick = Tick(room_state.next_seal);
        self.sessions[session_idx as usize] = SessionSlot {
            state: SessionState::Active,
            room_slot: room_slot as u16,
            seat,
            generation: generation.get(),
            enter_tick,
            endpoint: None,
        };
        self.active_sessions += 1;
        Ok(Admission {
            session_idx,
            key: SeatKey { seat, generation },
            enter_tick,
        })
    }

    pub fn set_endpoint(
        &mut self,
        session_idx: u32,
        endpoint: SocketAddr,
    ) -> Result<(), RelayError> {
        let slot = self
            .sessions
            .get_mut(session_idx as usize)
            .filter(|s| s.state == SessionState::Active)
            .ok_or(RelayError::UnknownSession)?;
        slot.endpoint = Some(endpoint);
        Ok(())
    }

    /// Ends a lease. Queued input is dropped at once; the `Leave` record is
    /// published with the next sealed tick, which is returned. The seat
    /// cannot be readmitted until that tick seals.
    pub fn release(&mut self, session_idx: u32) -> Result<Tick, RelayError> {
        let slot = *self
            .session(session_idx)
            .ok_or(RelayError::UnknownSession)?;
        let room_slot = usize::from(slot.room_slot);
        let column = self.column(room_slot, slot.seat);
        self.column_owner[column] = NO_SESSION;
        // An entry that was never published needs no departure.
        self.column_membership[column] = if self.column_membership[column] == MEMBER_ENTER {
            MEMBER_STEADY
        } else {
            MEMBER_LEAVE
        };
        for row in 0..self.limits.tick_ring_len as u64 {
            let cell = self.cell(room_slot, row, slot.seat);
            self.clear_bit(cell);
        }
        self.sessions[session_idx as usize] = SessionSlot::FREE;
        self.free_sessions.push(session_idx);
        self.active_sessions -= 1;
        Ok(Tick(self.rooms[room_slot].next_seal))
    }

    /// The session currently holding `seat` in `room`.
    pub fn session_for(&self, room: RoomId, seat: SeatId) -> Option<u32> {
        let room_slot = self.room_slot(room).ok()?;
        if seat.index() >= self.limits.max_seats_per_room {
            return None;
        }
        let owner = self.column_owner[self.column(room_slot, seat)];
        (owner != NO_SESSION).then_some(owner)
    }

    /// The last sealed sample of a seat.
    pub fn held_sample(&self, room: RoomId, seat: SeatId) -> Result<CompactInput8B, RelayError> {
        let room_slot = self.room_slot(room)?;
        if seat.index() >= self.limits.max_seats_per_room {
            return Err(RelayError::SeatOutOfRange);
        }
        Ok(CompactInput8B::from_bytes(
            self.column_held[self.column(room_slot, seat)],
        ))
    }

    /// Decodes and admits one datagram from a session: redundant input
    /// (kind 1) or a digest vote (kind 3). Never allocates.
    pub fn ingest_datagram(
        &mut self,
        session_idx: u32,
        packet_bytes: &[u8],
    ) -> Result<IngestOutcome, RelayError> {
        if !self.config.drain.permits_writes() {
            return Err(RelayError::Drain);
        }
        let slot = *self
            .session(session_idx)
            .ok_or(RelayError::UnknownSession)?;
        let header = peek_header(packet_bytes)?;
        self.counters.datagrams += 1;
        match header.kind {
            PacketKind::Input => {
                let datagram = RedundantInputDatagram::decode(packet_bytes)?;
                self.ingest_input(&slot, &datagram)
            }
            PacketKind::Digest => {
                let vote = TickDigestVote::decode(packet_bytes)?;
                self.ingest_vote(&slot, &vote)
            }
            other => Err(RelayError::UnexpectedKind(other)),
        }
    }

    fn check_lease(
        &self,
        slot: &SessionSlot,
        room: RoomId,
        epoch: RoomEpoch,
        key: SeatKey,
    ) -> Result<RoomSlot, RelayError> {
        let room_state = self.rooms[usize::from(slot.room_slot)];
        if room_state.id != room || room_state.epoch != epoch {
            return Err(RelayError::WrongRoom);
        }
        if key.seat != slot.seat || key.generation.get() != slot.generation {
            return Err(RelayError::StaleSeat);
        }
        Ok(room_state)
    }

    fn ingest_input(
        &mut self,
        slot: &SessionSlot,
        datagram: &RedundantInputDatagram,
    ) -> Result<IngestOutcome, RelayError> {
        let room = self.check_lease(slot, datagram.room, datagram.epoch, datagram.seat)?;
        let room_slot = usize::from(slot.room_slot);
        let horizon = room.next_seal + self.limits.tick_ring_len as u64;
        let mut outcome = IngestOutcome::default();
        for (tick, sample) in datagram.samples() {
            let tick = tick.0;
            if tick <= slot.enter_tick.0 {
                outcome.inactive += 1;
            } else if tick < room.next_seal {
                outcome.late += 1;
            } else if tick >= horizon {
                outcome.early += 1;
            } else {
                let cell = self.cell(room_slot, tick, slot.seat);
                let bytes = sample.to_bytes();
                if !self.bit(cell) {
                    self.set_bit(cell);
                    self.samples[cell] = bytes;
                    outcome.accepted += 1;
                } else if self.samples[cell] == bytes {
                    outcome.duplicates += 1;
                } else {
                    outcome.conflicts += 1;
                }
            }
        }
        let c = &mut self.counters;
        c.accepted_samples += u64::from(outcome.accepted);
        c.duplicate_samples += u64::from(outcome.duplicates);
        c.conflicting_samples += u64::from(outcome.conflicts);
        c.late_samples += u64::from(outcome.late);
        c.early_samples += u64::from(outcome.early);
        c.inactive_samples += u64::from(outcome.inactive);
        Ok(outcome)
    }

    fn ingest_vote(
        &mut self,
        slot: &SessionSlot,
        vote: &TickDigestVote,
    ) -> Result<IngestOutcome, RelayError> {
        let room = self.check_lease(slot, vote.room, vote.epoch, vote.seat)?;
        if vote.tick.0 <= slot.enter_tick.0 || vote.tick.0 >= room.next_seal {
            return Err(RelayError::VoteOutOfRange);
        }
        let record = self.votes.record(
            usize::from(slot.room_slot),
            vote.seat.seat,
            vote.seat.generation,
            vote.tick,
            vote.state_hash,
        );
        self.counters.votes += 1;
        Ok(IngestOutcome {
            vote: Some(record),
            ..IngestOutcome::default()
        })
    }

    /// Seals `tick` for `room` and returns the encoded publication: one or
    /// more consecutive [`RoomBundlePacket`] datagrams (walk them with
    /// [`split_datagrams`]). The bytes are encoded once into a preallocated
    /// buffer and shared by every recipient.
    ///
    /// Membership records take precedence. A seat emits a sample record only
    /// when its received sample differs from its last sealed sample; silent
    /// and lost seats hold their previous sample.
    ///
    /// [`RoomBundlePacket`]: strata_net::RoomBundlePacket
    pub fn seal_tick(&mut self, room: RoomId, tick: Tick) -> Result<&[u8], RelayError> {
        let n = self.seal_into_publication(room, tick)?;
        Ok(&self.publication[..n])
    }

    /// The most recent publication returned by [`Self::seal_tick`].
    pub fn last_publication(&self) -> &[u8] {
        &self.publication[..self.publication_len]
    }

    fn seal_into_publication(&mut self, room: RoomId, tick: Tick) -> Result<usize, RelayError> {
        let room_slot = self.room_slot(room)?;
        let room_state = self.rooms[room_slot];
        if tick.0 != room_state.next_seal {
            return Err(RelayError::SealOutOfOrder {
                expected: Tick(room_state.next_seal),
            });
        }
        self.records.clear();
        for raw in 0..room_state.seats {
            let seat = SeatId(raw);
            let column = self.column(room_slot, seat);
            let cell = self.cell(room_slot, tick.0, seat);
            let generation = Generation::new(self.column_generation[column]);
            let op = match (self.column_membership[column], generation) {
                (MEMBER_ENTER, Some(generation)) => {
                    self.column_held[column] = [0; 8];
                    Some(RecordOp::Enter(generation))
                }
                (MEMBER_LEAVE, Some(generation)) => {
                    self.column_held[column] = [0; 8];
                    Some(RecordOp::Leave(generation))
                }
                _ if self.column_owner[column] != NO_SESSION
                    && self.bit(cell)
                    && self.samples[cell] != self.column_held[column] =>
                {
                    self.column_held[column] = self.samples[cell];
                    Some(RecordOp::Sample(CompactInput8B::from_bytes(
                        self.samples[cell],
                    )))
                }
                _ => None,
            };
            self.column_membership[column] = MEMBER_STEADY;
            self.clear_bit(cell);
            if let Some(op) = op {
                self.records.push(RoomBundleRecord {
                    seat,
                    tick_delta: 0,
                    op,
                });
            }
        }
        let n = encode_bundle_parts(
            &mut self.publication,
            room_state.id,
            room_state.epoch,
            tick,
            1,
            &self.records,
        )?;
        self.rooms[room_slot].next_seal += 1;
        self.publication_len = n;
        self.counters.sealed_ticks += 1;
        self.counters.records_emitted += self.records.len() as u64;
        self.counters.publication_bytes += n as u64;
        Ok(n)
    }

    /// Seats eligible to vote on `tick`: active leases that entered before it.
    fn eligible_voters(&self, room_slot: usize, seats: u16, tick: Tick) -> usize {
        (0..seats)
            .filter(|&raw| {
                let owner = self.column_owner[self.column(room_slot, SeatId(raw))];
                owner != NO_SESSION && self.sessions[owner as usize].enter_tick < tick
            })
            .count()
    }

    /// Evaluates the digest round for a sealed tick. Dissenting seats are
    /// listed in seat order.
    pub fn quorum_verdict(
        &mut self,
        room: RoomId,
        tick: Tick,
    ) -> Result<(QuorumVerdict, &[SeatKey]), RelayError> {
        let room_slot = self.room_slot(room)?;
        let eligible = self.eligible_voters(room_slot, self.rooms[room_slot].seats, tick);
        let verdict = self.votes.evaluate(room_slot, tick, eligible);
        Ok((verdict, self.votes.dissenters()))
    }

    /// Endpoints of every active lease in the room.
    pub fn room_endpoints(&self, room: RoomId) -> impl Iterator<Item = SocketAddr> + '_ {
        let room_slot = self.room_slot(room).ok();
        let seats = room_slot.map_or(0, |slot| self.rooms[slot].seats);
        (0..seats).filter_map(move |raw| {
            let owner = self.column_owner[self.column(room_slot?, SeatId(raw))];
            (owner != NO_SESSION)
                .then(|| self.sessions[owner as usize].endpoint)
                .flatten()
        })
    }
}

// ---------------------------------------------------------------------------
// UDP transport
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PollStats {
    pub received: u64,
    pub ingested: u64,
    pub rejected: u64,
}

/// [`InputRelay`] over one non-blocking UDP socket.
///
/// Datagrams are routed by the room and seat in their header and accepted
/// only from the endpoint registered for that lease.
pub struct UdpInputRelay {
    socket: UdpSocket,
    relay: InputRelay,
    recv_buf: Vec<u8>,
    last_error: Option<RelayError>,
}

impl UdpInputRelay {
    /// Binds `config.bind` after the `ServerConfig` guards, including the
    /// reserved port check.
    pub fn bind(config: ServerConfig, limits: RelayLimits) -> Result<Self, RelayError> {
        let relay = InputRelay::new(config, limits)?;
        let socket = UdpSocket::bind(config.bind).map_err(|e| RelayError::Io(e.kind()))?;
        socket
            .set_nonblocking(true)
            .map_err(|e| RelayError::Io(e.kind()))?;
        Ok(Self {
            socket,
            relay,
            recv_buf: vec![0; MAX_DATAGRAM_LEN + 1],
            last_error: None,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn relay(&self) -> &InputRelay {
        &self.relay
    }

    pub fn relay_mut(&mut self) -> &mut InputRelay {
        &mut self.relay
    }

    /// The most recent rejection reason seen by [`Self::poll`].
    pub fn last_error(&self) -> Option<RelayError> {
        self.last_error
    }

    pub fn admit_peer(
        &mut self,
        room: RoomId,
        seat: SeatId,
        endpoint: SocketAddr,
    ) -> Result<Admission, RelayError> {
        let admission = self.relay.admit(room, seat)?;
        self.relay.set_endpoint(admission.session_idx, endpoint)?;
        Ok(admission)
    }

    /// Drains the socket until it would block.
    pub fn poll(&mut self) -> io::Result<PollStats> {
        let mut stats = PollStats::default();
        loop {
            let (n, from) = match self.socket.recv_from(&mut self.recv_buf) {
                Ok(received) => received,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(stats),
                Err(e) => return Err(e),
            };
            stats.received += 1;
            match self.route(n, from) {
                Ok(_) => stats.ingested += 1,
                Err(error) => {
                    stats.rejected += 1;
                    self.last_error = Some(error);
                }
            }
        }
    }

    fn route(&mut self, n: usize, from: SocketAddr) -> Result<IngestOutcome, RelayError> {
        if n > MAX_DATAGRAM_LEN {
            return Err(RelayError::Wire(WireError::TooManyRecords));
        }
        let bytes = &self.recv_buf[..n];
        let header = peek_header(bytes)?;
        if n < 18 {
            return Err(RelayError::Wire(WireError::Truncated));
        }
        let seat = SeatId(u16::from_le_bytes([bytes[16], bytes[17]]));
        let session = self
            .relay
            .session_for(header.room, seat)
            .ok_or(RelayError::UnknownSession)?;
        if self.relay.sessions[session as usize].endpoint != Some(from) {
            return Err(RelayError::EndpointMismatch);
        }
        self.relay.ingest_datagram(session, bytes)
    }

    /// Seals `tick` and sends the shared publication to every lease in the
    /// room. Returns the number of datagrams sent.
    pub fn publish(&mut self, room: RoomId, tick: Tick) -> Result<usize, RelayError> {
        self.relay.seal_into_publication(room, tick)?;
        let relay = &self.relay;
        let mut sent = 0;
        for part in split_datagrams(relay.last_publication()) {
            let part = part?;
            for endpoint in relay.room_endpoints(room) {
                let n = self
                    .socket
                    .send_to(part, endpoint)
                    .map_err(|e| RelayError::Io(e.kind()))?;
                if n != part.len() {
                    return Err(RelayError::Io(io::ErrorKind::WriteZero));
                }
                sent += 1;
            }
        }
        Ok(sent)
    }
}

// ---------------------------------------------------------------------------
// Benchmark
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct RelayBenchConfig {
    pub rooms: u16,
    pub seats_per_room: u16,
    /// Simulated input ticks (starting at tick 2, after entries seal at
    /// tick 1); the redundancy tail is drained afterwards.
    pub ticks: u32,
    /// Real-time tick rate the core fraction is projected against.
    pub tick_hz: u32,
    /// Samples per datagram; a change is sent at `t` and repeated until
    /// `t + redundancy - 1`.
    pub redundancy: u8,
    /// Seats whose controls change each tick.
    pub changes_per_tick: u32,
    /// Every session reports a digest of the newest sealed tick this often.
    pub vote_interval_ticks: u32,
    /// Independent datagram loss, per mille.
    pub loss_per_mille: u32,
    /// A session that always reports a wrong digest.
    pub desync_session: Option<u32>,
    pub seed: u64,
}

impl Default for RelayBenchConfig {
    /// 5,000 sessions in 250 rooms of 20 at 30 Hz with 304 changes per tick
    /// (9,120 unique input changes per second) and triple redundancy.
    fn default() -> Self {
        Self {
            rooms: 250,
            seats_per_room: 20,
            ticks: 300,
            tick_hz: 30,
            redundancy: 3,
            changes_per_tick: 304,
            vote_interval_ticks: 30,
            loss_per_mille: 0,
            desync_session: None,
            seed: 0x5EED_5000,
        }
    }
}

/// Wall-clock measurement of the relay's own work: datagram decode and
/// deduplication, tick sealing with encoding, and vote evaluation. Workload
/// generation and socket syscalls, encryption and fanout sends are excluded;
/// `fanout_sends` counts the sends a transport would perform.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RelayBenchReport {
    pub sessions: u32,
    pub ticks: u32,
    pub simulated_seconds: f64,
    pub relay_seconds: f64,
    pub datagrams: u64,
    pub unique_inputs: u64,
    pub duplicate_samples: u64,
    pub dropped_packets: u64,
    /// Sealed seat-ticks whose held sample differs from what the sender
    /// held at that tick. A lost change stays missing until the seat's next
    /// change arrives.
    pub missing_inputs: u64,
    /// Changes for which every redundant copy was dropped.
    pub lost_changes: u64,
    /// Unique input changes ingested per wall-clock second of relay work.
    pub inputs_per_sec: f64,
    pub datagrams_per_sec: f64,
    /// Unique input changes per simulated second offered by the workload.
    pub offered_inputs_per_sec: f64,
    /// Relay seconds per simulated second at `tick_hz`.
    pub estimated_core_fraction: f64,
    pub provisioned_bytes: usize,
    pub votes: u64,
    pub vote_rounds: u64,
    pub desyncs_detected: u64,
    pub publication_bytes: u64,
    pub fanout_sends: u64,
}

fn bench_limits(rooms: usize, seats: usize) -> RelayLimits {
    let preset = RelayLimits::massive_5k_rooms();
    if rooms <= preset.max_rooms && seats <= preset.max_seats_per_room {
        preset
    } else {
        RelayLimits {
            max_sessions: rooms * seats,
            max_rooms: rooms,
            max_seats_per_room: seats,
            tick_ring_len: 128,
        }
    }
}

fn bench_hash(room: u16, tick: u64) -> StateHash {
    let mut h = strata_core::DetHasher::new();
    h.write_u64(u64::from(room));
    h.write_u64(tick);
    StateHash(h.finish())
}

/// Runs a deterministic relay workload and measures the relay's real
/// wall-clock cost. See [`RelayBenchConfig::default`] for the reference
/// shape. Panics on an invalid configuration or any relay rejection.
pub fn run_relay_benchmark(config: RelayBenchConfig) -> RelayBenchReport {
    let rooms = usize::from(config.rooms);
    let seats = usize::from(config.seats_per_room);
    let sessions = rooms * seats;
    let redundancy = u64::from(config.redundancy.clamp(1, 4));
    let server = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        max_clients: sessions as u32,
        drain: ShardDrainState::Ok,
    };
    let mut relay = InputRelay::new(server, bench_limits(rooms, seats)).expect("relay limits");
    let mut keys = Vec::with_capacity(sessions);
    for room in 0..config.rooms {
        relay
            .open_room(RoomId(room), RoomEpoch(1), config.seats_per_room)
            .expect("open room");
        for seat in 0..config.seats_per_room {
            let admission = relay.admit(RoomId(room), SeatId(seat)).expect("admit");
            keys.push(admission);
        }
    }

    let mut rng = Pcg32::new(config.seed, 0xBE);
    // Per session, by tick % 4: the sample, whether it was a change and
    // whether any copy was delivered; plus the tick of the last change.
    let mut history = vec![[CompactInput8B::NEUTRAL; 4]; sessions];
    let mut changed = vec![[false; 4]; sessions];
    let mut delivered = vec![[false; 4]; sessions];
    let mut last_change = vec![0u64; sessions];
    let mut current = vec![CompactInput8B::NEUTRAL; sessions];
    let mut wire = vec![0u8; sessions * 96];
    let mut batch: Vec<(u32, usize, usize)> = Vec::with_capacity(sessions * 2);
    let mut report = RelayBenchReport {
        sessions: sessions as u32,
        ticks: config.ticks,
        provisioned_bytes: relay.provisioned_bytes(),
        ..RelayBenchReport::default()
    };
    let mut relay_time = std::time::Duration::ZERO;
    let seal_lag = redundancy - 1;
    let last_tick = u64::from(config.ticks) + 1 + seal_lag;

    for tick in 1..=last_tick {
        // -- untimed workload generation ---------------------------------
        // Input ticks run from 2 (after every entry seals at tick 1) for
        // `config.ticks` ticks.
        let live = (2..=u64::from(config.ticks) + 1).contains(&tick);
        if live {
            for _ in 0..config.changes_per_tick.min(sessions as u32) {
                let mut s = rng.range_u32(sessions as u32) as usize;
                while last_change[s] == tick {
                    s = rng.range_u32(sessions as u32) as usize;
                }
                let r = rng.next_u32();
                let previous = current[s];
                current[s] = CompactInput8B {
                    buttons: (r & 0xFFFF) as u16,
                    axes: [(r >> 16) as i8 | 1, (r >> 24) as i8 | 1, 0, 0],
                    sequence: previous.sequence.wrapping_add(1),
                };
                last_change[s] = tick;
                report.unique_inputs += 1;
            }
        }
        batch.clear();
        let mut cursor = 0;
        for s in 0..sessions {
            let ring = (tick % 4) as usize;
            history[s][ring] = current[s];
            changed[s][ring] = last_change[s] == tick;
            delivered[s][ring] = false;
            let enter = keys[s].enter_tick.0;
            if last_change[s] == 0 || tick > last_change[s] + seal_lag {
                continue;
            }
            let count = redundancy.min(tick - enter) as usize;
            let mut samples = [CompactInput8B::NEUTRAL; 4];
            for (i, sample) in samples[..count].iter_mut().enumerate() {
                *sample = history[s][((tick - i as u64) % 4) as usize];
            }
            let room = RoomId((s / seats) as u16);
            let datagram = RedundantInputDatagram::new(
                room,
                RoomEpoch(1),
                keys[s].key,
                Tick(tick),
                &samples[..count],
            )
            .expect("datagram");
            if rng.range_u32(1000) < config.loss_per_mille {
                report.dropped_packets += 1;
                continue;
            }
            for i in 0..count as u64 {
                delivered[s][((tick - i) % 4) as usize] = true;
            }
            let n = datagram.encode(&mut wire[cursor..]).expect("encode");
            batch.push((keys[s].session_idx, cursor, n));
            cursor += n;
        }
        let seal = tick.checked_sub(seal_lag).filter(|t| *t >= 1);
        let vote_tick =
            seal.filter(|t| *t > 2 && tick % u64::from(config.vote_interval_ticks.max(1)) == 0);
        if let Some(vote_tick) = vote_tick {
            for (s, lease) in keys.iter().enumerate() {
                let room = (s / seats) as u16;
                let mut hash = bench_hash(room, vote_tick - 1);
                if config.desync_session == Some(lease.session_idx) {
                    hash.0 ^= 1;
                }
                let vote = TickDigestVote {
                    room: RoomId(room),
                    epoch: RoomEpoch(1),
                    seat: lease.key,
                    tick: Tick(vote_tick - 1),
                    state_hash: hash,
                };
                let n = vote.encode(&mut wire[cursor..]).expect("encode vote");
                batch.push((lease.session_idx, cursor, n));
                cursor += n;
            }
        }

        // -- timed relay work --------------------------------------------
        let started = Instant::now();
        for &(session, at, n) in &batch {
            relay
                .ingest_datagram(session, &wire[at..at + n])
                .expect("ingest");
        }
        if let Some(seal) = seal {
            for room in 0..config.rooms {
                let bytes = relay.seal_tick(RoomId(room), Tick(seal)).expect("seal");
                let parts = split_datagrams(bytes).count() as u64;
                report.fanout_sends += parts * u64::from(config.seats_per_room);
            }
        }
        if let Some(vote_tick) = vote_tick {
            report.vote_rounds += u64::from(config.rooms);
            for room in 0..config.rooms {
                let (verdict, dissenters) = relay
                    .quorum_verdict(RoomId(room), Tick(vote_tick - 1))
                    .expect("verdict");
                if let QuorumVerdict::Desync { .. } = verdict {
                    report.desyncs_detected += dissenters.len() as u64;
                }
            }
        }
        relay_time += started.elapsed();

        // -- untimed verification ----------------------------------------
        if let Some(seal) = seal {
            for s in 0..sessions {
                let room = RoomId((s / seats) as u16);
                let ring = (seal % 4) as usize;
                if changed[s][ring] && !delivered[s][ring] {
                    report.lost_changes += 1;
                }
                if relay.held_sample(room, keys[s].key.seat).expect("held") != history[s][ring] {
                    report.missing_inputs += 1;
                }
            }
        }
    }

    let counters = relay.counters();
    report.datagrams = counters.datagrams;
    report.duplicate_samples = counters.duplicate_samples;
    report.votes = counters.votes;
    report.publication_bytes = counters.publication_bytes;
    report.relay_seconds = relay_time.as_secs_f64();
    report.simulated_seconds = f64::from(config.ticks) / f64::from(config.tick_hz.max(1));
    let relay_seconds = report.relay_seconds.max(1e-9);
    report.inputs_per_sec = report.unique_inputs as f64 / relay_seconds;
    report.datagrams_per_sec = report.datagrams as f64 / relay_seconds;
    report.offered_inputs_per_sec = report.unique_inputs as f64 / report.simulated_seconds;
    report.estimated_core_fraction = report.relay_seconds / report.simulated_seconds;
    report
}
