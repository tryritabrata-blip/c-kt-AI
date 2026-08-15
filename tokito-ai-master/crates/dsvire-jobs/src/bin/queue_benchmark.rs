use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::time::Instant;
use tokito_ai_dsvire_jobs::{
    EnqueueOutcome, JobStore, NewJob, OwnerQuota, StoreError, TerminalOutcome,
};

const ATTEMPTS: usize = 512;
const QUOTA: i64 = 256;
const ADMISSION_THREADS: usize = 16;
const WORKERS: usize = 8;
const REPLAYS: usize = 64;

#[derive(Serialize)]
struct Latency {
    p50_us: u64,
    p95_us: u64,
    p99_us: u64,
    max_us: u64,
}

#[derive(Serialize)]
struct Report {
    schema_version: &'static str,
    ok: bool,
    source_commit: String,
    environment: BTreeMap<&'static str, String>,
    workload: BTreeMap<&'static str, usize>,
    admitted: usize,
    quota_rejected: usize,
    idempotent_replays: usize,
    unique_leases: usize,
    duplicate_leases: usize,
    completions: usize,
    errors: Vec<String>,
    admission_latency: Latency,
    lease_completion_latency: Latency,
    elapsed_ms: u64,
    throughput_jobs_per_second: f64,
    final_queue: QueueSnapshotReport,
}

#[derive(Serialize)]
struct QueueSnapshotReport {
    queued: i64,
    running: i64,
    succeeded: i64,
    failed: i64,
}

fn job(index: usize) -> NewJob {
    NewJob {
        id: format!("benchmark-job-{index:06}"),
        trace: tokito_ai_dsvire_jobs::TraceContext::generate(),
        owner_email: "benchmark@example.invalid".into(),
        project_id: "benchmark-project".into(),
        design_id: "benchmark-design".into(),
        manufacturer: "Benchmark".into(),
        mpn: format!("PART-{index:06}"),
        package: "QFN-32".into(),
        datasheet_url: None,
        source_sha256: format!("{index:064x}"),
        source_bytes: 1_024,
        blob_path: format!("benchmark/{index:06}.pdf"),
        idempotency_key: format!("benchmark-request-{index:06}"),
        max_attempts: 3,
        now: 1_800_000_000,
    }
}

fn percentile(mut values: Vec<u64>) -> Latency {
    values.sort_unstable();
    let pick = |percent: usize| values[(values.len() - 1) * percent / 100];
    Latency {
        p50_us: pick(50),
        p95_us: pick(95),
        p99_us: pick(99),
        max_us: *values.last().unwrap_or(&0),
    }
}

fn bounded_error(errors: &Arc<Mutex<Vec<String>>>, value: impl ToString) {
    let mut errors = errors.lock().unwrap();
    if errors.len() < 20 {
        errors.push(value.to_string().chars().take(240).collect());
    }
}

fn run(path: &Path, source_commit: String) -> Report {
    let started = Instant::now();
    JobStore::open(path).expect("initialize benchmark database");
    let accepted = Arc::new(Mutex::new(Vec::new()));
    let quota_rejected = Arc::new(Mutex::new(0_usize));
    let admission_latencies = Arc::new(Mutex::new(Vec::new()));
    let errors = Arc::new(Mutex::new(Vec::new()));
    let barrier = Arc::new(Barrier::new(ADMISSION_THREADS));
    let admission_stores = (0..ADMISSION_THREADS)
        .map(|_| JobStore::open(path).expect("open independent admission store"))
        .collect::<Vec<_>>();
    let mut threads = Vec::new();
    for (worker, store) in admission_stores.into_iter().enumerate() {
        let accepted = Arc::clone(&accepted);
        let rejected = Arc::clone(&quota_rejected);
        let latencies = Arc::clone(&admission_latencies);
        let errors = Arc::clone(&errors);
        let barrier = Arc::clone(&barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            for index in (worker..ATTEMPTS).step_by(ADMISSION_THREADS) {
                let began = Instant::now();
                let outcome = store.enqueue_with_quota(
                    &job(index),
                    OwnerQuota {
                        max_active_jobs: QUOTA,
                        max_retained_bytes: QUOTA * 1_024,
                    },
                );
                latencies
                    .lock()
                    .unwrap()
                    .push(began.elapsed().as_micros() as u64);
                match outcome {
                    Ok(EnqueueOutcome::Created(value)) => accepted.lock().unwrap().push(value.id),
                    Err(StoreError::QuotaExceeded(_)) => *rejected.lock().unwrap() += 1,
                    other => bounded_error(&errors, format!("admission: {other:?}")),
                }
            }
        }));
    }
    for thread in threads {
        thread.join().expect("admission thread panicked");
    }

    let accepted_ids = accepted.lock().unwrap().clone();
    let replays = Arc::new(Mutex::new(0_usize));
    let replay_stores = (0..WORKERS)
        .map(|_| JobStore::open(path).expect("open replay store"))
        .collect::<Vec<_>>();
    let replay_barrier = Arc::new(Barrier::new(WORKERS));
    let mut threads = Vec::new();
    for (worker, store) in replay_stores.into_iter().enumerate() {
        let errors = Arc::clone(&errors);
        let replays = Arc::clone(&replays);
        let accepted_ids = accepted_ids.clone();
        let barrier = Arc::clone(&replay_barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            for index in (worker..REPLAYS).step_by(WORKERS) {
                let original = accepted_ids[index % accepted_ids.len()]
                    .trim_start_matches("benchmark-job-")
                    .parse::<usize>()
                    .unwrap();
                match store.enqueue_with_quota(
                    &job(original),
                    OwnerQuota {
                        max_active_jobs: QUOTA,
                        max_retained_bytes: QUOTA * 1_024,
                    },
                ) {
                    Ok(EnqueueOutcome::Existing(_)) => *replays.lock().unwrap() += 1,
                    other => bounded_error(&errors, format!("replay: {other:?}")),
                }
            }
        }));
    }
    for thread in threads {
        thread.join().expect("replay thread panicked");
    }

    let claims = Arc::new(Mutex::new(HashSet::new()));
    let duplicate_leases = Arc::new(Mutex::new(0_usize));
    let completions = Arc::new(Mutex::new(0_usize));
    let lease_latencies = Arc::new(Mutex::new(Vec::new()));
    let worker_stores = (0..WORKERS)
        .map(|_| JobStore::open(path).expect("open independent worker store"))
        .collect::<Vec<_>>();
    let worker_barrier = Arc::new(Barrier::new(WORKERS));
    let mut threads = Vec::new();
    for (worker, store) in worker_stores.into_iter().enumerate() {
        let claims = Arc::clone(&claims);
        let duplicates = Arc::clone(&duplicate_leases);
        let completions = Arc::clone(&completions);
        let latencies = Arc::clone(&lease_latencies);
        let errors = Arc::clone(&errors);
        let barrier = Arc::clone(&worker_barrier);
        threads.push(std::thread::spawn(move || {
            barrier.wait();
            loop {
                let token = format!(
                    "benchmark-token-{worker}-{n:06}",
                    n = *completions.lock().unwrap()
                );
                let began = Instant::now();
                match store.lease_next(&format!("worker-{worker}"), &token, 1_800_000_001, 30) {
                    Ok(Some(lease)) => {
                        if !claims.lock().unwrap().insert(lease.job.id.clone()) {
                            *duplicates.lock().unwrap() += 1;
                        }
                        match store.complete(
                            &lease.job.id,
                            &token,
                            1_800_000_002,
                            TerminalOutcome::Succeeded {
                                evidence_json: "{}".into(),
                                revision_id: format!("benchmark-revision-{}", lease.job.id),
                            },
                        ) {
                            Ok(_) => *completions.lock().unwrap() += 1,
                            Err(error) => bounded_error(&errors, format!("completion: {error}")),
                        }
                        latencies
                            .lock()
                            .unwrap()
                            .push(began.elapsed().as_micros() as u64);
                    }
                    Ok(None) => break,
                    Err(error) => {
                        bounded_error(&errors, format!("lease: {error}"));
                        break;
                    }
                }
            }
        }));
    }
    for thread in threads {
        thread.join().expect("worker thread panicked");
    }

    let snapshot = JobStore::open(path).unwrap().queue_snapshot().unwrap();
    let admitted = accepted_ids.len();
    let rejected = *quota_rejected.lock().unwrap();
    let replay_count = *replays.lock().unwrap();
    let unique_leases = claims.lock().unwrap().len();
    let duplicate_count = *duplicate_leases.lock().unwrap();
    let completion_count = *completions.lock().unwrap();
    let admission_latency = percentile(admission_latencies.lock().unwrap().clone());
    let lease_completion_latency = percentile(lease_latencies.lock().unwrap().clone());
    let elapsed = started.elapsed();
    let collected_errors = errors.lock().unwrap().clone();
    let ok = admitted == QUOTA as usize
        && admitted + rejected == ATTEMPTS
        && replay_count == REPLAYS
        && unique_leases == admitted
        && duplicate_count == 0
        && completion_count == admitted
        && snapshot.queued == 0
        && snapshot.running == 0
        && snapshot.succeeded == admitted as i64
        && collected_errors.is_empty();
    Report {
        schema_version: "tokito.dsvire-queue-benchmark.v1",
        ok,
        source_commit,
        environment: BTreeMap::from([
            ("arch", std::env::consts::ARCH.into()),
            ("os", std::env::consts::OS.into()),
            ("sqlite", rusqlite::version().into()),
        ]),
        workload: BTreeMap::from([
            ("admission_attempts", ATTEMPTS),
            ("admission_threads", ADMISSION_THREADS),
            ("active_job_quota", QUOTA as usize),
            ("idempotent_replays", REPLAYS),
            ("workers", WORKERS),
        ]),
        admitted,
        quota_rejected: rejected,
        idempotent_replays: replay_count,
        unique_leases,
        duplicate_leases: duplicate_count,
        completions: completion_count,
        errors: collected_errors,
        admission_latency,
        lease_completion_latency,
        elapsed_ms: elapsed.as_millis() as u64,
        throughput_jobs_per_second: completion_count as f64 / elapsed.as_secs_f64(),
        final_queue: QueueSnapshotReport {
            queued: snapshot.queued,
            running: snapshot.running,
            succeeded: snapshot.succeeded,
            failed: snapshot.failed,
        },
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut output = None::<PathBuf>;
    let mut source_commit = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--json-out" => output = args.next().map(PathBuf::from),
            "--source-commit" => source_commit = args.next(),
            _ => panic!("unknown argument: {argument}"),
        }
    }
    let output = output.expect("--json-out is required");
    let database = output.with_extension("sqlite3");
    let _ = std::fs::remove_file(&database);
    let report = run(
        &database,
        source_commit.expect("--source-commit is required"),
    );
    std::fs::write(&output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    std::fs::remove_file(&database).expect("remove benchmark database");
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    assert!(report.ok, "queue benchmark invariants failed");
}
