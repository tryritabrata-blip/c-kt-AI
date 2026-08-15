#!/usr/bin/env bash
set -Eeuo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
bash -n "$root/tokito-cloud-backup" "$root/../offsite/tokito-backup-receiver" \
  "$root/../offsite/test_receiver.sh" "$root/test_backup.sh" "$root/validate.sh"
python3 -m py_compile "$root/tokito-cloud-backup-retention.py" "$root/test_retention.py"
python3 "$root/test_retention.py"
bash "$root/test_backup.sh"
bash "$root/../offsite/test_receiver.sh"

grep -q '^OnCalendar=\*-\*-\* 02:17:00 UTC$' "$root/tokito-cloud-backup.timer"
grep -q '^Persistent=true$' "$root/tokito-cloud-backup.timer"
grep -q '^ExecStart=/usr/local/libexec/tokito-cloud-backup$' "$root/tokito-cloud-backup.service"
grep -q '^NoNewPrivileges=true$' "$root/tokito-cloud-backup.service"
grep -q '^ConditionPathIsDirectory=/opt/tokito-backups$' "$root/tokito-cloud-backup.service"
grep -q '^d /opt/tokito-backups 0700 root root -$' "$root/tokito-cloud-backup.tmpfiles"
grep -q '^OnCalendar=\*-\*-\* 04:17:00 UTC$' "$root/../offsite/tokito-backup-retention.timer"
grep -q '^Persistent=true$' "$root/../offsite/tokito-backup-retention.timer"
grep -q '^User=tokito-backup$' "$root/../offsite/tokito-backup-retention.service"
grep -q '^NoNewPrivileges=true$' "$root/../offsite/tokito-backup-retention.service"

if command -v shellcheck >/dev/null; then
  shellcheck "$root/tokito-cloud-backup" "$root/../offsite/tokito-backup-receiver" \
    "$root/../offsite/test_receiver.sh" "$root/test_backup.sh" "$root/validate.sh"
fi
