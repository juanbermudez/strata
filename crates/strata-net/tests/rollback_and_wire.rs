use std::collections::BTreeMap;
use strata_core::{ControlBasis, DetHasher, InputCmd, Pcg32, Vec2, Vec3};
use strata_net::*;

// ---------------------------------------------------------------------------
// Fixture world: integer bodies steered by seat inputs, with pairwise contact.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Body {
    x: i64,
    y: i64,
    vx: i64,
    vy: i64,
    score: i64,
    active: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Arena {
    tick: u64,
    bodies: Vec<Body>,
    last: Vec<SeatInput>,
    corrupt_at: Option<u64>,
}

impl Arena {
    fn new(seats: usize) -> Self {
        let bodies = (0..seats)
            .map(|i| Body {
                x: i as i64 * 3_000,
                y: -(i as i64) * 1_500,
                ..Body::default()
            })
            .collect();
        Self {
            tick: 0,
            bodies,
            last: vec![SeatInput::Vacant; seats],
            corrupt_at: None,
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.tick.to_le_bytes());
        out.extend_from_slice(&(self.bodies.len() as u32).to_le_bytes());
        for (body, input) in self.bodies.iter().zip(&self.last) {
            for v in [body.x, body.y, body.vx, body.vy, body.score] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.push(body.active as u8);
            match input {
                SeatInput::Vacant => out.extend_from_slice(&[0; 9]),
                SeatInput::Active(sample) => {
                    out.push(1);
                    out.extend_from_slice(&sample.to_bytes());
                }
            }
        }
        out
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
        let tick = u64_at(0);
        let seats = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let mut arena = Arena::new(seats);
        arena.tick = tick;
        let mut at = 12;
        for i in 0..seats {
            let mut fields = [0i64; 5];
            for field in &mut fields {
                *field = u64_at(at) as i64;
                at += 8;
            }
            let [x, y, vx, vy, score] = fields;
            arena.bodies[i] = Body {
                x,
                y,
                vx,
                vy,
                score,
                active: bytes[at] == 1,
            };
            at += 1;
            arena.last[i] = if bytes[at] == 1 {
                SeatInput::Active(CompactInput8B::from_bytes(
                    bytes[at + 1..at + 9].try_into().unwrap(),
                ))
            } else {
                SeatInput::Vacant
            };
            at += 9;
        }
        assert_eq!(at, bytes.len());
        arena
    }
}

impl RollbackWorld for Arena {
    type Snapshot = Arena;

    fn save(&self) -> Arena {
        self.clone()
    }

    fn restore(&mut self, snapshot: &Arena) {
        self.clone_from(snapshot);
    }

    fn advance(&mut self, tick: Tick, inputs: &[SeatInput]) {
        for (body, input) in self.bodies.iter_mut().zip(inputs) {
            match input {
                SeatInput::Vacant => body.active = false,
                SeatInput::Active(sample) => {
                    body.active = true;
                    body.vx = body.vx * 7 / 8 + i64::from(sample.axes[0]) * 4;
                    body.vy = body.vy * 7 / 8 + i64::from(sample.axes[1]) * 4;
                    if sample.buttons & 1 != 0 {
                        body.score += 1 + (tick.0 % 7) as i64;
                    }
                    if sample.buttons & 2 != 0 {
                        body.vx = -body.vx;
                    }
                }
            }
            if body.active {
                body.x = (body.x + body.vx).clamp(-100_000, 100_000);
                body.y = (body.y + body.vy).clamp(-100_000, 100_000);
            }
        }
        let n = self.bodies.len();
        for i in 0..n {
            for j in i + 1..n {
                let (a, b) = (self.bodies[i], self.bodies[j]);
                if a.active && b.active && (a.x - b.x).abs() + (a.y - b.y).abs() < 4_000 {
                    self.bodies[i].vx += (a.x - b.x).signum() * 16;
                    self.bodies[j].vx -= (a.x - b.x).signum() * 16;
                    self.bodies[i].score += b.score & 3;
                }
            }
        }
        if self.corrupt_at == Some(tick.0) {
            self.bodies[0].x += 1;
        }
        self.last.copy_from_slice(inputs);
        self.tick = tick.0;
    }

    fn state_hash(&self) -> StateHash {
        let mut h = DetHasher::new();
        h.write_u64(self.tick);
        for (body, input) in self.bodies.iter().zip(&self.last) {
            for v in [body.x, body.y, body.vx, body.vy, body.score] {
                h.write_u64(v as u64);
            }
            h.write_u32(body.active as u32);
            match input {
                SeatInput::Vacant => h.write_u64(u64::MAX),
                SeatInput::Active(s) => h.write_u64(u64::from_le_bytes(s.to_bytes())),
            }
        }
        StateHash(h.finish())
    }

    fn held_inputs(&self, out: &mut [SeatInput]) -> bool {
        out.copy_from_slice(&self.last);
        true
    }
}

/// Scripted controls: each seat changes its controls every few ticks, and
/// `sequence` counts those changes.
fn script(seat: u16, tick: u64) -> CompactInput8B {
    let period = 4 + u64::from(seat % 5);
    let phase = (tick + u64::from(seat) * 13) / period;
    let mix = phase.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(seat).wrapping_mul(0xBF58_476D);
    let axis = |shift: u32| (((mix >> shift) % 255) as i64 - 127) as i8;
    CompactInput8B {
        buttons: ((mix >> 7) & 3) as u16,
        axes: [axis(11), axis(23), axis(37), 0],
        sequence: phase as u16,
    }
}

fn reference_hash(seats: u16, until: u64) -> StateHash {
    let mut world = Arena::new(usize::from(seats));
    let mut row = vec![SeatInput::Vacant; usize::from(seats)];
    for tick in 1..=until {
        for seat in 0..seats {
            row[usize::from(seat)] = SeatInput::Active(script(seat, tick));
        }
        world.advance(Tick(tick), &row);
    }
    world.state_hash()
}

fn config(max_seats: u16, local: u16) -> RollbackConfig {
    RollbackConfig {
        max_seats,
        local_seat: SeatId(local),
        prediction_horizon: 8,
        history_len: 128,
    }
}

fn key(seat: u16) -> SeatKey {
    SeatKey {
        seat: SeatId(seat),
        generation: Generation::FIRST,
    }
}

const ROOM: RoomId = RoomId(1);
const EPOCH: RoomEpoch = RoomEpoch(2);

fn scripted_datagram(seat: u16, head: u64, count: u64) -> RedundantInputDatagram {
    let count = count.min(head);
    let samples: Vec<_> = (0..count).map(|i| script(seat, head - i)).collect();
    RedundantInputDatagram::new(ROOM, EPOCH, key(seat), Tick(head), &samples).unwrap()
}

fn wire_roundtrip(datagram: &RedundantInputDatagram) -> RedundantInputDatagram {
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let n = datagram.encode(&mut buf).unwrap();
    RedundantInputDatagram::decode(&buf[..n]).unwrap()
}

// ---------------------------------------------------------------------------
// Wire v1
// ---------------------------------------------------------------------------

fn golden_sample() -> CompactInput8B {
    CompactInput8B {
        buttons: 1,
        axes: [127, 0, -127, 1],
        sequence: 1,
    }
}

#[rustfmt::skip]
const GOLDEN_INPUT: [u8; 48] = [
    0x01, 0x01, 0x30, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x03, 0x00, 0x05, 0x00, 0x00, 0x00, 0x01, 0x00, 0x7f, 0x00, 0x81, 0x01, 0x01, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[rustfmt::skip]
const GOLDEN_BUNDLE: [u8; 48] = [
    0x01, 0x02, 0x30, 0x00, 0x01, 0x00, 0x02, 0x00, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00,
    0x00, 0x00, 0x00, 0x01, 0x01, 0x00, 0x7f, 0x00, 0x81, 0x01, 0x01, 0x00,
    0x03, 0x00, 0x00, 0x02, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

#[rustfmt::skip]
const GOLDEN_DIGEST: [u8; 32] = [
    0x01, 0x03, 0x20, 0x00, 0x01, 0x00, 0x02, 0x00, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x04, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01,
];

fn golden_input() -> RedundantInputDatagram {
    RedundantInputDatagram::new(
        ROOM,
        EPOCH,
        SeatKey {
            seat: SeatId(4),
            generation: Generation::new(5).unwrap(),
        },
        Tick(3),
        &[
            golden_sample(),
            CompactInput8B::NEUTRAL,
            CompactInput8B::NEUTRAL,
        ],
    )
    .unwrap()
}

fn golden_bundle() -> RoomBundlePacket {
    RoomBundlePacket::single(
        ROOM,
        EPOCH,
        Tick(7),
        1,
        vec![
            RoomBundleRecord {
                seat: SeatId(0),
                tick_delta: 0,
                op: RecordOp::Sample(golden_sample()),
            },
            RoomBundleRecord {
                seat: SeatId(3),
                tick_delta: 0,
                op: RecordOp::Enter(Generation::new(2).unwrap()),
            },
        ],
    )
    .unwrap()
}

fn golden_digest() -> TickDigestVote {
    TickDigestVote {
        room: ROOM,
        epoch: EPOCH,
        seat: SeatKey {
            seat: SeatId(4),
            generation: Generation::new(5).unwrap(),
        },
        tick: Tick(9),
        state_hash: StateHash(0x0102_0304_0506_0708),
    }
}

#[test]
fn wire_v1_golden_byte_vectors() {
    let mut buf = [0u8; MAX_DATAGRAM_LEN];

    let input = golden_input();
    let n = input.encode(&mut buf).unwrap();
    assert_eq!(&buf[..n], &GOLDEN_INPUT);
    assert_eq!(
        RedundantInputDatagram::decode(&GOLDEN_INPUT).unwrap(),
        input
    );
    assert_eq!(
        golden_sample().to_bytes(),
        [0x01, 0x00, 0x7f, 0x00, 0x81, 0x01, 0x01, 0x00]
    );
    assert_eq!(
        CompactInput8B::from_bytes(golden_sample().to_bytes()),
        golden_sample()
    );

    let bundle = golden_bundle();
    let n = bundle.encode(&mut buf).unwrap();
    assert_eq!(&buf[..n], &GOLDEN_BUNDLE);
    assert_eq!(RoomBundlePacket::decode(&GOLDEN_BUNDLE).unwrap(), bundle);

    let digest = golden_digest();
    let n = digest.encode(&mut buf).unwrap();
    assert_eq!(&buf[..n], &GOLDEN_DIGEST);
    assert_eq!(TickDigestVote::decode(&GOLDEN_DIGEST).unwrap(), digest);

    assert_eq!(peek_header(&GOLDEN_INPUT).unwrap().kind, PacketKind::Input);
    assert_eq!(
        peek_header(&GOLDEN_BUNDLE).unwrap().kind,
        PacketKind::Bundle
    );
    assert_eq!(
        peek_header(&GOLDEN_DIGEST).unwrap().kind,
        PacketKind::Digest
    );
}

fn assert_all_prefixes_and_suffixes_rejected<T>(
    bytes: &[u8],
    decode: impl Fn(&[u8]) -> Result<T, WireError>,
) {
    for len in 0..bytes.len() {
        assert!(
            decode(&bytes[..len]).is_err(),
            "prefix of {len} bytes accepted"
        );
    }
    let mut longer = bytes.to_vec();
    longer.push(0);
    assert!(decode(&longer).is_err(), "trailing byte accepted");
}

#[test]
fn truncated_extended_and_corrupt_packets_are_rejected() {
    assert_all_prefixes_and_suffixes_rejected(&GOLDEN_INPUT, RedundantInputDatagram::decode);
    assert_all_prefixes_and_suffixes_rejected(&GOLDEN_BUNDLE, RoomBundlePacket::decode);
    assert_all_prefixes_and_suffixes_rejected(&GOLDEN_DIGEST, TickDigestVote::decode);

    let corrupt = |at: usize, value: u8| {
        let mut bytes = GOLDEN_INPUT;
        bytes[at] = value;
        RedundantInputDatagram::decode(&bytes)
    };
    assert_eq!(corrupt(0, 2), Err(WireError::BadVersion(2)));
    assert_eq!(corrupt(1, 9), Err(WireError::BadKind(9)));
    assert_eq!(corrupt(1, 3), Err(WireError::BadKind(3)));
    assert_eq!(corrupt(18, 0), Err(WireError::BadCount(0)));
    assert_eq!(corrupt(18, 5), Err(WireError::BadCount(5)));
    assert_eq!(corrupt(19, 1), Err(WireError::ReservedNonZero));
    assert_eq!(corrupt(17, 0x04), Err(WireError::SeatOutOfRange(0x0404)));
    assert_eq!(corrupt(26, 0x80), Err(WireError::AxisRange));
    let mut zero_generation = GOLDEN_INPUT;
    zero_generation[20] = 0;
    assert_eq!(
        RedundantInputDatagram::decode(&zero_generation),
        Err(WireError::ZeroGeneration)
    );
    // Head tick 1 cannot carry three samples: tick 0 is the checkpoint.
    let mut underflow = GOLDEN_INPUT;
    underflow[8] = 1;
    assert_eq!(
        RedundantInputDatagram::decode(&underflow),
        Err(WireError::TickUnderflow)
    );
    // Swapped byte order of the length field.
    let mut swapped = GOLDEN_INPUT;
    swapped.swap(2, 3);
    assert!(RedundantInputDatagram::decode(&swapped).is_err());

    let mut unsorted = GOLDEN_BUNDLE;
    unsorted[24] = 5; // first record seat 5 now follows... and precedes seat 3
    assert_eq!(
        RoomBundlePacket::decode(&unsorted),
        Err(WireError::RecordOrder)
    );
    let mut out_of_span = GOLDEN_BUNDLE;
    out_of_span[38] = 1;
    assert_eq!(
        RoomBundlePacket::decode(&out_of_span),
        Err(WireError::RecordTick)
    );
    let mut bad_op = GOLDEN_BUNDLE;
    bad_op[27] = 9;
    assert_eq!(RoomBundlePacket::decode(&bad_op), Err(WireError::BadOp(9)));
    let mut bad_parts = GOLDEN_BUNDLE;
    bad_parts[20] = 2;
    assert_eq!(
        RoomBundlePacket::decode(&bad_parts),
        Err(WireError::BadParts)
    );
    let mut reserved = GOLDEN_DIGEST;
    reserved[18] = 1;
    assert_eq!(
        TickDigestVote::decode(&reserved),
        Err(WireError::ReservedNonZero)
    );

    let mut tiny = [0u8; 10];
    assert_eq!(
        golden_input().encode(&mut tiny),
        Err(WireError::BufferTooSmall { needed: 48 })
    );
}

#[test]
fn multi_part_bundles_split_and_reassemble_in_any_order() {
    let records: Vec<_> = (0..95u16)
        .map(|seat| RoomBundleRecord {
            seat: SeatId(seat),
            tick_delta: 0,
            op: RecordOp::Sample(script(seat, 1)),
        })
        .collect();
    let mut buf = vec![0u8; 4 * MAX_DATAGRAM_LEN];
    let n = encode_bundle_parts(&mut buf, ROOM, EPOCH, Tick(1), 1, &records).unwrap();
    let parts: Vec<_> = split_datagrams(&buf[..n])
        .map(|p| RoomBundlePacket::decode(p.unwrap()).unwrap())
        .collect();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].records.len(), MAX_RECORDS_PER_PART);
    assert_eq!(parts[1].records.len(), 1);
    assert!(split_datagrams(&buf[..n]).all(|p| p.unwrap().len() <= MAX_INNER_LEN));

    let cfg = RollbackConfig {
        max_seats: 96,
        ..config(96, 95)
    };
    let mut session = RollbackSession::new(Arena::new(96), cfg, InputAuthority::Relay).unwrap();
    let enter: Vec<_> = (0..96u16)
        .map(|seat| RoomBundleRecord {
            seat: SeatId(seat),
            tick_delta: 0,
            op: RecordOp::Enter(Generation::FIRST),
        })
        .collect();
    // Enter everyone at tick 1, then samples arrive at tick 2.
    let mut enter_bytes = vec![0u8; 4 * MAX_DATAGRAM_LEN];
    let m = encode_bundle_parts(&mut enter_bytes, ROOM, EPOCH, Tick(1), 1, &enter).unwrap();
    for part in split_datagrams(&enter_bytes[..m]) {
        session
            .ingest_room_bundle(&RoomBundlePacket::decode(part.unwrap()).unwrap())
            .unwrap();
    }
    let n = encode_bundle_parts(&mut buf, ROOM, EPOCH, Tick(2), 1, &records).unwrap();
    let parts: Vec<_> = split_datagrams(&buf[..n])
        .map(|p| RoomBundlePacket::decode(p.unwrap()).unwrap())
        .collect();
    session.advance_local(CompactInput8B::NEUTRAL).unwrap();
    assert_eq!(session.confirmed_tick(), Tick(1));
    session.advance_local(CompactInput8B::NEUTRAL).unwrap();
    let late = session.ingest_room_bundle(&parts[1]).unwrap();
    assert_eq!(
        late.confirmed_up_to,
        Tick(1),
        "one part of two must not seal"
    );
    let repeat = session.ingest_room_bundle(&parts[1]).unwrap();
    assert_eq!(repeat.duplicate_samples, 1);
    let sealed = session.ingest_room_bundle(&parts[0]).unwrap();
    assert_eq!(sealed.confirmed_up_to, Tick(2));
    assert!(
        sealed.rolled_back_ticks >= 1,
        "remote samples differ from the neutral prediction"
    );
    let row = session.used_inputs(Tick(2)).unwrap();
    assert_eq!(row[94], SeatInput::Active(script(94, 1)));
    assert_eq!(row[95], SeatInput::Active(CompactInput8B::NEUTRAL));
}

#[test]
fn checkpoint_chunks_roundtrip_and_reject_conflicts() {
    let payload: Vec<u8> = (0..3000u32).map(|i| (i * 7 % 251) as u8).collect();
    let chunks = split_checkpoint(ROOM, Tick(250), StateHash(42), &payload).unwrap();
    assert_eq!(chunks.len(), 3);
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    let mut assembler: Option<CheckpointAssembler> = None;
    for chunk in chunks.iter().rev() {
        let n = chunk.encode(&mut buf).unwrap();
        assert!(n <= MAX_INNER_LEN);
        let decoded = CheckpointChunk::decode(&buf[..n]).unwrap();
        assert_eq!(&decoded, chunk);
        let asm = assembler.get_or_insert_with(|| CheckpointAssembler::new(&decoded));
        asm.insert(&decoded).unwrap();
        asm.insert(&decoded).unwrap();
    }
    let asm = assembler.unwrap();
    assert_eq!(asm.finish().unwrap(), payload);
    let mut conflicting = chunks[0].clone();
    conflicting.payload[0] ^= 1;
    let mut fresh = CheckpointAssembler::new(&chunks[0]);
    fresh.insert(&chunks[0]).unwrap();
    assert_eq!(fresh.insert(&conflicting), Err(AssemblyError::Conflict(0)));
    let mut short = chunks[0].clone();
    short.payload.pop();
    assert_eq!(short.encode(&mut buf), Err(WireError::BadChunk));
}

#[test]
fn compact_input_converts_input_cmd_deterministically() {
    let cmd = InputCmd {
        axes: Vec3::new(1.0, -0.5, 0.25),
        basis: ControlBasis::Heading,
        pointer: Vec2::default(),
        pressed: 0b10,
        held: 0b1010,
    };
    let compact = CompactInput8B::from_input_cmd(&cmd, 9).unwrap();
    // 0.5 * 127 = 63.5 rounds away from zero; 0.25 * 127 = 31.75 rounds to 32.
    assert_eq!(compact.axes, [127, -64, 32, 1]);
    assert_eq!(compact.buttons, 0b1010);
    assert_eq!(compact.sequence, 9);
    let back = compact.to_input_cmd(0b1000);
    assert_eq!(back.basis, ControlBasis::Heading);
    assert_eq!(back.held, 0b1010);
    assert_eq!(back.pressed, 0b0010);
    assert_eq!(back.axes.x, 1.0);
    assert_eq!(CompactInput8B::from_bytes(compact.to_bytes()), compact);

    let reject = |cmd: InputCmd| CompactInput8B::from_input_cmd(&cmd, 0);
    assert!(reject(InputCmd {
        held: 1 << 16,
        ..cmd
    })
    .is_err());
    assert!(reject(InputCmd {
        pointer: Vec2 { x: 1.0, y: 0.0 },
        ..cmd
    })
    .is_err());
    assert!(reject(InputCmd {
        axes: Vec3::new(f32::NAN, 0.0, 0.0),
        ..cmd
    })
    .is_err());
}

// ---------------------------------------------------------------------------
// Redundancy, ordering and rollback
// ---------------------------------------------------------------------------

#[test]
fn triple_redundancy_survives_two_consecutive_drops_with_zero_missing_inputs() {
    const TICKS: u64 = 300;
    let mut receiver =
        RollbackSession::new(Arena::new(2), config(2, 0), InputAuthority::Peers).unwrap();
    let (mut accepted, mut duplicates, mut dropped, mut stalls) = (0, 0, 0, 0);
    for tick in 1..=TICKS {
        if receiver.advance_local(script(0, tick)).is_err() {
            stalls += 1;
        }
        // Burst loss: the datagrams for ticks t-2 and t-1 are lost, t arrives.
        if tick % 3 != 0 {
            dropped += 1;
            continue;
        }
        let stats = receiver
            .ingest_remote_input(&wire_roundtrip(&scripted_datagram(1, tick, 3)))
            .unwrap();
        accepted += stats.accepted_samples;
        duplicates += stats.duplicate_samples;
    }
    assert_eq!(dropped, 200, "66% of datagrams dropped");
    assert_eq!(stalls, 0, "two drops never exhaust the horizon");
    assert_eq!(
        accepted as u64, TICKS,
        "every remote input arrived: zero missing"
    );
    assert_eq!(duplicates, 0);
    assert_eq!(receiver.confirmed_tick(), Tick(TICKS));
    assert_eq!(
        receiver.local_digest(Tick(TICKS)),
        Some(reference_hash(2, TICKS))
    );
}

#[test]
fn out_of_order_and_duplicated_delivery_converges() {
    const TICKS: u64 = 64;
    let mut receiver =
        RollbackSession::new(Arena::new(2), config(2, 0), InputAuthority::Peers).unwrap();
    let mut rolled = 0;
    let mut accepted = 0;
    for block in 0..TICKS / 8 {
        for i in 1..=8 {
            receiver.advance_local(script(0, block * 8 + i)).unwrap();
        }
        // Single-sample datagrams for the block arrive newest first, twice.
        for i in (1..=8).rev().chain(1..=8) {
            let stats = receiver
                .ingest_remote_input(&scripted_datagram(1, block * 8 + i, 1))
                .unwrap();
            rolled += stats.rolled_back_ticks;
            accepted += stats.accepted_samples;
        }
    }
    assert_eq!(accepted as u64, TICKS);
    assert!(rolled > 0, "reordering must exercise corrections");
    assert_eq!(receiver.confirmed_tick(), Tick(TICKS));
    assert_eq!(
        receiver.local_digest(Tick(TICKS)),
        Some(reference_hash(2, TICKS))
    );
    let conflicting = RedundantInputDatagram::new(
        ROOM,
        EPOCH,
        key(1),
        Tick(TICKS + 1),
        &[CompactInput8B {
            buttons: 3,
            ..script(1, TICKS + 1)
        }],
    )
    .unwrap();
    receiver
        .ingest_remote_input(&scripted_datagram(1, TICKS + 1, 1))
        .unwrap();
    assert_eq!(
        receiver.ingest_remote_input(&conflicting),
        Err(RollbackError::ConflictingInput {
            tick: Tick(TICKS + 1),
            seat: SeatId(1)
        })
    );
}

/// Deterministic lossy network with random per-packet latency.
struct Net {
    rng: Pcg32,
    loss_per_mille: u32,
    max_latency: u32,
    queue: Vec<(u64, usize, Vec<u8>)>,
    dropped: u64,
}

impl Net {
    fn new(seed: u64, loss_per_mille: u32, max_latency: u32) -> Self {
        Self {
            rng: Pcg32::new(seed, 7),
            loss_per_mille,
            max_latency,
            queue: Vec::new(),
            dropped: 0,
        }
    }

    fn send(&mut self, now: u64, to: usize, bytes: &[u8]) {
        if self.rng.range_u32(1000) < self.loss_per_mille {
            self.dropped += 1;
            return;
        }
        let latency = 1 + u64::from(self.rng.range_u32(self.max_latency));
        self.queue.push((now + latency, to, bytes.to_vec()));
    }

    fn due(&mut self, now: u64) -> Vec<(usize, Vec<u8>)> {
        let (due, rest): (Vec<_>, Vec<_>) = self.queue.drain(..).partition(|(at, _, _)| *at <= now);
        self.queue = rest;
        due.into_iter().map(|(_, to, bytes)| (to, bytes)).collect()
    }
}

struct MeshRun {
    peers: Vec<RollbackSession<Arena>>,
    rolled_back: u64,
    dropped: u64,
    earliest_desync: Option<DigestCheckOutcome>,
}

fn desync_tick(outcome: &Option<DigestCheckOutcome>) -> Option<Tick> {
    match outcome {
        Some(DigestCheckOutcome::Desync { tick, .. }) => Some(*tick),
        _ => None,
    }
}

/// Full-mesh peer run. Every frame each peer advances one tick if its
/// horizon allows, sends its newest three samples plus a repair datagram
/// above the last tick the remote acknowledged, and reports a digest of its
/// newly confirmed tick. The newest report doubles as the acknowledgement;
/// reports a receiver cannot check yet are re-checked every frame.
fn run_peer_mesh(
    seats: u16,
    target: u64,
    loss_per_mille: u32,
    corrupt: Option<(usize, u64)>,
    seed: u64,
) -> MeshRun {
    let n = usize::from(seats);
    let mut peers: Vec<_> = (0..seats)
        .map(|seat| {
            let mut world = Arena::new(n);
            if let Some((who, tick)) = corrupt {
                if who == usize::from(seat) {
                    world.corrupt_at = Some(tick);
                }
            }
            let cfg = RollbackConfig {
                history_len: 512,
                ..config(seats, seat)
            };
            RollbackSession::new(world, cfg, InputAuthority::Peers).unwrap()
        })
        .collect();
    let mut net = Net::new(seed, loss_per_mille, 6);
    let mut acked = vec![vec![0u64; n]; n];
    let mut rolled_back = 0u64;
    let mut earliest_desync: Option<DigestCheckOutcome> = None;
    let mut unchecked: Vec<Vec<TickDigestVote>> = vec![Vec::new(); n];
    let mut last_voted = vec![0u64; n];
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    for frame in 0..target * 8 {
        for (to, bytes) in net.due(frame) {
            match peek_header(&bytes).unwrap().kind {
                PacketKind::Input => {
                    let datagram = RedundantInputDatagram::decode(&bytes).unwrap();
                    let stats = peers[to].ingest_remote_input(&datagram).unwrap();
                    rolled_back += u64::from(stats.rolled_back_ticks);
                }
                PacketKind::Digest => {
                    let vote = TickDigestVote::decode(&bytes).unwrap();
                    let from = vote.seat.seat.index();
                    acked[to][from] = acked[to][from].max(vote.tick.0);
                    unchecked[to].push(vote);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        for (peer, votes) in peers.iter().zip(&mut unchecked) {
            votes.retain(|vote| {
                match peer.verify_peer_digest(vote.tick, vote.seat.seat, vote.state_hash) {
                    DigestCheckOutcome::Pending => true,
                    outcome @ DigestCheckOutcome::Desync { tick, .. } => {
                        if desync_tick(&earliest_desync).is_none_or(|t| tick < t) {
                            earliest_desync = Some(outcome);
                        }
                        false
                    }
                    DigestCheckOutcome::Match | DigestCheckOutcome::Expired => false,
                }
            });
        }
        for seat in 0..seats {
            let me = usize::from(seat);
            let peer = &mut peers[me];
            if peer.current_tick().0 < target && peer.can_advance() {
                let tick = peer.current_tick().0 + 1;
                peer.advance_local(script(seat, tick)).unwrap();
            }
            let current = peer.current_tick().0;
            let confirmed = peer.confirmed_tick().0;
            let fresh = peer.local_datagram(ROOM, EPOCH, key(seat), DEFAULT_REDUNDANCY);
            let mut votes: Vec<_> = (last_voted[me] + 1..=confirmed)
                .map(|tick| {
                    peer.digest_vote(ROOM, EPOCH, key(seat), Tick(tick))
                        .unwrap()
                })
                .collect();
            if votes.is_empty() {
                // Keep acknowledging during stalls.
                votes.push(
                    peer.digest_vote(ROOM, EPOCH, key(seat), Tick(confirmed))
                        .unwrap(),
                );
            }
            last_voted[me] = confirmed;
            for remote in (0..n).filter(|r| *r != me) {
                if let Some(datagram) = fresh {
                    let len = datagram.encode(&mut buf).unwrap();
                    net.send(frame, remote, &buf[..len]);
                }
                let repair_head = (acked[me][remote] + 3).min(current);
                if repair_head > acked[me][remote] {
                    let len = scripted_datagram(seat, repair_head, repair_head - acked[me][remote])
                        .encode(&mut buf)
                        .unwrap();
                    net.send(frame, remote, &buf[..len]);
                }
                for vote in &votes {
                    let len = vote.encode(&mut buf).unwrap();
                    net.send(frame, remote, &buf[..len]);
                }
            }
        }
        if peers.iter().all(|p| p.confirmed_tick().0 == target) {
            break;
        }
    }
    MeshRun {
        peers,
        rolled_back,
        dropped: net.dropped,
        earliest_desync,
    }
}

#[test]
fn four_peers_with_latency_and_loss_converge_at_tick_600() {
    const TARGET: u64 = 600;
    let run = run_peer_mesh(4, TARGET, 150, None, 0xA11CE);
    let expected = reference_hash(4, TARGET);
    for (seat, peer) in run.peers.iter().enumerate() {
        assert_eq!(
            peer.confirmed_tick(),
            Tick(TARGET),
            "peer {seat} did not confirm"
        );
        assert_eq!(
            peer.local_digest(Tick(TARGET)),
            Some(expected),
            "peer {seat} diverged"
        );
    }
    assert!(run.rolled_back > 0, "latency must force corrections");
    assert!(run.dropped > 0, "loss must be exercised");
    assert_eq!(run.earliest_desync, None);
    for peer in &run.peers[1..] {
        assert_eq!(
            run.peers[0].verify_peer_digest(
                Tick(TARGET),
                peer.config().local_seat,
                peer.local_digest(Tick(TARGET)).unwrap()
            ),
            DigestCheckOutcome::Match
        );
    }
}

#[test]
fn intentional_corruption_is_caught_at_the_exact_tick() {
    const TARGET: u64 = 450;
    const CORRUPT: u64 = 417;
    let run = run_peer_mesh(3, TARGET, 0, Some((2, CORRUPT)), 0xBAD);
    let (honest, faulty) = (&run.peers[0], &run.peers[2]);
    let mut first = None;
    for tick in 1..=TARGET {
        let peer_hash = faulty.local_digest(Tick(tick)).expect("retained");
        let mut buf = [0u8; DIGEST_LEN];
        TickDigestVote {
            room: ROOM,
            epoch: EPOCH,
            seat: key(2),
            tick: Tick(tick),
            state_hash: peer_hash,
        }
        .encode(&mut buf)
        .unwrap();
        let vote = TickDigestVote::decode(&buf).unwrap();
        let outcome = honest.verify_peer_digest(vote.tick, vote.seat.seat, vote.state_hash);
        if outcome != DigestCheckOutcome::Match {
            first = Some(outcome);
            break;
        }
    }
    match first {
        Some(DigestCheckOutcome::Desync {
            tick,
            peer_seat,
            expected,
            actual,
        }) => {
            assert_eq!(tick, Tick(CORRUPT));
            assert_eq!(peer_seat, SeatId(2));
            assert_ne!(expected, actual);
        }
        other => panic!("expected a desync at {CORRUPT}, got {other:?}"),
    }
    // The live digest exchange flags the same first tick.
    assert_eq!(desync_tick(&run.earliest_desync), Some(Tick(CORRUPT)));
    assert_eq!(
        run.peers[1].verify_peer_digest(
            Tick(TARGET),
            SeatId(0),
            honest.local_digest(Tick(TARGET)).unwrap()
        ),
        DigestCheckOutcome::Match
    );
    assert_eq!(
        honest.verify_peer_digest(Tick(TARGET + 1), SeatId(2), StateHash(0)),
        DigestCheckOutcome::Pending
    );
}

// ---------------------------------------------------------------------------
// Relay authority and late join
// ---------------------------------------------------------------------------

/// Minimal in-test sealer with the relay's rules: enter at the next seal,
/// sparse sample records, omissions hold the previous sample.
struct Sealer {
    seats: u16,
    next_seal: u64,
    members: Vec<Option<(Generation, u64)>>,
    pending_enter: Vec<bool>,
    held: Vec<CompactInput8B>,
    inbox: BTreeMap<(u64, u16), CompactInput8B>,
    sealed: Vec<Vec<u8>>,
}

impl Sealer {
    fn new(seats: u16) -> Self {
        Self {
            seats,
            next_seal: 1,
            members: vec![None; usize::from(seats)],
            pending_enter: vec![false; usize::from(seats)],
            held: vec![CompactInput8B::NEUTRAL; usize::from(seats)],
            inbox: BTreeMap::new(),
            sealed: vec![Vec::new()],
        }
    }

    fn admit(&mut self, seat: u16) -> u64 {
        self.members[usize::from(seat)] = Some((Generation::FIRST, self.next_seal));
        self.pending_enter[usize::from(seat)] = true;
        self.next_seal
    }

    fn ingest(&mut self, bytes: &[u8]) {
        let datagram = RedundantInputDatagram::decode(bytes).unwrap();
        let seat = datagram.seat.seat.0;
        let Some((_, enter)) = self.members[usize::from(seat)] else {
            return;
        };
        for (tick, sample) in datagram.samples() {
            if tick.0 > enter && tick.0 >= self.next_seal {
                self.inbox.entry((tick.0, seat)).or_insert(sample);
            }
        }
    }

    fn seal(&mut self) -> Vec<u8> {
        let tick = self.next_seal;
        let mut records = Vec::new();
        for seat in 0..self.seats {
            let i = usize::from(seat);
            let op = if std::mem::take(&mut self.pending_enter[i]) {
                self.held[i] = CompactInput8B::NEUTRAL;
                Some(RecordOp::Enter(Generation::FIRST))
            } else {
                match self.inbox.remove(&(tick, seat)) {
                    Some(sample) if sample != self.held[i] => {
                        self.held[i] = sample;
                        Some(RecordOp::Sample(sample))
                    }
                    _ => None,
                }
            };
            if let Some(op) = op {
                records.push(RoomBundleRecord {
                    seat: SeatId(seat),
                    tick_delta: 0,
                    op,
                });
            }
        }
        self.inbox.retain(|(t, _), _| *t > tick);
        let packet = RoomBundlePacket::single(ROOM, EPOCH, Tick(tick), 1, records).unwrap();
        let mut bytes = vec![0u8; packet.encoded_len()];
        packet.encode(&mut bytes).unwrap();
        self.sealed.push(bytes.clone());
        self.next_seal += 1;
        bytes
    }
}

#[test]
fn late_joiner_loads_checkpoint_at_250_and_matches_peers_at_600() {
    const TARGET: u64 = 600;
    const JOIN_AT: u64 = 250;
    const SEATS: u16 = 5;
    const JOINER: usize = 4;
    const SEAL_DELAY: u64 = 3;
    let cfg = |seat| config(SEATS, seat);
    let mut clients: Vec<Option<RollbackSession<Arena>>> = (0..SEATS)
        .map(|seat| {
            (usize::from(seat) != JOINER).then(|| {
                RollbackSession::new(
                    Arena::new(usize::from(SEATS)),
                    cfg(seat),
                    InputAuthority::Relay,
                )
                .unwrap()
            })
        })
        .collect();
    let mut sealer = Sealer::new(SEATS);
    for seat in 0..4 {
        assert_eq!(sealer.admit(seat), 1);
    }
    let mut uplink = Net::new(0x5EED, 200, 3);
    let mut downlink = Net::new(0xD0D0, 0, 4);
    let mut entered_at: Vec<Option<u64>> = vec![Some(1); usize::from(SEATS)];
    entered_at[JOINER] = None;
    let mut rolled_back = 0u64;
    let mut checkpoint_bytes = 0;
    let mut buf = [0u8; MAX_DATAGRAM_LEN];

    for frame in 1..TARGET * 6 {
        for (_, bytes) in uplink.due(frame) {
            sealer.ingest(&bytes);
        }
        for (to, bytes) in downlink.due(frame) {
            let packet = RoomBundlePacket::decode(&bytes).unwrap();
            let client = clients[to].as_mut().unwrap();
            rolled_back += u64::from(
                client
                    .ingest_room_bundle(&packet)
                    .unwrap()
                    .rolled_back_ticks,
            );
        }
        // Late join: once the donor confirms tick 250, stream its checkpoint.
        if clients[JOINER].is_none() {
            let donor = clients[0].as_ref().unwrap();
            if let Some((snapshot, hash)) = donor.checkpoint_at(Tick(JOIN_AT)) {
                let chunks =
                    split_checkpoint(ROOM, Tick(JOIN_AT), hash, &snapshot.to_bytes()).unwrap();
                let mut assembler = CheckpointAssembler::new(&chunks[0]);
                for chunk in chunks.iter().rev() {
                    let n = chunk.encode(&mut buf).unwrap();
                    checkpoint_bytes += n;
                    assembler
                        .insert(&CheckpointChunk::decode(&buf[..n]).unwrap())
                        .unwrap();
                }
                let restored = Arena::from_bytes(&assembler.finish().unwrap());
                let mut joiner = RollbackSession::new(
                    Arena::new(usize::from(SEATS)),
                    cfg(JOINER as u16),
                    InputAuthority::Relay,
                )
                .unwrap();
                let mut tampered = restored.clone();
                tampered.bodies[1].score += 1;
                assert!(matches!(
                    joiner.load_late_join_checkpoint(
                        Tick(JOIN_AT),
                        tampered,
                        assembler.state_hash()
                    ),
                    Err(RollbackError::CheckpointHashMismatch { .. })
                ));
                assert_eq!(
                    joiner.current_tick(),
                    Tick(0),
                    "rejected checkpoint leaves the session untouched"
                );
                joiner
                    .load_late_join_checkpoint(assembler.tick(), restored, assembler.state_hash())
                    .unwrap();
                assert_eq!(joiner.confirmed_tick(), Tick(JOIN_AT));
                entered_at[JOINER] = Some(sealer.admit(JOINER as u16));
                // Retained suffix: every bundle sealed after the checkpoint.
                for bytes in &sealer.sealed[(JOIN_AT as usize + 1)..] {
                    downlink.send(frame, JOINER, bytes);
                }
                clients[JOINER] = Some(joiner);
            }
        }
        if frame > SEAL_DELAY
            && sealer.next_seal <= TARGET
            && sealer.next_seal <= frame - SEAL_DELAY
        {
            let bytes = sealer.seal();
            for to in (0..usize::from(SEATS)).filter(|i| clients[*i].is_some()) {
                downlink.send(frame, to, &bytes);
            }
        }
        for seat in 0..SEATS {
            let i = usize::from(seat);
            let Some(client) = clients[i].as_mut() else {
                continue;
            };
            // Clients may run two ticks per frame to catch up with the seal clock.
            let budget = if i == JOINER { 16 } else { 2 };
            for _ in 0..budget {
                if client.current_tick().0 >= TARGET.min(frame) || !client.can_advance() {
                    break;
                }
                let tick = client.current_tick().0 + 1;
                client.advance_local(script(seat, tick)).unwrap();
            }
            let entered = entered_at[i].unwrap();
            if client.current_tick().0 > entered {
                let mut datagram = client
                    .local_datagram(ROOM, EPOCH, key(seat), DEFAULT_REDUNDANCY)
                    .unwrap();
                let fresh =
                    (client.current_tick().0 - entered).min(u64::from(datagram.count)) as u8;
                if fresh < datagram.count {
                    datagram = RedundantInputDatagram::new(
                        ROOM,
                        EPOCH,
                        key(seat),
                        datagram.head_tick,
                        &datagram.samples[..usize::from(fresh)],
                    )
                    .unwrap();
                }
                let n = datagram.encode(&mut buf).unwrap();
                uplink.send(frame, 0, &buf[..n]);
            }
        }
        if clients
            .iter()
            .all(|c| c.as_ref().is_some_and(|c| c.confirmed_tick().0 == TARGET))
        {
            break;
        }
    }

    let clients: Vec<_> = clients.into_iter().map(Option::unwrap).collect();
    let final_hash = clients[0].local_digest(Tick(TARGET)).unwrap();
    for (seat, client) in clients.iter().enumerate() {
        assert_eq!(
            client.confirmed_tick(),
            Tick(TARGET),
            "client {seat} did not confirm"
        );
        assert_eq!(
            client.local_digest(Tick(TARGET)),
            Some(final_hash),
            "client {seat} diverged"
        );
    }
    assert!(rolled_back > 0, "late uplink input must force corrections");
    assert!(checkpoint_bytes > 0);
    let joined = clients[JOINER].used_inputs(Tick(TARGET)).unwrap();
    assert!(
        matches!(joined[JOINER], SeatInput::Active(_)),
        "joiner entered the simulation"
    );

    // An observer that replays every sealed bundle from tick zero agrees.
    let mut observer = RollbackSession::new(
        Arena::new(usize::from(SEATS)),
        cfg(0),
        InputAuthority::Relay,
    )
    .unwrap();
    for bytes in &sealer.sealed[1..] {
        observer
            .ingest_room_bundle(&RoomBundlePacket::decode(bytes).unwrap())
            .unwrap();
        observer.advance_local(CompactInput8B::NEUTRAL).unwrap();
    }
    assert_eq!(observer.local_digest(Tick(TARGET)), Some(final_hash));
}

#[test]
fn config_and_authority_guards() {
    let bad =
        |cfg: RollbackConfig| RollbackSession::new(Arena::new(2), cfg, InputAuthority::Peers).err();
    assert_eq!(bad(config(0, 0)), Some(RollbackError::InvalidConfig));
    assert_eq!(bad(config(2, 2)), Some(RollbackError::InvalidConfig));
    assert_eq!(
        bad(RollbackConfig {
            history_len: 9,
            ..config(2, 0)
        }),
        Some(RollbackError::InvalidConfig)
    );
    assert!(RollbackConfig {
        max_seats: MAX_SEATS,
        ..config(2, 0)
    }
    .validate()
    .is_ok());
    let mut peers =
        RollbackSession::new(Arena::new(2), config(2, 0), InputAuthority::Peers).unwrap();
    assert_eq!(
        peers.ingest_room_bundle(&golden_bundle()),
        Err(RollbackError::WrongAuthority)
    );
    for tick in 1..=8 {
        peers.advance_local(script(0, tick)).unwrap();
    }
    assert!(!peers.can_advance());
    assert_eq!(
        peers.advance_local(script(0, 9)),
        Err(RollbackError::PredictionStalled)
    );
    assert_eq!(
        peers.ingest_remote_input(&scripted_datagram(1, 200, 1)),
        Err(RollbackError::BeyondWindow { tick: Tick(200) })
    );
    let stale_generation = RedundantInputDatagram::new(
        ROOM,
        EPOCH,
        SeatKey {
            seat: SeatId(1),
            generation: Generation::new(2).unwrap(),
        },
        Tick(1),
        &[script(1, 1)],
    )
    .unwrap();
    assert_eq!(
        peers.ingest_remote_input(&stale_generation),
        Err(RollbackError::GenerationMismatch { seat: SeatId(1) })
    );
}

#[test]
fn a_1024_seat_session_predicts_and_confirms() {
    let cfg = RollbackConfig {
        max_seats: MAX_SEATS,
        local_seat: SeatId(0),
        prediction_horizon: 8,
        history_len: 32,
    };
    let mut session = RollbackSession::new(Arena::new(1024), cfg, InputAuthority::Peers).unwrap();
    for seat in 1..MAX_SEATS {
        session
            .ingest_remote_input(&scripted_datagram(seat, 4, 4))
            .unwrap();
    }
    for tick in 1..=4u64 {
        session.advance_local(script(0, tick)).unwrap();
    }
    assert_eq!(session.confirmed_tick(), Tick(4));
    assert_eq!(session.local_digest(Tick(4)), Some(reference_hash(1024, 4)));
    // Tick 5 is predicted for 1,023 remote seats, then confirmed.
    session.advance_local(script(0, 5)).unwrap();
    for seat in 1..MAX_SEATS {
        session
            .ingest_remote_input(&scripted_datagram(seat, 5, 1))
            .unwrap();
    }
    assert_eq!(session.confirmed_tick(), Tick(5));
    assert_eq!(session.local_digest(Tick(5)), Some(reference_hash(1024, 5)));
}
