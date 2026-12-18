# STRATA Gate G0 Netbench Scripts

`strata-netbench` measures STRATA Wire v2 AEAD, 4-clock delta encoding, multi-walker simulation, edge simulcast fanout, and 5,000-socket input relay scaling across real OS UDP sockets.

## Scripts

- `g0a.sh`: Runs Stage G0-A locally over loopback (`x1-codec`, `a128-direct`, `a256-direct`, `a128-edge`, `a5000-relay`) in strict alternating `A, B, A, B, ...` pairs, records `netstat` UDP buffer drop deltas and `ps` CPU samples, stores `g0.psk` inside `$OUT_DIR`, and generates `$OUT_DIR/G0A-REPORT.md` plus `$OUT_DIR/G0A-REPORT.json`.
  - Overrides: `DURATION_S` (default `120`), `WARMUP_S` (default `10`), `PAIRS` (default `5`), `TRACES_DIR`, `OUT_DIR`.
- `g0b-vm.sh`: Provisions an Ubuntu 24.04 hourly VM with Rust, `iproute2`, `sysstat`, 8 MiB socket buffer sysctls, and UFW UDP rules (`27015/udp`, `27017/udp` when `VM_ROLE=edge` or `server`).
- `g0b-netem.sh`: Applies or tears down bidirectional UDP-only Gilbert-Elliott burst loss (`gemodel 0.68% 33.3% 100% 0%`, 2% stationary loss, mean burst 3 datagrams) using `tc netem` + `ifb0` without touching SSH, plus optional macOS `dnctl`/`pfctl` uplink shaping (`macos-cap` / `macos-teardown`).

## Report Schema

Every run report and aggregate summary conforms to `strata.netbench.report/v1` and contains all seven checklist blocks:
- `question1_limiter`
- `question2_tuning`
- `question3_limits`
- `question4_errors`
- `question5_repeatability`
- `question6_assumptions`
- `question7_happened`
