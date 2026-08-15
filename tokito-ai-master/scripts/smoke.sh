#!/usr/bin/env bash
# Credential-free health smoke test for tokito-ai.

set -euo pipefail

BASE_URL="${TOKITO_AI_BASE_URL:-${1:-https://api.tokito.dev}}"
BASE_URL="${BASE_URL%/}"

health="$(curl --fail --silent --show-error --max-time 10 "$BASE_URL/v1/health")"
python3 - "$health" "${TOKITO_AI_EXPECTED_VERSION:-}" <<'PY'
import json, sys
body, expected = sys.argv[1], sys.argv[2]
data = json.loads(body)
assert data.get("status") == "ok", body
assert data.get("service") == "tokito-ai-api", body
version = data.get("version", "")
if expected:
    assert version == expected, f"expected version {expected}, got {version!r}"
print(f"ok service={data['service']} version={version}")
PY
