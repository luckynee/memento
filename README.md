<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
<source media="(prefers-color-scheme: light)" srcset=".github/assets/logo-light.svg">
<img alt="memento" src=".github/assets/logo-light.svg" width="440">
</picture>
</p>
<p align="center">Your agents forget. Memento remembers.</p>
<p align="center">
<a href="https://github.com/luckynee/memento/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/luckynee/memento/actions/workflows/ci.yml/badge.svg"></a>
<a href="https://github.com/luckynee/memento/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/luckynee/memento"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
</p>

https://github.com/user-attachments/assets/db553aa3-a786-4887-8c0c-f3c0387be2dc


- **Switch models in OpenCode without resending the whole transcript:** replaces a cold full-history replay with a byte-stable digest and recent tail.
- **Avoid cold-cache resumes and LLM compaction calls:** optional idle-resume compaction (after a break) and local memento compaction build digests locally at zero model tokens.
- **Carry decisions across sessions, subagents, and agents:** keyed decisions, parent digests for subagents, and cross-session search for decisions, commands, and changed files.
- **Default native mode is fully local, zero Docker:** Rust daemon with SQLite FTS5 + Candle embeddings (~155 MB idle RSS, ~20 ms median search); external-daemon mode is also available.

## Measured in OpenCode

**The same project, built with and without memento.** Two small projects, six builds per version, the same 40 scripted messages in 8 chats with three long breaks (Claude Haiku 5.5, default embedder, blind judge):

| | With memento | Without | Difference (95% interval) |
| --- | ---: | ---: | --- |
| Agent asked again for a known fact, or got it wrong (78 moments) | **6 (7.7%)** | 26 (33.3%) | -25.6 points [-42.3, -10.3] |
| Times the user had to repeat or correct something | **11** | 31 | |
| Task score (of 100) | 98.5 | 97.3 | no measurable difference |
| Total tokens, mostly cache reads | **194.9M** | 245.3M | -21% |
| Cost at list price | **$7.02** | $11.88 | -41%, or -17% without Haiku's surcharge above 100k tokens |

memento helped most with facts that were only said in chat: 4 of 54 missed, against 26 of 54 without it. It did not make the code better. The script refers to earlier decisions more often than real chats do, so expect a smaller gain in daily use. Larger projects were only compared in an [earlier, less equal test](docs/BENCHMARKS.md#whole-projects-with-and-without-memento-2026-12-26). The builds used a version shortly before v0.10.0, without its recall fallback. See the [fair test](docs/BENCHMARKS.md#fair-test-the-same-builds-with-and-without-memento-2026-12-27).

**Single situations**, from earlier tests:

| Scenario | Native | With memento | Accuracy / recall | Total cost / token win |
| --- | --- | --- | --- | --- |
| **Short session** (12 turns, no switch/break; 3 runs/arm) | 2.04M mean input | 2.05M mean input | 12/12 quiz (parity) | **~0% (parity)** |
| **Model switch turn** (sandboxed, 3 runs/arm) | 277.7k mean input (50.2 s) | 31.3k mean input (2.5 s) | 12/12 quiz (parity) | **~89% fewer tokens** |
| **Resume after a break** (91.7 min real idle) | 208,145 uncached input (5.0 s) | 25,327 total input (3.4 s) | Exact recall (both arms) | **~88% fewer tokens** |
| **Long single-model session** (93 turns, 5–8 compactions; 3 runs/arm) | 88.6M mean input | 84.7M mean input | 33/36 native, **35/36** memento | **~4% (parity)**, 0-token compaction |
| **Long session + switch & 90-min break** (2 runs/arm) | switch 217–235k, post-break 250–253k | switch 34–42k, post-break 67–69k | All features passed (parity) | **~32% lower est. cost** |

Short single-model sessions without switches, breaks, or compaction see parity (~7 tokens first-request overhead in plain runs), and digests omit verbatim file contents so agents may re-read files after a switch or compaction. Native long-session totals include OpenCode's compaction summary calls. See [benchmarks and caveats](docs/BENCHMARKS.md) for setups, cost estimates, and limits.

**Search accuracy** (default Snowflake Arctic Embed S): replaying 30 real `memory_search` calls from one developer's history against memory as it was at the time, memento returned a full or partial answer in the top 8 for 23 of the 27 that had one stored. On 790 questions about one developer's 68 real OpenCode sessions (23,832 segments), agent-written queries found the exact fact in the top 8 for 82% and in the 12 results the OpenCode tool returns for 85%, with command output the weakest area (70% and 74%). A privately fine-tuned embedder reached 88% and 90%; it is not distributed. This measures search, not final answers. See [relevance ranking](docs/BENCHMARKS.md#relevance-ranking-2026-12-22) and [real agent queries](docs/BENCHMARKS.md#real-agent-queries-2026-12-21).

**Automatic recall** (OpenCode, on by default): memento searches project memory for each message you type and adds what fits before the agent answers. When nothing matches strongly, it adds the closest things you said earlier instead.

| Added text holds the needed fact (default embedder) | v0.9.0 | v0.10.0 |
| --- | ---: | ---: |
| Questions about earlier work (1,302) | 65.4% | **78.4%** |
| Work requests that need a stored fact (268) | 37.3% | **59.7%** |

The fallback was tested on 28 replays of four messages where agents used to ask again or guess: right in 27, against 13 without it. Recall also adds text to most messages that do not need it. Replies to those did not measurably change, but a small loss is not ruled out. Set `autoRecall: false` to turn it off. See [recall in v0.10.0](docs/BENCHMARKS.md#recall-that-speaks-up-more-often-2026-12-24), [the fallback](docs/BENCHMARKS.md#recall-fallback-when-nothing-matches-strongly-2026-12-27) and [the first test](docs/BENCHMARKS.md#automatic-recall-2026-12-24).

## Install

```sh
curl -fsSL https://github.com/luckynee/memento/releases/latest/download/install.sh | sh
memento setup
memento doctor
```

To enable OpenCode idle-resume compaction and zero-token local compaction (both opt-in by default):

```sh
memento setup --harness opencode --resume on --compaction memento
```

The installer verifies SHA-256 checksums, embeds the OpenCode plugin bundle (no Docker or Bun required), and may launch `memento setup` automatically. SQLite is the only storage backend, and the daemon runs natively on the host; uninstall cleanly with `memento remove`. There is no native Windows binary; Windows users can run memento under WSL. See the [user guide](docs/GUIDE.md) for requirements and installation, or [migrate an older Qdrant setup](docs/GUIDE.md#moving-legacy-qdrant-data-to-sqlite).

## Supported agents

OpenCode is the flagship adapter and the main focus of new context-management work. Claude Code, Codex, and agy are maintained for baseline memory and handoff, with their existing features retained. Contributions that bring deeper integrations to other harnesses are welcome where their APIs support them; feature parity is not promised.

| Agent | What it gets |
| --- | --- |
| OpenCode | Memory search and handoff, model-switch context, optional memento compaction, and parent memory for subagents |
| Claude Code | Memory search and handoff, transcript import, and optional parent memory for subagents |
| Codex | Memory search and handoff, transcript import, and parent memory for subagents |
| agy (Google Antigravity CLI) | Memory search and handoff, and transcript import |

Model-switch rewriting and memento compaction are OpenCode-only. See [harness support](docs/GUIDE.md#harness-support) for setup and defaults.

## How it works

1. An agent integration saves selected parts of your session.
2. The local service stores and indexes them so they can be searched.
3. A continuation receives a short summary; the agent can search for more details.

Memory is not a complete transcript, and recall is not guaranteed. See the [benchmarks](docs/BENCHMARKS.md) for measured results and their limits.

## Documentation

- [User guide](docs/GUIDE.md)
- [Benchmarks and caveats](docs/BENCHMARKS.md)
- [Design](docs/DESIGN.md)
- Agent guides: [OpenCode](adapters/opencode/README.md), [Claude Code](adapters/claude-code/README.md), [Codex](adapters/codex/README.md), [agy](adapters/agy/README.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE)
