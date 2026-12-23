use std::cell::RefCell;

use strata_core::DetHasher;
use strata_net::{digest_probe::*, *};

const COLUMNS: u8 = 3;
const PAGES: u32 = 3;
const ROWS: u8 = 64;
const FAULT: (u8, u32, u8) = (1, 2, 37);

#[derive(Clone, Default)]
struct Fixture {
    tick: u64,
    fault: bool,
    injected: bool,
    read_pages: RefCell<Vec<u8>>,
    read_rows: RefCell<Vec<(u8, u32)>>,
}

impl Fixture {
    fn value(&self, column: u8, page: u32, row: u8) -> u64 {
        self.tick
            + u64::from(column)
            + u64::from(page)
            + u64::from(row)
            + u64::from(self.injected && (column, page, row) == FAULT)
    }

    fn page(&self, column: u8, page: u32) -> ProbePageDigest {
        let mut h = DetHasher::new();
        for row in 0..ROWS {
            h.write_u64(self.value(column, page, row));
        }
        ProbePageDigest {
            page,
            occupied: u64::MAX,
            digest: h.finish(),
        }
    }

    fn column(&self, column: u8) -> ProbeColumnDigest {
        let mut h = DetHasher::new();
        for page in 0..PAGES {
            h.write_u64(self.page(column, page).digest);
        }
        ProbeColumnDigest {
            column,
            digest: h.finish(),
        }
    }
}

impl ProbeableState for Fixture {
    fn column_digests(&self) -> Vec<ProbeColumnDigest> {
        (0..COLUMNS)
            .rev()
            .map(|column| self.column(column))
            .collect()
    }

    fn page_digests(&self, column: u8) -> Vec<ProbePageDigest> {
        self.read_pages.borrow_mut().push(column);
        (0..PAGES)
            .rev()
            .map(|page| self.page(column, page))
            .collect()
    }

    fn page_rows(&self, column: u8, page: u32) -> Vec<ProbeRowEntry> {
        self.read_rows.borrow_mut().push((column, page));
        (0..ROWS)
            .rev()
            .map(|row| ProbeRowEntry {
                row,
                key: format!("item_{}", page * u32::from(ROWS) + u32::from(row)),
                field_values: vec![
                    ("value".into(), self.value(column, page, row).to_string()),
                    ("index".into(), row.to_string()),
                ],
            })
            .collect()
    }
}

impl RollbackWorld for Fixture {
    type Snapshot = Self;

    fn save(&self) -> Self {
        self.clone()
    }

    fn restore(&mut self, snapshot: &Self) {
        self.clone_from(snapshot);
    }

    fn advance(&mut self, tick: Tick, _: &[SeatInput]) {
        self.tick = tick.0;
        self.injected = self.fault && tick.0 >= 4;
    }

    fn state_hash(&self) -> StateHash {
        let mut h = DetHasher::new();
        for column in 0..COLUMNS {
            h.write_u64(self.column(column).digest);
        }
        StateHash(h.finish())
    }
}

fn run_peers(fault: bool) -> [RollbackSession<Fixture>; 2] {
    let mut peers = std::array::from_fn(|i| {
        RollbackSession::new(
            Fixture {
                fault: i == 1 && fault,
                ..Fixture::default()
            },
            RollbackConfig {
                max_seats: 2,
                local_seat: SeatId(i as u16),
                prediction_horizon: 2,
                history_len: 8,
            },
            InputAuthority::Peers,
        )
        .unwrap()
    });
    for _ in 0..4 {
        for peer in &mut peers {
            peer.advance_local(CompactInput8B::NEUTRAL).unwrap();
        }
        for i in 0..2 {
            let key = SeatKey {
                seat: SeatId(i as u16),
                generation: Generation::FIRST,
            };
            let packet = peers[i]
                .local_datagram(RoomId(1), RoomEpoch(1), key, 1)
                .unwrap();
            peers[1 - i].ingest_remote_input(&packet).unwrap();
        }
    }
    peers
}

fn outcome(peers: &[RollbackSession<Fixture>; 2]) -> DigestCheckOutcome {
    let tick = Tick(4);
    assert!(peers.iter().all(|peer| peer.confirmed_tick() == tick));
    peers[0].verify_peer_digest(tick, SeatId(1), peers[1].local_digest(tick).unwrap())
}

#[test]
fn matching_rollback_peers_exchange_zero_probe_bytes() {
    let peers = run_peers(false);
    let local = peers[0].world();
    let remote = peers[1].world();
    assert_eq!(outcome(&peers), DigestCheckOutcome::Match);
    assert!(probe_on_outcome(outcome(&peers), local, remote).is_none());
    assert_eq!(
        run_probe_session(Tick(4), local, remote),
        ProbeReport::default()
    );
    assert!(remote.read_pages.borrow().is_empty());
    assert!(remote.read_rows.borrow().is_empty());
}

#[test]
fn three_wire_rounds_localize_one_fault_within_one_page() {
    use DigestProbePacket::*;
    let peers = run_peers(true);
    let local = peers[0].world();
    let remote = peers[1].world();
    let report = probe_on_outcome(outcome(&peers), local, remote).expect("confirmed desync");
    assert_eq!(report.rounds, 3);
    assert_eq!(*remote.read_pages.borrow(), [FAULT.0]);
    assert_eq!(*remote.read_rows.borrow(), [(FAULT.0, FAULT.1)]);
    assert_eq!(
        report.diffs,
        [ProbedFieldDiff {
            column: 1,
            page: 2,
            row: 37,
            key: "item_165".into(),
            field: "value".into(),
            expected: "44".into(),
            actual: "45".into(),
        }]
    );

    let tick = Tick(4);
    let messages = [
        ColumnsRequest { tick },
        Columns {
            tick,
            items: remote.column_digests(),
        },
        PagesRequest {
            tick,
            columns: vec![1],
        },
        Pages {
            tick,
            column: 1,
            items: remote.page_digests(1),
        },
        RowsRequest {
            tick,
            column: 1,
            pages: vec![2],
        },
        Rows {
            tick,
            column: 1,
            page: 2,
            items: remote.page_rows(1, 2),
        },
    ];
    let mut bytes_exchanged = 0;
    for packet in messages {
        let bytes = packet.encode();
        assert_eq!(DigestProbePacket::decode(&bytes), Ok(packet));
        bytes_exchanged += bytes.len();
        for end in 0..bytes.len() {
            assert!(DigestProbePacket::decode(&bytes[..end]).is_err());
        }
    }
    assert_eq!(report.bytes_exchanged, bytes_exchanged);
}

#[test]
fn malformed_probe_packets_are_rejected() {
    use DigestProbePacket::*;
    let mut header = ColumnsRequest { tick: Tick(0x0201) }.encode();
    assert_eq!(&header, b"DPRB\x01\x01\x01\x02\0\0\0\0\0\0");
    header[0] = 0;
    assert!(DigestProbePacket::decode(&header).is_err());
    header[0] = b'D';
    header[4] = 7;
    assert_eq!(
        DigestProbePacket::decode(&header),
        Err(WireError::BadVersion(7))
    );
    header[4] = 1;
    header[5] = 7;
    assert_eq!(
        DigestProbePacket::decode(&header),
        Err(WireError::BadKind(7))
    );
    header[5] = 1;
    header.push(0);
    assert!(DigestProbePacket::decode(&header).is_err());

    let mut oversized = PagesRequest {
        tick: Tick(0),
        columns: vec![],
    }
    .encode();
    oversized[14..18].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        DigestProbePacket::decode(&oversized),
        Err(WireError::TooManyRecords)
    );
    oversized.resize(4 * 1024 * 1024 + 1, 0);
    assert_eq!(
        DigestProbePacket::decode(&oversized),
        Err(WireError::TooManyRecords)
    );

    let mut malformed = Rows {
        tick: Tick(0),
        column: 0,
        page: 0,
        items: vec![ProbeRowEntry {
            row: 64,
            key: "a".into(),
            field_values: vec![],
        }],
    }
    .encode();
    assert!(DigestProbePacket::decode(&malformed).is_err());
    malformed[23] = 0;
    malformed[28] = 255;
    assert!(DigestProbePacket::decode(&malformed).is_err());
}
