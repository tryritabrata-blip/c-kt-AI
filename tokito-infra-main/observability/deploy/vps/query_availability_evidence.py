#!/usr/bin/env python3
"""Export a bounded authenticated-query availability evidence window."""

from __future__ import annotations

import argparse
import datetime as dt
import json
import urllib.parse
import urllib.request
from pathlib import Path

SCHEMA = "tokito.dsvire-query-availability-evidence.v1"


def query(base: str, expression: str, at: dt.datetime) -> float:
    values = urllib.parse.urlencode({"query": expression, "time": at.timestamp()})
    with urllib.request.urlopen(f"{base}/api/v1/query?{values}", timeout=15) as response:
        payload = json.load(response)
    results = payload.get("data", {}).get("result", [])
    if payload.get("status") != "success" or len(results) != 1:
        raise ValueError(f"query did not return exactly one series: {expression}")
    return float(results[0]["value"][1])


def collect(base: str, hours: int, interval: int, output: Path, now: dt.datetime | None = None) -> dict:
    observed_at = now or dt.datetime.now(dt.timezone.utc)
    window = f"{hours}h"
    selector = 'job="tokito-dsvire-query-canary"'
    total = query(base, f"sum(increase(dsvire_query_canary_probes_total[{window}]))", observed_at)
    success = query(base, f'sum(increase(dsvire_query_canary_probes_total{{outcome="success"}}[{window}]))', observed_at)
    resets = query(base, f"sum(resets(dsvire_query_canary_probes_total[{window}]))", observed_at)
    p95 = query(base, f'histogram_quantile(0.95, sum by (le) (increase(dsvire_query_canary_duration_seconds_bucket[{window}])))', observed_at)
    expected = hours * 3600 / interval
    coverage = total / expected
    if coverage < 0.99:
        raise ValueError(f"incomplete observation window: coverage={coverage:.6f}")
    if total <= 0 or success > total:
        raise ValueError("query probe counters are inconsistent")
    result = {
        "schema_version": SCHEMA,
        "observed_at": observed_at.isoformat().replace("+00:00", "Z"),
        "window_hours": hours,
        "probe_interval_seconds": interval,
        "scope": "authenticated production DS-ViRe query API with exact synthetic response/provenance assertion; not cycle-v4 retrieval quality or publication authorization",
        "expected_probes": round(expected),
        "observed_probes": round(total),
        "sample_coverage_ratio": round(coverage, 9),
        "successful_probes": round(success),
        "failed_probes": round(total - success),
        "availability_ratio": round(success / total, 9),
        "objective_ratio": 0.995,
        "objective_pass": success / total >= 0.995,
        "latency_p95_seconds": round(p95, 6),
        "counter_resets": round(resets),
        "limitations": [
            "the synthetic pack validates service availability and retrieval semantics, not vendor-corpus quality",
            "the canary has no catalog publication capability",
            "a representative evidence duration must be selected before interpreting the objective",
        ],
    }
    output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return result


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--prometheus", default="http://127.0.0.1:19090")
    parser.add_argument("--hours", type=int, required=True)
    parser.add_argument("--interval-seconds", type=int, default=60)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not 1 <= args.hours <= 360 or not 15 <= args.interval_seconds <= 3600:
        raise SystemExit("hours or interval is outside its bounded range")
    print(json.dumps(collect(args.prometheus, args.hours, args.interval_seconds, args.output), sort_keys=True))


if __name__ == "__main__":
    main()
