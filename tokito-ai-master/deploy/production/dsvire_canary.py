#!/usr/bin/env python3
"""Bounded provider-backed DS-ViRe production canary."""

import argparse, base64, hashlib, hmac, json, os, secrets, statistics, time
import urllib.error, urllib.request
from pathlib import Path

TERMINAL = {"succeeded", "abstained", "failed", "cancelled"}


def request(base, method, path, *, body=None, bearer=None, headers=None, timeout=30):
    values = dict(headers or {})
    if bearer:
        values["Authorization"] = f"Bearer {bearer}"
    call = urllib.request.Request(base + path, data=body, headers=values, method=method)
    try:
        with urllib.request.urlopen(call, timeout=timeout) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def token(secret, subject):
    encode = lambda value: base64.urlsafe_b64encode(value).rstrip(b"=")
    now = int(time.time())
    header = encode(b'{"alg":"HS256","typ":"JWT"}')
    payload = encode(json.dumps({"sub": subject, "plan": "free", "iat": now, "exp": now + 3600}, separators=(",", ":")).encode())
    signing = header + b"." + payload
    signature = encode(hmac.new(secret.encode(), signing, hashlib.sha256).digest())
    return (signing + b"." + signature).decode()


def multipart(case, payload):
    boundary = "tokito-production-canary-" + secrets.token_hex(8)
    fields = {"project_id": "production-canary", "design_id": f"canary-{case['id']}", "manufacturer": case["manufacturer"], "mpn": case["mpn"], "package": case["package"], "datasheet_url": case["url"]}
    chunks = []
    for name, value in fields.items():
        chunks.append(f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode())
    chunks.append(f'--{boundary}\r\nContent-Disposition: form-data; name="datasheet"; filename="canary.pdf"\r\nContent-Type: application/pdf\r\n\r\n'.encode() + payload + b"\r\n")
    chunks.append(f"--{boundary}--\r\n".encode())
    return boundary, b"".join(chunks)


def percentile(values, fraction):
    ordered = sorted(values)
    return round(ordered[min(len(ordered) - 1, max(0, int(len(ordered) * fraction + 0.999) - 1))], 3)


def validate_manifest(value):
    assert value["schema_version"] == "tokito.production-dsvire-canary-manifest.v1"
    registry = value["registry"]
    assert registry["repository"] == "TokitoAI/tokito-dsvire"
    assert len(registry["commit"]) == 40 and len(registry["sha256"]) == 64
    int(registry["commit"], 16)
    int(registry["sha256"], 16)
    cases = value["cases"]
    assert 2 <= len(cases) <= 8
    assert len({case["manufacturer"] for case in cases}) >= 2
    assert len({case["category"] for case in cases}) >= 2
    for case in cases:
        assert case["split"] == "development"
        assert case["previously_consumed"] is True
        assert case["registry_document_id"] == case["id"]
        assert case["url"].startswith("https://")
        assert len(case["sha256"]) == 64
        int(case["sha256"], 16)
    return cases


def verify_registry(manifest, registry_path):
    payload = registry_path.read_bytes()
    assert hashlib.sha256(payload).hexdigest() == manifest["registry"]["sha256"]
    documents = {item["id"]: item for item in json.loads(payload)["documents"]}
    for case in manifest["cases"]:
        document = documents[case["registry_document_id"]]
        assert document["split"] == "development"
        assert document["content_sha256"] == case["sha256"]
        assert document["source"]["url"] == case["url"]
        assert document["identity"] == {key: case[key] for key in ("manufacturer", "mpn", "package")}
        assert document["category"] == case["category"]


def download(case, root):
    path = root / f"{case['sha256']}.pdf"
    if path.exists() and hashlib.sha256(path.read_bytes()).hexdigest() == case["sha256"]:
        return path.read_bytes()
    call = urllib.request.Request(case["url"], headers={"User-Agent": "Tokito-DSVIRE-production-canary/1.0"})
    with urllib.request.urlopen(call, timeout=60) as response:
        assert response.headers.get_content_type() == "application/pdf"
        payload = response.read(100 * 1024 * 1024 + 1)
    assert len(payload) <= 100 * 1024 * 1024
    assert hashlib.sha256(payload).hexdigest() == case["sha256"]
    path.write_bytes(payload)
    os.chmod(path, 0o600)
    return payload


def run(args):
    manifest_bytes = args.manifest.read_bytes()
    manifest = json.loads(manifest_bytes)
    cases = validate_manifest(manifest)
    verify_registry(manifest, args.registry)
    args.cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    run_id = f"{int(time.time())}-{secrets.token_hex(4)}"
    bearer = token(os.environ["TOKITO_AI_JWT_SECRET"], f"production-canary-{run_id}@tokito.invalid")
    code, body = request(args.base, "GET", "/v1/dsvire/health")
    before = json.loads(body)
    assert code == 200 and before["ready"] and before["worker_ready"] and not before["worker_has_error"]
    results, started = [], time.monotonic()
    for case in cases:
        payload = download(case, args.cache)
        boundary, body = multipart(case, payload)
        item_started = time.monotonic()
        code, response = request(args.base, "POST", "/v1/dsvire/jobs", body=body, bearer=bearer, headers={"Content-Type": f"multipart/form-data; boundary={boundary}", "Idempotency-Key": f"production-canary-{run_id}-{case['sha256'][:16]}"}, timeout=90)
        assert code in (200, 201), (code, response[:512])
        job = json.loads(response)
        deadline = time.monotonic() + args.job_timeout
        while time.monotonic() < deadline:
            code, response = request(args.base, "GET", f"/v1/dsvire/jobs/{job['id']}", bearer=bearer)
            assert code == 200
            job = json.loads(response)
            if job["status"] in TERMINAL and not job["source_retained"]:
                break
            time.sleep(1)
        assert job["status"] in {"succeeded", "abstained"}, job
        assert not job["source_retained"] and job["source_sha256"] == case["sha256"]
        if job["status"] == "succeeded":
            assert job["revision_id"]
        else:
            assert job["error_code"] in {"evidence_policy_rejected", "extraction_abstained", "reconciliation_conflict", "retrieval_abstained", "extractor_refused"}
            assert not job["revision_id"]
        results.append({"case_id": case["id"], "manufacturer": case["manufacturer"], "category": case["category"], "source_sha256": case["sha256"], "source_bytes": job["source_bytes"], "status": job["status"], "stage": job["stage"], "attempt_count": job["attempt_count"], "published": bool(job["revision_id"]), "error_code": job["error_code"], "elapsed_seconds": round(time.monotonic() - item_started, 3)})
    code, body = request(args.base, "GET", "/v1/dsvire/health")
    after = json.loads(body)
    assert code == 200 and after["ready"] and after["worker_ready"] and after["active_jobs"] == 0
    assert after["missing_referenced_blobs"] == 0 and not after["worker_has_error"]
    elapsed = [item["elapsed_seconds"] for item in results]
    evidence = {"schema_version": "tokito.production-dsvire-canary-evidence.v1", "source_free": True, "scope": "provider-backed production indexing canary on previously consumed development sources; not retrieval quality, cycle-v4 evaluation, availability SLO, or publication authorization", "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "manifest_sha256": hashlib.sha256(manifest_bytes).hexdigest(), "cases": results, "totals": {"jobs": len(results), "succeeded": sum(x["status"] == "succeeded" for x in results), "abstained": sum(x["status"] == "abstained" for x in results), "published": sum(x["published"] for x in results), "wall_seconds": round(time.monotonic() - started, 3)}, "latency_seconds": {"median": round(statistics.median(elapsed), 3), "p95": percentile(elapsed, 0.95), "max": round(max(elapsed), 3)}, "final_health": {key: after[key] for key in ("ready", "worker_ready", "active_jobs", "missing_referenced_blobs", "worker_has_error")}}
    args.output.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(evidence, sort_keys=True))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--registry", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--base", default="http://127.0.0.1:8080")
    parser.add_argument("--job-timeout", type=int, default=900)
    args = parser.parse_args()
    assert 60 <= args.job_timeout <= 1800
    run(args)


if __name__ == "__main__":
    main()
