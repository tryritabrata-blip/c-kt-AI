"""Aggregate bounded staging load rounds and resource samples."""

import csv
import json
import os
import re
import statistics
import sys

ROUNDS = 4


def percentile(values, fraction):
    ordered = sorted(values)
    index = max(0, min(len(ordered) - 1, round((len(ordered) - 1) * fraction)))
    return round(ordered[index], 3)


def parse_bytes(value):
    match = re.fullmatch(r"([0-9]+(?:\.[0-9]+)?)([A-Za-z]+)", value.strip())
    assert match, f"invalid Docker memory value: {value!r}"
    number, unit = match.groups()
    factors = {
        "B": 1,
        "kB": 1_000,
        "KiB": 1_024,
        "MB": 1_000_000,
        "MiB": 1_048_576,
        "GB": 1_000_000_000,
        "GiB": 1_073_741_824,
    }
    return float(number) * factors[unit]


def aggregate(directory, resource_path, output_path):
    rounds = []
    for index in range(1, ROUNDS + 1):
        with open(os.path.join(directory, f"round-{index}.json"), encoding="utf-8") as handle:
            result = json.load(handle)
        assert result["schema_version"] == "tokito.staging-load.v1"
        assert result["source_free"] and result["all_succeeded"]
        assert result["admitted"] == 20 and result["quota_rejected"] == 12
        assert result["source_blobs_released"] == 20
        assert result["worker_active_jobs_final"] == 0
        assert not result["worker_has_error_final"]
        assert result["missing_referenced_blobs_final"] == 0
        rounds.append(result)

    memory = []
    pids = []
    cpu = []
    with open(resource_path, newline="", encoding="utf-8") as handle:
        for row in csv.DictReader(handle):
            cpu.append(float(row["cpu_percent"].removesuffix("%")))
            memory.append(parse_bytes(row["memory_usage"].split("/")[0]))
            pids.append(int(row["pids"]))
    assert len(memory) >= 10, "insufficient resource samples"
    evidence = {
        "schema_version": "tokito.staging-soak.v1",
        "source_free": True,
        "scope": "bounded synthetic staging reliability; not vendor/provider capacity, availability, retrieval quality, production enablement, or Technical Bible query SLO evidence",
        "rounds": ROUNDS,
        "attempted": sum(item["attempted"] for item in rounds),
        "admitted": sum(item["admitted"] for item in rounds),
        "quota_rejected": sum(item["quota_rejected"] for item in rounds),
        "cloud_restarts": sum(item["cloud_restarts"] for item in rounds),
        "all_succeeded": True,
        "source_blobs_released": sum(item["source_blobs_released"] for item in rounds),
        "cross_tenant_reads_denied": sum(item["cross_tenant_reads_denied"] for item in rounds),
        "idempotent_replays": sum(item["idempotent_replays"] for item in rounds),
        "round_completion_p95_seconds": [item["completion_latency_seconds"]["p95"] for item in rounds],
        "round_wall_seconds": [item["wall_seconds"] for item in rounds],
        "resource_samples": len(memory),
        "cloud_cpu_percent": {"median": round(statistics.median(cpu), 3), "p95": percentile(cpu, 0.95), "max": round(max(cpu), 3)},
        "cloud_memory_bytes": {"median": round(statistics.median(memory)), "p95": round(percentile(memory, 0.95)), "max": round(max(memory))},
        "cloud_pids": {"median": round(statistics.median(pids)), "p95": round(percentile(pids, 0.95)), "max": max(pids)},
        "final_active_jobs": 0,
        "final_worker_has_error": False,
        "final_missing_referenced_blobs": 0,
    }
    with open(output_path, "w", encoding="utf-8") as handle:
        json.dump(evidence, handle, indent=2, sort_keys=True)
        handle.write("\n")
    print(json.dumps(evidence, sort_keys=True))


if __name__ == "__main__":
    aggregate(sys.argv[1], sys.argv[2], sys.argv[3])
