//! Browser edge gateway proofs: RFC 6455 handshake and frames, RFC 9297
//! capsules, a real loopback WebSocket room and slow-consumer eviction.

use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};
use strata_net::*;
use strata_server::*;

const EPOCH: RoomEpoch = RoomEpoch(1);
const ROOM: RoomId = RoomId(7);
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn sha1_base64_and_rfc6455_accept_vector() {
    assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    assert_eq!(
        hex(&sha1(b"abc")),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        hex(&sha1(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
    );
    assert_eq!(
        hex(&sha1(&[b'a'; 1_000_000])),
        "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
    );
    for (input, out) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foobar", "Zm9vYmFy"),
    ] {
        assert_eq!(base64_encode(input.as_bytes()), out);
    }
    // RFC 6455 section 1.3.
    assert_eq!(
        compute_websocket_accept_key(KEY),
        "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
    );
}

fn upgrade(path: &str, key: &str) -> String {
    format!(
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
         Connection: keep-alive, Upgrade\r\nSec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    )
}

#[test]
fn upgrade_parser_accepts_browsers_and_rejects_bad_requests() {
    let req = upgrade("/relay?room=7&ticket=t-1", KEY);
    // Incomplete header block waits for more bytes.
    assert_eq!(parse_upgrade_request(&req.as_bytes()[..20], 4096), Ok(None));
    let (parsed, used) = parse_upgrade_request(req.as_bytes(), 4096)
        .unwrap()
        .unwrap();
    assert_eq!(used, req.len());
    assert_eq!(parsed.ticket.as_deref(), Some("t-1"));
    assert!(parsed.wants_subprotocol);
    let response = upgrade_response(&parsed);
    assert!(response.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
    assert!(response.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));

    let cases = [
        (req.replace("GET", "POST"), HandshakeError::Method),
        (
            req.replace("Version: 13", "Version: 8"),
            HandshakeError::Version,
        ),
        (req.replace(KEY, "short"), HandshakeError::Key),
        (
            req.replace("Upgrade: websocket", "Upgrade: h2c"),
            HandshakeError::NotUpgrade,
        ),
        (
            req.replace("HTTP/1.1", "HTTP/1.0"),
            HandshakeError::Malformed,
        ),
    ];
    for (bad, expected) in cases {
        assert_eq!(
            parse_upgrade_request(bad.as_bytes(), 4096),
            Err(expected),
            "{bad}"
        );
    }
    let huge = format!("GET / HTTP/1.1\r\nX: {}\r\n", "a".repeat(600));
    assert_eq!(
        parse_upgrade_request(huge.as_bytes(), 512),
        Err(HandshakeError::TooLarge)
    );
}

#[test]
fn frame_codec_masking_control_and_size_guards() {
    let payload: Vec<u8> = (0..300u16).map(|i| i as u8).collect();
    let mask = [0x37, 0xFA, 0x21, 0x3D];
    let mut wire = Vec::new();
    encode_frame(&mut wire, Opcode::Binary, &payload, Some(mask));
    assert_eq!(wire[1], 0x80 | 126, "16-bit length, masked");
    assert_ne!(&wire[8..], &payload[..], "payload is masked on the wire");
    let frame = decode_frame(&mut wire, 1200, FrameRole::Server)
        .unwrap()
        .unwrap();
    assert_eq!(
        (frame.opcode, frame.fin, frame.consumed),
        (Opcode::Binary, true, 308)
    );
    assert_eq!(&wire[frame.payload], &payload[..]);

    // RFC 6455 section 5.7 examples.
    let mut hello = vec![0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f];
    let f = decode_frame(&mut hello, 125, FrameRole::Client)
        .unwrap()
        .unwrap();
    assert_eq!(&hello[f.payload], b"Hello");
    let mut masked = vec![
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    let f = decode_frame(&mut masked, 125, FrameRole::Server)
        .unwrap()
        .unwrap();
    assert_eq!(&masked[f.payload], b"Hello");

    let mut server = Vec::new();
    encode_frame(&mut server, Opcode::Binary, &payload, None);
    let mut copy = server.clone();
    assert_eq!(
        decode_frame(&mut copy, 1200, FrameRole::Server),
        Err(FrameError::Unmasked)
    );
    assert_eq!(
        decode_frame(&mut server.clone(), 100, FrameRole::Client),
        Err(FrameError::TooLarge { len: 300, max: 100 })
    );
    // The guard fires on the header alone.
    assert!(decode_frame(&mut server[..4].to_vec(), 100, FrameRole::Client).is_err());
    assert_eq!(
        decode_frame(&mut server[..5].to_vec(), 1200, FrameRole::Client),
        Ok(None)
    );
    assert_eq!(
        decode_frame(&mut [0x89, 126, 0, 200], 1200, FrameRole::Client),
        Err(FrameError::BadControl)
    );
    assert_eq!(
        decode_frame(&mut [0x02, 0x00], 1200, FrameRole::Client),
        Err(FrameError::Fragmented)
    );
    assert_eq!(
        decode_frame(&mut [0xC2, 0x00], 1200, FrameRole::Client),
        Err(FrameError::ReservedBits)
    );
}

fn sample(seq: u16) -> CompactInput8B {
    CompactInput8B {
        buttons: seq.wrapping_mul(37),
        axes: [(seq % 100) as i8, -((seq % 90) as i8), 3, 0],
        sequence: seq,
    }
}

fn input_bytes(key: SeatKey, head: u64, samples: &[CompactInput8B]) -> Vec<u8> {
    let datagram = RedundantInputDatagram::new(ROOM, EPOCH, key, Tick(head), samples).unwrap();
    let mut out = vec![0u8; datagram.encoded_len()];
    datagram.encode(&mut out).unwrap();
    out
}

fn wire_samples() -> Vec<Vec<u8>> {
    let key = SeatKey {
        seat: SeatId(2),
        generation: Generation::FIRST,
    };
    let input = input_bytes(key, 9, &[sample(3), sample(2), sample(1)]);
    let records = vec![RoomBundleRecord {
        seat: SeatId(2),
        tick_delta: 0,
        op: RecordOp::Sample(sample(3)),
    }];
    let bundle = RoomBundlePacket::single(ROOM, EPOCH, Tick(9), 1, records).unwrap();
    let mut b = vec![0u8; bundle.encoded_len()];
    bundle.encode(&mut b).unwrap();
    let mut vote = vec![0u8; DIGEST_LEN];
    TickDigestVote {
        room: ROOM,
        epoch: EPOCH,
        seat: key,
        tick: Tick(9),
        state_hash: StateHash(0xDEAD_BEEF),
    }
    .encode(&mut vote)
    .unwrap();
    let chunk = CheckpointChunk {
        room: ROOM,
        tick: Tick(9),
        state_hash: StateHash(1),
        chunk_index: 0,
        total_chunks: 1,
        payload: vec![5; 900],
    };
    let mut c = vec![0u8; chunk.encoded_len()];
    chunk.encode(&mut c).unwrap();
    vec![input, b, vote, c]
}

#[test]
fn webtransport_capsules_carry_identical_wire_payloads() {
    // RFC 9000 appendix A.1 varint vectors.
    for (value, bytes) in [
        (
            151_288_809_941_952_652u64,
            &[0xc2, 0x19, 0x7c, 0x5e, 0xff, 0x14, 0xe8, 0x8c][..],
        ),
        (494_878_333, &[0x9d, 0x7f, 0x3e, 0x7d]),
        (15_293, &[0x7b, 0xbd]),
        (37, &[0x25]),
    ] {
        let mut out = [0u8; 8];
        let n = encode_varint(value, &mut out).unwrap();
        assert_eq!(&out[..n], bytes);
        assert_eq!(decode_varint(bytes), Some((value, bytes.len())));
    }
    assert_eq!(
        decode_varint(&[0x40, 0x25]),
        Some((37, 2)),
        "non-minimal form"
    );
    assert_eq!(
        encode_varint(MAX_VARINT + 1, &mut [0; 8]),
        Err(CapsuleError::VarintRange)
    );

    let packets = wire_samples();
    let kinds: Vec<PacketKind> = packets
        .iter()
        .map(|p| peek_header(p).unwrap().kind)
        .collect();
    assert_eq!(
        kinds,
        [
            PacketKind::Input,
            PacketKind::Bundle,
            PacketKind::Digest,
            PacketKind::CheckpointChunk
        ]
    );
    let mut stream = Vec::new();
    for p in &packets {
        WebTransportCapsule::Datagram(p)
            .encode(&mut stream)
            .unwrap();
        // Unknown capsules interleave and are skipped.
        WebTransportCapsule::Unknown {
            capsule_type: 0x1234,
            value: b"skip",
        }
        .encode(&mut stream)
        .unwrap();
    }
    let mut at = 0;
    let mut decoded = Vec::new();
    while at < stream.len() {
        // Byte-by-byte arrival never yields a partial capsule.
        assert_eq!(
            WebTransportCapsule::decode(&stream[at..at + 1], 1200),
            Ok(None)
        );
        let (capsule, n) = WebTransportCapsule::decode(&stream[at..], 1200)
            .unwrap()
            .unwrap();
        at += n;
        if let WebTransportCapsule::Datagram(v) = capsule {
            decoded.push(v.to_vec());
        }
    }
    assert_eq!(decoded, packets);
    // The same bytes in a WebSocket binary frame decode identically.
    for p in &packets {
        let mut frame = Vec::new();
        encode_frame(&mut frame, Opcode::Binary, p, Some([1, 2, 3, 4]));
        let f = decode_frame(&mut frame, 1200, FrameRole::Server)
            .unwrap()
            .unwrap();
        assert_eq!(&frame[f.payload], &p[..]);
    }
    assert_eq!(
        WebTransportCapsule::decode(&[0x00, 0x44, 0xB1], 1200),
        Err(CapsuleError::TooLarge {
            len: 1201,
            max: 1200
        })
    );
}

fn server_config(port: u16) -> ServerConfig {
    ServerConfig {
        bind: SocketAddr::from(([127, 0, 0, 1], port)),
        max_clients: 16,
        drain: ShardDrainState::Ok,
    }
}

fn relay_limits() -> RelayLimits {
    RelayLimits {
        max_sessions: 16,
        max_rooms: 2,
        max_seats_per_room: 8,
        tick_ring_len: 16,
    }
}

fn gateway_limits() -> GatewayLimits {
    GatewayLimits {
        max_connections: 8,
        max_pending_frames: 32,
        max_pending_bytes: 4096,
        ..GatewayLimits::default()
    }
}

struct Client {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl Client {
    fn connect(server: &mut TcpGatewayServer, ticket: &str) -> (Client, String) {
        let stream = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        stream.set_nodelay(true).unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut client = Client {
            stream,
            buf: Vec::new(),
        };
        client.send_raw(upgrade(&format!("/relay?ticket={ticket}"), KEY).as_bytes());
        let deadline = Instant::now() + Duration::from_secs(5);
        let head = loop {
            server.poll().unwrap();
            client.fill();
            if let Some(end) = client.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8(client.buf[..end + 4].to_vec()).unwrap();
                client.buf.drain(..end + 4);
                break head;
            }
            assert!(Instant::now() < deadline, "no handshake response");
        };
        (client, head)
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        self.stream.set_nonblocking(false).unwrap();
        self.stream.write_all(bytes).unwrap();
        self.stream.set_nonblocking(true).unwrap();
    }

    fn send(&mut self, opcode: Opcode, payload: &[u8]) {
        let mut frame = Vec::new();
        encode_frame(&mut frame, opcode, payload, Some([0xA5, 0x5A, 0x3C, 0xC3]));
        self.send_raw(&frame);
    }

    fn fill(&mut self) -> bool {
        let mut tmp = [0u8; 4096];
        match self.stream.read(&mut tmp) {
            Ok(0) => false,
            Ok(n) => {
                self.buf.extend_from_slice(&tmp[..n]);
                true
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => true,
            Err(_) => false,
        }
    }

    fn recv(&mut self, server: &mut TcpGatewayServer) -> (Opcode, Vec<u8>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(f) = decode_frame(&mut self.buf, 1200, FrameRole::Client).unwrap() {
                let payload = self.buf[f.payload.clone()].to_vec();
                self.buf.drain(..f.consumed);
                return (f.opcode, payload);
            }
            server.poll().unwrap();
            assert!(self.fill(), "connection closed");
            assert!(Instant::now() < deadline, "no frame");
        }
    }

    fn closed(&mut self, server: &mut TcpGatewayServer) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            server.poll().unwrap();
            if !self.fill() {
                return true;
            }
        }
        false
    }
}

#[test]
fn loopback_websocket_room_relays_and_evicts_slow_consumer() {
    assert_eq!(
        TcpGatewayServer::bind(
            server_config(RESERVED_PORT),
            relay_limits(),
            gateway_limits()
        )
        .err(),
        Some(GatewayError::Relay(RelayError::Config(
            ConfigError::ReservedPort
        )))
    );
    let mut server =
        TcpGatewayServer::bind(server_config(0), relay_limits(), gateway_limits()).unwrap();
    server
        .gateway_mut()
        .relay_mut()
        .open_room(ROOM, EPOCH, 4)
        .unwrap();
    for seat in 0..3u16 {
        server
            .gateway_mut()
            .grant_ticket(format!("seat-{seat}"), ROOM, SeatId(seat));
    }

    // Unknown ticket: 401 and close, no seat consumed.
    let (mut intruder, head) = Client::connect(&mut server, "forged");
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");
    assert!(intruder.closed(&mut server));

    let mut clients = Vec::new();
    for seat in 0..3u16 {
        let (client, head) = Client::connect(&mut server, &format!("seat-{seat}"));
        assert!(
            head.starts_with("HTTP/1.1 101 Switching Protocols\r\n"),
            "{head}"
        );
        assert!(head.contains("Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n"));
        assert!(head.contains(&format!("Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL}")));
        clients.push(client);
    }
    assert_eq!(server.gateway().relay().active_sessions(), 3);
    let keys: Vec<SeatKey> = (0..3)
        .map(|seat| SeatKey {
            seat: SeatId(seat),
            generation: Generation::FIRST,
        })
        .collect();

    // Tick 1 publishes the three Enter records to every browser.
    assert_eq!(server.publish(ROOM, Tick(1)).unwrap().frames_queued, 3);
    let mut first = Vec::new();
    for client in &mut clients {
        let (op, payload) = client.recv(&mut server);
        assert_eq!(op, Opcode::Binary);
        first.push(payload);
    }
    assert!(
        first.iter().all(|p| *p == first[0]),
        "one shared publication"
    );
    let bundle = RoomBundlePacket::decode(&first[0]).unwrap();
    assert_eq!(bundle.base_tick, Tick(1));
    assert!(bundle
        .records
        .iter()
        .all(|r| matches!(r.op, RecordOp::Enter(g) if g == Generation::FIRST)));
    assert_eq!(bundle.records.len(), 3);

    // Masked binary input from two seats, sealed into tick 2.
    clients[0].send(Opcode::Binary, &input_bytes(keys[0], 2, &[sample(10)]));
    clients[1].send(
        Opcode::Binary,
        &input_bytes(keys[1], 3, &[sample(21), sample(20)]),
    );
    // A seat cannot speak for another seat.
    clients[2].send(Opcode::Binary, &input_bytes(keys[0], 2, &[sample(99)]));
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.gateway().counters().datagrams_ingested
        + server.gateway().counters().datagrams_rejected
        < 3
    {
        server.poll().unwrap();
        assert!(Instant::now() < deadline, "inputs never arrived");
    }
    assert_eq!(server.gateway().counters().datagrams_ingested, 2);
    assert_eq!(server.gateway().counters().datagrams_rejected, 1);
    assert_eq!(server.gateway().relay().counters().accepted_samples, 3);

    server.publish(ROOM, Tick(2)).unwrap();
    let mut second = Vec::new();
    for client in &mut clients {
        second.push(client.recv(&mut server).1);
    }
    assert!(second.iter().all(|p| *p == second[0]));
    let bundle = RoomBundlePacket::decode(&second[0]).unwrap();
    assert_eq!(
        bundle.records,
        [
            RoomBundleRecord {
                seat: SeatId(0),
                tick_delta: 0,
                op: RecordOp::Sample(sample(10))
            },
            RoomBundleRecord {
                seat: SeatId(1),
                tick_delta: 0,
                op: RecordOp::Sample(sample(20))
            },
        ]
    );

    // Ping -> Pong with the same payload.
    clients[0].send(Opcode::Ping, b"rtt-probe");
    assert_eq!(
        clients[0].recv(&mut server),
        (Opcode::Pong, b"rtt-probe".to_vec())
    );

    // Seat 2 stops reading. Seats 0 and 1 keep receiving every tick while
    // seat 2's kernel buffers and bounded ring fill; it is then evicted.
    let mut slow = clients.pop().unwrap();
    const SLOW_CONN: u32 = 2;
    assert_eq!(
        server.gateway().conn_session(SLOW_CONN),
        server.gateway().relay().session_for(ROOM, SeatId(2))
    );
    let chunk = wire_samples().pop().unwrap();
    assert_eq!(
        peek_header(&chunk).unwrap().kind,
        PacketKind::CheckpointChunk
    );
    let mut tick = 3u64;
    let started = Instant::now();
    while server.gateway().counters().evictions == 0 {
        assert!(tick < 20_000, "slow consumer never evicted");
        for (i, client) in clients.iter_mut().enumerate() {
            let seq = (tick * 2 + i as u64) as u16;
            client.send(Opcode::Binary, &input_bytes(keys[i], tick, &[sample(seq)]));
        }
        let target = server.gateway().relay().counters().datagrams + 2;
        while server.gateway().relay().counters().datagrams < target {
            server.poll().unwrap();
        }
        server.publish(ROOM, Tick(tick)).unwrap();
        for client in &mut clients {
            let (_, payload) = client.recv(&mut server);
            let bundle = RoomBundlePacket::decode(&payload).unwrap();
            assert_eq!(bundle.base_tick, Tick(tick), "fast seats never fall behind");
        }
        // The stalled seat is also being resynced with checkpoint chunks.
        for _ in 0..16 {
            match server.send_datagram(SLOW_CONN, &chunk) {
                Ok(()) | Err(GatewayError::SlowConsumer) | Err(GatewayError::UnknownConnection) => {
                }
                Err(e) => panic!("{e:?}"),
            }
        }
        tick += 1;
    }
    let stalled_ticks = tick - 3;
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(server.gateway().counters().evictions, 1);
    assert_eq!(
        server.gateway().relay().session_for(ROOM, SeatId(2)),
        None,
        "seat released"
    );
    assert!(
        stalled_ticks > 1,
        "kernel buffers absorbed some ticks first"
    );
    // Fast seats are unaffected after the eviction.
    server.publish(ROOM, Tick(tick)).unwrap();
    for client in &mut clients {
        let bundle = RoomBundlePacket::decode(&client.recv(&mut server).1).unwrap();
        assert_eq!(bundle.base_tick, Tick(tick));
        assert!(bundle
            .records
            .iter()
            .any(|r| r.seat == SeatId(2) && matches!(r.op, RecordOp::Leave(_))));
    }
    // The evicted socket is closed by the server after its backlog drains.
    slow.stream.set_nonblocking(false).unwrap();
    slow.stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut sink = vec![0u8; 1 << 16];
    loop {
        match slow.stream.read(&mut sink) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => break,
            Err(e) => panic!("evicted socket not closed: {e}"),
        }
    }

    // Resync: a fresh ticket readmits the seat with the next generation.
    server
        .gateway_mut()
        .grant_ticket("seat-2-resync", ROOM, SeatId(2));
    let (_resync, head) = Client::connect(&mut server, "seat-2-resync");
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");

    // Close handshake: the server echoes the code and releases the seat.
    clients[1].send(Opcode::Close, &1000u16.to_be_bytes());
    assert_eq!(
        clients[1].recv(&mut server),
        (Opcode::Close, 1000u16.to_be_bytes().to_vec())
    );
    assert!(clients[1].closed(&mut server));
    assert_eq!(server.gateway().relay().session_for(ROOM, SeatId(1)), None);

    // Draining shards refuse new sessions with 503.
    server.gateway_mut().grant_ticket("late", ROOM, SeatId(3));
    server
        .gateway_mut()
        .relay_mut()
        .set_drain(ShardDrainState::MaintenanceSoon {
            drain_seconds_remaining: 30,
        });
    let (mut late, head) = Client::connect(&mut server, "late");
    assert!(head.starts_with("HTTP/1.1 503"), "{head}");
    assert!(late.closed(&mut server));
}

#[test]
fn webtransport_session_feeds_the_same_relay() {
    let mut gateway =
        BrowserEdgeGateway::new(server_config(0), relay_limits(), gateway_limits()).unwrap();
    gateway.relay_mut().open_room(ROOM, EPOCH, 2).unwrap();
    gateway.grant_ticket("wt-0", ROOM, SeatId(0));
    gateway.grant_ticket("ws-1", ROOM, SeatId(1));
    assert_eq!(
        gateway.open_webtransport("wt-0-again").err(),
        Some(GatewayError::Handshake(HandshakeError::Unauthorized))
    );
    let wt = gateway.open_webtransport("wt-0").unwrap();
    let ws = gateway.open_websocket().unwrap();
    gateway
        .on_bytes(ws, upgrade("/?ticket=ws-1", KEY).as_bytes())
        .unwrap();
    let (head, _) = gateway.pending_output(ws);
    let head_len = head.len();
    assert!(head.starts_with(b"HTTP/1.1 101"));
    gateway.consume_output(ws, head_len);

    gateway.seal_and_fanout(ROOM, Tick(1)).unwrap();
    let drain = |g: &mut BrowserEdgeGateway, id: u32| {
        let (a, b) = g.pending_output(id);
        let out = [a, b].concat();
        g.consume_output(id, out.len());
        out
    };
    drain(&mut gateway, wt);
    drain(&mut gateway, ws);

    let key = SeatKey {
        seat: SeatId(0),
        generation: Generation::FIRST,
    };
    let mut capsules = Vec::new();
    WebTransportCapsule::Datagram(&input_bytes(key, 2, &[sample(5)]))
        .encode(&mut capsules)
        .unwrap();
    // Split delivery across two stream reads.
    gateway.on_bytes(wt, &capsules[..7]).unwrap();
    gateway.on_bytes(wt, &capsules[7..]).unwrap();
    assert_eq!(gateway.counters().datagrams_ingested, 1);

    gateway.seal_and_fanout(ROOM, Tick(2)).unwrap();
    let wt_out = drain(&mut gateway, wt);
    let mut ws_out = drain(&mut gateway, ws);
    let (capsule, _) = WebTransportCapsule::decode(&wt_out, 1200).unwrap().unwrap();
    let frame = decode_frame(&mut ws_out, 1200, FrameRole::Client)
        .unwrap()
        .unwrap();
    let WebTransportCapsule::Datagram(over_wt) = capsule else {
        panic!("expected datagram capsule");
    };
    assert_eq!(
        over_wt, &ws_out[frame.payload],
        "identical wire bytes on both transports"
    );
    let bundle = RoomBundlePacket::decode(over_wt).unwrap();
    assert_eq!(bundle.records[0].op, RecordOp::Sample(sample(5)));

    // Slow consumer at the core: never drain the WebTransport peer.
    let mut tick = 3;
    while gateway.conn_state(wt) == ConnState::Open {
        let stats = gateway.seal_and_fanout(ROOM, Tick(tick)).unwrap();
        drain(&mut gateway, ws);
        assert!(gateway.pending_frames(wt) <= gateway_limits().max_pending_frames);
        tick += 1;
        if stats.evicted == 1 {
            break;
        }
    }
    assert_eq!(gateway.conn_state(wt), ConnState::Evicted);
    assert_eq!(tick - 3, gateway_limits().max_pending_frames as u64 + 1);
    assert_eq!(gateway.conn_state(ws), ConnState::Open);
    assert_eq!(gateway.relay().session_for(ROOM, SeatId(0)), None);
}
