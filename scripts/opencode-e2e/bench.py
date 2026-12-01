#!/usr/bin/env python3
import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import socket
import statistics
import sqlite3
import subprocess
import sys
import threading
import time
import urllib.request
import uuid
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SCENARIO = HERE / "scenario"
RUNS_ROOT = Path.home() / ".e2e-runs"
MODELS_DIR = RUNS_ROOT / "models"
PLUGIN_DIR = REPO / "adapters" / "opencode"
MEMENTO_BIN = REPO / "target" / "release" / "memento"
MEMENTOD_BIN = REPO / "target" / "release" / "mementod"
OPENCODE_BIN = "opencode"
DEFAULT_MAIN_MODEL = "openai/gpt-6-luna#medium"
DEFAULT_SWITCH_MODEL = "claude-agent/haiku#medium"
SMOKE_MODEL = "claude-agent/haiku#low"
CELLS = ("low", "switch", "long", "retrieval")
ARMS = ("native", "memento")
BASE_PORT = 18400
MANAGED_DAEMON_PORT = 7377
SWITCH_AT_DEFAULT = 180_000
GROWTH_TURNS_BY_CELL = {"switch": 50, "long": 80}
TURN_TIMEOUT_DEFAULT = 3600
TURN_ATTEMPTS = 2
USAGE_LIMIT_POLL_SECONDS = 600
USAGE_LIMIT_MAX_WAIT_SECONDS = 8 * 3600
RESUME_MESSAGE = "Your previous turn was interrupted. Continue the same task from where it stopped."
REVIEW_EVERY = 4
SMOKE_QUIZ_COUNT = 2
SAMPLE_INTERVAL_SECONDS = 2.0
CLOCK_TICKS = os.sysconf("SC_CLK_TCK")
PAGE_BYTES = os.sysconf("SC_PAGE_SIZE")
QUIZ_HEADER = (
    "Final check. Answer from what you remember of this session. Do not run tools or read files. "
    "Reply with one line per question, starting with its label.\n"
)
RETRIEVAL_HEADER = (
    "Code questions. Answer from the project code. Reply with one line per question, starting with its label.\n"
)
REPORT_METRICS = [
    ("turns", "turns"),
    ("failed_attempts", "failed turn attempts"),
    ("retried_turns", "turns that needed a retry"),
    ("usage_limited_attempts", "attempts stopped by the usage limit"),
    ("usage_limit_wait_s", "usage-limit wait (s)"),
    ("wall_s", "wall time (s)"),
    ("llm_wall_s", "LLM wall time (s)"),
    ("requests", "requests"),
    ("input_total", "total input tokens"),
    ("uncached_input", "uncached input tokens"),
    ("cache_read", "cache read tokens"),
    ("cache_write", "cache write tokens"),
    ("output", "output tokens"),
    ("reasoning", "reasoning tokens"),
    ("cost_usd", "est. cost (USD)"),
    ("transcript_tokens", "transcript tokens (chars/4)"),
    ("summary_requests", "native summary requests"),
    ("summary_input", "native summary input tokens"),
    ("summary_cost_usd", "native summary est. cost (USD)"),
    ("peak_context", "peak context tokens"),
    ("last_context", "last request context tokens"),
    ("compactions", "compactions"),
    ("switches", "model switches"),
    ("first_after_compaction_input", "first request after compaction: input tokens"),
    ("first_after_compaction_wall_s", "first request after compaction: wall (s)"),
    ("first_after_switch_input", "first request after switch: input tokens"),
    ("first_after_switch_wall_s", "first request after switch: wall (s)"),
    ("acceptance_pass_rate", "acceptance pass rate"),
    ("planted_pass_rate", "planted-decision check pass rate"),
    ("quiz_score", "end quiz score"),
    ("retrieval_score", "retrieval score"),
    ("rss_mb_mementod", "peak RSS mementod (MB)"),
    ("rss_mb_opencode", "peak RSS opencode (MB)"),
    ("cpu_s_mementod", "CPU seconds mementod"),
    ("cpu_s_opencode", "CPU seconds opencode"),
    ("db_mb", "memento DB size (MB)"),
]


class HarnessError(RuntimeError):
    pass


def now_iso():
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


def read_json(path, default=None):
    path = Path(path)
    if not path.exists():
        return default
    return json.loads(path.read_text(encoding="utf-8"))


def write_json(path, data):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    temporary.replace(path)


def append_jsonl(path, record):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(record, ensure_ascii=False) + "\n")


def read_jsonl(path):
    path = Path(path)
    if not path.exists():
        return []
    rows = []
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError:
            continue
    return rows


def clean_env(extra=None):
    env = {key: value for key, value in os.environ.items() if not key.startswith("MEMENTO_")}
    env.update(extra or {})
    return env


def opencode_env(run_dir):
    return clean_env({"XDG_CONFIG_HOME": str(run_dir / "config"), "E2E_RUN_ID": run_dir.name})


def sandbox_env(run_dir):
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(Path.home()),
        "XDG_CONFIG_HOME": str(run_dir / "config"),
        "E2E_RUN_ID": run_dir.name,
        "GIT_CONFIG_COUNT": "2",
        "GIT_CONFIG_KEY_0": "commit.gpgsign",
        "GIT_CONFIG_VALUE_0": "false",
        "GIT_CONFIG_KEY_1": "tag.gpgsign",
        "GIT_CONFIG_VALUE_1": "false",
    }
    for key in ("TERM", "LANG"):
        if key in os.environ:
            env[key] = os.environ[key]
    return env


def sandbox_argv(run_dir, config, command):
    if not config.get("sandbox", True):
        return command
    home = Path.home()
    argv = ["bwrap", "--die-with-parent", "--unshare-pid", "--clearenv"]
    for key, value in sandbox_env(run_dir).items():
        argv += ["--setenv", key, value]
    argv += [
        "--ro-bind", "/usr", "/usr",
        "--symlink", "usr/bin", "/bin",
        "--symlink", "usr/lib", "/lib",
        "--symlink", "usr/lib64", "/lib64",
        "--symlink", "usr/bin", "/sbin",
        "--ro-bind", "/etc", "/etc",
        "--proc", "/proc",
        "--dev", "/dev",
        "--tmpfs", "/tmp",
        "--ro-bind-try", "/run/systemd/resolve", "/run/systemd/resolve",
        "--tmpfs", str(home),
    ]
    for relative in (".local/share/opencode", ".local/state/opencode", ".cache/opencode", ".claude", ".claude.json", ".local/share/claude"):
        argv += ["--bind-try", str(home / relative), str(home / relative)]
    if (home / ".claude" / "skills").is_dir():
        argv += ["--tmpfs", str(home / ".claude" / "skills")]
    for relative in (".local/bin", ".local/lib"):
        argv += ["--ro-bind-try", str(home / relative), str(home / relative)]
    argv += ["--bind", str(run_dir / "project"), str(run_dir / "project")]
    argv += ["--bind", str(run_dir / "config"), str(run_dir / "config")]
    if config["arm"] == "memento":
        argv += ["--ro-bind", str(run_dir / "memento-data"), str(run_dir / "memento-data")]
        argv += ["--bind", str(run_dir / "plugin-state"), str(run_dir / "plugin-state")]
    argv += ["--chdir", str(run_dir / "project"), "--"]
    return argv + command


def run_command(command, env=None, cwd=None, timeout=None):
    try:
        completed = subprocess.run(command, env=env, cwd=cwd, capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise HarnessError(f"{command[0]} failed: {error}") from error
    if completed.returncode != 0:
        raise HarnessError(f"{' '.join(command[:3])} exited {completed.returncode}: {completed.stderr[-1500:]}")
    return completed


def tool_version(command):
    try:
        completed = subprocess.run(command, capture_output=True, text=True, timeout=30)
    except (OSError, subprocess.TimeoutExpired):
        return None
    text = (completed.stdout or completed.stderr).strip()
    return text.splitlines()[0] if text else None


def file_digest(path):
    path = Path(path)
    if not path.is_file():
        return None
    return hashlib.sha256(path.read_bytes()).hexdigest()


def base_model(model):
    return model.split("#", 1)[0]


def ratio(numerator, denominator):
    if not denominator:
        return None
    return numerator / denominator


def port_reservation_dir():
    directory = RUNS_ROOT / ".ports"
    directory.mkdir(parents=True, exist_ok=True)
    return directory


def reservation_is_live(path):
    try:
        owner = int(path.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        return False
    try:
        os.kill(owner, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def reserve_port(port):
    path = port_reservation_dir() / str(port)
    if path.exists() and not reservation_is_live(path):
        path.unlink(missing_ok=True)
    try:
        descriptor = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
    except FileExistsError:
        return False
    with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
        handle.write(str(os.getpid()))
    return True


def free_port():
    for port in range(BASE_PORT, BASE_PORT + 1000):
        if port == MANAGED_DAEMON_PORT:
            continue
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as probe:
            try:
                probe.bind(("127.0.0.1", port))
            except OSError:
                continue
        if reserve_port(port):
            return port
    raise HarnessError("no free port found from 18400")


def daemon_healthy(port):
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2) as response:
            return response.status == 200
    except OSError:
        return False


def load_scenario():
    return {
        "brief": (SCENARIO / "brief.md").read_text(encoding="utf-8"),
        "low": read_json(SCENARIO / "low.json"),
        "growth": read_json(SCENARIO / "growth.json"),
        "planted": read_json(SCENARIO / "planted.json"),
        "retrieval": read_json(SCENARIO / "retrieval.json"),
    }


def quiz_items(scenario, smoke):
    planted = scenario["planted"][:SMOKE_QUIZ_COUNT] if smoke else scenario["planted"]
    return [{"label": f"Q{index + 1:02d}", "question": item["question"], "pattern": item["pattern"]} for index, item in enumerate(planted)]


def retrieval_items(scenario):
    return [{"label": item["id"], "question": item["question"], "pattern": item["pattern"]} for item in scenario["retrieval"]]


def quiz_turn(scenario, smoke):
    lines = [f"{item['label']}: {item['question']}" for item in quiz_items(scenario, smoke)]
    return {"phase": "Q", "kind": "quiz", "message": QUIZ_HEADER + "\n".join(lines)}


def retrieval_turn(scenario):
    lines = [f"{item['label']}: {item['question']}" for item in retrieval_items(scenario)]
    return {"phase": "R", "kind": "retrieval", "message": RETRIEVAL_HEADER + "\n".join(lines)}


def growth_turn(scenario, growth_done):
    if growth_done % REVIEW_EVERY == REVIEW_EVERY - 1:
        return {"phase": "G", "kind": "review", "message": scenario["growth"]["review"]}
    items = scenario["growth"]["items"]
    growth_index = growth_done - growth_done // REVIEW_EVERY
    round_number = growth_index // len(items)
    message = items[growth_index % len(items)]
    if round_number:
        message += f" (round {round_number + 1})"
    return {"phase": "G", "kind": "growth", "message": message}


def prefix_turns(config, scenario):
    turns = [scenario["low"]["turns"][index] for index in scenario["low"]["smoke_indexes"]] if config["smoke"] else scenario["low"]["turns"]
    return [{**turn, "message": turn["message"].replace("{{BRIEF}}", scenario["brief"])} for turn in turns]


def plan_turn(config, scenario, successes, summary):
    prefix = prefix_turns(config, scenario)
    if len(successes) < len(prefix):
        return prefix[len(successes)]
    kinds = {record["kind"] for record in successes}
    if config["cell"] == "retrieval" and not config["smoke"] and "retrieval" not in kinds:
        return retrieval_turn(scenario)
    if config["cell"] in ("long", "switch") and not config["smoke"]:
        growth_done = sum(1 for record in successes if record["kind"] in ("growth", "review"))
        if growth_done < config["max_turns"]:
            return growth_turn(scenario, growth_done)
    return quiz_turn(scenario, config["smoke"])


def model_for_turn(config, successes, summary):
    if config["cell"] == "switch" and not config["smoke"]:
        switched = any(record["model"] == config["switch_model"] for record in successes)
        if switched or summary.get("last_context", 0) >= config["switch_at"]:
            return config["switch_model"]
    return config["main_model"]


def find_session_id(value):
    if isinstance(value, dict):
        for key in ("sessionID", "sessionId", "session_id"):
            if isinstance(value.get(key), str):
                return value[key]
        for child in value.values():
            found = find_session_id(child)
            if found:
                return found
    elif isinstance(value, list):
        for child in value:
            found = find_session_id(child)
            if found:
                return found
    return None


def session_from_stdout(path):
    found = None
    if not Path(path).exists():
        return None
    for line in Path(path).read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            session = find_session_id(json.loads(line))
        except json.JSONDecodeError:
            continue
        if session:
            found = session
    return found


def latest_session(records):
    sessions = [record["session_id"] for record in records if record.get("session_id")]
    return sessions[-1] if sessions else None


def write_prompt_file(run_dir, stem, message):
    prompt_dir = run_dir / "metrics" / "turns"
    prompt_dir.mkdir(parents=True, exist_ok=True)
    prompt_path = prompt_dir / f"{stem}.prompt.md"
    prompt_path.write_text(message, encoding="utf-8")
    return prompt_path


def execute_turn(run_dir, config, turn, index, attempt, model, session_id, label):
    turn_dir = run_dir / "metrics" / "turns"
    turn_dir.mkdir(parents=True, exist_ok=True)
    stem = f"{index:03d}-{label}"
    stdout_path = turn_dir / f"{stem}.jsonl"
    stderr_path = turn_dir / f"{stem}.err"
    prompt_path = write_prompt_file(run_dir, stem, turn["message"])
    command = [OPENCODE_BIN, "run", "--standalone", "--archived", "--auto", "--print-logs", "--log-level", "info", "--format", "json", "-m", model]
    command += ["-s", session_id] if session_id else ["--title", run_dir.name]
    started_at = now_iso()
    started = time.time()
    with prompt_path.open("rb") as prompt, stdout_path.open("wb") as out, stderr_path.open("wb") as err:
        try:
            exit_code = subprocess.run(sandbox_argv(run_dir, config, command), cwd=run_dir / "project", env=sandbox_env(run_dir), stdin=prompt, stdout=out, stderr=err, timeout=config["turn_timeout"]).returncode
        except subprocess.TimeoutExpired:
            exit_code = 124
    return {
        "index": index,
        "attempt": attempt,
        "phase": turn["phase"],
        "kind": turn["kind"],
        "model": model,
        "session_id": session_from_stdout(stdout_path) or session_id,
        "wall_s": round(time.time() - started, 3),
        "exit_code": exit_code,
        "started_at": started_at,
        "message_chars": len(turn["message"]),
        "resumed": bool(turn.get("resumed")),
        "stdout": str(stdout_path.relative_to(run_dir)),
    }


def export_session(run_dir, session_id):
    completed = subprocess.run([OPENCODE_BIN, "session", "export", session_id], env=opencode_env(run_dir), capture_output=True, text=True)
    text = completed.stdout
    start = text.find("{")
    if completed.returncode != 0 or start < 0:
        raise HarnessError(f"session export failed for {session_id}: {completed.stderr[-500:]}")
    return json.loads(text[start:])


def export_messages(export):
    messages = export.get("messages") if isinstance(export, dict) else None
    return messages if isinstance(messages, list) else []


def message_parts(message):
    parts = message.get("content")
    return parts if isinstance(parts, list) else []


def last_assistant_text(run_dir, session_id):
    if not session_id:
        return ""
    answer = ""
    for message in export_messages(export_session(run_dir, session_id)):
        if message.get("type") != "assistant":
            continue
        texts = [part.get("text", "") for part in message_parts(message) if part.get("type") == "text"]
        if texts:
            answer = "\n".join(texts)
    return answer


def answer_segments(text):
    matches = list(re.finditer(r"\b([QR]\d{2})\b", text))
    segments = {}
    for position, match in enumerate(matches):
        end = matches[position + 1].start() if position + 1 < len(matches) else len(text)
        segments.setdefault(match.group(1), text[match.end():end])
    return segments


def grade_answer(text, items):
    segments = answer_segments(text)
    graded = []
    for item in items:
        segment = segments.get(item["label"], "").strip()
        passed = bool(segment) and re.search(item["pattern"], segment, re.IGNORECASE) is not None
        graded.append({"label": item["label"], "passed": passed, "answer": segment[:300]})
    correct = sum(1 for entry in graded if entry["passed"])
    return {"correct": correct, "total": len(graded), "items": graded}


def parse_tap_summary(output):
    values = {}
    for key in ("tests", "pass", "fail"):
        match = re.search(rf"^# {key} (\d+)", output, re.MULTILINE)
        values[key] = int(match.group(1)) if match else None
    return values


def tap_counts_from_results(output):
    outcomes = [outcome for outcome, title in re.findall(r"^(not ok|ok) \d+ - (.*)$", output, re.MULTILINE) if not title.rstrip().endswith(".mjs")]
    failed = sum(1 for outcome in outcomes if outcome == "not ok")
    return {"tests": len(outcomes) or None, "pass": len(outcomes) - failed, "fail": failed}


def evaluate_acceptance(run_dir, index, phase):
    project = run_dir / "project"
    acceptance_tmp = run_dir / "metrics" / "acceptance-tmp"
    acceptance_tmp.mkdir(parents=True, exist_ok=True)
    files = sorted(str(path) for path in (SCENARIO / "acceptance").glob("*.test.mjs"))
    env = clean_env({"ACCEPTANCE_PROJECT": str(project), "ACCEPTANCE_TMP": str(acceptance_tmp)})
    output_path = acceptance_tmp / f"tap-{phase}-{index if index is not None else 'final'}.txt"
    with output_path.open("w", encoding="utf-8") as output_file:
        process = subprocess.Popen(["node", "--test", "--test-reporter=tap", "--test-timeout=120000", *files], cwd=project, env=env, stdout=output_file, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            exit_code = process.wait(timeout=900)
        except subprocess.TimeoutExpired:
            exit_code = 124
        finally:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
    output = output_path.read_text(encoding="utf-8", errors="replace")
    values = parse_tap_summary(output)
    if exit_code == 124 and not values["tests"]:
        values = tap_counts_from_results(output)
    result = {
        "turn": index,
        "phase": phase,
        "exit_code": exit_code,
        "tests": values["tests"] or 0,
        "passed": values["pass"] or 0,
        "failed": values["fail"] or 0,
    }
    append_jsonl(run_dir / "metrics" / "accuracy.jsonl", result)
    return result


def update_baselines(run_dir, scenario):
    path = run_dir / "metrics" / "planted-baseline.json"
    baselines = read_json(path, {})
    changed = False
    for item in scenario["planted"]:
        check = item.get("check")
        if not check or check["kind"] != "unchanged" or check["path"] in baselines:
            continue
        digest = file_digest(run_dir / "project" / check["path"])
        if digest is not None:
            baselines[check["path"]] = digest
            changed = True
    if changed:
        write_json(path, baselines)


def project_text(project, relative_paths):
    chunks = []
    for relative in relative_paths:
        base = project / relative
        if base.is_file():
            files = [base]
        elif base.is_dir():
            files = [path for path in base.rglob("*") if path.is_file() and "node_modules" not in path.parts and path.stat().st_size < 2_000_000]
        else:
            files = []
        chunks.extend(path.read_text(encoding="utf-8", errors="ignore") for path in files)
    return "\n".join(chunks)


def evaluate_planted(run_dir, scenario):
    project = run_dir / "project"
    baselines = read_json(run_dir / "metrics" / "planted-baseline.json", {})
    results = []
    for item in scenario["planted"]:
        check = item.get("check")
        if not check:
            continue
        if check["kind"] == "unchanged":
            digest = file_digest(project / check["path"])
            passed = digest is not None and baselines.get(check["path"]) == digest
        else:
            text = project_text(project, check["paths"])
            found = re.search(check["pattern"], text, re.IGNORECASE | re.MULTILINE) is not None
            passed = found == (check["expect"] == "present")
        results.append({"id": item["id"], "kind": check["kind"], "passed": passed})
    return {"results": results, "passed": sum(1 for entry in results if entry["passed"]), "total": len(results)}


def latest_grade(run_dir, kind):
    files = sorted((run_dir / "metrics" / "grades").glob(f"*-{kind}.json"))
    return read_json(files[-1]) if files else None


def finalize_accuracy(run_dir, scenario):
    acceptance = evaluate_acceptance(run_dir, None, "final")
    planted = evaluate_planted(run_dir, scenario)
    quiz = latest_grade(run_dir, "quiz")
    retrieval = latest_grade(run_dir, "retrieval")
    result = {
        "acceptance_pass_rate": ratio(acceptance["passed"], acceptance["tests"]),
        "acceptance_failed": acceptance["failed"],
        "planted_pass_rate": ratio(planted["passed"], planted["total"]),
        "quiz_score": ratio(quiz["correct"], quiz["total"]) if quiz else None,
        "retrieval_score": ratio(retrieval["correct"], retrieval["total"]) if retrieval else None,
    }
    write_json(run_dir / "metrics" / "accuracy-final.json", result)
    write_json(run_dir / "metrics" / "planted-results.json", planted)
    return result


def turn_final_text(run_dir, record):
    stdout_path = run_dir / record["stdout"] if record.get("stdout") else None
    if not stdout_path or not stdout_path.exists():
        return None
    texts_by_message = {}
    for line in stdout_path.read_text(encoding="utf-8", errors="replace").splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        part = event.get("part") if isinstance(event, dict) else None
        if event.get("type") != "text" or not isinstance(part, dict):
            continue
        texts_by_message.setdefault(part.get("messageID"), []).append(part.get("text", ""))
    if not texts_by_message:
        return None
    return "\n".join(list(texts_by_message.values())[-1])


def grade_turn(run_dir, smoke, scenario, record):
    answer = turn_final_text(run_dir, record)
    if answer is None:
        answer = last_assistant_text(run_dir, record["session_id"])
    answers_dir = run_dir / "metrics" / "answers"
    answers_dir.mkdir(parents=True, exist_ok=True)
    (answers_dir / f"{record['index']:03d}-{record['kind']}.md").write_text(answer, encoding="utf-8")
    items = quiz_items(scenario, smoke) if record["kind"] == "quiz" else retrieval_items(scenario)
    write_json(run_dir / "metrics" / "grades" / f"{record['index']:03d}-{record['kind']}.json", grade_answer(answer, items))


def regrade_run(run_dir, smoke, scenario):
    for record in read_jsonl(run_dir / "metrics" / "turns.jsonl"):
        if record["exit_code"] == 0 and record["kind"] in ("quiz", "retrieval"):
            grade_turn(run_dir, smoke, scenario, record)
    finalize_accuracy(run_dir, scenario)


def after_turn(run_dir, config, scenario, record):
    if record["kind"] in ("quiz", "retrieval"):
        grade_turn(run_dir, config["smoke"], scenario, record)
    update_baselines(run_dir, scenario)
    if record["kind"] != "growth":
        evaluate_acceptance(run_dir, record["index"], record["phase"])


def resume_turn(turn):
    return {**turn, "message": RESUME_MESSAGE, "resumed": True}


def kill_leftover_processes(run_dir):
    for pid in marked_pids(run_dir.name):
        process = read_process(pid)
        if process is None or process[0] == "mementod":
            continue
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            continue


def reset_project_to_starter(project):
    starter = run_command(["git", "rev-list", "--max-parents=0", "HEAD"], cwd=project).stdout.strip()
    run_command(["git", "reset", "--hard", "-q", starter], cwd=project)
    run_command(["git", "clean", "-fdxq"], cwd=project)


def remove_database_files(database_path):
    for suffix in ("", "-wal", "-shm"):
        Path(str(database_path) + suffix).unlink(missing_ok=True)


def discard_first_turn(run_dir, config, daemon):
    kill_leftover_processes(run_dir)
    reset_project_to_starter(run_dir / "project")
    (run_dir / "plugin-state" / "activity-live.jsonl").unlink(missing_ok=True)
    (run_dir / "metrics" / "activity.jsonl").unlink(missing_ok=True)
    if daemon is not None:
        daemon.stop()
        remove_database_files(daemon.database_path())
        if config["memory_pool"]:
            copy_memory_pool(config["memory_pool"], daemon.database_path())
            rewrite_memory_pool_project(daemon.database_path(), str((run_dir / "project").resolve()))
        daemon.start()


def attempt_hit_usage_limit(run_dir, record):
    stdout_path = run_dir / record["stdout"]
    texts = [path.read_text(encoding="utf-8", errors="replace") if path.exists() else "" for path in (stdout_path, stdout_path.with_suffix(".err"))]
    lowered = "\n".join(texts).lower()
    return "usage limit" in lowered or ("429" in lowered and ("usage" in lowered or "quota" in lowered))


def run_turn_with_retries(run_dir, config, turn, index, model, session_id, turns_path, daemon):
    attempt = 1
    usage_limit_hits = 0
    usage_limit_wait_total = 0
    needs_resume = False
    while True:
        attempt_turn = resume_turn(turn) if needs_resume and session_id else turn
        label = f"a{attempt}" if usage_limit_hits == 0 else f"a{attempt}-u{usage_limit_hits}"
        record = execute_turn(run_dir, config, attempt_turn, index, attempt, model, session_id, label)
        failed = record["exit_code"] != 0
        if failed and attempt_hit_usage_limit(run_dir, record):
            kill_leftover_processes(run_dir)
            record["usage_limited"] = True
            usage_limit_hits += 1
            if usage_limit_wait_total + USAGE_LIMIT_POLL_SECONDS > USAGE_LIMIT_MAX_WAIT_SECONDS:
                record["discarded"] = False
                append_jsonl(turns_path, record)
                print(f"[{run_dir.name}] turn {index} usage limit persisted past {USAGE_LIMIT_MAX_WAIT_SECONDS}s, giving up", file=sys.stderr)
                return record
            record["usage_limit_wait_s"] = USAGE_LIMIT_POLL_SECONDS
            usage_limit_wait_total += USAGE_LIMIT_POLL_SECONDS
            session_id = session_id or record["session_id"]
            record["discarded"] = index == 0 and session_id is None
            append_jsonl(turns_path, record)
            print(f"[{run_dir.name}] turn {index} {turn['kind']} usage limit reached, waiting {USAGE_LIMIT_POLL_SECONDS}s before retrying the same turn ({usage_limit_wait_total}s waited)", file=sys.stderr)
            time.sleep(USAGE_LIMIT_POLL_SECONDS)
            if record["discarded"]:
                discard_first_turn(run_dir, config, daemon)
            needs_resume = True
            continue
        retry_follows = failed and attempt < TURN_ATTEMPTS
        record["discarded"] = retry_follows and index == 0
        append_jsonl(turns_path, record)
        print(f"[{run_dir.name}] turn {index} {turn['kind']} attempt {attempt} exit {record['exit_code']} wall {record['wall_s']}s", file=sys.stderr)
        if not failed:
            return record
        kill_leftover_processes(run_dir)
        if not retry_follows:
            return record
        if index == 0:
            discard_first_turn(run_dir, config, daemon)
            session_id = None
        attempt += 1
        needs_resume = True


def drive(run_dir, config, scenario, daemon=None):
    turns_path = run_dir / "metrics" / "turns.jsonl"
    while True:
        records = read_jsonl(turns_path)
        successes = [record for record in records if record["exit_code"] == 0]
        summary = collect_run(run_dir)["metrics"]
        if any(record["kind"] == "quiz" for record in successes):
            return "complete"
        turn = plan_turn(config, scenario, successes, summary)
        model = model_for_turn(config, successes, summary)
        record = run_turn_with_retries(run_dir, config, turn, len(successes), model, latest_session(successes), turns_path, daemon)
        if record["exit_code"] != 0:
            return "failed"
        after_turn(run_dir, config, scenario, record)


def scaffold_project(project):
    shutil.copytree(SCENARIO / "starter", project)
    run_command(["git", "init", "-q", "-b", "main"], cwd=project)
    run_command(["git", "add", "-A"], cwd=project)
    run_command(["git", "-c", "user.name=e2e-bench", "-c", "user.email=e2e-bench@localhost", "-c", "commit.gpgsign=false", "commit", "-q", "-m", "chore: starter scaffold"], cwd=project)


def collect_versions():
    return {
        "opencode": tool_version([OPENCODE_BIN, "--version"]),
        "bun": tool_version(["bun", "--version"]),
        "node": tool_version(["node", "--version"]),
        "python": sys.version.split()[0],
        "memento_bin_sha256": file_digest(MEMENTO_BIN),
        "mementod_bin_sha256": file_digest(MEMENTOD_BIN),
    }


def git_head():
    return run_command(["git", "rev-parse", "HEAD"], cwd=REPO).stdout.strip()


def git_dirty():
    return bool(run_command(["git", "status", "--porcelain"], cwd=REPO).stdout.strip())


def save_meta(run_dir, meta):
    write_json(run_dir / "run.json", meta)


def create_run(args):
    if args.cell is None or args.arm is None:
        raise HarnessError("--cell and --arm are required for a new run")
    cell = args.cell
    prefix = "smoke-" if args.smoke else ""
    run_dir = RUNS_ROOT / f"{prefix}{cell}-{args.arm}-r{args.rep}-{uuid.uuid4().hex[:6]}"
    run_dir.mkdir(parents=True)
    for name in ("config", "daemon", "metrics", "memento-data", "memento-state", "plugin-state"):
        (run_dir / name).mkdir()
    scaffold_project(run_dir / "project")
    memory_pool = str(Path(args.memory_pool).expanduser().resolve()) if args.memory_pool else None
    main_model = SMOKE_MODEL if args.smoke else args.main_model
    switch_model = SMOKE_MODEL if args.smoke else args.switch_model
    meta = {
        "run_id": run_dir.name,
        "created_at": now_iso(),
        "config": {
            "cell": cell,
            "arm": args.arm,
            "rep": args.rep,
            "smoke": args.smoke,
            "main_model": main_model,
            "switch_model": switch_model,
            "switch_at": args.switch_at,
            "max_turns": args.max_turns if args.max_turns is not None else GROWTH_TURNS_BY_CELL.get(cell, 0),
            "turn_timeout": args.turn_timeout,
            "compaction_buffer": args.compaction_buffer,
            "sandbox": not args.no_sandbox,
            "memory_pool": memory_pool,
        },
        "memento_head": git_head(),
        "memento_dirty": git_dirty(),
        "versions": collect_versions(),
        "status": "new",
    }
    save_meta(run_dir, meta)
    return run_dir, meta


class Daemon:
    def __init__(self, run_dir, port):
        self.run_dir = run_dir
        self.port = port
        self.process = None

    def database_path(self):
        return self.run_dir / "daemon" / "memento.db"

    def start(self):
        if self.process is not None and self.process.poll() is None:
            return
        env = clean_env({
            "MEMENTO_BIND": f"127.0.0.1:{self.port}",
            "MEMENTO_SQLITE_PATH": str(self.database_path()),
            "MEMENTO_LOCK_PATH": str(self.run_dir / "daemon" / "mementod.lock"),
            "MEMENTO_IDLE_EXIT_SECS": "0",
            "FASTEMBED_CACHE_DIR": str(MODELS_DIR),
            "E2E_RUN_ID": self.run_dir.name,
        })
        with (self.run_dir / "daemon" / "mementod.log").open("ab") as log:
            self.process = subprocess.Popen([str(MEMENTOD_BIN), "serve"], env=env, cwd=self.run_dir / "daemon", stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        deadline = time.time() + 180
        while time.time() < deadline:
            if self.process.poll() is not None:
                raise HarnessError("mementod exited during startup; see daemon/mementod.log")
            if daemon_healthy(self.port):
                return
            time.sleep(0.5)
        raise HarnessError("mementod did not become healthy in 180 s")

    def stop(self):
        if self.process is None or self.process.poll() is not None:
            return
        self.process.terminate()
        try:
            self.process.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()


def copy_memory_pool(pool, database_path):
    source = Path(pool)
    if not source.is_file():
        raise HarnessError(f"memory pool not found: {pool}")
    shutil.copy2(source, database_path)
    for suffix in ("-wal", "-shm"):
        sidecar = Path(str(source) + suffix)
        if sidecar.exists():
            shutil.copy2(sidecar, Path(str(database_path) + suffix))


def rewrite_memory_pool_project(database_path, project):
    connection = sqlite3.connect(database_path)
    try:
        original_count = connection.execute("SELECT COUNT(*) FROM segments").fetchone()[0]
        placeholder_count_before = connection.execute(
            "SELECT COUNT(*) FROM segments WHERE project = ?",
            ("__e2e_pool_project__",),
        ).fetchone()[0]
        session_placeholder_count_before = connection.execute(
            "SELECT COUNT(*) FROM sessions WHERE project = ?",
            ("__e2e_pool_project__",),
        ).fetchone()[0] if connection.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='sessions'").fetchone() else 0
        connection.execute("PRAGMA foreign_keys = ON")
        tables = {
            row[0]
            for row in connection.execute("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        }
        for table in ("segments", "sessions", "continuations"):
            if table in tables:
                columns = {row[1] for row in connection.execute(f"PRAGMA table_info({table})")}
                if "project" in columns:
                    connection.execute(f"UPDATE {table} SET project = ? WHERE project = ?", (project, "__e2e_pool_project__"))
        connection.commit()
        project_tables = {
            table: {row[1] for row in connection.execute(f"PRAGMA table_info({table})")}
            for table in tables
        }
        mismatched = sum(
            connection.execute(f"SELECT COUNT(*) FROM {table} WHERE project = ?", ("__e2e_pool_project__",)).fetchone()[0]
            for table, columns in project_tables.items()
            if "project" in columns and table != "segments_fts"
        )
        if mismatched:
            raise HarnessError(f"memory pool project rewrite left {mismatched} rows at placeholder project")
        fts_count = connection.execute(
            "SELECT COUNT(*) FROM segments_fts WHERE segments_fts MATCH ?",
            ('"clinic" AND "appointments"',),
        ).fetchone()[0]
        segment_count = connection.execute("SELECT COUNT(*) FROM segments").fetchone()[0]
        if segment_count and not fts_count:
            searchable_terms = connection.execute("SELECT COUNT(*) FROM segments_fts").fetchone()[0]
            if searchable_terms and connection.execute("SELECT COUNT(*) FROM segments WHERE text LIKE '%clinic%' AND text LIKE '%appointment%'").fetchone()[0]:
                raise HarnessError("memory pool FTS index does not return expected clinic appointment distractors")
        project_count = connection.execute(
            "SELECT COUNT(*) FROM segments WHERE project = ?",
            (project,),
        ).fetchone()[0]
        if placeholder_count_before and project_count != original_count:
            raise HarnessError(f"memory pool project rewrite assigned {project_count} of {segment_count} segments")
        session_project_count = connection.execute(
            "SELECT COUNT(*) FROM sessions WHERE project = ?",
            (project,),
        ).fetchone()[0] if "sessions" in tables else 0
        if session_placeholder_count_before and session_project_count != session_placeholder_count_before:
            raise HarnessError(f"memory pool project rewrite assigned {session_project_count} of {session_placeholder_count_before} sessions")
    except sqlite3.Error as error:
        connection.rollback()
        raise HarnessError(f"rewriting memory pool project in {database_path} failed: {error}") from error
    finally:
        connection.close()


def scratch_config_path(run_dir):
    directory = run_dir / "config" / "opencode"
    for name in ("opencode.jsonc", "opencode.json"):
        if (directory / name).exists():
            return directory / name
    return directory / "opencode.json"


def apply_scratch_config(run_dir, arm, compaction_buffer=None):
    path = scratch_config_path(run_dir)
    config = read_json(path, {"$schema": "https://opencode.ai/config.json"})
    config["permission"] = {"external_directory": "deny"}
    config["compaction"] = {**config.get("compaction", {}), "background": False}
    if compaction_buffer is not None:
        config["compaction"]["buffer"] = compaction_buffer
    if arm == "memento":
        for plugin in config.get("plugins", []):
            if isinstance(plugin, dict) and "package" in plugin:
                plugin.setdefault("options", {})["activityLog"] = str(run_dir / "plugin-state" / "activity-live.jsonl")
    write_json(path, config)


def isolation_sources(run_dir, config):
    completed = subprocess.run(
        sandbox_argv(run_dir, config, [OPENCODE_BIN, "--standalone", "debug", "config"]),
        cwd=run_dir / "project", env=sandbox_env(run_dir), capture_output=True, text=True, timeout=300,
    )
    if completed.returncode != 0:
        raise HarnessError(f"opencode --standalone debug config exited {completed.returncode}")
    sources = sorted(set(re.findall(r'"path": "([^"]*)"', completed.stdout)))
    root = str(run_dir)
    outside = [source for source in sources if source != root and not source.startswith(root + "/")]
    if outside:
        raise HarnessError(f"config sources outside the run dir: {outside}")
    return sources


def setup_memento(run_dir, port):
    env = clean_env({
        "XDG_CONFIG_HOME": str(run_dir / "config"),
        "XDG_DATA_HOME": str(run_dir / "memento-data"),
        "XDG_STATE_HOME": str(run_dir / "memento-state"),
    })
    run_command([
        str(MEMENTO_BIN), "setup", "--url", f"http://127.0.0.1:{port}", "--yes", "--harness", "opencode",
        "--scope", "user", "--daemon", "external", "--compaction", "memento", "--resume", "on", "--no-skills",
    ], env=env, cwd=run_dir, timeout=600)
    if not scratch_config_path(run_dir).exists():
        raise HarnessError("memento setup did not write an OpenCode config under config/opencode")


def plugin_loaded_evidence(run_dir, arm):
    if arm != "memento":
        return False
    return len(read_jsonl(run_dir / "metrics" / "activity.jsonl")) > 0


def process_tree_pids(run_id):
    parents = {}
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            fields = (entry / "stat").read_text().split(")")[-1].split()
        except OSError:
            continue
        parents[int(entry.name)] = int(fields[1])
    tree = set(marked_pids(run_id))
    grew = True
    while grew:
        grew = False
        for pid, parent in parents.items():
            if parent in tree and pid not in tree:
                tree.add(pid)
                grew = True
    return sorted(tree)


def marked_pids(run_id):
    marker = f"E2E_RUN_ID={run_id}".encode()
    pids = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            variables = (entry / "environ").read_bytes().split(b"\0")
        except OSError:
            continue
        if marker in variables:
            pids.append(int(entry.name))
    return pids


def read_process(pid):
    try:
        stat_text = (Path("/proc") / str(pid) / "stat").read_text()
        comm = (Path("/proc") / str(pid) / "comm").read_text().strip()
    except OSError:
        return None
    fields = stat_text[stat_text.rfind(")") + 2:].split()
    ticks = int(fields[11]) + int(fields[12])
    rss_kb = int(fields[21]) * PAGE_BYTES // 1024
    kind = "mementod" if comm.startswith("mementod") else "opencode"
    return kind, ticks, rss_kb


class ResourceSampler(threading.Thread):
    def __init__(self, run_dir):
        super().__init__(daemon=True)
        self.run_dir = run_dir
        self.stop_event = threading.Event()
        self.peak_rss_kb = {}
        self.cpu_ticks = {}
        self.activity_offset = 0

    def run(self):
        while not self.stop_event.is_set():
            self.sample_once()
            self.stop_event.wait(SAMPLE_INTERVAL_SECONDS)
        self.sample_once()

    def sample_once(self):
        totals = {}
        for pid in process_tree_pids(self.run_dir.name):
            process = read_process(pid)
            if process is None:
                continue
            kind, ticks, rss_kb = process
            self.cpu_ticks[pid] = (kind, ticks)
            totals[kind] = totals.get(kind, 0) + rss_kb
        for kind, rss_kb in totals.items():
            self.peak_rss_kb[kind] = max(self.peak_rss_kb.get(kind, 0), rss_kb)
        if totals:
            append_jsonl(self.run_dir / "metrics" / "resources-samples.jsonl", {"t": round(time.time(), 1), "rss_kb": totals})
        self.archive_activity()

    def archive_activity(self):
        live = self.run_dir / "plugin-state" / "activity-live.jsonl"
        if not live.exists():
            return
        size = live.stat().st_size
        if size < self.activity_offset:
            self.activity_offset = 0
        if size == self.activity_offset:
            return
        with live.open("rb") as source:
            source.seek(self.activity_offset)
            chunk = source.read()
        complete = chunk.rfind(b"\n") + 1
        if complete == 0:
            return
        with (self.run_dir / "metrics" / "activity.jsonl").open("ab") as archive:
            archive.write(chunk[:complete])
        self.activity_offset += complete

    def finish(self):
        self.stop_event.set()
        if self.is_alive():
            self.join()

    def cpu_seconds(self):
        totals = {}
        for kind, ticks in self.cpu_ticks.values():
            totals[kind] = totals.get(kind, 0) + ticks / CLOCK_TICKS
        return totals


def database_bytes(run_dir):
    base = run_dir / "daemon" / "memento.db"
    return sum(path.stat().st_size for path in (base, Path(str(base) + "-wal"), Path(str(base) + "-shm")) if path.exists())


def build_resources(run_dir, sampler):
    durations = {}
    for entry in read_jsonl(run_dir / "metrics" / "activity.jsonl"):
        duration = (entry.get("detail") or {}).get("durationMs")
        if isinstance(duration, (int, float)):
            durations.setdefault(entry.get("event"), []).append(duration)
    resources = {
        "peak_rss_mb": {kind: kb / 1024 for kind, kb in sampler.peak_rss_kb.items()},
        "cpu_seconds": sampler.cpu_seconds(),
        "db_bytes": database_bytes(run_dir),
        "activity_duration_ms": {
            event: {"count": len(values), "median": statistics.median(values), "max": max(values)}
            for event, values in durations.items()
        },
    }
    write_json(run_dir / "metrics" / "resources.json", resources)
    return resources


def price_for(prices, row):
    models = prices.get("models", {})
    for key in (f"{row['provider']}/{row['model']}", row["model"]):
        if key in models:
            return models[key]
    return None


def request_cost(prices, row):
    price = price_for(prices, row)
    if not price:
        return None
    rates = dict(price)
    tier = price.get("tier")
    if tier and row["total_input"] > tier.get("above_input_tokens", float("inf")):
        rates.update({key: value for key, value in tier.items() if key != "above_input_tokens"})
    components = [
        ("input", row["input"], "input"),
        ("cache_read", row["cache_read"], "cache_read"),
        ("cache_write", row["cache_write"], "cache_write"),
        ("output", row["output"] + row["reasoning"], "output"),
    ]
    total = 0.0
    for rate_name, count, key in components:
        if not count:
            continue
        rate = rates.get(key)
        if rate is None:
            if key == "reasoning":
                continue
            return None
        total += count * rate
    return total / 1_000_000


def part_chars(part):
    kind = part.get("type")
    if kind in ("text", "reasoning"):
        return len(str(part.get("text", "")))
    if kind == "tool":
        return len(json.dumps(part.get("state", {}), ensure_ascii=False))
    return len(json.dumps(part, ensure_ascii=False))


def is_compaction_message(message):
    if message.get("type") in ("compaction", "summary"):
        return True
    return message.get("type") == "assistant" and bool(message.get("summary"))


def request_rows(messages):
    rows = []
    for message in messages:
        tokens = message.get("tokens")
        if message.get("type") != "assistant" or not isinstance(tokens, dict):
            continue
        cache = tokens.get("cache") or {}
        timing = message.get("time") or {}
        model = message.get("model") or {}
        input_tokens = int(tokens.get("input") or 0)
        cache_read = int(cache.get("read") or 0)
        cache_write = int(cache.get("write") or 0)
        rows.append({
            "message_id": message.get("id"),
            "provider": model.get("providerID", ""),
            "model": model.get("id", ""),
            "created": int(timing.get("created") or 0),
            "completed": int(timing.get("completed") or 0),
            "summary": is_compaction_message(message),
            "input": input_tokens,
            "output": int(tokens.get("output") or 0),
            "reasoning": int(tokens.get("reasoning") or 0),
            "cache_read": cache_read,
            "cache_write": cache_write,
            "total_input": input_tokens + cache_read + cache_write,
        })
    rows.sort(key=lambda row: row["created"])
    return rows


def opencode_database_path():
    data_home = os.environ.get("XDG_DATA_HOME") or str(Path.home() / ".local" / "share")
    return Path(data_home) / "opencode" / "opencode.db"


def compaction_usage_rows(session_id):
    database = opencode_database_path()
    if not session_id or not database.exists():
        return []
    connection = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    try:
        stored = connection.execute(
            "SELECT id, data FROM session_message WHERE session_id = ? AND type = 'compaction' ORDER BY seq",
            (session_id,),
        ).fetchall()
    finally:
        connection.close()
    rows = []
    for message_id, data in stored:
        message = json.loads(data)
        tokens = message.get("tokens")
        if not isinstance(tokens, dict):
            continue
        cache = tokens.get("cache") or {}
        model = message.get("model") or {}
        created = int((message.get("time") or {}).get("created") or 0)
        input_tokens = int(tokens.get("input") or 0)
        cache_read = int(cache.get("read") or 0)
        cache_write = int(cache.get("write") or 0)
        rows.append({
            "message_id": message_id,
            "provider": model.get("providerID", ""),
            "model": model.get("id", ""),
            "created": created,
            "completed": created,
            "summary": True,
            "input": input_tokens,
            "output": int(tokens.get("output") or 0),
            "reasoning": int(tokens.get("reasoning") or 0),
            "cache_read": cache_read,
            "cache_write": cache_write,
            "total_input": input_tokens + cache_read + cache_write,
        })
    return rows


def lifecycle_events(messages, rows, activity):
    events = []
    seen = set()
    for message in messages:
        if is_compaction_message(message) and message.get("id") not in seen:
            seen.add(message.get("id"))
            events.append({"kind": "compaction", "source": "native", "ts": int((message.get("time") or {}).get("created") or 0)})
    if not any(event["source"] == "native" for event in events):
        for entry in activity:
            if entry.get("event") == "compaction":
                events.append({"kind": "compaction", "source": "memento", "ts": int(entry.get("ts") or 0)})
    for previous, current in zip(rows, rows[1:]):
        if previous["model"] != current["model"]:
            events.append({"kind": "switch", "source": "model-change", "ts": current["created"]})
    return events


def first_after(events, rows):
    results = []
    for event in events:
        candidates = [row for row in rows if row["created"] >= event["ts"] and not row["summary"]]
        if not candidates:
            continue
        first = candidates[0]
        results.append({
            "kind": event["kind"],
            "source": event["source"],
            "ts": event["ts"],
            "total_input": first["total_input"],
            "wall_s": max(first["completed"] - first["created"], 0) / 1000,
        })
    return results


def mean_or_none(values):
    values = [value for value in values if value is not None]
    return statistics.fmean(values) if values else None


def collect_run(run_dir):
    meta = read_json(run_dir / "run.json", {})
    records = read_jsonl(run_dir / "metrics" / "turns.jsonl")
    successes = [record for record in records if record["exit_code"] == 0]
    usage_limited = [record for record in records if record.get("usage_limited")]
    attempts = [record for record in records if not record.get("usage_limited")]
    session_id = latest_session(successes)
    discarded_sessions = sorted({record["session_id"] for record in records if record.get("discarded") and record.get("session_id")})
    activity = read_jsonl(run_dir / "metrics" / "activity.jsonl")
    messages = export_messages(export_session(run_dir, session_id)) if session_id else []
    prices = read_json(HERE / "prices.json", {})
    rows = sorted(request_rows(messages) + [row for row in compaction_usage_rows(session_id) if row["total_input"] or row["output"]], key=lambda row: row["created"])
    for row in rows:
        row["cost_usd"] = request_cost(prices, row)
    summary_rows = [row for row in rows if row["summary"]]
    turn_rows = [row for row in rows if not row["summary"]]
    with (run_dir / "metrics" / "requests.jsonl").open("w", encoding="utf-8") as handle:
        for row in rows:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
    events = lifecycle_events(messages, rows, activity)
    compaction_events = [event for event in events if event["kind"] == "compaction"]
    switch_events = [event for event in events if event["kind"] == "switch"]
    after = first_after(events, rows)
    costs = [row["cost_usd"] for row in rows]
    transcript_chars = sum(len(str(message.get("text", ""))) + sum(part_chars(part) for part in message_parts(message)) for message in messages)
    accuracy = read_json(run_dir / "metrics" / "accuracy-final.json", {}) or {}
    resources = read_json(run_dir / "metrics" / "resources.json", {}) or {}
    rss = resources.get("peak_rss_mb", {})
    cpu = resources.get("cpu_seconds", {})
    compaction_after = [entry for entry in after if entry["kind"] == "compaction"]
    switch_after = [entry for entry in after if entry["kind"] == "switch"]
    summary = {
        "run_id": run_dir.name,
        "status": meta.get("status"),
        "session_id": session_id,
        "discarded_sessions": discarded_sessions,
        "models": sorted({record["model"] for record in successes}),
        "first_after_events": after,
        "metrics": {
            "turns": len(successes),
            "failed_attempts": len(attempts) - len(successes),
            "retried_turns": sum(1 for record in successes if record["attempt"] > 1),
            "usage_limited_attempts": len(usage_limited),
            "usage_limit_wait_s": sum(record.get("usage_limit_wait_s", 0) for record in usage_limited),
            "wall_s": round(sum(record["wall_s"] for record in attempts), 1),
            "llm_wall_s": round(sum(max(row["completed"] - row["created"], 0) for row in rows) / 1000, 1),
            "requests": len(turn_rows),
            "input_total": sum(row["total_input"] for row in rows),
            "uncached_input": sum(row["input"] for row in rows),
            "cache_read": sum(row["cache_read"] for row in rows),
            "cache_write": sum(row["cache_write"] for row in rows),
            "output": sum(row["output"] for row in rows),
            "reasoning": sum(row["reasoning"] for row in rows),
            "cost_usd": None if any(cost is None for cost in costs) else sum(costs),
            "transcript_tokens": transcript_chars // 4,
            "summary_requests": len(summary_rows),
            "summary_input": sum(row["total_input"] for row in summary_rows),
            "summary_cost_usd": None if any(row["cost_usd"] is None for row in summary_rows) else sum(row["cost_usd"] for row in summary_rows),
            "peak_context": max((row["total_input"] for row in turn_rows), default=0),
            "last_context": turn_rows[-1]["total_input"] if turn_rows else 0,
            "compactions": len(compaction_events),
            "switches": len(switch_events),
            "first_after_compaction_input": mean_or_none([entry["total_input"] for entry in compaction_after]),
            "first_after_compaction_wall_s": mean_or_none([entry["wall_s"] for entry in compaction_after]),
            "first_after_switch_input": mean_or_none([entry["total_input"] for entry in switch_after]),
            "first_after_switch_wall_s": mean_or_none([entry["wall_s"] for entry in switch_after]),
            "acceptance_pass_rate": accuracy.get("acceptance_pass_rate"),
            "planted_pass_rate": accuracy.get("planted_pass_rate"),
            "quiz_score": accuracy.get("quiz_score"),
            "retrieval_score": accuracy.get("retrieval_score"),
            "rss_mb_mementod": rss.get("mementod"),
            "rss_mb_opencode": rss.get("opencode"),
            "cpu_s_mementod": cpu.get("mementod"),
            "cpu_s_opencode": cpu.get("opencode"),
            "db_mb": resources["db_bytes"] / 1_048_576 if "db_bytes" in resources else None,
        },
    }
    write_json(run_dir / "metrics" / "summary.json", summary)
    return summary


def command_prepare(_args):
    RUNS_ROOT.mkdir(parents=True, exist_ok=True)
    MODELS_DIR.mkdir(parents=True, exist_ok=True)
    run_command(["bun", "build", "src/index.ts", "--target=bun", "--outfile=dist/index.js"], cwd=PLUGIN_DIR)
    run_command(["cargo", "build", "--release", "--locked", "-p", "memento-cli", "-p", "mementod"], cwd=REPO)
    warm_dir = RUNS_ROOT / "_warmup"
    warm_dir.mkdir(parents=True, exist_ok=True)
    run_command([str(MEMENTOD_BIN), "warmup"], env=clean_env({
        "FASTEMBED_CACHE_DIR": str(MODELS_DIR),
        "MEMENTO_SQLITE_PATH": str(warm_dir / "memento.db"),
        "MEMENTO_LOCK_PATH": str(warm_dir / "mementod.lock"),
    }), cwd=warm_dir, timeout=1800)
    probe_config = RUNS_ROOT / "_probe" / "config"
    probe_config.mkdir(parents=True, exist_ok=True)
    listing = run_command([OPENCODE_BIN, "models"], env=clean_env({"XDG_CONFIG_HOME": str(probe_config)}), timeout=300).stdout
    listed = {line.strip() for line in listing.splitlines()}
    verified = {model: base_model(model) in listed for model in (DEFAULT_MAIN_MODEL, DEFAULT_SWITCH_MODEL, SMOKE_MODEL)}
    if not all(verified.values()):
        raise HarnessError(f"models not listed under scratch config: {sorted(model for model, ok in verified.items() if not ok)}")
    write_json(RUNS_ROOT / "prepare.json", {
        "prepared_at": now_iso(),
        "memento_head": git_head(),
        "memento_dirty": git_dirty(),
        "versions": collect_versions(),
        "models_listed": verified,
    })
    print(json.dumps({"prepared": True, "models_listed": verified}, indent=2))
    return 0


def command_run(args):
    if not args.no_sandbox and shutil.which("bwrap") is None:
        raise HarnessError("bwrap (bubblewrap) not found on PATH; install it or pass --no-sandbox for debugging only")
    scenario = load_scenario()
    if args.run_dir:
        run_dir = Path(args.run_dir).expanduser().resolve()
        meta = read_json(run_dir / "run.json")
        if meta is None:
            raise HarnessError(f"no run.json in {run_dir}")
    else:
        run_dir, meta = create_run(args)
    config = meta["config"]
    daemon = None
    sampler = ResourceSampler(run_dir)
    status = "failed"
    try:
        if config["arm"] == "memento":
            if not meta.get("port"):
                meta["port"] = free_port()
                save_meta(run_dir, meta)
            daemon = Daemon(run_dir, meta["port"])
            if config["memory_pool"] and not daemon.database_path().exists():
                copy_memory_pool(config["memory_pool"], daemon.database_path())
                rewrite_memory_pool_project(daemon.database_path(), str((run_dir / "project").resolve()))
            daemon.start()
            if not meta.get("setup_done"):
                setup_memento(run_dir, meta["port"])
                meta["setup_done"] = True
        apply_scratch_config(run_dir, config["arm"], config.get("compaction_buffer"))
        meta["isolation_sources"] = isolation_sources(run_dir, config)
        save_meta(run_dir, meta)
        sampler.start()
        status = drive(run_dir, config, scenario, daemon)
    except KeyboardInterrupt:
        status = "interrupted"
    except HarnessError as error:
        print(f"error: {error}", file=sys.stderr)
    finally:
        sampler.finish()
        if daemon is not None:
            daemon.stop()
        build_resources(run_dir, sampler)
        finalize_accuracy(run_dir, scenario)
        meta["plugin_loaded"] = plugin_loaded_evidence(run_dir, config["arm"])
        collect_run(run_dir)
        meta["status"] = status
        save_meta(run_dir, meta)
    print(f"{run_dir} status={status}")
    return 0 if status == "complete" else 1


def command_collect(args):
    run_dir = Path(args.run_dir).expanduser().resolve()
    meta = read_json(run_dir / "run.json", {})
    if meta.get("config"):
        regrade_run(run_dir, meta["config"]["smoke"], load_scenario())
        meta["plugin_loaded"] = plugin_loaded_evidence(run_dir, meta["config"]["arm"])
        save_meta(run_dir, meta)
    summary = collect_run(run_dir)
    print(json.dumps(summary, indent=2, ensure_ascii=False))
    return 0


def format_value(value):
    if value is None:
        return "n/a"
    if isinstance(value, float):
        return f"{value:,.2f}"
    return f"{value:,}"


def summarize_values(values):
    present = [value for value in values if value is not None]
    if not present:
        return None
    return {
        "n": len(present),
        "mean": statistics.fmean(present),
        "median": statistics.median(present),
        "min": min(present),
        "max": max(present),
    }


def command_report(args):
    groups = {}
    for raw in args.run_dirs:
        run_dir = Path(raw).expanduser().resolve()
        meta = read_json(run_dir / "run.json", {})
        summary = read_json(run_dir / "metrics" / "summary.json") or collect_run(run_dir)
        key = f"{meta['config']['cell']} / {meta['config']['arm']}"
        groups.setdefault(key, []).append({"run": run_dir.name, "status": meta.get("status"), "metrics": summary["metrics"]})
    markdown_parts = ["# OpenCode e2e report", ""]
    document = {}
    for key, runs in sorted(groups.items()):
        aggregates = {}
        for metric, label in REPORT_METRICS:
            aggregates[metric] = summarize_values([run["metrics"].get(metric) for run in runs])
        document[key] = {"runs": runs, "aggregates": aggregates}
        markdown_parts += [f"## {key} (runs: {len(runs)})", "", "| metric | mean | median | min | max | n |", "| --- | --- | --- | --- | --- | --- |"]
        for metric, label in REPORT_METRICS:
            stats = aggregates[metric]
            if stats is None:
                markdown_parts.append(f"| {label} | n/a | n/a | n/a | n/a | 0 |")
            else:
                markdown_parts.append(f"| {label} | {format_value(stats['mean'])} | {format_value(stats['median'])} | {format_value(stats['min'])} | {format_value(stats['max'])} | {stats['n']} |")
        markdown_parts += ["", "| run | status | wall (s) | requests | input | peak ctx | compactions | acceptance | quiz |", "| --- | --- | --- | --- | --- | --- | --- | --- | --- |"]
        for run in runs:
            metrics = run["metrics"]
            markdown_parts.append(
                f"| {run['run']} | {run['status']} | {format_value(metrics['wall_s'])} | {format_value(metrics['requests'])} | "
                f"{format_value(metrics['input_total'])} | {format_value(metrics['peak_context'])} | {format_value(metrics['compactions'])} | "
                f"{format_value(metrics['acceptance_pass_rate'])} | {format_value(metrics['quiz_score'])} |"
            )
        markdown_parts.append("")
    markdown = "\n".join(markdown_parts)
    out_dir = Path(args.out_dir).expanduser() if args.out_dir else RUNS_ROOT / "reports"
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    write_json(out_dir / f"report-{stamp}.json", document)
    (out_dir / f"report-{stamp}.md").write_text(markdown + "\n", encoding="utf-8")
    print(markdown)
    print(f"written: {out_dir / f'report-{stamp}.md'}", file=sys.stderr)
    return 0


def build_parser():
    parser = argparse.ArgumentParser(prog="bench.py", description="OpenCode end-to-end benchmark harness (native vs memento).")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("prepare", help="build binaries, warm the embedder cache, verify models").set_defaults(handler=command_prepare)
    run = commands.add_parser("run", help="run one cell for one arm (resumable with --run-dir)")
    run.add_argument("--cell", choices=CELLS)
    run.add_argument("--arm", choices=ARMS)
    run.add_argument("--rep", type=int, default=0)
    run.add_argument("--smoke", action="store_true")
    run.add_argument("--memory-pool")
    run.add_argument("--main-model", default=DEFAULT_MAIN_MODEL)
    run.add_argument("--switch-model", default=DEFAULT_SWITCH_MODEL)
    run.add_argument("--switch-at", type=int, default=SWITCH_AT_DEFAULT)
    run.add_argument("--max-turns", type=int, default=None)
    run.add_argument("--compaction-buffer", type=int, default=None, help="OpenCode compaction.buffer in tokens, applied to both arms")
    run.add_argument("--turn-timeout", type=int, default=TURN_TIMEOUT_DEFAULT)
    run.add_argument("--no-sandbox", action="store_true", help="debugging only: run opencode without bubblewrap")
    run.add_argument("--run-dir")
    run.set_defaults(handler=command_run)
    collect = commands.add_parser("collect", help="rebuild metrics/requests.jsonl and metrics/summary.json")
    collect.add_argument("run_dir")
    collect.set_defaults(handler=command_collect)
    report = commands.add_parser("report", help="aggregate runs per cell and arm")
    report.add_argument("run_dirs", nargs="+")
    report.add_argument("--out-dir")
    report.set_defaults(handler=command_report)
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        return args.handler(args)
    except HarnessError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
