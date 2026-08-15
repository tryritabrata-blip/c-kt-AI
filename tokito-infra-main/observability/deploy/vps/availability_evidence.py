#!/usr/bin/env python3
"""Export bounded, source-free production service-boundary availability evidence."""

import argparse
import datetime as dt
import json
import math
import urllib.parse
import urllib.request
from pathlib import Path

SCHEMA = "tokito.dsvire-service-availability-evidence.v1"


def query(base, expression, at):
    values = urllib.parse.urlencode({"query": expression, "time": at})
    with urllib.request.urlopen(f"{base}/api/v1/query?{values}", timeout=15) as response:
        payload = json.load(response)
    if payload.get("status") != "success" or len(payload["data"]["result"]) != 1:
        raise ValueError(f"query did not return exactly one series: {expression}")
    return float(payload["data"]["result"][0]["value"][1])


def collect(base, hours, scrape_seconds, output, now=None):
    if not 1 <= hours <= 168 or scrape_seconds != 15:
        raise ValueError("hours must be 1..168 and scrape interval must match production 15s")
    observed_at = now or dt.datetime.now(dt.timezone.utc)
    at = observed_at.timestamp()
    window = f"{hours}h"
    selector = 'job="tokito-cloud-dsvire"'
    values = {
        "scrape_availability_ratio": query(base, f"avg_over_time(up{{{selector}}}[{window}])", at),
        "observed_scrapes": query(base, f"count_over_time(up{{{selector}}}[{window}])", at),
        "worker_ready_ratio": query(base, f"avg_over_time(tokito_dsvire_worker_ready[{window}])", at),
        "worker_error_sample_sum": query(base, f"sum_over_time(tokito_dsvire_worker_error[{window}])", at),
        "attempt_counter_resets": query(base, f'resets(tokito_dsvire_worker_events_total{{event="attempts"}}[{window}])', at),
        "last_offsite_backup_timestamp": query(base, "max(tokito_cloud_backup_last_offsite_success_timestamp_seconds)", at),
    }
    expected = hours * 3600 // scrape_seconds
    coverage = values["observed_scrapes"] / expected
    for name, value in values.items():
        if not math.isfinite(value) or value < 0:
            raise ValueError(f"invalid Prometheus value for {name}")
    if coverage < 0.99:
        raise ValueError(f"incomplete observation window: {coverage:.3%} sample coverage")
    unavailable_scrapes = round(values["observed_scrapes"] * (1 - values["scrape_availability_ratio"]))
    backup_age_seconds = round(at - values["last_offsite_backup_timestamp"])
    if backup_age_seconds < 0:
        raise ValueError("off-site backup timestamp is in the future")
    evidence = {
        "schema_version": SCHEMA,
        "source_free": True,
        "scope": "private DS-ViRe orchestration metrics-target availability; not the Technical Bible MaxSim query API SLO, retrieval quality, or end-user request success",
        "observed_at": observed_at.isoformat().replace("+00:00", "Z"),
        "window_hours": hours,
        "scrape_interval_seconds": scrape_seconds,
        "expected_scrapes": expected,
        "observed_scrapes": int(values["observed_scrapes"]),
        "sample_coverage_ratio": round(coverage, 9),
        "scrape_availability_ratio": round(values["scrape_availability_ratio"], 9),
        "unavailable_scrapes": unavailable_scrapes,
        "estimated_unavailable_seconds": unavailable_scrapes * scrape_seconds,
        "worker_ready_ratio": round(values["worker_ready_ratio"], 9),
        "worker_error_sample_sum": int(values["worker_error_sample_sum"]),
        "attempt_counter_resets": int(values["attempt_counter_resets"]),
        "last_offsite_backup_at": dt.datetime.fromtimestamp(
            values["last_offsite_backup_timestamp"], dt.timezone.utc
        ).isoformat().replace("+00:00", "Z"),
        "last_offsite_backup_age_seconds": backup_age_seconds,
        "limitations": [
            "Prometheus up proves scrape success, not query correctness or client-perceived availability",
            "worker readiness includes intentional administrative states and deploy transitions",
            "the window is operational evidence only and cannot authorize a release SLO claim",
        ],
    }
    output.write_text(json.dumps(evidence, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return evidence


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--prometheus", default="http://127.0.0.1:19090")
    parser.add_argument("--hours", type=int, default=24)
    parser.add_argument("--scrape-seconds", type=int, default=15)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(collect(args.prometheus, args.hours, args.scrape_seconds, args.output), sort_keys=True))


if __name__ == "__main__":
    main()
