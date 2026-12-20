import importlib.util
import json
import pathlib
import sqlite3
import tempfile
import unittest
from unittest import mock

SCRIPT = pathlib.Path(__file__).with_name("storage-replay-bench.py")
SPEC = importlib.util.spec_from_file_location("storage_replay_bench", SCRIPT)
BENCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BENCH)


class StorageReplayBenchTests(unittest.TestCase):
    def test_message_rebuild_sorts_rows_and_rebuilds_part_content(self):
        rows = [
            ("second", "assistant", 2, '{"time":{"created":2}}'),
            ("first", "user", 1, '{"time":{"created":1}}'),
        ]
        parts = [
            ("second", 2, '{"type":"text","text":"second"}'),
            ("second", 1, '{"type":"text","text":"first"}'),
        ]
        messages = BENCH.rebuild_messages(rows, parts)
        self.assertEqual([message["id"] for message in messages], ["first", "second"])
        self.assertEqual(
            [part["text"] for part in messages[1]["content"]], ["first", "second"]
        )

    def test_project_matching_is_exact_and_rejects_subdirectories(self):
        root = pathlib.Path("/project")
        self.assertEqual(BENCH.project_for_directory("/project", [root]), root)
        self.assertIsNone(
            BENCH.project_for_directory("/project/data/bench/run", [root])
        )
        self.assertIsNone(BENCH.project_for_directory("/projected", [root]))

    def test_tool_excerpt_boundaries_handle_multibyte_text(self):
        output = "🙂" + "x" * 400
        self.assertEqual(len(output), 401)
        self.assertEqual(output[:-400], "🙂")
        self.assertEqual(output[-400:], "x" * 400)

    def test_deterministic_sampling_respects_seed(self):
        rows = [
            {"session": "s", "source_id": f"id-{index:04}", "excerpt": str(index)}
            for index in range(100)
        ]
        first = BENCH.sample_targets(rows, 20, 33)
        same = BENCH.sample_targets(rows, 20, 33)
        other = BENCH.sample_targets(rows, 20, 34)
        self.assertEqual(first, same)
        self.assertNotEqual(first, other)

    def test_background_targets_require_new_source_and_shell_tool(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            self.make_export(
                root,
                "old",
                [
                    self.item("existing", "tool", "shell", "old output"),
                    self.item("ordinary", "assistant", None, "old prose"),
                ],
            )
            self.make_export(
                root,
                "new",
                [
                    self.item("existing", "tool", "shell", "new output"),
                    self.item("bg-shell", "tool", "shell", "background output"),
                    self.item("bg-other", "tool", "read", "read output"),
                    self.item("new-prose", "assistant", None, "new prose " * 30),
                ],
            )
            args = type(
                "Args", (), {"out": root, "labels": ["old", "new"], "seed": 33}
            )()
            BENCH.generate_targets(args)
            targets = BENCH.read_jsonl(root / "targets.jsonl")
            backgrounds = [row for row in targets if row["group"] == "background"]
            self.assertEqual([row["source_id"] for row in backgrounds], ["bg-shell"])
            self.assertEqual(backgrounds[0]["excerpt"], "background output")

    def test_answer_validation_and_retry_errors(self):
        targets = [{"id": "one", "excerpt": "The exact answer is status 42."}]
        valid, errors = BENCH.question_error_map(
            targets,
            [{"id": "one", "question": "What status?", "answer": "status 42"}],
        )
        self.assertIn("one", valid)
        self.assertEqual(errors, {})
        valid, errors = BENCH.question_error_map(
            targets,
            [{"id": "one", "question": "What status?", "answer": "not present"}],
        )
        self.assertEqual(valid, {})
        self.assertIn("exact excerpt substring", errors["one"])

    def test_question_retry_drops_only_still_invalid_entry(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            (root / "targets.jsonl").write_text(
                "\n".join(
                    json.dumps(
                        {
                            "id": f"target-{index}",
                            "group": "prose",
                            "session": "ses",
                            "project": "/project",
                            "source_id": f"src-{index}",
                            "excerpt": f"Answer value {index} is recorded.",
                        }
                    )
                    for index in range(2)
                )
                + "\n"
            )
            args = type(
                "Args",
                (),
                {
                    "out": root,
                    "model": "test/model",
                    "opencode_config": root,
                },
            )()
            responses = [
                [
                    {"id": "target-0", "question": "Question 0?", "answer": "bad"},
                    {"id": "target-1", "question": "Question 1?", "answer": "value 1"},
                ],
                [
                    {"id": "target-0", "question": "Question 0?", "answer": "bad"},
                ],
            ]
            with mock.patch.object(
                BENCH, "run_question_model", side_effect=responses
            ) as runner:
                BENCH.generate_questions(args)
            self.assertEqual(runner.call_count, 2)
            batch = json.loads(BENCH.question_batch_path(root, 0).read_text())
            self.assertEqual([row["id"] for row in batch], ["target-1"])
            dropped = BENCH.read_jsonl(root / "dropped.jsonl")
            self.assertEqual([row["id"] for row in dropped], ["target-0"])

    def test_question_batches_resume_atomically_and_refuse_model_change(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            (root / "targets.jsonl").write_text(
                json.dumps(
                    {
                        "id": "target-0",
                        "group": "prose",
                        "session": "ses",
                        "project": "/project",
                        "source_id": "source",
                        "excerpt": "Exact answer is 42.",
                    }
                )
                + "\n"
            )
            args = type(
                "Args",
                (),
                {"out": root, "model": "model-a", "opencode_config": root},
            )()
            with mock.patch.object(
                BENCH,
                "run_question_model",
                return_value=[
                    {
                        "id": "target-0",
                        "question": "What is exact?",
                        "answer": "answer is 42",
                    }
                ],
            ) as runner:
                BENCH.generate_questions(args)
                BENCH.generate_questions(args)
            runner.assert_called_once()
            with self.assertRaises(ValueError):
                BENCH.generate_questions(
                    type(
                        "Args",
                        (),
                        {
                            "out": root,
                            "model": "model-b",
                            "opencode_config": root,
                        },
                    )()
                )

    def test_rule_exact_boundaries_and_missing_group(self):
        old = {
            "tool_cut": {"top8": 10},
            "prose": {"top8": 50},
            "tool_kept": {"top8": 20},
        }
        new = {
            "tool_cut": {"top8": 20},
            "prose": {"top8": 48},
            "tool_kept": {"top8": 18},
        }
        accepted, _ = BENCH.evaluate_rule(old, new)
        self.assertTrue(accepted)
        del new["prose"]
        accepted, conditions = BENCH.evaluate_rule(old, new)
        self.assertFalse(accepted)
        self.assertFalse(conditions["prose"])

    def test_answer_occurrences_count_project_segments_with_normalized_text(self):
        with tempfile.TemporaryDirectory() as temporary:
            database = pathlib.Path(temporary) / "store.db"
            connection = sqlite3.connect(database)
            connection.execute("CREATE TABLE segments (project TEXT, text TEXT)")
            connection.executemany(
                "INSERT INTO segments VALUES (?, ?)",
                [
                    ("/p", "version 1.0.157\nshipped"),
                    ("/p", "version  1.0.157 shipped"),
                    ("/p", "unrelated"),
                    ("/other", "version 1.0.157 shipped"),
                ],
            )
            connection.commit()
            connection.close()
            questions = [
                {"id": "a", "project": "/p", "answer": "1.0.157 shipped"},
                {"id": "b", "project": "/p", "answer": "missing"},
            ]
            self.assertEqual(
                BENCH.answer_occurrences(database, questions), {"a": 2, "b": 0}
            )

    def test_json_outputs_refuse_to_overwrite(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = pathlib.Path(temporary) / "output.json"
            BENCH.write_json(path, {"ok": True})
            with self.assertRaises(FileExistsError):
                BENCH.write_json(path, {"ok": False})
            self.assertEqual(json.loads(path.read_text()), {"ok": True})

    @staticmethod
    def item(source_id, role, tool_name, output):
        return {
            "source_id": source_id,
            "role": role,
            "text": output if role == "assistant" else "",
            "tool": (
                {"name": tool_name, "output": output, "input": {}, "ok": True}
                if tool_name
                else None
            ),
        }

    @staticmethod
    def make_export(root, label, items):
        export_root = root / "export" / label
        export_root.mkdir(parents=True)
        (export_root / "sessions.json").write_text(
            json.dumps(
                [{"session": "ses", "project": "/project", "item_count": len(items)}]
            )
        )
        (export_root / "ses.jsonl").write_text(
            "".join(json.dumps(item) + "\n" for item in items)
        )


if __name__ == "__main__":
    unittest.main()
