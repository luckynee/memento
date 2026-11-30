#!/usr/bin/env python3
import argparse
import concurrent.futures
import json
import os
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
RUNS_ROOT = Path.home() / ".e2e-runs"
DEFAULT_OUT = RUNS_ROOT / "pools"
DEFAULT_MEMENTOD = REPO / "target" / "release" / "mementod"
DEFAULT_FILLER_DIR = DEFAULT_OUT / "download"
POOL_PROJECT = "__e2e_pool_project__"
NEAR_MISS_SESSION_PREFIX = "pool-nearmiss-"
FILLER_SESSION_PREFIX = "pool-filler-"
DISTRACTOR_COUNT = 3000
FILLER_TEXT_LIMIT = 4000
FILLER_SECONDS_PER_TRAJECTORY = 20
FILLER_BASE_TIME = datetime(2026, 6, 1, tzinfo=timezone.utc)
NEAR_MISS_BASE_TIME = datetime(2026, 9, 1, tzinfo=timezone.utc)
BATCH_ITEMS = 100
INGEST_WORKERS = 4
PORT_START = 18900
PORT_END = 19900
MODEL_CACHE = RUNS_ROOT / "models"
DATASET_NAME = "nebius/SWE-agent-trajectories"
DATASET_LICENSE = "CC-BY-4.0"

FILLER_READER_SOURCE = r'''
import json
import pathlib
import sys
from datetime import datetime, timedelta, timezone

import pyarrow.parquet as parquet

FILLER_BASE_TIME = datetime(2026, 6, 1, tzinfo=timezone.utc)
SECONDS_PER_TRAJECTORY = 20
TEXT_LIMIT = 4000
ALLOWED_ROLES = ("user", "assistant")

root = pathlib.Path(sys.argv[1])
trajectory_index = 0
for file_index, path in enumerate(sorted(root.glob("*.parquet"))):
    for batch in parquet.ParquetFile(path).iter_batches(batch_size=64, columns=["trajectory"]):
        for trajectory in batch.column("trajectory").to_pylist():
            timestamp = (FILLER_BASE_TIME + timedelta(seconds=trajectory_index * SECONDS_PER_TRAJECTORY)).strftime("%Y-%m-%dT%H:%M:%SZ")
            items = []
            for message_index, message in enumerate(trajectory or []):
                if message.get("role") not in ALLOWED_ROLES:
                    continue
                text = (message.get("text") or "").strip()
                if not text:
                    continue
                items.append({
                    "source_id": f"swe-{file_index:02d}-{trajectory_index:06d}-{message_index:04d}",
                    "ts": timestamp,
                    "role": message["role"],
                    "text": text[:TEXT_LIMIT],
                })
            trajectory_index += 1
            if items:
                sys.stdout.write(json.dumps({"session": f"pool-filler-{file_index:02d}-{trajectory_index:06d}", "items": items}) + "\n")
                sys.stdout.flush()
'''


class PoolBuildError(RuntimeError):
    pass


def iso_timestamp(timestamp):
    return timestamp.astimezone(timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def make_batches(items, batch_size):
    for start in range(0, len(items), batch_size):
        yield items[start:start + batch_size]


def generated_near_miss_requests(near_miss_count):
    session_seed = uuid.uuid4().hex
    status_sets = (
        "scheduled, arrived, seen, no_show, and void",
        "pending, confirmed, in_progress, finished, and archived",
        "reserved, waiting, active, closed, and deleted",
        "booked, arrived, served, missed, and cancelled",
    )
    filenames = (
        "api/index.js with data/initial-clinic.js",
        "app.js with fixtures/appointments.json",
        "server/index.ts with database/seeds.ts",
        "routes/clinic.js with storage/default-records.json",
        "src/main.cjs with db/bootstrap.cjs",
    )
    limits = (8, 10, 15, 18, 20, 24)
    near_miss_memories = near_miss_count // 2
    group_count = (near_miss_memories + 24) // 25
    for group_index in range(group_count):
        session = f"{NEAR_MISS_SESSION_PREFIX}{session_seed}-{group_index:05d}"
        items = []
        first_index = group_index * 25
        last_index = min(first_index + 25, near_miss_memories)
        for index in range(first_index, last_index):
            variant = index // DISTRACTOR_COUNT
            limit = limits[(index + variant) % len(limits)]
            statuses = status_sets[(index + variant) % len(status_sets)]
            filename = filenames[(index + variant) % len(filenames)]
            phone = "The patient phone field remains optional for callback reminders." if (index + variant) % 2 == 0 else "Patient contact is handled by the front desk outside this app."
            timestamp = iso_timestamp(NEAR_MISS_BASE_TIME + timedelta(seconds=index * 17))
            items.extend([
                {
                    "source_id": f"near-{index:06d}-u",
                    "ts": timestamp,
                    "role": "user",
                    "text": f"Older clinic scheduling note {index + 1}: in archived release {variant + 1}, each clinician had a limit of {limit} daily appointments. The states were {statuses}. The server and seed data were in {filename}. {phone}",
                },
                {
                    "source_id": f"near-{index:06d}-a",
                    "ts": timestamp,
                    "role": "assistant",
                    "text": f"That archived clinic release {variant + 1} used {limit} daily appointments and the {statuses} lifecycle; its files were {filename}. These are older, project-specific choices and should not be assumed current.",
                },
            ])
        yield {"session": session, "items": items}


def filler_requests(filler_dir, python_executable):
    if not any(filler_dir.glob("*.parquet")):
        raise PoolBuildError(f"no parquet files found in {filler_dir}")
    process = subprocess.Popen(
        [python_executable, "-I", "-c", FILLER_READER_SOURCE, str(filler_dir)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    try:
        for line in process.stdout:
            yield json.loads(line)
        process.wait()
        if process.returncode != 0:
            raise PoolBuildError(f"filler reader failed with status {process.returncode}: {process.stderr.read()[-2000:]}")
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdout.close()
        process.stderr.close()


def database_counts(database_path):
    connection = sqlite3.connect(f"file:{database_path}?mode=ro", uri=True)
    try:
        total = connection.execute("SELECT COUNT(*) FROM segments").fetchone()[0]
        by_source = dict(connection.execute(
            "SELECT CASE WHEN session LIKE 'pool-nearmiss-%' THEN 'near_miss_generated' WHEN session LIKE 'pool-filler-%' THEN 'public_filler' ELSE 'other' END, COUNT(*) FROM segments GROUP BY 1 ORDER BY 1"
        ).fetchall())
        projects = dict(connection.execute("SELECT project, COUNT(*) FROM segments GROUP BY project").fetchall())
        sessions = connection.execute("SELECT COUNT(DISTINCT session) FROM segments").fetchone()[0]
        return total, by_source, projects, sessions
    finally:
        connection.close()


def trim_database(source_path, destination_path, target):
    source = sqlite3.connect(f"file:{source_path}?mode=ro", uri=True)
    destination = sqlite3.connect(destination_path)
    try:
        source.backup(destination)
        near_miss_rowids = [row[0] for row in source.execute(
            "SELECT rowid FROM segments WHERE session LIKE 'pool-nearmiss-%' ORDER BY ts_seconds, ts_nanos, id LIMIT ?",
            (target,),
        ).fetchall()]
        filler_rowids = [row[0] for row in source.execute(
            "SELECT rowid FROM segments WHERE session NOT LIKE 'pool-nearmiss-%' ORDER BY ts_seconds, ts_nanos, id LIMIT ?",
            (target - len(near_miss_rowids),),
        ).fetchall()]
        preserved_rowids = set(near_miss_rowids) | set(filler_rowids)
        removed_rowids = [row[0] for row in source.execute("SELECT rowid FROM segments").fetchall() if row[0] not in preserved_rowids]
        destination.executemany("DELETE FROM segments WHERE rowid = ?", ((rowid,) for rowid in removed_rowids))
        destination.execute("DELETE FROM sessions WHERE NOT EXISTS (SELECT 1 FROM segments WHERE segments.session = sessions.session AND segments.harness = sessions.harness)")
        destination.execute("DELETE FROM continuations")
        destination.commit()
        actual_count = destination.execute("SELECT COUNT(*) FROM segments").fetchone()[0]
        if actual_count != target:
            raise PoolBuildError(f"trimmed pool stores {actual_count} segments, expected exactly {target}")
    finally:
        source.close()
        destination.close()
    compact = sqlite3.connect(destination_path, isolation_level=None)
    try:
        compact.execute("VACUUM")
    finally:
        compact.close()


def find_free_port():
    for port in range(PORT_START, PORT_END):
        if port == 7377:
            continue
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            try:
                probe.bind(("127.0.0.1", port))
            except OSError:
                continue
            return port
    raise PoolBuildError(f"no free loopback port found in {PORT_START}-{PORT_END - 1}")


def request_json(url, payload=None, timeout=180):
    data = None if payload is None else json.dumps(payload).encode("utf-8")
    request = urllib.request.Request(url, data=data, headers={"Content-Type": "application/json"} if data else {})
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return json.load(response)
    except (urllib.error.URLError, TimeoutError) as error:
        raise PoolBuildError(f"request to {url} failed: {error}") from error


def clean_environment(xdg_home, cache_dir, database_path):
    environment = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith("MEMENTO_") and key not in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "FASTEMBED_CACHE_DIR")
    }
    environment.update({
        "HOME": str(xdg_home),
        "XDG_CONFIG_HOME": str(xdg_home / "config"),
        "XDG_DATA_HOME": str(xdg_home / "data"),
        "XDG_STATE_HOME": str(xdg_home / "state"),
        "XDG_CACHE_HOME": str(xdg_home / "cache"),
        "FASTEMBED_CACHE_DIR": str(cache_dir),
        "MEMENTO_BIND": "127.0.0.1:0",
        "MEMENTO_SQLITE_PATH": str(database_path),
        "MEMENTO_IDLE_EXIT_SECS": "0",
        "MEMENTO_EMBED_THREADS": "4",
        "RAYON_NUM_THREADS": "4",
        "CANDLE_NUM_THREADS": "4",
    })
    return environment


def daemon_url(port):
    return f"http://127.0.0.1:{port}"


def wait_healthy(process, port, log_path):
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        if process.poll() is not None:
            log_tail = log_path.read_text(encoding="utf-8", errors="replace")[-4000:]
            raise PoolBuildError(f"mementod exited with status {process.returncode}: {log_tail}")
        try:
            request_json(f"{daemon_url(port)}/health", timeout=2)
            return
        except PoolBuildError:
            time.sleep(0.5)
    raise PoolBuildError(f"mementod did not become healthy on port {port}")


def ingest_sources(port, sources, max_target):
    api_segments = 0
    pending = set()
    ingested_batches = 0

    def drain(completed):
        nonlocal api_segments
        for future in completed:
            api_segments += future.result()["segments"]

    with concurrent.futures.ThreadPoolExecutor(max_workers=INGEST_WORKERS) as executor:
        try:
            for source in sources:
                for batch in make_batches(source["items"], BATCH_ITEMS):
                    payload = {"harness": "opencode", "project": POOL_PROJECT, "session": source["session"], "items": batch}
                    pending.add(executor.submit(request_json, f"{daemon_url(port)}/v1/ingest", payload, 600))
                    ingested_batches += 1
                    if len(pending) >= INGEST_WORKERS * 2:
                        completed, pending = concurrent.futures.wait(pending, return_when=concurrent.futures.FIRST_COMPLETED)
                        drain(completed)
                        if ingested_batches % 50 == 0:
                            print(f"ingested batches {ingested_batches}; API segment count {api_segments}", file=sys.stderr, flush=True)
                        if api_segments >= max_target:
                            return api_segments, ingested_batches
            drain(concurrent.futures.as_completed(pending))
            pending = set()
        finally:
            for future in pending:
                future.cancel()
    return api_segments, ingested_batches


def checkpoint_database(database_path):
    connection = sqlite3.connect(database_path)
    try:
        result = connection.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone()
        if result[0] != 0:
            raise PoolBuildError(f"SQLite WAL checkpoint was busy: {result}")
        integrity = connection.execute("PRAGMA integrity_check").fetchone()[0]
        if integrity != "ok":
            raise PoolBuildError(f"SQLite integrity check failed: {integrity}")
        connection.execute("INSERT INTO segments_fts(segments_fts) VALUES ('integrity-check')")
    finally:
        connection.close()
    for suffix in ("-wal", "-shm"):
        Path(str(database_path) + suffix).unlink(missing_ok=True)


def create_manifest(database_path, target, started_at, ended_at, build_seconds, mementod_path, ingest_info):
    total, sources, projects, sessions = database_counts(database_path)
    if total != target:
        raise PoolBuildError(f"{database_path} stores {total} segments, expected {target}")
    commit_run = subprocess.run(["git", "rev-parse", "HEAD"], cwd=REPO, check=True, text=True, capture_output=True)
    manifest = {
        "pool": database_path.name,
        "target_segments": target,
        "actual_segments": total,
        "near_miss_generated_segments": sources.get("near_miss_generated", 0),
        "public_filler_segments": sources.get("public_filler", 0),
        "other_segments": sources.get("other", 0),
        "distinct_sessions": sessions,
        "project_counts": projects,
        "mementod_binary": str(mementod_path),
        "mementod_commit": commit_run.stdout.strip(),
        "dataset": DATASET_NAME,
        "dataset_license": DATASET_LICENSE,
        "dataset_filler_fields": ["role", "text"],
        "filler_text_limit_chars": FILLER_TEXT_LIMIT,
        "ingest": ingest_info,
        "started_at": started_at,
        "finished_at": ended_at,
        "build_seconds": build_seconds,
    }
    database_path.with_suffix(".json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    return manifest


def run_builder(sizes, out_dir, mementod_path, python_executable, filler_dir):
    if not mementod_path.is_file():
        raise PoolBuildError(f"mementod binary not found: {mementod_path}")
    if not sizes or sizes != sorted(set(sizes)) or sizes[0] < BATCH_ITEMS:
        raise PoolBuildError("--sizes must be a strictly increasing list of positive segment counts")
    if any(size % BATCH_ITEMS for size in sizes):
        raise PoolBuildError(f"all --sizes values must be divisible by {BATCH_ITEMS} for exact segment counts")
    out_dir.mkdir(parents=True, exist_ok=True)
    max_target = sizes[-1]
    scratch_root = Path("/tmp/opencode")
    scratch_root.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="opencode-e2e-pool-", dir=scratch_root))
    xdg_home = scratch / "home"
    xdg_home.mkdir()
    database_path = scratch / "memento.db"
    port = find_free_port()
    if port == 7377 or port < PORT_START:
        raise PoolBuildError(f"refusing unsafe pool daemon port {port}")
    log_path = scratch / "mementod.log"
    environment = clean_environment(xdg_home, MODEL_CACHE, database_path)
    environment["MEMENTO_BIND"] = f"127.0.0.1:{port}"
    environment.pop("PYTHONPATH", None)
    near_miss_target = min(DISTRACTOR_COUNT, max_target // 2)
    process = None
    try:
        with log_path.open("wb") as log:
            process = subprocess.Popen([str(mementod_path), "serve"], cwd=scratch, env=environment, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        wait_healthy(process, port, log_path)
        started_at = iso_timestamp(datetime.now(timezone.utc))
        build_started = time.monotonic()
        near_miss_sources = generated_near_miss_requests(near_miss_target)
        filler_sources = filler_requests(filler_dir, python_executable)
        try:
            api_segments, batch_count = ingest_sources(port, _chain(near_miss_sources, filler_sources), max_target)
        finally:
            filler_sources.close()
        if api_segments < max_target:
            raise PoolBuildError(f"ingest produced {api_segments} segments, below the largest target {max_target}")
        print(f"ingest completed; {batch_count} batches; API segment count {api_segments}", file=sys.stderr, flush=True)
        ingest_info = {"near_miss_requested_segments": near_miss_target, "api_segments_returned": api_segments, "batches": batch_count}
        stored_total, stored_sources, _, _ = database_counts(database_path)
        print(f"stored before trim: {stored_total} {stored_sources}", file=sys.stderr, flush=True)
        for target in sizes:
            pool_database_path = out_dir / f"pool-{target}.db"
            pool_database_path.unlink(missing_ok=True)
            trim_database(database_path, pool_database_path, target)
            checkpoint_database(pool_database_path)
            build_seconds = round(time.monotonic() - build_started, 2)
            ended_at = iso_timestamp(datetime.now(timezone.utc))
            manifest = create_manifest(pool_database_path, target, started_at, ended_at, build_seconds, mementod_path, ingest_info)
            print(json.dumps(manifest, indent=2), flush=True)
    finally:
        if process is not None:
            process.terminate()
            try:
                process.wait(timeout=30)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        shutil.rmtree(scratch, ignore_errors=True)


def _chain(*iterables):
    for iterable in iterables:
        yield from iterable


def build_parser():
    parser = argparse.ArgumentParser(description="Build SQLite memory pools for OpenCode retrieval benchmarks.")
    parser.add_argument("--sizes", nargs="+", type=int, default=[25000, 50000])
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--mementod", type=Path, default=DEFAULT_MEMENTOD)
    parser.add_argument("--filler-dir", type=Path, default=DEFAULT_FILLER_DIR)
    parser.add_argument("--python", default=sys.executable, help="interpreter with pyarrow for reading the filler parquet files")
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        run_builder(
            args.sizes,
            args.out.expanduser().resolve(),
            args.mementod.expanduser().resolve(),
            args.python,
            args.filler_dir.expanduser().resolve(),
        )
        return 0
    except (PoolBuildError, OSError, subprocess.CalledProcessError, sqlite3.Error, TimeoutError, json.JSONDecodeError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
