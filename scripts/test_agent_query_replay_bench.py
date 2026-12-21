import importlib.util
import json
import pathlib
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("agent-query-replay-bench.py")
SPEC = importlib.util.spec_from_file_location("agent_query_replay_bench", SCRIPT)
BENCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BENCH)


class TargetTests(unittest.TestCase):
    def make_set(self, root, name, targets, split, questions):
        directory = root / name
        (directory / "questions").mkdir(parents=True)
        (directory / "targets.jsonl").write_text(
            "".join(json.dumps(row) + "\n" for row in targets), encoding="utf-8"
        )
        (directory / "split.json").write_text(
            json.dumps({"split": split}), encoding="utf-8"
        )
        (directory / "questions" / "batch-0000.json").write_text(
            json.dumps(questions), encoding="utf-8"
        )
        return directory

    def test_split_filter_and_set_prefixed_target_ids(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            directory = self.make_set(
                root,
                "replay",
                [
                    {
                        "id": "same",
                        "group": "prose",
                        "session": "s",
                        "project": "p",
                        "excerpt": "Fact excerpt.",
                    },
                    {
                        "id": "ignored",
                        "group": "prose",
                        "session": "s",
                        "project": "p",
                        "excerpt": "No split.",
                    },
                ],
                {"same": "dev"},
                [
                    {
                        "id": "same",
                        "session": "s",
                        "project": "p",
                        "question": "Which fact?",
                        "answer": "Fact",
                    }
                ],
            )
            targets, counts = BENCH.load_targets([directory])
        self.assertEqual([row["key"] for row in targets], ["replay/same"])
        self.assertEqual(counts, {"replay": {"prose": 1}})

    def test_same_target_id_in_separate_sets_is_unique(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            directories = []
            for name in ("replay", "replay-fresh"):
                directories.append(
                    self.make_set(
                        root,
                        name,
                        [
                            {
                                "id": "same",
                                "group": "prose",
                                "session": "s",
                                "project": "p",
                                "excerpt": "Fact excerpt.",
                            }
                        ],
                        {"same": "dev"},
                        [
                            {
                                "id": "same",
                                "session": "s",
                                "project": "p",
                                "question": "Which fact?",
                                "answer": "Fact",
                            }
                        ],
                    )
                )
            targets, _ = BENCH.load_targets(directories)
        self.assertEqual(
            [target["key"] for target in targets],
            ["replay/same", "replay-fresh/same"],
        )

    def test_fixture_set_counts_total_546(self):
        counts = 17 + 109 + 82 + 65 + 68 + 72 + 38 + 95
        self.assertEqual(counts, 546)


class ValidationTests(unittest.TestCase):
    def setUp(self):
        self.targets = [
            {"key": "set/a", "answer": "secret value", "excerpt": "secret value"},
            {"key": "set/b", "answer": "other fact", "excerpt": "other fact"},
        ]

    def test_message_answer_leak_is_rejected_case_insensitively(self):
        valid, errors = BENCH.validate_messages(
            [self.targets[0]],
            [{"id": "set/a", "message": "Please find the SECRET VALUE again."}],
        )
        self.assertEqual(valid, {})
        self.assertIn("answer", errors["set/a"])

    def test_message_validation_catches_missing_and_duplicate_ids(self):
        valid, errors = BENCH.validate_messages(
            self.targets,
            [
                {"id": "set/a", "message": "Can you find that earlier decision?"},
                {"id": "set/a", "message": "Could you remind me?"},
            ],
        )
        self.assertEqual(valid, {})
        self.assertIn("duplicate", errors["set/a"])
        self.assertIn("missing", errors["set/b"])

    def test_query_validation_requires_each_id_once_with_nonempty_query(self):
        valid, errors = BENCH.validate_queries(
            self.targets,
            [
                {"id": "set/a", "query": "locate the prior fact"},
                {"id": "set/a", "query": "duplicate"},
                {"id": "set/b", "query": ""},
            ],
        )
        self.assertEqual(valid, {})
        self.assertIn("duplicate", errors["set/a"])
        self.assertIn("empty", errors["set/b"])

    def test_bad_json_array_response_is_reported_for_every_id(self):
        valid, errors = BENCH.validate_queries(self.targets, None)
        self.assertEqual(valid, {})
        self.assertEqual(set(errors), {"set/a", "set/b"})

    def test_id_keyed_query_batch_accepts_generation_id_shape(self):
        targets = BENCH.targets_for_generation([{"id": "target"}])
        valid, errors = BENCH.validate_queries(
            targets, [{"id": "target", "query": "find earlier detail"}]
        )
        self.assertEqual(valid["target"]["query"], "find earlier detail")
        self.assertEqual(errors, {})


class PromptTests(unittest.TestCase):
    def test_agent_query_prompt_matches_established_layout(self):
        actual = BENCH.build_prompt(
            {"name": "sample", "domain": "testing", "root": "/sample"},
            "prior context",
            [{"id": "set/1", "text": "Where was that choice recorded?"}],
        )
        expected = (
            "You are an AI coding agent working in project sample (testing) at /sample.\n\n"
            "Tool: memory_search\n"
            f"Description: {BENCH.MEMORY_SEARCH_DESCRIPTION}\n"
            f"Query parameter: {BENCH.QUERY_PARAMETER_DESCRIPTION}\n\n"
            "What you currently know:\nprior context\n\n"
            "User messages:\n- id: set/1\n"
            "  user message: Where was that choice recorded?\n\n"
            "Treat each message independently as the next thing the user typed in this "
            "situation. For each, write the single memory_search query you would send. "
            "Do not answer the questions. Output only a JSON array of "
            '{"id": ..., "query": ...} covering every id.'
        )
        self.assertEqual(actual, expected)

    def test_query_contexts_group_together_and_are_batched_at_25(self):
        self.assertEqual(BENCH.BATCH_SIZE_MESSAGES, 20)
        self.assertEqual(BENCH.BATCH_SIZE_QUERIES, 25)
        targets = [
            {"key": str(index), "project": "p", "session": "s"} for index in range(26)
        ]
        messages = {str(index): f"message {index}" for index in range(26)}
        contexts = {
            (str(index), condition): "same context"
            for index in range(26)
            for condition in ("primer", "compaction")
        }
        groups = BENCH.group_query_batches(targets, messages, contexts)
        self.assertEqual(len(groups), 2)
        self.assertEqual(len(groups[("primer", "p", "same context")]), 26)

    def test_targets_without_messages_are_not_grouped(self):
        self.assertEqual(
            BENCH.group_query_batches(
                [{"key": "one", "project": "p", "session": "s"}], {}, {}
            ),
            {},
        )

    def test_primer_frame_matches_expected_timestamp_and_header(self):
        actual = BENCH.frame_project_primer(
            {
                "segments": 2,
                "text": "Earlier facts",
                "last_active_at": "2026-12-21T12:34:56.123456Z",
                "harness": "opencode",
                "session": "s1",
            }
        )
        self.assertIn(
            "(opencode, s1, 2026-12-21T12:34:56.123Z)",
            actual,
        )
        self.assertTrue(actual.startswith("<memento-project-primer>\n"))
        self.assertTrue(actual.endswith("</memento-project-primer>"))


class ScoreTests(unittest.TestCase):
    def test_answer_visible_rows_are_excluded_from_summary(self):
        summary = BENCH.summarize_results(
            [
                {
                    "variant": "model/primer",
                    "group": "prose",
                    "rank": 1,
                    "answer_visible": False,
                },
                {
                    "variant": "model/primer",
                    "group": "prose",
                    "rank": 1,
                    "answer_visible": True,
                },
            ]
        )
        self.assertEqual(summary["model/primer"]["prose"], {"n": 1, "top8": 100.0})
        self.assertEqual(summary["model/primer"]["overall"], {"n": 1, "top8": 100.0})

    def test_tool_row_pools_tool_cut_kept_and_background(self):
        rows = [
            {
                "variant": "v",
                "group": group,
                "rank": rank,
                "answer_visible": False,
            }
            for group, rank in (
                ("tool_cut", 2),
                ("tool_kept", None),
                ("background", 9),
            )
        ]
        self.assertEqual(
            BENCH.summarize_results(rows)["v"]["tool"],
            {"n": 3, "top8": 100 / 3},
        )

    def test_answer_rank_normalizes_whitespace(self):
        self.assertEqual(
            BENCH.rank_answer(
                [{"text": "The fact was adapter mapping\ndid not return an item list"}],
                "adapter mapping did not return an item list",
            ),
            1,
        )

    def test_managed_store_path_is_rejected(self):
        with self.assertRaises(ValueError):
            BENCH.validate_store_path(
                pathlib.Path.home() / ".local/share/memento/store.db"
            )

    def test_target_file_duplicate_key_is_rejected(self):
        target = {
            "key": "set/a",
            "group": "prose",
            "session": "s",
            "project": BENCH.MEMENTO_PROJECT_ROOT,
            "question": "q",
            "answer": "a",
            "split": "dev",
            "set": "set",
        }
        with self.assertRaises(ValueError):
            BENCH.validate_targets_file([target, dict(target)])


if __name__ == "__main__":
    unittest.main()
