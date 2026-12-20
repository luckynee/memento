import contextlib
import importlib.util
import io
import json
import pathlib
import sqlite3
import struct
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("reply-versions-bench.py")
SPEC = importlib.util.spec_from_file_location("reply_versions_bench", SCRIPT)
BENCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BENCH)


class ScoreTests(unittest.TestCase):
    def test_scores_target_and_opposite_and_neither_separately(self):
        hits = [
            {"source_id": "old"},
            {"source_id": "new"},
        ]
        self.assertEqual(
            BENCH.score_ranking(hits, "new", "old"),
            {
                "target_rank": 2,
                "opposite_rank": 1,
                "ranked_source_ids": ["old", "new"],
                "opposite_before_target": True,
                "neither": False,
            },
        )
        self.assertTrue(BENCH.score_ranking([], "missing", "also-missing")["neither"])
        self.assertFalse(BENCH.score_ranking([], "missing", None)["neither"])

    def test_opposite_without_target_counts_as_opposite_before_target(self):
        result = BENCH.score_ranking([{"source_id": "old"}], "new", "old")
        self.assertIsNone(result["target_rank"])
        self.assertEqual(result["opposite_rank"], 1)
        self.assertTrue(result["opposite_before_target"])


class BlendTests(unittest.TestCase):
    def test_blends_normalized_vectors_equally_and_handles_antipodes(self):
        self.assertEqual(
            BENCH.blend_vectors(
                struct.pack("<2f", 3, 0), struct.pack("<2f", 0, 4), "case"
            ),
            struct.pack("<2f", 2**-0.5, 2**-0.5),
        )
        self.assertEqual(
            BENCH.blend_vectors(
                struct.pack("<2f", 1, 0), struct.pack("<2f", -1, 0), "case"
            ),
            struct.pack("<2f", 1, 0),
        )

    def test_rejects_invalid_vector_blobs(self):
        invalid_pairs = (
            (b"", struct.pack("<f", 1)),
            (b"\0", struct.pack("<f", 1)),
            (struct.pack("<f", 0), struct.pack("<f", 1)),
            (struct.pack("<f", float("inf")), struct.pack("<f", 1)),
            (struct.pack("<f", 1), struct.pack("<2f", 1, 0)),
        )
        for contextual, plain in invalid_pairs:
            with (
                self.subTest(contextual=contextual, plain=plain),
                self.assertRaises(ValueError),
            ):
                BENCH.blend_vectors(contextual, plain, "case")


class FixtureTests(unittest.TestCase):
    def test_fixture_builder_contract_and_temporal_pairs(self):
        fixtures = json.loads(BENCH.FIXTURE.read_text(encoding="utf-8"))
        validated = BENCH.validate_fixtures(fixtures)
        self.assertEqual(len(validated), 32)
        for split in ("dev", "holdout"):
            cases = [case for case in validated if case["split"] == split]
            self.assertEqual(len(cases), 16)
            self.assertEqual(
                [
                    sum(case["style"] == style for case in cases)
                    for style in ("dependent", "standalone")
                ],
                [8, 8],
            )
            replies = {
                reply
                for case in cases
                for reply in (
                    case["old_reply"],
                    case["new_reply"],
                    case["control_reply"],
                )
            }
            self.assertEqual(len(replies), 48)
            ingest = BENCH.make_ingest(cases)
            timestamps = {item["source_id"]: item["ts"] for item in ingest["items"]}
            first_old = timestamps[BENCH.source_id(cases[0]["id"], "old", "user")]
            first_new = timestamps[BENCH.source_id(cases[0]["id"], "new", "user")]
            first_control = timestamps[
                BENCH.source_id(cases[0]["id"], "control", "user")
            ]
            self.assertEqual(first_new[:10], "2020-01-04")
            self.assertEqual(first_control[:10], "2020-01-05")
            self.assertEqual(first_old[:10], "2020-01-01")


class ArmTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.database = pathlib.Path(self.directory.name) / "arm.db"
        with sqlite3.connect(self.database) as database:
            database.execute(
                "CREATE TABLE segments (source_id TEXT, source_role TEXT, text TEXT, "
                "vector BLOB, plain_vector BLOB, key TEXT)"
            )
            database.executemany(
                "INSERT INTO segments VALUES (?, 'assistant', ?, ?, ?, NULL)",
                [
                    (
                        "replybench.case.old.assistant",
                        "x" * 59,
                        struct.pack("<2f", 1, 0),
                        struct.pack("<2f", 0, 1),
                    ),
                    (
                        "replybench.case.new.assistant",
                        "x" * 60,
                        struct.pack("<2f", 1, 0),
                        struct.pack("<2f", 0, 1),
                    ),
                    (
                        "replybench.case.control.assistant",
                        "control",
                        struct.pack("<2f", 1, 0),
                        struct.pack("<2f", 0, 1),
                    ),
                    (
                        "unrelated.reply",
                        "x" * 70,
                        struct.pack("<2f", 1, 0),
                        struct.pack("<2f", 0, 1),
                    ),
                ],
            )
        self.fixtures = [{"id": "case"}]

    def tearDown(self):
        self.directory.cleanup()

    def rows(self):
        with sqlite3.connect(self.database) as database:
            return database.execute(
                "SELECT source_id, vector, key FROM segments ORDER BY source_id"
            ).fetchall()

    def test_blend_is_keyed_only_for_old_and_new_and_preserves_plain_vectors(self):
        baseline = self.rows()
        BENCH.configure_arm(self.database, self.fixtures, "blend", True)
        blended = {source: (vector, key) for source, vector, key in self.rows()}
        expected = struct.pack("<2f", 2**-0.5, 2**-0.5)
        self.assertEqual(blended["replybench.case.old.assistant"], (expected, "case"))
        self.assertEqual(blended["replybench.case.new.assistant"], (expected, "case"))
        self.assertEqual(
            blended["replybench.case.control.assistant"],
            (expected, None),
        )
        self.assertEqual(blended["unrelated.reply"], (baseline[3][1], None))
        with sqlite3.connect(self.database) as database:
            plain_vectors = dict(
                database.execute("SELECT source_id, plain_vector FROM segments")
            )
        self.assertTrue(
            all(value == struct.pack("<2f", 0, 1) for value in plain_vectors.values())
        )

    def test_context_plain_selective_and_keyed_arms_are_isolated(self):
        baseline = self.rows()
        BENCH.configure_arm(self.database, self.fixtures, "selective", False)
        selective = self.rows()
        by_source = {source: (vector, key) for source, vector, key in selective}
        contextual = struct.pack("<2f", 1, 0)
        plain = struct.pack("<2f", 0, 1)
        self.assertEqual(by_source["replybench.case.old.assistant"], (contextual, None))
        self.assertEqual(by_source["replybench.case.new.assistant"], (plain, None))
        self.assertEqual(
            by_source["replybench.case.control.assistant"], (contextual, None)
        )
        self.assertEqual(by_source["unrelated.reply"], (contextual, None))
        with sqlite3.connect(self.database) as database:
            database.executemany(
                "UPDATE segments SET vector = ?, key = NULL WHERE source_id = ?",
                [(vector, source) for source, vector, _ in baseline],
            )
            database.commit()
        BENCH.configure_arm(self.database, self.fixtures, "plain", True)
        plain_keyed = {source: (vector, key) for source, vector, key in self.rows()}
        self.assertEqual(plain_keyed["replybench.case.old.assistant"], (plain, "case"))
        self.assertEqual(plain_keyed["replybench.case.new.assistant"], (plain, "case"))
        self.assertEqual(
            plain_keyed["replybench.case.control.assistant"], (plain, None)
        )
        self.assertEqual(plain_keyed["unrelated.reply"], (contextual, None))


class SafetyTests(unittest.TestCase):
    def test_rejects_managed_port(self):
        with tempfile.TemporaryDirectory() as directory:
            errors = io.StringIO()
            with contextlib.redirect_stderr(errors), self.assertRaises(SystemExit):
                BENCH.parse_args(
                    [
                        "--out",
                        str(pathlib.Path(directory) / "output"),
                        "--split",
                        "dev",
                        "--port",
                        "7377",
                    ]
                )
            self.assertIn("must not be 7377", errors.getvalue())

    def test_rejects_existing_or_repository_output(self):
        with tempfile.TemporaryDirectory() as directory:
            existing = pathlib.Path(directory) / "exists"
            existing.mkdir()
            with self.assertRaises(ValueError):
                BENCH.ensure_output(existing)
        with self.assertRaises(ValueError):
            BENCH.ensure_output(BENCH.REPO / "benchmark-output")

    def test_selective_threshold_is_sixty_characters(self):
        self.assertEqual(BENCH.MIN_PLAIN_CHARS, 60)


if __name__ == "__main__":
    unittest.main()
