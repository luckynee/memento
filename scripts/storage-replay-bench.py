#!/usr/bin/env python3

import argparse
import contextlib
import importlib.util
import json
import os
import pathlib
import random
import socket
import sqlite3
import subprocess
import tempfile
import time

REPO = pathlib.Path(__file__).resolve().parent.parent
MAX_BATCH_ITEMS = 64
MAX_QUESTION_BATCH = 10
MAX_QUESTION_CHARS = 1500
MAX_QUESTIONS = {"tool_cut": 150, "tool_kept": 100, "background": None, "prose": 150}
MAX_SPECIFIC_ANSWER_SEGMENTS = 5


def load_retrieval_bench():
    spec = importlib.util.spec_from_file_location(
        "retrieval_bench", REPO / "scripts/retrieval-bench.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def write_json(path, value):
    with path.open("x", encoding="utf-8") as destination:
        json.dump(value, destination, ensure_ascii=False, indent=2)
        destination.write("\n")


def write_jsonl(path, values):
    with path.open("x", encoding="utf-8") as destination:
        for value in values:
            destination.write(json.dumps(value, ensure_ascii=False) + "\n")


def read_jsonl(path):
    with path.open(encoding="utf-8") as source:
        return [json.loads(line) for line in source if line.strip()]


def open_history_database(path):
    database = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
    database.row_factory = sqlite3.Row
    return database


def project_for_directory(directory, projects):
    resolved = pathlib.Path(directory).expanduser().resolve()
    return next((project for project in projects if resolved == project), None)


def rebuild_messages(message_rows, part_rows):
    parts_by_message = {}
    for message_id, ordinal, data in sorted(
        part_rows, key=lambda row: (row[0], row[1])
    ):
        parts_by_message.setdefault(message_id, []).append(json.loads(data))
    messages = []
    for message_id, message_type, sequence, data in sorted(
        message_rows, key=lambda row: (row[2], row[0])
    ):
        message = json.loads(data)
        message.update(
            id=message_id,
            type=message_type,
            content=parts_by_message.get(message_id, []),
        )
        messages.append(message)
    return messages


def export_history(args):
    output = args.out.resolve()
    export_root = output / "export" / args.label
    export_root.mkdir(parents=True, mode=0o700)
    projects = [path.resolve() for path in args.projects]
    sessions = []
    with contextlib.closing(open_history_database(args.opencode_db)) as database:
        rows = database.execute(
            "SELECT id, directory FROM session_v2 ORDER BY id"
        ).fetchall()
        selected = []
        for row in rows:
            directory = pathlib.Path(row["directory"]).expanduser().resolve()
            project = project_for_directory(directory, projects)
            if project is not None:
                selected.append((row["id"], str(project)))
        for session_id, project in sorted(selected):
            message_rows = database.execute(
                "SELECT id, type, seq, data FROM session_message "
                "WHERE session_id = ? ORDER BY seq, id",
                (session_id,),
            ).fetchall()
            messages_for_rebuild = []
            parts_for_rebuild = []
            for message_row in message_rows:
                messages_for_rebuild.append(
                    (
                        message_row["id"],
                        message_row["type"],
                        message_row["seq"],
                        message_row["data"],
                    )
                )
                parts = database.execute(
                    "SELECT message_id, ordinal, data FROM session_part "
                    "WHERE message_id = ? ORDER BY ordinal",
                    (message_row["id"],),
                ).fetchall()
                parts_for_rebuild.extend(
                    (part["message_id"], part["ordinal"], part["data"])
                    for part in parts
                )
            messages = rebuild_messages(messages_for_rebuild, parts_for_rebuild)
            mapped = map_messages(args.adapter_src, messages)
            write_jsonl(export_root / f"{session_id}.jsonl", mapped)
            sessions.append(
                {
                    "session": session_id,
                    "project": project,
                    "item_count": len(mapped),
                }
            )
    write_json(export_root / "sessions.json", sessions)
    print(
        f"sessions={len(sessions)} items={sum(row['item_count'] for row in sessions)}"
    )
    for project in projects:
        count = sum(row["project"] == str(project) for row in sessions)
        print(f"project={project} sessions={count}")


def map_messages(adapter_src, messages):
    adapter_src = adapter_src.resolve()
    with tempfile.TemporaryDirectory(prefix="memento-map-") as temporary:
        bridge = pathlib.Path(temporary) / "map.mjs"
        bridge.write_text(
            "import { mapMessage } from "
            + json.dumps((adapter_src / "transcript.ts").as_uri())
            + ";\n"
            + "let input = ''; for await (const chunk of Bun.stdin.stream()) "
            + "input += new TextDecoder().decode(chunk);\n"
            + "const messages = JSON.parse(input);\n"
            + "console.log(JSON.stringify(messages.flatMap(mapMessage)));\n",
            encoding="utf-8",
        )
        result = subprocess.run(
            ["bun", str(bridge)],
            input=json.dumps(messages),
            text=True,
            capture_output=True,
            check=True,
            cwd=adapter_src,
        )
    parsed = json.loads(result.stdout)
    if not isinstance(parsed, list):
        raise TypeError("adapter mapping did not return an item list")
    return parsed


def load_sessions(path):
    with path.open(encoding="utf-8") as source:
        return sorted(json.load(source), key=lambda item: item["session"])


def daemon_with_model(bench, binary, database, port, model):
    original = bench.daemon

    @contextlib.contextmanager
    def configured_daemon(binary_path, database_path, daemon_port):
        previous = os.environ.get("MEMENTO_EMBEDDING_MODEL")
        os.environ["MEMENTO_EMBEDDING_MODEL"] = str(model)
        try:
            with original(binary_path, database_path, daemon_port) as process:
                yield process
        finally:
            if previous is None:
                os.environ.pop("MEMENTO_EMBEDDING_MODEL", None)
            else:
                os.environ["MEMENTO_EMBEDDING_MODEL"] = previous

    return configured_daemon(binary, database, port)


def store_export(args):
    root = args.out.resolve()
    export_root = root / "export" / args.label
    sessions = load_sessions(export_root / "sessions.json")
    store_root = root / "store"
    store_root.mkdir(mode=0o700, exist_ok=True)
    database = store_root / f"{args.label}.db"
    database.touch(mode=0o600, exist_ok=False)
    bench = load_retrieval_bench()
    total = 0
    batch_seconds = []
    with daemon_with_model(
        bench,
        args.binary.resolve(),
        database,
        args.port,
        args.embedding_model.resolve(),
    ):
        for session in sessions:
            items = read_jsonl(export_root / f"{session['session']}.jsonl")
            for start in range(0, len(items), MAX_BATCH_ITEMS):
                started = time.perf_counter()
                response = bench.request_json(
                    args.port,
                    "/v1/ingest",
                    {
                        "harness": "opencode",
                        "project": session["project"],
                        "session": session["session"],
                        "items": items[start : start + MAX_BATCH_ITEMS],
                    },
                    timeout=120,
                )
                batch_seconds.append(time.perf_counter() - started)
                total += response.get("segments", 0)
    ordered_seconds = sorted(batch_seconds)
    write_json(
        store_root / f"{args.label}.json",
        {
            "sessions": len(sessions),
            "items": sum(row["item_count"] for row in sessions),
            "segments": total,
            "batches": len(ordered_seconds),
            "batch_seconds_total": round(sum(ordered_seconds), 3),
            "batch_seconds_p95": round(
                ordered_seconds[int(len(ordered_seconds) * 0.95)], 3
            )
            if ordered_seconds
            else 0,
            "batch_seconds_max": round(max(ordered_seconds), 3)
            if ordered_seconds
            else 0,
            "batches_over_60_seconds": sum(value > 60 for value in ordered_seconds),
        },
    )


def generate_targets(args):
    root = args.out.resolve()
    old_export = root / "export" / args.labels[0]
    new_export = root / "export" / args.labels[1]
    old_items = indexed_items(old_export)
    new_items = indexed_items(new_export)
    candidates = {group: [] for group in MAX_QUESTIONS}
    for key, (session, project, item) in new_items.items():
        tool = item.get("tool")
        common = {
            "session": session,
            "project": project,
            "source_id": item["source_id"],
        }
        if (
            key not in old_items
            and item["role"] == "tool"
            and tool
            and tool["name"] == "shell"
        ):
            raw = tool.get("output") or ""
            if raw:
                candidates["background"].append(
                    {**common, "excerpt": raw[:MAX_QUESTION_CHARS]}
                )
        if item["role"] == "tool" and tool and tool["name"] == "shell":
            raw = tool.get("output") or ""
            if len(raw) > 400:
                candidates["tool_cut"].append(
                    {**common, "excerpt": raw[:-400][-MAX_QUESTION_CHARS:]}
                )
                candidates["tool_kept"].append({**common, "excerpt": raw[-400:]})
        if item["role"] == "assistant" and len(item.get("text", "")) >= 200:
            candidates["prose"].append(
                {**common, "excerpt": item["text"][:MAX_QUESTION_CHARS]}
            )
    targets = []
    for group, rows in candidates.items():
        ordered = sample_targets(
            rows, MAX_QUESTIONS[group], args.seed + list(candidates).index(group)
        )
        for index, candidate in enumerate(ordered):
            targets.append({"id": f"{group}-{index:04d}", "group": group, **candidate})
    write_jsonl(root / "targets.jsonl", targets)


def sample_targets(rows, limit, seed):
    ordered = sorted(
        rows, key=lambda row: (row["session"], row["source_id"], row["excerpt"])
    )
    if limit is not None and len(ordered) > limit:
        ordered = random.Random(seed).sample(ordered, limit)
    return sorted(
        ordered, key=lambda row: (row["session"], row["source_id"], row["excerpt"])
    )


def indexed_items(export_root):
    result = {}
    for session in load_sessions(export_root / "sessions.json"):
        for item in read_jsonl(export_root / f"{session['session']}.jsonl"):
            result[(session["session"], item["source_id"])] = (
                session["session"],
                session["project"],
                item,
            )
    return result


def valid_answer(excerpt, answer):
    return isinstance(answer, str) and 4 <= len(answer) <= 80 and answer in excerpt


def normalized_text(value):
    return " ".join(value.split())


def rank_answer(hits, answer):
    expected = normalized_text(answer)
    return next(
        (
            rank
            for rank, hit in enumerate(hits, start=1)
            if expected in normalized_text(hit.get("text", ""))
        ),
        None,
    )


def evaluate_rule(old, new):
    groups = ("tool_cut", "prose", "tool_kept")
    if any(group not in old or group not in new for group in groups):
        return False, {group: group in old and group in new for group in groups}
    conditions = {
        "tool_cut": new["tool_cut"]["top8"] - old["tool_cut"]["top8"] >= 10,
        "prose": old["prose"]["top8"] - new["prose"]["top8"] <= 2,
        "tool_kept": old["tool_kept"]["top8"] - new["tool_kept"]["top8"] <= 2,
    }
    return all(conditions.values()), conditions


def question_error_map(targets, generated):
    expected = {target["id"]: target for target in targets}
    if not isinstance(generated, list):
        return {}, {target["id"]: "response is not a JSON array" for target in targets}
    valid = {}
    errors = {}
    for row in generated:
        if not isinstance(row, dict) or not isinstance(row.get("id"), str):
            continue
        target = expected.get(row["id"])
        if target is None:
            continue
        question = row.get("question")
        answer = row.get("answer")
        if not isinstance(question, str) or not question.strip():
            errors[row["id"]] = "missing or empty question"
        elif not valid_answer(target["excerpt"], answer):
            errors[row["id"]] = (
                "answer must be a 4-80 character exact excerpt substring"
            )
        else:
            valid[row["id"]] = {
                "id": row["id"],
                "question": question.strip(),
                "answer": answer,
            }
    for target in targets:
        if target["id"] not in valid and target["id"] not in errors:
            errors[target["id"]] = "target id missing from response"
    return valid, errors


def target_question_row(target, generated):
    return {
        "id": target["id"],
        "group": target["group"],
        "session": target["session"],
        "project": target["project"],
        "source_id": target["source_id"],
        "question": generated["question"],
        "answer": generated["answer"],
    }


def question_prompt(targets):
    payload = [{"id": target["id"], "excerpt": target["excerpt"]} for target in targets]
    return (
        "Each target is an excerpt from an AI coding agent's past session. For each "
        "target, pick one specific fact in the excerpt that a later agent could need "
        "(a number, count, version, identifier, path, name, error or distinctive "
        "phrase) and write one natural question that agent would ask via "
        "memory_search to recover it, without copying identifiers verbatim unless "
        "that is the natural way to ask. Also write answer: the fact itself as an "
        "exact substring of its excerpt, 4 to 80 characters, never generic words "
        "such as status labels or common commands. Do not use tools. Return only a "
        "JSON array with id, question, answer.\n"
        + json.dumps(payload, ensure_ascii=False)
    )


def run_question_model(model, config, work_dir, prompt):
    environment = os.environ.copy()
    environment["XDG_CONFIG_HOME"] = str(config.resolve())
    environment["MEMENTO_URL"] = "http://127.0.0.1:9"
    result = subprocess.run(
        [
            "opencode",
            "run",
            "--standalone",
            "--archived",
            "--format",
            "json",
            "--agent",
            "build",
            "--model",
            model,
            prompt,
        ],
        cwd=work_dir,
        env=environment,
        text=True,
        capture_output=True,
        check=True,
    )
    texts = []
    for line in result.stdout.splitlines():
        try:
            value = json.loads(line)
        except json.JSONDecodeError:
            continue
        if isinstance(value, dict) and value.get("type") == "text":
            text = value.get("part", {}).get("text")
            if isinstance(text, str):
                texts.append(text)
    if not texts:
        raise ValueError("question model returned no text")
    (work_dir / "last-response.txt").write_text(texts[-1], encoding="utf-8")
    return extract_json_array(texts[-1])


def extract_json_array(text):
    start = text.find("[")
    end = text.rfind("]")
    if start < 0 or end < start:
        raise ValueError("question model response has no JSON array")
    value = json.loads(text[start : end + 1])
    if not isinstance(value, list):
        raise TypeError("question model response is not a JSON array")
    return value


def generate_or_empty(model, config, work_dir, prompt):
    try:
        return run_question_model(model, config, work_dir, prompt), None
    except (ValueError, TypeError, subprocess.CalledProcessError) as error:
        return [], str(error)[:300]


def write_atomic_json(path, value):
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    with temporary.open("x", encoding="utf-8") as destination:
        json.dump(value, destination, ensure_ascii=False, indent=2)
        destination.write("\n")
        destination.flush()
        os.fsync(destination.fileno())
    temporary.replace(path)


def write_atomic_jsonl(path, rows):
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    with temporary.open("x", encoding="utf-8") as destination:
        for row in rows:
            destination.write(json.dumps(row, ensure_ascii=False) + "\n")
        destination.flush()
        os.fsync(destination.fileno())
    temporary.replace(path)


def question_batch_path(root, index):
    return root / "questions" / f"batch-{index:04d}.json"


def generate_questions(args):
    root = args.out.resolve()
    target_rows = read_jsonl(root / "targets.jsonl")
    question_root = root / "questions"
    question_root.mkdir(mode=0o700, exist_ok=True)
    metadata_path = question_root / "metadata.json"
    if metadata_path.exists():
        if (
            json.loads(metadata_path.read_text(encoding="utf-8")).get("model")
            != args.model
        ):
            raise ValueError("questions already belong to a different model")
    else:
        write_atomic_json(metadata_path, {"model": args.model})
    dropped_path = root / "dropped.jsonl"
    dropped = read_jsonl(dropped_path) if dropped_path.exists() else []
    dropped_ids = {row["id"] for row in dropped}
    with tempfile.TemporaryDirectory(prefix="memento-question-") as temporary:
        work_dir = pathlib.Path(temporary)
        for start in range(0, len(target_rows), MAX_QUESTION_BATCH):
            batch_index = start // MAX_QUESTION_BATCH
            output_path = question_batch_path(root, batch_index)
            if output_path.exists():
                continue
            batch = target_rows[start : start + MAX_QUESTION_BATCH]
            pending = [target for target in batch if target["id"] not in dropped_ids]
            if not pending:
                write_atomic_json(output_path, [])
                continue
            prompt = question_prompt(pending)
            generated, failure = generate_or_empty(
                args.model, args.opencode_config, work_dir, prompt
            )
            valid, errors = question_error_map(pending, generated)
            if failure:
                errors = {target["id"]: failure for target in pending}
            if errors:
                retry_prompt = (
                    prompt
                    + "\nRetry only these targets and fix each specific error:\n"
                    + json.dumps(errors, ensure_ascii=False)
                )
                retry_generated, retry_failure = generate_or_empty(
                    args.model, args.opencode_config, work_dir, retry_prompt
                )
                retry_valid, retry_errors = question_error_map(pending, retry_generated)
                if retry_failure:
                    retry_errors = {
                        target["id"]: retry_failure
                        for target in pending
                        if target["id"] not in valid
                    }
                valid.update(retry_valid)
                errors = {
                    target_id: reason
                    for target_id, reason in retry_errors.items()
                    if target_id not in valid
                }
            batch_rows = [
                target_question_row(target, valid[target["id"]])
                for target in pending
                if target["id"] in valid
            ]
            for target_id, reason in errors.items():
                dropped.append({"id": target_id, "reason": reason})
                dropped_ids.add(target_id)
            if errors:
                write_atomic_jsonl(dropped_path, dropped)
            write_atomic_json(output_path, batch_rows)
    question_count = sum(
        len(json.loads(path.read_text(encoding="utf-8")))
        for path in sorted(question_root.glob("batch-*.json"))
    )
    print(
        f"questions={question_count} dropped={len(dropped)} targets={len(target_rows)}"
    )


def read_segment_texts(path, session):
    with contextlib.closing(
        sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)
    ) as database:
        return [
            row[0]
            for row in database.execute(
                "SELECT text FROM segments WHERE session = ?", (session,)
            )
        ]


def free_port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def summarize_scores(results):
    summary = {}
    for label in sorted({row["label"] for row in results}):
        summary[label] = {}
        for group in MAX_QUESTIONS:
            rows = [
                row
                for row in results
                if row["label"] == label and row["group"] == group
            ]
            count = len(rows)
            summary[label][group] = {
                "n": count,
                "top8": 100
                * sum(row["rank"] is not None and row["rank"] <= 8 for row in rows)
                / count
                if count
                else 0,
                "top50": 100 * sum(row["rank"] is not None for row in rows) / count
                if count
                else 0,
                "stored": 100 * sum(row["stored"] for row in rows) / count
                if count
                else 0,
            }
    return summary


def answer_occurrences(database, questions):
    connection = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    try:
        texts_by_project = {}
        for project, text in connection.execute("SELECT project, text FROM segments"):
            texts_by_project.setdefault(project, []).append(normalized_text(text))
    finally:
        connection.close()
    return {
        question["id"]: sum(
            normalized_text(question["answer"]) in text
            for text in texts_by_project.get(question["project"], [])
        )
        for question in questions
    }


def score_exports(args):
    root = args.out.resolve()
    question_root = root / "questions"
    questions = [
        row
        for path in sorted(question_root.glob("batch-*.json"))
        for row in json.loads(path.read_text(encoding="utf-8"))
    ]
    occurrences = answer_occurrences(root / "store" / f"{args.labels[1]}.db", questions)
    result_rows = []
    bench = load_retrieval_bench()
    for index, label in enumerate(args.labels):
        source = root / "store" / f"{label}.db"
        binary = (args.binary_old, args.binary_new)[index].resolve()
        with tempfile.TemporaryDirectory(prefix="memento-score-") as temporary:
            copy = pathlib.Path(temporary) / "copy.db"
            bench.copy_database(source, copy)
            port = free_port()
            with daemon_with_model(
                bench,
                binary,
                copy,
                port,
                args.embedding_model.resolve(),
            ):
                for question in questions:
                    response = bench.request_json(
                        port,
                        "/v1/search",
                        {
                            "harness": "opencode",
                            "project": question["project"],
                            "session": "",
                            "query": question["question"],
                            "scope": "project",
                            "k": 50,
                        },
                        timeout=120,
                    )
                    rank = rank_answer(response.get("hits", []), question["answer"])
                    stored = any(
                        normalized_text(question["answer"]) in normalized_text(text)
                        for text in read_segment_texts(source, question["session"])
                    )
                    result_rows.append(
                        {
                            "label": label,
                            "id": question["id"],
                            "group": question["group"],
                            "rank": rank,
                            "stored": stored,
                            "answer": question["answer"],
                            "answer_segments": occurrences[question["id"]],
                            "specific": occurrences[question["id"]]
                            <= MAX_SPECIFIC_ANSWER_SEGMENTS,
                        }
                    )
    scores_root = root / "scores"
    scores_root.mkdir(mode=0o700, exist_ok=True)
    write_jsonl(scores_root / "results.jsonl", result_rows)
    all_summary = summarize_scores(result_rows)
    summary = summarize_scores([row for row in result_rows if row["specific"]])
    write_json(
        scores_root / "summary.json",
        {"specific": summary, "all": all_summary},
    )
    print("all questions:")
    for label in args.labels:
        for group in MAX_QUESTIONS:
            values = all_summary[label][group]
            print(
                f"  {group},{label},{values['n']},{values['top8']:.1f},"
                f"{values['top50']:.1f},{values['stored']:.1f}"
            )
    print(
        f"specific questions (answer in at most {MAX_SPECIFIC_ANSWER_SEGMENTS} segments):"
    )
    accepted, conditions = evaluate_rule(
        summary[args.labels[0]], summary[args.labels[1]]
    )
    print("group,label,n,top-8 %,top-50 %,stored %")
    for label in args.labels:
        for group in MAX_QUESTIONS:
            values = summary[label][group]
            print(
                f"{group},{label},{values['n']},{values['top8']:.1f},"
                f"{values['top50']:.1f},{values['stored']:.1f}"
            )
    print("ADOPT" if accepted else "REJECT")
    for name, passed in conditions.items():
        print(f"{name}: {'pass' if passed else 'fail'}")


def main():
    parser = argparse.ArgumentParser()
    commands = parser.add_subparsers(dest="command", required=True)
    export = commands.add_parser("export")
    export.add_argument("--opencode-db", type=pathlib.Path, required=True)
    export.add_argument("--projects", type=pathlib.Path, nargs="+", required=True)
    export.add_argument("--adapter-src", type=pathlib.Path, required=True)
    export.add_argument("--label", required=True)
    export.add_argument("--out", type=pathlib.Path, required=True)
    store = commands.add_parser("store")
    store.add_argument("--binary", type=pathlib.Path, required=True)
    store.add_argument("--embedding-model", type=pathlib.Path, required=True)
    store.add_argument("--label", required=True)
    store.add_argument("--out", type=pathlib.Path, required=True)
    store.add_argument("--port", type=int, default=18477)
    targets = commands.add_parser("targets")
    targets.add_argument("--out", type=pathlib.Path, required=True)
    targets.add_argument("--labels", nargs=2, required=True)
    targets.add_argument("--seed", type=int, default=33)
    questions = commands.add_parser("questions")
    questions.add_argument("--out", type=pathlib.Path, required=True)
    questions.add_argument("--model", required=True)
    questions.add_argument("--opencode-config", type=pathlib.Path, required=True)
    score = commands.add_parser("score")
    score.add_argument("--out", type=pathlib.Path, required=True)
    score.add_argument("--labels", nargs=2, required=True)
    score.add_argument("--embedding-model", type=pathlib.Path, required=True)
    score.add_argument("--binary-old", type=pathlib.Path, required=True)
    score.add_argument("--binary-new", type=pathlib.Path, required=True)
    args = parser.parse_args()
    if args.command == "export":
        export_history(args)
    elif args.command == "store":
        store_export(args)
    elif args.command == "targets":
        generate_targets(args)
    elif args.command == "questions":
        generate_questions(args)
    elif args.command == "score":
        score_exports(args)


if __name__ == "__main__":
    main()
