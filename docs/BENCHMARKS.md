# Benchmarks and caveats

These measurements describe particular sessions and small experiments, not expected savings or recall guarantees. The underlying recorded observations are in [the code map](MAP.md#verified-runtime-facts). Input-token figures are request totals where recorded, not necessarily uncached tokens; the available notes do not consistently break out cache reads, model versions, or exact sample sizes. They should not be read as cost comparisons.

## Jev on versus off

- **Date and environment:** 2026-11-27; throwaway `mementod` 0.3.2 (SQLite + Candle) on a copy of real memory (about 2,800 segments, six projects), plugin code at `f69d521e` (`judgeRelevance`, `classifyKind`, `createJevGate`, System One backend) through a 9Router `/v1/systemone` with `oc/jev-1.13-free` and `openrouter/typesafe/jev-1.13`.
- **Sample and setup:** 30 paraphrased questions written by an agent from the copy, each with one known target message, project-scoped search with k = 12. Arms: score-only top 6 (the no-Jev fallback) versus the plugin's Jev filter (drop prose hits with relevance below 0.5, then top 6). Labeling: `classifyKind` on 80 assistant notes stored unlabeled during a Jev rate limit and on 40 notes labeled earlier.
- **Measured:** Target in the returned 6, hits returned, hits Jev judged irrelevant, added latency, Jev calls and failures, labels assigned.
- **Results:** Target in the top 12 for 25/30 and in the returned 6 for 24/30 in every arm; Jev neither dropped a target (targets scored 0.72-0.98) nor rescued one (the rank-11 target stayed out). Jev judged 40 of the 180 score-only top-6 hits (22%) irrelevant and removed them, refilling from ranks 7-12, returning 171-172 hits instead of 180. It added about 1.1-1.4 s per search (311 calls per model, 0 failures). Both models gave the same judgments within 0.01. Labeling the 80 unlabeled notes gave 22 `task`, 2 `decision`, 0 `constraint`, 56 none (confidence threshold 0.6); 39/40 earlier labels were reproduced. Of 81 stored assistant `task` labels, sampled ones were mostly progress narration ("Checking ...", "I'll fix that and rebuild"); in 3 of 6 sessions with a task memory, the newest one (which the digest shows as "Current tasks") was such a note rather than a todo list.
- **Caveats:** One run, 30 single-target queries written by one agent; no human relevance labels, so the 22% irrelevant share is Jev's own judgment. Recall effects on digests after compaction were not measured.

## Jev on versus off, end to end

- **Date and environment:** 2026-11-27; OpenCode 2.4.2 `opencode run --standalone`, installed plugin 0.3.3, answering model `openai/gpt-6-luna#medium`; throwaway `mementod` 0.3.3 restored from the same memory copy before every run; Jev-on arm through the 9Router `/v1/systemone` with `oc/jev-1.13-free`.
- **Sample and setup:** The same 30 questions as above, one run per arm per question, alternating arm order. Scratch `XDG_CONFIG_HOME` with only the memento plugin (`projectPrimer: false`, `reconcile: false`), every tool except `memory_search` denied. Answers were graded blind in pairs by `gpt-6-luna` against the target text (0 wrong or not found, 1 partial, 2 correct).
- **Measured:** Wall time, `memory_search` tool time, model tokens, estimated tool output tokens (characters / 4), whether the target text reached the tool output, judge score.
- **Results:** Runs q21-q30 of the Jev-on arm logged 429 cooldowns, so only q01-q20 compare Jev with no Jev. For q01-q20 (OFF versus ON): mean wall time 6.01 s versus 7.94 s; mean tool time 0.51 s versus 1.82 s; model input plus cache read 90.8k versus 88.2k tokens; output 1,758 versus 1,644 tokens; tool output about 24.4k versus 23.6k tokens; target in tool output 12/20 versus 13/20; judge score 32/40 versus 30/40. Across all 30 questions, the judge totals were 49/60 off and 48/60 on. ON searches always returned 6 hits. Only 7 of 20 pairs issued the same search query, and 5 of those returned identical tool output; in one of those 5 (q17), the ON answer was "not found" while OFF was correct.
- **Caveats:** One sample per cell, and the agent's own query wording varied more than Jev changed the hits, so answer-score differences are within model noise. The plugin does not log successful Jev calls or their latency. OpenCode reported zero cost for both arms, which says nothing about subscription billing. The judge model family is the same as the answering model's.

## Retrieval versus memory size

- **Date and environment:** 2026-11-27; throwaway `mementod` 0.3.3 (SQLite + Candle) on the same memory copy (2,639 segments; the largest project has 805), no Jev, no agent.
- **Sample and setup:** The same 30 questions, searched with the question text and with the first query the agent issued in the Jev-off end-to-end run, k = 50. The copy was shrunk by randomly deleting 75%, 50% or 25% of each project's segments (three seeds each), always keeping every target message. At full size, `global` scope was also run.
- **Measured:** Target in the top 6 and top 12, and mean reciprocal rank (MRR) of the best-ranked target chunk.
- **Results:** Project scope, question text, mean over seeds (top 6 / MRR): 25% 26.7/30, 0.75; 50% 24.7/30, 0.65; 75% 24.3/30, 0.57; 100% 24/30, 0.54. Agent query: 27.0/30, 0.71; 24.3/30, 0.63; 23.0/30, 0.55; 21/30, 0.51. Top 12 went from 28/30 to 25/30 in both. At full size, `global` scope (all projects) gave 23/30, 0.52 with the question and 21/30, 0.49 with the agent query, close to project scope.
- **Caveats:** Random deletion only approximates growth; real growth adds more same-topic notes, which is probably harder. 30 questions with one target each. The agent query came from one run.

## Split memory versus one search

- **Date and environment:** 2026-11-27; throwaway `mementod` 0.3.3 (SQLite + Candle) on the same full memory copy, no Jev, no agent.
- **Sample and setup:** The same 30 questions (question text and the agent's first query), project scope. Memory split three ways: by message hash (one split), by time thirds per project, or by kind with the `kinds` filter (prose, `command`, `file_change` + `file_ref`). Each part was searched separately and merged by score, round robin, or a 4/1/1 kind quota.
- **Measured:** Target in the merged results (question/agent, out of 30).
- **Results:** One search: top 6 24/21, top 12 25/25, top 18 27/26. Hash split into 6 slots: merged by score 22/23, round robin 24/24; all 18 hits shown 27/26, the same as one search showing 18. Time split into 6 slots: 18/15 by score, 20/17 round robin. Kind split: prose-only top 6 24/23, 4/1/1 quota 22/21, round robin 16/18.
- **Caveats:** One hash split and one run of 30 single-target questions; differences of 1-3 questions are within noise. Scores from separate parts are normalized per part, so merging by score compares unlike scales.

## Retrieval fixes after Jev removal

- **Date and environment:** 2026-11-27; `scripts/retrieval-bench.py` (no agent, no model) against a throwaway SQLite `mementod` built from the repository at each step, on the same memory copy as above (2,639 segments). Jev was removed first (`a7d36a96632f`) because the two benchmarks above showed no accuracy gain.
- **Sample and setup:** The same 30 questions, project scope, k = 50. Variants: `question` (the full natural-language question), `agent` (each of the 53 distinct keyword queries agents wrote in the end-to-end run), `merged` (question plus agent queries fused with RRF k = 60, per message since `931279188ae1`). Rank is the best-ranked chunk of the target message.
- **Steps:** baseline at `a7d36a96632f`; one hit per message with a 100-candidate pool (`c6ba2089f6d8`); `command` factor 0.6 for queries without identifiers or flags (`3ba427b353f1`, chosen from 1.0, 0.8, 0.6, 0.4 as the mildest factor with no per-question regression).
- **Results (top 6 / top 12 / MRR):** question 24 / 25 / 0.540 -> 24 / 26 / 0.545; agent 37 / 42 / 0.522 (of 53) -> 40 / 46 / 0.529. Duplicate-message slots in the top 6 fell from 23 to 0 (question) and 39 to 0 (agent); command slots from 10 to 8 (question) and 46 to 26 (agent). Merged after both fixes: 25 / 27 / 0.600. q12 and q14 remain outside the top 50 for every wording. Full questions beat agent keyword queries (24/30 versus 37/53 in the top 6 at baseline; q10 rank 6 versus 41), which motivated asking for full questions in the tool descriptions (`c2df4c4320e5`); that change and the OpenCode default scope `project` affect agent behavior and are not measurable here.
- **Caveats:** 30 single-target questions written by one agent on one memory copy; factor selection used the same questions it is scored on. Qdrant was not benchmarked. The end-to-end agent benchmark was not re-run after these changes.

## Search fixes end to end

- **Date and environment:** 2026-11-27; OpenCode 2.4.2 `opencode run --standalone`, answering and judge model `openai/gpt-6-luna#medium`, throwaway SQLite `mementod` restored from the same memory copy per run. Arms: `old` = installed plugin and daemon 0.3.3 with `jev: false`; `new` = plugin bundled from `95b03a471497` with the release daemon from the same commit (full-question tool description, project default scope, one hit per message showing the best chunk, command factor 0.6); `new-default` = `new` with a prompt that does not mention scope.
- **Sample and setup:** The same 30 questions, one run per arm, rotated order, only `memory_search` allowed. One blind judge call per question graded all three answers (0/1/2).
- **Results (old / new / new-default):** target text in tool output 21 / 24 / 25 of 30; judge 46 / 46 / 48 of 60 (0/1/2 counts 4/6/20, 3/8/19, 2/8/20); full-question queries 1/33, 32/32, 33/33; mean words per query 8.6, 15.4, 15.7; duplicate-message hits 25, 0, 0; command hits 23, 9, 6; mean wall time 6.18, 6.07, 6.26 s; mean search time per run 0.44, 0.56, 0.54 s; tool output about 35.3k, 34.1k, 34.8k tokens (chars / 4). In `new-default` the model omitted scope in 30 of 33 calls.
- **Failure pattern:** Below-2 answers with the target missing from the output fell from 8/10 (old) to 4/11 (new). The remaining new-arm losses were mostly omissions or wrong details on retrieved notes; showing only the best chunk per message cut the target chunks shown for long notes (q15 3 -> 1, q21 3 -> 1, q23 5 -> 2, q24 4 -> 2, q26 4 -> 2, q30 3 -> 2).
- **Caveats:** One sample per cell; same-family judge; ground truth is stored memory. The runs created 128 archived sessions in the developer's OpenCode database. Spontaneous tool use and primer behavior were not measured.

## Message windows end to end

- **Date and environment:** 2026-11-27; same setup as above. Arm `window` = plugin and release daemon from `914644fdb028` (hits re-join the message to at most 2,000 characters around the best chunk), prompt without scope. The earlier `old` and `new-default` answers were re-judged together with `window` in one fresh blind call per question.
- **Retrieval benchmark first:** mean target coverage among top-six hits rose from 57% to 92% (questions) at about 7.3k instead of 3.5k characters per search; caps 3,000/4,000/6,000 gave 96/99/100% at 8.5k/9.1k/9.7k.
- **Results (old / new-default / window):** fresh judge 47 / 49 / 44 of 60 (earlier judge 46 / 48 for the first two); 0/1/2 counts 3/7/20, 2/7/21, 4/8/18; target retrieved 21 / 25 / 24; target chunks in tool output 36/91, 26/91, 57/91; tool output about 35.3k, 34.8k, 60.2k tokens (chars / 4); model input 104k, 106k, 130k tokens; mean wall time 6.18, 6.26, 6.53 s. Window scored higher than new-default on 2 questions, lower on 5, tied on 23; seven of its twelve sub-2 answers had the target in the output (omissions or unsupported claims).
- **Caveats:** Re-judging changed 3 old and 5 new-default scores, so a 5-point difference is within judge and sampling noise; one sample per cell. More context did not measurably improve answers, while tool output grew by about 73%.

## Faithful search-result wording end to end

- **Date and environment:** 2026-11-27; same setup as above with the release daemon from `fd31ed5350ab`. Arms differ only in the OpenCode search-result header: `control` (plugin from `87f526e54ec0`) versus `faithful` (`fd31ed5350ab`: answer only with what the results state, results may be excerpts, say so or search again when they do not answer). Prompt without scope.
- **Sample and setup:** 30 questions, two repeats per arm (120 runs), rotated order; one blind judge call per question grading all four answers (0/1/2).
- **Results (control / faithful):** judge 80 / 85 of 120 (0/1/2 counts 10/20/30 versus 8/19/33; per repeat 41+39 versus 41+44); paired by question, faithful better on 6, worse on 2, tied on 22; target retrieved 48 / 49 of 60; search calls 65 / 70; tool output 274k / 314k characters; model input 194k / 207k tokens; mean wall time 6.66 / 6.64 s; answers saying "not found" or hedging 5 / 3. Repeats of the same arm got the same score on 26/30 (control) and 25/30 (faithful) questions.
- **Caveats:** 6 versus 2 is not statistically significant (sign test p about 0.29); same-family judge. Both arms still gave unsupported or wrong answers with the target retrieved (q15 wrong in all four answers). Kept because it costs little and did not hurt.

## Held-out retrieval check

- **Date and environment:** 2026-11-27; `scripts/retrieval-bench.py` on the same memory copy with daemons built from `a7d36a96632f` (before fixes 2 and 3) and `da440f46f402` (after). Sanity runs of both builds on the 30 tuning questions reproduced the recorded numbers exactly.
- **Sample and setup:** 40 new questions written before any search was run, targets sampled with seed 20261127 in proportion to project size (12 OBS, 11 memento-pool, 9 cv-grader, 5 SOSMED, 3 others), excluding the 30 tuning targets and messages within 3 of them, command/file kinds, texts under 80 characters and progress narration. Each has a natural-language `query` and a 5-10 word `keyword_query`.
- **Results (before -> after, top 6 / top 12 / MRR):** question 32 / 36 / 0.562 -> 32 / 36 / 0.567; keyword 30 / 35 / 0.601 -> 32 / 35 / 0.617; merged 33 / 36 / 0.623 -> 32 / 36 / 0.619. Duplicate-message slots 10 -> 0 (question) and 13 -> 0 (keyword); command slots 39 -> 22 and 78 -> 51 of 240. Across the 120 rankings, 21 targets ranked better, 5 worse (four in the bench-only merged variant, h03 6 -> 7 the only top-6 loss), 94 unchanged.
- **Caveats:** Questions were written by one agent from the target text; same memory copy as the tuning set; SQLite only. The gains on held-out data are smaller than on the tuning set but in the same direction, with no question-variant top-6 loss.

## Spontaneous memory_search use

- **Date and environment:** 2026-11-27/28; OpenCode 2.4.2 `opencode run --standalone`, answering model `claude-agent/haiku#medium` (self-reports Haiku 5.5; GPT-6 Luna was usage-limited), judge `claude-agent/sonnet`; throwaway SQLite `mementod` built from `da440f46f402` on the same memory copy. Tools: `memory_search` plus read-only `read`, `grep`, `glob`, `list`; bash, edit and web denied. Fresh single-turn sessions in the real project directories.
- **Sample and setup:** 45 prompts with no instruction to use memory: 15 `bare` tuning questions, 15 `implicit` task-style requests depending on a remembered fact (no "earlier/remember/we decided" wording), 15 `workspace` questions answerable from current files. Arm A = current tool description; arm B = a description stating when to call it ("Call this before guessing whenever the user references past work, asks why something was decided, or workspace files do not answer it"). One run per prompt and arm; blind judge per prompt.
- **Results (A / B):** runs calling `memory_search`: bare 10 / 10 of 15, implicit 8 / 7, workspace 0 / 0. Every call came after a file-tool call; it was never the first tool. Judge: bare 23 / 20 of 30, implicit 19 / 18 of 28 (one judge output invalid), workspace 30 / 30. Without a memory search, the model answered from repository files (often `docs/`); confident wrong answers 1 / 3, no honest "not found" in either arm. All memory queries were full questions.
- **GPT-6 Luna (`openai/gpt-6-luna#medium`, judge `claude-agent/haiku`, same 45 prompts, 2026-11-28), A / B:** runs calling `memory_search`: bare 5 / 8 of 15, implicit 2 / 6, workspace 0 / 0; Luna mostly searched as its first tool. Judge: bare 16 / 17 of 30, implicit 12 / 16 of 30, workspace 26 / 27. Confident wrong answers without a memory search: bare 2 / 1, implicit 5 / 2. Paired over the 30 memory-dependent prompts, B scored better on 8, worse on 5, tied on 17.
- **Combined (both models, memory-dependent prompts):** calls 25 / 31 of 60, judge 70 / 71 of 118; no pointless calls on file questions in any arm.
- **Decision:** B's when-to-call wording shipped in `memory_search` descriptions (with "facts" and the scope glosses restored from A, a minor wording difference from the tested text) because it doubled calls for Luna, the model that under-calls like the real-usage audit, at no token cost and with no false positives; Haiku's call rate was unchanged. The MCP and Claude Code descriptions received the same wording without a separate test.
- **Caveats:** One repeat per model; single-turn sessions with a small tool set and no git history. Even with B, models skipped memory on 29 of 60 memory-dependent prompts.

## Memory hint A/B

- **Date and environment:** 2026-11-28; same harness and 45 prompts as "Spontaneous memory_search use", plugin and daemon built from `e94684e23ede` (current when-to-call description). Arms use one bundle and differ only in `memoryHint` (off versus on; on prepends a constant `<memento-memory-hint>` block to the first user message of every request). A smoke prompt confirmed both models see the block only when on, including `claude-agent`. Judge: Gemini 4 Hydrogen medium through `agy`, blind, a different family from both answerers; all 90 judgments parsed.
- **Results (off / on), memory-dependent prompts (30):** GPT-6 Luna: runs calling `memory_search` 15 / 19, judge 38 / 39 of 60; Haiku 5.5: 14 / 22, judge 41 / 41 of 60. Files set: Luna 26 / 28, Haiku 29 / 29 of 30; pointless memory calls on file questions 0 / 0 (Luna) and 0 / 1 (Haiku). Paired over all 45 prompts, on better/worse/tied: Luna 7/6/32, Haiku 1/2/42. Cache-read share of input: Luna 49% / 41% (bare) and 54% / 46% (task); Haiku 66% / 71% and 74% / 73%.
- **Decision:** `memoryHint` stays opt-in. It raises calls with negligible false positives, but answers did not improve here and Luna's cache-read share fell for an unexplained reason. A second opinion (`agy`, Gemini 4 Neon) agreed.
- **Caveats:** One run per cell; single-turn sessions with few tools understate real under-calling. Not yet checked: whether the extra searches retrieved the target, and the cause of Luna's cache-read drop.

## Storage filters and index-time context

- **Date and environment:** 2026-11-28; `scripts/retrieval-bench.py` on modified copies of the memory DB with daemons built from `bd27ff30ff40`-era HEAD exports; tuning (30 questions, 53 agent queries) and held-out (40 questions, 40 keyword queries) sets. Baseline: tuning question 24/26/.545, agent 40/46/.529; held-out question 32/36/.567, keyword 32/35/.617 (top 6 / top 12 / MRR). Targets were not protected.
- **Storage filters (deleting what an ingest filter would drop):** successful commands (1,061 segments): tuning question MRR .509, held-out .590 and 33/40 top 6; all commands (1,082): same within .001; short progress narration (29 segments, all 29 manually confirmed narration): tuning .551, held-out .583, 33/40; duplicate commands by first line (243): unsafe, it merged different multi-line commands; file refs (187): tuning .531, held-out .576. No filter deleted a benchmark target; the held-out set excluded short narration targets by design.
- **Index-time context (preceding user request, at most 300 characters, prepended for FTS and embedding only; display text unchanged):** P1 prose kinds: tuning question 22/25/.548, held-out 28/35/.505; P2 all kinds except requests: 22/25/.549, 29/33/.492; P3 P1 plus the previous assistant note: 22/23/.424, 29/36/.487. Held-out question ranks worsened for 12-17 of 40 questions; q12 and q14 stayed outside the top 50. Not adopted.
- **Narration filter, shipped at search time (`5685a50628ea`):** the short-narration rule drops matching `assistant_note`/`task` candidates in rerank instead of at ingest, because continuation digests use these notes. Measured with the committed daemon against the HEAD-equivalent ranking (`da440f46f402` runs): tuning question 24/26/.551 (+.006), agent 40/46/.530; held-out question 32/36/.580 (+.013), keyword 32/35/.618, merged top 6 +1. Seven ranks improved by one place and none got worse across 70 questions and 93 keyword queries. The deletion simulation's 33/40 held-out top 6 was not reproduced. Mean search latency was 22-23 ms (reference runs 28-29 ms on a different day; no added cost).
- **Caveats:** Deletions simulate filters only approximately (whole command segments, not output-only trimming). Context used one deterministic rule set; LLM-written context (as in Anthropic's contextual retrieval) was not tested.

## Cross-encoder rerank simulation (interim)

- **Date and environment:** 2026-11-28; Python simulation (onnxruntime, ONNX exports) over the daemon's top-K hits from a HEAD export on the same memory copy; Intel Core i9-13950HX. Modes: `pure` (cross-encoder order within top K) and `blend` (RRF k = 60 of daemon and cross-encoder ranks). Baseline reproduced exactly (tuning question 24/26/.545, agent 40/46/.529; held-out question 32/36/.567, keyword 32/35/.617).
- **Results (top 6 / top 12 / MRR):** `cross-encoder/ms-marco-MiniLM-L-12-v2`, K = 20, pure: tuning question 25/28/.661, agent 41/47/.598; held-out question 31/35/.622, keyword 32/33/.669. Same model, blend: tuning 26/27/.584 (no top-6 losses), held-out 32/35/.600. `ms-marco-MiniLM-L-6-v2`, K = 30, blend: tuning 25/28/.566, held-out 33/36/.613. Every configuration displaced at least two held-out targets from the top 6 (h32 and h38 in all of them; pure modes also h19 and h37), so top-6 counts stayed within -1 to +2 while MRR rose.
- **Pending:** `BAAI/bge-reranker-base` (XLM-RoBERTa, 278M) scoring and CPU latency for all models were still running. Full tables: scratch `rerank-sim/report-interim.md`.
- **Caveats:** MS MARCO rerankers are trained on web search, not coding-session notes; 30 + 40 single-target questions.

## Ranking experiments

- **Date and environment:** 2026-11-27; `scripts/retrieval-bench.py` on SQLite builds of an export of `95b03a471497`, same 30 questions and 53 agent queries. Reference: question 24/26/0.545, agent 40/46/0.529, merged 25/27/0.600 (top 6 / top 12 / MRR).
- **Recency:** `recency_weight` 0, 0.05, 0.3 and a 7-day half-life never improved top 6 or top 12 (0.3 lost one agent top-6 hit); defaults kept.
- **Candidate depth:** 100 or 200 per retriever lost one agent top-6 hit; q12 reached only rank 46-47. Kept at 50.
- **FTS stop-word removal:** lowered MRR (question 0.545 -> 0.513) and worsened seven question ranks. FTS already uses OR.
- **RRF k (SQLite uses 2, matching the Qdrant 1.20.2 server default):** k = 5: 24/27/0.549, 42/47/0.547, 25/28/0.601; k = 20: 24/27/0.557, 47/48/0.545, 26/27/0.554; k = 60: 24/27/0.534, 46/48/0.539, 26/27/0.551. Larger k mainly helps keyword-style agent queries and pushes some question ranks down (q03 1 -> 5 at k = 60). Not changed, because agents now write full questions and k was selected on the scored questions.
- **Misses:** q12's target is dense rank 54 and FTS rank 37; q14's 107-character note is outside dense top 500 and at FTS rank 297, so depth or fusion changes do not reach it.

## Real usage audit

- **Date and environment:** 2026-11-26; OpenCode 2.4.1, real sessions, read-only audit of `opencode.db`. The models and provider versions for the individual observations were not recorded in the map.
- **Sample:** Nine sessions after installation on 2026-11-22; two observed switches, two manual memento compactions, and 32 observed subagents.
- **Measured:** First-request input tokens following switches, context tokens around compaction, and whether a parent digest reached each observed subagent. The audit did not record a cache-read breakdown in the map.
- **Results:** The two switch requests went from 301k to 57k and 76k to 32k tokens. Two manual compactions went from 376k to 80k tokens. All nine sessions registered and ingested; 32/32 subagents received a parent digest.
- **Caveats:** These are observations, not randomized comparisons. Resume compaction never qualified. Models never called `memory_search` on their own in this audit. One compaction duplicated content retained after the cut; a later fix addressed it.

## Manual compaction summary size

- **Date and environment:** 2026-11-26; OpenCode 2.4.2 private server and throwaway daemon. Model and provider version were not recorded in the map.
- **Sample and setup:** A 349k-token history tested with the fixed adapter and the pre-fix control (`537e0176`); three idle manual-compaction checks. The exact number of token-comparison runs was not recorded.
- **Measured:** Summary size in characters, next-request input tokens, retained tagged blocks, and recall. A cache-read breakdown and exact recall question count were not recorded.
- **Results:** The fixed summary was 34.5k characters and the next request 26.0k tokens, versus 65.4k characters and 44.4k tokens for the control. Recall was correct in both.
- **Caveats:** Idle manual compactions recorded no `keepID` and retained no prior messages; all tagged blocks remained (29/29, 41/41, and 22/22). A positive live overlap case was not observed, so this does not verify live removal of overlapping blocks.

## Project primer A/B

- **Date and environment:** 2026-11-26; OpenCode, gpt-6-luna medium. The OpenCode version was not recorded in the map.
- **Sample and setup:** One seed session, three runs per cell, primer on versus off. Haiku was not run because an isolated configuration returned `provider.no-route`.
- **Measured:** Recall, open-task answer, tool steps, first-request input tokens, and false continuations for an unrelated prompt. The notes do not provide a cache-read breakdown.
- **Results:** Recall was 3/3 and the open-task answer 1/1 in both arms. Primer on used 0 tool steps versus 10 off, including 7 `memory_search` calls. It added 452 first-request tokens for a 1,918-character primer. Neither arm had false continuations in 3 unrelated-prompt runs.
- **Caveats:** One seed and n=3 per cell are too small to generalize; the primer stays opt-in and adds context to each new session.

## Native versus plugin benchmark

- **Date and environment:** 2026-11-22; OpenCode private-server benchmark. A gpt-6-luna base session was switched to `claude-agent/haiku` for the switch comparison; precise versions were not recorded in the map.
- **Sample and setup:** A 205k-token forked history with planted decisions and full file reads; two runs per cell, seven questions per run (five conversation decisions and two file-content details).
- **Measured:** First-request input tokens, compaction model input and elapsed time where applicable, and recall. First requests on the forks did not hit the OpenAI prompt cache; 205.6k tokens were uncached in that observation.
- **Results:** On switch, native replay used 341.6k first-request tokens with 7/7 recall versus 21.6k and 5/7 with the plugin. For same-model manual compaction, native summarization used 205.9k model input tokens and 12-14 seconds, then 11.2k first-request tokens and 5/7 recall. Memento used zero model tokens for compaction and 3.9 seconds, then 14.5k first-request tokens and 5-6/7 recall with additional `memory_search` steps. After 12 minutes idle, native resume used 206.5k uncached tokens and recalled 7/7 versus automatic memento compaction at 11.9k first-request tokens and 5/7 recall.
- **Caveats:** Each cell had only two runs. All arms recalled the five decisions, but digest-based arms missed file-content details that full verbatim history retained. Different request totals do not by themselves establish dollar savings.
