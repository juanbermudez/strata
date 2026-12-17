//! `strata relay-bench`: the pure input relay benchmark, shared with the MCP
//! `net_relay_bench` tool.

use serde_json::{json, Value};
use strata_server::{run_relay_benchmark, RelayBenchConfig, RelayBenchReport, RelayLimits};

const USAGE: &str =
    "usage: strata relay-bench [--sessions N] [--rooms R] [--seats S] [--ticks T] [--json]";

/// Builds a benchmark shape. `sessions` must be a multiple of `seats`; with
/// neither `sessions` nor `rooms` the default is 250 rooms of 20 seats.
pub fn config(
    sessions: Option<u32>,
    rooms: Option<u32>,
    seats: Option<u32>,
    ticks: Option<u32>,
) -> Result<RelayBenchConfig, String> {
    let base = RelayBenchConfig::default();
    let seats = seats.unwrap_or(u32::from(base.seats_per_room));
    if seats == 0 || seats > u32::from(strata_net::MAX_SEATS) {
        return Err(format!("seats must be 1..={}", strata_net::MAX_SEATS));
    }
    let rooms = match (sessions, rooms) {
        (Some(n), Some(r)) if n != r * seats => {
            return Err(format!("sessions {n} != rooms {r} x seats {seats}"))
        }
        (Some(n), _) if n % seats != 0 => {
            return Err(format!("sessions {n} must be a multiple of seats {seats}"))
        }
        (Some(n), _) => n / seats,
        (None, Some(r)) => r,
        (None, None) => u32::from(base.rooms),
    };
    if rooms == 0 || rooms > u32::from(u16::MAX) {
        return Err("rooms must be 1..=65535".into());
    }
    let ticks = ticks.unwrap_or(base.ticks);
    if !(1..=100_000).contains(&ticks) {
        return Err("ticks must be 1..=100000".into());
    }
    let sessions = rooms * seats;
    RelayLimits {
        max_sessions: sessions as usize,
        max_rooms: rooms as usize,
        max_seats_per_room: seats as usize,
        tick_ring_len: 128,
    }
    .validate()
    .map_err(|e| format!("invalid relay shape: {e:?}"))?;
    // Keep the reference change rate per seat (304 changes per tick for 5,000).
    let changes = (u64::from(base.changes_per_tick) * u64::from(sessions) / 5000).max(1);
    Ok(RelayBenchConfig {
        rooms: rooms as u16,
        seats_per_room: seats as u16,
        ticks,
        changes_per_tick: changes.min(u64::from(sessions)) as u32,
        ..base
    })
}

pub fn report_json(c: &RelayBenchConfig, r: &RelayBenchReport) -> Value {
    json!({
        "sessions": r.sessions,
        "rooms": c.rooms,
        "seats": c.seats_per_room,
        "ticks": r.ticks,
        "tick_hz": c.tick_hz,
        "provisioned_bytes": r.provisioned_bytes,
        "inputs_per_sec": r.inputs_per_sec.round(),
        "datagrams_per_sec": r.datagrams_per_sec.round(),
        "offered_inputs_per_sec": r.offered_inputs_per_sec,
        "estimated_core_fraction": (r.estimated_core_fraction * 1e6).round() / 1e6,
        "datagrams": r.datagrams,
        "unique_inputs": r.unique_inputs,
        "missing_inputs": r.missing_inputs,
        "votes": r.votes,
        "desyncs_detected": r.desyncs_detected,
        "fanout_sends": r.fanout_sends,
        "under_25mb": r.provisioned_bytes < 25_000_000,
    })
}

pub fn bench(c: &RelayBenchConfig) -> Value {
    report_json(c, &run_relay_benchmark(*c))
}

pub fn run(args: &[&str]) -> Result<(), String> {
    let (mut sessions, mut rooms, mut seats, mut ticks, mut as_json) =
        (None, None, None, None, false);
    let mut rest = args;
    while !rest.is_empty() {
        let num = |v: &str| {
            v.parse::<u32>()
                .map_err(|_| format!("invalid number '{v}'"))
        };
        rest = match rest {
            ["--sessions", v, r @ ..] if sessions.is_none() => {
                sessions = Some(num(v)?);
                r
            }
            ["--rooms", v, r @ ..] if rooms.is_none() => {
                rooms = Some(num(v)?);
                r
            }
            ["--seats", v, r @ ..] if seats.is_none() => {
                seats = Some(num(v)?);
                r
            }
            ["--ticks", v, r @ ..] if ticks.is_none() => {
                ticks = Some(num(v)?);
                r
            }
            ["--json", r @ ..] if !as_json => {
                as_json = true;
                r
            }
            _ => return Err(USAGE.into()),
        };
    }
    let c = config(sessions, rooms, seats, ticks)?;
    let v = bench(&c);
    if as_json {
        println!("{v}");
    } else {
        println!(
            "relay-bench sessions={} rooms={} seats={} ticks={}",
            v["sessions"], v["rooms"], v["seats"], v["ticks"]
        );
        for key in [
            "provisioned_bytes",
            "inputs_per_sec",
            "datagrams_per_sec",
            "estimated_core_fraction",
        ] {
            println!("{key}={}", v[key]);
        }
    }
    Ok(())
}
