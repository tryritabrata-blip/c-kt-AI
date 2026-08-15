#!/usr/bin/env bash
set -Eeuo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"

cat > "$work/bin/docker" <<'EOF'
#!/usr/bin/env bash
set -Eeuo pipefail
if [[ ${1:-} == inspect && ${2:-} == --format ]]; then
  printf '%s\n' 'ghcr.io/tokitoai/tokito-ai:v-test'
elif [[ ${1:-} == image && ${2:-} == inspect && ${3:-} == --format ]]; then
  printf '%s\n' 'sha256:test-image'
elif [[ ${1:-} == run && ${2:-} == --rm && ${3:-} == --user ]]; then
    if [[ " $* " == *" create "* ]]; then
      stage=
      for ((i=1; i<=$#; i++)); do
        arg=${!i}
        if [[ "$arg" == *:/backup ]]; then stage=${arg%:/backup}; fi
      done
      [[ -n "$stage" ]]
      target=${!#}
      printf 'verified sqlite backup fixture\n' > "$stage/${target##*/}"
    elif [[ " $* " == *" verify "* ]]; then
      [[ -n ${FAKE_VERIFY_FAIL:-} ]] && exit 42
      exit 0
    else
      exit 64
    fi
else
  exit 64
fi
EOF

cat > "$work/bin/age" <<'EOF'
#!/usr/bin/env bash
set -Eeuo pipefail
output=
input=${!#}
while (($#)); do
  if [[ $1 == --output ]]; then output=$2; shift 2; else shift; fi
done
[[ -n "$output" ]]
cp "$input" "$output"
EOF
cat > "$work/bin/ssh" <<'EOF'
#!/usr/bin/env bash
set -Eeuo pipefail
command_line=${!#}
read -r operation archive sha bytes <<< "$command_line"
if [[ -n ${FAKE_OFFSITE_FAIL:-} ]]; then exit 43; fi
if [[ $operation == put ]]; then
  cat > "$FAKE_OFFSITE/$archive"
elif [[ $operation == verify ]]; then
  [[ -f "$FAKE_OFFSITE/$archive" ]]
else
  exit 64
fi
printf '{"outcome":"verified","archive":"%s","sha256":"%s","bytes":%s}\n' "$archive" "$sha" "$bytes"
EOF
chmod +x "$work/bin/docker" "$work/bin/age" "$work/bin/ssh"
mkdir -p "$work/offsite"
touch "$work/identity" "$work/known_hosts"

cat > "$work/config" <<EOF
BACKUP_ROOT=$work/backups
TOKITO_AI_CONTAINER=tokito-ai-1
TOKITO_AI_VOLUME=tokito_ai-data
AGE_RECIPIENT='ssh-ed25519 test-recipient'
OFFSITE_SSH_TARGET=tokito-backup@offsite.example
OFFSITE_SSH_IDENTITY=$work/identity
OFFSITE_SSH_KNOWN_HOSTS=$work/known_hosts
DAILY_KEEP=2
WEEKLY_KEEP=2
EOF

PATH="$work/bin:$PATH" FAKE_OFFSITE="$work/offsite" TOKITO_BACKUP_CONFIG="$work/config" bash "$root/tokito-cloud-backup"
python3 - "$work/backups" <<'PY'
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
archives = list((root / "archives").glob("*.tar.gz.age"))
assert len(archives) == 1, archives
assert archives[0].with_name(archives[0].name + ".sha256").is_file()
status = json.loads((root / "status" / "last-success.json").read_text())
assert status["outcome"] == "success"
assert status["schema_version"] == "tokito.cloud-backup-status.v2"
assert status["off_host_replicated"] is True
assert status["off_host_replicated_at"].endswith("Z")
assert status["image_id"] == "sha256:test-image"
assert not list((root / ".staging").iterdir())
metrics = (root / "metrics" / "backup.prom").read_text()
assert "tokito_cloud_backup_last_attempt_success 1" in metrics
assert "tokito_cloud_backup_last_offsite_success_timestamp_seconds 0" not in metrics
PY

success_before=$(sha256sum "$work/backups/status/last-success.json")
if PATH="$work/bin:$PATH" FAKE_OFFSITE="$work/offsite" FAKE_VERIFY_FAIL=1 TOKITO_BACKUP_CONFIG="$work/config" bash "$root/tokito-cloud-backup"; then
  echo "expected verification failure" >&2
  exit 1
fi
test "$success_before" = "$(sha256sum "$work/backups/status/last-success.json")"
python3 - "$work/backups/status/last-attempt.json" <<'PY'
import json, pathlib, sys
status = json.loads(pathlib.Path(sys.argv[1]).read_text())
assert status["outcome"] == "failure"
PY
grep -q '^tokito_cloud_backup_last_attempt_success 0$' "$work/backups/metrics/backup.prom"
rm "$work/backups/metrics/backup.prom"
PATH="$work/bin:$PATH" FAKE_OFFSITE="$work/offsite" TOKITO_BACKUP_CONFIG="$work/config" \
  bash "$root/tokito-cloud-backup" --refresh-metrics
grep -q '^tokito_cloud_backup_last_attempt_success 0$' "$work/backups/metrics/backup.prom"
test "$(find "$work/backups/archives" -name '*.age' | wc -l)" -ge 1
test -z "$(find "$work/backups/.staging" -mindepth 1 -print -quit)"

if PATH="$work/bin:$PATH" FAKE_OFFSITE="$work/offsite" FAKE_OFFSITE_FAIL=1 TOKITO_BACKUP_CONFIG="$work/config" bash "$root/tokito-cloud-backup"; then
  echo "expected off-site replication failure" >&2
  exit 1
fi
test "$success_before" = "$(sha256sum "$work/backups/status/last-success.json")"

exec 8>"$work/backups/backup.lock"
flock -n 8
if PATH="$work/bin:$PATH" FAKE_OFFSITE="$work/offsite" TOKITO_BACKUP_CONFIG="$work/config" bash "$root/tokito-cloud-backup"; then
  echo "expected overlap lock failure" >&2
  exit 1
fi
