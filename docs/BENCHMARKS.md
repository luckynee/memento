# Benchmarks

What memento changes in practice, how it was measured, and where the numbers stop. Everything here uses the default settings and the default embedding model (Snowflake Arctic Embed S) unless it says otherwise.

| Question | Result |
| --- | --- |
| Does the agent forget less? | It asked again or got a known fact wrong at 8% of the moments that needed one, against 33% without memento |
| Do you repeat yourself less? | 11 times against 31 |
| Is it cheaper? | 21% fewer tokens and 41% lower cost with Claude Haiku 5.5, or 17% at a flat token price |
| Does switching models cost less? | The first request after a switch took 39,000 tokens instead of 177,000, and no known fact was lost |
| Does it write better code? | No measurable difference |
| Does it say fewer false things? | No measurable difference: 7% of replies against 9% |
| Does search find the right memory? | In the first 8 results for 82% of the searches agents wrote |
| Is it fast? | 30 ms for a typical search through 23,832 memories on a laptop CPU |

- [The same apps, built with and without memento](#the-same-apps-built-with-and-without-memento)
- [Switching models in the middle of a chat](#switching-models-in-the-middle-of-a-chat)
- [False statements](#false-statements)
- [Finding the right memory](#finding-the-right-memory)
- [Automatic recall](#automatic-recall)
- [Speed and size](#speed-and-size)
- [What we have not measured](#what-we-have-not-measured)

Values in square brackets are 95% intervals: the range the true difference plausibly lies in. If a range includes zero, the difference may be chance.

## The same apps, built with and without memento

An agent built two small apps: a receipt tool in JavaScript and a shift planner in Python. Each was built three times with memento and three times without, 12 builds in total.

- **Same conversation:** every build of an app got the same 40 messages, word for word, spread over 8 chats with three breaks of 65 minutes. The two builds of a pair ran at the same time.
- **Agent:** OpenCode 2.6.7 with Claude Haiku 5.5 as main agent and for subagents.
- **With memento:** starts with an empty memory. Automatic recall, compaction by memento and the shorter restart after a break were on.
- **Without memento:** no plugin, OpenCode's own compaction.
- **Scoring:** the rules were written before the first run. The judge, Gemini 4 Neon, did not know which version it was reading, and all of its 156 rulings on remembered facts were reviewed one by one.

### Remembering

Each build has 13 moments where a message relies on something said earlier. A moment fails when the agent asks for the fact again or uses a wrong value.

| Failed moments | Without memento | With memento | Difference |
| --- | ---: | ---: | --- |
| All (78 per version) | 26 (33.3%) | **6 (7.7%)** | -25.6 points [-42.3, -10.3] |
| Fact was only said in chat (54) | 26 (48.1%) | **4 (7.4%)** | -40.7 points [-59.3, -24.1] |
| Fact was already in the project files (24) | 0 (0.0%) | 2 (8.3%) | +8.3 points [0.0, +25.0] |

memento helps with what you say and never write down. Facts that are already in the code are safe either way. Some builds without memento also did well because the agent kept a notes file on its own.

The user had to repeat or correct something 11 times with memento and 31 times without, over 240 messages each.

### Tokens and cost

Including all subagents, at list prices:

| | Without memento | With memento | Difference |
| --- | ---: | ---: | ---: |
| Tokens, mostly cache reads | 245.3M | **194.9M** | -21% |
| Requests above 100,000 tokens | 640 | **262** | -59% |
| Cost | $11.88 | **$7.02** | -41% |
| Cost without the price step at 100,000 tokens | $6.29 | **$5.20** | -17% |

Haiku 5.5 costs five times as much for requests above 100,000 tokens, and most of the saving comes from staying below that. With a model that has a flat price, expect something closer to the last row. All six pairs were cheaper with memento.

### Coming back after a break

Three messages per build came after a 65-minute break, when the provider's prompt cache had expired:

| 18 messages per version | Without memento | With memento |
| --- | ---: | ---: |
| Average size of the first request | 107,000 tokens | **74,000 tokens** |
| Cost of these messages | $3.07 | **$0.91** |
| Cost without the price step at 100,000 tokens | $1.02 | **$0.79** |

### Quality of the work

Judges ran the code and scored every task, 204 per version, without knowing which version they were looking at. The average was 97.3 of 100 without memento and 98.5 with it (+1.2 [-1.0, +3.7]). That is no measurable difference: nearly every task worked in both versions.

### Limits

- Two small apps, one model, and scripted messages in English.
- The messages refer to earlier decisions more often than people do in daily use, so expect a smaller effect.
- The version without memento was not told to keep notes. A project where every decision is written down gains less.
- The builds ran shortly before v0.10.0 was finished, without the step described under [when nothing matches strongly](#when-nothing-matches-strongly).

## Switching models in the middle of a chat

An agent built the receipt tool in one long chat of 22 fixed messages. After message 12, in the middle of the work, the chat was switched from GPT-6 Luna to Claude Haiku 5.5. This was done three times with memento and three times without, each pair at the same time. The rules were written before the first run.

Without memento, the new model reads the whole chat again. With memento, it gets a short summary and the latest messages.

| Average per chat | Without memento | With memento | Difference |
| --- | ---: | ---: | ---: |
| First request after the switch | 177,000 tokens | **39,000 tokens** | -78% |
| Time until it was answered | 26 s | **5 s** | -81% |
| Tokens for all work after the switch | 16.1M | **10.3M** | -36% |
| Cost of that work | $0.97 | **$0.46** | -52% |
| Cost without the price step at 100,000 tokens | $0.31 | **$0.24** | -23% |

Each row points the same way in all three pairs. The total working time after the switch was the same, about 15 minutes.

**Nothing was forgotten.** Nine facts per chat were said before the switch and needed after it. The agent used all of them correctly in both versions, 27 of 27 each. All 30 tasks after the switch worked in both versions. The judge, Gemini 4 Neon, did not know which version it was reading.

**Limits:** one small app, one pair of models, three runs per version. The chats had 93,000 to 125,000 tokens at the switch, as GPT-6 Luna counts them; Haiku counts the same text as more tokens. A shorter chat saves less. No chat came close to the new model's limit after the switch.

## False statements

Does the agent tell you things that are not true? We checked all 612 final replies of the two tests above, 306 per version, against the code, the commands that ran and the chat.

| Replies with | Without memento | With memento | Difference |
| --- | ---: | ---: | --- |
| At least one false statement | 28 (9.2%) | 22 (7.2%) | -2.0 points [-6.5, +2.2] |
| A false statement about what the user said or decided | 10 (3.3%) | 2 (0.7%) | -2.6 points [-4.7, 0.0] |
| A false statement about how the code behaves | 4 (1.3%) | 7 (2.3%) | +1.0 points [-2.1, +4.3] |

That is no measurable difference overall. The replies about what the user said point in memento's favor, but the range touches zero. memento does nothing about false statements on code or test results, because those don't come from forgetting.

GPT-6.1 Terra read every reply and flagged suspicious statements. A second AI model then checked each of the 181 flags in the full session, without knowing which version it was.

**Limits:** Terra also flagged true statements in its trial runs, which is why every flag was checked again. It found 59 of 60 planted false statements, but real ones are harder to spot, so the true numbers are probably higher in both versions. Two of the ten false statements about the user without memento concern text that OpenCode added to the message, not something forgotten. Very long chats are not covered.

## Finding the right memory

Agents look things up with the `memory_search` tool. We asked 790 questions about 68 real OpenCode sessions of one developer (23,832 stored memories). Two agents, Claude Haiku 5.5 and GPT-6 Luna, each wrote a search from the question, knowing the project's latest summary but not the stored answer. A search counts only when a returned text contains the exact fact.

| Where the fact was stored | In the first 8 results | In the first 12 results |
| --- | ---: | ---: |
| Messages and notes (352 questions) | 85% | 89% |
| The agent's reasoning (171) | 87% | 89% |
| File edits (72) | 85% | 87% |
| Command output (195) | 70% | 74% |
| **All (790)** | **82%** | **85%** |

`memory_search` returns 8 results by default and 12 in OpenCode. Command output is the hardest to find.

**Limits:** one developer's sessions, mostly from one project. This measures whether search finds a stored fact, not whether the agent's final answer is right. It also misses facts that were never stored and agents that never search.

## Automatic recall

In OpenCode, memento searches the project's memory for every message you type and adds up to 6 matches before the agent answers. We checked how often the added text holds the fact the message needs, on the same 23,832 memories:

| Message | Added text holds the fact |
| --- | ---: |
| Questions about earlier work (1,302) | 78% |
| Work requests that need a stored fact (268) | 60% |

When the fact is missing, the agent can still search for it.

### When nothing matches strongly

memento then adds the closest things you said or decided earlier, and reminds the agent to search before it asks. We replayed four messages from the app builds that rely on a person mentioned in passing, 28 replays in total. The agent used the right person in 27 of them, and in 13 of 28 without this step.

### Text you did not need

On a large memory, almost every message gets some added text, whether it needs it or not. For 94 messages unrelated to earlier work, 62.8% of the replies were judged correct with the added text and 66.7% without it (-3.9 points [-11.7, +3.9]). That is no measurable change, but a small loss is not ruled out. Set `autoRecall: false` in the [plugin options](../adapters/opencode/README.md) to turn recall off.

**Limits:** one developer's projects, and test messages written to depend on a stored fact. The 28 replays cover only four different messages.

## Speed and size

memento v0.10.0 on an Intel i9-13950HX laptop, CPU only, 202 requests of each kind per store:

| | 2,362 memories | 23,832 memories |
| --- | ---: | ---: |
| Search, median | 23 ms | 30 ms |
| Search, 95% finish within | 42 ms | 54 ms |
| Automatic recall, median | 27 ms | 33 ms |
| Automatic recall, 95% finish within | 51 ms | 64 ms |
| Memory use after start | 152 MB | 152 MB |
| Memory use after these requests | 172 MB | 244 MB |
| Database size | 21 MB | 129 MB |

The service was ready in 0.3 seconds with the embedding model already downloaded.

## What we have not measured

- Large projects under the same equal conditions.
- Other models as the main agent.
- The effect in Claude Code, Codex and agy. They share the same memory and search but have no automatic recall for each message.
- Languages other than English. The default embedding model is made for English.
