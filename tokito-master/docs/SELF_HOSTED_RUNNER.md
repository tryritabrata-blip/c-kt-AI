# Self-hosted Actions runner

Tokito has one organization-level Linux x64 runner named
`playground-linux-x64`. It belongs to the `Tokito VPS Private Builds` runner
group and advertises the custom labels `tokito-vps` and `private-build`.

The runner group is restricted to the private `tokito`, `tokito-companion`,
`tokito-ai`, `ui`, `tokito-schematic-core`, and `tokito-catalog` repositories.
Public repositories are deliberately excluded so code from fork pull requests
cannot execute on Tokito infrastructure.

## Isolation

The service runs as the unprivileged `github-runner` account. Its systemd
override makes the production deployment (`/opt/tokito`), the host Docker
sockets and data, user homes, and SSH state inaccessible. It also applies a
12 GiB memory ceiling, a six-core CPU quota, low I/O priority, a private
`/tmp`, and a restrictive umask.

Audited container-release jobs use a separate **rootless Docker** daemon owned
by `github-runner`. Its socket is
`/opt/actions-runner/.docker/run/docker.sock`; its user service and storage are
under the runner account. The workflow therefore cannot reach the rootful
daemon or production containers. The runner service keeps `NoNewPrivileges`
enabled and receives only `DOCKER_HOST` for the rootless socket.

Job hooks in `ops/actions-runner/` reject work below 12 GiB free and remove
large reproducible build directories from checked-out repository workspaces
after every job. Runner-owned `_tool`, `_actions`, and other underscore-prefixed
directories are preserved; deleting their `node_modules` removes action
runtimes such as npm and makes later jobs nondeterministic. The hooks are
installed at `/opt/actions-runner/hooks/` and referenced from the runner's
`.env` file. Run `bash ops/actions-runner/test-post-job.sh` before deployment.

## Operations

```bash
sudo systemctl status actions.runner.TokitoAI.playground-linux-x64.service
sudo journalctl -u actions.runner.TokitoAI.playground-linux-x64.service
sudo -u github-runner env HOME=/opt/actions-runner XDG_RUNTIME_DIR=/run/user/999 \
  systemctl --user status docker.service
sudo -u github-runner env DOCKER_HOST=unix:///opt/actions-runner/.docker/run/docker.sock \
  docker system df
df -h /
```

Rootless Docker requires `uidmap`, `slirp4netns`, Docker's rootless extras, a
65,536-ID subordinate UID/GID range for `github-runner`, and
`loginctl enable-linger github-runner`. Android release also requires `unzip`.
The generated rootless Docker user unit listens on the socket above. Do not add
`github-runner` to the host `docker` group: that would make workflows
root-equivalent and bypass the isolation boundary.

Runner upgrades are normally automatic. Before changing the runner group or
re-registering the host, confirm the production API is healthy and retain the
existing `/opt/tokito/backups` snapshots.

Only route a workflow to `[self-hosted, linux, x64, tokito-vps]` after auditing
it for host-mutating steps. Hosted-runner disk cleanup commands and
unconditional `sudo apt` steps are not safe here. Audited Linux Rust and Node
tests, API container publication, and the split Companion Android release use
the runner. Android jobs must not run host cleanup; their SDK/NDK, Gradle, npm,
Cargo, and tool caches are runner-owned and reusable. Container jobs must use
the rootless socket and remove run-specific containers/images after smoke
tests. The pre-job free-space floor remains the final safety gate.
