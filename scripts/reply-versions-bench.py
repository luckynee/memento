#!/usr/bin/env python3

import argparse
import contextlib
import datetime
import importlib.util
import json
import math
import os
import pathlib
import re
import sqlite3
import struct
import sys
import tempfile

REPO = pathlib.Path(__file__).resolve().parent.parent
FIXTURE = REPO / "scripts/fixtures/reply-versions.json"
ARMS = tuple(
    f"{context}-{keying}"
    for context in ("context", "plain", "selective", "blend")
    for keying in ("unkeyed", "keyed")
)
FIELDS = (
    "split",
    "id",
    "style",
    "old_prompt",
    "old_reply",
    "new_prompt",
    "new_reply",
    "control_prompt",
    "control_reply",
    "current_query",
    "vague_query",
    "history_query",
    "control_query",
)
MIN_PLAIN_CHARS = 60
BASE_TIME = datetime.datetime(2020, 1, 1, tzinfo=datetime.timezone.utc)


def load_retrieval_bench():
    spec = importlib.util.spec_from_file_location(
        "retrieval_bench", REPO / "scripts/retrieval-bench.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def validate_fixtures(fixtures):
    if not isinstance(fixtures, list) or not fixtures:
        raise ValueError("fixture must be a non-empty array")
    seen = set()
    for row in fixtures:
        if not isinstance(row, dict) or set(row) != set(FIELDS):
            raise ValueError("fixture rows must contain exactly the documented fields")
        if row["split"] not in ("dev", "holdout") or row["style"] not in (
            "dependent",
            "standalone",
        ):
            raise ValueError(f"invalid split or style for {row['id']}")
        if not isinstance(row["id"], str) or not re.fullmatch(
            r"[a-z][a-z0-9]*(?:\.[a-z0-9]+)+", row["id"]
        ):
            raise ValueError("fixture ids must be globally unique dotted lowercase ids")
        if row["id"] in seen:
            raise ValueError(f"duplicate fixture id: {row['id']}")
        seen.add(row["id"])
        if any(
            not isinstance(row[field], str) or not row[field].strip()
            for field in FIELDS
            if field not in ("split", "style")
        ):
            raise ValueError(f"fixture text must be non-empty for {row['id']}")
    return fixtures


def source_id(case_id, version, role):
    return f"replybench.{case_id}.{version}.{role}"


def timestamp(days, seconds):
    return (BASE_TIME + datetime.timedelta(days=days, seconds=seconds)).isoformat()


def make_ingest(fixtures):
    items = []
    for day, prompt_field, reply_field, version in (
        (0, "old_prompt", "old_reply", "old"),
        (3, "new_prompt", "new_reply", "new"),
        (4, "control_prompt", "control_reply", "control"),
    ):
        for index, row in enumerate(fixtures):
            items.extend(
                (
                    {
                        "source_id": source_id(row["id"], version, "user"),
                        "ts": timestamp(day, index * 2),
                        "role": "user",
                        "text": row[prompt_field],
                    },
                    {
                        "source_id": source_id(row["id"], version, "assistant"),
                        "ts": timestamp(day, index * 2 + 1),
                        "role": "assistant",
                        "text": row[reply_field],
                    },
                )
            )
    return {
        "project": "reply-versions-bench",
        "session": "reply-versions-bench-session",
        "harness": "opencode",
        "items": items,
    }


def verify_baseline(path, fixtures):
    with contextlib.closing(sqlite3.connect(path)) as database:
        rows = database.execute(
            "SELECT source_id, source_role, chunk_index, plain_vector, embed_context, "
            "vector_model FROM segments WHERE project = ?",
            ("reply-versions-bench",),
        ).fetchall()
    expected = {
        source_id(row["id"], version, role): (role, prompt)
        for row in fixtures
        for version, prompt in (
            ("old", row["old_prompt"]),
            ("new", row["new_prompt"]),
            ("control", row["control_prompt"]),
        )
        for role in ("user", "assistant")
    }
    observed = {}
    markers = set()
    for source, role, chunk, plain_vector, context, marker in rows:
        if source in observed:
            raise RuntimeError(f"multiple stored chunks for source {source}")
        observed[source] = (role, chunk, plain_vector, context)
        markers.add(marker)
    if set(observed) != set(expected):
        raise RuntimeError(
            f"stored sources differ: missing={sorted(set(expected) - set(observed))}, "
            f"unexpected={sorted(set(observed) - set(expected))}"
        )
    for source, (role, prompt) in expected.items():
        observed_role, chunk, plain_vector, context = observed[source]
        if observed_role != role or chunk != 0:
            raise RuntimeError(f"unexpected role or chunk count for source {source}")
        if role == "assistant" and (plain_vector is None or context != prompt):
            raise RuntimeError(
                f"missing reply vectors or expected context for {source}"
            )
    if len(markers) != 1:
        raise RuntimeError(
            f"expected one configured model marker, found {sorted(markers)}"
        )
    return markers.pop()


def configure_arm(path, fixtures, context, keyed):
    if context not in ("context", "plain", "selective", "blend"):
        raise ValueError(f"unexpected context arm: {context}")
    with contextlib.closing(sqlite3.connect(path)) as database:
        if context == "blend":
            rows = database.execute(
                "SELECT source_id, vector, plain_vector FROM segments "
                "WHERE source_role = 'assistant' AND source_id LIKE 'replybench.%' "
                "AND plain_vector IS NOT NULL"
            ).fetchall()
            for source, contextual, plain in rows:
                database.execute(
                    "UPDATE segments SET vector = ? WHERE source_id = ?",
                    (blend_vectors(contextual, plain, source), source),
                )
        elif context != "context":
            minimum_chars = MIN_PLAIN_CHARS if context == "selective" else 0
            database.execute(
                "UPDATE segments SET vector = plain_vector WHERE source_role = 'assistant' "
                "AND source_id LIKE 'replybench.%' AND plain_vector IS NOT NULL "
                "AND length(text) >= ?",
                (minimum_chars,),
            )
        if keyed:
            for row in fixtures:
                for version in ("old", "new"):
                    database.execute(
                        "UPDATE segments SET key = ? WHERE source_id = ? "
                        "AND source_role = 'assistant'",
                        (row["id"], source_id(row["id"], version, "assistant")),
                    )
        database.commit()


def normalized_vector(blob, source):
    if not isinstance(blob, bytes) or not blob or len(blob) % 4:
        raise ValueError(f"invalid vector size for {source}")
    values = struct.unpack(f"<{len(blob) // 4}f", blob)
    if not all(math.isfinite(value) for value in values):
        raise ValueError(f"non-finite vector value for {source}")
    norm = math.sqrt(sum(value * value for value in values))
    if norm == 0:
        raise ValueError(f"zero-norm vector for {source}")
    return [value / norm for value in values]


def blend_vectors(contextual_blob, plain_blob, source):
    contextual = normalized_vector(contextual_blob, source)
    plain = normalized_vector(plain_blob, source)
    if len(contextual) != len(plain):
        raise ValueError(f"vector dimensions differ for {source}")
    blended = [(left + right) / 2 for left, right in zip(contextual, plain)]
    norm = math.sqrt(sum(value * value for value in blended))
    if norm <= 1e-12:
        blended = contextual
    else:
        blended = [value / norm for value in blended]
    return struct.pack(f"<{len(blended)}f", *blended)


def rank_of(ranking, source):
    return next(
        (index for index, hit in enumerate(ranking, 1) if hit["source_id"] == source),
        None,
    )


def score_ranking(ranking, target_source, opposite_source):
    target_rank = rank_of(ranking, target_source)
    opposite_rank = rank_of(ranking, opposite_source)
    return {
        "target_rank": target_rank,
        "opposite_rank": opposite_rank,
        "ranked_source_ids": [hit["source_id"] for hit in ranking],
        "opposite_before_target": opposite_rank is not None
        and (target_rank is None or opposite_rank < target_rank),
        "neither": opposite_source is not None
        and target_rank is None
        and opposite_rank is None,
    }


def aggregate(rows):
    total = len(rows)
    return {
        "queries": total,
        "top1": sum(row["target_rank"] == 1 for row in rows),
        "top8": sum(
            row["target_rank"] is not None and row["target_rank"] <= 8 for row in rows
        ),
        "opposite_before_target": sum(row["opposite_before_target"] for row in rows),
        "historical_top2": sum(
            row["query_type"] == "history"
            and row["target_rank"] is not None
            and row["target_rank"] <= 2
            for row in rows
        ),
        "neither": sum(row["neither"] for row in rows),
    }


def ensure_output(path):
    path = path.expanduser().resolve()
    if path.exists():
        raise ValueError(f"output directory must not already exist: {path}")
    if path == REPO or REPO in path.parents:
        raise ValueError("output directory must be outside the repository")
    path.parent.mkdir(parents=True, exist_ok=True)
    path.mkdir()
    return path


def parse_args(argv=None):
    parser = argparse.ArgumentParser(
        description="Offline paired reply/version retrieval benchmark."
    )
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--split", required=True, choices=("dev", "holdout"))
    parser.add_argument("--port", type=int, default=18466)
    parser.add_argument(
        "--mementod", type=pathlib.Path, default=REPO / "target/release/mementod"
    )
    args = parser.parse_args(argv)
    if not 1 <= args.port <= 65535 or args.port == 7377:
        parser.error("--port must be 1-65535 and must not be 7377")
    return args


def run_arm(bench, binary, database, arm, fixtures, segments, port):
    if arm not in ARMS:
        raise ValueError(f"unexpected benchmark arm: {arm}")
    context, keyed_label = arm.split("-")
    configure_arm(database, fixtures, context, keyed_label == "keyed")
    rows = []
    with bench.daemon(binary, database, port):
        for case in fixtures:
            question = {"id": case["id"], "project": "reply-versions-bench"}
            queries = (
                ("current", case["current_query"], "new", "old"),
                ("vague", case["vague_query"], "new", "old"),
                ("history", case["history_query"], "old", "new"),
                ("control", case["control_query"], "control", None),
            )
            for query_type, query, version, opposite in queries:
                ranking, elapsed = bench.search(port, question, query, 8, segments)
                scores = score_ranking(
                    ranking,
                    source_id(case["id"], version, "assistant"),
                    source_id(case["id"], opposite, "assistant") if opposite else None,
                )
                rows.append(
                    {
                        "arm": arm,
                        "id": case["id"],
                        "style": case["style"],
                        "query_type": query_type,
                        **scores,
                        "elapsed_seconds": elapsed,
                    }
                )
    return rows


def run(args):
    bench = load_retrieval_bench()
    output = ensure_output(args.out)
    with FIXTURE.open(encoding="utf-8") as fixture_file:
        fixtures = [
            row
            for row in validate_fixtures(json.load(fixture_file))
            if row["split"] == args.split
        ]
    if not fixtures:
        raise ValueError(f"fixture has no {args.split} cases")
    binary = bench.ensure_binary(args.mementod)
    with tempfile.TemporaryDirectory(prefix="reply-versions-", dir=output) as temporary:
        temporary = pathlib.Path(temporary)
        xdg = temporary / "xdg"
        for name in ("config", "state", "data"):
            (xdg / name).mkdir(parents=True)
        environment = {
            "XDG_CONFIG_HOME": str(xdg / "config"),
            "XDG_STATE_HOME": str(xdg / "state"),
            "XDG_DATA_HOME": str(xdg / "data"),
        }
        prior = {key: os.environ.get(key) for key in environment}
        os.environ.update(environment)
        try:
            base = temporary / "baseline.db"
            with bench.daemon(binary, base, args.port):
                response = bench.request_json(
                    args.port, "/v1/ingest", make_ingest(fixtures), timeout=60
                )
                if not isinstance(response, dict):
                    raise RuntimeError("ingest returned an unexpected response")
            model_marker = verify_baseline(base, fixtures)
            segments = bench.read_segments(base)
            result_rows = []
            for arm in ARMS:
                database = temporary / f"{arm}.db"
                bench.copy_database(base, database)
                result_rows.extend(
                    run_arm(bench, binary, database, arm, fixtures, segments, args.port)
                )
        finally:
            for key, value in prior.items():
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value
    summaries = {
        arm: {
            query_type: aggregate(
                [
                    row
                    for row in result_rows
                    if row["arm"] == arm and row["query_type"] == query_type
                ]
            )
            for query_type in ("current", "vague", "history", "control")
        }
        for arm in ARMS
    }
    result = {
        "schema_version": 1,
        "split": args.split,
        "k": 8,
        "model": model_marker,
        "cases": len(fixtures),
        "arms": summaries,
        "results": result_rows,
    }
    (output / "results.json").write_text(
        json.dumps(result, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    for arm, types in summaries.items():
        print(
            f"{arm}: "
            + ", ".join(
                f"{kind} top1={values['top1']}/{values['queries']} "
                f"top8={values['top8']} opposite={values['opposite_before_target']}"
                for kind, values in types.items()
            )
        )


def main(argv=None):
    try:
        run(parse_args(argv))
    except (OSError, ValueError, TypeError, KeyError, RuntimeError) as error:
        print(f"reply-versions-bench: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
