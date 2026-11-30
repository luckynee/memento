<p align="center">
<picture>
<source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
<source media="(prefers-color-scheme: light)" srcset=".github/assets/logo-light.svg">
<img alt="memento" src=".github/assets/logo-light.svg" width="440">
</picture>
</p>
<p align="center">Local session memory for coding agents.</p>
<p align="center">
<a href="https://github.com/luckynee/memento/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/luckynee/memento/actions/workflows/ci.yml/badge.svg"></a>
<a href="https://github.com/luckynee/memento/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/luckynee/memento"></a>
<a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue.svg"></a>
</p>

https://github.com/user-attachments/assets/db553aa3-a786-4887-8c0c-f3c0387be2dc


- Switch models in an OpenCode session without resending the whole transcript.
- Let a new session or another supported agent pick up what you decided.
- Search past work for decisions, commands, and changed files.
- Keep session memory on your machine with the default local setup.

## Install

```sh
curl -fsSL https://github.com/luckynee/memento/releases/latest/download/install.sh | sh
memento setup
memento doctor
```

The installer may offer setup automatically. SQLite is the only storage backend, and the daemon runs natively on the host. There is no native Windows binary; Windows users can run memento under WSL. See the [user guide](docs/GUIDE.md) for requirements and installation, or [migrate an older Qdrant setup](docs/GUIDE.md#moving-legacy-qdrant-data-to-sqlite).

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
