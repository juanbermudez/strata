use std::collections::BTreeMap;
use std::fs;
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use strata_net::crypto::blake2s_256;
use strata_net::wire_v2::{GilbertElliottChannel, SessionKeys};

mod netbench {
    pub mod codec_replay;
    pub mod edge;
    pub mod report;
    pub mod server;
    pub mod swarm;
}

pub const SCHEMA_VERSION: &str = "strata.netbench.report/v1";
pub const HOST_EDGE_CONN_ID: u32 = 0x7F00_0001;
pub const CLIENT_CONN_ID_BASE: u32 = 1000;
pub const INPUT_MAGIC: [u8; 4] = *b"NBI2";
pub const CONTROL_PONG_MAGIC: [u8; 4] = *b"NBP2";
pub const FORGED_BATCH_REQ_MAGIC: [u8; 4] = *b"FBT1";
pub const FORGED_BATCH_ACK_MAGIC: [u8; 4] = *b"FBR1";
pub const KEYFRAME_MAGIC: [u8; 4] = *b"NBK2";
pub const HOST_HELLO_MAGIC: [u8; 4] = *b"NBH2";
pub const HOST_BATCH_MAGIC: [u8; 4] = *b"NBB2";

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
use core::ffi::c_void;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
use std::os::fd::AsRawFd;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SOL_SOCKET: i32 = 0xffff;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SO_SNDBUF: i32 = 0x1001;
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
const SO_RCVBUF: i32 = 0x1002;

#[cfg(any(target_os = "linux", target_os = "android"))]
const SOL_SOCKET: i32 = 1;
#[cfg(any(target_os = "linux", target_os = "android"))]
const SO_SNDBUF: i32 = 7;
#[cfg(any(target_os = "linux", target_os = "android"))]
const SO_RCVBUF: i32 = 8;

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
extern "C" {
    fn setsockopt(
        socket: i32,
        level: i32,
        option_name: i32,
        option_value: *const c_void,
        option_len: u32,
    ) -> i32;
    fn getsockopt(
        socket: i32,
        level: i32,
        option_name: i32,
        option_value: *mut c_void,
        option_len: *mut u32,
    ) -> i32;
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
pub fn configure_udp_buffers(
    socket: &UdpSocket,
    req_rcv: usize,
    req_snd: usize,
) -> (usize, usize) {
    let fd = socket.as_raw_fd();
    let act_rcv = set_and_get_sockbuf(fd, SO_RCVBUF, req_rcv);
    let act_snd = set_and_get_sockbuf(fd, SO_SNDBUF, req_snd);
    (act_rcv, act_snd)
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
)))]
pub fn configure_udp_buffers(
    _socket: &UdpSocket,
    _req_rcv: usize,
    _req_snd: usize,
) -> (usize, usize) {
    (0, 0)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "linux",
    target_os = "android"
))]
fn set_and_get_sockbuf(fd: i32, opt_name: i32, requested: usize) -> usize {
    if requested > 0 {
        let clamped = requested.min(i32::MAX as usize) as i32;
        let _ = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                opt_name,
                (&clamped as *const i32).cast::<c_void>(),
                core::mem::size_of::<i32>() as u32,
            )
        };
    }
    let mut actual: i32 = 0;
    let mut len: u32 = core::mem::size_of::<i32>() as u32;
    let rc = unsafe {
        getsockopt(
            fd,
            SOL_SOCKET,
            opt_name,
            (&mut actual as *mut i32).cast::<c_void>(),
            &mut len as *mut u32,
        )
    };
    if rc == 0 && actual > 0 {
        actual as usize
    } else {
        0
    }
}

pub fn load_psk(path: Option<&str>) -> Result<[u8; 32], String> {
    let Some(p) = path else {
        return Ok([0x42u8; 32]);
    };
    let bytes = fs::read(p).map_err(|e| format!("failed to read psk {p}: {e}"))?;
    if bytes.len() == 32 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        Ok(key)
    } else {
        Ok(blake2s_256(b"strata-netbench-psk", &bytes))
    }
}

pub fn derive_run_salt(psk: &[u8; 32]) -> [u8; 16] {
    let digest = blake2s_256(psk, b"strata-netbench-salt-v1");
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&digest[..16]);
    salt
}

pub fn derive_edge_key(psk: &[u8; 32]) -> [u8; 32] {
    blake2s_256(psk, b"strata-edge-batch-key-v1")
}

pub fn derive_session_keys(psk: &[u8; 32], conn_id: u32) -> SessionKeys {
    let salt = derive_run_salt(psk);
    SessionKeys::from_psk(psk, &salt, conn_id)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LossModelSpec {
    None,
    GilbertElliott { p: f32, r: f32, h: f32, k: f32 },
}

impl LossModelSpec {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.eq_ignore_ascii_case("none") || raw.is_empty() {
            return Ok(Self::None);
        }
        let body = raw
            .strip_prefix("ge:")
            .ok_or_else(|| format!("invalid loss spec '{raw}' (expected none or ge:p=...,r=...,h=...,k=...)"))?;
        let mut p = 0.0068f32;
        let mut r = 1.0f32 / 3.0f32;
        let mut h = 0.0f32;
        let mut k = 1.0f32;
        for part in body.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((key, val)) = trimmed.split_once('=') else {
                return Err(format!("invalid ge parameter '{trimmed}'"));
            };
            let parsed: f32 = val
                .trim()
                .parse()
                .map_err(|e| format!("invalid float for {key}: {e}"))?;
            match key.trim() {
                "p" => p = parsed,
                "r" => r = parsed,
                "h" => h = parsed,
                "k" => k = parsed,
                other => return Err(format!("unknown ge parameter '{other}'")),
            }
        }
        Ok(Self::GilbertElliott { p, r, h, k })
    }

    pub fn build_channel(&self, seed: u64) -> Option<GilbertElliottChannel> {
        match *self {
            Self::None => None,
            Self::GilbertElliott { p, r, h, k } => {
                Some(GilbertElliottChannel::new(p, r, h, k, seed))
            }
        }
    }

    pub fn theoretical_loss_pct(&self) -> f64 {
        match *self {
            Self::None => 0.0,
            Self::GilbertElliott { p, r, h, k } => {
                let p64 = f64::from(p);
                let r64 = f64::from(r);
                let denom = p64 + r64;
                if denom <= 0.0 {
                    return 0.0;
                }
                let pi_bad = p64 / denom;
                let pi_good = r64 / denom;
                let loss = pi_bad * (1.0 - f64::from(h)) + pi_good * (1.0 - f64::from(k));
                loss * 100.0
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StatsMs {
    pub p50: f64,
    pub p99: f64,
    pub p999: f64,
    pub max: f64,
    pub mean: f64,
    pub samples: usize,
}

impl StatsMs {
    pub fn from_samples(samples: &[f64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let sum: f64 = sorted.iter().sum();
        Self {
            p50: percentile_sorted(&sorted, 0.50),
            p99: percentile_sorted(&sorted, 0.99),
            p999: percentile_sorted(&sorted, 0.999),
            max: *sorted.last().unwrap_or(&0.0),
            mean: sum / (sorted.len() as f64),
            samples: sorted.len(),
        }
    }
}

pub fn percentile_sorted(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) * 0.5
    }
}

pub fn min_max_f64(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &v in values {
        if v < lo {
            lo = v;
        }
        if v > hi {
            hi = v;
        }
    }
    (lo, hi)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunContext {
    pub id: String,
    pub role: String,
    pub scenario: String,
    pub side: String,
    pub pair_index: u32,
    pub run_index: u32,
    pub timestamp_ms: u64,
    pub git_sha: String,
    pub profile: String,
    pub host_os: String,
    pub host_ncpu: usize,
    pub loadavg_start: String,
    pub loadavg_end: String,
    pub duration_s: u64,
    pub warmup_s: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question1Limiter {
    pub sim_busy_pct: f64,
    pub encoder_busy_mean_pct: f64,
    pub encoder_busy_max_pct: f64,
    pub io_busy_pct: f64,
    pub worker_busy_pct: Vec<f64>,
    pub generator_busy_max_pct: f64,
    pub cpu_thread_busy_pct: f64,
    pub ps_cpu_samples: Vec<f64>,
    pub limiter_tag: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question2Tuning {
    pub profile: String,
    pub so_rcvbuf_requested: usize,
    pub so_rcvbuf_actual: usize,
    pub so_sndbuf_requested: usize,
    pub so_sndbuf_actual: usize,
    pub ulimit_n: u64,
    pub pacing_mode: String,
    pub worker_count: usize,
    pub wire_version: u8,
    pub repair_enabled: bool,
    pub rustflags: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question3Limits {
    pub tx_bytes_per_s: f64,
    pub rx_bytes_per_s: f64,
    pub tx_datagrams_per_s: f64,
    pub rx_datagrams_per_s: f64,
    pub uplink_mean_mbps: f64,
    pub uplink_1s_p99_mbps: f64,
    pub edge_to_host_mbps: f64,
    pub host_to_edge_mbps: f64,
    pub link_cap_mbps: f64,
    pub cap_share_pct: f64,
    pub deferred_bytes: u64,
    pub max_datagram_bytes: usize,
    pub ops_per_s: f64,
    pub estimated_core_cost: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question4Errors {
    pub send_errors: u64,
    pub recv_errors: u64,
    pub aead_clean_failures: u64,
    pub tamper_sent: u64,
    pub tamper_rejected: u64,
    pub forged_batches_sent: u64,
    pub forged_batches_rejected: u64,
    pub forged_inputs_accepted: u64,
    pub decode_errors: u64,
    pub netstat_full_buffer_drops_delta: u64,
    pub seq_gaps_pre_repair: u64,
    pub seq_gaps_post_repair: u64,
    pub gaps_over_500ms: u64,
    pub stall_ticks_max: u64,
    pub keyframe_hash_mismatches: u64,
    pub bind_attempted: usize,
    pub bind_succeeded: usize,
    pub eaddrinuse_count: usize,
    pub measured_loss_pct: f64,
    pub injected_loss_pct: f64,
    pub repairs_served: u64,
    pub repairs_received: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question5Repeatability {
    pub pair_index: u32,
    pub of: u32,
    pub order: String,
    pub run_index: u32,
    pub side: String,
    pub median_summary: BTreeMap<String, f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question6Assumptions {
    pub client_apply_latency_p50_ms: f64,
    pub client_apply_latency_p99_ms: f64,
    pub client_apply_latency_p999_ms: f64,
    pub per_client_downlink_kbps_median: f64,
    pub per_client_downlink_kbps_p99: f64,
    pub sim_share_of_tick_pct: f64,
    pub synthetic_body_replication: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question7Happened {
    pub datagrams_sent: u64,
    pub datagrams_received: u64,
    pub ticks_stepped: u64,
    pub ticks_published: u64,
    pub ticks_applied: u64,
    pub reconstruction_samples_checked: u64,
    pub reconstruction_within_eps: u64,
    pub reconstruction_within_eps_pct: f64,
    pub state_checksums_matched: u64,
    pub encoded_bytes_consumed: u64,
    pub snapshot_clone_count: u64,
    pub edge_baseline_bytes_per_seat: usize,
    pub occupancy_idempotent_pct: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TimingSummary {
    pub sim_core_step_ms: StatsMs,
    pub encode_ms: StatsMs,
    pub send_ms: StatsMs,
    pub server_tick_total_ms: StatsMs,
    pub edge_tick_ms: StatsMs,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ValiditySummary {
    pub generator_lag_max_ms: f64,
    pub windows_total: u64,
    pub windows_rejected: u64,
    pub invalid_windows_pct: f64,
    pub valid: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RingMaxError {
    pub near_lt_120m: f64,
    pub mid_120_350m: f64,
    pub far_gt_350m: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CodecCompareEntry {
    pub mode: String,
    pub per_client_kbps_median: f64,
    pub per_client_kbps_p99: f64,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CodecReplayMetrics {
    pub per_client_kbps_median: f64,
    pub per_client_kbps_p99: f64,
    pub reduction_vs_raw32: f64,
    pub mean_bytes_per_active_body_update: f64,
    pub update_rate_cut_pct: f64,
    pub max_err_by_ring_m: RingMaxError,
    pub decode_errors: u64,
    pub occupancy_idempotent_pct: f64,
    pub elapsed_ms: f64,
    pub raw32_kbps_median: f64,
    pub swd1_kbps_median: f64,
    pub wire2_kbps_median: f64,
    pub comparisons: Vec<CodecCompareEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetbenchReport {
    pub schema: String,
    pub run: RunContext,
    pub question1_limiter: Question1Limiter,
    pub question2_tuning: Question2Tuning,
    pub question3_limits: Question3Limits,
    pub question4_errors: Question4Errors,
    pub question5_repeatability: Question5Repeatability,
    pub question6_assumptions: Question6Assumptions,
    pub question7_happened: Question7Happened,
    pub timing: TimingSummary,
    pub validity: ValiditySummary,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub codec_replay: Option<CodecReplayMetrics>,
}

impl NetbenchReport {
    pub fn new(role: &str, scenario: &str, side: &str, run_index: u32, duration_s: u64, warmup_s: u64) -> Self {
        let ts = now_unix_ms();
        let profile = build_profile().to_string();
        let pair_index = if run_index == 0 { 1 } else { run_index };
        Self {
            schema: SCHEMA_VERSION.to_string(),
            run: RunContext {
                id: format!("{scenario}-{role}-{side}-r{run_index}-{ts}"),
                role: role.to_string(),
                scenario: scenario.to_string(),
                side: side.to_string(),
                pair_index,
                run_index,
                timestamp_ms: ts,
                git_sha: read_git_sha(),
                profile: profile.clone(),
                host_os: std::env::consts::OS.to_string(),
                host_ncpu: host_ncpu(),
                loadavg_start: read_loadavg(),
                loadavg_end: String::new(),
                duration_s,
                warmup_s,
            },
            question1_limiter: Question1Limiter {
                limiter_tag: "unclassified".to_string(),
                ..Question1Limiter::default()
            },
            question2_tuning: Question2Tuning {
                profile,
                ulimit_n: read_ulimit_n(),
                rustflags: std::env::var("RUSTFLAGS").unwrap_or_default(),
                ..Question2Tuning::default()
            },
            question3_limits: Question3Limits::default(),
            question4_errors: Question4Errors::default(),
            question5_repeatability: Question5Repeatability {
                pair_index,
                of: 1,
                order: side.to_string(),
                run_index,
                side: side.to_string(),
                median_summary: BTreeMap::new(),
            },
            question6_assumptions: Question6Assumptions::default(),
            question7_happened: Question7Happened::default(),
            timing: TimingSummary::default(),
            validity: ValiditySummary {
                valid: true,
                ..ValiditySummary::default()
            },
            codec_replay: None,
        }
    }

    pub fn finalize_and_write(&mut self, path: Option<&str>) -> Result<(), String> {
        self.run.loadavg_end = read_loadavg();
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize report: {e}"))?;
        if let Some(out_path) = path {
            let p = Path::new(out_path);
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
                }
            }
            fs::write(p, format!("{json}\n"))
                .map_err(|e| format!("failed to write report {out_path}: {e}"))?;
        } else {
            println!("{json}");
        }
        Ok(())
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn build_profile() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    }
}

pub fn host_ncpu() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

pub fn read_git_sha() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn read_loadavg() -> String {
    if let Ok(content) = fs::read_to_string("/proc/loadavg") {
        let parts: Vec<&str> = content.split_whitespace().take(3).collect();
        if !parts.is_empty() {
            return parts.join(" ");
        }
    }
    Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .trim_matches(|c| c == '{' || c == '}')
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "0.00 0.00 0.00".to_string())
}

pub fn read_ulimit_n() -> u64 {
    Command::new("sh")
        .args(["-c", "ulimit -n"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if s.eq_ignore_ascii_case("unlimited") {
                Some(1_048_575)
            } else {
                s.parse::<u64>().ok()
            }
        })
        .unwrap_or(0)
}

pub fn parse_next_arg<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, String> {
    let Some(val) = args.get(*idx + 1) else {
        return Err(format!("missing value for {flag}"));
    };
    *idx += 1;
    Ok(val.as_str())
}

pub fn parse_socket_addr(raw: &str, flag: &str) -> Result<SocketAddr, String> {
    raw.parse::<SocketAddr>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_u64(raw: &str, flag: &str) -> Result<u64, String> {
    raw.parse::<u64>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_u32(raw: &str, flag: &str) -> Result<u32, String> {
    raw.parse::<u32>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_u16(raw: &str, flag: &str) -> Result<u16, String> {
    raw.parse::<u16>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_u8(raw: &str, flag: &str) -> Result<u8, String> {
    raw.parse::<u8>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_usize(raw: &str, flag: &str) -> Result<usize, String> {
    raw.parse::<usize>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

pub fn parse_f64(raw: &str, flag: &str) -> Result<f64, String> {
    raw.parse::<f64>()
        .map_err(|e| format!("invalid {flag} '{raw}': {e}"))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        return Err("usage: strata-netbench <codec-replay|server|edge|swarm|report> ...".into());
    };
    match cmd.as_str() {
        "codec-replay" => netbench::codec_replay::run(rest),
        "server" => netbench::server::run(rest),
        "edge" => netbench::edge::run(rest),
        "swarm" => netbench::swarm::run(rest),
        "report" => netbench::report::run(rest),
        _ => Err(format!("unknown subcommand {cmd}")),
    }
}
