# Tokito Cloud recovery points

This unit creates an application-aware backup from the running Tokito Cloud image,
verifies the inner backup before publication, encrypts it to an operator-held age
or SSH recipient, replicates the encrypted bytes to an independent host, verifies
the remote size and SHA-256, and only then publishes successful machine-readable
status. Neither host stores the recovery private key.

The daily timer retains the newest seven backups and one recovery point from each
of the newest four ISO weeks. A non-blocking lock prevents overlapping runs. A
failed attempt is recorded without replacing `last-success.json`.

## Install

1. Copy `tokito-cloud-backup` and `tokito-cloud-backup-retention.py` to
   `/usr/local/libexec/` as root-owned executable files.
2. Copy the service and timer to `/etc/systemd/system/`, copy
   `tokito-cloud-backup.tmpfiles` to
   `/etc/tmpfiles.d/tokito-cloud-backup.conf`, then run
   `systemd-tmpfiles --create /etc/tmpfiles.d/tokito-cloud-backup.conf`.
3. Provision the receiver from `../offsite/README.md`, then create
   `/etc/tokito-cloud-backup.env` from the example, mode `0600`. Set
   `AGE_RECIPIENT` to an operator-controlled public recipient. Never put a private
   recovery key on the VPS.
4. Run `./validate.sh`, then `systemctl daemon-reload` and
   `systemctl enable --now tokito-cloud-backup.timer`.
5. Exercise it immediately with `systemctl start tokito-cloud-backup.service` and
   inspect `/opt/tokito-backups/status/last-success.json` and the journal.

`last-success.json` advances only after the independent receiver confirms the
encrypted archive's exact size and SHA-256. A failed upload or verification is
recorded in `last-attempt.json` and leaves the previous success untouched.

## Recovery exercise

Verify the sidecar SHA-256, copy the encrypted archive away from the VPS, decrypt
it with the operator-held identity, then run the pinned image recorded in
`last-success.json`:

```sh
docker run --rm --user 10001:10001 \
  -v "$PWD:/recovery:ro" \
  --entrypoint tokito-ai-backup "<recorded-image-ref>" \
  verify "/recovery/<decrypted-archive>"
```

Do not overwrite the production volume during a recovery exercise.
