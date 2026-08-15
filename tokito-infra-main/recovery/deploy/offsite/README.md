# Independent encrypted backup receiver

The receiver accepts only encrypted Tokito Cloud archives through a dedicated
SSH key whose forced command is `tokito-backup-receiver`. It has no recovery key,
shell, forwarding, PTY, or access to the production host. Uploads are streamed to
a private staging directory, verified by size and SHA-256, then atomically moved.

On the independent host:

1. Create a system user `tokito-backup` with home `/srv/tokito-backups`, no
   password, and shell `/bin/bash`. The shell is required only for sshd to run the
   forced command; the key cannot request arbitrary commands.
2. Install `tokito-backup-receiver` at `/usr/local/libexec/`, owned by root and
   mode `0755`. Create `/srv/tokito-backups/{archives,.incoming,.ssh}`, owned by
   `tokito-backup`, with modes `0700`.
   Install the shared `tokito-cloud-backup-retention.py` beside it and enable the
   supplied receiver-side retention timer. The independent host keeps seven
   daily recovery points and one point from each of the newest four ISO weeks.
3. Generate a dedicated Ed25519 key on the production host. Put its public key in
   `/srv/tokito-backups/.ssh/authorized_keys` with this prefix:

   ```text
   restrict,command="/usr/local/libexec/tokito-backup-receiver" ssh-ed25519 ...
   ```

4. Pin the receiver host key in the production host's configured `known_hosts`.
   Do not use `StrictHostKeyChecking=no` or reuse an operator key.
5. Run a production backup, compare the local and remote SHA-256, then perform a
   restore drill from a copy downloaded from the receiver.

The receiver deliberately stores only age-encrypted bytes. Its timer manages
retention independently, so the source key cannot request deletion and a
source-side failure cannot erase the last independent recovery point.
