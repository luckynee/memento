# OpenCode adapter

This plugin stores session messages in memento and recalls them when continuing work.
The recommended installation is `memento setup`, which installs and configures the
embedded plugin bundle without requiring Bun:

```sh
memento setup
```

For development checkouts, run `bun install` in this directory and use
`memento setup --opencode-plugin /path/to/memento/adapters/opencode`.
Alternatively, add the checkout plugin to `opencode.jsonc` manually:

```jsonc
{
    "plugins": [{
        "package": "/absolute/path/to/memento/adapters/opencode",
        "options": {
            "url": "http://127.0.0.1:7377",
            "tailUserTurns": 3,
            "tailCharBudget": 40000,
            "digestBudget": 12000
        }
    }]
}
```

| Option | Default | Description |
| --- | --- | --- |
| `url` | `MEMENTO_URL` or `http://127.0.0.1:7377` | Daemon URL |
| `token` | `MEMENTO_TOKEN` | Optional bearer token |
| `autostart` | `false` | Start a native daemon on connection failure; native `memento setup` enables this |
| `mementoBin` | unset | Absolute path to the memento executable, written by native setup |
| `tailUserTurns` | `3` | Recent user turns retained after a model switch |
| `tailCharBudget` | `40000` | Target character budget for the pre-switch tail |
| `compactionTailCharBudget` | `24000` | Strict character cap for each same-model compaction segment; integers below 512 fall back to the default |
| `digestBudget` | `12000` | Digest character budget |
| `compaction` | `"native"` | `"memento"` replaces same-model compaction with the memento digest plus a recent tail and current-turn context at zero model cost; falls back to native on errors |
| `resume` | disabled | `true` or `{ idleMinutes, minContextTokens }` compacts before a resumed prompt after more than 60 idle minutes and at least 100000 context tokens (provider-reported when available, otherwise estimated) by default; enable with `memento setup --harness opencode --resume on --compaction memento`; `compaction: "memento"` avoids model summarisation cost |
| `memoryHint` | `false` | Add a constant memory search instruction to every owned primary session request |
| `recordHint` | `true` | Add a constant instruction to record project decisions, constraints, and preferences with `memory_note` to every owned primary session request; set to `false` to disable |
| `subagentMemory` | `"digest"` | Default subagent mode: `"off"`, `"digest"`, or `"filtered"`; enabled modes inject frozen root memory, and `"filtered"` omits the parent's newest user request and acknowledgement notes shorter than 40 characters |
| `subagentMemoryAgents` | `{}` | Map agent IDs to `"off"`, `"digest"`, or `"filtered"` to override the default mode; invalid entries are ignored |
| `subagentDigestBudget` | `12000` | Positive integer character budget for the subagent digest |
| `commandSummaries` | off | `{ "model": "provider/model#variant", "backfill": false }` asks that model for a short summary of each stored command, used only to find the command again; see [Command summaries](#command-summaries) |
| `enabled` | `true` | Enable the plugin |
| `harness` | `opencode` | Harness identifier |

On each completed step and execution the adapter ingests transcript messages.
A backlog (new install on an existing session, reset cursor, fork) is sent in batches
of at most 64 items or 2 MB per `/v1/ingest` request, whichever comes first; the
cursor is saved after each successful batch, so a timeout or restart resumes from
the failed batch. Ingest requests use a 60-second timeout (other requests keep 10
seconds), the per-session serializer allows one drain at a time, and each batch is
recorded in the activity log with counts only.
Native autostart waits at most 15 seconds for foreground requests, respects shorter
existing deadlines, and retries once. Background ingest does not wait; its cursor
remains unchanged on failure and it retries once after successful startup. Failed
starts have a 60-second cooldown. Attempts and outcomes are recorded in the
activity log without content.
After a model switch it adds a per-model frozen digest to the outgoing context
while preserving a bounded recent tail. The `memory_search` tool retrieves stored memories.
Ask one full natural-language question per topic, including concrete names already
known when useful, such as a file, function, flag, service, or exact error. For example:
“Why did we raise `INGEST_TIMEOUT_MS` in
`adapters/opencode/src/client.ts`?” Do not invent or gratuitously repeat terms; search
again for another topic. Its scope defaults to `project`; use `session` or `lineage`
to narrow it, or `global` to search all projects.
The `memory_note` tool (`text`, `kind` of `decision`, `constraint`, `task` or `note`, optional `key`) stores an explicit note in the root session. Pass a specific stable key such as `release.codename` for a decision that may change; reusing the key replaces the earlier decision, and the result reports the normalized key, what it replaced and similar keys. Typing `decision <key>: <value>` on its own line in a message records the same keyed decision without a tool call.
`/memento-continue <harness>/<session>` links a session to an earlier session,
including one from another harness. A bare session ID means `opencode`.
`/memento-handoff [<harness>]` flushes the current session and prepares the
next session in the project to continue it. When a harness is specified, only
that harness can claim the handoff. A handoff replaces the pending handoff in
the same target slot and expires after 24 hours.

Cross-harness project identity uses OpenCode's canonical checkout path
(`ctx.location.project.canonical`), falling back to the project ID when the
canonical path is unavailable or empty. Linked worktrees share the canonical
main checkout key. Existing memories stored under project IDs are not migrated.
Project and global searches span harnesses.

## Development

```sh
bun install
bun test
bunx tsc --noEmit
```

## Command summaries

Command output is the hardest memory to find, because agents ask for it in words
the output does not contain. With `commandSummaries` set, the plugin asks a model of
your choice for one or two sentences about each stored command and the daemon adds
them to its keyword index:

```jsonc
"commandSummaries": { "model": "openai/gpt-6-luna#medium" }
```

- **What is sent:** the stored command and its output, at most about 4,500 characters
  each, twelve per request, to the provider of that model through your OpenCode login.
  Choose a provider you already trust with your command output.
- **When:** in the background after a turn ends. A failed request pauses the work for
  five minutes; prompts never wait for it.
- **Older commands:** only commands stored after you turned the option on, unless
  `"backfill": true`. Backfill handles at most 240 commands after each turn, newest first.
- **What agents see:** nothing new. Summaries never appear in search results or digests.
- **Turning it off:** remove the option. Existing summaries keep helping search.

The activity log records batches and counts, never text. The daemon itself makes no
model calls. Costs and measured gains are in `docs/BENCHMARKS.md`.
