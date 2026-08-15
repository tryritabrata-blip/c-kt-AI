#!/usr/bin/env bash
set -Eeuo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
payload="$work/archive.age"
printf 'encrypted fixture bytes\n' > "$payload"
archive=ai-data-20260813T120000Z.tar.gz.age
sha=$(sha256sum "$payload" | awk '{print $1}')
bytes=$(wc -c < "$payload" | tr -d ' ')

run_receiver() {
  TOKITO_OFFSITE_BACKUP_ROOT="$work/store" SSH_ORIGINAL_COMMAND="$1" \
    bash "$root/tokito-backup-receiver"
}

receipt=$(run_receiver "put $archive $sha $bytes" < "$payload")
python3 - "$receipt" "$archive" "$sha" "$bytes" <<'PY'
import json, sys
receipt = json.loads(sys.argv[1])
assert receipt == {"outcome": "verified", "archive": sys.argv[2],
                   "sha256": sys.argv[3], "bytes": int(sys.argv[4])}
PY
test "$receipt" = "$(run_receiver "verify $archive $sha $bytes")"
test "$receipt" = "$(run_receiver "put $archive $sha $bytes" < "$payload")"

if run_receiver "put ../escape $sha $bytes" < "$payload"; then
  echo "expected unsafe archive name rejection" >&2
  exit 1
fi
if run_receiver "put $archive $sha 1" < "$payload"; then
  echo "expected size mismatch rejection" >&2
  exit 1
fi
if run_receiver "rm $archive $sha $bytes"; then
  echo "expected unsupported command rejection" >&2
  exit 1
fi
test -z "$(find "$work/store/.incoming" -mindepth 1 -print -quit)"
