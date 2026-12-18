#!/usr/bin/env bash
set -euo pipefail

STRATA_REMOTE="${STRATA_REMOTE:-}"
STRATA_REF="${STRATA_REF:-main}"
VM_ROLE="${VM_ROLE:-swarm}"
WORKDIR="${WORKDIR:-$HOME/strata}"

sudo apt-get update
sudo apt-get install -y \
  build-essential \
  pkg-config \
  iproute2 \
  sysstat \
  "linux-modules-extra-$(uname -r)"

if ! command -v cargo >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
fi
if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  source "$HOME/.cargo/env"
fi

if [ -n "$STRATA_REMOTE" ] && [ ! -d "$WORKDIR/.git" ]; then
  git clone "$STRATA_REMOTE" "$WORKDIR"
fi
if [ -d "$WORKDIR/.git" ]; then
  cd "$WORKDIR"
  git fetch --all --tags || true
  git checkout "$STRATA_REF"
  export CARGO_INCREMENTAL=0
  cargo build --release -p strata-cli --bin strata-netbench
fi

sudo sysctl -w net.core.rmem_max=8388608
sudo sysctl -w net.core.wmem_max=8388608
sudo sysctl -w net.core.rmem_default=262144
sudo sysctl -w net.core.wmem_default=262144
sudo sysctl -w net.core.netdev_max_backlog=30000
sudo sysctl -w net.ipv4.udp_rmem_min=16384
sudo sysctl -w net.ipv4.udp_wmem_min=16384
sudo sysctl -w net.ipv4.ip_local_port_range="40000 65000"
sudo sysctl -w fs.file-max=2097152
ulimit -n 65536 || true

if [ "$VM_ROLE" = "edge" ] || [ "$VM_ROLE" = "server" ]; then
  sudo ufw allow OpenSSH
  sudo ufw allow 27015/udp
  sudo ufw allow 27017/udp
  sudo ufw --force enable
fi

echo "G0-B VM provisioning complete (role=$VM_ROLE)"
