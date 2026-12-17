//! Relay benchmark at the reference shape: 5,000 sessions in 250 rooms of 20,
//! 9,120 unique input changes per second, triple redundancy, 1% loss.
//!
//! `cargo run --release -p strata-server --example relay_bench [ticks] [hz]`
use strata_server::{run_relay_benchmark, RelayBenchConfig};

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .map(|a| a.parse::<u32>().expect("integer argument"));
    let ticks = args.next().unwrap_or(1800);
    let tick_hz = args.next().unwrap_or(30);
    let changes_per_tick = 9120u32.div_ceil(tick_hz);
    let report = run_relay_benchmark(RelayBenchConfig {
        ticks,
        tick_hz,
        changes_per_tick,
        loss_per_mille: 10,
        desync_session: Some(4242),
        ..RelayBenchConfig::default()
    });
    println!("{report:#?}");
}
