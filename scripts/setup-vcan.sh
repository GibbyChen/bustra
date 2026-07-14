#!/usr/bin/env bash
set -euo pipefail

interface="${1:-vcan0}"

if ! command -v ip >/dev/null 2>&1; then
  echo "error: iproute2 is required" >&2
  exit 1
fi

if [[ "${EUID}" -ne 0 ]]; then
  echo "error: run this script as root, for example: sudo $0 ${interface}" >&2
  exit 1
fi

if command -v modprobe >/dev/null 2>&1; then
  modprobe vcan 2>/dev/null || true
fi

if ! ip link show "${interface}" >/dev/null 2>&1; then
  ip link add dev "${interface}" type vcan
fi

ip link set dev "${interface}" up
ip -details link show "${interface}"

