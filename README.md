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

When a chat ends, your agent forgets it. So you explain the project again, repeat the same decisions, and pay to load the same context one more time. With memento you don't:

- **Say it once.** Mention a decision, a preference or a small detail, and your agent still knows it in the next chat.
- **Find it again.** When your agent looks something up, the right memory is in the first 8 results **82%** of the time ([790 questions about one developer's sessions](docs/BENCHMARKS.md#finding-the-right-memory)).
- **Change models at any point.** The new model starts from a short summary and your latest messages. It doesn't have to read the whole chat again.
- **Take a break without paying twice.** When you come back, memento shortens the chat first, so your next message doesn't load all of it again.
- **Keep long chats going.** memento writes the summary on your machine, right away, without a model call or extra tokens.
- **Use one memory everywhere.** Start in OpenCode, carry on in Claude Code, Codex or agy. Subagents know the context too.
- **Keep it local.** Your memories are stored in one file on your own machine. No account, no cloud, no Docker.

## What you get

The same work, done with and without memento.

### It remembers what you said

<table>
<tr><th width="380" align="left"></th><th width="150" align="right">Without</th><th width="150" align="right">With memento</th><th width="150" align="right">Change</th></tr>
<tr><td>Known facts used right, without asking again</td><td align="right">67%</td><td align="right"><b>92%</b></td><td align="right">+26 points</td></tr>
<tr><td>Same, for facts only mentioned in chat</td><td align="right">52%</td><td align="right"><b>93%</b></td><td align="right">+41 points</td></tr>
<tr><td>Times the user had to repeat or correct it</td><td align="right">31</td><td align="right"><b>11</b></td><td align="right">-65%</td></tr>
<tr><td>Right memory in the first 8 search results</td><td align="right">no search</td><td align="right"><b>82%</b></td><td align="right">new</td></tr>
</table>

### It costs less

<table>
<tr><th width="380" align="left"></th><th width="150" align="right">Without</th><th width="150" align="right">With memento</th><th width="150" align="right">Change</th></tr>
<tr><td>Tokens used</td><td align="right">245M</td><td align="right"><b>195M</b></td><td align="right">-21%</td></tr>
<tr><td>Cost</td><td align="right">$11.88</td><td align="right"><b>$7.02</b></td><td align="right">-41%</td></tr>
<tr><td>Requests above 100,000 tokens</td><td align="right">640</td><td align="right"><b>262</b></td><td align="right">-59%</td></tr>
</table>

### Coming back after a 65-minute break

<table>
<tr><th width="380" align="left"></th><th width="150" align="right">Without</th><th width="150" align="right">With memento</th><th width="150" align="right">Change</th></tr>
<tr><td>Size of the first request</td><td align="right">107,000 tokens</td><td align="right"><b>74,000 tokens</b></td><td align="right">-31%</td></tr>
<tr><td>Cost of 18 such messages</td><td align="right">$3.07</td><td align="right"><b>$0.91</b></td><td align="right">-70%</td></tr>
</table>

### Switching models in the middle of a chat

<table>
<tr><th width="380" align="left"></th><th width="150" align="right">Without</th><th width="150" align="right">With memento</th><th width="150" align="right">Change</th></tr>
<tr><td>Size of the first request</td><td align="right">177,000 tokens</td><td align="right"><b>39,000 tokens</b></td><td align="right">-78%</td></tr>
<tr><td>Wait for the first answer</td><td align="right">26 s</td><td align="right"><b>5 s</b></td><td align="right">-81%</td></tr>
<tr><td>Cost of the work after the switch</td><td align="right">$0.97</td><td align="right"><b>$0.46</b></td><td align="right">-52%</td></tr>
</table>

### The work is just as good

<table>
<tr><th width="380" align="left"></th><th width="150" align="right">Without</th><th width="150" align="right">With memento</th><th width="150" align="right">Change</th></tr>
<tr><td>Average task score, out of 100</td><td align="right">97.3</td><td align="right">98.5</td><td align="right">no clear change</td></tr>
<tr><td>Replies with a false statement</td><td align="right">9%</td><td align="right">7%</td><td align="right">no clear change</td></tr>
</table>

"No clear change" means the difference is small enough to be chance.

### It stays out of the way

memento is light: a search through about 24,000 memories typically takes 30 ms on a laptop CPU, and the service uses about 150 MB of RAM when idle.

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
