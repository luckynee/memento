#!/usr/bin/env python3

import argparse
import collections
import contextlib
import hashlib
import json
import os
import pathlib
import socket
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

REPO = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_DATA = pathlib.Path(
    "/tmp/claude-1000/-home-luckynee-programming-tools-memento-pool/"
    "e5a18c7a-6a0e-440d-96a4-0006cb31c8c8/scratchpad/retrieval-bench-data"
)
KINDS = (
    "command",
    "task",
    "assistant_note",
    "user_request",
    "file_change",
    "file_ref",
    "decision",
    "constraint",
)
VARIANTS = ("question", "agent", "merged")


def parse_args():
    parser = argparse.ArgumentParser(
        description="Benchmark isolated daemon retrieval without agent calls."
    )
    parser.add_argument("--data", type=pathlib.Path, default=DEFAULT_DATA)
    parser.add_argument("--out", type=pathlib.Path)
    parser.add_argument("--mementod", type=pathlib.Path)
    parser.add_argument("--port", type=int, default=17421)
    parser.add_argument("--k", type=int, default=50)
    parser.add_argument("--compare", nargs=2, metavar=("OLD", "NEW"))
    args = parser.parse_args()
    if args.compare:
        if args.out is not None or args.mementod is not None:
            parser.error("--compare cannot be combined with --out or --mementod")
        return args
    if args.out is None:
        parser.error("--out is required unless --compare is used")
    if not 1 <= args.port <= 65535 or args.port == 7377:
        parser.error("--port must be 1-65535 and must not be 7377")
    if not 1 <= args.k <= 50:
        parser.error("--k must be 1-50")
    args.out = args.out.expanduser().resolve()
    if args.out == REPO or REPO in args.out.parents:
        parser.error("--out must be outside the repository")
    if any(
        (args.out / name).is_symlink()
        or REPO in (args.out / name).resolve().parents
        or (args.out / name).resolve() == REPO
        for name in ("results.json", "summary.md")
    ):
        parser.error("output files must not be symlinks or inside the repository")
    return args


def load_inputs(data_dir):
    with (data_dir / "queries.json").open(encoding="utf-8") as source:
        questions = json.load(source)
    with (data_dir / "agent-queries.json").open(encoding="utf-8") as source:
        agent_entries = json.load(source)
    if not isinstance(questions, list) or not isinstance(agent_entries, list):
        raise TypeError("input question and agent query files must contain lists")
    questions = sorted(questions, key=lambda item: item["id"])
    ids = [item["id"] for item in questions]
    if not ids:
        raise ValueError("question file must not be empty")
    if len(ids) != len(set(ids)):
        raise ValueError("question ids must be unique")
    agents = collections.defaultdict(set)
    for entry in agent_entries:
        if entry["id"] not in ids or entry["arm"] not in ("on", "off"):
            raise ValueError("agent query has an unknown question id or arm")
        agents[entry["id"]].update(query for query in entry["queries"] if query.strip())
    for question in questions:
        if not question["query"].strip() or not question["target_source_ids"]:
            raise ValueError(f"question {question['id']} lacks a query or target")
        if not agents[question["id"]]:
            raise ValueError(f"question {question['id']} has no agent queries")
    return questions, {key: sorted(value) for key, value in agents.items()}


def ensure_binary(path):
    if path is None:
        path = REPO / "target/release/mementod"
        if not path.is_file():
            subprocess.run(
                ["cargo", "build", "--release", "-p", "mementod"],
                cwd=REPO,
                check=True,
            )
    path = path.expanduser().resolve()
    if not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f"daemon binary is not executable: {path}")
    return path


def copy_database(source, destination):
    if not source.is_file():
        raise ValueError(f"database not found: {source}")
    with (
        contextlib.closing(
            sqlite3.connect(source.resolve().as_uri() + "?mode=ro", uri=True)
        ) as original,
        contextlib.closing(sqlite3.connect(destination)) as copy,
    ):
        original.backup(copy)


def read_segments(path):
    with contextlib.closing(
        sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
    ) as database:
        rows = database.execute(
            "SELECT id, source_id, chunk_index, kind, text, harness, session, project FROM segments"
        )
        return {
            segment_id: {
                "source_id": source_id,
                "chunk_index": chunk_index,
                "kind": kind,
                "stored_text": text,
                "harness": harness,
                "session": session,
                "project": project,
            }
            for segment_id, source_id, chunk_index, kind, text, harness, session, project in rows
        }


def request_json(port, path, body=None, timeout=5):
    data = None if body is None else json.dumps(body).encode("utf-8")
    request = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}",
        data=data,
        headers={"Content-Type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.load(response)


@contextlib.contextmanager
def daemon(binary, database, port):
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
        try:
            probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            probe.bind(("127.0.0.1", port))
        except OSError as error:
            raise RuntimeError(f"benchmark port {port} is unavailable") from error
    env = os.environ.copy()
    for key in ("MEMENTO_TOKEN", "MEMENTO_LOCK_PATH", "MEMENTO_STALE_DAYS"):
        env.pop(key, None)
    env.update(
        {
            "MEMENTO_BIND": f"127.0.0.1:{port}",
            "MEMENTO_STORE": "sqlite",
            "MEMENTO_SQLITE_PATH": str(database),
            "MEMENTO_STALE_SECS": "0",
            "MEMENTO_IDLE_EXIT_SECS": "0",
        }
    )
    process = subprocess.Popen(
        [str(binary), "serve"],
        cwd=REPO,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 120
        while True:
            if process.poll() is not None:
                raise RuntimeError(
                    f"benchmark daemon exited with status {process.returncode}"
                )
            try:
                health = request_json(port, "/health", timeout=1)
                if health.get("ok") and health.get("qdrant"):
                    break
            except (OSError, urllib.error.URLError, ValueError):
                pass
            if time.monotonic() >= deadline:
                raise RuntimeError(
                    "benchmark daemon did not become healthy within 120 seconds"
                )
            time.sleep(0.1)
        yield process.pid
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def search(port, question, query, k, segments):
    started = time.perf_counter()
    try:
        response = request_json(
            port,
            "/v1/search",
            {
                "harness": "opencode",
                "project": question["project"],
                "session": "retrieval-bench",
                "query": query,
                "scope": "project",
                "k": k,
            },
            timeout=60,
        )
    except (OSError, urllib.error.URLError, ValueError) as error:
        raise RuntimeError(f"search failed for {question['id']}") from error
    elapsed = time.perf_counter() - started
    ranking = []
    for hit in response["hits"]:
        segment_id = hit["id"]
        if segment_id not in segments:
            raise RuntimeError(f"search returned unknown segment id {segment_id}")
        segment = segments[segment_id]
        if segment["kind"] != hit["kind"]:
            raise RuntimeError(f"search returned inconsistent kind for {segment_id}")
        ranking.append(
            {
                "id": segment_id,
                "source_id": segment["source_id"],
                "chunk_index": segment["chunk_index"],
                "kind": segment["kind"],
                "text": hit["text"],
                "harness": hit["harness"],
                "session": hit["session"],
            }
        )
    return ranking, elapsed


def group_key(hit):
    if hit["source_id"] is None:
        return ("segment", hit["id"])
    return ("source", hit["source_id"])


def group_ranking(ranking):
    seen = set()
    result = []
    for hit in ranking:
        key = group_key(hit)
        if key not in seen:
            seen.add(key)
            result.append(hit)
    return result


def target_chunks(segments, project, targets):
    groups = collections.defaultdict(list)
    for segment in segments.values():
        if segment["project"] == project and segment["source_id"] in targets:
            key = (segment["harness"], segment["session"], segment["source_id"])
            groups[key].append(segment)
    result = {}
    for key, chunks in groups.items():
        chunks.sort(key=lambda chunk: chunk["chunk_index"])
        merged = ""
        weighted = []
        for chunk in chunks:
            text = chunk["stored_text"]
            overlap = next(
                (
                    length
                    for length in range(min(300, len(merged), len(text)), 0, -1)
                    if merged.endswith(text[:length])
                ),
                0,
            )
            weighted.append((text[:200], len(text) - overlap))
            merged += text[overlap:]
        result[key] = (weighted, len(merged))
    return result


def metrics(ranking, targets, chunks):
    rank = next(
        (index for index, hit in enumerate(ranking, 1) if hit["source_id"] in targets),
        None,
    )
    grouped = group_ranking(ranking)
    grouped_rank = next(
        (index for index, hit in enumerate(grouped, 1) if hit["source_id"] in targets),
        None,
    )
    top = ranking[:6]
    counts = collections.Counter(hit["kind"] for hit in top)
    target_hit = next((hit for hit in top if hit["source_id"] in targets), None)
    coverage = None
    if target_hit is not None:
        key = (target_hit["harness"], target_hit["session"], target_hit["source_id"])
        weighted, total = chunks[key]
        coverage = (
            sum(
                length
                for prefix, length in weighted
                if any(prefix in hit["text"] for hit in top)
            )
            / total
            if total
            else 1.0
        )
    return {
        "rank": rank,
        "top6": rank is not None and rank <= 6,
        "top12": rank is not None and rank <= 12,
        "grouped_rank": grouped_rank,
        "grouped_top6": grouped_rank is not None and grouped_rank <= 6,
        "target_coverage": coverage,
        "top6_chars": sum(len(hit["text"]) for hit in top),
        "slots": {
            "total": len(top),
            "duplicate_message_chunks": len(top) - len(group_ranking(top)),
            "kinds": {
                kind: counts.get(kind, 0) for kind in sorted(set(KINDS) | counts.keys())
            },
        },
    }


def merge_rankings(rankings, k):
    scores = collections.defaultdict(float)
    hits = {}
    best_ranks = {}
    for ranking in rankings:
        for rank, hit in enumerate(group_ranking(ranking), 1):
            key = group_key(hit)
            scores[key] += 1 / (60 + rank)
            if key not in best_ranks or rank < best_ranks[key]:
                best_ranks[key] = rank
                hits[key] = hit
    ordered = sorted(scores, key=lambda key: (-scores[key], key))
    return [hits[key] for key in ordered[:k]]


def aggregate(rows):
    ranks = [row["rank"] for row in rows if row["rank"] is not None]
    coverage = [
        row["target_coverage"] for row in rows if row["target_coverage"] is not None
    ]
    chars = [row["top6_chars"] for row in rows]
    counts = collections.Counter()
    for row in rows:
        counts.update(row["slots"]["kinds"])
    return {
        "rankings": len(rows),
        "top6": sum(row["top6"] for row in rows),
        "top12": sum(row["top12"] for row in rows),
        "grouped_top6": sum(row["grouped_top6"] for row in rows),
        "mrr": sum(1 / row["rank"] for row in rows if row["rank"] is not None)
        / len(rows),
        "median_rank": statistics.median(ranks) if ranks else None,
        "misses": len(rows) - len(ranks),
        "mean_target_coverage": statistics.mean(coverage) if coverage else None,
        "mean_top6_chars": statistics.mean(chars),
        "median_top6_chars": statistics.median(chars),
        "slots": {
            "total": sum(row["slots"]["total"] for row in rows),
            "duplicate_message_chunks": sum(
                row["slots"]["duplicate_message_chunks"] for row in rows
            ),
            "kinds": {
                kind: counts.get(kind, 0) for kind in sorted(set(KINDS) | counts.keys())
            },
        },
    }


def run_benchmark(args):
    started = time.perf_counter()
    questions, agents = load_inputs(args.data)
    binary = ensure_binary(args.mementod)
    args.out.mkdir(parents=True, exist_ok=True)
    for name in ("results.json", "summary.md"):
        if (args.out / name).exists():
            raise ValueError(f"refusing to overwrite {(args.out / name)}")
    per_question = []
    latencies = []
    with tempfile.TemporaryDirectory(prefix="retrieval-bench-") as directory:
        database = pathlib.Path(directory) / "benchmark.db"
        copy_database(args.data / "baseline.db", database)
        segments = read_segments(database)
        with daemon(binary, database, args.port):
            for question in questions:
                target_ids = set(question["target_source_ids"])
                chunks = target_chunks(segments, question["project"], target_ids)
                question_ranking, latency = search(
                    args.port, question, question["query"], args.k, segments
                )
                latencies.append(latency)
                agent_runs = []
                agent_rankings = []
                for query in agents[question["id"]]:
                    ranking, latency = search(
                        args.port, question, query, args.k, segments
                    )
                    latencies.append(latency)
                    agent_rankings.append(ranking)
                    agent_runs.append(
                        {
                            "query_sha256": hashlib.sha256(query.encode()).hexdigest(),
                            "metrics": metrics(ranking, target_ids, chunks),
                            "hits": ranking,
                        }
                    )
                agent_metrics = [run["metrics"] for run in agent_runs]
                found_ranks = [
                    row["rank"] for row in agent_metrics if row["rank"] is not None
                ]
                merged = merge_rankings([question_ranking, *agent_rankings], args.k)
                per_question.append(
                    {
                        "id": question["id"],
                        "question_sha256": hashlib.sha256(
                            question["query"].encode()
                        ).hexdigest(),
                        "project_sha256": hashlib.sha256(
                            question["project"].encode()
                        ).hexdigest(),
                        "target_source_ids": sorted(target_ids),
                        "question": {
                            "metrics": metrics(question_ranking, target_ids, chunks),
                            "hits": question_ranking,
                        },
                        "agent": {
                            "best_rank": min(found_ranks) if found_ranks else None,
                            "mean_rank_found": statistics.mean(found_ranks)
                            if found_ranks
                            else None,
                            "top6_share": sum(row["top6"] for row in agent_metrics)
                            / len(agent_metrics),
                            "runs": agent_runs,
                        },
                        "merged": {
                            "metrics": metrics(merged, target_ids, chunks),
                            "hits": merged,
                        },
                    }
                )
    aggregates = {
        "question": aggregate([row["question"]["metrics"] for row in per_question]),
        "agent": aggregate(
            [run["metrics"] for row in per_question for run in row["agent"]["runs"]]
        ),
        "merged": aggregate([row["merged"]["metrics"] for row in per_question]),
    }
    result = {
        "schema_version": 1,
        "k": args.k,
        "rrf_k": 60,
        "scope": "project",
        "questions": per_question,
        "aggregates": aggregates,
        "timing": {
            "wall_seconds": time.perf_counter() - started,
            "searches": len(latencies),
            "mean_search_seconds": statistics.mean(latencies),
        },
    }
    (args.out / "results.json").write_text(
        json.dumps(result, indent=4, sort_keys=True) + "\n", encoding="utf-8"
    )
    (args.out / "summary.md").write_text(summary(result), encoding="utf-8")
    print(f"Results: {args.out / 'results.json'}")
    print(f"Summary: {args.out / 'summary.md'}")
    print(summary(result), end="")


def display(value):
    return "-" if value is None else str(value)


def summary(result):
    lines = [
        "# Retrieval benchmark",
        "",
        f"Project-scoped search, k={result['k']}, merged RRF k={result['rrf_k']}.",
        "Agent aggregates count each distinct recorded query separately; mean rank excludes misses.",
        "",
        "| Variant | Rankings | Top 6 | Top 12 | Grouped top 6 | MRR | Median found rank | Misses | Duplicate slots |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for variant in VARIANTS:
        row = result["aggregates"][variant]
        lines.append(
            f"| {variant} | {row['rankings']} | {row['top6']} | {row['top12']} | "
            f"{row['grouped_top6']} | {row['mrr']:.4f} | {display(row['median_rank'])} | "
            f"{row['misses']} | {row['slots']['duplicate_message_chunks']} |"
        )
    lines.extend(
        [
            "",
            "Coverage is the overlap-adjusted fraction of target chunk characters whose 200-character prefix appears in a top-6 hit, averaged only when the target is in the top 6.",
            "",
            "| Variant | Mean target coverage | Mean top 6 chars | Median top 6 chars |",
            "| --- | ---: | ---: | ---: |",
        ]
    )
    for variant in VARIANTS:
        row = result["aggregates"][variant]
        coverage = row["mean_target_coverage"]
        lines.append(
            f"| {variant} | {coverage:.2%} | {row['mean_top6_chars']:.1f} | {row['median_top6_chars']:.1f} |"
            if coverage is not None
            else f"| {variant} | - | {row['mean_top6_chars']:.1f} | {row['median_top6_chars']:.1f} |"
        )
    lines.extend(
        [
            "",
            "| Question | Question rank | Question grouped | Agent best | Agent mean found | Agent top 6 share | Merged rank | Merged grouped |",
            "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
        ]
    )
    for row in result["questions"]:
        question = row["question"]["metrics"]
        agent = row["agent"]
        merged = row["merged"]["metrics"]
        mean = agent["mean_rank_found"]
        lines.append(
            f"| {row['id']} | {display(question['rank'])} | {display(question['grouped_rank'])} | "
            f"{display(agent['best_rank'])} | {mean:.2f} | {agent['top6_share']:.2%} | "
            f"{display(merged['rank'])} | {display(merged['grouped_rank'])} |"
            if mean is not None
            else f"| {row['id']} | {display(question['rank'])} | {display(question['grouped_rank'])} | "
            f"- | - | {agent['top6_share']:.2%} | {display(merged['rank'])} | "
            f"{display(merged['grouped_rank'])} |"
        )
    lines.extend(["", "## Top 6 slot composition", ""])
    for variant in VARIANTS:
        slots = result["aggregates"][variant]["slots"]
        kinds = ", ".join(f"{kind}={count}" for kind, count in slots["kinds"].items())
        lines.append(
            f"- {variant}: slots={slots['total']}, duplicates={slots['duplicate_message_chunks']}; {kinds}"
        )
    timing = result["timing"]
    lines.extend(
        [
            "",
            (
                f"Wall time: {timing['wall_seconds']:.2f}s; "
                f"mean search latency: {timing['mean_search_seconds'] * 1000:.2f}ms "
                f"across {timing['searches']} searches."
            ),
            "",
        ]
    )
    return "\n".join(lines)


def compare(old_path, new_path):
    with open(old_path, encoding="utf-8") as source:
        old = json.load(source)
    with open(new_path, encoding="utf-8") as source:
        new = json.load(source)
    if old["schema_version"] != new["schema_version"]:
        raise ValueError("result schema versions differ")
    if (old["k"], old["rrf_k"], old["scope"]) != (new["k"], new["rrf_k"], new["scope"]):
        raise ValueError("benchmark k, RRF k, or scope differs")
    old_questions = {row["id"]: row for row in old["questions"]}
    new_questions = {row["id"]: row for row in new["questions"]}
    if old_questions.keys() != new_questions.keys():
        raise ValueError("question ids differ")
    for question_id in sorted(old_questions):
        left, right = old_questions[question_id], new_questions[question_id]
        if left["target_source_ids"] != right["target_source_ids"]:
            raise ValueError(f"targets differ for {question_id}")
        if (
            left["question_sha256"] != right["question_sha256"]
            or left["project_sha256"] != right["project_sha256"]
        ):
            raise ValueError(f"question or project differs for {question_id}")
        if [run["query_sha256"] for run in left["agent"]["runs"]] != [
            run["query_sha256"] for run in right["agent"]["runs"]
        ]:
            raise ValueError(f"agent queries differ for {question_id}")
    print("Aggregate deltas (new - old)")
    for variant in VARIANTS:
        left = old["aggregates"][variant]
        right = new["aggregates"][variant]
        if left["rankings"] != right["rankings"]:
            raise ValueError(f"ranking counts differ for {variant}")
        values = [
            f"{key}={right[key] - left[key]:+}"
            for key in ("top6", "top12", "grouped_top6", "misses")
        ]
        values.append(f"mrr={right['mrr'] - left['mrr']:+.4f}")
        for key in ("mean_target_coverage", "mean_top6_chars", "median_top6_chars"):
            if left.get(key) is not None and right.get(key) is not None:
                values.append(
                    f"{key}={left[key]:.4f}->{right[key]:.4f} ({right[key] - left[key]:+.4f})"
                )
        if left["median_rank"] is not None and right["median_rank"] is not None:
            values.append(
                f"median_rank={right['median_rank'] - left['median_rank']:+g}"
            )
        values.append(
            f"duplicate_slots={right['slots']['duplicate_message_chunks'] - left['slots']['duplicate_message_chunks']:+}"
        )
        values.extend(
            f"{kind}={right['slots']['kinds'].get(kind, 0) - left['slots']['kinds'].get(kind, 0):+}"
            for kind in sorted(
                set(left["slots"]["kinds"]) | set(right["slots"]["kinds"])
            )
        )
        print(f"{variant}: {', '.join(values)}")
    print("Per-question ranks (old -> new; agent is best rank)")
    for question_id in sorted(old_questions):
        left, right = old_questions[question_id], new_questions[question_id]
        values = []
        for variant in VARIANTS:
            old_rank = (
                left[variant]["best_rank"]
                if variant == "agent"
                else left[variant]["metrics"]["rank"]
            )
            new_rank = (
                right[variant]["best_rank"]
                if variant == "agent"
                else right[variant]["metrics"]["rank"]
            )
            values.append(f"{variant}={display(old_rank)}->{display(new_rank)}")
        print(f"{question_id}: {', '.join(values)}")


def main():
    args = parse_args()
    try:
        if args.compare:
            compare(*args.compare)
        else:
            run_benchmark(args)
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        RuntimeError,
        subprocess.CalledProcessError,
    ) as error:
        print(f"retrieval-bench: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
