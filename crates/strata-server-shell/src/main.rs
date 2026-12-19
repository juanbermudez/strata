use std::process::ExitCode;
use std::time::Instant;

use strata_net::keys::{KeyScheduleError, SessionTicket};
use strata_net::wire_v2::SessionKeys;
use strata_server_shell::{
    deterministic_tick_inputs, run_self_test_matrix, AuthorityMode, DefaultWorldAdapter,
    MatchAdapter, ServerShell, ShellConfig, TransportMode,
};

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_hex_32(s: &str) -> Result<[u8; 32], String> {
    let raw = s.trim().as_bytes();
    if raw.len() != 64 {
        return Err(format!(
            "expected 32-byte hex secret (64 hex chars), got {} chars",
            raw.len()
        ));
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out.iter_mut().zip(raw.chunks_exact(2)) {
        let hi = hex_nibble(pair[0]).ok_or_else(|| String::from("invalid hex character"))?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| String::from("invalid hex character"))?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn next_arg(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    *idx += 1;
    args.get(*idx)
        .cloned()
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn run_cli() -> Result<i32, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut config = ShellConfig::default();
    let mut ticks: u32 = 60;
    let mut self_test_matrix = false;
    let mut verify_ticket: Option<String> = None;
    let mut secret_hex: Option<String> = None;
    let mut now_s: Option<u64> = None;
    let mut server_epoch: Option<u32> = None;

    let mut i = 0usize;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--authority" => {
                let val = next_arg(&args, &mut i, flag)?;
                config.authority = match val.as_str() {
                    "rollback" => AuthorityMode::Rollback,
                    "server" => AuthorityMode::Server,
                    other => return Err(format!("unknown authority mode: {other}")),
                };
            }
            "--transport" => {
                let val = next_arg(&args, &mut i, flag)?;
                config.transport = match val.as_str() {
                    "direct" => TransportMode::Direct,
                    "edge" => TransportMode::Edge,
                    other => return Err(format!("unknown transport mode: {other}")),
                };
            }
            "--bind" => {
                config.bind_addr = next_arg(&args, &mut i, flag)?;
            }
            "--edge" => {
                config.edge_addr = Some(next_arg(&args, &mut i, flag)?);
            }
            "--max-seats" => {
                let val = next_arg(&args, &mut i, flag)?;
                config.max_seats = val
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --max-seats: {e}"))?;
            }
            "--sim-hz" => {
                let val = next_arg(&args, &mut i, flag)?;
                config.sim_hz = val
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --sim-hz: {e}"))?;
            }
            "--net-hz" => {
                let val = next_arg(&args, &mut i, flag)?;
                config.net_hz = val
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --net-hz: {e}"))?;
            }
            "--ticks" => {
                let val = next_arg(&args, &mut i, flag)?;
                ticks = val
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --ticks: {e}"))?;
            }
            "--verify-ticket" => {
                verify_ticket = Some(next_arg(&args, &mut i, flag)?);
            }
            "--secret-hex" => {
                secret_hex = Some(next_arg(&args, &mut i, flag)?);
            }
            "--now-s" => {
                let val = next_arg(&args, &mut i, flag)?;
                now_s = Some(
                    val.parse::<u64>()
                        .map_err(|e| format!("invalid --now-s: {e}"))?,
                );
            }
            "--server-epoch" => {
                let val = next_arg(&args, &mut i, flag)?;
                server_epoch = Some(
                    val.parse::<u32>()
                        .map_err(|e| format!("invalid --server-epoch: {e}"))?,
                );
            }
            "--self-test-matrix" => {
                self_test_matrix = true;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }

    if let Some(ticket_hex) = verify_ticket {
        let Some(sec_hex) = secret_hex else {
            println!("{{\"valid\":false,\"error\":\"missing --secret-hex\"}}");
            return Ok(1);
        };
        let Some(now) = now_s else {
            println!("{{\"valid\":false,\"error\":\"missing --now-s\"}}");
            return Ok(1);
        };
        let secret = match decode_hex_32(&sec_hex) {
            Ok(s) => s,
            Err(err) => {
                println!("{{\"valid\":false,\"error\":\"{}\"}}", escape_json(&err));
                return Ok(1);
            }
        };
        let verify_res: Result<(SessionTicket, SessionKeys), KeyScheduleError> = (|| {
            let ticket = SessionTicket::decode_hex(ticket_hex.trim())?;
            ticket.verify(&secret, now)?;
            let epoch = server_epoch.unwrap_or(ticket.restart_epoch);
            let keys = ticket.derive_session_keys(&secret, epoch);
            Ok((ticket, keys))
        })();
        match verify_res {
            Ok((ticket, keys)) => {
                if keys.c2s == [0u8; 32] && keys.s2c == [0u8; 32] {
                    println!("{{\"valid\":false,\"error\":\"empty session keys\"}}");
                    return Ok(1);
                }
                println!(
                    "{{\"valid\":true,\"room_id\":{},\"seat_id\":{},\"conn_id\":{},\"restart_epoch\":{}}}",
                    ticket.room_id, ticket.seat_id, ticket.conn_id, ticket.restart_epoch
                );
                return Ok(0);
            }
            Err(err) => {
                println!(
                    "{{\"valid\":false,\"error\":\"{}\"}}",
                    escape_json(&format!("{err:?}"))
                );
                return Ok(1);
            }
        }
    }

    if self_test_matrix {
        let report = run_self_test_matrix(ticks, 16)?;
        let mut cases_json = String::from("[");
        for (idx, c) in report.cases.iter().enumerate() {
            if idx > 0 {
                cases_json.push(',');
            }
            cases_json.push_str(&format!(
                "{{\"authority\":\"{}\",\"transport\":\"{}\",\"ticks\":{},\"final_hash\":\"{:016x}\",\"max_datagram_bytes\":{},\"elapsed_us\":{}}}",
                c.authority.as_str(),
                c.transport.as_str(),
                c.ticks,
                c.final_hash,
                c.max_datagram_bytes,
                c.elapsed_us
            ));
        }
        cases_json.push(']');
        let fo = &report.failover_report;
        println!(
            "{{\"cases\":{},\"hashes_match\":{},\"failover\":{{\"keyframe_tick\":{},\"target_tick\":{},\"replayed_ticks\":{},\"elapsed_us\":{},\"primary_hash\":\"{:016x}\",\"final_hash\":\"{:016x}\",\"parity\":{}}}}}",
            cases_json,
            report.hashes_match,
            fo.keyframe_tick,
            fo.target_tick,
            fo.replayed_ticks,
            fo.elapsed_us,
            report.failover_primary_hash,
            fo.final_hash,
            report.failover_parity
        );
        return Ok(if report.hashes_match && report.failover_parity && fo.elapsed_us <= 1_500_000 {
            0
        } else {
            1
        });
    }

    let authority = config.authority;
    let transport = config.transport;
    let seats = config.max_seats.clamp(1, 16) as u16;
    let edge_key = [0x5Au8; 32];
    let mut shell = ServerShell::new(config, DefaultWorldAdapter::default());
    let bound_addr = if transport == TransportMode::Direct {
        Some(shell.bind_direct()?.to_string())
    } else {
        None
    };
    for s in 0..seats {
        let keys = SessionKeys::from_psk(&edge_key, &[s as u8; 16], 1000 + u32::from(s));
        shell.register_seat(
            s,
            1000 + u32::from(s),
            [f32::from(s % 16) * 40.0, 1.0, f32::from(s / 16) * 40.0],
            1,
            keys,
            None,
        );
    }

    let started = Instant::now();
    let mut max_dgram = 0usize;
    for t in 1..=ticks {
        let row = deterministic_tick_inputs(t, seats);
        let stats = shell.step_tick_with_inputs(&row, &edge_key)?;
        if stats.max_datagram_bytes > max_dgram {
            max_dgram = stats.max_datagram_bytes;
        }
    }
    let elapsed_us = started.elapsed().as_micros() as u64;
    let addr_json = match bound_addr {
        Some(a) => format!("\"{}\"", escape_json(&a)),
        None => String::from("null"),
    };
    println!(
        "{{\"authority\":\"{}\",\"transport\":\"{}\",\"bind_addr\":{},\"ticks\":{},\"final_hash\":\"{:016x}\",\"max_datagram_bytes\":{},\"elapsed_us\":{}}}",
        authority.as_str(),
        transport.as_str(),
        addr_json,
        ticks,
        shell.adapter.state_hash(),
        max_dgram,
        elapsed_us
    );
    Ok(0)
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(0) => ExitCode::SUCCESS,
        Ok(code) => ExitCode::from(code as u8),
        Err(err) => {
            eprintln!("{{\"error\":\"{}\"}}", escape_json(&err));
            ExitCode::FAILURE
        }
    }
}
