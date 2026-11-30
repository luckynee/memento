# memento design

Status: v1 design, 2026-11-18. Facts below were verified against official docs on that date; versions are pinned.

## Problem

Switching models inside a long harness session (for example Opus at 500k tokens to an OpenAI model) replays the whole transcript to the new model. Provider prompt caches are keyed per model, so the first request after a switch is a full uncached prefill, every later turn pays cached-read cost on the whole prefix, and models reason worse over long, mostly stale context.

memento stores a filtered, segmented copy of each session in Qdrant or SQLite and lets the new model work from:

1. a small, frozen working-state digest (always injected),
2. a verbatim recent tail of the transcript,
3. on-demand recall through a `memory_search` tool.

It is retrieval over conversation history scoped by metadata. The digest exists because retrieval alone cannot surface facts the model does not know to ask about.

## Components

```
OpenCode plugin (TypeScript, adapters/opencode)      memento (Rust workspace)
  event subscribe -> map to neutral turns ------->   mementod (axum HTTP, 127.0.0.1:7377)
  ingest transcript items                              segmenter, fastembed dense vectors
  context hook: model differs from origin?              Qdrant or SQLite: dense + lexical, RRF
    -> [digest] + [recent tail] + [post-switch]       memento CLI (HTTP client of mementod)
  tool memory_search -> daemon                          scope, lineage, forget, stats, digest
  command memento-continue -> lineage + digest
```

- Core (Rust) is harness-agnostic and model-free. Harness adapters map native transcripts to the neutral ingest schema.
- Native mode (SQLite and the Candle embedder on the host) is the default for new setups. Docker mode uses Docker Compose with `qdrant/qdrant:v1.20.2` and a `mementod` image.

## Pinned stack

| Item | Version | Notes |
| --- | --- | --- |
| Qdrant server | `qdrant/qdrant:v1.20.2` | HTTP 6333, gRPC 6334, storage `/qdrant/storage`, health `/healthz` `/readyz`; image has no curl/wget |
| `qdrant-client` | 1.20.0 | gRPC only, connect to 6334 |
| `fastembed` | 7.7.1 | Snowflake/snowflake-arctic-embed-s, 384 dims, cosine; Candle CPU backend |
| Lexical | Qdrant server-side `qdrant/bm25` | Self-hosted since 1.15.3, via `Document` / `DocumentBuilder`, sparse vector with `Modifier::Idf` |
| Fusion | Qdrant RRF (`Fusion::Rrf`) | recency rerank done in Rust, see Search |
| OpenCode | v2.3.2, `@opencode/plugin` 2.x | Promise plugin API |

## Identity and scope

- `harness`: adapter id, for example `opencode`.
- `project`: canonical project key (OpenCode `ctx.location.project.id`).
- `session`: harness session id.
- Lineage: a session may declare a `parent` session (continuation or fork). Lineage of S is S plus all ancestors; a fork can limit visible ancestor segments using `parent_cutoff`.
- Search scopes: `session`, `lineage`, `project`, `global`. The CLI defaults to `project`, or `lineage` when a session is supplied.
- Retention mode per session: `continuation` (default) or `keep`. Explicit forgetting uses `memento forget --session|--lineage|--whole-project`.

## Neutral ingest schema

```json
{
  "harness": "opencode",
  "project": "proj_123",
  "session": "ses_abc",
  "items": [
    {
      "source_id": "msg_1",
      "ts": "2026-11-18T10:00:00Z",
      "role": "user",
      "text": "...",
      "kind_hint": null,
      "tool": null
    },
    {
      "source_id": "msg_2:tool:call_7",
      "ts": "2026-11-18T10:00:05Z",
      "role": "tool",
      "text": "",
      "kind_hint": null,
      "tool": { "name": "edit", "input": { "filePath": "src/a.rs" }, "output": "...", "ok": true }
    }
  ]
}
```

`role` is one of `user`, `assistant`, `tool`. Adapters drop reasoning content (provider-specific, often encrypted).

### Recalled flag (memory echo)

`IngestItem.recalled` is optional (`default false`, omitted from JSON when false, so old clients and old data are unaffected). An adapter sets it on `assistant` items that echo the recalled text, within a turn in which the agent called a memento recall tool (`memory_search`, `memory_digest`, `memory_continue`; matched by tool-name suffix after `__`, `/` or `.`, so `mcp__memento__memory_search`, `memento_memento/memory_search` and `memento.memory_search` all count) or in which memento injected stored context (continuation, resume or compaction digest, project primer, subagent parent memory). The flag exists because an answer that restates recalled memory is ingested like any other assistant note, and a model paraphrase, including an unsupported rationale, then competes with the original statement in later searches.

Segmentation copies the flag onto stored assistant segments (`Segment.recalled`); user and tool segments initially have it false. After writing an ingest containing a recalled assistant item, the daemon uses the first such item's timestamp to select the latest `user_request` source in the same harness, project and session, no later than that timestamp and at most 30 minutes earlier. If any stored chunk of that source contains `?`, all its `user_request` chunks are marked recalled; scaffolding was already stripped during segmentation. Assistant boundaries are ignored. Ties use source ID order. This also covers a question ingested in an earlier request. SQLite stores the flag in `segments.recalled INTEGER NOT NULL DEFAULT 0`; Qdrant stores a `recalled` payload field that is absent when false.

This is a best-effort heuristic, not a turn identifier. If the opening user message was skipped or deduplicated, an older question within the window may be flagged instead; a question embedded in code can also be flagged. A latest non-question prevents flagging older questions, and a question more than 30 minutes before the recalled assistant item is missed. Only `user_request` kinds are affected, never decisions or constraints. The flag changes search ordering only; it deletes nothing and leaves digests unchanged. SQLite preserves a true flag across upserts; Qdrant full-point upserts can clear it on re-ingest because preserving it would require an extra read.

Per-item echo rule (`crates/memento-core/src/echo.rs`, mirrored in `adapters/opencode/src/echo.ts`; parity fixture `crates/memento-core/tests/fixtures/recall-echo-cases.json` is consumed by a Rust test and a bun test): the turn-level trigger above only selects candidate turns. Each assistant item in a candidate turn is flagged only if it echoes the recalled text. Tokens are maximal runs of `[a-z0-9_]` after ASCII lowercasing (non-ASCII characters are separators, so non-Latin text yields no tokens), length >= 2, minus a fixed stopword list (common function words plus wrapper words such as `recalled`, `earlier`, `session`, `memory`, `decided`, `remember`). Item and recalled tokens are sets, `n` is the item token count. An item is an echo when `n < 8` or `|item ∩ recalled| / n >= 0.75`; otherwise it is new work and is not flagged. When no recalled text is available for the turn, every assistant item of the turn is flagged (the earlier turn-level behavior). Known limit: because of the ASCII tokenizer, an item in a non-Latin language has `n < 8` and is always treated as an echo.

Recalled text per path: OpenCode `memory_search` (the plugin's own tool) passes the text it returns to `noteRecall`; OpenCode tool-part fallback uses the `output` of recall tool parts in the turn; OpenCode injection passes the injected `<memento-...>` text to `noteInjection`, kept per session (with the rewind snapshot) until the first user message consumes it. Claude Code, Codex and agy use the tool-result text of recall tool calls in the turn and the text of items containing a `<memento-digest` or `<memento-continuation` block; agy results arrive as separate `agy_result` items, which are used when a recall call carries no output. The SessionStart hook writes the injected context into the `injected/<harness>-<session>` marker; an empty (old) marker keeps the turn-level behavior.

Rerank rule: when at least one candidate is not recalled and is not progress narration, every recalled segment is sorted after all non-recalled candidates (score order is kept within each group). Recalled notes are never dropped, so they still answer when nothing else matches. When no segment is flagged the order is identical to earlier releases, and the digest renderer is unchanged.

Detection per harness:

- **OpenCode** (`adapters/opencode/src/ingest.ts`, `index.ts`): the plugin's `memory_search` implementation records the current user turn when called, including inside code mode; child tool calls resolve to the root session. Assistant items from that turn are flagged on ingest, including replays. Tool-part detection remains a fallback. The `context` hook hashes any injected `<memento-digest|continuation|parent-memory|project-primer>` text and notes a new injection only when the hash changes, so a persistent instruction flags only the first turn after it appears. The cursor re-sends the last assistant message, so the state keeps a snapshot from before that message and rewinds to it.
- **Claude Code, Codex, agy** (`crates/memento-cli/src/cross_harness.rs`): the transcript importer marks assistant items in any turn (items up to the next non-injected user message) that contains a recall tool call. Shell invocations of `memento search`, `digest`, or `continue`, including absolute executable paths ending in `/memento`, also count. The shell matcher recognizes simple commands and command separators but not wrappers, global CLI options, shell expansions, or nested shell scripts. Codex code mode normalizes MCP calls to `exec`; the inner tool name is kept when the script calls a memento recall tool. Transcripts do not record hook injections, so the SessionStart hook writes an `injected/<harness>-<session>` marker in the state directory when it injects a claimed continuation or a compact-resume digest, and the next import of that session flags the first real turn and removes the marker.
- **Not covered**: subagent parent-memory digests (the subagent transcript is not tied to the hook's session id; a subagent that calls a recall tool is still flagged), OpenCode compaction summaries, legacy cursors already inside a turn, a plugin restart in the middle of an OpenCode turn, and the CLI/MCP `note` path (explicit notes are never flagged). Data stored before this change is not backfilled; flagged rows only appear for new ingests.

### Keyed decisions (explicit supersession)

Conflicting versions of one decision (two release codenames) cannot be resolved by ranking, so an explicit note can carry a stable key and the newest note per `(project, key)` is current; older ones are superseded. `IngestItem.key` is optional (`default None`, omitted when absent) and is copied to `Segment.key` for user and assistant items only; tool items ignore it. Keys are never generated: only `memento note --key` and MCP `memory_note` (and `memento ingest` payloads written by hand) set them, and adapters send none. Old clients and stored data are unaffected.

Normalization is one function, `memento_core::key::normalize_key`: lowercase ASCII; whitespace, `_`, `/` and `:` become `.`; any character outside `[a-z0-9.-]` is an error (non-ASCII included); repeated dots collapse; leading and trailing dots are trimmed; the result must be 1 to 64 characters. The daemon normalizes every ingested key and rejects an invalid one with 400 `invalid_key`; the CLI and MCP normalize before sending. Recommended keys are specific (`release.codename`, `db.engine`); broad keys such as `release` or `architecture` would make unrelated decisions supersede each other.

Currentness: among the project's segments with the key, the winner is the greatest `(ts, segment id)` (the daemon's UUID breaks timestamp ties, never a database rowid), so out-of-order ingest cannot change the answer. All chunks of one note (`harness`, `session`, `source_id`) are current or superseded together. Supersession crosses kinds: a newer `constraint` supersedes an older `decision` with the same key. Different keys on one topic never suppress each other. Re-asserting an older text under the same key makes it current again (a new note with a new timestamp), and keyed segments are exempt from near-duplicate removal at ingest so the re-assertion is not dropped. `forget` deletes keyed segments like any other, which can make an older note current again.

Store contract: `Store::keyed_segments(project, keys)` returns the project's keyed segments (all keyed segments for `None`), and `Store::latest_by_keys(project, keys)` returns `key -> KeyLatest { ts, id, harness, session, source_id }` through `memento_core::key::latest_per_key`. SQLite stores a nullable `segments.key` column with index `segments_key(project, key, ts_seconds, ts_nanos)`; Qdrant stores a `key` payload field (absent when none) with a keyword payload index and filters on `project` plus `key`, reducing in Rust; the existing datetime `ts` index was sufficient, so no extra index was added.

Search: after candidate retrieval the daemon looks up the latest note per key for each keyed candidate, scoped to the candidate's project (the request project, or each candidate's own project for `global` scope), ignoring sessions that are hidden by deletion or collection. A keyed candidate that is not current is `superseded`. The sort key is `(superseded, recalled demotion, score order)`, so a current recalled note beats a superseded unrecalled one and the recalled sort-last rule applies inside each tier. Hits gain optional `key` and `superseded` fields (omitted when absent or false). Promotion: if the final top-k contains a superseded hit whose current note is not among the hits, the daemon inserts the current note immediately before the highest-ranked superseded sibling, with that sibling's score, and drops the last hit when over `k`; with a tight `k` the current note therefore replaces the superseded one. Promotion ignores the `kinds` filter because the current note may have a different kind. The superseded note is still returned for historical queries. Without keyed candidates no lookup runs and ranking is identical to before (unit-tested).

Annotations for agents: framed search output (`format_search`, MCP `memory_search`, CLI `--framed`) and the plain CLI search line show `[key: <key>]` for current keyed hits and `[superseded: newer note for <key> exists]` for superseded ones. JSON output carries `key` and `superseded`. The digest keeps, in "Constraints and decisions", only the entry with the greatest `(ts, id)` per key across all entry kinds (an older keyed decision is dropped when a newer keyed entry of any kind exists), shows `[key: <key>]` after the kind tag, and is unchanged for unkeyed entries (byte-stable for identical data, unit-tested).

Note writers: `memento note --key K` and MCP `memory_note` with `key` validate with the normalizer and report on success the normalized key, how many earlier notes in the project it supersedes (distinct notes, excluding the one being written), a preview of the most recently replaced one (about 80 characters), and up to five existing project keys that share a dot-separated segment or are within edit distance 2 as a non-blocking hint. The daemon computes this before storing and returns it as `IngestResponse.keys: [{ key, replaced, replaced_preview?, similar? }]` (omitted when the request has no keyed item).

## Segmentation policy (Rust, unit-tested)

Raw transcripts are not indexed. Tool output dominates coding sessions and file contents in history go stale.

| Input | Kind | Stored text |
| --- | --- | --- |
| user text | explicit `decision` or `constraint` hint; otherwise, without a hint, a conservative decision/constraint phrase rule; else `user_request` | full text, chunked |
| assistant text | `kind_hint` if valid (`decision`, `constraint`, `task`), else `assistant_note` | full text, chunked |
| tool in edit set (`edit`, `write`, `patch`, `apply_patch`, `multiedit`) | `file_change` | `<tool> <paths>` plus rendered body truncated to 2000 chars |
| tool in shell set (`bash`, `shell`) | `command` | command line plus output tail: last 1000 chars when `ok == false`, last 400 chars when `ok == true` |
| tool in read set (`read`, `grep`, `glob`, `list`, `webfetch`, `websearch`) | `file_ref` | `<tool> <path or pattern>` only, no output |
| todo tools (`todowrite`) | `task` | rendered todo list |
| subagent tools (`task`, `subagent`) | `assistant_note` | `<tool>` plus output truncated to 2000 chars (subagent reports are dense summaries) |
| any other tool (MCP, LSP, unknown) | dropped by default | configurable through `SegmentPolicy` |

- Chunking: max 1000 chars, 150 char overlap, split on paragraph, then line, then whitespace boundaries. The embedding model truncates input at 512 tokens, and code tokenizes densely, so chunking limits input size. Every segment kind is chunked, including `file_change` and `command` text.
- User text without a hint is classified at ingest after scaffolding is stripped. `detect_user_kind` ignores fenced and inline code, block quotes, indented code and double-quoted text for detection, and matches explicit decision phrases or conservative durable constraint phrases; decisions take precedence. Decision cues in question-mark sentences or recognized indirect memory-recall framing are ignored, as are question-leading sentences, delegated prompts beginning with `You are a subagent spawned by another session.`, and decision sentences containing `for exactly one`. Recall framing remains active across periods until a question mark, exclamation mark, newline or semicolon, so it can also suppress a later decision in that span. This is an English phrase heuristic, not semantic inference: it misses many decisions and constraints and can mistake quoted or task-specific prose for durable facts. Assistant text is not automatically classified. Existing stored kinds are not backfilled, although re-ingesting a source can update its kind.
- Path is taken from input keys `filePath`, `path`, `file`, `pattern` (first present); `webfetch` uses `url`, `websearch` uses `query`. For patch-style input (`patch`, `patchText`, `diff`, or `input` string) paths are parsed from `*** Add File: `, `*** Update File: `, `*** Delete File: `, `*** Move to: ` and `+++ b/` lines. The deduplicated paths are stored in first-seen order in `paths`, joined with `, ` in file-change text, and the first path is stored in `path`.
- A shell command that is a single simple invocation (no pipes, redirects, `;`, `&&`, `||`, backticks or `$(`) of `cat`, `head`, `tail`, `nl`, `less`, `more`, `bat`, or `sed -n ...p` with file operands is a file read: it becomes a `file_ref` with the operands as paths, and its output is not stored. Failed commands always keep a status line (`Exit code: N`, `Exit code N`, `Process exited with code N`, or `Exit status: failed`). A command the harness reports as completed is still treated as failed (failure output limit and status line) when its output contains a non-zero exit line or `Exit status: failed`.
- A file-change body uses the first string in `patchText`, `patch`, `diff`, `input` order; otherwise, if both `oldString` and `newString` are strings, it renders `--- old`, the old string, `+++ new`, and the new string on separate lines. Otherwise it uses a `content` string or compact JSON as a fallback. The body is truncated before chunking.
- Point id: UUIDv5 over `harness/session/source_id/chunk_index`, so re-ingest is idempotent.
- Empty segments are skipped.

## Noise and prompt injection

Harness scaffolding is not session memory, and stored text is untrusted when it is shown to a model again.

- OpenCode v2.3.2 (verified on 40 local sessions): user `text` has no injected blocks; agent prompts live in system instructions (not ingested); skill bodies are `skill` tool results; harness notices are `synthetic` records. The adapter skips `system` and `synthetic` records.
- Adapters set `injected: true` on harness-generated items; the segmenter skips them.
- `SegmentPolicy.scaffold_strip_tags` removes `<system-reminder>`, `<skill_content>`, `<environment_context>`, `<user_instructions>`, `<command-message>`, `<command-name>`, `<local-command-stdout|stderr|caveat>`, `<subagent>`, and memento's own `<memento-*>` wrappers from user and assistant text only when a matching closing tag exists, counting nesting of the same name and treating other names as content; unclosed openings are kept while scanning continues for complete blocks. `scaffold_unwrap_tags` keeps the inner text of `<command-args>`. Text that is empty after stripping is skipped.
- `ignored_tools` (`skill`, `memory_search`, `question`, `execute`) and `self_command_prefixes` (`memento `, `mementod `) prevent ingesting skill bodies and memento's own output.
- The digest contains user requests, decisions, constraints, assistant notes, the latest todo list, changed and inspected file paths, and a few recent commands with exit status and a short (160 char) output tail, failures first. Other tool output (file contents, subagent reports) never reaches it; file reads are stored as path pointers only. Search results may include tool output because they arrive as tool output.
- Continuation framing (CLI hooks and OpenCode adapter) states that the digest omits full command output and file contents, tells the model to answer only the current user message because past requests are already-handled history, to search memory before concluding something was not recorded, and to read or grep workspace files for code details. The CLI hook prints a runnable `memento search "<query>" --harness ... --project ... --session ...` with the real, shell-quoted values.
- Every `<memento-` or `</memento-` sequence in rendered text is escaped to `&lt;`, so stored text cannot close the wrapper. Digest, continuation, and search output are framed as reference data, not instructions, with current instructions taking precedence.
- Residual risk: assistant-authored text that quotes an attack is still shown (escaped and framed).

## Qdrant data model

`MEMENTO_STORE=qdrant|sqlite` selects the backend. A directly launched `mementod` defaults to `qdrant`; native `memento setup`, the default for new installations, starts it with `MEMENTO_STORE=sqlite`. Docker mode uses Qdrant. SQLite uses `MEMENTO_SQLITE_PATH`, defaulting to `${XDG_DATA_HOME:-~/.local/share}/memento/memento.db`; it creates parent directories and a new database with mode 0600 on Unix. SQLite needs no Qdrant service. `/health` retains the `qdrant` field for compatibility and reports the active store's health.

SQLite uses a versioned WAL database with segments, sessions and continuations tables, preserving Qdrant's deterministic point IDs. Segment payload fields are columns, with indexes on project, harness/session, kind, source and timestamp; dense vectors are little-endian f32 blobs with a `vector_model` marker. An external-content FTS5 index is synchronized by triggers; its update trigger runs only when text changes. Each database operation runs on a blocking worker behind one connection mutex. Dense candidates use exact cosine after scope filtering. Lexical candidates use sanitized, quoted OR terms and FTS5 `porter unicode61`: unlike Qdrant's BM25 tokenizer, it does not remove English stopwords and its tokenization, stemming and BM25 scoring can differ. For each filtered top-50 list, fusion sums `1/(2 + rank)` with zero-based rank, matching Qdrant v1.20.2's default RRF; tied SQLite results use point ID order, while Qdrant does not specify tie breaking.

SQLite search lazily caches segment payloads and decoded vectors in memory and applies the same scope filters before exact cosine scoring. Segment writes invalidate the cache while holding the connection mutex; `PRAGMA data_version` also detects commits from other SQLite connections. The cache is rebuilt on the next search. The lexical query uses an FTS-first cross join to avoid a SQLite planner choice that repeatedly evaluates FTS per project row.

`mementod` embeds with Snowflake/snowflake-arctic-embed-s on the Candle CPU backend, prefixing queries only with `Represent this sentence for searching relevant passages: `. `MEMENTO_EMBEDDER=candle` is accepted for compatibility and any other value, including `onnx`, fails at startup. `mementod warmup` downloads the model; native setup and update refresh warm it before starting or restarting the daemon. Fastembed gives `HF_HOME` precedence, then `FASTEMBED_CACHE_DIR`, then `${XDG_CACHE_HOME:-~/.cache}/memento/models`; the image sets `FASTEMBED_CACHE_DIR=/opt/memento/models` explicitly.

For Candle, the daemon sets both `RAYON_NUM_THREADS` and `CANDLE_NUM_THREADS` before starting its async runtime to `MEMENTO_EMBED_THREADS`, or the available CPU count capped at four by default. The value must be a positive integer. This also affects other Rayon users in the daemon.

`mementod migrate [--qdrant-url URL] [--prefix PREFIX] [--to PATH] [--force]` scrolls all three Qdrant collections without writing to Qdrant, re-embeds segments in batches with the selected backend, and copies sessions and continuations with their IDs and payloads. URL and prefix default to `MEMENTO_QDRANT_URL` and `MEMENTO_COLLECTION_PREFIX`, or `http://127.0.0.1:6334` and `memento`; the destination defaults to `MEMENTO_SQLITE_PATH` or the normal SQLite path. The command warns and counts segment payload keys ignored by the normal segment parser; `source_role` and `provenance` are additionally preserved for deduplication. It verifies copied counts, builds a temporary database in the destination directory, then installs it atomically. An existing destination requires `--force`, no WAL or SHM sidecars, and an exclusive SQLite lock; stop the daemon before migration. The source must remain quiescent for a consistent snapshot: scrolling is not a cross-collection snapshot, and counts verify copied points rather than concurrent source changes.

### Embedding model migration

Each vector is marked with its model; older unmarked vectors are treated as `BAAI/bge-small-en-v1.5`. Dense search and dense deduplication use only the current model, while lexical search covers all segments. SQLite schema v4 adds the nullable `segments.key` column and index `segments_key(project, key, ts_seconds, ts_nanos)`; a v3 database is upgraded in one transaction after writing `<db>.v3-backup` (mode 0600, `VACUUM INTO`, replacing an older backup), and a v1 or v2 database continues through v3 to v4 (its own `.v1-backup` or `.v2-backup`, no extra v3 backup). A v0.4.x binary without keys refuses a v4 database (`unsupported SQLite schema version 4`); to downgrade, stop the daemon and restore `<db>.v3-backup`, which drops data written after the upgrade. SQLite schema v3 adds `segments.recalled` (default 0). A v2 database is upgraded after writing `<db>.v2-backup` (mode 0600, `VACUUM INTO`, replacing an older backup), so v1 databases get `<db>.v1-backup` and then the v3 column; the v2-to-v3 step is a single transaction. A v0.4.0 binary refuses a v3 database (`unsupported SQLite schema version 3`); to downgrade, stop the daemon and restore `<db>.v2-backup`, which drops data written after the upgrade. SQLite upgrades a v1 database to schema v2 after writing `<db>.v1-backup` (mode 0600) with `VACUUM INTO`; every upgrade of a v1 database atomically replaces an older backup, so a rollback followed by a later upgrade keeps the newest v1 data. On serve, a background task re-embeds older vectors in batches, newest first in SQLite, pauses while requests are in flight, and resumes after restart; guarded writes do not overwrite re-ingested or deleted segments. `mementod reembed` performs the conversion in the foreground and refuses to run while the daemon lock is held. Qdrant backfill uses a process-local write gate and full-point upserts, assuming the daemon is the sole writer of its collections. Qdrant-to-SQLite migration re-embeds and marks the resulting vectors with the current model.

To roll back a SQLite upgrade, stop the daemon, restore `<db>.v1-backup`, and run the previous release. The backup is a snapshot taken at upgrade time, so memories stored after the upgrade are not in it.

Qdrant collection `memento_segments`:

- named dense vector `dense`: 384, cosine.
- named sparse vector `bm25`: `Modifier::Idf`, filled server-side with `Document { model: "qdrant/bm25" }`.
- payload: `harness`, `project`, `session`, `kind`, `text`, `source_id`, `chunk_index`, `ts` (RFC 3339), `tool` (optional), `path` (optional), `paths` (keyword array), `vector_model`, `recalled` (absent when false), `key` (absent when none). Old points without `paths` fall back to their `path`.
- keyword indexes: `project` (`is_tenant = true`), `harness`, `session`, `kind`, `path`, `paths`, `source_id`, `vector_model`, `key`; datetime index on `ts`.

Collection `memento_sessions` (registry): payload-only points if the Rust client supports a collection without vectors, otherwise a 1-dim dummy dense vector. Point id: UUIDv5 over `harness/session`.

- payload: `harness`, `project`, `session`, `parent`, `parent_harness` and `parent_cutoff` (optional RFC 3339), `retention`, `created`, `title`, activity and deletion timestamps, and `deleted_reason` (optional).
- keyword indexes: `harness`, `project`, `session`, `parent`.
- Linking rejects cycles and self-parenting (409).

Lineage terms:

- ancestors(S): S, its parent, the parent's parent, up to the root (cycle-safe, max depth 64).
- Each ancestor's effective cutoff is the earliest `parent_cutoff` on the path from S to that ancestor, or absent if no link has one. S itself has no cutoff.
- descendants(S): S and every session whose ancestor chain contains S.
- Search scope `lineage` uses ancestors(S). `forget` scope `lineage` uses descendants(S), so forgetting a continuation never deletes the parent history that siblings still use.

Search:

1. Qdrant query: prefetch dense (limit 50) and bm25 (limit 50), both under the scope filter and optional `kinds` filter, fused with RRF at the top level with an explicit `limit` of 100. Dense candidates additionally require the current `vector_model`; lexical candidates include every model. SQLite likewise returns up to 100 fused candidates from its two top-50 lists with the same model restriction on dense search. For lineage scope, each ancestor's `(harness, session)` clause also requires `ts <=` its effective cutoff when present. No formula query: RRF scores are sums of `1/(k + rank)` and Qdrant's docs warn that an unweighted decay term dominates them.
2. Rerank in Rust (pure, unit-tested): first drop `assistant_note` and `task` candidates that are progress narration (`is_progress_narration`: trimmed text under 200 characters starting with `I'll`, `I will`, `I am going to`, `I'm going to`, `Let me`, `Now I`, `Next I`, `Checking`, `Running`, `Looking`, `Reading` or `Starting` at a word boundary, case-insensitive, unless it contains a `decid*`, `chose`, `chosen`, `choosing` or `because` word or a number with a time, percent or size unit; `RerankConfig::drop_progress_narration`, default on; storage and digests keep these notes). Then `normalized = rrf_score / max_rrf_score`, `final = normalized * question_factor * absence_factor * kind_factor + recency_weight * exp(-ln2 * age / half_life) + exact_match_bonus` where `question_factor` is 0.6 for a `user_request` whose trimmed text ends in `?` or begins with a question word, and 1 otherwise; `absence_factor` is 0.4 when every non-empty sentence or line states absence, and 1 otherwise; `kind_factor` defaults to 0.6 for `command` when the query has no identifiers or flag tokens, and 1 otherwise. Age is measured against the newest `ts` in the candidate set (not wall clock, so results are reproducible), defaults `recency_weight = 0.15`, `half_life = 24h`. The default maximum exact-match bonus of 0.5 is proportional to the fraction of query identifiers matched case-sensitively in the candidate text or first path, with no adjacent alphanumerics or `_`, `.`, `-` characters (`/` and `:` count as boundaries so file names match inside paths); a following period not followed by an alphanumeric is punctuation. Query identifiers are whitespace-separated tokens with surrounding punctuation trimmed; they contain `_`, `.`, `/`, `::`, or `-` between alphanumerics, mixed letters and digits, or a lowercase-to-uppercase transition. Tokens made only of lowercase alphabetic parts separated by hyphens are not identifiers. For command demotion only, a whitespace-separated token starting with `-` or `--` followed by an alphanumeric is a flag; this exemption does not change identifier bonus rules. Keyed supersession (see Keyed decisions) is applied as a primary sort tier, `(superseded, recalled demotion, score)`, before the tie-break below, and only when a candidate has a key. Ties break on `(ts desc, source_id, chunk_index)`. Keep only the best-ranked chunk per `(harness, session, source_id)`, leaving empty source IDs ungrouped, and return up to `k` distinct hits (default 8, max 50). The bounded candidate pool may contain fewer than `k` distinct messages.

## Digest

`GET /v1/digest` builds a deterministic working-state document for a session lineage (ancestors) within a char budget (default 12000). Segments are loaded fully by scroll using the same ancestor cutoff filters as lineage search and sorted by `(ts, source_id, chunk_index)` before rendering; chunks of one source are re-joined (overlap removed) and rendered as one entry, never split mid-entry. Absence-only assistant notes, decisions and constraints are omitted; mixed entries remain. Each section has its own share of the budget and unused share flows to the next section:

| Section | Share | Selection | Rendered order |
| --- | --- | --- | --- |
| Header (harness, project, lineage) | fixed | | |
| Constraints and decisions | 27% | newest entries that fit; bare acknowledgements are omitted and entries longer than 300 chars are truncated deterministically | chronological |
| Current tasks | 8% | latest `task` entry only | as stored |
| Recent notes | 8% | newest `assistant_note` entries that fit | chronological |
| Past user requests (already handled) | 32% | newest entries that fit; an entry longer than 600 chars is truncated deterministically | chronological |
| Files changed | 7% | distinct paths across all `file_change` `paths`, newest change first | newest first, preserving path order within a change |
| Recent commands | 11% | up to 5 `command` entries, failures first then newest; command line (160 chars), `(exit: N)` or `(failed)` when known, 160-char output tail | newest first |
| Files inspected | 7% | distinct `file_ref` paths not already under Files changed | newest first |

Failed commands always carry a status line in stored text: the harness's own header (`Exit code: N`, `Process exited with code N`) or `Exit status: failed`.

Identical stored data yields byte-identical output, which keeps the injected prefix cacheable.

The optional `subagent` profile uses parent-memory framing, omits the newest `user_request` in the lineage, and omits `assistant_note` entries whose trimmed text has fewer than 40 characters. The default profile is unchanged. Section order, selection and budget rules remain the same.

## Daemon HTTP API (mementod, JSON)

All routes under `http://127.0.0.1:7377`. Optional bearer token via `MEMENTO_TOKEN`; when set, every route except `/health` requires `Authorization: Bearer <token>`.

| Method and path | Body or query | Response |
| --- | --- | --- |
| `GET /health` | | `{ "ok": true, "qdrant": true, "version"?: "x.y.z", "embedding_model": "Snowflake/snowflake-arctic-embed-s", "reembed_pending": n }` |
| `POST /admin/shutdown` | loopback peer and bearer token when configured | graceful shutdown accepted |
| `PUT /v1/sessions` | `{ harness, project, session, parent?, parent_harness?, parent_cutoff?, require_parent?, parent_if_unset?, retention?, title? }`; `parent_cutoff` is an RFC 3339 timestamp; absent fields keep stored values, except an explicit parent link without a cutoff clears it; `parent_if_unset` atomically applies parent fields only when the stored parent is absent or matches, preserving an existing cutoff when none is supplied; `created` is set once | session record |
| `GET /v1/sessions` | `?harness?&project?&include_deleted?` | `{ sessions: [...] }` |
| `POST /v1/sessions/release` | `{ harness, project, session, reason? }` | `{ released, removed: [{ harness, session }] }` |
| `POST /v1/maintenance/sweep` | `{ project?, dry_run? }` | stale and removed session keys |
| `GET /v1/sessions/{harness}/{session}/lineage` | | `{ lineage: ["ses_child", "ses_parent", ...] }` |
| `POST /v1/ingest` | neutral ingest schema; items may carry an optional `key` (normalized by the daemon, invalid keys return 400 `invalid_key`) | `{ segments: n, skipped: n, duplicates: n, keys?: [{ key, replaced, replaced_preview?, similar? }] }`; `keys` appears only when an item was keyed |
| `POST /v1/search` | `{ harness, project, session, query, scope?, k?, kinds? }` (empty harness and session allowed for project/global) | `{ hits: [{ id, score, kind, text, harness, session, ts, path?, key?, superseded? }] }`; at most one best-ranked chunk per message; `key` and `superseded` only on keyed hits (`superseded` omitted when false) |
| `GET /v1/digest` | `?harness&project&session&budget&profile`; profile is `default` or `subagent`, unknown values return 400 `invalid_profile` | `{ text, segments }` |
| `POST /v1/forget` | `{ harness, project?, session?, scope: "session" or "lineage" or "project", dry_run? }` | `{ deleted: n, would_delete: n, sessions: [{ harness, session }] }`; dry runs report matching segments and sessions without deleting or collecting |
| `GET /v1/stats` | `?harness?&project?&session?` | counts by kind |

Errors: `{ "error": { "code": "...", "message": "..." } }` with 4xx/5xx.

## CLI (memento)

`memento [--url URL] <command>`; `MEMENTO_URL` default `http://127.0.0.1:7377`.

The release binary embeds the OpenCode plugin bundle, harness skills, and daemon Compose definition. `memento setup` installs the plugin under `${XDG_DATA_HOME:-~/.local/share}/memento/opencode-plugin/`, configures OpenCode to load it, installs embedded skills by default, and saves choices in `${XDG_CONFIG_HOME:-~/.config}/memento/install.json`. The receipt also records installer method, binary directory, and version. `--opencode-plugin DIR`, `--skills-source DIR`, `MEMENTO_OPENCODE_PLUGIN`, and `MEMENTO_SKILLS_DIR` override embedded assets for development checkouts. `install-skills --source DIR` accepts an optional source override. Setup can offer to start the managed daemon; `--start-daemon` requests that in non-interactive use.

In Docker mode, `memento daemon up|down|status|logs [-f]|pull` manages the embedded Compose definition at `${XDG_DATA_HOME:-~/.local/share}/memento/compose.yaml` through `docker compose -p <project>` (`memento`, or `MEMENTO_COMPOSE_PROJECT`); `up` waits for health. The daemon image defaults to `ghcr.io/luckynee/mementod:<cli version>` and can be overridden with `MEMENTO_DAEMON_IMAGE`. Qdrant v1.20.2 uses the existing `memento_qdrant_storage` volume. `MEMENTO_TOKEN`, `MEMENTO_STALE_DAYS`, and `MEMENTO_STALE_SWEEP_SECS` pass through to the daemon. In native mode, `up`, `down`, `status` and `logs` manage the native daemon, while `pull` is unavailable. External mode offers status only; `ensure` starts native mode if needed and does not start Docker or external mode.

`memento daemon migrate [--yes] [--keep-docker-running] [--force]` moves Docker memory to native storage: it detects the Compose project's `qdrant_storage` volume, stops only the Docker `mementod`, runs `docker run --rm --network <project>_default --user <uid>:<gid>` with the image for this CLI version (or `MEMENTO_DAEMON_IMAGE`) and `mementod migrate --qdrant-url http://qdrant:6334 --to /out/memento.db`, saves `daemon_mode` native, starts native mode, verifies the segment count, then runs `docker compose stop` (never `down -v`). Failure restarts Docker `mementod`, restores the saved setup and any `--force` backup (`memento.db.bak-<UTC timestamp>`). `memento daemon prune-docker [--yes] [--force]` then removes the old stack: it lists the project's containers, networks and volumes by `com.docker.compose.project` label, previews them with the volume size, and after confirmation (`--yes` required without a terminal) runs `docker rm -f`, `docker network rm`, `docker volume rm` and deletes `compose.yaml`. It refuses when the saved mode is `docker`, and when the mode is `external` and the volume exists unless `--force`; it never touches native data. `memento update` and `memento setup` offer migration on a terminal when Docker memory exists and the saved mode is not native; `memento doctor` warns.

Setup saves `daemon_mode` as `docker`, `native` or `external`; legacy `managed_daemon` true maps to Docker and false to external, and the boolean remains for older clients. Native is the fresh-setup default; saved setups keep their mode. Native setup warms the Candle model, then starts `mementod` with SQLite, a loopback bind, `MEMENTO_LOCK_PATH=${XDG_STATE_HOME:-~/.local/state}/memento/mementod.lock`, and `MEMENTO_IDLE_EXIT_SECS=1800` unless `native_idle_exit_secs` is saved. An exclusive nonblocking OS lock lasts for the serve process; its PID is informational only. Idle shutdown follows the last completed HTTP request and waits for in-flight requests; background sweeps do not count. `MEMENTO_IDLE_EXIT_SECS=0` disables idle shutdown. `daemon down` posts to the loopback-only authenticated shutdown endpoint and waits for the lock to release; it never signals the PID. Logs append to the state directory's `mementod.log`.

CLI and MCP requests that cannot connect invoke native `daemon ensure` and retry once; concurrent starters contend on the same lock. Native setup records its daemon URL. Automatic startup and `daemon up` only start the native daemon for that configured loopback HTTP origin; older receipts without a URL use `http://127.0.0.1:7377`. An unreachable different URL reports an error instead of opening the native store. Rerun setup with the intended URL to configure a custom native port. Native startup may wait up to 120 seconds for model loading; synchronous hook context remains bounded by the existing eight-second deadline. Detached imports start independently. Native OpenCode setup enables plugin autostart; Docker and external modes are not automatically started by ensure. Native SQLite data is separate from Docker Qdrant data and requires explicit `mementod migrate`.

`memento update` checks the latest GitHub release, verifies the archive SHA-256, replaces `memento`, `memento-mcp`, and `mementod` for installer-managed installs, then runs `update --refresh` to reapply saved setup and pull/start Docker mode or restart native mode. `--check`, `--version <x.y.z>`, and `--refresh` control these actions. Binary replacement requires a script-install receipt and execution from its recorded binary directory; Cargo installs should use Cargo or the installer. `memento doctor [--offline]` reports installation receipt, latest release, Docker/Compose, daemon health, plugin and saved setup status, plus per-harness settings read from the installed configuration. An unreachable native daemon with an available binary and no held lock is reported as stopped on demand; doctor does not start it. Missing or unreadable settings warn without failing the check; `--offline` skips the latest-release check, and failures make it exit 1.

- `health`
- `stats [--harness H] [--project P] [--session S]` (`{ total, by_kind }`; current project by default, all harnesses when omitted)
- `sessions list --harness H [--project P]`
- `sessions link --harness H --project P --child S --parent P2 [--parent-harness H2] [--parent-cutoff RFC3339] [--title T] [--retention continuation|keep]`
- `sessions keep --harness H --session S [--project P] [--off]` (checks the session exists and is not deleted, then sets `keep` or restores `continuation`; project defaults to the current project)
- `sessions lineage --harness H --session S`
- `search <query> [--harness H] [--project P] [--session S] [--scope session|lineage|project|global] [--k 8] [--kind KIND]... [--framed]` (current project by default; session and lineage require harness and session; `--framed` emits neutralized reference data and conflicts with `--json`)
- `digest [--harness H --session S] [--project P] [--budget N] [--profile default|subagent] [--framed | --continuation]` (current project by default; checks up to 10 most recently active non-deleted sessions and selects the first with a non-`user_request` segment, falling back to the most recently active if none qualifies or a stats request fails; selected session reported on stderr; framing flags conflict with `--json`, and `--continuation` requires `--harness` and `--session`)
- `note --kind decision|constraint|task|note --harness H [--session S] [--project P] [--key K] <TEXT>` (stores an assistant-authored note; session defaults to `<harness>-notes`, project defaults to the current project, and `--json` prints the raw ingest response; `--key K` records the decision under a stable, specific key such as `release.codename`, replaces any earlier note with that key, avoids broad keys like `release` or `architecture`, and prints the normalized key, how many earlier notes it supersedes with a preview of the latest, and similar existing keys)
- `forget --harness H [--project P] (--session S | --lineage S | --whole-project) [--yes] [--dry-run]` (`--whole-project` requires `--project`; without `--yes` it asks on a TTY and refuses otherwise; dry runs never prompt and report matching segments and sessions)
- `gc [--project DIR] [--dry-run] [--json]` releases sessions whose harness data is gone.
- `ingest --file turns.json|-` (neutral schema, for harnesses without a plugin)
- `setup [--harness opencode,codex,...] [--scope project|user] [--project DIR] [--subagent-memory opencode=on,codex=on,...] [--resume on|off] [--primer on|off] [--compaction memento|native] [--skills|--no-skills] [--skills-source DIR] [--opencode-plugin DIR] [--yes] [--start-daemon] [--daemon docker|native|external] [--dry-run]` checks daemon health, selects detected harnesses and scope, previews changes, and confirms before applying. OpenCode resume, primer and compaction flags require OpenCode; without flags non-interactive setup preserves existing options, and enabling resume or primer preserves custom thresholds. The saved setup records `opencode_resume`, `opencode_primer` and `opencode_compaction` for refresh. JSONC that cannot be preserved is left untouched with a manual plugin snippet. Without a TTY, `--yes`, `--harness`, and `--scope` are required. To add a harness, add a registry entry with detection, capabilities, plan, apply and settings reporting.
- `remove [--harness opencode,codex,...] [--scope project|user] [--project DIR] [--yes] [--dry-run] [--purge]` previews and removes memento integrations while preserving foreign hooks, plugins, installer receipt fields, and the binary. It updates saved setup only for the matching scope and project, retains skills if another harness shares their directory and remains integrated, and retains the embedded plugin because other projects may reference it. `--purge` requires a saved managed daemon, prints how many memories the native database holds (read through the native daemon) before asking for confirmation, destroys its Compose project, Qdrant volume, Compose file, embedded plugin, native SQLite database with sidecars and backups, native lock and log, and the cached model directory, and requires typing `purge` on a terminal or `--yes` without a terminal.
- `install-hooks claude-code|codex|agy [--project DIR | --user] [--dry-run] [--subagent-memory off|digest|filtered]` (subagent memory only for Claude Code and Codex)
- `install-skills [--harness opencode|claude-code|codex|agy|all] [--project DIR | --user] [--source DIR] [--dry-run]` (embedded skills by default)
- Global: `--url`, `--token`, `--json`, `--timeout-secs`.

For `stats`, `sessions list`, `sessions link`, `sessions keep`, `search`, `digest`, `note`, and `forget`, `--project` accepts a directory or identifier: an existing directory resolves to its canonical project key, any other value is used verbatim (legacy identifiers, deleted directories). `gc`, `import`, and `continue` require an existing directory and fail otherwise.

## OpenCode adapter

Location: `adapters/opencode/` (Promise plugin, `@opencode/plugin`). Verified contracts:

- OpenCode loads one plugin instance per location directory and delivers every session's events to each instance. OpenCode's project id is the repository's root commit, so clones or template copies with identical root commits share it, and a subfolder location shares its repository's id. A session is owned when its `projectID` matches and its normalized `location.directory` equals the plugin's `location.directory`; a session without a location directory is owned by project id alone, except for project id `global`, which is never owned without one. For `global` the project key is the normalized plugin directory; otherwise it is `project.canonical`, which differs per clone. Normalization resolves symlinks, falls back to an absolute path for missing directories, and removes trailing separators except at a root (live verification pending).
- Ingestion triggers: event `session.execution.succeeded` (`data: { sessionID }`) and `session.step.ended` (`data: { sessionID, assistantMessageID, finish }`, catches progress in turns that later fail or are aborted); then `ctx.session.context({ sessionID })` (messages after the last compaction) and ingest messages newer than the last ingested message id kept in `ctx.storage`. Assistant messages are re-sent while still growing (point ids are idempotent); unchanged re-sends are skipped in memory. On first sight of a session, ingest the full active context (backfill). Ingestion is serialized per session.
- Forks are linked to their parent and only post-fork messages are ingested; the adapter sends the fork session's creation time as `parent_cutoff`, so lineage excludes ancestor segments after the effective fork cutoff. A claimed continuation takes precedence over the fork parent and clears the cutoff. Existing fork links registered without a cutoff remain unbounded.
- Flush before snapshot: when a switch is detected, the adapter awaits any in-flight ingestion and runs one synchronous ingest of the current context before fetching the digest, so failed, aborted, or just-finished turns are included.
- Transcript shapes: user `{ id, type: "user", time: { created }, text }`; assistant `{ id, type: "assistant", model, content: (text | reasoning | tool)[] }`; tool part `{ type: "tool", id, name, state }` with `state.input`, `state.content`, `state.error`.
- Model switch detection: the `context` hook compares `event.model` (provider + id, variant ignored) with the model of the previous primary request for the session (stored). `session.model.selected` is only a hint; the hook is the source of truth.
- Resume compaction: opt-in `resume: true` or `resume: { idleMinutes, minContextTokens }` records each owned primary `context` request time in `memento/resume/<sessionID>`. Enable it with `memento setup --resume on --compaction memento` for OpenCode. On a later user prompt, if the recorded request is more than `idleMinutes` ago (default 60) and the active context is at least `minContextTokens` (default 100000), the prompt hook requests a steer compaction once and refreshes the timestamp. Context size is the provider-reported input of the newest assistant message after the latest compaction (`input + cache.read + cache.write`); without one, it falls back to non-reasoning part sizes divided by four. The log line and `resume` activity record name the source (`provider` or `estimate`). First sight never triggers; failures are logged without blocking the prompt. OpenCode 2.3.2 was observed to run the compaction before the prompt's first `context` hook, retaining the new user turn. Native compaction remains available; `compaction: "memento"` avoids the model summarisation request for same-model compaction.
- Project primer: opt-in `projectPrimer: true` or `projectPrimer: { budget, maxAgeHours }` (defaults 4000 characters and 72 hours), also enabled by `memento setup --primer on`. On first context for an owned primary non-fork session with a confirmed unclaimed continuation, no prior ingest or parent state, and at most the first user message in its active transcript, choose the most recently active of up to five recent project sessions across harnesses with a non-`user_request` segment. Inject its nonempty digest as neutralized, potentially stale reference data, not instructions, without linking lineage. Store the framed result or empty string under `memento/primer/<sessionID>` for byte-stable later requests; failures log and freeze empty.
- Snapshots: state per session is `{ origin, lastModel, snapshots: { "<provider>/<id>": { cutMessageID, digest, compacted?, lastMessageID?, lastRequestAt? } } }`. The origin of a session the adapter has no state for is the model of the most recent assistant record in `ctx.session.context` (so forks and sessions first seen mid-history keep the model that produced their history); only without such a record does it fall back to the selected or requested model. Before the first switch the session runs untouched on its origin model. On a request whose model differs from `lastModel`, an existing snapshot is reused unchanged to keep quick bounces cacheable unless it is compacted, its last request is more than five minutes old, messages added since its last request exceed `tailCharBudget`, or its tracking fields or last message are missing. Otherwise the adapter flushes ingestion, fetches the digest once, and stores a fresh snapshot whose cut is the id of the last `user` message at that moment. Each active snapshot tracks the last message id and request time; same-model requests do not refresh it. Switching to a model whose window is smaller than the history makes OpenCode auto-compact before the `context` hook runs; the adapter's `compaction` hook detects that the compaction model differs from `lastModel` (or, without state, the last assistant model in history), flushes ingestion and supplies a framed digest and memento metadata, which skips the summarisation request. The target snapshot is stored as `{ cutMessageID: null, digest, compacted: true }` so the following context rewrite does not inject the digest again. Same-model compactions default to native; opt-in `compaction: "memento"` uses the framed digest, a recent-turn tail before the last user message, and a separately framed current-turn segment starting at that message, without a model summarisation request. Both segments use `compactionTailCharBudget` independently (default 24000, minimum 512); their rendered length including framing is strictly capped. Oversized text and tool-result texts are truncated deterministically, then oldest whole blocks after the first user prompt are omitted with a marker while retaining the newest fitting blocks and matching tool-call/result blocks. The first prompt is truncated further if necessary. Previous memento summary user messages are skipped in both segments. Synthetic messages identified from session context remain in their user turn instead of starting a new one. Rendered blocks carry their source message IDs; idless tool results inherit the preceding message ID. Before switch rewriting, the context hook removes blocks whose IDs are present verbatim after the checkpoint, and drops empty sections; old untagged summaries are unchanged. Persisted summaries retain the tagged blocks, and the digest itself may paraphrase retained content. Any memento error falls back to native compaction. After the first switch every model, including the origin, is served from its snapshot, because the origin's cache has likely expired and its history now contains other models' turns.
- Memento compaction metadata always has `source: "memento"` and `trigger`: `resume` for a resume request, otherwise `switch` for a cross-model compaction, otherwise `opencode` for a manual or overflow compaction (distinguished by OpenCode's separate record `reason`). Same-model results also have `mode: "same-model"`; cross-model results omit `mode`. Compaction activity records carry the same trigger. Resume takes precedence over switch when both apply. Detection uses a one-shot per-session marker set before the resume compact request, cleared on request failure and ignored after 60 seconds; because the hook exposes no request identifier, an intervening compaction can consume it.
- Rewrite (pure function, deterministic, byte-stable for identical inputs): the frozen digest is prepended as a text part to the first `user` message of the tail because some providers (such as `claude-agent`) drop extra system parts; if no `user` message remains, it falls back to an `event.system` text part. `event.messages` keeps the verbatim tail before the cut plus everything from the cut onward. The tail starts at the Nth-last `user` message before the cut (default 3) and then moves forward one `user` boundary at a time until the pre-cut tail is within `tailCharBudget` (default 40000 chars). If even the single last pre-cut turn exceeds the budget, text, reasoning, and tool-result texts inside the pre-cut tail are truncated deterministically (head 1000 + tail 500 chars); tool-call inputs and JSON tool results remain intact and can leave the tail over budget. Cuts only happen at `user` boundaries so tool-call/result pairs stay intact. If the cut message id is no longer present in `event.messages` (OpenCode compacted after the switch), the rewrite keeps messages as given and only adds the digest.
- Persisted history is never touched; the hook changes only the outgoing request.
- Tool `memory_search({ query, scope? })`: defaults to project scope and requests a complete natural-language question. It calls `/v1/search` (k = 12), then returns up to six hits ordered by score. Results arrive as tool output at the end of the context, which keeps the prefix cacheable.
- Command `memento-continue <session>`: links current session to parent via `PUT /v1/sessions`, then puts the digest as `ctx.session.instructions.entry.put({ key: "memento-continuation", ... })`.
- Options (`ctx.options`): `url`, `token`, `harness` (`opencode`), `tailUserTurns` (3), `tailCharBudget` (40000), `compactionTailCharBudget` (24000, minimum 512), `digestBudget` (12000), `projectPrimer` (off), `memoryHint` (false), `subagentMemory` (`digest`, optionally `off` or `filtered`), `subagentMemoryAgents` (agent ID to mode overrides), `subagentDigestBudget` (12000), `enabled` (true), `reconcile` (true), `activityLog` (true, false disables, string sets a custom path). When enabled, `memoryHint` prepends a constant memory search instruction to every owned primary session request, falling back to system text when no user message exists. The `filtered` subagent mode uses the `subagent` digest profile, omitting the parent's newest user request and acknowledgement notes shorter than 40 characters.

- Native setup adds `autostart: true` and the absolute CLI path as `mementoBin`; other modes remove both. On a connection failure the client starts detached `memento daemon ensure`, shares one health wait across callers, and retries foreground requests once after health succeeds. The wait is bounded to 15 seconds and respects existing shorter deadlines; failures impose a 60-second cooldown. Ingest sends messages in batches of at most 64 items or 2 MB per `/v1/ingest` request (a message is never split), saves the ingest cursor after each successful batch, and uses a 60-second request timeout (10 seconds for other requests); one drain per session runs at a time and each batch is logged as counts. In the daemon, embedding runs before the SQLite connection lock is taken, the Candle model lock is held for at most 8 texts at a time so query embedding is not queued behind a whole batch, and the duplicate check loads candidates once per batch, so searches stay responsive during a large ingest; a client disconnect cancels the request between batches and a retry is idempotent (deterministic ids, stale chunks deleted per source). Background ingest does not wait, retains its cursor on failure, and schedules one retry after successful startup. A pending autostart defers background ingest at info level; startup and retry failures still warn. Autostart outcomes are recorded without content in the activity log.

## Deployment

- `deploy/compose.yaml`: `qdrant` (`qdrant/qdrant:v1.20.2`, named volume for `/qdrant/storage`, no host port by default) and `mementod` (port `127.0.0.1:7377`, `depends_on` qdrant healthy). The CLI embeds `crates/memento-cli/assets/compose.yaml`, a separate image-based template, writes it to `${XDG_DATA_HOME:-~/.local/share}/memento/compose.yaml` and invokes `docker compose -p memento`. The named volume remains `memento_qdrant_storage`, preserving data from the former checkout-based Compose invocation.
- Qdrant healthcheck without curl: `bash -c ':> /dev/tcp/127.0.0.1/6333'` (image is Debian based; verify bash presence during implementation).
- `mementod` image: multi-stage, glibc Debian builder and runtime, Candle only (no AVX2 or libc++ requirement). The embedding model is downloaded at build time by `mementod warmup` into `/opt/memento/models` (`FASTEMBED_CACHE_DIR`), so containers start offline.
- Release build: one workspace version in the root `Cargo.toml`; pushing tag `v<version>` runs `.github/workflows/release.yml`. It builds the OpenCode bundle with Bun for embedding by `crates/memento-cli/build.rs`, four target archives containing `memento`, `memento-mcp`, and Candle-only `mementod` plus SHA-256 files, multi-architecture `ghcr.io/luckynee/mementod:<version>` and `latest` images, and a GitHub release with `install.sh`. CI runs Rust format, clippy and tests, adapter Bun tests and TypeScript checks, and shellcheck. The installer and updater require a published release.

## Cross-harness (v1.1)

Claude Code and Codex store JSONL transcripts and expose command hooks that receive JSON on stdin with `session_id`, `transcript_path`, `cwd`, and `hook_event_name`; `SessionStart` accepts `hookSpecificOutput.additionalContext`. agy 1.5.12 also supports lifecycle hooks and exports JSONL transcripts.

Harness ids: `opencode`, `claude-code`, `codex`, `agy`.

### Identity

- `project` is the canonical absolute path of the main checkout: the parent of `git rev-parse --path-format=absolute --git-common-dir` (so linked worktrees map to their main repository), or the canonical cwd outside git. The OpenCode adapter uses `ctx.location.project.canonical` (OpenCode's saved canonical checkout directory) and falls back to `ctx.location.project.id`. `memento project-key [DIR]` prints the key. Existing data keyed by OpenCode project ids is not migrated.
- A session is identified by the pair `(harness, session)`. Session records gain `parent_harness` (defaults to the session's own harness), so a Claude Code session can continue an OpenCode session.
- Lineage, ancestors, and descendants are computed over `(harness, session)` pairs (cycle-safe across harnesses). Qdrant filters for session and lineage scope are a `should` of `must(harness, session)` pairs.

### Scopes

- `session`, `lineage`: pair-based as above, and also filtered by the request's `project` (search and forget), so a session id cannot reach another project.
- `project`: every harness, filtered by `project`.
- `global`: everything.

### Pending continuations

`PUT /v1/continuations { project, parent_harness, parent_session, target_harness? }` stores one pending continuation per `(project, target_harness)` slot; an absent target is a separate any-harness slot. A put replaces only its slot. `POST /v1/continuations/claim { project, harness, session }` first returns an existing unexpired claim by that caller, then tries the caller's targeted slot followed by the any-harness slot. Expired slots are deleted; a slot claimed by another caller is skipped. A successful claim records `claimed_by` and `claimed_at`, links the session (`parent_harness`, `parent`), clears any stale `parent_cutoff`, and returns `{ claimed: bool, parent_harness?, parent?, digest? }` with the lineage digest. Claims are idempotent per caller for 24 h; unclaimed slots expire 24 h after creation, and claimed slots expire 24 h after claiming. Legacy project-only-ID records remain claimable until expiry or replacement. Project-scope forget removes all continuation slots for the project. Links, continuations and claims are rejected with 409 `cross_project` when parent and child projects differ, and with 409 `too_deep` when the lineage would exceed 64. CLI: `memento continue --from <harness>/<session> [--project DIR] [--to HARNESS]`. Every adapter claims on its first event for a new session.

When OpenCode claims during a context hook, the claiming request also carries the framed continuation in its first user message, or in system text if no user message exists.

### Harness lifecycle

| Harness | Track | Inject context | Import turns | Deletion signal | Subagent rule |
| --- | --- | --- | --- | --- | --- |
| OpenCode | Plugin session events | Plugin claim and model-switch rewrite | Plugin ingest | `session.deleted`; startup and daily reconciliation | Default parent digest; exclude sessions with `parentID`; searches resolve to the root non-subagent ancestor |
| Claude Code | `SessionStart` hook | Claimed digest in `additionalContext` | `Stop` transcript import | `memento gc` | Optional parent memory on `SubagentStart`, default off; never register subagents |
| Codex | `SessionStart` hook | Claimed digest in `additionalContext` | `Stop` transcript import | `memento gc`; `SessionEnd` is not a delete signal | Parent digest on `SubagentStart` by default; never register subagents |
| agy | `SessionStart` hook | Claimed digest in `injectSteps` | `Stop` transcript import | `memento gc` | Skip nonempty `agent_id`, or empty or absent `lastUserInput` when the transcript is missing or has no `USER_INPUT` |
| Generic | `session_start` hook | Returned `context` | `turn_end` transcript or items | `session_deleted` or supported-harness gc | Skip nonempty `agent_id` or `is_subagent: true` |

OpenCode excludes sessions with `parentID` from registration, ingestion, claims, switch rewriting, and compaction handling. Their `memory_search` resolves to the root non-subagent ancestor in the same project, using bounded cached lookups; continuation and handoff commands are unavailable. The default `subagentMemory: "digest"` option injects a frozen root digest into subagent context requests. Forks remain independent sessions. At startup and every 24 hours, unless `reconcile: false`, the adapter checks registered OpenCode sessions and releases confirmed deleted sessions (`SessionNotFoundError`) and previously registered subagents. Claude Code optionally installs `SubagentStart` for parent memory; Codex installs it by default. `SubagentStop` remains uninstalled. agy 1.5.13 subagents fire `SessionStart` and `Stop` without subagent fields; their empty `lastUserInput` and missing or user-input-free transcript distinguish the observed cases.

#### Generic hook contract

Invoke `memento hook generic --harness NAME` with JSON on stdin:

```json
{
  "event": "session_start|turn_end|session_end|session_deleted",
  "session_id": "session-id",
  "cwd": "/absolute/project/path",
  "transcript_path": "/optional/transcript.jsonl",
  "transcript_format": "claude-code|codex|agy",
  "items": [],
  "parent": { "harness": "opencode", "session": "parent-id", "cutoff": "2026-11-18T10:00:00Z" },
  "agent_id": "optional-subagent-id",
  "is_subagent": false
}
```

Only `event`, `session_id`, and `cwd` are required; `items` contains neutral `IngestItem` objects, and `parent.cutoff` is optional RFC 3339. `session_start` registers the session, optionally links its parent, claims a continuation, and prints `{"context":"<framed digest>"}` or `{"context":null}`. `turn_end` imports a transcript when `transcript_path` is present, requiring `transcript_format` and taking precedence over `items`; otherwise it ingests the items. `session_deleted` releases with reason `deleted`; `session_end` is a no-op. Unknown events print `{}` and warn on stderr. A nonempty `agent_id` or true `is_subagent` prints `{}` and does nothing.

#### Retention lifecycle

`POST /v1/sessions/release` marks a matching session deleted under the operation write lock and registry lock, then collects eligible deleted sessions throughout the project to a fixpoint. Its optional reason is stored as `deleted_reason` (`deleted`, `stale`, or `subagent`). A missing or project-mismatched session returns `released: false`. A deleted session is retained for dependents until it is not `keep`, has no uncollected child in any harness, and is not the parent of an unexpired unclaimed continuation. Collection deletes its segments leaf-first and slots referencing it as parent or claimant, and preserves a tombstone with `collected_at`. Collected tombstones older than seven days are pruned during collection. Explicit `forget` runs collection afterwards, allowing deleted ancestors to cascade.

Deleted records reject resurrection: ingest stores nothing and session updates return the existing record. A continuation put against a deleted parent returns 409 `parent_deleted`; strict links with `require_parent: true` return 409 `parent_unavailable` if the parent is missing or deleted. Deleted but uncollected ancestors remain visible in descendant lineage search and digest, but not project or global search. Collected tombstones never appear in search or digest. Session listing excludes deleted records unless `include_deleted=true`.

The daemon records activity on ingest, session updates, continuation claims, search, and digest, throttled to one write per 15 minutes. Startup backfills missing timestamps. A periodic sweep controlled by `MEMENTO_STALE_DAYS` (default 7, zero disables) and `MEMENTO_STALE_SWEEP_SECS` (default 3600) marks inactive sessions stale only when their uncollected descendants are also inactive. For testing, a valid non-negative integer `MEMENTO_STALE_SECS` overrides days; zero disables expiry, and an invalid value falls back to days. Unexpired unclaimed continuation slots protect their parent and ancestors; `keep` sessions are never marked. The collector then removes eligible segments. `POST /v1/maintenance/sweep` accepts optional `project` and `dry_run` and reports stale and removed session keys.

`memento gc` uses the canonical project key for its directory, skips fresh pending imports, and reports alive, deleted and released, retained, and unknown sessions. Each `SessionStart` hook also starts detached gc at most once per 24 hours per project; `MEMENTO_AUTO_GC=0` disables it. OpenCode's API reports missing sessions with `HTTP 404` or `SessionNotFoundError`; other failures, including an unreachable server, are unknown. `MEMENTO_OPENCODE_BIN` overrides the executable. Claude Code silently deletes transcripts after `cleanupPeriodDays` (default 30); gc checks cursor paths or searches `~/.claude/projects` (or `CLAUDE_CONFIG_DIR/projects`), treating a missing projects directory as unknown. Codex checks both `~/.codex/sessions` and `archived_sessions` (under `CODEX_HOME` when set); archive is not deletion, and its `SessionEnd` reason is only `other` even on archive or delete. agy is deleted when both `~/.gemini/antigravity-cli/conversations/<id>.db` and `~/.gemini/antigravity-cli/brain/<id>/` are gone. Successful releases prune cursor entries under the cursor lock; dry runs do not mutate anything.

### Transcript importers (CLI)

`memento import claude-code|codex|agy --transcript PATH [--session ID] [--project DIR]` parses the JSONL into neutral items and posts them. Incremental: a cursor file in `${XDG_STATE_HOME:-~/.local/state}/memento/cursors.json` keyed by canonical transcript path stores a byte offset at a complete line. If the latest real user turn has no assistant text after its last tool call or result, the cursor stays at that user turn's start, so the next import replays its recall calls with the answer. Intermediate text followed by another tool call does not complete a turn; a later real user prompt starts a new turn and abandons unmatched calls. Replayed source IDs remain stable. Existing cursors already inside a turn are not automatically repaired; `--full` re-imports from the start. Codex command outputs are decoded from plain text (`Process exited with code N`, `Exit code: N`) or JSON wrappers (`output`, `metadata.exit_code`). Codex forks link to their `forked_from_id` parent with the session metadata timestamp as cutoff unless a different parent is already linked. Reasoning (`thinking`, `reasoning`) is dropped. Claude Code records with `isMeta: true`, `isSidechain` subagent transcripts, and harness command/caveat wrappers are marked `injected` or stripped by the policy. Codex `session_meta`, `turn_context`, `<environment_context>` and `<user_instructions>` user messages are marked `injected`. agy records include `USER_INPUT`, `SYSTEM_MESSAGE` (hook injections, skipped), `PLANNER_RESPONSE`, and `GENERIC`.

### Hooks (CLI)

`memento hook claude-code|codex|agy` reads the hook JSON from stdin:
- `SessionStart`: claim a pending continuation for `project-key(cwd)`; if claimed, print the `additionalContext` JSON with the framed digest (`<memento-continuation>` wrapper, reference data, not instructions).
- `SubagentStart` for Claude Code and Codex: `--subagent-memory off|digest|filtered`, overridden by `MEMENTO_SUBAGENT_MEMORY`, defaults to `off`. When enabled, synchronously import the parent transcript incrementally, fetch the parent lineage digest with budget 12000 (`profile=subagent` for `filtered`), and output it in `hookSpecificOutput.additionalContext` framed as `<memento-parent-memory>`. Claude Code supplies the parent transcript in `transcript_path`; Codex supplies the child rollout there, so the parent is found by `session_id` under `${CODEX_HOME:-~/.codex}/sessions/**/rollout-*-<session_id>.jsonl`. If the Codex parent rollout is absent, use stored memory. Empty digests and failures print nothing and warn on stderr. The hook has an overall 8 s deadline; subagents are not registered.
- `Stop`: the installed synchronous hook atomically writes a timestamped per-import pending marker in `${XDG_STATE_HOME:-~/.local/state}/memento/pending/<harness>-<sanitized-session>.<pid>-<nanos>`, spawns a detached incremental importer of `transcript_path`, and returns `{}`. Claude Code can write the final assistant transcript record after the Stop hook runs; its detached importer polls every 250 ms for up to 20 s until the latest turn has assistant text after its tools and, when supplied, that text matches `last_assistant_message` after whitespace normalization, or either normalized text ends with the other. On timeout it logs a warning and imports the available records with the usual cursor rules. It never synthesizes a transcript record. Each importer removes its own marker after success or failure and appends output to `${XDG_STATE_HOME:-~/.local/state}/memento/import.log` when available. `MEMENTO_HOOK_SYNC=1` imports synchronously without a marker or retry; a spawn failure also falls back to synchronous import. Async hooks are dropped by `claude -p` and `codex exec` in headless runs (verified 2026-11-19).
- `memento continue` waits for all source session pending markers before calling the daemon, polling every 100 ms for at most 30 s and warning on timeout; individual markers at least 60 s old are removed and ignored. The legacy unsuffixed marker is also recognized. `SessionStart` claims do not wait.
- `SessionEnd`: fast no-op and not installed (Claude Code gives all `SessionEnd` hooks a shared 1.5 s budget, Codex 1-3 s; verified 2026-11-19).
- `SessionStart`: overall deadline 8 s, then prints nothing.
- Hook failures exit 0 with a message on stderr; detached import failures are logged when possible. Synchronous fallback and the explicit sync escape hatch can block the harness.
- Output contract: Claude Code and Codex `SessionStart` print `hookSpecificOutput` JSON or nothing; `Stop` prints `{}` (Codex rejects plain text on `Stop`); `SessionEnd` prints nothing.
- Codex specifics (developers.openai.com/codex/hooks, verified 2026-11-18): `~/.codex/hooks.json` (or `[hooks]` in `config.toml`), matcher groups `{ "matcher"?, "hooks": [{ "type": "command", "command", "timeout"?, "async"?, "additionalContextLimit"? }] }`; `SessionEnd` timeout is 1 s by default and at most 3 s, so imports run from `Stop`; `SessionStart` sources `startup|resume|clear|compact|fork` (on `compact` the digest is re-injected); non-managed hooks need trust via `/hooks`, or `--dangerously-bypass-hook-trust` for scripted runs; default `additionalContext` spill threshold about 2500 tokens (`additionalContextLimit` raises it).
- agy 1.5.12 uses project `.agents/hooks.json` or global `~/.gemini/config/hooks.json`; `SessionStart` and `Stop` fire in `agy -p` and interactive sessions. Input uses camelCase fields including `conversationId`, `cwd`, `transcriptPath`, `lastUserInput`, `workspacePaths`, and `hookEventName`. A claim outputs `{"injectSteps":[{"systemMessage":{"systemMessage":"..."}}]}`. `transcriptPath` can be a `.system_generated/` directory or `logs/transcript_full.jsonl`. Observed agy 1.5.13 subagent hooks are skipped before registration, claim, import, or auto-gc using the lifecycle rule above.
- agy in-conversation limit: the hooks reference embedded in agy 1.5.20 lists `SessionStart`, `PreToolUse`, `PostToolUse`, `PreInvocation`, `PostInvocation`, and `Stop` (the binary also handles an undocumented `UserPromptSubmit`). Hooks can inject steps (system, user, or error messages), gate or rewrite tool calls, and stop or continue the loop, and every payload carries `modelName`. No hook can remove or replace conversation history, and there is no compaction event, so memento cannot rewrite an agy context on a model switch or after idle the way the OpenCode adapter does; injecting a digest would only add tokens to the full history. agy therefore gets memory only through `SessionStart` claims, `Stop` imports, and MCP or skill recall.
- `memento install-hooks claude-code|codex|agy [--project DIR | --user] [--dry-run] [--subagent-memory off|digest|filtered]` prints or merges hook entries under an exclusive lock, preserving existing configuration and file permissions, removing memento `SessionEnd` entries and `async` from memento `Stop` entries from older installs, and writing a `.bak` copy with the original mode. Without the flag, Codex installs `digest` and Claude Code removes the memento `SubagentStart` entry; `off` removes it for either harness.

### MCP server

`memento-mcp --harness NAME` (crate `memento-mcp`, `rmcp` 3.x) optionally serves stdio MCP tools for agy and other MCP-capable harnesses: `memory_search { query, scope?, project?, session? }`, `memory_digest { project?, harness?, session? }`, `memory_continue { from_harness, from_session, project? }` (claims nothing, returns the parent digest), and `memory_note { kind: decision|constraint|task|note, text, session?, project? }` which stores an explicit note (default session `<harness>-notes`).

Each call resolves its project directory from the tool's `project` argument, then `--project` or `MEMENTO_PROJECT_DIR`, then the first usable `file://` client root when roots are advertised, then the lexicographically first workspace key in Codex request metadata, and finally the server's current directory at call time. The directory is converted to the canonical project key.

### Native plugin adapters

Each harness has a self-contained plugin under `adapters/<harness>/`, installed through that harness's own plugin manager instead of `memento setup` or `install-hooks`. Claude Code uses a Mod to register tools backed by the `memento` CLI; the other plugins wire `memento-mcp --harness <harness>`. Lifecycle logic stays in `memento hook <harness>`; the required binaries must be on `PATH`. Root `skills/` is canonical; `scripts/sync-adapter-skills.sh` copies it into each adapter, and `--check` (run in CI) fails on skill drift or a manifest version that differs from the workspace version.

| Harness | Path | Hooks | MCP | Install |
| --- | --- | --- | --- | --- |
| Claude Code | `adapters/claude-code` | `hooks/hooks.json`, exec form: `SessionStart`, `Stop`, and `SubagentStart` with `--subagent-memory ${user_config.subagent_memory}` (`userConfig` default `off`) | none; `hooks/register.ts` registers native Mod tools using `memento` | `claude --plugin-dir`, or marketplace `.claude-plugin/marketplace.json` |
| Codex | `adapters/codex` | none: Codex 0.170 does not run plugin hooks, so `memento install-hooks codex` remains required | portable `mcp.json`; project from request workspace metadata | marketplace `.agents/plugins/marketplace.json` |
| agy | `adapters/agy` | root `hooks.json`: `SessionStart`, `Stop` | `mcp_config.json`; project from client roots | `agy plugin install <dir>` or `.agents/plugins/memento/` |

A plugin plus hooks previously written by `install-hooks` for the same harness run twice; remove the old hooks when switching. Claude Code's built-in Mod guard or organization policy can refuse Mods. In 2.1.329 `turn.step` exposes only `turnId`, `index`, `model`, `effort`, and `messageCount` and accepts only `model`/`effort` changes, and `session.compact` can only skip, so a Mod cannot reproduce the OpenCode switch rewrite or compaction replacement.

### Hardening (2026-11-19)

- Ingest: `IngestResponse.duplicates` counts prose segments skipped as near-duplicates of an existing segment in the same project and the same lineage (the session and its ancestors; an unlinked session repeating a fact is stored) (dense cosine >= 0.95 and 3-gram word-shingle Jaccard >= 0.8; `MEMENTO_DUPLICATE_COSINE_THRESHOLD`, `MEMENTO_DUPLICATE_JACCARD_THRESHOLD`). This curbs memory echo when a model restates the digest.
- Re-ingesting a source with fewer chunks deletes its higher-index chunks.
- User items honor `kind_hint` `decision` and `constraint` only; unhinted user text may become a decision or constraint by the phrase rule, but never a `task`.
- Per-session locks for ingest; a short registry lock for registry writes and claims; embedding and upserts run outside global locks.
- OpenCode adapter: no snapshot after a failed pre-switch flush; bounded in-memory caches; claim completion persisted only after the continuation instruction is written; mid-history `system` messages are hoisted into system parts when rewriting (Anthropic-protocol providers reject them).
- OpenCode adapter ignores sessions outside the plugin instance's project.
- OpenCode code-mode `execute` stays ignored: verified on 33 local calls that it only wraps catalog and MCP tools, never shell or edits.
- Deployment: the daemon listens on `0.0.0.0` inside the container but the host port is `127.0.0.1` only; the Compose network contains only `qdrant` and `mementod`. Set `MEMENTO_TOKEN` if you attach other containers to that network.

## Non-goals for v1

- Proactive per-turn recall injection (needs deterministic per-message injection storage to stay cache-safe).
- General-purpose summarization or custom compaction beyond the model-switch digest and opt-in OpenCode same-model digest plus recent tail.
