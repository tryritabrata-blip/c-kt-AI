# Tokito production observability

This stack scrapes the bounded, bearer-protected Tokito Cloud DS-ViRe metrics
surface and provisions one immutable operations dashboard plus evaluated alert
rules. Prometheus and Grafana bind only to VPS loopback; neither belongs in the
edge proxy or public DNS.

## Boundaries

- Prometheus joins only the existing external `tokito-edge` network and scrapes
  `http://ai:8080/v1/dsvire/metrics` every 15 seconds.
- The metrics bearer and Grafana administrator password are independent random
  secrets mounted from ignored files. Never reuse JWT, gateway, provider, or
  DS-ViRe service credentials.
- Prometheus retains at most 15 days and 1 GB. Container memory/CPU/PID limits
  bound shared-VPS impact.
- A minimal node-exporter instance disables every default collector and exposes
  only the backup job's atomic textfile metrics. It has read-only access to the
  metrics-only directory, not status JSON, backup archives, or production volumes.
- A private query canary sends a synthetic, authenticated `/v1/query` request
  every 60 seconds and requires the exact pack digest, schema, content hash, and
  top region. It uses no vendor bytes and has no catalog-publication capability.
- Alert rules are evaluated and visible immediately. No external receiver is
  configured until an owner chooses and provisions an approved channel; this
  runbook does not silently send production data to a third party.

## Validate

From this directory on a Linux Docker host:

```sh
./validate.sh
```

This runs pinned `promtool` against config/rules and deterministic alert
fixtures, validates dashboard JSON, renders Compose, and checks for likely
committed secrets.

## Deploy

```sh
install -d -m 0700 /opt/tokito-observability/secrets
cp -R . /opt/tokito-observability/
cp .env.example /opt/tokito-observability/.env
openssl rand -hex 32 > /opt/tokito-observability/secrets/metrics-token
openssl rand -hex 32 > /opt/tokito-observability/secrets/grafana-admin-password
# Copy the existing DS-ViRe service token without printing it or committing it.
sudo awk -F= '$1=="TOKITO_DSVIRE_SERVICE_TOKEN" {sub(/^[^=]*=/, ""); print}' \
  /opt/tokito/.env > /opt/tokito-observability/secrets/dsvire-service-token
chmod 600 /opt/tokito-observability/.env \
  /opt/tokito-observability/secrets/grafana-admin-password
chown 65534:65534 /opt/tokito-observability/secrets/metrics-token
chmod 0400 /opt/tokito-observability/secrets/metrics-token
chown --reference=/var/lib/docker/volumes/tokito_dsvire-data/_data \
  /opt/tokito-observability/secrets/dsvire-service-token
chmod 0400 /opt/tokito-observability/secrets/dsvire-service-token

sudo python3 /opt/tokito-observability/query-canary/install_pack.py \
  --data-dir /var/lib/docker/volumes/tokito_dsvire-data/_data
```

Prometheus v3.13.2 runs as UID/GID 65534. The metrics token must be readable by
that identity and by no other container user; do not solve a scrape permission
error by making the file world-readable or running Prometheus as root.

Copy the exact metrics token into `/opt/tokito/.env` as
`TOKITO_AI_DSVIRE_METRICS_TOKEN`, validate Tokito Compose, and recreate only
the `ai` service. Then:

```sh
cd /opt/tokito-observability
sudo /usr/local/libexec/tokito-cloud-backup --refresh-metrics
./validate.sh
docker compose pull
docker compose up -d
docker compose ps
```

Require Prometheus/Grafana health, all three targets `up == 1`, all eleven rules loaded, no
unexpected firing alerts, and provisioned dashboard UID `tokito-dsvire-ops`.
When the worker is administratively disabled, `worker_ready == 0` is expected
and does not alert unless jobs are queued.

## Access

```sh
ssh -L 13010:127.0.0.1:13010 -L 19090:127.0.0.1:19090 playground
```

Open `http://127.0.0.1:13010`; sign in as `tokito-operator` using the VPS-only
password file. Prometheus is at `http://127.0.0.1:19090`.

## Availability evidence

After at least 24 hours of continuous samples, export the bounded private
service-boundary window:

```sh
python3 availability_evidence.py --hours 24 --output /tmp/dsvire-availability.json
```

The exporter refuses a window with less than 99% sample coverage and records
scrape availability, worker-ready ratio, worker errors, and counter resets. Its
output also records the last verified off-site backup timestamp and its age. Its
scope is intentionally narrower than the Technical Bible's MaxSim query API
availability SLO: a successful Prometheus scrape does not prove query
correctness or end-user request success.

After a preregistered representative duration, export the actual authenticated
query window separately:

```sh
python3 query_availability_evidence.py --hours 168 --output /tmp/dsvire-query-availability.json
```

The exporter rejects less than 99% scheduled-probe coverage and reports exact
semantic-query availability, p95 latency, and counter resets. This proves the
production query boundary against a deterministic synthetic pack; it does not
claim cycle-v4 retrieval quality or enable publication.

## Alert response

1. Confirm `up{job="tokito-cloud-dsvire"}` and Tokito Cloud `/v1/health`.
2. For queued-without-workers, check the explicit worker-enable flag and
   credential state before enabling admission. Never bypass fail-closed startup.
3. For age/retries/failures, inspect bounded trace-correlated logs and stage
   rate panels. Do not copy customer inputs or identifiers into incident notes.
4. Cancel/retry only through the authenticated product API; never edit SQLite.
5. Record alert time, image digests, bounded aggregate values, action, and
   recovery time on the owning board issue.
6. For backup alerts, inspect `last-attempt.json`, the backup unit journal, and
   receiver availability. Do not advance `last-success.json` manually. After
   recovery, run a fresh backup and verify its remote checksum.
7. For query-canary alerts, distinguish authentication, pack rejection, server,
   timeout, transport, and response-validation outcomes from the bounded metric
   labels. Never log the bearer or request vectors. Reinstall only the committed
   digest-addressed canary pack; do not substitute a vendor or cycle-v4 pack.

External delivery remains a separately authorized operator choice. Until then,
operators inspect Prometheus/Grafana during deploys and scheduled checks.

## Data lifecycle, backup, and rollback

Prometheus data is disposable and capped; dashboards/rules are Git-managed.
Grafana's volume contains local account/session state. Back it up only if local
history/users matter. Never archive secret files without encryption and access
controls.

```sh
docker compose down
```

This preserves named volumes. Restore the previous config snapshot and pinned
tags, validate, then `docker compose up -d`. Removing this stack must not remove
`tokito-edge`, Cloud, DS-ViRe, MCP, or their volumes.
