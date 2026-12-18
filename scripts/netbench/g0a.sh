#!/usr/bin/env bash
set -euo pipefail

DURATION_S="${DURATION_S:-120}"
WARMUP_S="${WARMUP_S:-10}"
PAIRS="${PAIRS:-5}"
TRACES_DIR="${TRACES_DIR:-}"
OUT_DIR="${OUT_DIR:-/tmp/strata-g0a-$(date +%Y%m%d-%H%M%S)}"
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-../.strata-build/g0}"

mkdir -p "$OUT_DIR"
PSK_FILE="$OUT_DIR/g0.psk"
head -c 32 /dev/urandom > "$PSK_FILE"

cargo build --release -p strata-cli --bin strata-netbench
NB="$CARGO_TARGET_DIR/release/strata-netbench"

ulimit -n 65536 || true
{
  echo "timestamp=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "ulimit_n=$(ulimit -n)"
  echo "uptime=$(uptime)"
  if command -v sysctl >/dev/null 2>&1; then
    sysctl -n hw.ncpu 2>/dev/null | sed 's/^ncpu=/ncpu=/' || true
    sysctl kern.ipc.maxsockbuf net.inet.udp.recvspace kern.maxfilesperproc 2>/dev/null || true
  fi
} > "$OUT_DIR/host-env.txt"

capture_netstat() {
  local dest="$1"
  if command -v netstat >/dev/null 2>&1; then
    netstat -s -p udp > "$dest" 2>&1 || true
  fi
}

sample_ps_loop() {
  local watch_pid="$1"
  local pid_list="$2"
  local log_file="$3"
  local swarm_log_file="${4:-}"
  : > "$log_file"
  if [ -n "$swarm_log_file" ]; then
    : > "$swarm_log_file"
  fi
  while kill -0 "$watch_pid" 2>/dev/null; do
    ps -o %cpu= -p "$pid_list" 2>/dev/null | awk '{sum+=$1} END {if (NR>0) printf "%.2f\n", sum}' >> "$log_file" || true
    if [ -n "$swarm_log_file" ]; then
      ps -o %cpu= -p "$watch_pid" 2>/dev/null | awk '{sum+=$1} END {if (NR>0) printf "%.2f\n", sum}' >> "$swarm_log_file" || true
    fi
    sleep 1
  done
}

if [ -n "$TRACES_DIR" ] && compgen -G "$TRACES_DIR/*.strace" >/dev/null 2>&1; then
  SC_DIR="$OUT_DIR/x1-codec"
  mkdir -p "$SC_DIR"
  for k in $(seq 1 "$PAIRS"); do
    "$NB" codec-replay \
      --trace "$TRACES_DIR"/*.strace \
      --recipients 128 --observer-mode ring --compare raw32 \
      --loss ge:p=0.0068,r=0.333,h=0,k=1 --seed "$((40 + k))" \
      --scenario x1-codec --side A --run-index "$k" \
      --report "$SC_DIR/codec-A-r${k}.json"
    "$NB" codec-replay \
      --trace "$TRACES_DIR"/*.strace \
      --recipients 128 --observer-mode ring --compare raw32,swd1,wire2 \
      --loss ge:p=0.0068,r=0.333,h=0,k=1 --seed "$((40 + k))" \
      --scenario x1-codec --side B --run-index "$k" \
      --report "$SC_DIR/codec-B-r${k}.json"
  done
fi

run_direct_pair() {
  local scenario="$1"
  local walkers="$2"
  local swarm_threads="$3"
  local k="$4"
  local sc_dir="$OUT_DIR/$scenario"
  mkdir -p "$sc_dir"

  for side in A B; do
    local workers=0
    if [ "$side" = "B" ]; then
      workers=2
    fi
    capture_netstat "$sc_dir/netstat-before-${side}-r${k}.txt"
    "$NB" server \
      --authority server --transport direct \
      --walkers "$walkers" --encoder-workers "$workers" \
      --bind 127.0.0.1:27015 --sim-hz 60 --net-hz 30 \
      --psk-file "$PSK_FILE" --seed "$((100 + k))" \
      --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
      --so-rcvbuf 4194304 --so-sndbuf 4194304 \
      --scenario "$scenario" --side "$side" --run-index "$k" \
      --report "$sc_dir/server-${side}-r${k}.json" &
    local srv_pid=$!
    sleep 0.2
    "$NB" swarm \
      --target 127.0.0.1:27015 --sockets "$walkers" \
      --bind-ip 127.0.0.1 --base-port 30000 --threads "$swarm_threads" \
      --loss ge:p=0.0068,r=0.333,h=0,k=1 --loss-dir both --tamper 1000 \
      --psk-file "$PSK_FILE" --seed "$((200 + k))" \
      --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
      --so-rcvbuf 262144 \
      --scenario "$scenario" --side "$side" --run-index "$k" \
      --report "$sc_dir/swarm-${side}-r${k}.json" &
    local swm_pid=$!
    sample_ps_loop "$swm_pid" "${srv_pid},${swm_pid}" "$sc_dir/ps-${side}-r${k}.txt" "$sc_dir/ps-swarm-${side}-r${k}.txt"
    wait "$srv_pid" "$swm_pid"
    capture_netstat "$sc_dir/netstat-after-${side}-r${k}.txt"
  done
}

mkdir -p "$OUT_DIR/a128-direct"
capture_netstat "$OUT_DIR/a128-direct/netstat-before.txt"
for k in $(seq 1 "$PAIRS"); do
  run_direct_pair "a128-direct" 128 4 "$k"
done
capture_netstat "$OUT_DIR/a128-direct/netstat-after.txt"

mkdir -p "$OUT_DIR/a256-direct"
capture_netstat "$OUT_DIR/a256-direct/netstat-before.txt"
for k in $(seq 1 "$PAIRS"); do
  run_direct_pair "a256-direct" 256 8 "$k"
done
capture_netstat "$OUT_DIR/a256-direct/netstat-after.txt"

mkdir -p "$OUT_DIR/a128-edge"
capture_netstat "$OUT_DIR/a128-edge/netstat-before.txt"
for k in $(seq 1 "$PAIRS"); do
  capture_netstat "$OUT_DIR/a128-edge/netstat-before-A-r${k}.txt"
  "$NB" server \
    --authority server --transport direct \
    --walkers 128 --encoder-workers 2 \
    --bind 127.0.0.1:27015 --sim-hz 60 --net-hz 30 \
    --psk-file "$PSK_FILE" --seed "$((300 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 4194304 --so-sndbuf 4194304 \
    --scenario a128-edge --side A --run-index "$k" \
    --report "$OUT_DIR/a128-edge/server-A-r${k}.json" &
  SRV_A=$!
  sleep 0.2
  "$NB" swarm \
    --target 127.0.0.1:27015 --sockets 128 \
    --bind-ip 127.0.0.1 --base-port 30000 --threads 4 \
    --loss ge:p=0.0068,r=0.333,h=0,k=1 --loss-dir both --forged-host-inputs 100 \
    --psk-file "$PSK_FILE" --seed "$((400 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 262144 \
    --scenario a128-edge --side A --run-index "$k" \
    --report "$OUT_DIR/a128-edge/swarm-A-r${k}.json" &
  SWM_A=$!
  sample_ps_loop "$SWM_A" "${SRV_A},${SWM_A}" "$OUT_DIR/a128-edge/ps-A-r${k}.txt" "$OUT_DIR/a128-edge/ps-swarm-A-r${k}.txt"
  wait "$SRV_A" "$SWM_A"
  capture_netstat "$OUT_DIR/a128-edge/netstat-after-A-r${k}.txt"

  capture_netstat "$OUT_DIR/a128-edge/netstat-before-B-r${k}.txt"
  "$NB" edge \
    --client-bind 127.0.0.1:27015 --host-bind 127.0.0.1:27017 \
    --max-seats 5120 --mode simulcast --wire-version 2 \
    --psk-file "$PSK_FILE" --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 4194304 --so-sndbuf 4194304 \
    --scenario a128-edge --side B --run-index "$k" \
    --report "$OUT_DIR/a128-edge/edge-B-r${k}.json" &
  EDGE_B=$!
  sleep 0.2
  "$NB" server \
    --authority server --transport edge --edge 127.0.0.1:27017 \
    --bind 127.0.0.1:27018 --walkers 128 --encoder-workers 2 \
    --sim-hz 60 --net-hz 30 --uplink-cap-mbps 5.0 \
    --psk-file "$PSK_FILE" --seed "$((300 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 4194304 --so-sndbuf 4194304 \
    --scenario a128-edge --side B --run-index "$k" \
    --report "$OUT_DIR/a128-edge/server-B-r${k}.json" &
  SRV_B=$!
  sleep 0.2
  "$NB" swarm \
    --target 127.0.0.1:27015 --sockets 128 \
    --bind-ip 127.0.0.1 --base-port 30000 --threads 4 \
    --loss ge:p=0.0068,r=0.333,h=0,k=1 --loss-dir both --forged-host-inputs 100 \
    --psk-file "$PSK_FILE" --seed "$((400 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 262144 \
    --scenario a128-edge --side B --run-index "$k" \
    --report "$OUT_DIR/a128-edge/swarm-B-r${k}.json" &
  SWM_B=$!
  sample_ps_loop "$SWM_B" "${EDGE_B},${SRV_B},${SWM_B}" "$OUT_DIR/a128-edge/ps-B-r${k}.txt" "$OUT_DIR/a128-edge/ps-swarm-B-r${k}.txt"
  wait "$EDGE_B" "$SRV_B" "$SWM_B"
  capture_netstat "$OUT_DIR/a128-edge/netstat-after-B-r${k}.txt"
done
capture_netstat "$OUT_DIR/a128-edge/netstat-after.txt"

mkdir -p "$OUT_DIR/a5000-relay"
capture_netstat "$OUT_DIR/a5000-relay/netstat-before.txt"
for k in $(seq 1 "$PAIRS"); do
  capture_netstat "$OUT_DIR/a5000-relay/netstat-before-A-r${k}.txt"
  "$NB" edge \
    --client-bind 127.0.0.1:27015 --host-bind 127.0.0.1:27017 \
    --max-seats 5120 --mode relay --wire-version 1 --no-repair \
    --psk-file "$PSK_FILE" --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 8388608 --so-sndbuf 8388608 \
    --scenario a5000-relay --side A --run-index "$k" \
    --report "$OUT_DIR/a5000-relay/edge-A-r${k}.json" &
  EDGE_RA=$!
  sleep 0.2
  "$NB" swarm \
    --target 127.0.0.1:27015 --sockets 5000 \
    --bind-ip 127.0.0.1 --base-port 30000 --threads 8 \
    --loss ge:p=0.0068,r=0.333,h=0,k=1 --loss-dir both \
    --wire-version 1 --no-repair \
    --psk-file "$PSK_FILE" --seed "$((500 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 262144 \
    --scenario a5000-relay --side A --run-index "$k" \
    --report "$OUT_DIR/a5000-relay/swarm-A-r${k}.json" &
  SWM_RA=$!
  sample_ps_loop "$SWM_RA" "${EDGE_RA},${SWM_RA}" "$OUT_DIR/a5000-relay/ps-A-r${k}.txt" "$OUT_DIR/a5000-relay/ps-swarm-A-r${k}.txt"
  wait "$EDGE_RA" "$SWM_RA"
  capture_netstat "$OUT_DIR/a5000-relay/netstat-after-A-r${k}.txt"

  capture_netstat "$OUT_DIR/a5000-relay/netstat-before-B-r${k}.txt"
  "$NB" edge \
    --client-bind 127.0.0.1:27015 --host-bind 127.0.0.1:27017 \
    --max-seats 5120 --mode relay --wire-version 2 \
    --psk-file "$PSK_FILE" --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 8388608 --so-sndbuf 8388608 \
    --scenario a5000-relay --side B --run-index "$k" \
    --report "$OUT_DIR/a5000-relay/edge-B-r${k}.json" &
  EDGE_RB=$!
  sleep 0.2
  "$NB" swarm \
    --target 127.0.0.1:27015 --sockets 5000 \
    --bind-ip 127.0.0.1 --base-port 30000 --threads 8 \
    --loss ge:p=0.0068,r=0.333,h=0,k=1 --loss-dir both \
    --wire-version 2 \
    --psk-file "$PSK_FILE" --seed "$((500 + k))" \
    --duration-s "$DURATION_S" --warmup-s "$WARMUP_S" \
    --so-rcvbuf 262144 \
    --scenario a5000-relay --side B --run-index "$k" \
    --report "$OUT_DIR/a5000-relay/swarm-B-r${k}.json" &
  SWM_RB=$!
  sample_ps_loop "$SWM_RB" "${EDGE_RB},${SWM_RB}" "$OUT_DIR/a5000-relay/ps-B-r${k}.txt" "$OUT_DIR/a5000-relay/ps-swarm-B-r${k}.txt"
  wait "$EDGE_RB" "$SWM_RB"
  capture_netstat "$OUT_DIR/a5000-relay/netstat-after-B-r${k}.txt"
done
capture_netstat "$OUT_DIR/a5000-relay/netstat-after.txt"

"$NB" report --in "$OUT_DIR" --all --pairs "$PAIRS" --out "$OUT_DIR/G0A-REPORT.md"
echo "G0-A complete: $OUT_DIR/G0A-REPORT.md"
