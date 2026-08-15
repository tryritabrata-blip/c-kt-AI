#!/usr/bin/env bash
set -euo pipefail

runner_root="/opt/actions-runner"
minimum_free_kib=$((12 * 1024 * 1024))
available_kib="$(df -Pk "$runner_root" | awk 'NR == 2 { print $4 }')"

if [[ ! "$available_kib" =~ ^[0-9]+$ ]] || (( available_kib < minimum_free_kib )); then
  echo "Refusing job: runner disk has less than 12 GiB free" >&2
  exit 1
fi

# A build runner must never inherit production deployment capabilities.
if [[ -e /opt/tokito/.env ]]; then
  echo "Refusing job: production environment is visible" >&2
  exit 1
fi

# systemd exposes inaccessible sockets as 0000 placeholders. Fail only if the
# runner account can actually read or write either Docker socket.
for socket in /run/docker.sock /var/run/docker.sock; do
  if [[ -r "$socket" || -w "$socket" ]]; then
    echo "Refusing job: Docker socket is accessible: $socket" >&2
    exit 1
  fi
done
