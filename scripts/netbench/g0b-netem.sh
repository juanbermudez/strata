#!/usr/bin/env bash
set -euo pipefail

ACTION="${1:-apply}"
IF_NAME="${IF_NAME:-$(ip -o route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="dev") print $(i+1)}' || true)}"
GE_P="${GE_P:-0.68%}"
GE_R="${GE_R:-33.3%}"
GE_H="${GE_H:-100%}"
GE_K="${GE_K:-0%}"

require_iface() {
  if [ -z "$IF_NAME" ]; then
    echo "unable to detect default interface; set IF_NAME=<dev>" >&2
    exit 1
  fi
}

case "$ACTION" in
  apply)
    require_iface
    sudo tc qdisc replace dev "$IF_NAME" root handle 1: prio bands 4 priomap 1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1
    sudo tc qdisc replace dev "$IF_NAME" parent 1:4 handle 40: netem loss gemodel "$GE_P" "$GE_R" "$GE_H" "$GE_K"
    sudo tc filter replace dev "$IF_NAME" parent 1: protocol ip prio 1 u32 match ip protocol 17 0xff flowid 1:4

    sudo modprobe ifb numifbs=1
    sudo ip link set dev ifb0 up
    sudo tc qdisc replace dev "$IF_NAME" handle ffff: ingress
    sudo tc filter replace dev "$IF_NAME" parent ffff: protocol ip prio 1 u32 match ip protocol 17 0xff action mirred egress redirect dev ifb0
    sudo tc qdisc replace dev ifb0 root netem loss gemodel "$GE_P" "$GE_R" "$GE_H" "$GE_K"

    tc -s qdisc show dev "$IF_NAME"
    tc -s qdisc show dev ifb0
    ;;

  status)
    require_iface
    tc -s qdisc show dev "$IF_NAME"
    tc -s qdisc show dev ifb0 || true
    ;;

  teardown)
    require_iface
    sudo tc qdisc del dev "$IF_NAME" root 2>/dev/null || true
    sudo tc qdisc del dev "$IF_NAME" ingress 2>/dev/null || true
    sudo tc qdisc del dev ifb0 root 2>/dev/null || true
    echo "netem torn down on $IF_NAME and ifb0"
    ;;

  macos-cap)
    VM1_IP="${2:?usage: g0b-netem.sh macos-cap <vm1-ip> [bw]}"
    BW="${3:-5Mbit/s}"
    sudo dnctl pipe 1 config bw "$BW"
    echo "dummynet out proto udp from any to $VM1_IP pipe 1" | sudo pfctl -a com.apple/g0 -f -
    sudo pfctl -E
    ;;

  macos-teardown)
    sudo pfctl -a com.apple/g0 -F all 2>/dev/null || true
    sudo dnctl -q flush 2>/dev/null || true
    ;;

  *)
    echo "usage: $0 <apply|status|teardown|macos-cap|macos-teardown>" >&2
    exit 1
    ;;
esac
