"""Bounded, source-free staging saturation and restart acceptance gate."""

import base64
import concurrent.futures
import hashlib
import hmac
import json
import math
import os
import secrets
import sys
import time
import urllib.error
import urllib.request

BASE = os.environ.get("TOKITO_STAGING_BASE_URL", "http://127.0.0.1:18081")
STATE = os.environ.get("TOKITO_STAGING_LOAD_STATE", "/opt/tokito-staging/load-state.json")
EVIDENCE = os.environ.get("TOKITO_STAGING_LOAD_EVIDENCE", "staging-load-evidence.json")
TENANTS = 4
ATTEMPTS_PER_TENANT = 8
ACTIVE_QUOTA = 5
EXPECTED_ADMITTED = TENANTS * ACTIVE_QUOTA
EXPECTED_REJECTED = TENANTS * (ATTEMPTS_PER_TENANT - ACTIVE_QUOTA)
PDF = b"%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\n%%EOF\n"
TERMINAL = {"succeeded", "abstained", "failed", "cancelled"}


def request(method, path, body=None, bearer=None, headers=None, timeout=15):
    request_headers = dict(headers or {})
    data = body
    if isinstance(body, (dict, list)):
        data = json.dumps(body).encode()
        request_headers["Content-Type"] = "application/json"
    if bearer:
        request_headers["Authorization"] = f"Bearer {bearer}"
    req = urllib.request.Request(BASE + path, data=data, headers=request_headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def token(secret, subject):
    encode = lambda value: base64.urlsafe_b64encode(value).rstrip(b"=")
    now = int(time.time())
    header = encode(b'{"alg":"HS256","typ":"JWT"}')
    payload = encode(json.dumps({"sub": subject, "plan": "free", "iat": now, "exp": now + 900}, separators=(",", ":")).encode())
    signing = header + b"." + payload
    signature = encode(hmac.new(secret.encode(), signing, hashlib.sha256).digest())
    return (signing + b"." + signature).decode()


def multipart(boundary, project, design):
    fields = {
        "project_id": project,
        "design_id": design,
        "manufacturer": "Tokito Staging",
        "mpn": "ORCHESTRATION-FIXTURE",
        "package": "TEST-2",
        "datasheet_url": "https://staging.invalid/orchestration-fixture.pdf",
    }
    chunks = []
    for name, value in fields.items():
        chunks.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
    chunks.append(f'--{boundary}\r\nContent-Disposition: form-data; name="datasheet"; filename="fixture.pdf"\r\nContent-Type: application/pdf\r\n\r\n'.encode() + PDF + b"\r\n")
    chunks.append(f"--{boundary}--\r\n".encode())
    return b"".join(chunks)


def percentile(values, fraction):
    ordered = sorted(values)
    return round(ordered[min(len(ordered) - 1, math.ceil(len(ordered) * fraction) - 1)], 3)


def upload(entry):
    boundary = "tokito-load-" + secrets.token_hex(8)
    started = time.monotonic()
    code, body = request(
        "POST", "/v1/dsvire/jobs", multipart(boundary, entry["project"], entry["design"]),
        entry["bearer"], {"Content-Type": f"multipart/form-data; boundary={boundary}", "Idempotency-Key": entry["key"]},
    )
    latency = time.monotonic() - started
    payload = json.loads(body)
    assert code in (201, 429), (code, payload)
    if code == 429:
        assert payload["status"] == "active_job_quota_exceeded", payload
    return entry, code, payload, latency


def prepare():
    run = secrets.token_hex(6)
    secret = os.environ["TOKITO_AI_JWT_SECRET"]
    entries = []
    for tenant in range(TENANTS):
        subject = f"staging-load-{run}-t{tenant}@tokito.invalid"
        bearer = token(secret, subject)
        for attempt in range(ATTEMPTS_PER_TENANT):
            entries.append({
                "tenant": tenant, "subject": subject, "bearer": bearer,
                "project": f"load-{run}-project-{tenant}", "design": f"load-{run}-design-{tenant}",
                "key": f"load-{run}-{tenant}-{attempt}",
            })
    started = time.monotonic()
    with concurrent.futures.ThreadPoolExecutor(max_workers=len(entries)) as pool:
        results = list(pool.map(upload, entries))
    admitted = []
    rejected = 0
    latencies = []
    per_tenant = {str(index): {"admitted": 0, "rejected": 0} for index in range(TENANTS)}
    for entry, code, payload, latency in results:
        latencies.append(latency)
        bucket = per_tenant[str(entry["tenant"])]
        if code == 201:
            bucket["admitted"] += 1
            admitted.append({**entry, "job_id": payload["id"], "admitted_at": time.monotonic()})
        else:
            bucket["rejected"] += 1
            rejected += 1
    assert len(admitted) == EXPECTED_ADMITTED, per_tenant
    assert rejected == EXPECTED_REJECTED, per_tenant
    assert all(value == {"admitted": ACTIVE_QUOTA, "rejected": ATTEMPTS_PER_TENANT - ACTIVE_QUOTA} for value in per_tenant.values())

    deadline = time.monotonic() + 10
    active_seen = False
    while time.monotonic() < deadline:
        code, body = request("GET", "/v1/dsvire/health")
        health = json.loads(body)
        if code == 200 and health["active_jobs"] > 0:
            active_seen = True
            break
        time.sleep(0.05)
    assert active_seen, "worker never exposed in-flight work"
    state = {
        "started_wall": int(time.time()), "started_monotonic": started, "run": run,
        "entries": admitted, "upload_latencies": latencies, "per_tenant": per_tenant,
    }
    with open(STATE + ".tmp", "w", encoding="utf-8") as handle:
        json.dump(state, handle)
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(STATE + ".tmp", STATE)
    os.chmod(STATE, 0o600)
    print(f"prepare: admitted={len(admitted)} quota_rejected={rejected} active_seen=true")


def reconcile():
    with open(STATE, encoding="utf-8") as handle:
        state = json.load(handle)
    entries = state["entries"]
    deadline = time.monotonic() + 120
    pending = {entry["job_id"]: entry for entry in entries}
    completed = []
    while pending and time.monotonic() < deadline:
        for job_id, entry in list(pending.items()):
            code, body = request("GET", f"/v1/dsvire/jobs/{job_id}", bearer=entry["bearer"])
            assert code == 200, (code, body)
            job = json.loads(body)
            if job["status"] in TERMINAL and (
                job["status"] != "succeeded" or not job["source_retained"]
            ):
                job["completed_after"] = time.monotonic() - entry["admitted_at"]
                completed.append((entry, job))
                del pending[job_id]
        if pending:
            time.sleep(0.1)
    assert not pending, f"{len(pending)} jobs did not converge"
    assert all(job["status"] == "succeeded" for _, job in completed), completed
    assert all(job["revision_id"] and not job["source_retained"] for _, job in completed)
    revisions = {job["revision_id"] for _, job in completed}
    assert len(revisions) == 1, revisions

    by_tenant = {}
    for entry, job in completed:
        by_tenant.setdefault(entry["tenant"], []).append((entry, job))
    for tenant, jobs in by_tenant.items():
        entry = jobs[0][0]
        code, body = request("GET", f'/v1/companion/bootstrap?project_id={entry["project"]}', bearer=entry["bearer"])
        assert code == 200
        bootstrap = json.loads(body)
        resources = [resource for resource in bootstrap["resources"] if resource["resource"] == "dsvire_jobs"]
        assert len(resources) == 1
        projected = resources[0]["payload"]["jobs"]
        assert all(projected[job["id"]]["status"] == "succeeded" for _, job in jobs)
        foreign_tenant = (tenant + 1) % TENANTS
        foreign_job = by_tenant[foreign_tenant][0][1]["id"]
        denied, _ = request("GET", f"/v1/dsvire/jobs/{foreign_job}", bearer=entry["bearer"])
        assert denied == 404

    for tenant, jobs in by_tenant.items():
        entry, job = jobs[0]
        boundary = "tokito-replay-" + secrets.token_hex(4)
        code, body = request(
            "POST", "/v1/dsvire/jobs", multipart(boundary, entry["project"], entry["design"]), entry["bearer"],
            {"Content-Type": f"multipart/form-data; boundary={boundary}", "Idempotency-Key": entry["key"]},
        )
        assert code == 200 and json.loads(body)["id"] == job["id"], (code, body)

    code, body = request("GET", "/v1/dsvire/health")
    health = json.loads(body)
    assert code == 200 and health["ready"] and health["worker_ready"]
    assert health["active_jobs"] == 0 and not health["worker_has_error"], health
    assert health["missing_referenced_blobs"] == 0, health
    total_seconds = time.monotonic() - state["started_monotonic"]
    assert total_seconds < 120, total_seconds
    completion = [job["completed_after"] for _, job in completed]
    uploads = state["upload_latencies"]
    evidence = {
        "schema_version": "tokito.staging-load.v1", "source_free": True,
        "scope": "synthetic staging orchestration; not vendor/provider capacity or Technical Bible query SLO evidence",
        "tenants": TENANTS, "attempted": TENANTS * ATTEMPTS_PER_TENANT,
        "admitted": len(completed), "quota_rejected": EXPECTED_REJECTED,
        "per_tenant": state["per_tenant"], "cloud_restarts": 1,
        "all_succeeded": True, "unique_revisions": len(revisions), "idempotent_replays": TENANTS,
        "cross_tenant_reads_denied": TENANTS, "source_blobs_released": len(completed),
        "worker_active_jobs_final": health["active_jobs"], "worker_has_error_final": health["worker_has_error"],
        "missing_referenced_blobs_final": health["missing_referenced_blobs"],
        "upload_latency_seconds": {"p50": percentile(uploads, 0.5), "p95": percentile(uploads, 0.95), "max": round(max(uploads), 3)},
        "completion_latency_seconds": {"p50": percentile(completion, 0.5), "p95": percentile(completion, 0.95), "max": round(max(completion), 3)},
        "wall_seconds": round(total_seconds, 3), "throughput_admitted_jobs_per_second": round(len(completed) / total_seconds, 3),
    }
    with open(EVIDENCE, "w", encoding="utf-8") as handle:
        json.dump(evidence, handle, indent=2, sort_keys=True)
        handle.write("\n")
    os.remove(STATE)
    print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    {"prepare": prepare, "reconcile": reconcile}[sys.argv[1]]()
