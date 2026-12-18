# Contributing

## Development setup

Install the Rust toolchain and Bun for the OpenCode adapter. From a checkout:

```sh
cargo build
cd adapters/opencode && bun install
```

Run `memento setup` from the checkout. Override embedded assets with `--opencode-plugin /path/to/memento/adapters/opencode` and `--skills-source /path/to/memento/skills`, or with `MEMENTO_OPENCODE_PLUGIN` and `MEMENTO_SKILLS_DIR`. Setup preserves supported JSONC comments and trailing commas; if it cannot safely parse a config, it leaves the file unchanged and prints a snippet for manual insertion.

## Checks

Run the relevant checks before submitting:

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cd adapters/opencode && bun test && bun run typecheck
scripts/sync-adapter-skills.sh --check
```

`MEMENTO_BLESS_GOLDEN=1 cargo test -p memento-core --test protocol_contract` refreshes OpenCode protocol fixtures; run it only when the Rust wire schema intentionally changes.

Run the commands from the repository root, except the adapter command.

## Golden behavior snapshots

The core and daemon golden tests freeze segmentation, ranking, digest, search, and project-primer output from synthetic fixtures. After an intentional behavior change, refresh snapshots with:

```sh
MEMENTO_BLESS_GOLDEN=1 cargo test -p memento-core --test golden
MEMENTO_BLESS_GOLDEN=1 cargo test -p mementod --test golden
```

Review fixture and snapshot diffs before accepting them. Run both test commands without `MEMENTO_BLESS_GOLDEN` to check snapshots without rewriting them.

## Test safely

- Never point tests, benchmarks, or experiments at a developer's managed daemon (`127.0.0.1:7377`) or its data, including any legacy Docker containers.
- Digest and session-scoped reads can update session activity. Benchmark only copies or throwaway daemons.
- For setup or harness tests, use scratch `XDG_CONFIG_HOME` and `XDG_STATE_HOME` directories and non-default ports. For private OpenCode servers, isolate only `XDG_CONFIG_HOME` so stored provider credentials still work; never read or print credentials.

## Reply and changed-fact benchmark

Build `cargo build --release -p mementod` and choose an unused non-default port. `scripts/reply-versions-bench.py` uses only the synthetic fixture and new temporary databases. It does not take an existing database as input. The `blend` arm equally blends normalized contextual and plain vectors for assistant reply rows with plain vectors, without changing stored `plain_vector` values. Set `MEMENTO_EMBEDDING_MODEL` to the absolute directory of the model under test, or omit it for the default model. Leave the query prefix at its default for comparisons with [the recorded runs](docs/BENCHMARKS.md#paired-reply-context-and-version-ordering).

```sh
python3 -m unittest scripts/test_reply_versions_bench.py
python3 scripts/reply-versions-bench.py --split dev --port 18466 --out /absolute/path/outside/repo/dev
python3 scripts/reply-versions-bench.py --split holdout --port 18466 --out /absolute/path/outside/repo/holdout
```

Each `--out` must be new. Inspect `results.json` for per-query ranks and source IDs. Compare vector choices within a labeling condition, and compare labeling conditions within a vector choice. Choose rules on development data before scoring the holdout. Once used to tune a rule, a holdout is no longer independent evidence for it.

## Conventions

- Use four spaces for indentation, not tabs. Do not add code comments; choose descriptive names and put explanations in commit messages.
- Use Conventional Commits, with one logical change per commit.
- Edit canonical skills in `skills/`, then run `scripts/sync-adapter-skills.sh` to update adapter copies.
- Keep protocol changes backward compatible and digest output stable for identical stored data. Never change `POINT_NAMESPACE` in `crates/memento-core/src/ids.rs`.
- Do not commit secrets, model caches, memory databases, or `.opencode/`.

## Reporting bugs

Use the bug report template and include your memento and harness versions, OS, installation mode, reproduction steps, and `memento doctor` output. Review the output and remove private information before posting it.

## Releasing

1. Run `scripts/bump-version.sh X.Y.Z` to update the workspace and adapter manifest versions, refresh `Cargo.lock`, and check synchronized skills.
2. Commit as `chore: release vX.Y.Z`, tag `vX.Y.Z`, and push `main` and the tag.

`.github/workflows/release.yml` publishes release tarballs and `install.sh`.
