"""Release-gating smoke for the isolated worker-enabled staging stack."""

import base64
import hashlib
import hmac
import json
import os
import secrets
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

BASE = os.environ.get("TOKITO_STAGING_BASE_URL", "http://127.0.0.1:18081")
STATE = os.environ.get("TOKITO_STAGING_SMOKE_STATE", "/opt/tokito-staging/smoke-state.json")
PDF = b"%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\n%%EOF\n"


def request(method, path, body=None, token=None, headers=None):
    request_headers = dict(headers or {})
    data = body
    if isinstance(body, (dict, list)):
        data = json.dumps(body).encode()
        request_headers["Content-Type"] = "application/json"
    if token:
        request_headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(
        BASE + path, data=data, headers=request_headers, method=method
    )
    try:
        with urllib.request.urlopen(req, timeout=10) as response:
            return response.status, response.headers, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read()


def token(secret, subject):
    encode = lambda value: base64.urlsafe_b64encode(value).rstrip(b"=")
    now = int(time.time())
    header = encode(b'{"alg":"HS256","typ":"JWT"}')
    payload = encode(
        json.dumps(
            {"sub": subject, "plan": "free", "iat": now, "exp": now + 300},
            separators=(",", ":"),
        ).encode()
    )
    signing = header + b"." + payload
    signature = encode(hmac.new(secret.encode(), signing, hashlib.sha256).digest())
    return (signing + b"." + signature).decode()


def multipart(boundary):
    fields = {
        "project_id": "staging-project",
        "design_id": "staging-design",
        "manufacturer": "Tokito Staging",
        "mpn": "ORCHESTRATION-FIXTURE",
        "package": "TEST-2",
        "datasheet_url": "https://staging.invalid/orchestration-fixture.pdf",
    }
    chunks = []
    for name, value in fields.items():
        chunks.append(
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n".encode()
        )
    chunks.append(
        f"--{boundary}\r\nContent-Disposition: form-data; name=\"datasheet\"; filename=\"fixture.pdf\"\r\nContent-Type: application/pdf\r\n\r\n".encode()
        + PDF
        + b"\r\n"
    )
    chunks.append(f"--{boundary}--\r\n".encode())
    return b"".join(chunks)


def assert_projection(bearer, job_id, status):
    code, _, body = request(
        "GET", "/v1/companion/bootstrap?project_id=staging-project", token=bearer
    )
    assert code == 200
    bootstrap = json.loads(body)
    resources = [item for item in bootstrap["resources"] if item["resource"] == "dsvire_jobs"]
    assert len(resources) == 1
    assert resources[0]["payload"]["jobs"][job_id]["status"] == status


def initial():
    subject = f"staging-smoke-{secrets.token_hex(8)}@tokito.dev"
    bearer = token(os.environ["TOKITO_AI_JWT_SECRET"], subject)
    code, _, health = request("GET", "/v1/health")
    assert code == 200 and b'"status":"ok"' in health
    unauth, _, body = request(
        "POST", "/v1/chat/completions", {"model": "grok", "messages": []}
    )
    assert unauth == 401 and b'"code":"unauthorized"' in body
    dsvire, _, dsvire_body = request("GET", "/v1/dsvire/health")
    assert dsvire == 200
    dsvire_health = json.loads(dsvire_body)
    assert dsvire_health["ready"] and dsvire_health["worker_ready"]
    companion, _, _ = request("GET", "/v1/companion/projects", token=bearer)
    assert companion == 200

    if os.environ.get("TOKITO_STAGING_SKIP_RATE_LIMIT") != "1":
        first, _, _ = request(
            "POST", "/v1/chat/completions", {"model": "grok", "messages": [], "max_tokens": 1}, bearer
        )
        second, headers, body = request(
            "POST", "/v1/chat/completions", {"model": "grok", "messages": [], "max_tokens": 1}, bearer
        )
        assert first not in (401, 429)
        assert second == 429 and headers.get("Retry-After")
        assert b'"code":"rate_limited"' in body

    boundary = "tokito-" + secrets.token_hex(8)
    idempotency = "staging-" + secrets.token_hex(12)
    upload, _, body = request(
        "POST",
        "/v1/dsvire/jobs",
        multipart(boundary),
        bearer,
        {"Content-Type": f"multipart/form-data; boundary={boundary}", "Idempotency-Key": idempotency},
    )
    assert upload == 201, body
    job = json.loads(body)
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        code, _, body = request("GET", f"/v1/dsvire/jobs/{job['id']}", token=bearer)
        assert code == 200
        job = json.loads(body)
        if job["status"] in ("succeeded", "abstained", "failed", "cancelled"):
            break
        time.sleep(0.2)
    assert job["status"] == "succeeded", job
    assert job["revision_id"] and not job["source_retained"]
    assert_projection(bearer, job["id"], "succeeded")
    generated, _, revision = request(
        "GET", f"/v1/generated/{job['revision_id']}", token=bearer
    )
    assert generated == 200
    revision = json.loads(revision)
    assert revision["status"] == "published" and revision["pin_count"] == 2
    with open(STATE + ".tmp", "w", encoding="utf-8") as handle:
        json.dump(
            {"subject": subject, "job_id": job["id"], "revision_id": job["revision_id"], "idempotency": idempotency},
            handle,
        )
        handle.flush()
        os.fsync(handle.fileno())
    os.replace(STATE + ".tmp", STATE)
    os.chmod(STATE, 0o600)
    print("initial: auth/worker/upload/publication/Companion passed")


def reconcile():
    with open(STATE, encoding="utf-8") as handle:
        state = json.load(handle)
    bearer = token(os.environ["TOKITO_AI_JWT_SECRET"], state["subject"])
    health, _, body = request("GET", "/v1/dsvire/health")
    assert health == 200 and json.loads(body)["worker_ready"]
    code, _, body = request("GET", f"/v1/dsvire/jobs/{state['job_id']}", token=bearer)
    assert code == 200
    job = json.loads(body)
    assert job["status"] == "succeeded" and job["revision_id"] == state["revision_id"]
    assert_projection(bearer, state["job_id"], "succeeded")
    boundary = "tokito-replay"
    replay, _, body = request(
        "POST",
        "/v1/dsvire/jobs",
        multipart(boundary),
        bearer,
        {"Content-Type": f"multipart/form-data; boundary={boundary}", "Idempotency-Key": state["idempotency"]},
    )
    assert replay == 200, body
    assert json.loads(body)["id"] == state["job_id"]
    if os.environ.get("TOKITO_STAGING_KEEP_STATE") != "1":
        os.remove(STATE)
    print("reconcile: restart/job/revision/Companion/idempotency passed")


if __name__ == "__main__":
    {"initial": initial, "reconcile": reconcile}[sys.argv[1]]()
