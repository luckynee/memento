import importlib.util
import json
import pathlib
import sqlite3
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).with_name("real-query-bench.py")
SPEC = importlib.util.spec_from_file_location("real_query_bench", SCRIPT)
BENCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BENCH)


class QueryParsingTests(unittest.TestCase):
    def test_js_query_scope_quoting_and_multiple_calls(self):
        code = (
            'tools.memory_search({query: "say \\"hello\\"", scope: "session"}); '
            "tools.memory_search({query: 'single \\' quote'}); "
            "tools.memory_search({query: `backtick`, scope: `global`});"
        )
        self.assertEqual(
            BENCH.parse_js_calls(code),
            [
                {"query": 'say "hello"', "scope": "session"},
                {"query": "single ' quote", "scope": "project"},
                {"query": "backtick", "scope": "global"},
            ],
        )

    def test_js_query_brace_in_string_does_not_truncate(self):
        self.assertEqual(
            BENCH.parse_js_calls(
                'tools.memory_search({query: "literal } brace", scope: "project"})'
            ),
            [{"query": "literal } brace", "scope": "project"}],
        )

    def test_direct_memory_search(self):
        self.assertEqual(
            BENCH.parse_direct_memory_search(
                "mcp__memory_search", {"query": "when?", "scope": "lineage"}
            ),
            [{"query": "when?", "scope": "lineage"}],
        )

    def test_js_direct_memory_search_block(self):
        self.assertEqual(
            BENCH.parse_tool_call(
                "mcp__memory_search",
                {"code": 'query: "direct query", scope: "project"'},
            ),
            [{"query": "direct query", "scope": "project"}],
        )

    def test_opencode_part_rows_use_directory_and_millisecond_timestamp(self):
        with tempfile.TemporaryDirectory() as directory:
            database_path = pathlib.Path(directory) / "oc.db"
            with sqlite3.connect(database_path) as database:
                database.executescript(
                    "CREATE TABLE session_v2 (id TEXT, directory TEXT);"
                    "CREATE TABLE session_part (session_id TEXT, time_created INTEGER, "
                    "message_id TEXT, ordinal INTEGER, data TEXT);"
                )
                database.execute("INSERT INTO session_v2 VALUES ('s1', '/project')")
                database.execute(
                    "INSERT INTO session_part VALUES (?, ?, ?, ?, ?)",
                    (
                        "s1",
                        1797768000123,
                        "m1",
                        0,
                        json.dumps(
                            {
                                "type": "tool",
                                "name": "execute",
                                "state": {
                                    "input": {
                                        "code": 'tools.memory_search({query: "alpha"})'
                                    }
                                },
                            }
                        ),
                    ),
                )
            rows = BENCH.parse_opencode_calls(database_path)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["query"], "alpha")
        self.assertEqual(rows[0]["project"], "/project")
        self.assertAlmostEqual(rows[0]["ts"], 1797768000.123, places=3)

    def test_claude_code_row_parsing(self):
        with tempfile.TemporaryDirectory() as directory:
            projects = pathlib.Path(directory) / "projects"
            projects.mkdir()
            transcript = projects / "session.jsonl"
            transcript.write_text(
                json.dumps(
                    {
                        "type": "assistant",
                        "timestamp": "2026-12-20T12:00:00Z",
                        "cwd": "/project",
                        "sessionId": "s1",
                        "message": {
                            "content": [
                                {
                                    "type": "tool_use",
                                    "name": "mcp__opencode__execute",
                                    "input": {
                                        "code": "tools.memory_search({query: 'alpha', scope: 'session'})"
                                    },
                                }
                            ]
                        },
                    }
                )
                + "\n",
                encoding="utf-8",
            )
            rows = BENCH.parse_claude_transcripts(projects)
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["query"], "alpha")
        self.assertEqual(rows[0]["scope"], "session")
        self.assertEqual(rows[0]["source"], "claude")
        self.assertEqual(rows[0]["project"], "/project")
        self.assertEqual(rows[0]["session"], "s1")
        self.assertAlmostEqual(rows[0]["ts"], 1797768000.0)


class ExtractionTests(unittest.TestCase):
    def test_dedupe_earliest_and_prefers_opencode_tie(self):
        rows = BENCH.deduplicate_calls(
            [
                {
                    "query": "same",
                    "scope": "project",
                    "source": "claude",
                    "project": "/p",
                    "session": "c",
                    "ts": 2,
                },
                {
                    "query": "same",
                    "scope": "project",
                    "source": "opencode",
                    "project": "/p",
                    "session": "o",
                    "ts": 2,
                },
                {
                    "query": "earlier",
                    "scope": "project",
                    "source": "claude",
                    "project": "/p",
                    "session": "c",
                    "ts": 1,
                },
            ]
        )
        self.assertEqual([row["id"] for row in rows], ["rq-001", "rq-002"])
        self.assertEqual(rows[1]["source"], "opencode")

    def test_dedupe_uses_exact_timestamp_order(self):
        rows = BENCH.deduplicate_calls(
            [
                {
                    "query": "q",
                    "scope": "project",
                    "source": "claude",
                    "project": "/p",
                    "session": "c",
                    "ts": 1797768000.124,
                },
                {
                    "query": "q",
                    "scope": "project",
                    "source": "opencode",
                    "project": "/p",
                    "session": "o",
                    "ts": 1797768000.123,
                },
            ]
        )
        self.assertEqual(rows[0]["source"], "opencode")

    def test_no_project_data_exclusion(self):
        with tempfile.TemporaryDirectory() as directory:
            store = pathlib.Path(directory) / "store.db"
            with sqlite3.connect(store) as database:
                database.execute(
                    "CREATE TABLE segments (project TEXT, ts_seconds INTEGER, ts_nanos INTEGER)"
                )
                database.execute("INSERT INTO segments VALUES ('/p', 5, 0)")
            rows = BENCH.mark_excluded(
                [
                    {
                        "query": "q",
                        "scope": "project",
                        "source": "opencode",
                        "project": "/p",
                        "session": "s",
                        "ts": 5,
                    }
                ],
                store,
            )
        self.assertEqual(rows[0]["excluded"], "no_project_data")


class StorePoolTests(unittest.TestCase):
    def test_cutoff_deletion_preserves_fts_consistency(self):
        with tempfile.TemporaryDirectory() as directory:
            database_path = pathlib.Path(directory) / "store.db"
            with sqlite3.connect(database_path) as database:
                database.executescript(
                    "CREATE TABLE segments (id TEXT, ts_seconds INTEGER, ts_nanos INTEGER);"
                    "CREATE VIRTUAL TABLE segments_fts USING fts5(text);"
                    "CREATE TRIGGER segments_ai AFTER INSERT ON segments BEGIN "
                    "INSERT INTO segments_fts(rowid, text) VALUES (new.rowid, 'alpha'); END;"
                    "CREATE TRIGGER segments_ad AFTER DELETE ON segments BEGIN "
                    "DELETE FROM segments_fts WHERE rowid = old.rowid; END;"
                    "INSERT INTO segments(id, ts_seconds, ts_nanos) VALUES "
                    "('before', 9, 0), ('at', 10, 0), ('after', 10, 1);"
                )
            BENCH.delete_at_or_after(database_path, 10.0)
            with sqlite3.connect(database_path) as database:
                self.assertEqual(
                    database.execute("SELECT id FROM segments").fetchall(),
                    [("before",)],
                )
                self.assertEqual(
                    database.execute(
                        "SELECT count(*) FROM segments_fts WHERE segments_fts MATCH 'alpha'"
                    ).fetchone()[0],
                    1,
                )

    def test_lexical_query_quotes_distinct_tokens(self):
        self.assertEqual(
            BENCH.lexical_query("Alpha alpha beta's x2"), '"alpha" OR "beta"'
        )

    def test_timestamp_cutoff_keeps_subsecond_precision(self):
        self.assertEqual(
            BENCH.timestamp_components("2026-12-20T12:00:00.123456+00:00"),
            (1797768000, 123456000),
        )


class JudgmentAndScoreTests(unittest.TestCase):
    def test_judgment_validation_rejects_missing_duplicate_and_bad_verdict(self):
        invalid = (
            [{"n": 1, "verdict": "answers"}],
            [
                {"n": 1, "verdict": "answers"},
                {"n": 1, "verdict": "no"},
            ],
            [
                {"n": 1, "verdict": "answers"},
                {"n": 2, "verdict": "maybe"},
            ],
        )
        for value in invalid:
            with self.subTest(value=value), self.assertRaises((TypeError, ValueError)):
                BENCH.validate_judgment(value, 2)

    def test_judgment_validation_rejects_boolean_number(self):
        with self.assertRaises(TypeError):
            BENCH.validate_judgment([{"n": True, "verdict": "answers"}], 1)

    def test_scoring_math(self):
        candidates = [
            {"hybrid_rank_k50": 3, "hybrid_rank_k8": 3},
            {"hybrid_rank_k50": 12, "hybrid_rank_k8": None},
        ]
        result = BENCH.score_query(
            {"id": "rq-001", "query": "q"},
            candidates,
            [
                {"n": 1, "verdict": "partial"},
                {"n": 2, "verdict": "answers"},
            ],
        )
        self.assertEqual(
            result,
            {
                "id": "rq-001",
                "query": "q",
                "answerable": True,
                "found_at_8": False,
                "partial_found_at_8": True,
                "first_answering_rank": 12,
            },
        )

    def test_scoring_uses_all_answers_and_partial_for_top_eight(self):
        result = BENCH.score_query(
            {"id": "rq-002", "query": "q"},
            [
                {"hybrid_rank_k50": 12, "hybrid_rank_k8": None},
                {"hybrid_rank_k50": None, "hybrid_rank_k8": None},
            ],
            [
                {"n": 1, "verdict": "answers"},
                {"n": 2, "verdict": "partial"},
            ],
        )
        self.assertEqual(result["first_answering_rank"], 12)
        self.assertFalse(result["found_at_8"])
        self.assertFalse(result["partial_found_at_8"])

    def test_cutoff_tuple_orders_by_timestamp_then_query_id(self):
        self.assertLess(
            (BENCH.timestamp_components(10.0), "rq-002"),
            (BENCH.timestamp_components(10.001), "rq-001"),
        )


if __name__ == "__main__":
    unittest.main()
