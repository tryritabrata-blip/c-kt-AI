#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
prometheus_image=${PROMETHEUS_IMAGE:-prom/prometheus:v3.13.2}
mkdir -p "$root/secrets"
created=()
cleanup() {
  for path in "${created[@]}"; do rm -f "$path"; done
  rmdir "$root/secrets" 2>/dev/null || true
}
trap cleanup EXIT
if [[ ! -e "$root/secrets/metrics-token" ]]; then
  printf 'validation-token-at-least-thirty-two-bytes\n' >"$root/secrets/metrics-token"
  created+=("$root/secrets/metrics-token")
fi
if [[ ! -e "$root/secrets/grafana-admin-password" ]]; then
  printf 'validation-password-at-least-thirty-two-bytes\n' >"$root/secrets/grafana-admin-password"
  created+=("$root/secrets/grafana-admin-password")
fi
if [[ ! -e "$root/secrets/dsvire-service-token" ]]; then
  printf 'validation-dsvire-token-at-least-thirty-two-bytes\n' >"$root/secrets/dsvire-service-token"
  created+=("$root/secrets/dsvire-service-token")
fi
python3 -m py_compile "$root/query-canary/query_canary.py"
python3 -m json.tool "$root/query-canary/canary-pack.json" >/dev/null
python3 -m json.tool "$root/query-canary/request.json" >/dev/null
docker run --rm \
  -v "$root/prometheus:/etc/prometheus:ro" \
  -v "$root/secrets/metrics-token:/run/secrets/metrics-token:ro" \
  --entrypoint /bin/promtool "$prometheus_image" \
  check config /etc/prometheus/prometheus.yml
docker run --rm -v "$root/prometheus:/etc/prometheus:ro" \
  --entrypoint /bin/promtool "$prometheus_image" \
  test rules /etc/prometheus/tests/dsvire.test.yml
python3 -m json.tool "$root/grafana/dashboards/dsvire.json" >/dev/null
python3 -m unittest discover -s "$root" -p 'test_*.py'
docker compose --env-file "$root/.env.example" -f "$root/docker-compose.yml" config --quiet
if grep -R -E '(Bearer [A-Za-z0-9_-]{16,}|GF_SECURITY_ADMIN_PASSWORD:[[:space:]]*[^$<{])' \
  "$root" --exclude='README.md' --exclude='validate.sh' --exclude-dir='secrets'; then
  echo "possible committed secret" >&2
  exit 1
fi
