use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
use strata_core::DetHasher;
use strata_net::*;
use strata_server::*;

// Counts allocations made by the current thread so the hot-path test is not
// disturbed by tests running in parallel.
struct CountingAlloc;

thread_local! {
    static THREAD_ALLOCS: Cell<u64> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: CountingAlloc = CountingAlloc;

fn thread_allocs() -> u64 {
    THREAD_ALLOCS.with(Cell::get)
}

const EPOCH: RoomEpoch = RoomEpoch(1);

fn server(max_clients: u32) -> ServerConfig {
    ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        max_clients,
        drain: ShardDrainState::Ok,
    }
}

fn small_limits() -> RelayLimits {
    RelayLimits {
        max_sessions: 16,
        max_rooms: 2,
        max_seats_per_room: 4,
        tick_ring_len: 16,
    }
}

fn sample(seq: u16) -> CompactInput8B {
    CompactInput8B {
        buttons: seq.wrapping_mul(37),
        axes: [(seq % 100) as i8, -((seq % 90) as i8), 3, 0],
        sequence: seq,
    }
}

fn input_bytes(room: RoomId, key: SeatKey, head: u64, samples: &[CompactInput8B]) -> Vec<u8> {
    let datagram = RedundantInputDatagram::new(room, EPOCH, key, Tick(head), samples).unwrap();
    let mut out = vec![0u8; datagram.encoded_len()];
    datagram.encode(&mut out).unwrap();
    out
}

fn vote_bytes(room: RoomId, key: SeatKey, tick: u64, hash: u64) -> Vec<u8> {
    let mut out = vec![0u8; DIGEST_LEN];
    TickDigestVote {
        room,
        epoch: EPOCH,
        seat: key,
        tick: Tick(tick),
        state_hash: StateHash(hash),
    }
    .encode(&mut out)
    .unwrap();
    out
}

fn decode_publication(bytes: &[u8]) -> Vec<RoomBundlePacket> {
    split_datagrams(bytes)
        .map(|part| RoomBundlePacket::decode(part.unwrap()).unwrap())
        .collect()
}

fn records(bytes: &[u8]) -> Vec<RoomBundleRecord> {
    decode_publication(bytes)
        .into_iter()
        .flat_map(|p| p.records)
        .collect()
}

#[test]
fn admits_5000_sessions_inside_25_megabytes() {
    let mut relay = InputRelay::new(server(5000), RelayLimits::massive_5k_rooms()).unwrap();
    let bytes = relay.provisioned_bytes();
    println!("massive_5k_rooms provisioned_bytes = {bytes}");
    assert!(bytes < 25_000_000, "{bytes} B");
    for room in 0..250u16 {
        relay.open_room(RoomId(room), EPOCH, 20).unwrap();
        for seat in 0..20 {
            let admission = relay.admit(RoomId(room), SeatId(seat)).unwrap();
            assert_eq!(admission.enter_tick, Tick(1));
            assert_eq!(admission.key.generation, Generation::FIRST);
        }
    }
    assert_eq!(relay.active_sessions(), 5000);
    relay.open_room(RoomId(250), EPOCH, 20).unwrap();
    assert_eq!(
        relay.admit(RoomId(250), SeatId(0)),
        Err(RelayError::Capacity)
    );
    assert_eq!(relay.admit(RoomId(0), SeatId(0)), Err(RelayError::Capacity));
    assert_eq!(
        relay.provisioned_bytes(),
        bytes,
        "admission never grows tables"
    );

    // All 5,120 preallocated sessions are usable when the shard allows them.
    let mut full = InputRelay::new(server(5120), RelayLimits::massive_5k_rooms()).unwrap();
    for room in 0..256u16 {
        full.open_room(RoomId(room), EPOCH, 20).unwrap();
        for seat in 0..20 {
            full.admit(RoomId(room), SeatId(seat)).unwrap();
        }
    }
    assert_eq!(full.active_sessions(), 5120);
    assert_eq!(
        full.open_room(RoomId(999), EPOCH, 20),
        Err(RelayError::RoomCapacity)
    );

    let single = InputRelay::new(server(1024), RelayLimits::single_room_1024()).unwrap();
    println!(
        "single_room_1024 provisioned_bytes = {}",
        single.provisioned_bytes()
    );
    assert!(single.provisioned_bytes() < 25_000_000);
}

#[test]
fn triple_redundant_datagrams_are_deduplicated_and_sealed_sparsely() {
    let mut relay = InputRelay::new(server(16), small_limits()).unwrap();
    let room = RoomId(7);
    relay.open_room(room, EPOCH, 4).unwrap();
    let a = relay.admit(room, SeatId(0)).unwrap();
    let b = relay.admit(room, SeatId(1)).unwrap();
    let seal =
        |relay: &mut InputRelay, tick: u64| records(relay.seal_tick(room, Tick(tick)).unwrap());

    // Tick 1 publishes both entries.
    let entered = seal(&mut relay, 1);
    assert_eq!(entered.len(), 2);
    assert!(entered
        .iter()
        .all(|r| matches!(r.op, RecordOp::Enter(g) if g == Generation::FIRST)));

    // Seat A changes every tick and sends (t, t-1, t-2).
    let mut totals = IngestOutcome::default();
    for head in 2..=10u64 {
        let samples: Vec<_> = (0..3)
            .map(|i| head - i)
            .filter(|t| *t >= 2)
            .map(|t| sample(t as u16))
            .collect();
        let out = relay
            .ingest_datagram(a.session_idx, &input_bytes(room, a.key, head, &samples))
            .unwrap();
        totals.accepted += out.accepted;
        totals.duplicates += out.duplicates;
        totals.late += out.late;
    }
    assert_eq!(totals.accepted, 9, "ticks 2..=10 stored exactly once");
    assert_eq!(totals.duplicates, 15, "every repeat recognised");

    // A conflicting copy keeps the first value.
    let conflict = relay
        .ingest_datagram(a.session_idx, &input_bytes(room, a.key, 4, &[sample(99)]))
        .unwrap();
    assert_eq!(conflict.conflicts, 1);

    // Seat B holds one value: a single sample record, then silence.
    relay
        .ingest_datagram(
            b.session_idx,
            &input_bytes(room, b.key, 3, &[sample(500), sample(500)]),
        )
        .unwrap();
    for tick in 2..=10u64 {
        let sealed = seal(&mut relay, tick);
        let a_record = sealed.iter().find(|r| r.seat == SeatId(0)).unwrap();
        assert_eq!(a_record.op, RecordOp::Sample(sample(tick as u16)));
        let b_records = sealed.iter().filter(|r| r.seat == SeatId(1)).count();
        assert_eq!(
            b_records,
            usize::from(tick == 2),
            "unchanged held input is omitted"
        );
    }
    assert_eq!(relay.held_sample(room, SeatId(1)).unwrap(), sample(500));

    // Late and too-early samples are classified, not stored.
    let late = relay
        .ingest_datagram(a.session_idx, &input_bytes(room, a.key, 10, &[sample(1)]))
        .unwrap();
    assert_eq!(late.late, 1);
    let early = relay
        .ingest_datagram(
            a.session_idx,
            &input_bytes(room, a.key, 11 + 16, &[sample(1)]),
        )
        .unwrap();
    assert_eq!(early.early, 1);
    assert_eq!(
        relay.seal_tick(room, Tick(13)).err(),
        Some(RelayError::SealOutOfOrder { expected: Tick(11) })
    );
}

#[test]
fn late_join_disconnect_and_generation_bump_rejoin_are_safe() {
    let mut relay = InputRelay::new(server(16), small_limits()).unwrap();
    let room = RoomId(3);
    relay.open_room(room, EPOCH, 4).unwrap();
    let first = relay.admit(room, SeatId(2)).unwrap();
    for tick in 1..=5 {
        relay.seal_tick(room, Tick(tick)).unwrap();
    }
    relay
        .ingest_datagram(
            first.session_idx,
            &input_bytes(room, first.key, 6, &[sample(6)]),
        )
        .unwrap();

    // Late join: a seat admitted mid-session enters at the next sealed tick.
    let joiner = relay.admit(room, SeatId(0)).unwrap();
    assert_eq!(joiner.enter_tick, Tick(6));
    let before_entry = relay
        .ingest_datagram(
            joiner.session_idx,
            &input_bytes(room, joiner.key, 6, &[sample(1)]),
        )
        .unwrap();
    assert_eq!(
        before_entry.inactive, 1,
        "no samples at or before the enter tick"
    );

    // Disconnect: queued input is dropped and Leave seals with tick 6.
    assert_eq!(relay.release(first.session_idx), Ok(Tick(6)));
    assert_eq!(
        relay.ingest_datagram(
            first.session_idx,
            &input_bytes(room, first.key, 7, &[sample(7)])
        ),
        Err(RelayError::UnknownSession)
    );
    assert_eq!(
        relay.admit(room, SeatId(2)),
        Err(RelayError::SeatBusy),
        "leave not sealed yet"
    );
    let sealed = records(relay.seal_tick(room, Tick(6)).unwrap());
    assert_eq!(
        sealed,
        vec![
            RoomBundleRecord {
                seat: SeatId(0),
                tick_delta: 0,
                op: RecordOp::Enter(Generation::FIRST)
            },
            RoomBundleRecord {
                seat: SeatId(2),
                tick_delta: 0,
                op: RecordOp::Leave(first.key.generation)
            },
        ]
    );

    // Rejoin: the seat's generation is bumped and the old key is refused.
    let rejoin = relay.admit(room, SeatId(2)).unwrap();
    assert_eq!(rejoin.key.generation.get(), first.key.generation.get() + 1);
    assert_eq!(rejoin.enter_tick, Tick(7));
    assert_eq!(
        relay.ingest_datagram(
            rejoin.session_idx,
            &input_bytes(room, first.key, 9, &[sample(9)])
        ),
        Err(RelayError::StaleSeat)
    );
    assert_eq!(
        relay.ingest_datagram(
            rejoin.session_idx,
            &input_bytes(RoomId(4), rejoin.key, 9, &[sample(9)])
        ),
        Err(RelayError::WrongRoom)
    );
    let fresh = relay
        .ingest_datagram(
            rejoin.session_idx,
            &input_bytes(room, rejoin.key, 8, &[sample(8), sample(7)]),
        )
        .unwrap();
    assert_eq!((fresh.accepted, fresh.inactive), (1, 1));
    let tick7 = records(relay.seal_tick(room, Tick(7)).unwrap());
    assert_eq!(tick7[0].op, RecordOp::Enter(rejoin.key.generation));
    let tick8 = records(relay.seal_tick(room, Tick(8)).unwrap());
    assert_eq!(tick8[0].seat, SeatId(2));
    assert_eq!(tick8[0].op, RecordOp::Sample(sample(8)));

    // A released session whose entry never sealed frees the seat at once.
    let pending = relay.admit(room, SeatId(3)).unwrap();
    relay.release(pending.session_idx).unwrap();
    assert!(relay.admit(room, SeatId(3)).is_ok());
}

#[test]
fn quorum_flags_the_exact_dissenting_seat_key() {
    let mut relay = InputRelay::new(server(16), small_limits()).unwrap();
    let room = RoomId(1);
    relay.open_room(room, EPOCH, 4).unwrap();
    let seats: Vec<_> = (0..4)
        .map(|s| relay.admit(room, SeatId(s)).unwrap())
        .collect();
    for tick in 1..=12 {
        relay.seal_tick(room, Tick(tick)).unwrap();
    }
    const T: u64 = 10;
    let honest = 0xC0FFEE;
    for admission in &seats[..3] {
        let out = relay
            .ingest_datagram(
                admission.session_idx,
                &vote_bytes(room, admission.key, T, honest),
            )
            .unwrap();
        assert_eq!(out.vote, Some(VoteRecord::Accepted));
    }
    let bad = &seats[3];
    relay
        .ingest_datagram(
            bad.session_idx,
            &vote_bytes(room, bad.key, T, honest ^ 0xFF),
        )
        .unwrap();
    let repeat = relay
        .ingest_datagram(
            seats[0].session_idx,
            &vote_bytes(room, seats[0].key, T, honest),
        )
        .unwrap();
    assert_eq!(repeat.vote, Some(VoteRecord::Duplicate));

    let (verdict, dissenters) = relay.quorum_verdict(room, Tick(T)).unwrap();
    assert_eq!(
        verdict,
        QuorumVerdict::Desync {
            tick: Tick(T),
            majority: StateHash(honest),
            dissenting: 1
        }
    );
    assert_eq!(dissenters, &[bad.key]);

    // 2 vs 2 has no majority; an equivocator's vote is discarded.
    const U: u64 = 11;
    for (i, admission) in seats.iter().enumerate() {
        let hash = if i < 2 { 1 } else { 2 };
        relay
            .ingest_datagram(
                admission.session_idx,
                &vote_bytes(room, admission.key, U, hash),
            )
            .unwrap();
    }
    assert!(matches!(
        relay.quorum_verdict(room, Tick(U)).unwrap().0,
        QuorumVerdict::NoQuorum {
            votes: 4,
            eligible: 4,
            ..
        }
    ));
    let flip = relay
        .ingest_datagram(seats[3].session_idx, &vote_bytes(room, seats[3].key, U, 1))
        .unwrap();
    assert_eq!(flip.vote, Some(VoteRecord::Equivocation));
    // Seats 0 and 1 agree, but the equivocator still counts as eligible:
    // two of four is not a strict majority.
    assert_eq!(
        relay.quorum_verdict(room, Tick(U)).unwrap().0,
        QuorumVerdict::NoQuorum {
            tick: Tick(U),
            votes: 3,
            eligible: 4
        }
    );

    // Votes for unsealed ticks are refused.
    assert_eq!(
        relay.ingest_datagram(
            seats[0].session_idx,
            &vote_bytes(room, seats[0].key, 13, honest)
        ),
        Err(RelayError::VoteOutOfRange)
    );
}

fn wait_for(udp: &mut UdpInputRelay, received: u64) -> PollStats {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut total = PollStats::default();
    while total.received < received {
        let stats = udp.poll().unwrap();
        total.received += stats.received;
        total.ingested += stats.ingested;
        total.rejected += stats.rejected;
        assert!(Instant::now() < deadline, "loopback datagram missing");
        std::thread::sleep(Duration::from_millis(1));
    }
    total
}

#[test]
fn real_loopback_udp_round_trip() {
    let mut udp = UdpInputRelay::bind(server(4), small_limits()).unwrap();
    let relay_addr = udp.local_addr().unwrap();
    assert_ne!(relay_addr.port(), RESERVED_PORT);
    let room = RoomId(5);
    udp.relay_mut().open_room(room, EPOCH, 4).unwrap();
    let client = |_: u8| {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        socket
    };
    let (a, b, spoofer) = (client(0), client(1), client(2));
    let ka = udp
        .admit_peer(room, SeatId(0), a.local_addr().unwrap())
        .unwrap();
    let kb = udp
        .admit_peer(room, SeatId(1), b.local_addr().unwrap())
        .unwrap();
    assert_eq!(
        udp.publish(room, Tick(1)).unwrap(),
        2,
        "one part to each peer"
    );
    let mut buf = [0u8; 1500];
    for socket in [&a, &b] {
        let (n, from) = socket.recv_from(&mut buf).unwrap();
        assert_eq!(from, relay_addr);
        assert_eq!(records(&buf[..n]).len(), 2);
    }

    a.send_to(&input_bytes(room, ka.key, 2, &[sample(2)]), relay_addr)
        .unwrap();
    b.send_to(&input_bytes(room, kb.key, 2, &[sample(3)]), relay_addr)
        .unwrap();
    spoofer
        .send_to(&input_bytes(room, ka.key, 2, &[sample(66)]), relay_addr)
        .unwrap();
    let stats = wait_for(&mut udp, 3);
    assert_eq!((stats.ingested, stats.rejected), (2, 1));
    assert_eq!(udp.last_error(), Some(RelayError::EndpointMismatch));

    assert_eq!(udp.publish(room, Tick(2)).unwrap(), 2);
    for socket in [&a, &b] {
        let (n, _) = socket.recv_from(&mut buf).unwrap();
        let sealed = records(&buf[..n]);
        assert_eq!(
            sealed.iter().map(|r| r.op).collect::<Vec<_>>(),
            vec![RecordOp::Sample(sample(2)), RecordOp::Sample(sample(3))]
        );
    }
}

#[test]
fn reserved_port_and_drain_guards_apply_to_the_relay() {
    let reserved = ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], RESERVED_PORT)),
        ..server(4)
    };
    assert_eq!(
        UdpInputRelay::bind(reserved, small_limits()).err(),
        Some(RelayError::Config(ConfigError::ReservedPort))
    );
    assert_eq!(
        InputRelay::new(server(0), small_limits()).err(),
        Some(RelayError::Config(ConfigError::NoClients))
    );
    assert_eq!(
        InputRelay::new(
            server(4),
            RelayLimits {
                max_seats_per_room: 1025,
                ..small_limits()
            }
        )
        .err(),
        Some(RelayError::InvalidLimits)
    );
    let mut relay = InputRelay::new(server(4), small_limits()).unwrap();
    relay.open_room(RoomId(0), EPOCH, 2).unwrap();
    let a = relay.admit(RoomId(0), SeatId(0)).unwrap();
    relay.set_drain(ShardDrainState::MaintenanceSoon {
        drain_seconds_remaining: 5,
    });
    assert_eq!(relay.admit(RoomId(0), SeatId(1)), Err(RelayError::Drain));
    relay.seal_tick(RoomId(0), Tick(1)).unwrap();
    assert!(relay
        .ingest_datagram(
            a.session_idx,
            &input_bytes(RoomId(0), a.key, 2, &[sample(2)])
        )
        .is_ok());
    relay.set_drain(ShardDrainState::ReadOnly);
    assert_eq!(
        relay.ingest_datagram(
            a.session_idx,
            &input_bytes(RoomId(0), a.key, 2, &[sample(2)])
        ),
        Err(RelayError::Drain)
    );
}

#[test]
fn single_1024_seat_room_seals_multi_part_publications() {
    let mut relay = InputRelay::new(server(1024), RelayLimits::single_room_1024()).unwrap();
    let room = RoomId(0);
    relay.open_room(room, EPOCH, 1024).unwrap();
    let admissions: Vec<_> = (0..1024)
        .map(|s| relay.admit(room, SeatId(s)).unwrap())
        .collect();
    let entered = decode_publication(relay.seal_tick(room, Tick(1)).unwrap());
    assert_eq!(entered.len(), 11);
    for admission in &admissions {
        let seat = admission.key.seat.0;
        relay
            .ingest_datagram(
                admission.session_idx,
                &input_bytes(room, admission.key, 2, &[sample(seat + 1)]),
            )
            .unwrap();
    }
    let parts = decode_publication(relay.seal_tick(room, Tick(2)).unwrap());
    assert_eq!(parts.len(), 11);
    assert!(parts.iter().all(|p| p.encoded_len() <= MAX_INNER_LEN));
    let all: Vec<_> = parts.iter().flat_map(|p| p.records.iter()).collect();
    assert_eq!(all.len(), 1024);
    assert!(all
        .iter()
        .enumerate()
        .all(|(i, r)| r.seat == SeatId(i as u16)));
}

/// Integer world for the end-to-end check: each seat accumulates its inputs.
#[derive(Clone)]
struct Tally {
    sums: Vec<i64>,
    last: Vec<SeatInput>,
    tick: u64,
}

impl RollbackWorld for Tally {
    type Snapshot = Tally;
    fn save(&self) -> Tally {
        self.clone()
    }
    fn restore(&mut self, snapshot: &Tally) {
        self.clone_from(snapshot);
    }
    fn advance(&mut self, tick: Tick, inputs: &[SeatInput]) {
        for (sum, input) in self.sums.iter_mut().zip(inputs) {
            if let SeatInput::Active(s) = input {
                *sum = sum
                    .wrapping_mul(31)
                    .wrapping_add(i64::from(s.axes[0]) + i64::from(s.buttons));
            }
        }
        self.last.copy_from_slice(inputs);
        self.tick = tick.0;
    }
    fn state_hash(&self) -> StateHash {
        let mut h = DetHasher::new();
        h.write_u64(self.tick);
        self.sums.iter().for_each(|s| h.write_u64(*s as u64));
        for input in &self.last {
            h.write_u64(match input {
                SeatInput::Vacant => u64::MAX,
                SeatInput::Active(s) => u64::from_le_bytes(s.to_bytes()),
            });
        }
        StateHash(h.finish())
    }
    fn held_inputs(&self, out: &mut [SeatInput]) -> bool {
        out.copy_from_slice(&self.last);
        true
    }
}

#[test]
fn relay_publications_drive_rollback_sessions_to_identical_hashes() {
    let mut relay = InputRelay::new(server(4), small_limits()).unwrap();
    let room = RoomId(2);
    relay.open_room(room, EPOCH, 3).unwrap();
    let keys: Vec<_> = (0..3)
        .map(|s| relay.admit(room, SeatId(s)).unwrap())
        .collect();
    let mut clients: Vec<_> = (0..3u16)
        .map(|seat| {
            let world = Tally {
                sums: vec![0; 3],
                last: vec![SeatInput::Vacant; 3],
                tick: 0,
            };
            let cfg = RollbackConfig {
                max_seats: 3,
                local_seat: SeatId(seat),
                prediction_horizon: 8,
                history_len: 64,
            };
            RollbackSession::new(world, cfg, InputAuthority::Relay).unwrap()
        })
        .collect();
    let script = |seat: u16, tick: u64| {
        sample(((tick / (2 + u64::from(seat))) as u16).wrapping_add(seat * 100))
    };
    let mut rolled = 0;
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    for tick in 1..=120u64 {
        for (seat, client) in clients.iter_mut().enumerate() {
            client.advance_local(script(seat as u16, tick)).unwrap();
            if tick > 1 {
                // Seat 2 is slow: its input reaches the relay one tick late.
                let head = if seat == 2 { tick - 1 } else { tick };
                if head > 1 {
                    let d = RedundantInputDatagram::new(
                        room,
                        EPOCH,
                        keys[seat].key,
                        Tick(head),
                        &[script(seat as u16, head)],
                    )
                    .unwrap();
                    let n = d.encode(&mut buf).unwrap();
                    relay
                        .ingest_datagram(keys[seat].session_idx, &buf[..n])
                        .unwrap();
                }
            }
        }
        let publication = relay.seal_tick(room, Tick(tick)).unwrap().to_vec();
        for part in split_datagrams(&publication) {
            let packet = RoomBundlePacket::decode(part.unwrap()).unwrap();
            for client in &mut clients {
                rolled += client
                    .ingest_room_bundle(&packet)
                    .unwrap()
                    .rolled_back_ticks;
            }
        }
    }
    let hash = clients[0].local_digest(Tick(120)).unwrap();
    assert!(clients
        .iter()
        .all(|c| c.local_digest(Tick(120)) == Some(hash)));
    assert!(
        rolled > 0,
        "seat 2's own late input is corrected by the sealed omission"
    );
}

#[test]
fn relay_hot_path_never_allocates() {
    let mut relay = InputRelay::new(server(5120), RelayLimits::massive_5k_rooms()).unwrap();
    let mut leases = Vec::new();
    for room in 0..256u16 {
        relay.open_room(RoomId(room), EPOCH, 20).unwrap();
        for seat in 0..20 {
            leases.push((
                RoomId(room),
                relay.admit(RoomId(room), SeatId(seat)).unwrap(),
            ));
        }
        relay.seal_tick(RoomId(room), Tick(1)).unwrap();
        relay.seal_tick(RoomId(room), Tick(2)).unwrap();
    }
    // Pre-encode the workload so only relay work runs while counting.
    let frames: Vec<Vec<(u32, Vec<u8>)>> = (3..=7u64)
        .map(|tick| {
            let mut frame: Vec<_> = leases
                .iter()
                .map(|(room, a)| {
                    let samples: Vec<_> = (0..3u64)
                        .map(|i| tick - i)
                        .filter(|t| *t >= 2)
                        .map(|t| sample(t as u16 + a.key.seat.0))
                        .collect();
                    (a.session_idx, input_bytes(*room, a.key, tick, &samples))
                })
                .collect();
            let (room, a) = &leases[0];
            frame.push((a.session_idx, vote_bytes(*room, a.key, tick - 1, 9)));
            frame
        })
        .collect();
    let before = thread_allocs();
    let mut sealed_bytes = 0;
    for (i, frame) in frames.iter().enumerate() {
        let tick = i as u64 + 3;
        for (session, bytes) in frame {
            relay.ingest_datagram(*session, bytes).unwrap();
        }
        // Rejections take the same allocation-free path.
        assert!(relay.ingest_datagram(u32::MAX - 1, &frame[0].1).is_err());
        for room in 0..256u16 {
            sealed_bytes += relay.seal_tick(RoomId(room), Tick(tick)).unwrap().len();
        }
        relay.quorum_verdict(leases[0].0, Tick(tick - 1)).unwrap();
    }
    let allocations = thread_allocs() - before;
    assert!(sealed_bytes > 0);
    assert_eq!(allocations, 0, "ingest, seal and quorum must not allocate");
}

#[test]
fn benchmark_5000_seats_projects_under_a_quarter_core() {
    let report = run_relay_benchmark(RelayBenchConfig {
        ticks: 90,
        desync_session: Some(1234),
        ..RelayBenchConfig::default()
    });
    println!("{report:#?}");
    assert_eq!(report.sessions, 5000);
    assert!(
        report.provisioned_bytes < 25_000_000,
        "{}",
        report.provisioned_bytes
    );
    assert_eq!(report.offered_inputs_per_sec, 9_120.0);
    assert!(report.inputs_per_sec >= report.offered_inputs_per_sec);
    assert!(
        report.estimated_core_fraction < 0.25,
        "{}",
        report.estimated_core_fraction
    );
    assert_eq!(
        (
            report.dropped_packets,
            report.lost_changes,
            report.missing_inputs
        ),
        (0, 0, 0)
    );
    assert!(report.vote_rounds > 0);
    assert_eq!(
        report.desyncs_detected,
        report.vote_rounds / 250,
        "one dissenter per round"
    );
}

#[test]
fn benchmark_inputs_go_missing_only_when_every_redundant_copy_is_lost() {
    for (seed, loss_per_mille) in [(1, 20), (2, 20), (3, 100)] {
        let report = run_relay_benchmark(RelayBenchConfig {
            ticks: 60,
            loss_per_mille,
            seed,
            ..RelayBenchConfig::default()
        });
        assert!(report.dropped_packets > 0);
        assert_eq!(
            report.missing_inputs == 0,
            report.lost_changes == 0,
            "seed {seed}: {report:#?}"
        );
        assert!(report.missing_inputs >= report.lost_changes);
        if loss_per_mille == 100 {
            assert!(
                report.lost_changes > 0,
                "10% loss must lose some triple copies"
            );
        }
    }
}
