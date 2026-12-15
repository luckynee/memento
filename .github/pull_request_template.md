## Summary

## Checks

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo test`
- [ ] `cd adapters/opencode && bun test && bun run typecheck`
- [ ] `scripts/sync-adapter-skills.sh --check`
- [ ] Tests and benchmarks used throwaway daemons or copies, never the managed daemon or its data
- [ ] Skipped checks and reasons are noted below
