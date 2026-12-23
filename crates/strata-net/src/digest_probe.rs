//! Out-of-band state comparison by column, page and row.
//!
//! Wire v1 uses a four-byte magic, a version byte, a kind byte (1 through 6
//! in enum order), and a little-endian u64 tick. Lists and UTF-8 strings
//! have little-endian u32 lengths. One packet may occupy at most 4 MiB.

use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::{String, ToString},
    vec::Vec,
};

use crate::{DigestCheckOutcome, Tick, WireError};

const MAGIC: &[u8; 4] = b"DPRB";
const VERSION: u8 = 1;
const MAX_PACKET: usize = 4 * 1024 * 1024;
const MAX_COLUMNS: usize = 256;
const MAX_PAGES: usize = 65_536;
const MAX_ROWS: usize = 64;
const MAX_FIELDS: usize = 256;
const MAX_STRING: usize = 65_535;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeColumnDigest {
    pub column: u8,
    pub digest: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbePageDigest {
    pub page: u32,
    pub occupied: u64,
    pub digest: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeRowEntry {
    pub row: u8,
    pub key: String,
    pub field_values: Vec<(String, String)>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbedFieldDiff {
    pub column: u8,
    pub page: u32,
    pub row: u8,
    pub key: String,
    pub field: String,
    pub expected: String,
    pub actual: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DigestProbePacket {
    ColumnsRequest {
        tick: Tick,
    },
    Columns {
        tick: Tick,
        items: Vec<ProbeColumnDigest>,
    },
    PagesRequest {
        tick: Tick,
        columns: Vec<u8>,
    },
    Pages {
        tick: Tick,
        column: u8,
        items: Vec<ProbePageDigest>,
    },
    RowsRequest {
        tick: Tick,
        column: u8,
        pages: Vec<u32>,
    },
    Rows {
        tick: Tick,
        column: u8,
        page: u32,
        items: Vec<ProbeRowEntry>,
    },
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn string(&mut self, value: &str) {
        self.count(value.len());
        self.bytes(value.as_bytes());
    }

    fn count(&mut self, len: usize) {
        self.bytes(&u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let (head, rest) = self.0.split_at_checked(len).ok_or(WireError::Truncated)?;
        self.0 = rest;
        Ok(head)
    }

    fn word<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut word = [0; N];
        word.copy_from_slice(self.take(N)?);
        Ok(word)
    }

    fn byte(&mut self) -> Result<u8, WireError> {
        Ok(self.word::<1>()?[0])
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        Ok(u32::from_le_bytes(self.word()?))
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        Ok(u64::from_le_bytes(self.word()?))
    }

    fn count(&mut self, max: usize) -> Result<usize, WireError> {
        let count = self.u32()? as usize;
        if count > max {
            return Err(WireError::TooManyRecords);
        }
        Ok(count)
    }

    fn string(&mut self) -> Result<String, WireError> {
        let len = self.count(MAX_STRING)?;
        let s = core::str::from_utf8(self.take(len)?).map_err(|_| WireError::UnsupportedInput)?;
        Ok(s.to_string())
    }

    fn items<T>(
        &mut self,
        max: usize,
        min_item_bytes: usize,
        mut read: impl FnMut(&mut Self) -> Result<T, WireError>,
    ) -> Result<Vec<T>, WireError> {
        let count = self.count(max)?;
        if count > self.0.len() / min_item_bytes {
            return Err(WireError::Truncated);
        }
        (0..count).map(|_| read(self)).collect()
    }
}

impl DigestProbePacket {
    /// Serializes a packet. Use only values within the documented probe limits.
    pub fn encode(&self) -> Vec<u8> {
        let (kind, tick) = match self {
            Self::ColumnsRequest { tick } => (1, tick),
            Self::Columns { tick, .. } => (2, tick),
            Self::PagesRequest { tick, .. } => (3, tick),
            Self::Pages { tick, .. } => (4, tick),
            Self::RowsRequest { tick, .. } => (5, tick),
            Self::Rows { tick, .. } => (6, tick),
        };
        let mut w = Writer::default();
        w.bytes(MAGIC);
        w.bytes(&[VERSION, kind]);
        w.bytes(&tick.0.to_le_bytes());
        match self {
            Self::ColumnsRequest { .. } => {}
            Self::Columns { items, .. } => {
                w.count(items.len());
                for item in items {
                    w.bytes(&[item.column]);
                    w.bytes(&item.digest.to_le_bytes());
                }
            }
            Self::PagesRequest { columns, .. } => {
                w.count(columns.len());
                w.bytes(columns);
            }
            Self::Pages { column, items, .. } => {
                w.bytes(&[*column]);
                w.count(items.len());
                for item in items {
                    w.bytes(&item.page.to_le_bytes());
                    w.bytes(&item.occupied.to_le_bytes());
                    w.bytes(&item.digest.to_le_bytes());
                }
            }
            Self::RowsRequest { column, pages, .. } => {
                w.bytes(&[*column]);
                w.count(pages.len());
                for page in pages {
                    w.bytes(&page.to_le_bytes());
                }
            }
            Self::Rows {
                column,
                page,
                items,
                ..
            } => {
                w.bytes(&[*column]);
                w.bytes(&page.to_le_bytes());
                w.count(items.len());
                for item in items {
                    w.bytes(&[item.row]);
                    w.string(&item.key);
                    w.count(item.field_values.len());
                    for (field, value) in &item.field_values {
                        w.string(field);
                        w.string(value);
                    }
                }
            }
        }
        w.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() > MAX_PACKET {
            return Err(WireError::TooManyRecords);
        }
        let mut r = Reader(bytes);
        if r.take(MAGIC.len())? != MAGIC {
            return Err(WireError::UnsupportedInput);
        }
        let version = r.byte()?;
        if version != VERSION {
            return Err(WireError::BadVersion(version));
        }
        let kind = r.byte()?;
        let tick = Tick(r.u64()?);
        let packet = match kind {
            1 => Self::ColumnsRequest { tick },
            2 => Self::Columns {
                tick,
                items: r.items(MAX_COLUMNS, 9, |r| {
                    Ok(ProbeColumnDigest {
                        column: r.byte()?,
                        digest: r.u64()?,
                    })
                })?,
            },
            3 => Self::PagesRequest {
                tick,
                columns: r.items(MAX_COLUMNS, 1, Reader::byte)?,
            },
            4 => Self::Pages {
                tick,
                column: r.byte()?,
                items: r.items(MAX_PAGES, 20, |r| {
                    Ok(ProbePageDigest {
                        page: r.u32()?,
                        occupied: r.u64()?,
                        digest: r.u64()?,
                    })
                })?,
            },
            5 => Self::RowsRequest {
                tick,
                column: r.byte()?,
                pages: r.items(MAX_PAGES, 4, Reader::u32)?,
            },
            6 => Self::Rows {
                tick,
                column: r.byte()?,
                page: r.u32()?,
                items: r.items(MAX_ROWS, 9, |r| {
                    let row = r.byte()?;
                    if usize::from(row) >= MAX_ROWS {
                        return Err(WireError::UnsupportedInput);
                    }
                    Ok(ProbeRowEntry {
                        row,
                        key: r.string()?,
                        field_values: r.items(MAX_FIELDS, 8, |r| Ok((r.string()?, r.string()?)))?,
                    })
                })?,
            },
            _ => return Err(WireError::BadKind(kind)),
        };
        if !r.0.is_empty() {
            return Err(WireError::LengthMismatch {
                declared: bytes.len() - r.0.len(),
                actual: bytes.len(),
            });
        }
        Ok(packet)
    }
}

/// A diagnostic view of one retained tick. Column IDs, page IDs, row
/// offsets and field names are unique within their respective lists.
/// Adapters may expose up to 256 columns, 65,536 pages per column, 64 rows
/// per page, 256 fields per row and 65,535 bytes per string. A row response
/// including its header must also fit within 4 MiB.
pub trait ProbeableState {
    fn column_digests(&self) -> Vec<ProbeColumnDigest>;
    fn page_digests(&self, column: u8) -> Vec<ProbePageDigest>;
    fn page_rows(&self, column: u8, page: u32) -> Vec<ProbeRowEntry>;
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProbeReport {
    pub rounds: u8,
    pub bytes_exchanged: usize,
    pub diffs: Vec<ProbedFieldDiff>,
}

impl ProbeReport {
    fn transfer(&mut self, packet: DigestProbePacket) -> DigestProbePacket {
        let bytes = packet.encode();
        self.bytes_exchanged += bytes.len();
        DigestProbePacket::decode(&bytes).expect("probe adapter must respect packet limits")
    }
}

fn differing_keys<'a, K: Ord, V: PartialEq>(
    local: &'a BTreeMap<K, V>,
    remote: &'a BTreeMap<K, V>,
) -> impl Iterator<Item = &'a K> {
    local
        .keys()
        .chain(remote.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|&key| local.get(key) != remote.get(key))
}

fn column_map(items: Vec<ProbeColumnDigest>) -> BTreeMap<u8, u64> {
    items
        .into_iter()
        .map(|item| (item.column, item.digest))
        .collect()
}

fn page_map(items: Vec<ProbePageDigest>) -> BTreeMap<u32, (u64, u64)> {
    items
        .into_iter()
        .map(|item| (item.page, (item.occupied, item.digest)))
        .collect()
}

fn compare_rows(
    diffs: &mut Vec<ProbedFieldDiff>,
    column: u8,
    page: u32,
    local: Vec<ProbeRowEntry>,
    remote: Vec<ProbeRowEntry>,
) {
    let row_map = |items: Vec<ProbeRowEntry>| {
        items
            .into_iter()
            .map(|item| (item.row, (item.key, item.field_values)))
            .collect()
    };
    let local = row_map(local);
    let remote = row_map(remote);
    for &row in differing_keys(&local, &remote) {
        let expected = local.get(&row);
        let actual = remote.get(&row);
        let key = expected
            .or(actual)
            .expect("row exists on either peer")
            .0
            .clone();
        let mut add_diff = |field: &str, expected: Option<&String>, actual: Option<&String>| {
            diffs.push(ProbedFieldDiff {
                column,
                page,
                row,
                key: key.clone(),
                field: field.to_string(),
                expected: expected.map_or("<missing>", String::as_str).to_string(),
                actual: actual.map_or("<missing>", String::as_str).to_string(),
            });
        };
        if expected.map(|r| &r.0) != actual.map(|r| &r.0) {
            add_diff("$key", expected.map(|r| &r.0), actual.map(|r| &r.0));
        }
        let fields = |entry: Option<&(_, Vec<_>)>| {
            entry
                .into_iter()
                .flat_map(|r| r.1.iter().cloned())
                .collect::<BTreeMap<String, String>>()
        };
        let expected = fields(expected);
        let actual = fields(actual);
        for field in differing_keys(&expected, &actual) {
            add_diff(field, expected.get(field), actual.get(field));
        }
    }
}

/// Compares two adapters at the same retained tick. Each request and reply
/// takes the wire path, except when the initial column digests already agree.
pub fn run_probe_session(
    tick: Tick,
    local: &dyn ProbeableState,
    remote: &dyn ProbeableState,
) -> ProbeReport {
    let mut report = ProbeReport::default();
    let expected = column_map(local.column_digests());
    let remote_columns = remote.column_digests();
    if expected == column_map(remote_columns.clone()) {
        return report;
    }

    report.rounds = 1;
    let DigestProbePacket::ColumnsRequest { tick } =
        report.transfer(DigestProbePacket::ColumnsRequest { tick })
    else {
        unreachable!("column request round trip");
    };
    let DigestProbePacket::Columns { items, .. } = report.transfer(DigestProbePacket::Columns {
        tick,
        items: remote_columns,
    }) else {
        unreachable!("column response round trip");
    };
    let columns = differing_keys(&expected, &column_map(items))
        .copied()
        .collect();

    report.rounds = 2;
    let DigestProbePacket::PagesRequest { tick, columns } =
        report.transfer(DigestProbePacket::PagesRequest { tick, columns })
    else {
        unreachable!("page request round trip");
    };
    let mut row_requests = Vec::new();
    for column in columns {
        let DigestProbePacket::Pages { column, items, .. } =
            report.transfer(DigestProbePacket::Pages {
                tick,
                column,
                items: remote.page_digests(column),
            })
        else {
            unreachable!("page response round trip");
        };
        let pages: Vec<_> = differing_keys(&page_map(local.page_digests(column)), &page_map(items))
            .copied()
            .collect();
        if !pages.is_empty() {
            row_requests.push((column, pages));
        }
    }

    if !row_requests.is_empty() {
        report.rounds = 3;
    }
    for (column, pages) in row_requests {
        for pages in pages.chunks(MAX_PAGES) {
            let DigestProbePacket::RowsRequest {
                tick,
                column,
                pages,
            } = report.transfer(DigestProbePacket::RowsRequest {
                tick,
                column,
                pages: pages.to_vec(),
            })
            else {
                unreachable!("row request round trip");
            };
            for page in pages {
                let DigestProbePacket::Rows {
                    column,
                    page,
                    items,
                    ..
                } = report.transfer(DigestProbePacket::Rows {
                    tick,
                    column,
                    page,
                    items: remote.page_rows(column, page),
                })
                else {
                    unreachable!("row response round trip");
                };
                compare_rows(
                    &mut report.diffs,
                    column,
                    page,
                    local.page_rows(column, page),
                    items,
                );
            }
        }
    }
    report
}

/// Opens a probe only for a confirmed mismatch. Matching peers neither query
/// their diagnostic adapters nor exchange any probe traffic.
pub fn probe_on_outcome(
    outcome: DigestCheckOutcome,
    local: &dyn ProbeableState,
    remote: &dyn ProbeableState,
) -> Option<ProbeReport> {
    match outcome {
        DigestCheckOutcome::Desync { tick, .. } => Some(run_probe_session(tick, local, remote)),
        _ => None,
    }
}
