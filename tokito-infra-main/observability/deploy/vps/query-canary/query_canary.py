#!/usr/bin/env python3
"""Authenticated semantic query canary with bounded, source-free metrics."""

from __future__ import annotations

import http.server
import json
import os
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

OUTCOMES = ("success", "auth", "rejected", "server", "timeout", "transport", "response")
BUCKETS = (0.1, 0.25, 0.5, 0.8, 1.5, 3.0, 5.0, 10.0)
EXPECTED_REGION = "canary/expected-pinout"
EXPECTED_CONTENT = "4" * 64


class Canary:
    def __init__(self) -> None:
        self.url = os.environ.get("DSVIRE_QUERY_URL", "http://dsvire:8081/v1/query")
        self.interval = max(15, int(os.environ.get("CANARY_INTERVAL_SECONDS", "60")))
        self.timeout = max(1, min(30, int(os.environ.get("CANARY_TIMEOUT_SECONDS", "10"))))
        self.token = Path("/run/secrets/dsvire-service-token").read_text().strip()
        self.request = json.loads(Path("/etc/tokito-query-canary/request.json").read_text())
        if len(self.token) < 32 or self.request.get("pack_sha256") != "c7f4a3125340a82c1519b71f92def1019cc80c8f0d5ebad44f7d80686c9fbd3d":
            raise ValueError("canary configuration is invalid")
        self.lock = threading.Lock()
        self.counts = {name: 0 for name in OUTCOMES}
        self.bucket_counts = {limit: 0 for limit in BUCKETS}
        self.duration_sum = 0.0
        self.duration_count = 0
        self.last_success = 0
        self.last_timestamp = 0.0
        self.last_duration = 0.0

    def _classify(self, status: int, value: Any) -> str:
        if status in (401, 403):
            return "auth"
        if status == 422:
            return "rejected"
        if status >= 500:
            return "server"
        if status != 200 or not isinstance(value, dict):
            return "response"
        hits = value.get("hits")
        if (
            value.get("schema_version") != "dsvire.hybrid-query-result.v1"
            or value.get("pack_sha256") != self.request["pack_sha256"]
            or not isinstance(hits, list)
            or len(hits) != 1
            or hits[0].get("region_id") != EXPECTED_REGION
            or hits[0].get("content_sha256") != EXPECTED_CONTENT
        ):
            return "response"
        return "success"

    def probe(self) -> str:
        started = time.monotonic()
        outcome = "transport"
        try:
            request = urllib.request.Request(
                self.url,
                json.dumps(self.request, separators=(",", ":")).encode(),
                {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"},
                method="POST",
            )
            try:
                with urllib.request.urlopen(request, timeout=self.timeout) as response:
                    status = response.status
                    value = json.loads(response.read(1_048_577))
            except urllib.error.HTTPError as exc:
                status, value = exc.code, None
            outcome = self._classify(status, value)
        except TimeoutError:
            outcome = "timeout"
        except (OSError, urllib.error.URLError):
            outcome = "transport"
        except (UnicodeError, json.JSONDecodeError, ValueError):
            outcome = "response"
        duration = time.monotonic() - started
        with self.lock:
            self.counts[outcome] += 1
            for limit in BUCKETS:
                if duration <= limit:
                    self.bucket_counts[limit] += 1
            self.duration_sum += duration
            self.duration_count += 1
            self.last_success = int(outcome == "success")
            self.last_timestamp = time.time()
            self.last_duration = duration
        return outcome

    def metrics(self) -> bytes:
        with self.lock:
            lines = [
                "# HELP dsvire_query_canary_probes_total Validated authenticated query probes.",
                "# TYPE dsvire_query_canary_probes_total counter",
            ]
            lines.extend(
                f'dsvire_query_canary_probes_total{{outcome="{name}"}} {self.counts[name]}'
                for name in OUTCOMES
            )
            lines += [
                "# HELP dsvire_query_canary_duration_seconds Probe duration after client admission.",
                "# TYPE dsvire_query_canary_duration_seconds histogram",
            ]
            lines.extend(
                f'dsvire_query_canary_duration_seconds_bucket{{le="{limit:g}"}} {self.bucket_counts[limit]}'
                for limit in BUCKETS
            )
            lines += [
                f'dsvire_query_canary_duration_seconds_bucket{{le="+Inf"}} {self.duration_count}',
                f"dsvire_query_canary_duration_seconds_sum {self.duration_sum:.9f}",
                f"dsvire_query_canary_duration_seconds_count {self.duration_count}",
                "# TYPE dsvire_query_canary_last_probe_success gauge",
                f"dsvire_query_canary_last_probe_success {self.last_success}",
                "# TYPE dsvire_query_canary_last_probe_timestamp_seconds gauge",
                f"dsvire_query_canary_last_probe_timestamp_seconds {self.last_timestamp:.3f}",
                "# TYPE dsvire_query_canary_last_probe_duration_seconds gauge",
                f"dsvire_query_canary_last_probe_duration_seconds {self.last_duration:.9f}",
                "",
            ]
        return "\n".join(lines).encode()

    def run(self) -> None:
        while True:
            time.sleep(self.interval)
            self.probe()


class MetricsHandler(http.server.BaseHTTPRequestHandler):
    canary: Canary

    def do_GET(self) -> None:
        if self.path not in ("/metrics", "/health"):
            self.send_error(404)
            return
        body = self.canary.metrics() if self.path == "/metrics" else b"ok\n"
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; version=0.0.4")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, _format: str, *_args: object) -> None:
        return


def main() -> None:
    canary = Canary()
    canary.probe()
    MetricsHandler.canary = canary
    threading.Thread(target=canary.run, daemon=True).start()
    server = http.server.ThreadingHTTPServer(("0.0.0.0", 9119), MetricsHandler)
    server.serve_forever()


if __name__ == "__main__":
    main()
