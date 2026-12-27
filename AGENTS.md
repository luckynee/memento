# memento

Session-continuation memory for coding-agent harnesses (OpenCode, Claude Code, Codex, agy). A Rust daemon (`mementod`) stores filtered session segments in SQLite with hybrid search; the `memento` CLI, `memento-mcp`, and per-harness adapters ingest sessions and inject digests.

## Read first

- `docs/MAP.md`: code map and verified runtime facts. Read before exploring; update it with verified, durable findings.
- `docs/DESIGN.md`: architecture, HTTP API, segmentation, digest and adapter contracts. Read before changing behavior.
- `docs/BENCHMARKS.md`: current results for users, with their limits. Do not quote numbers in user docs that are not recorded there.

## Layout

- `crates/memento-core`: wire protocol, segmentation, lineage, rerank, digest rendering (shared by everything).
- `crates/mementod`: HTTP daemon, SQLite store, Candle embedder (Snowflake Arctic Embed S, 384 dimensions by default). `MEMENTO_EMBEDDING_MODEL` selects another model, and `MEMENTO_EMBEDDING_QUERY_PREFIX` replaces its query prefix; non-default dimensions are probed.
- `crates/memento-cli`: `memento` CLI (setup, hooks, importers, daemon management, update, doctor).
- `crates/memento-mcp`: stdio MCP server exposing memory tools.
- `adapters/opencode`: OpenCode V2 plugin (Bun, TypeScript).
- `adapters/claude-code`, `adapters/codex`, `adapters/agy`: native plugin bundles.
- `skills/`: canonical skills; adapter copies are generated.
- `install.sh`: release installer.

## Adapter maintenance

- OpenCode is the flagship adapter and the primary target for new context-management features.
- Claude Code, Codex, and agy are maintained for baseline memory, transcript import, and handoff. Preserve their existing capabilities. Contributions that deepen these integrations are welcome when supported by verified harness APIs; feature parity with OpenCode is not a maintainer commitment.
- Keep native events, transcript normalization, and context injection in the adapters. Put reusable memory selection and orchestration in `mementod` and pure memory-domain logic in `memento-core`.

## Checks

Run the relevant checks before committing:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cd adapters/opencode && bun test && bun run typecheck
scripts/sync-adapter-skills.sh --check
```

## Writing user docs

`README.md`, `docs/GUIDE.md`, `docs/BENCHMARKS.md` and the adapter READMEs are for people who use memento.

- The README sells the product: what it does for the reader, one short results table, install, use. Details go to the guide and the benchmarks.
- Describe test projects by what they are ("a receipt tool in JavaScript"), never by internal name. Leave out private models, private paths, commit hashes, session ids and test diaries.
- Show only current results. Replace a result when a newer test supersedes it. Comparisons with earlier versions belong in the release notes.
- Keep limits short, honest and next to the number they apply to.
- Keep the full test record outside this repository.

## Measuring search accuracy

- Report top 8: `memory_search` returns 8 hits by default. Other cutoffs are secondary.
- Agents do the searching, so headline agent-written queries. Name the model that wrote them and the context it had (project primer, compaction digest, or none).
- Raw user wording almost never reaches `memory_search`. Label raw vague or reworded questions as a worst case, never headline them, and do not tune for them alone.
- State the embedder, scope, segment count, question count, and whether scoring was exact or judged. Users get Arctic Embed S, so publish results for that model only.
- Break results down by where the fact was stored. Command output is the weakest area and averages hide it.
- Compare builds or models on the same stores and queries, with a paired interval. Do not present differences within noise as gains.
- Search accuracy is not answer accuracy: it misses agents that never search, facts that were never stored, and wrong answers from correct hits. Say so when quoting it.

## Conventions

- Four-space indentation, no tabs. No code comments; use descriptive names and put explanations in commit messages.
- Conventional Commits (`feat:`, `fix:`, `perf:`, `chore:`, `docs:`, `test:`), one logical change per commit.
- Edit skills in `skills/`, then run `scripts/sync-adapter-skills.sh` to update the adapter copies.
- Changes to `memento-core` protocol types affect the daemon, CLI, MCP server, and every adapter; keep them backward compatible.
- Digest output must stay byte-stable for identical stored data (prompt caching depends on it).
- Never change `POINT_NAMESPACE` in `crates/memento-core/src/ids.rs`; it changes every stored point id.
- Never commit secrets, model caches, memory databases, or `.opencode/` (local, per-developer OpenCode settings).

## Safety when testing

- Never point tests, benchmarks, or experiments at a developer's managed daemon (`127.0.0.1:7377`) or its data, including any legacy Docker containers.
- Digest and session-scoped reads can update session activity, so benchmark them only on copies or throwaway daemons.
- For setup or harness tests, use scratch `XDG_CONFIG_HOME`/`XDG_STATE_HOME` and non-default ports. For private OpenCode servers, isolate `XDG_CONFIG_HOME` only so stored provider credentials still work; never read or print credentials.

## Releasing

Run `scripts/bump-version.sh X.Y.Z` to update the workspace and adapter manifest versions, refresh `Cargo.lock`, and check synchronized skills. Commit as `chore: release vX.Y.Z`, tag `vX.Y.Z`, push `main` and the tag; `.github/workflows/release.yml` publishes tarballs and `install.sh`.
