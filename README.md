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


**memento gives your coding agent a memory.** It saves what you decide, change and run, then brings back the right piece when it matters: in a new chat, after a break, in a subagent, with another model, or in a different agent. Everything is stored and searched on your own machine.

## Why memento

- **Say it once.** Decisions, preferences and small facts from earlier chats come back on their own. No more explaining your project again.
- **Finds the right memory.** When an agent looks something up, the right memory is in the first 8 results for **82%** of searches, measured on [790 questions about real sessions of one developer](docs/BENCHMARKS.md#finding-the-right-memory).
- **Switch models mid-task.** The new model gets a short summary and your latest messages, not the whole transcript.
- **Come back without the bill.** After a long break, memento shortens the chat before your next message is sent, so you don't pay to load all of it again. In our test, the first messages after a break cost [$0.91 instead of $3.07](docs/BENCHMARKS.md#coming-back-after-a-break).
- **Compact in an instant.** Summaries are built locally from what memento already stored, with no model call and no tokens spent.
- **Take your memory anywhere.** Start in OpenCode and carry on in Claude Code, Codex or agy. Subagents get the context of the main chat too.
- **Keep it local.** One small service and one SQLite file. No account, no cloud service, no Docker.

## What you get

The same work, done with and without memento:

| | Without memento | With memento | Change |
| --- | ---: | ---: | ---: |
| **Memory** | | | |
| Got a known fact right without asking again | 67% | **92%** | +26 points |
| The same, for facts you only mentioned in chat | 52% | **93%** | +41 points |
| Times the user had to repeat or correct something | 31 | **11** | -65% |
| Right memory in the first 8 search results | no search | **82%** | |
| **Tokens and cost** | | | |
| Tokens used | 245M | **195M** | -21% |
| Cost | $11.88 | **$7.02** | -41% |
| Requests above 100,000 tokens | 640 | **262** | -59% |
| **First message after a 65-minute break** | | | |
| Size of the first request | 107,000 tokens | **74,000 tokens** | -31% |
| Cost of 18 such messages | $3.07 | **$0.91** | -70% |
| **Switching models in the middle of a chat** | | | |
| Size of the first request | 177,000 tokens | **39,000 tokens** | -78% |
| Wait for the first answer | 26 s | **5 s** | -81% |
| Cost of the work after the switch | $0.97 | **$0.46** | -52% |
| **Quality** | | | |
| Average task score, out of 100 | 97.3 | 98.5 | no measurable difference |
| Replies with a false statement | 9% | 7% | no measurable difference |

The work comes out equally good. What you save is your time and your tokens. memento itself is light: a search through about 24,000 memories typically takes 30 ms on a laptop CPU, and the service uses about 150 MB of RAM when idle.

<sub>Measured in OpenCode, mostly with Claude Haiku 5.5: two small apps built three times per version from the same 40 messages, and three chats per version for the model switch. Search was measured separately on 790 questions about one developer's sessions. Haiku charges more for requests above 100,000 tokens. At a flat token price the cost saving is 17% overall and 23% after a break or a switch. A short, one-off chat gains little. See [how we measured](docs/BENCHMARKS.md).</sub>

## Install

```sh
curl -fsSL https://github.com/luckynee/memento/releases/latest/download/install.sh | sh
```

The installer opens the setup, which finds your agents, shows what it will change and asks first. Restart your agent afterwards and keep working as usual. Run `memento setup` to change something later, and `memento doctor` to check that everything works.

Instant compaction and the shorter restart after a break are off by default. Turn them on for OpenCode with:

```sh
memento setup --harness opencode --resume on --compaction memento
```

memento runs on Linux and macOS, and on Windows through WSL. To take it out again, run `memento remove`. See the [user guide](docs/GUIDE.md) for all options.

## Use it

There is nothing to learn: memento saves and recalls in the background. When you want more control:

| You want to | Do this |
| --- | --- |
| Open a new chat that knows where you left off | `/memento-new` in OpenCode |
| Continue in another agent | `/memento-handoff claude-code` in OpenCode, then open Claude Code in the same project |
| Pick up an old session | `/memento-continue <harness>/<session>` in OpenCode |
| Save a decision that may change later | Type `decision release.codename: Falcon` on its own line. A newer one replaces it |
| Look something up yourself | `memento search "Why did we choose SQLite?"` in a terminal |

## Supported agents

| | OpenCode | Claude Code | Codex | agy (Google Antigravity CLI) |
| --- | :---: | :---: | :---: | :---: |
| Saves sessions automatically | yes | yes | yes | yes |
| Agent can search memory and save notes | yes | yes | yes | yes |
| Continue a session from another agent | yes | yes | yes | yes |
| Memory for subagents | yes | optional | yes | no |
| Adds matching memories to each message | yes | no | no | no |
| Model switch without the full transcript | yes | no | no | no |
| Instant compaction, shorter restart after a break | yes | no | no | no |

OpenCode gets new features first. Contributions that deepen the other integrations are welcome where their APIs allow it. See [harness support](docs/GUIDE.md#harness-support) for setup details.

## How it works

1. A small plugin or hook sends the useful parts of your session to a service on your machine.
2. The service stores them in SQLite and indexes them by meaning and by keyword.
3. When you continue, the agent gets a short summary and the memories that match your message. It can search for more at any time.

memento keeps the useful parts, not a full transcript, and no search finds everything, so your code stays the source of truth. What your agent recalls is sent to the model you use, like the rest of your chat.

## Documentation

- [User guide](docs/GUIDE.md)
- [Benchmarks](docs/BENCHMARKS.md)
- [Design](docs/DESIGN.md)
- Agent guides: [OpenCode](adapters/opencode/README.md), [Claude Code](adapters/claude-code/README.md), [Codex](adapters/codex/README.md), [agy](adapters/agy/README.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE)
