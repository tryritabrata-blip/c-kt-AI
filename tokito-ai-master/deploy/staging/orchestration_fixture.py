"""Private staging-only DS-ViRe and Messages fixture.

This proves Cloud orchestration mechanics without pretending deterministic test
evidence is a calibrated retrieval result. It is reachable only on the isolated
Compose network and requires the staging service bearer on evidence requests.
"""

import hashlib
import json
import os
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

REGIONS = ("r_pinout_01", "r_pin_table_01", "r_package_01")
CROP = b"tokito-staging-orchestration-fixture"
CROP_SHA = "sha256:" + hashlib.sha256(CROP).hexdigest()
READING = {
    "abstained": False,
    "abstain_reasons": [],
    "reference_prefix": "U",
    "description": "Staging orchestration fixture",
    "keywords": "staging fixture",
    "pins": [
        {
            "number": "1",
            "name": "VIN",
            "electrical": "power_in",
            "style": "line",
            "group": "power",
            "unit": 1,
            "hidden": False,
            "confidence": 0.99,
            "evidence_region_ids": ["r_pinout_01", "r_pin_table_01"],
        },
        {
            "number": "2",
            "name": "GND",
            "electrical": "power_in",
            "style": "line",
            "group": "power",
            "unit": 1,
            "hidden": False,
            "confidence": 0.99,
            "evidence_region_ids": ["r_pinout_01", "r_pin_table_01"],
        },
    ],
}


def region(region_id, kind):
    return {
        "region_id": region_id,
        "type": kind,
        "page": 1,
        "bbox_norm": [0.1, 0.1, 0.9, 0.9],
        "crop_uri": f"dsvire://fixture/staging-fixture/{region_id}.webp",
        "content_hash": CROP_SHA,
        "verification": {
            "method": "evidence_gated_visual",
            "policy_version": "staging.orchestration-fixture@1",
            "outcome": "accepted",
            "score": 1.0,
            "score_semantics": "calibrated_probability",
        },
        "caption": "Deterministic staging fixture; not retrieval evidence",
    }


class Handler(BaseHTTPRequestHandler):
    server_version = "TokitoStagingFixture/1"

    def log_message(self, fmt, *args):
        return

    def reply(self, status, body):
        encoded = json.dumps(body, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_GET(self):
        if self.path == "/health":
            self.reply(200, {"status": "ok", "fixture": "orchestration-only"})
        else:
            self.reply(404, {"status": "not_found"})

    def do_POST(self):
        parsed = urlparse(self.path)
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        if parsed.path == "/v1/messages":
            if self.headers.get("x-api-key") != os.environ["FIXTURE_MODEL_KEY"]:
                self.reply(401, {"error": "unauthorized"})
                return
            request = json.loads(body)
            content = request["messages"][0]["content"]
            if not any(block.get("type") == "image" for block in content):
                self.reply(422, {"error": "image_required"})
                return
            time.sleep(int(os.environ.get("FIXTURE_DELAY_MS", "0")) / 1_000)
            self.reply(
                200,
                {
                    "content": [{"type": "text", "text": json.dumps(READING)}],
                    "stop_reason": "end_turn",
                    "usage": {"output_tokens": 128},
                },
            )
            return
        if parsed.path != "/v1/evidence/symbol":
            self.reply(404, {"status": "not_found"})
            return
        if self.headers.get("Authorization") != "Bearer " + os.environ["DSVIRE_SERVICE_TOKEN"]:
            self.reply(401, {"status": "unauthorized"})
            return
        time.sleep(int(os.environ.get("FIXTURE_DELAY_MS", "0")) / 1_000)
        query = parse_qs(parsed.query)
        expected = {
            "manufacturer": "Tokito Staging",
            "mpn": "ORCHESTRATION-FIXTURE",
            "package": "TEST-2",
        }
        if any(query.get(key) != [value] for key, value in expected.items()):
            self.reply(422, {"status": "identity_mismatch"})
            return
        digest = hashlib.sha256(body).hexdigest()
        crop_dir = "/data/dsvire/staging-fixture"
        os.makedirs(crop_dir, exist_ok=True)
        for region_id in REGIONS:
            path = f"{crop_dir}/{region_id}.webp"
            with open(path + ".tmp", "wb") as handle:
                handle.write(CROP)
                handle.flush()
                os.fsync(handle.fileno())
            os.replace(path + ".tmp", path)
        self.reply(
            200,
            {
                "schema_version": "dsvire.symbol-evidence.v2",
                "datasheet": {
                    "id": "staging-orchestration-fixture",
                    "content_sha256": digest,
                    **expected,
                },
                "identity_verification": {
                    "method": "exact_text_orderable_part",
                    "policy_version": "staging.orchestration-fixture@1",
                    "outcome": "accepted",
                    "manufacturer_observed": True,
                    "exact_mpn_observed": True,
                    "package_associated": True,
                    "evidence_region_ids": ["r_package_01"],
                },
                "regions": [
                    region("r_pinout_01", "pinout"),
                    region("r_pin_table_01", "table"),
                    region("r_package_01", "package"),
                ],
                "retrieval": {
                    "index_version": "staging-orchestration-fixture@1",
                    "model_ids": ["deterministic-fixture"],
                    "query_ids": ["pinout", "pin-table", "package"],
                },
            },
        )


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8090), Handler).serve_forever()
