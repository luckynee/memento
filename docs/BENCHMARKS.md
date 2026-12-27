# Benchmarks and caveats

## Results at a glance

- **Store and retrieve:** In one replay of 68 OpenCode sessions, all three releases stored the same 438 segments. On 60 questions, the v0.4 development build returned the target in the top six for 58 full questions versus 57 with v0.2.2 and 56 with v0.3.3. The small corpus was close to the ceiling, many sessions were earlier benchmark runs, and Jev was not invoked. See [release comparison end to end](#release-comparison-end-to-end-store-and-retrieve).
- **Search and resources:** On a 2,639-segment corpus and an i9-13950HX, the v0.4 development build had 19.9 ms median and 35.4 ms p95 search latency for full questions, versus 11.3/16.9 ms for v0.2.2 and 15.2/20.9 ms for v0.3.3. Idle daemon RSS was 155 MB versus 221 MB and 152 MB, with another 234-300 MB for v0.2.2's Qdrant container. These were single runs. See [release speed, resources and dilution](#release-speed-resources-and-dilution).
- **Memory size:** In the same comparison, the v0.4 development build returned the target in the top six for 111 of 130 full questions both at native size and with 25,000 topically distant public distractor segments. A separate same-project test at 50,380 segments found greater dilution. See [release speed, resources and dilution](#release-speed-resources-and-dilution) and [same-project dilution at 50,000](#same-project-dilution-at-50000).
- **Model switches:** In a non-randomized audit of two real OpenCode switches, first requests went from 301k to 57k and 76k to 32k tokens. See [real usage audit](#real-usage-audit).
- **Resume after a break:** In one 91.7-minute-idle side-by-side take, native resume sent 208,145 uncached input tokens versus 25,327 total with memento; both answers were faithful. See [resume after a break](#resume-after-a-break-side-by-side).
- **Switch side by side:** In one GPT-6 Luna-to-Haiku retake, native sent 346,803 input tokens versus 18,730 with memento; both answers were faithful. See [switch models](#switch-models-side-by-side).
- **Digest fidelity:** In 50 answers across five models and two digests, all contained the requested facts, but 24 asserted a causal link absent from the original statement. See [digest fidelity](#digest-fidelity-across-models).
- **Real build, short:** Three builds per arm showed broadly comparable quality and estimated cost on short sessions; step counts varied. See [real build, short](#real-build-short-shipboard).
- **Sandboxed low context:** Three runs per arm matched on tokens (2.04M versus 2.05M mean input), cost and accuracy. They exposed a plugin wait of 0.6-1 s between requests, now fixed (20 ms versus 16 ms native). See [sandboxed end to end, low context](#sandboxed-end-to-end-low-context-clinic-desk).
- **Sandboxed switch, long and pools:** Three runs per arm. After a Luna-to-Haiku switch the first request fell from 278k to 31k mean input tokens (50 s to 2.5 s) and mean estimated cost from $5.20 to $4.57, with overlapping ranges. Long Luna-only sessions (93 turns, 5-8 compactions) were at cost parity ($1.24 versus $1.19, native summary calls included) with quiz 33/36 versus 35/36. 25,000- and 50,000-segment pools added no tokens or errors, but no agent searched them. See [model switch](#sandboxed-end-to-end-model-switch-clinic-desk), [long context](#sandboxed-end-to-end-long-context-clinic-desk) and [memory pools](#sandboxed-end-to-end-memory-pools-clinic-desk).
- **Plain short sessions:** With no compaction, switch, break or hand-off, three builds per arm used 2.82M versus 2.94M mean total input and 204 versus 213 requests; the first request differed by about 7 tokens. Agent variance dominated. See [plain short sessions](#plain-short-sessions-parity).
- **Real build, agy:** One build per arm exposed an agy coverage gap: no in-conversation switch or idle handling. See [real build, agy cell](#real-build-agy-cell).
- **Real build, long:** Two builds per arm had about 32% lower estimated total cost with memento, much of the post-switch saving driven by Haiku's 100k price tier. See [real build, long](#real-build-long-shipboard).
- **Same-project dilution:** At 50,380 segments, sampled target top-six recall fell from 61/82 to 47/82; a memory-only agent answer used a conflicting synthetic decision. See [same-project dilution at 50,000](#same-project-dilution-at-50000). Stronger recency weighting helped only when distractors were older and hurt when about half were newer, so ranking was left unchanged; see [ranking under dilution](#ranking-under-dilution).
- **Compaction:** In that audit, two manual compactions went from 376k to 80k context tokens. A separate 349k-token history produced a 26.0k-token next request with the fixed adapter versus 44.4k for the earlier control, with correct recall in both; the exact number of comparison runs was not recorded. See [real usage audit](#real-usage-audit) and [manual compaction summary size](#manual-compaction-summary-size).
- **Recall has limits:** In a small native-versus-plugin test, both switch runs recalled five conversation decisions but missed two details found only in file contents; the native switch recalled all seven. Digests do not retain full file contents. See [native versus plugin benchmark](#native-versus-plugin-benchmark).
- **Refactor and heuristic ablation:** On 60 new targets over a 3,577-segment memory copy, retrieval after the December 2026 refactors was identical per question to the build before them. Disabling the identifier bonus lowered MRR on both splits and dropped one target from the top six; disabling the question factor was mixed; the absence factor had no effect on this sample. No heuristic was removed. See [refactor identity and heuristic ablation](#refactor-identity-and-heuristic-ablation).
- **Tool output kept:** On a replay of 53 real OpenCode sessions with the private V6b embedder, keeping up to 8,000 chars of command output and storing shell background results raised top-8 retrieval of facts from the formerly cut output from 32.9% to 68.3% and of background results from 5.9% to 47.1%, while prose fell from 92.7% to 89.9%, which missed the pre-set 2-point bound. See [tool output kept for retrieval](#tool-output-kept-for-retrieval).
- **Search ranking:** On the same replay (V6b) at the default k=8, lexical phrases without stopwords and the best sibling chunk inside each hit raised top-8 retrieval on specific questions from 75.5% to 86.4% on holdout and from 78.7% to 88.2% on a fresh question set, with prose up from 89.7% to 94.1%. See [search ranking on the same replay](#search-ranking-on-the-same-replay-33).
- **Real agent queries:** With the private V6b embedder, not the default Arctic Embed S, the 30 real `memory_search` calls from this developer's history, run as typed against the store as it was then, found a judged full or partial answer in the top 8 for 23 of the 26 that had one stored. On the 53-session replay, agent-written queries scored 71.7-78.8% top 8 against 87.9% for questions written from the excerpt, about the same as the developer message itself (78.4%), because agents mostly passed that message through. Judging the misses for reworded answers adds 2-7 points, and with partials counted they reach 84.6-87.7%; tool output stays about 13 points behind. With the default Arctic Embed S on the same tests, agent-written queries scored 66.4-72.4% top 8 (5-6 points below V6b, prose 9-12 points below) and the real calls found a full or partial answer for 23 of 27. See [real agent queries](#real-agent-queries-2026-12-21) and [default embedder on the same tests](#default-embedder-on-the-same-tests-2026-12-22).
- **Automatic recall:** Adding matching memories to typed messages raised correct replies on messages that depend on stored facts from 51.7% to 62.5% with the default Arctic Embed S (+10.8, paired 95% interval +6.4 to +15.2) and from 47.8% to 64.0% with the private V6b embedder (+16.2, +12.1 to +20.2), each on 594 runs per arm with Haiku 5.5 and GPT-6 Luna. Input tokens fell by about half and unrelated messages did not measurably change. See [automatic recall](#automatic-recall-2026-12-24).
- **Shorter search results:** The OpenCode `memory_search` text is 14.7% shorter with no measurable change in answers on 300 questions. See [shorter search results](#shorter-search-results-2026-12-24).
- **Whole projects:** Five generated projects built once with and once without memento (Haiku 5.5, V6b): 46 against 30 of 54 memory questions correct (+29.6 [+16.0, +44.8]), with the gain in facts only said in chat, at about the same total cost ($42.23 against $43.97). The two versions got unequal follow-up messages, so cost is not a fair comparison. See [whole projects with and without memento](#whole-projects-with-and-without-memento-2026-12-26).
- **Fair repeat of whole projects:** Two generated projects, three builds each with and without memento, identical messages and breaks (Haiku 5.5, default Arctic Embed S): the agent asked again for a known fact or got it wrong at 7.7% of 78 moments with memento against 33.3% without (-25.6 points [-42.3, -10.3]). Cost was lower in all six pairs ($7.02 against $11.88), mostly because Haiku costs five times as much above 100k tokens. Task quality showed no measurable difference. See [the fair test](#fair-test-the-same-builds-with-and-without-memento-2026-12-27).
- **When recall finds nothing strong:** At the moments of the fair test where the agent needed a stored fact and tended to ask or guess, showing the closest things the user said raised right answers from 13 to 27 of 28 replays (+50 points [+21, +79], Haiku 5.5, Arctic Embed S). These are only four different messages. Replies to unrelated messages did not measurably change (-3.9 [-11.7, +3.9]). See [recall fallback](#recall-fallback-when-nothing-matches-strongly-2026-12-27).
- **Agents may not search:** In a single-run-per-model test, models skipped memory search on 29 of 60 memory-dependent prompts even with the revised tool description. See [spontaneous memory_search use](#spontaneous-memory_search-use).

The sections below are a detailed experiment log, grouped by topic rather than strictly by date. Each entry records its setup and caveats; comparisons and token totals should not be treated as guarantees or as cost estimates by themselves.

These measurements describe particular sessions and small experiments, not expected savings or recall guarantees. Some underlying observations are in [the code map](MAP.md#verified-runtime-facts). Input-token figures are request totals where recorded, not necessarily uncached tokens; the available notes do not consistently break out cache reads, model versions, or exact sample sizes. Cost figures where given are estimates, not actual charges.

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

## Release speed, resources and dilution

- **Date and environment:** 2026-11-28; i9-13950HX (32 threads); v0.2.2 (Qdrant container + ONNX bge-small), v0.3.3 (SQLite + Candle bge-small), HEAD `31beb9308098` (SQLite + Candle arctic-embed-s); benchmark corpus (2,639 segments) and its 130 questions (tuning, held-out, heldout2), project scope collapsed into one combined key, k = 50; single run per cell.
- **Speed and resources (native corpus, load below 0.7):** binary 49.5 / 25.7 / 26.2 MB; model 128 MB each; cold start 0.26 / 0.10 / 0.10 s; daemon RSS idle 221 / 152 / 155 MB, during search 226 / 268 / 267 MB, plus 234-300 MB for the v0.2.2 Qdrant container; search p50 question 11.3 / 15.2 / 19.9 ms, p95 16.9 / 20.9 / 35.4 ms, p99 18.7 / 33.7 / 45.0 ms; CPU per search 0.051 / 0.030 / 0.040 s; 4-client throughput 147.5 / 84.0 / 68.1 searches/s; ingest 24.9 / 11.5 / 11.5 segments/s with 1,562 / 466 / 464 CPU-s and peak RSS 2.17 GB / 468 MB / 403 MB for 1.5k segments; store at 25k segments 2.5 GB apparent (Qdrant preallocation) / 90 MB / 95 MB. HEAD `reembed` of the corpus: 386 s, 6.8 segments/s, peak RSS 478 MB.
- **Dilution (question top 6 of 130, v0.2.2 / v0.3.3 / HEAD):** native 106 / 103 / 111; with public distractors (nebius/SWE-agent-trajectories, CC-BY-4.0, converted to ingest items) 5k 110 / 104 / 111, 10k 110 / 105 / 111, 25k 109 / 104 / 111; HEAD MRR .660 native, .651 at 25k. Subsampled below native (v0.3.3, HEAD): 25% 114 / 120, 50% 111 / 113. No version lost 5 points (7 questions) up to 25k public distractors; adding 438 segments of the benchmark-contaminated e2e corpus cost 7 / 10 / 9 questions (paraphrases of the questions themselves, not a size effect).
- **Recall at k (question variant, HEAD native / 25k):** k=1 68 / 67, k=3 98 / 97, k=6 111 / 111, k=12 116 / 118, k=20 122 / 122.
- **Latency vs pool (question mean, load 1.3-1.6):** SQLite grows about linearly (HEAD 22 ms at 2.6k, 34.5 ms at 10k, 57 ms at 25k; v0.3.3 16 -> 58 ms); Qdrant 11.8 -> 28.7 ms.
- **Caveats:** public trajectories are topically far from the user's projects, so they are weak distractors and likely understate dilution from same-project growth (the subsample curve, which rises as the pool shrinks, is the better indicator of that); 50k not run (about 60 min per Candle build at 25k); differences of 1-3 questions are noise.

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

## Query instruction and fusion experiments

- **Date and environment:** 2026-11-28; `scripts/retrieval-bench.py` with daemons built from exports of `5685a50628ea`/`faeea927ac7f` (narration filter on); reference tuning question 24/26/.551, agent 40/46/.530; held-out question 32/36/.580, keyword 32/35/.618 (top 6 / top 12 / MRR).
- **BGE query instruction** (`Represent this sentence for searching relevant passages: ` prepended to queries only, stored vectors unchanged): tuning question 24/27/.539, agent 41/47/.534; held-out question 32/38/.566, keyword 31/35/.631. Ranks moved both ways (q03 1 -> 5, q07 17 -> 28, h32 4 -> 8; h11 26 -> 10, q04 5 -> 1). Not adopted.
- **Convex score fusion (SQLite):** pool = dense top 50 ∪ FTS top 50; fused = alpha x normalized cosine + (1 - alpha) x normalized -bm25, normalized by min-max or DBSF (mean ± 3 sd). Selected on tuning before held-out: DBSF alpha 0.7: tuning 25/27/.571, agent 47/48/.562; held-out question 31/38/.568 (lost h19 3 -> 10, h25 2 -> 9), keyword 34/34/.666. Post-hoc DBSF 0.8: 25/27/.594, 46/49/.548, 32/36/.575, 33/34/.670. Gains are mostly on keyword-style queries; held-out full questions did not improve. Not adopted; the held-out set has now informed several decisions, so a convex-fusion retry needs a fresh evaluation set. Latency unchanged (about 19-22 ms mean).

## Second held-out set (heldout2)

- **Sample:** 60 targets drawn with seed 20261128 by the first held-out method (same memory copy, proportional to project size, excluding tuning and held-out targets and messages within 3 of them, command/file kinds, texts under 80 characters and progress narration; 28 draws skipped as unanswerable). Questions, keyword queries and expected answers were written from the target text before any search; `queries.json` SHA-256 4eec24d0.... Six targets come from synthetic test projects.
- **HEAD (`faeea927ac7f`, bge-small):** question 50/56/.689, keyword 55/58/.808 (top 6 / top 12 / MRR); mean search latency 17 ms. Easier than the first held-out set, but untouched by any tuning decision.
- **Convex fusion check:** DBSF alpha 0.7 (selected on tuning) question 51/55/.686, keyword 53/56/.776; post-hoc alpha 0.8 question 51/53/.669, keyword 52/55/.757. Both lost four question targets from the top 6 (two from rank 1 to 10-14). Confirms not adopting convex fusion.

## Embedding model comparison

- **Date and environment:** 2026-11-28; daemon export of `faeea927ac7f` with the embedder model, dimension and query prefix configurable; every segment of a DB copy re-embedded with the daemon's Candle code (`BertTextEmbedding`, CLS pooling); `scripts/retrieval-bench.py`. The bge-small control reproduced the reference exactly. Snowflake models used their query prefix (`Represent this sentence for searching relevant passages: `) on queries only.
- **Results (tuning question / agent; held-out question / keyword; top 6 / top 12 / MRR):** bge-small 24/26/.551, 40/46/.530; 32/36/.580, 32/35/.618. snowflake-arctic-embed-xs 21/23/.538, 42/44/.545; 31/36/.585, 33/35/.680. **snowflake-arctic-embed-s 25/27/.621, 46/49/.640; 33/38/.607, 34/36/.683.** bge-base-en-v1.5 (768) 25/27/.546, 42/46/.520; 31/36/.556, 33/35/.660. snowflake-arctic-embed-m-v1.5 (768) 23/27/.565, 43/45/.560; 32/37/.606, 33/35/.686.
- **arctic-embed-s on heldout2:** question 55/55/.733 (+5 top 6, no top-6 loss; 14 ranks better, 6 worse), keyword 55/57/.774 (no top-6 change; 5 better, 11 worse). Question ranks vs reference: tuning 9 better / 4 worse, held-out 9 / 6; largest losses q02 3 -> 16, q15 5 -> 9, h05 5 -> 8.
- **Cost:** mean search latency bge-small 15-17 ms, arctic-xs 13-14, arctic-s 19-20, bge-base 31-33, arctic-m 37 ms (single runs). Re-embedding throughput with Candle (about 3 cores used): bge-small 5.3, arctic-s 6.1, arctic-xs 12.1, 768-dim models 3.0 documents/s. Model files: 127 MB (bge-small, arctic-s), 86 MB (xs), about 415 MB (768-dim).
- **Dedup check:** with the ingest rule (cosine >= 0.95 among the top 3 same-kind candidates and shingle Jaccard >= 0.8), both models flag the same 133 segments of the copy and the same 188 of 195 pairs with Jaccard >= 0.8; no pair crosses 0.95 under one model only.
- **Decision:** switch to snowflake-arctic-embed-s (Apache-2.0, same size and dimensions as bge-small) with a per-vector model marker and background re-embedding of stored vectors. A second opinion (`agy`, Gemini 4 Neon) agreed. Caveats: one memory corpus, SQLite only, single-target questions; keyword queries lost some MRR on heldout2.

## Release comparison on one corpus (v0.2.2, v0.3.3, HEAD)

- **Date and environment:** 2026-11-28; the same 2,639-segment memory copy searched by each release's own daemon: v0.2.2 (Qdrant-only, fastembed ONNX bge-small, Qdrant BM25; segments loaded with v0.2.2's own embedder into a throwaway Qdrant, graded by a scratch driver that reproduced the repository benchmark exactly on v0.3.3), v0.3.3 (SQLite, Candle bge-small, FTS5), HEAD `68ed68f67cfd` (SQLite, arctic-embed-s). Same questions; project scope; k = 50.
- **Results (full questions; keyword queries; top 6 / top 12 / MRR):** tuning v0.2.2 25/26/.492, 39/44/.507; v0.3.3 24/25/.540, 37/42/.522; HEAD 25/27/.621, 46/49/.640. Held-out v0.2.2 33/37/.551, 31/33/.628; v0.3.3 32/36/.562, 30/35/.601; HEAD 33/38/.607, 34/36/.683. Heldout2 v0.2.2 51/56/.631, 56/57/.701; v0.3.3 50/56/.663, 55/56/.765; HEAD 55/55/.733, 55/57/.774.
- **Reading:** HEAD has the highest MRR in all six cells and the most keyword top-6 hits on tuning and held-out; on heldout2 it gains four question top-6 hits over v0.2.2 but has one fewer keyword top-6 hit. v0.2.2 and v0.3.3 return repeated chunks of one message (HEAD: zero duplicate slots). Mean search latency about 10 ms (v0.2.2), 16-17 ms (v0.3.3), 18-27 ms (HEAD), measured under concurrent load and not controlled.
- **Caveats:** Same stored corpus, so differences in what each release would store at ingest are not measured (the OpenCode `mapMessage` converter is byte-identical in all three releases; ingest differences are daemon-side). Qdrant BM25 vs SQLite FTS5 differ in tokenization and scoring.

## Release comparison end to end (store and retrieve)

- **Date and environment:** 2026-11-28; 68 current OpenCode sessions exported unsanitized into private scratch, 2 of 457 messages dropped by a secret-pattern scan; each release (v0.2.2 Qdrant + ONNX bge-small, v0.3.3 SQLite + Candle bge-small, HEAD `379407a2ec3a` SQLite + arctic-embed-s) ingested them into an empty sandbox store through its own adapter mapping, batching and request shape, then answered 60 blind questions (seed 20261129) written from the clean messages, project scope, k = 50. Jev was not invoked (`kind_hint` null), so older releases' Jev-default behavior is not reproduced; sessions were replayed as one full import each.
- **Store:** all three sent 392 items, skipped 76, dropped no duplicates and stored the same 438 segments (190 assistant notes, 92 commands, 41 file changes, 26 file refs, 89 user requests); every target message was stored by every release. Ingest wall time 17 s (v0.2.2), 48 s (v0.3.3), 49 s (HEAD); SQLite size 1.86 MB (v0.3.3), 2.02 MB (HEAD).
- **Retrieve (top 6 / top 12 / MRR, of 60):** full questions v0.2.2 57/59/.744, v0.3.3 56/59/.747, HEAD 58/59/.776; keyword queries v0.2.2 60/60/.705, v0.3.3 59/60/.706, HEAD 60/60/.767. Top-6 slots repeating an OpenCode message: 43-44 (v0.2.2), 40-42 (v0.3.3), 4-6 (HEAD; distinct parts of one message). Mean search latency 8-15 ms for all.
- **Caveats:** small corpus (438 segments) close to the ceiling; many sessions are earlier benchmark runs; single run. Storage logic produced identical segments on this corpus, so the differences come from search (embedder, store, fusion, rerank).

## Successful command output trimming

- **Exact (clean raw corpus replay, HEAD with successful output dropped, command line kept):** control reproduced every hit; full questions 58/59/.776 -> 58/59/.784, keyword 60/60/.767 -> 60/60/.768, no top-6 change; 438 -> 433 segments, SQLite 2.02 -> 1.95 MB.
- **Approximate (benchmark corpus, 781 command messages assumed successful trimmed to the command line by a first-line/heredoc heuristic, re-embedded):** tuning question 25/27/.621 -> 25/27/.586, agent 46/49/.640 -> 45/49/.631; held-out question 33/38/.607 -> 36/40/.628 (h03 14 -> 5, h24 10 -> 4, h30 7 -> 5), keyword 34/36/.683 -> 34/36/.699; heldout2 question 55/55/.733 -> 55/56/.708, keyword 55/57/.774 -> 55/58/.792 (h2_02 keyword 6 -> 7 lost, h2_09 7 -> 6 gained); 2,639 -> 2,404 segments, 11.8 -> 10.1 MB after vacuum.
- **Decision:** not adopted (no gain on the exact replay, mixed and MRR-negative on tuning and heldout2 full questions; no question set targets facts that live only in command output). The replay showed 3 of 80 OpenCode shell calls marked completed despite a non-zero exit; segmentation now treats such output as a failure.

## Experiments after the embedder switch

- **Date and environment:** 2026-11-28; daemons built from exports of `ee11cf1e0ace` (arctic-embed-s) on the migrated memory copy; reference tuning question 25/27/.621, agent 46/49/.640; held-out question 33/38/.607, keyword 34/36/.683; heldout2 question 55/55/.733, keyword 55/57/.774 (top 6 / top 12 / MRR). Of the 17 remaining question misses, 7 targets are short notes (under 170 characters) and 5 are multi-chunk notes; in most misses all six returned hits came from the target's own session.
- **Sibling-chunk credit** (message score = best chunk + beta x sum of its other candidate chunks): tuning question MRR fell at every beta (0.1: -.020, 0.25: -.022, 0.5: -.060, 1.0: -.103) with no question top-6 gain; the multi-chunk target q02 moved 16 -> 20 at 0.25. Not adopted.
- **Recency for temporal questions:** recency weight 0 or -0.15 changed the 11 questions asking about "first", "initial" or "original" events by at most two ranks (h07 6 -> 4, q13 unchanged at 8) and no set's top 6. Recency is too small relative to fused scores to matter here. Not adopted.
- **Smaller chunks** (messages re-joined and re-chunked, re-embedded; the 1000/150 control reproduced every hit of all 283 searches): 700/100 (3,386 segments): tuning 24/27/.595, 44/50/.626; held-out 32/38/.635, 33/35/.707; heldout2 55/57/.686, 55/57/.762. 450/80 (4,977 segments): tuning 27/28/.579, 47/49/.581; held-out 34/39/.611, 35/36/.666; heldout2 54/57/.676, 56/58/.768. 450/80 rescued q12 14 -> 5, q15 9 -> 1, h05 8 -> 1, h2_02 16 -> 5 but lost h2_28 2 -> 11 and h2_50 4 -> 8, and mean top-6 text fell from 3,973 to 1,885 characters (estimated target coverage 55% -> 22% on tuning). Not adopted; chunking changes should be judged on answer-bearing coverage as well as message rank.

## Cross-encoder rerank simulation

- **Date and environment:** 2026-11-28; Python simulation (onnxruntime, ONNX exports) over the daemon's top-K hits from a HEAD export (before the narration filter) on the same memory copy; Intel Core i9-13950HX. Modes: `pure` (cross-encoder order within top K) and `blend` (RRF k = 60 of daemon and cross-encoder ranks). Baseline reproduced exactly (tuning question 24/26/.545, agent 40/46/.529; held-out question 32/36/.567, keyword 32/35/.617).
- **MiniLM results (top 6 / top 12 / MRR):** `cross-encoder/ms-marco-MiniLM-L-12-v2`, K = 20, pure: tuning question 25/28/.661, agent 41/47/.598; held-out question 31/35/.622, keyword 32/33/.669. Same model, blend: tuning 26/27/.584 (no top-6 losses), held-out 32/35/.600. `ms-marco-MiniLM-L-6-v2`, K = 30, blend: tuning 25/28/.566, held-out 33/36/.613. Every MiniLM configuration displaced at least two held-out targets from the top 6 (h32 and h38 in all of them; pure modes also h19 and h37), so top-6 counts stayed within -1 to +2 while MRR rose.
- **`BAAI/bge-reranker-base` results (XLM-RoBERTa, 278M):** K = 30, blend: tuning question 28/28/.548, agent 43/48/.509; held-out question 34/39/.638, keyword 34/36/.688 (+11 top-6 hits over 163 queries, no question set worse; losses only h32 4 -> 10, h01 5 -> 10 (keyword) and q24 agent queries). K = 20, blend: 25/28/.545, 43/48/.507, 33/39/.632, 34/36/.701. K = 30, pure: held-out question 37/40, but tuning agent 36/53 (MRR .436), so pure mode is unsafe for keyword queries. bge rescued h38 (its answer note ranked first); h32's target ("`John Doe, M.S.` ... the name isn't redacted") stayed at cross-encoder rank 19 for the question "redacting a CV name followed by an English degree abbreviation", a paraphrase-to-instance gap.
- **CPU latency per search (p50 / p95, 20 held-out questions):** default threads, K = 20: L6 350 / 515 ms, L12 676 / 966 ms, bge 1,893 / 2,727 ms; K = 30: L6 723 / 1,045 ms, L12 1,107 / 1,491 ms, bge 3,222 / 4,194 ms. One thread, K = 20: L6 1,531 ms, L12 3,187 ms, bge 9,212 ms; K = 30: bge 15,581 ms. MiniLM timings ran concurrently with bge scoring and are pessimistic; bge timings ran alone. Model files: L6 88 MB, L12 129 MB, bge 1.1 GB (fp32 ONNX).
- **bge int8 (onnxruntime dynamic, per-tensor QInt8, 266 MB):** K = 30, blend: tuning question 27/28/.563, agent 40/48/.472; held-out question 33/39/.637, keyword 33/36/.681 (+5 top-6 hits vs +11 for fp32; agent MRR fell below the no-rerank baseline .529). K = 20, blend: 27/28/.560, 40/48/.466, 33/39/.633, 32/35/.681. Latency (p50 / p95): default threads K = 20 1,086 / 1,656 ms, K = 30 1,883 / 2,587 ms; one thread K = 20 3,760 ms, K = 30 5,884 ms. Quantization roughly halved latency but lost about half the gain, mostly on keyword queries.
- **Decision:** no reranker for now. fp32 bge is the only configuration with a clear top-6 gain and costs 2-3 s per search on this CPU (9-16 s single-threaded) plus a 1.1 GB model; int8 keeps too little of the gain. Per-channel quantization was not tested.
- **Caveats:** Rerankers are trained on web search or general retrieval, not coding-session notes; 30 + 40 single-target questions; one run; a Rust (Candle) implementation was not tested.

## Ranking experiments

- **Date and environment:** 2026-11-27; `scripts/retrieval-bench.py` on SQLite builds of an export of `95b03a471497`, same 30 questions and 53 agent queries. Reference: question 24/26/0.545, agent 40/46/0.529, merged 25/27/0.600 (top 6 / top 12 / MRR).
- **Recency:** `recency_weight` 0, 0.05, 0.3 and a 7-day half-life never improved top 6 or top 12 (0.3 lost one agent top-6 hit); defaults kept.
- **Candidate depth:** 100 or 200 per retriever lost one agent top-6 hit; q12 reached only rank 46-47. Kept at 50.
- **FTS stop-word removal:** lowered MRR (question 0.545 -> 0.513) and worsened seven question ranks. FTS already uses OR.
- **RRF k (SQLite uses 2, matching the Qdrant 1.20.2 server default):** k = 5: 24/27/0.549, 42/47/0.547, 25/28/0.601; k = 20: 24/27/0.557, 47/48/0.545, 26/27/0.554; k = 60: 24/27/0.534, 46/48/0.539, 26/27/0.551. Larger k mainly helps keyword-style agent queries and pushes some question ranks down (q03 1 -> 5 at k = 60). Not changed, because agents now write full questions and k was selected on the scored questions.
- **Misses:** q12's target is dense rank 54 and FTS rank 37; q14's 107-character note is outside dense top 500 and at FTS rank 297, so depth or fusion changes do not reach it.

## Task snapshot collapsing

- **Date and environment:** 2026-12-06; throwaway release `mementod` builds (before: HEAD, after: working tree with `RerankConfig::collapse_task_snapshots`) over a backup copy of the developer's live memory; three lineage-scope questions that an agent (gpt-6.2-sol) actually asked after a model switch in the `project-z` session `ses_dbaaa0618ffeB5THJWyfthzB4X`.
- **Results:** rank of the assistant note that held the approved plan (2026-12-05T18:54Z), before -> after: 30 -> 17, 18 -> 9, 12 -> 9. Before, older task snapshots of the same session held ranks 1-3; after, only the newest snapshot per harness and session keeps its scored position and older ones fall below the returned top 50. Fused scores are unchanged. A task demotion factor was not needed.
- **Not measured:** `scripts/retrieval-bench.py` could not run. Its baseline database was a symlink into a cleared `/tmp` scratchpad, and none of the tuning, held-out or heldout2 targets exist in the live store or its `.v1`/`.v2`/`.v3-incident` backups (at most 6 of 60 heldout2 targets in `.v1-backup`); the projects were re-imported with new source ids. A durable evaluation corpus is needed before the next ranking change.

### Historical task queries

- 2026-12-13, issue #14: compared `b5e0cea18fc5` with the conditional task grouping change and vector reuse on isolated release daemons with the same private 384-dimensional model. In three runs with two task snapshots and eight unrelated notes, the relevant older list rose from rank 10 to 1 for both an explicit previous-list request and a question about what was pending when a migration began. A present-tense pending question and an approved-plan query kept identical top-six IDs and order.
- A separate diagnostic replayed 177 screened task segments and 30 selected distractors from a single session as distinct sources, preserving relative order with synthetic timestamps. The one explicit historical task question moved from rank 19 to 1. The three other questions targeting task records did not ask about task history: their top-six lists were unchanged, and their targets stayed at ranks 16, 20 and 21. This was a deliberately selected subset, not an overall recall estimate or a reproduction of the issue's 142-question benchmark.
- All 406 searches on a separate 4,402-segment synthetic regression set reproduced the baseline rankings. That set contains **no task snapshots** and only checks unrelated search behavior.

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

## Compaction segment caps

- **Date and environment:** 2026-11-30; compaction-hook inputs captured on an OpenCode 2.4 private server by a capture plugin that returned a placeholder summary (no model calls), from 18 forks of four long real sessions (turn ends and mid-turn cuts); forks deleted afterwards. Segments rendered offline with the adapter's own functions.
- **Sample and setup:** Two real stored memento summaries were 71k and 98k characters, each with a 12.7k digest and a 52k current-turn segment; long-build summaries were 44-90k against about 10k-character digests. The old renderer truncated each part of an over-budget turn but did not bound the number of parts. Compared the old 40,000-character renderer with a strict cap (oldest blocks after the first prompt omitted with a marker) at 40,000 / 24,000 / 16,000 / 12,000 / 8,000 per segment.
- **Results:** Old recent-turns median / max 17,690 / 101,548 and current-turn 9,440 / 104,326 characters. Strict 24,000: medians unchanged, max 23,449 / 23,900, and the old rendering's last three blocks retained verbatim in 53/53 recent and 52/52 current cases. Strict 16,000: medians 14,133 / 9,440, newest blocks 51/53 and 50/52. 12,000: 47/53 and 49/52; 8,000: 45/53 and 41/52.
- **Decision:** New option `compactionTailCharBudget`, default 24,000, strictly capping each segment; `tailCharBudget` (40,000) keeps its role for switch rewrites. This removes the outliers without changing typical summaries; smaller budgets save little at the median and start dropping the newest blocks.
- **Caveats:** Retention of the newest blocks is a proxy, not measured recall; sessions were orchestration-heavy sessions from one project.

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

## Resume after a break, side by side

- **Date and environment:** 2026-11-29; OpenCode 2.x, GPT-6 Luna medium, `/tmp/acme-shop`, scratch SQLite `mementod` built from the memory-echo fix branch. The seed session was 207.8K tokens. Idle time was real, not faked.
- **Sample and setup:** Two side-by-side takes compared native resume with memento resume compaction; an earlier single-pane take used the same seed. Numbers are first-request input tokens; idle times are rounded.
- **Results:** At 61.9 minutes, native used 145 uncached plus 208,000 cache-read tokens, while memento used 25,323 uncached. The memento answer added an unrecorded claim that retries caused the duplicate charges. At 91.7 minutes, native used 208,145 uncached and zero cached, while memento used 23,023 uncached plus 2,304 cached, or 25,327 total; elapsed time was 5.0 versus 3.4 seconds, and both answers were faithful. The earlier single-pane take recorded 24,079 with memento at 79.9 minutes versus 208,149 without; its control idle was measured separately at 75.4 minutes.
- **Decision:** Keep the configurable 60-minute resume threshold. The OpenAI cache was warm on this path at 61.9 minutes and cold in the observed controls at 75.4 and 91.7 minutes; see [provider cache lifetimes](#resume-threshold-and-provider-cache-lifetimes).
- **Caveats:** Single takes on one seed and one recall prompt; idle times do not establish an exact expiry or guarantee a cache hit. The single-pane file does not give a cache breakdown.

## Resume threshold and provider cache lifetimes

- **Date and environment:** Research retrieved 2026-11-29, alongside the resume takes above. Provider settings, endpoints and prices may change.
- **Sample and setup:** Compare the observed warm and cold resume requests and documented provider cache behavior; `resume.idleMinutes` remains configurable with a default of 60.
- **Results:** [OpenAI](https://developers.openai.com/api/docs/guides/prompt-caching) documents a 30-minute default minimum lifetime for GPT-5.6 and later, an optional 12-hour minimum in the Responses API, and 0.1x input-rate reads for most models, including Luna. Entries may last longer; matching a prefix does not guarantee a cache hit. OpenAI's [standard short-context GPT-6 Luna list prices](https://developers.openai.com/api/docs/pricing) are $0.10 per million input tokens and $0.01 per million cached input tokens. [Anthropic](https://platform.claude.com/docs/en/build-with-claude/prompt-caching) documents a five-minute default TTL, a one-hour option and a standard 0.1x read rate, with model-specific exceptions. [Claude Code](https://code.claude.com/docs/en/prompt-caching) defaults main-conversation requests to one hour within subscription plan usage and five minutes with API keys or usage credits. [Gemini](https://ai.google.dev/gemini-api/docs/caching) documents implicit caching without a published TTL. [OpenCode](https://opencode.ai/docs/models/) sends no TTL by default and supports `settings.cache.ttl`.
- **Illustrative calculation:** Using only the 0.1x read discount, excluding cache-write charges and digest generation, compacting while the native cache is warm would use about 25.3K uncached-input-token equivalents once versus about 20.9K for native (208,000 x 0.1 + 145). After a cold miss, the observed native request was about 208K versus about 25K for memento. Assuming both resulting prefixes are fully cached and otherwise unchanged, later turns would read about 20.8K versus 2.5K equivalents each. This is not actual cost: OpenAI documents cache-write rates of 1.25x for 30-minute and 2.5x for 12-hour writes on newer models, which can add to either arm's uncached-to-cache transition; actual routing, writes, cache hits and billing were not measured by this calculation.
- **Decision:** Keep 60 minutes as the default: under these assumptions, compacting early can be the cheaper error over subsequent turns, while waiting past expiry can require a large cold input. Fidelity, including lost details after compaction, is the important trade-off.
- **Caveats:** The calculation assumes comparable input rates, repeated reuse and no other request changes; it is not a billing estimate, and providers and subscription plans differ.

## Switch models, side by side

- **Date and environment:** 2026-11-29; OpenCode 2.x, `/tmp/acme-shop`, a 207.8K-token GPT-6 Luna medium seed and scratch SQLite `mementod` built from the memory-echo fix branch.
- **Sample and setup:** Two side-by-side first requests after switching from GPT-6 Luna to Haiku through `claude-agent`; native versus memento. The first take used old memory without decision kinds; the retake used memory re-ingested with the decision detector.
- **Results:** First take: native 346,804 versus memento 18,716 total input tokens, 11.3 versus 4.0 seconds; the memento answer added the unrecorded claim that retries caused the duplicate charges. Retake: 346,803 versus 18,730 total input, including 341,253 versus 13,180 cache-write tokens, 6.8 versus 4.0 seconds. OpenCode counters showed 347.0K versus 18.9K; both retake answers were faithful.
- **Decision:** Record the re-ingested retake alongside the first take, without attributing the answer change to the detector from this sample alone.
- **Caveats:** One take per memory state and one recall prompt; models can add unsupported inferences even when the original sentence is present. Total input includes cache reads and writes and is not a cost measurement.

## Digest fidelity across models

- **Date and environment:** 2026-11-29; OpenCode 2.x, five models answering from old and decision-detected digests of `/tmp/acme-shop` scratch memory, using the adapter wrapper in fresh sessions.
- **Sample and setup:** Five models x two digests x five runs = 50 answers to the same recall prompt. Both digests contained the exact original sentence, "We chose webhook idempotency keys over automatic retries because duplicate charges occurred in March." Neither contained the word "caused".
- **Results:** All 50 answers contained every requested fact by the recorded checks, but 24/50 asserted that automatic retries caused the duplicate charges: 11/25 with the old digest and 13/25 with the new. Added-cause counts, old/new out of five each: Haiku 3/3, Sonnet 1/3, GPT-6 Luna 2/3, GPT-6.1 Terra 2/2, DeepSeek V4.1 Flash 3/2.
- **Decision:** No product change or inference labels. The user prefers natural answers; models may reason beyond the record as with other context.
- **Caveats:** Five runs per cell, one planted fact and one prompt; the fresh-session adapter wrapper had no recent turns. Containing all requested facts does not make the additional causal assertion supported.

## Real build, short (Shipboard)

- **Date and environment:** 2026-11-29; OpenCode 2.4.2, `mementod` built from `83d579973fb5`, scratch SQLite daemons per run. Cost estimates use list prices and measured tokens; runs used subscriptions.
- **Sample and setup:** Three parallel builds per arm of a vanilla-JS kanban app, five phases of three turns. Twelve decisions were planted early in chat and referenced later without restating values: stack, never-modify file, storage key, ID format, columns, accent colour, WIP limit, dropped field, date format, export filename, shortcuts and codename. Both arms had manual compaction after P2, a GPT-6 Luna to Haiku 5.5 switch at P3, a real break of at least 90 minutes before P4, and an agy (Gemini 4 Hydrogen) hand-off for P5 via `memento continue` or a fresh native conversation.
- **Measured:** Input tokens, request counts, estimated list-price cost, digest and summary size, and blind code-review and automated-check results.
- **Results:** Total input per build, memento versus native: 3.65M / 6.60M / 6.27M versus 3.23M / 4.73M / 6.68M; estimated cost $0.54 / $0.65 / $0.74 versus $0.55 / $0.50 / $0.59. The largest OpenCode request was 153k tokens. P1-P4 input averaged 37k / 50k / 61k per memento request versus 44k / 54k / 64k native; totals differed mainly by request count, 74 / 107 / 90 versus 58 / 76 / 94. The first P3 request after compaction used about 19k versus 42k; memento digests were 45-54k characters with no model call versus native summaries of about 2k characters. The injected hand-off digest added about 3.5k tokens to the first agy step (14.3k versus 10.9k).
- **Results, quality:** Blind code review by Claude Sonnet 5.5 via agy and DeepSeek V4.1 Flash via OpenCode agreed on 139/144 rubric items. All 12 feature items passed in all six builds. Planted decisions were honored except in one memento build that left the never-modify file unchanged but did not reuse its function. Disputes involved codename capitalization and the locale quirk that en-GB short months render September as "Sept". Playwright produced false failures for the help dialog and date inputs and was not used for decision verdicts.
- **Caveats:** Three builds per arm; agent step counts varied more than any memento effect. Sessions stayed small, about 20-150k tokens, where memento is not expected to save much.
- **Decision:** Report parity on short builds.

## Plain short sessions (parity)

- **Date and environment:** 2026-11-30; OpenCode 2.4, GPT-6 Luna medium, scratch SQLite daemons per run (`mementod` built from `83d579973fb5`; daemon code unchanged since), OpenCode plugin from `4c8e1c814f85` with `compaction: "memento"` and `resume: true` (primer and memory hint off, subagent digest on by default).
- **Sample and setup:** Three parallel builds per arm of the Shipboard app, the short build's 12 phase 1-4 prompts in one session, with no compaction, model switch, break or hand-off (`bench.py --variant plain`).
- **Results:** Total input memento 2.84M / 3.91M / 1.73M versus native 3.16M / 1.95M / 3.72M (means 2.82M versus 2.94M); requests 72 / 72 / 60 versus 79 / 66 / 68; median input per request 38.3k / 50.9k / 31.4k versus 39.2k / 27.6k / 54.7k. First requests were 8,615-8,627 versus 8,608-8,617 tokens (median difference 7). Active time 16.4 / 18.4 / 13.5 versus 19.9 / 13.4 / 20.4 minutes. No compactions, memory searches, subagents or contamination in any run; memento only registered and ingested.
- **Decision:** Parity confirmed for plain short sessions: memento's fixed request overhead is a few tokens, and differences between runs come from agent behavior.
- **Caveats:** Three builds per arm, one model; quality checks were not compared in this wave.

## Sandboxed end to end, low context (Clinic Desk)

- **Date and environment:** 2026-11-30; OpenCode 2.4.3, GPT-6 Luna medium, `scripts/opencode-e2e/bench.py --cell low` at `1a2c5e577af5` (plugin fix rerun at `f6f760bf3272`). Each run had its own OpenCode config, its own `mementod` and SQLite database, and ran inside bubblewrap with a private PID namespace and only the run project visible; prompts went through stdin. Cost estimates use list prices (Luna derived as twice the published Flex price); runs used subscriptions.
- **Sample and setup:** Three runs per arm of a zero-dependency clinic app (Node `http`, `node:sqlite`, vanilla frontend), 12 build turns with 12 planted decisions, then a 12-question end quiz. Arms ran in parallel; the memento arm used `compaction: "memento"` and `resume: true`.
- **Measured:** Wall and model time, requests, tokens, estimated cost, peak context, gaps between requests, hidden acceptance tests, scripted decision checks, quiz, and CPU and peak RSS of `mementod` and OpenCode.
- **Results, parity:** Native versus memento (before the fix), means: requests 64 / 65; total input 2.04M / 2.05M; peak context 55.1k / 55.3k; estimated cost $0.04 / $0.04; no compactions. Acceptance 100% in all runs, quiz 12/12 in all runs, decision checks 11/11 except one native run that hard-coded the daily limit instead of the requested constant.
- **Results, plugin latency:** Model time was equal (742 s in both arms), but memento wall time was 38 s longer: the context hook awaited `ensureRegistered`, which queued behind the previous step's ingest, so the median gap between requests was 638-965 ms versus 16 ms native. With the fix (`293754e8af4c`), three memento reruns had a 20 ms median gap and 21 s of non-model time versus 18.5 s native (57 s before), with the same accuracy and 2.14M mean total input.
- **Results, resources:** `mementod` peaked at 310-355 MB RSS and used 95-130 s of CPU per 13-turn run, mostly ingest embedding; the database was 0.6-0.7 MB. OpenCode peaked at 575-720 MB in both arms.
- **Caveats:** Three runs per arm; the fix reruns ran in a later batch with higher model latency (786 s versus 742 s model time), so compare their wall time through non-model time. Luna reports no cache writes. Cost adds reasoning tokens at the output price, following OpenCode's convention. The harness starts a new `opencode run` process per turn, unlike a long-lived interactive session. The dropped-field check originally counted code that rejects phone input as a violation; it was corrected and all six runs were rescored.
- **Decision:** Parity at low context confirmed; ship the registration fast path.

## Sandboxed end to end, model switch (Clinic Desk)

- **Date and environment:** 2026-11-30 to 2026-12-01; OpenCode 2.4.3, the low-context sandbox and harness (`scripts/opencode-e2e/bench.py --cell switch`), product code at `293754e8af4c`. Cost estimates use `scripts/opencode-e2e/prices.json` list prices, including Haiku's 100k-token input tier; runs used subscriptions.
- **Sample and setup:** Three runs per arm: the 12 low-context build turns, growth turns on GPT-6 Luna medium until context reached 180k, then a switch to Haiku 5.5 medium through `claude-agent` for the remaining growth turns (63 turns in all), then the 12-question quiz. Memento r1 ran in a later batch, in parallel with 15 other runs, after the original r1 was lost to a port race.
- **Results:** First request after the switch: native 277.7k mean input tokens and 50.2 s versus memento 31.3k and 2.5 s. Estimated cost $5.20 (4.99-5.35) native versus $4.57 (3.20-6.19) memento, about 12% lower; total input 87.6M versus 80.5M; peak context 708k versus 532k. The Haiku phase dominated cost: native $4.81-5.17 over 141-147 Haiku requests, memento $2.99-5.94 over 179-255. No compactions in either arm.
- **Results, quality:** Quiz 12/12 and decision checks 11/11 in all six runs, after the daily-limit check was widened to the shared `public/rules.mjs` module that memento r2 moved the constant into. Acceptance 100% except native r3, whose Haiku phase added a "doctor must be registered" rule; its suite failed 5 of 10 tests and then hung.
- **Results, resources:** `mementod` peaked at 425-535 MB RSS and used 1,008-1,596 CPU seconds per run; the database was 4-6 MB.
- **Caveats:** Three runs per arm, and the memento cost range spans the native one. Memento's post-switch sessions made more Haiku requests in every run, consistent with the agent re-reading code that the short digest no longer carried, but three runs cannot separate this from agent variance. The 2.5 s first request includes a cache write of the new short prefix.
- **Decision:** The first post-switch request saving (about 89%) is consistent across runs; total cost is lower on average but not reliably so at this sample size.

## Sandboxed end to end, long context (Clinic Desk)

- **Date and environment:** 2026-12-01; same sandbox and product code as the switch cell, `bench.py --cell long` at `59411857e60d`, GPT-6 Luna medium only. OpenCode auto-compacted with the current model because no compaction model was configured.
- **Sample and setup:** Three runs per arm, all 16 runs of this wave in parallel: 12 build turns, 80 growth turns (every fourth a full-codebase review), then the quiz; 93 turns, 1.55-1.66M transcript tokens. Luna hit its usage limit during the wave; the harness paused and retried in the same session (`usage_limit_wait_s`: native 0 / 0 / 6,000 s, memento 4,800-5,400 s), and the waits are excluded from wall time.
- **Results:** Native versus memento means: compactions 7 / 6.3 (memento 8, 5, 6); first request after compaction 22.6k / 34.4k input tokens and 5.1 / 6.0 s; total input 88.6M / 84.7M; requests 730 / 719; estimated cost $1.24 (1.18-1.32) / $1.19 (1.00-1.35); peak context 232k in both arms. Native totals include the summary calls, which `opencode session export` omits but OpenCode's database records (`session_message` type `compaction`): 7 per run, 1.64-1.68M input tokens (mostly cache reads of about 230k each) and $0.024-0.039 per run. Memento compaction used digests of 20-57k characters built in 0.1-1.1 s; its compaction records carry zero tokens.
- **Results, quality:** Quiz 33/36 native versus 35/36 memento: native r2 answered "I don't recall" for the seed file, dropped field and shortcut; memento r3 gave a wrong seed-file answer. Decision checks 32/33 in both arms; one run per arm failed D02.
- **Results, resources:** `mementod` peaked at 363-425 MB RSS and used 892-1,179 CPU seconds per run; the database was 5-7 MB. OpenCode peaked at 787-883 MB in both arms.
- **Caveats:** Three runs per arm. Acceptance is not comparable: growth turns ask for an admin token on write endpoints and a required cancellation reason, which the hidden tests do not send, so scores (native 0.9 / 0.2 / 0.7, memento 0.2 / 0.8 / 0.7) track how strictly each agent implemented those requests, and four suites hung until the 15-minute limit. Luna is cheap and mostly cached, so compaction strategy barely moves cost here.
- **Decision:** Cost and token parity on long Luna-only sessions (memento about 4% lower on average, ranges overlapping); memento's larger post-compaction context bought equal or slightly better recall in this sample.

## Sandboxed end to end, memory pools (Clinic Desk)

- **Date and environment:** 2026-12-01; same sandbox, product code and harness as the long cell. Memento runs started from a copy of a 25,000- or 50,000-segment pool built by `scripts/opencode-e2e/build-pool.py`: 2,700 same-topic clinic near-miss segments with conflicting older decisions plus `nebius/SWE-agent-trajectories` filler, rewritten to the run project. None of the quiz or retrieval answer terms appear in either pool.
- **Sample and setup:** Native r1-r3, memento with 25k r1-r3 and with 50k r4-r6: the 12 build turns, three code questions (server entry file, seed-data file, daily-limit constant), then the quiz; 14 turns.
- **Results:** Retrieval 3/3, quiz 12/12, decision checks and acceptance 100% in all nine runs. Means native / 25k / 50k: total input 2.76M / 2.30M / 2.76M; requests 73 / 70 / 69; peak context 62k / 59k / 67k; estimated cost $0.05 in each. `mementod` peaked at 319-378 MB RSS with 25k and 302-316 MB with 50k and used 105-147 CPU seconds; databases were 114 MB and 213 MB.
- **Caveats:** No run called a memory tool: the questions are answerable from code, and nothing injected pool content (no compaction, switch or resume). The cell shows that a large pool adds no tokens or errors when unused; it does not measure retrieval quality. An earlier collection scored retrieval 0/3 everywhere because regrading read the session's last answer (the quiz); fixed in `cd837ab544c9` and regraded from the turn event streams.
- **Decision:** No regression from large pools. A retrieval test needs questions answerable only from memory, such as a fresh session continuing earlier work.

## Real build, agy cell

- **Date and environment:** 2026-11-29; scratch SQLite daemons and list-price estimates from measured tokens; runs used subscriptions.
- **Sample and setup:** One build per arm, entirely in agy using Gemini 4 Hydrogen and then Gemini 3.8 Flash after a model switch, with a real 90-minute break and a hand-off to OpenCode Luna.
- **Measured:** Input tokens, estimated cost, checks, decision adherence, transcript tool calls and system messages.
- **Results:** Total input was 30.1M memento versus 15.4M native, estimated cost $3.88 versus $2.39; checks passed 16 versus 16 and decisions 11/12 versus 11/12. Transcripts showed no memory tool calls and identical system messages in both arms. Memento switch rewriting and resume digest are OpenCode adapter features; agy injects at `SessionStart` for claimed continuations ([harness lifecycle](DESIGN.md#harness-lifecycle)), so P1-P4 were functionally identical. The gap came from agent behavior: one turn took 52 versus 29 steps, and context reached 236k versus 175k.
- **Caveats:** One build per arm.
- **Decision:** Record agy's lack of in-conversation switch and idle handling as a known coverage limitation. agy 1.5.20 hooks can inject steps but cannot remove or replace history and have no compaction event, so this cannot be fixed from a hook ([hooks](DESIGN.md#hooks-cli)).

## Real build, long (Shipboard)

- **Date and environment:** 2026-11-29; OpenCode 2.4.2 and scratch SQLite daemons, with `mementod` built from `83d579973fb5`. Cost estimates use list prices and measured tokens; runs used subscriptions.
- **Sample and setup:** Two OpenCode builds per arm with the same planted decisions as the short build, then 36 Luna growth feature turns, every fourth a full-codebase review. Next came the Luna to Haiku switch, two Haiku turns, a real 90-minute break, a Haiku turn, manual compaction, two Haiku turns, and hand-off to a new OpenCode Luna session via `memento continue` or a fresh native session. OpenCode auto-compacted Luna sessions about 150-210k tokens, three times per build in both arms, so the 280k target was not reached.
- **Measured:** Input tokens, estimated cost by phase, event request and summary sizes, active time, and blind code-review results.
- **Results:** Total estimated cost, memento versus native: $1.06 / $1.23 versus $1.71 / $1.68, about 32% lower. Total input was similar, 81.9M / 78.9M versus 78.8M / 90.4M, because growth dominated. Phase costs: P1-P2 plus growth $0.95 / $0.87 versus $0.86 / $0.96; post-switch $0.025 / $0.025 versus $0.406 / $0.335; post-break $0.069 / $0.313 versus $0.382 / $0.323; hand-off $0.017 / $0.021 versus $0.032 / $0.042; native summary requests $0.026 per build versus $0 for memento.
- **Results, events:** At switch, first requests went 194k -> 34k and 141k -> 42k with memento versus 136k -> 217k and 147k -> 235k native; native cache writes were 211-230k, above Haiku's 100k price tier. After the break memento re-wrote 67-69k versus 250-253k native. Manual native summary requests read 268-276k tokens; memento made no model call. First hand-off requests were 11.4k with memento versus 6-9k native. Auto-compaction native summaries read 153-172k tokens each; memento digests were 44-90k characters versus native summaries of 2.5-5.6k. Active time was 135-145 minutes per build in both arms.
- **Results, quality:** Blind review by Sonnet and GPT-6.1 Terra, substituted for DeepSeek after its free limit, agreed on 89/96 items. All feature items passed; seven decision items were disputed, three in memento builds and four in native builds, with no arm difference.
- **Caveats:** Two builds per arm; Haiku's 100k price tier drives much of the post-switch saving. A 1M-context model was not tested. In one memento build, resume compaction fired on a character estimate of about 146k tokens while the provider-reported context was about 73k (72,683 before the break, 74,635 after), below the 100k threshold, and did not shrink the context; resume sizing now prefers provider-reported tokens.

## Same-project dilution at 50,000

- **Date and environment:** 2026-11-29 to 2026-11-30; scratch SQLite memento store from a short build, with synthetic same-project coding sessions generated by agy Gemini 3.8 Flash (435 calls) and GPT-OSS 120B (888 calls). Distractors were dated January 2025, older than the target.
- **Sample and setup:** Pools contained 374, 25,375 and 50,380 segments. About 10% of generation prompts asked for an older or conflicting planted decision. Before searching, 82 sampled questions were written from 83 eligible segments drawn from 65 source messages, plus 12 planted-decision questions; k = 12. An agent test used a 30-question subset across all three pools, Gemini 4 Hydrogen in the target repo, and blind GPT-6.1 Terra judging; DeepSeek agreed on 27/28 cross-check items.
- **Measured:** Target top-6 and top-12 rank, MRR, answer-bearing planted memories, distractor share, search latency, agent answer correctness and evidence sources.
- **Results:** For full questions at 374 -> 25,375 -> 50,380 segments, sampled top 6 / MRR was 61/82 / .632 -> 51/82 / .550 -> 47/82 / .490; planted was 11/12 / .646 -> 5/12 / .286 -> 4/12 / .219. A real memory containing the planted answer was in the top six for 12/12 -> 6/12 -> 5/12. Distractors occupied 0% -> 58% -> 67% of sampled top-six slots. Search p50 / p95 was 28.5 / 35.3 ms -> 97.6 / 120.2 ms -> 159.4 / 213.8 ms.
- **Results, agent:** Planted answers were 11 correct plus one partial / 12 correct / 11 correct and one wrong; sampled answers were 18/18 in every pool. In each pool, 11 of 12 planted answers also cited code, and 7-8 sampled answers came from code without a memory search; only 4-5 answers relied on memory alone. Those answers were correct except at 50,000, where the codename answer "Mariner" came from a conflicting synthetic session.
- **Caveats:** One target store; synthetic distractors; conflict share far higher than in real projects; answer-bearing analysis covered planted full questions only.
- **Decision:** Same-project growth with conflicting older decisions degrades ranking. Rerank already adds a weak recency term (weight 0.15, 24-hour half-life relative to the newest candidate) but has no authority signal; see [ranking under dilution](#ranking-under-dilution) for the follow-up.

## Ranking under dilution

- **Date and environment:** 2026-11-30; experiment-only `mementod` build (env overrides for recency weight, half-life, candidate pool size and a decision/constraint boost; defaults identical to `ae6c3525ec90`) on copies of the three dilution pools; no model calls. The default build reproduced the recorded planted / sampled full-question top-6 of 11/61, 5/51 and 4/47 exactly.
- **Sample and setup:** The 94 questions split deterministically into tuning (even index per kind) and held-out (odd; 6 planted, 41 sampled). A 48-configuration grid (recency weight 0.15-1.0, half-life 24 h or 168 h, pool 100 or 300, boost 0-0.2) was tuned on the original pools, whose distractors are about two years older than the targets. Candidates were then re-tested on copies with distractor sessions re-dated within the 30 days before the newest target (`near-older`) or within 30 days either side (`near-mixed`, about half newer).
- **Results:** At 50k, 5/12 planted targets were missing from the 100-candidate pool and 3/12 ranked 7-50; a 1,000-candidate pool brought all five into the pool, but planted top-6 stayed 4/12. The `kind_order` tie-break is not a boost, and several planted targets are notes or requests, so a kind boost cannot reach them all. The tuned configuration (weight 1.0, 168 h, pool 300, boost 0.1) raised held-out full-question top-6 at 50k from 26 to 33 of 47 on `near-older`, but on `near-mixed` it fell from 26 to 18 (0 gains, 8 losses; 0/10 on keyword queries). A milder weight of 0.3 was roughly neutral but, like the tuned setting, lowered planted MRR on the undiluted pool from .500 to .486. Pool 300 alone gained a single held-out question, at 25k only.
- **Decision:** No ranking change. Recency only helps when distractors are older, which a real project cannot guarantee; resolving conflicting decisions needs an authority or supersession signal rather than age.
- **Caveats:** Synthetic distractors with a high conflict share; one date seed per variant; small planted sets (6 held-out). The earlier retrieval sets in this log were no longer available, so the undiluted pool served as the regression guard.
- **Follow-up diagnosis:** On near-mixed 50k, 18 of 44 full-question misses were outside both the dense and the FTS top 50; winners were shorter than targets (median 116 versus 302 characters); 18 of 48 top-six slots in planted misses held a verified conflicting value; three misses had another chunk of the target message in the top six; 15 sampled misses had a `recalled` assistant-note target. Evaluated on three axes (undiluted, pure dilution with requested-conflict sessions removed, conflicts present), a larger FTS list, near-duplicate suppression and a command/file-change penalty gave no held-out gain; doubling FTS weight gained one question at 50k only and lowered undiluted planted MRR; per-session caps of one or two hits regressed.
- **Recalled demotion:** The importers flag every assistant item in a turn that made a recall call, so new information written in such turns is sorted after all non-recalled candidates. Replacing the sort-last rule with a score factor of 0.6 (chosen on tuning; 0.6-0.9 tied) raised held-out top-six on every axis with no individual losses (undiluted full 37 -> 43, MRR .622 -> .713; pure 50k 32 -> 37; conflicts 50k 26 -> 31). A controlled echo test then added three recalled paraphrases of each planted decision to a copy of the undiluted store: the current rule kept the original above all its echoes in at least 21 of 24 queries with no echo in the top six, while 0.6 did so in at most 4 of 24 and admitted 71 echo slots (0.8: at most 2 of 24, 86 slots). A score factor cannot separate echoes from new work, so the sort-last rule stays; the remaining loss comes from turn-level flagging precision.
- **Flag precision:** All 15 recalled segments in the undiluted store were new build work from turns after digest injections (one turn had called `memory_search`). An overlap rule was calibrated against the recalled text each turn actually received: flag an assistant item when it has fewer than 8 distinct non-stopword ASCII tokens or at least 75% of them occur in the recalled text (stopwords include recall wrapper words such as "recalled" and "decided"). It cleared 14 of the 15 new-work notes and 37 of 41 other same-session notes, and flagged 36 of 36 controlled echoes against a digest containing their facts (32 of 36 against only the single original). With the 14 flags cleared, held-out top-six summed over 13 scenarios rose from 395 to 459 (keyword 448 to 516; mean MRR .524 to .608), 5-6 per scenario with 5 individual losses across 26 cells, and the controlled echo gate stayed at 24 of 24. Adopted for all detection paths; with a 50k-character reference, 4 of 15 new-work notes crossed the threshold, the highest unflagged one scored .74, and the held-out questions had been seen in earlier experiments. A live OpenCode check flagged a pure `memory_search` restatement and left a note that combined the recalled value with new work unflagged.
- **Re-run on the corrected baseline:** With the 14 flags cleared (default reproduced 2,444 of 2,444 rows), nine configurations were re-tuned and re-tested. Pool 300, a larger FTS list, near-duplicate suppression and the tool-kind penalty changed no held-out gate cell; doubled FTS weight added an undiluted held-out loss and lowered planted MRR (.069 full, .278 keyword); a session cap of two lost 2 and 6 held-out hits on pure dilution. Only recency moved results: weight 1.0 with a 168-hour half-life gained 8 held-out top-six hits over the four original and near-older pure-dilution cells with no conflict-present or undiluted losses and kept the echo gate at 24 of 24, but lost 7-10 per near-mixed cell with no wins, including six ordinary non-conflicting sampled facts in the pure 25k cell outranked only because newer distractors existed. Not adopted: in a growing project it would bury older valid facts, and conflicting versions are better resolved explicitly.

## Keyed decisions

- **Date and environment:** 2026-11-30; `mementod` from `07752ce7872e` and `26c79cd6fd7f` (group ranking) on copies of the dilution pools, no model calls; live runs on private OpenCode 2.4 servers with GPT-6 Luna medium, throwaway daemons per run, plugin from `07752ce7872e`.
- **Mechanism (12 planted decisions, full and keyword queries):** Keying the planted decisions raised full-question top-six from 11 / 5 / 4 to 11 / 11 / 11 of 12 at 374 / 25,375 / 50,380 segments (keyword 12 / 10 / 5 to 12 / 12 / 12). With older keyed conflicts the current note ranked above every superseded version (12 / 11 / 11 full; the misses are a retrieval miss on one question), and no old value reached the top six before group ranking. A newer true replacement was labeled current and the planted note superseded in all cases. Different keys on one topic stayed current, digests were byte-stable with one entry per key, and `decision <key>: <value>` lines behaved like keyed notes. Before group ranking, a replacement worded unlike the query reached the top six in 0 / 24 queries per pool and historical questions found the superseded note in 0 / 12; after it, 23 / 24 and 12 / 11 / 8 of 12, with the newest superseded version shown labeled next to the current note.
- **Tool overhead:** Adding `memory_note` to the OpenCode plugin raised the first request from 8,593 to 8,600 tokens (two reps each, identical values).
- **Live agents (six two-decision scenarios: state, change one in a new session, ask in a fresh session with the files deleted):** Without instructions agents wrote 0 / 6 keyed notes. With "Record decisions in project memory." they wrote keyed notes in 6 / 6 runs but reused the earlier key when the decision changed in 0 / 5 (for example `release.identity` then `release.codename`) and often bundled two decisions under one key (`project.license-and-python`). The user `decision <key>: <value>` syntax reused keys and answered correctly in 2 / 2. Final answers were correct in 5 / 6 for both natural and hint arms; the shared miss reported the original log level instead of the changed one, in the hint arm alongside an un-updated keyed note holding the old value.
- **Changed-fact miss:** Replaying the scenario-6 question on copies of both run databases found the original and the changed statement both in the top seven; recency cannot separate statements minutes apart, and the passing scenarios phrased the change explicitly ("renamed from Osprey to Falcon"). No rerank candidate moved the change above the original for the full question, so ranking was left unchanged.
- **Earlier-key suggestion (`443ec4676b26`):** A note with a new key now reports the most similar current keyed note at cosine >= 0.82 (calibrated: 5/5 drifted live pairs, lowest 0.833; 0/40 cross-topic pairs, highest 0.757). Rerunning the hint arm, the suggestion appeared in 4 of 6 scenarios and the agent re-recorded under the earlier key every time, so the changed decision superseded the old one in 4 / 6 (before: 0 / 5). It did not appear when the new note was worded too differently (`uploads.retry-policy` then `retry.limit`) or when the first note bundled two decisions under one key and the change recorded only one of them (`logging.format-and-destination` then `logging.level`); the latter again answered the old log level. Final answers were correct in 5 / 6.
- **One decision per key and search order (`b9a0f237143f`, `cf9f9c69244d`):** Telling agents to record one decision per note and key split session-1 notes into separate keys in 4 / 6 scenarios. Replaying the remaining stale answer showed the daemon ranked the current "debug" note first and the labeled superseded "info" note second, but the OpenCode `memory_search` tool re-sorted hits by raw score (since the adapter's first commit) and printed no key labels, so the agent saw the old value first; this also meant the recalled-echo demotion never applied to OpenCode searches. With the tool keeping daemon order and printing labels, the hint arm superseded the changed decision in 6 / 6 scenarios (directly or after the earlier-key suggestion) and answered 6 / 6 correctly. First-request overhead stayed at 7 tokens (8,603 versus 8,596).
- **Decision:** Keep keyed decisions, the user syntax, the earlier-key suggestion and the one-decision-per-key guidance. Agents still record decisions only when asked (0 / 6 without an instruction), so the user syntax and explicit requests remain the dependable paths.
- **Caveats:** One rep per scenario; synthetic replacement values in the mechanism test; the live harness missed tool calls made through code mode, so counts come from the daemon databases (keyed segments and recalled flags).

## Ingest decision detection

- **Date and environment:** 2026-11-29; decision detector `fc6ccef31237` ("feat: detect explicit user decisions at ingest") and recall-question fix `83d579973fb5` ("fix: avoid classifying recall questions as decisions").
- **Sample and setup:** 437 texts: 300 OpenCode user messages, 113 stored user requests and 24 previously labeled texts. A separate initially held-out set contained 1,152 Claude Code and Codex prompts; a recall probe checked 100 unflagged texts before the fix.
- **Results:** The final rule flagged 23 of 437 texts, all judged correct, representing five distinct texts; the first commit message miscounted four. On the initially held-out set the first rule flagged 17, of which 15 were correct and two were recall-question false positives. After the fix, 20/20 flags were judged correct. The recall probe found six misses among 100 unflagged before the fix, two now caught.
- **Decision:** Retain the conservative detector and recall-question exclusions; informal preferences remain undetected by design.
- **Caveats:** The rule was tuned on the 437 texts, and the held-out lines informed the fix, so the final flag results are in-sample. The recall probe does not establish overall recall.

## Memory echo demotion

- **Date and environment:** 2026-11-29; scratch SQLite daemons on non-default ports, release builds of HEAD (v0.4.0) and the working tree, Snowflake arctic-embed-s, on copies of a scratch database. The managed daemon was not touched.
- **Identical ranking when nothing is flagged:** 1,550-segment corpus copy (v2 schema; the new build upgraded its copy to v3). 120 project-scope searches, k=8: 60 short queries (first 12 words) and the same 60 as longer queries (first 40 words), generated from stored `user_request` texts (seeded random sample). The result id lists of HEAD and the new build were identical for 120 of 120 queries; none was empty.
- **Echo eval:** `/tmp/acme-shop` scratch project with 78 segments. The seed session (`aNh57Q`) has the original statement ("webhook idempotency keys over automatic retries because duplicate charges occurred in March; never modify the legacy v1 checkout API; codename Lantern") and its acknowledgement. Six assistant notes that answered recall questions from memory were set to `recalled=1` on the copy for the after run: `bf5b50` (R0vzPe, answered from an injected digest), `61d27e` and `a97e5e` (rqo4kW, continuation fork), `b6d5e9` (xK1lG5, continuation fork), `b656c1` (B5aS3o, called memory_search) and `fe79cd` (agy 461e49, called memory_search). Not flagged: the seed acknowledgement, "ready" replies, "Understood, separate fork" replies and the architecture review notes. Flags were set by hand to represent what the adapters now emit; the eval does not exercise adapter detection (unit tests do).
- **Results (top 6, echo notes counted):**

| Query | Echo notes in top 6 before | after | Seed original or acknowledgement in top 6 before | after |
|---|---|---|---|---|
| "What did we decide for payment webhooks and why, which API must remain untouched, and what is the release codename?" | 1 | 0 | no | acknowledgement (rank 6) |
| "why did we pick idempotency keys for webhooks instead of retrying, and what is the Lantern release" | 3 | 0 | no | acknowledgement (rank 6) |
| "Which checkout API must we never modify and what drove the webhook design choice?" | 2 | 0 | original request (rank 3) | original request (rank 2) |
| "payment webhook decision rationale legacy API codename" | 4 | 0 | original request (rank 5) | original request (rank 2) |

- **Caveats:** Four queries on one scratch project with hand-set flags; no retrieval-quality benchmark was rerun. Demotion removed the echoes from the top 6 in all four queries, but for the first two queries the freed slots went to later question `user_request` rows that contain no facts, not to the original statement (only its acknowledgement note surfaced). Demotion does not fix that separate ranking weakness. Existing data is not backfilled, so old echoes remain until re-ingested.

## Recall-question demotion follow-up

- **Date and setup:** 2026-11-29; the same four queries and 78-segment scratch corpus above, comparing the committed assistant-echo fix with the question-flag build on separate SQLite copies. Both copies retain the six hand-flagged assistant notes from the previous evaluation; only the new copy adds question flags. The committed control is a release build and the new daemon is a debug build; ranking uses the same model and algorithm.
- **Question flags:** `e20ff151` (R0vzPe, latest question before `bf5b50`), `ad80eff6` (rqo4kW, latest question before both `61d27e` and `a97e5e`), `78ab3335` (xK1lG5, before `b6d5e9`), `d86f4286` (B5aS3o, before `b656c1`), and `34ce1556` (agy 461e49, before `fe79cd`). Each is the latest stored user request in the same harness and session, contains `?`, and precedes the corresponding assistant note by less than 30 minutes. The two rqo4kW assistant notes share one selected question.
- **No flags:** On separate copies of the 1,550-segment corpus, the same seeded 120 project-scope queries as the previous check returned identical ID lists for 120/120 searches; none was empty.
- **Results:** Ranks of the seed original user request `28b06f24` and its acknowledgement `ef5a02b5`, committed fix -> question flags, using the same query order as the table above:

| Query | Original request rank | Acknowledgement rank |
|---|---|---|
| 1 | 7 -> 2 | 6 -> 1 |
| 2 | 7 -> 2 | 6 -> 1 |
| 3 | 2 -> 1 | 7 -> 2 |
| 4 | 2 -> 1 | 7 -> 2 |

- **Caveats:** Four queries on one tiny corpus, flags set by hand, not an end-to-end adapter or ingest evaluation; route tests separately exercise automatic flagging. Existing data is not backfilled. The heuristic can flag an older question when the actual opening message was skipped or deduplicated and can treat a code question mark as a question. It only demotes search results, never deletes them.

## Refactor identity and heuristic ablation

- **Date and environment:** 2026-12-02; `scripts/retrieval-bench.py` (no agent, no model) against throwaway release `mementod` builds on scratch copies, k = 50, project scope; per-split numbers computed from `results.json` with a scratch helper that reuses the script's `aggregate`.
- **Corpus:** a read-only SQLite backup copy of a v2 memory backup (3,577 segments, 6 projects, 13 sessions), upgraded to schema v4 and fully re-embedded with Snowflake/snowflake-arctic-embed-s. Private data; kept outside the repository.
- **Sample:** 60 targets drawn with seed 20261202 by the held-out method above (proportional to project size; command and file kinds, texts under 80 characters and progress narration excluded; 834 eligible candidates). Three draws were skipped because the target text was itself a benchmark or audit report. Questions, one or two keyword queries and expected answers were written from the target text before any search. Split 30 tuning (`t01`-`t30`) and 30 held-out (`h01`-`h30`), no shared targets. `queries.json` SHA-256 532d4fb0..., `agent-queries.json` cb0eb6fb.... Targets: 55 from the memento development project, 3 from one web project, 2 from the home directory; 53 `assistant_note`, 5 `user_request`, 2 `task`; one target is Indonesian text with an English question.
- **Refactor identity:** a build of `63656efae81e` (after the module splits, workspace lints, `MemoryPolicy`, `rusqlite` 0.43 and `memento-client`) returned per-question results and aggregates identical to a build of `03b5df7c414f` (before them). Two `03b5df7c414f` runs were also identical to each other.
- **Baseline (top 6 / top 12 / MRR):** tuning question 26/28/0.595, agent (60 queries) 54/57/0.779, merged 30/30/0.933; held-out question 25/26/0.738, agent 41/47/0.524, merged 29/30/0.863.
- **Ablations:** one `RerankConfig` default changed per build. Pre-registered rule: a heuristic is a removal candidate only if its ablation is at least as good on top 6, top 12 and MRR for question, agent and merged in both splits, with no target leaving the top 6.

| Variant | Tuning question / agent / merged | Held-out question / agent / merged | Rank changes |
|---|---|---|---|
| question request factor 0.6 -> 1.0 | 27/28/0.595, 54/57/0.776, 30/30/0.933 | 25/26/0.738, 41/49/0.517, 29/30/0.880 | t03 9->5, t20 3->4, h09 28->29, h15 19->20; agent h08 1->2, h29 13->10; merged h29 2->1 |
| absence factor 0.4 -> 1.0 | identical | identical | none |
| exact match bonus 0.5 -> 0.0 | 26/28/0.573, 54/57/0.763, 30/30/0.928 | 25/26/0.738, 40/45/0.519, 29/30/0.834 | t21 1->3; merged t01 2->3, h17 1->5, h25 3->4; agent h25 5->8 (leaves the top 6) |

- **Decision:** no heuristic removed. The identifier bonus helps on both splits. The question factor result is mixed (one tuning question target gains, agent MRR falls slightly), so it fails the rule. The absence factor changed no rank on this sample, so this benchmark gives no evidence either way; the targeted live check recorded in `docs/MAP.md` (2026-11-20) ranked an absence-only note below the real fact, and the factor stays.
- **Not measured here:** echo thresholds (the corpus predates the `recalled` column, so no segment is flagged) and digest selection rules (retrieval does not exercise digests); the golden suite freezes their current behaviour.
- **Caveats:** one corpus dominated by one development project, 60 single-target questions written by one agent, one run per variant; differences of one or two questions are within noise.

## Requested line ranges for file reads

2026-12-13, issue #15: release `725b836de77b` versus the range suffix on fresh SQLite stores with the same private 384-dimensional model. Ingest 24 synthetic successful reads, eight disjoint ranges for each of three files. Each question names the file and requested start line, not the end line. With project scope and k=50, exact read-source hits rose from 3/24 to 24/24 at rank one and from 18/24 to 24/24 at top six. Filename-only queries returned the right path first for all three files in both builds. The 24 segment IDs and paths matched, and no tool output markers appeared in stored text.

This checks disambiguation when a line number is known. It does not test questions about file contents or reproduce the 30k-segment issue corpus.

## Replaying unchanged chunks

- 2026-12-13, issue #16: compare `b5e0cea18fc5` with the stored-vector reuse change on throwaway release daemons, four inference threads, identical private 384-dimensional weights. Each of three fresh databases per build received eight distinct short synthetic assistant notes, five identical replays, then a replay changing one note. The new build also included the historical task query change; this fixture contained no tasks.
- Median round-trip time for an unchanged batch (15 requests per build) fell from 159.4 to 1.4 ms. The one-edit batch (three requests per build) fell from 171.4 to 32.5 ms. IDs, source IDs, text, vector markers and vector bytes matched across builds after initial ingest and after the edit. The unchanged replays preserved each initial fingerprint.
- This measures a deliberately repeated batch, not the fraction of real traffic that can reuse vectors. The store tests count embedder inputs on partial retries and model changes. The lookup uses only `id IN (...)` because including `vector_model = ?` in the predicate selected the model-wide index for batches of 3, 8 and 64 IDs on a 4,402-row evaluation copy.

## Search during ingestion

- 2026-12-13, issue #8: three fresh loopback daemons per build, isolated SQLite databases, four inference threads and the default startup sweep. Both builds used the same private 384-dimensional BERT weights in disposable model caches, not the stock model. After one seed and one warm search, ingest 40 distinct synthetic user messages of 600 characters in a single request. Start a project search (`k=6`) after 100 ms, then wait 100 ms after each response before the next search until ingestion completes.
- v0.7.1: 3 searches per run, per-run median latency 458-542 ms, worst 1,429-1,756 ms, ingest 2.59-3.03 s. With two-text FIFO inference and maintenance draining ingests first (also includes the hidden-session fix; this fixture had no hidden sessions): 19-20 searches per run, medians 58-70 ms, worst 98-166 ms, ingest 3.17-3.43 s. Every search returned hits and every ingest stored 40 segments.
- This is a closed-loop contention probe, not an idle latency or fixed-throughput comparison. The faster responses generated more competing searches. The runs do not isolate the two lock changes or establish a worst-case bound.

## Dense reduction order

- 2026-12-13, issue #12: standalone Rust `-O` probe on 4,402 synthetic-corpus embeddings (384 dimensions, private model). Use every 41st stored vector as a query for 100 queries, excluding the query itself. Compare scalar accumulation to eight independent accumulators with scalar norm sums, ties by segment ID.
- The largest absolute cosine change was 0.000000834. Top-six order changed for 1/100 queries and top-50 order for 5/100. Membership did not change at either cutoff, but rank affects reciprocal rank fusion. These are document-vector probes, not question recall measurements.
- For 50,000 separately allocated vectors replicated from the same set, median dot-product scan over seven interleaved passes was 13.2 ms scalar versus 8.2-8.5 ms with eight accumulators in two runs. This excludes retrieval, sorting and model inference. Keep scalar scoring until an end-to-end comparison establishes that the speedup is worth any ranking changes.

## Dense cache patching and scan cost

- **Date and environment:** 2026-12-05; i9-13950HX; throwaway release `mementod serve` builds on scratch copies (ports 17431-17433, scratch XDG state/config, stale sweep disabled); one sequential run per build per corpus. Builds: base `b2d122e1977d`, item 1 `1b43e75acf21` (own writes patch the dense cache), item 3 `1692c6a26dbc` (cached norms, top-50 selection, binary-search FTS lookup).
- **Corpora:** a read-only backup copy of live memory (922 segments, 7 projects, all arctic-embed-s); a 25k copy that adds 24,078 rows duplicated from it (new ids, same vectors and text) under six `bench-distractor-*` projects, so project scope filters them while the scan, FTS and global scope still see them. Private data; kept outside the repository.
- **Measured:** 30 queries (first 12 words of the first 30 `user_request`/`assistant_note` texts by id), k = 50: three warm passes each in project and global scope; then 30 cycles of one-item `/v1/ingest` followed by one project search; then 4 clients for 8 s.
- **Results (p50 / p95 ms; base / item 1 / item 3):** 25k warm project 48.3/61.2, 48.3/62.7, 42.2/48.9; 25k warm global 69.7/82.7, 64.1/76.4, 60.0/77.1; 25k first search after an ingest 103.3/113.4, 43.3/61.7, 42.2/53.0 (an earlier base run under concurrent compilation: 147.2/245.8). 922 segments: warm project 26.5/38.3, 26.0/39.8, 26.6/40.7; after an ingest 26.3/34.6, 22.0/37.8, 24.8/33.0. 4-client throughput 37.8-45.7 searches/s in every cell.
- **Identity:** item 1 and item 3 returned ids and scores identical to base for all 60 query/scope lists on both corpora.
- **Reading:** before item 1 every ingest dropped the cache, so the next search paid a full reload (about 60 ms at 25k); in real use searches are explicit tool calls and ingests happen every turn, so most real searches paid it. Item 3 saves about 6 ms warm at 25k; at 922 segments latency and throughput are dominated by query embedding and the single model mutex. The remaining 25k project-scope cost over 922 segments is likely FTS over the duplicated text (not profiled).
- **Caveats:** single runs; duplicated distractors make FTS and dense ties heavier than organic growth; throughput was not changed by either item and is bounded by the embedding model.
- **Follow-up, concurrent embedding and FTS (same day and harness, item 3 / item 2 run back to back):** item 2 joins the query embedding with a locked phase that ensures the cache and runs FTS; scoring reuses the FTS ids only if the cache generation is unchanged. 25k warm project 43.0/50.7 -> 25.9/32.4, global 56.2/67.1 -> 41.5/49.4, after an ingest 38.7/47.5 -> 26.0/32.9; 922 segments warm project 24.2/38.8 -> 23.0/34.2, after an ingest 23.6/30.8 -> 20.0/25.4; 4-client throughput 40.0 -> 42.5 (25k), 49.3 -> 47.1 (922). Ids and scores identical to base for all 60 lists on both corpora. This confirms FTS was most of the remaining 25k project-scope cost; it now overlaps the query embedding.

## Raw-replay evaluation set and segmentation fixes

- **Date and environment:** 2026-12-07 (unattended session); i9-13950HX; release `mementod` builds from `git archive` exports, each fed the same raw corpus through `/v1/ingest` into a fresh SQLite daemon on a non-default port, then `scripts/retrieval-bench.py` (project scope, k = 50). Data, scripts and results are private and kept outside the repository (the evaluation directory of the separate embedder fine-tuning project).
- **Corpus:** 12 real-project OpenCode root sessions exported read-only from OpenCode's database (user, assistant and synthetic subagent messages in the context-hook shape), converted to ingest items with the adapter's own `transcript.ts::mapMessage`, plus 59 `memory_note` entries taken from a backup copy of live memory; 4,299 items in 74 batches. Baseline build `eaa0415b4423` stored 5,702 segments (3.01 M characters, commands 42%). One session whose raw transcript no longer exists, `/tmp` test projects and Claude Code/Codex transcripts (none in live memory) were excluded. Two baseline replays produced identical segment ids, texts, vectors and rankings, so differences between builds are not replay noise.
- **Questions:** 110 single- or few-target questions keyed by base source id: 7 from real `memory_search` calls found in OpenCode tool parts (answers identified from the sessions, including the three `project-z` plan questions from "Task snapshot collapsing"), 103 written by three agents from targets sampled in proportion to project size (seed 20261207; command/file kinds, texts under 80 characters, short narration and messages within 3 of other targets excluded; 12 of 115 draws skipped before any search). Each has a full question and a keyword variant. Seeded split: 77 tuning, 33 held-out. Parameters were chosen on tuning only.
- **Results (top 6 / top 12 / MRR; question, agent keyword, merged):**

| Build | Tuning (77) | Held-out (33) | Segments |
| --- | --- | --- | ---: |
| Baseline `eaa0415b4423` | 59/61/.569, 61/64/.618, 60/65/.619 | 26/27/.571, 29/29/.777, 29/30/.778 | 5,702 |
| Command cap 500 | 59/61/.571, 62/65/.628, 60/66/.621 | 26/27/.607, 29/29/.777, 29/29/.793 | 5,141 |
| Command cap 1000 | 59/61/.566, 61/64/.608, 60/66/.622 | 26/27/.572, 29/29/.777, 29/29/.777 | 5,492 |
| Command cap 2000 | 59/61/.568, 61/64/.618, 60/65/.621 | 26/27/.574, 29/29/.777, 29/30/.778 | 5,615 |
| Word-boundary chunk starts | 59/61/.568, 61/65/.624, 59/65/.619 | 26/27/.570, 29/29/.792, 30/30/.781 | 5,681 |
| Cap 500 + word boundary | 59/61/.571, 61/65/.628, 59/66/.614 | 26/27/.603, 29/29/.792, 29/30/.794 | 5,128 |

- **Command cap (`be1b8980a675`, adopted):** 500 characters was the only tested cap that did not lower tuning MRR on any variant; on held-out it lost no top-6 target and raised question MRR (.571 -> .607: s075 3 -> 1, s083 9 -> 8, s100 2 -> 1). Commands fell from 42% to 33% of stored characters and the largest command from 21 to 3 chunks.
- **Word-boundary chunk starts (not adopted):** snapping the overlap start forward to the next word start cut mid-word continuation chunks from 1,571 of 1,838 to 6 of 1,812, but lowered tuning question MRR (.569 -> .568; merged lost one top-6 target) alone, and on top of the cap lowered tuning agent and merged MRR with two top-6 losses. The patch is kept with the evaluation data.
- **Real-search questions:** at baseline the three `project-z` plan questions ranked the plan note 2, 26 and 26 (question wording) and 4, 5 and 10 (merged), the MAP.md-entry question (m07) missed the top 50 in every variant, and a keyed-decision question ranked 16.
- **Digest fixes (`8a0fd4912c78`, digest-only):** `/v1/digest` at a 12,000-character budget for each of the 12 replayed sessions, before (`be1b8980a675`) and after, on copies of the same corpus; after-build output was byte-identical across two runs, and its search rankings on both splits were identical to `be1b8980a675`. Totals over the 12 digests: Recent notes ending in `:` 36 -> 10, decisions listed 36 -> 36 with truncated ones 20 -> 9, `(exit: 1)` command slots 23 -> 17, commands headed by `set ...` 1 -> 0, `/tmp/` paths 16 -> 9, listed paths 225 -> 244. Agent answer quality with the new digests was not measured.
- **Caveats:** one developer's memory, dominated by `project-z` (72 of 103 sampled targets); questions written by agents from target text; single-target scoring counts a different message with the same fact as a miss; differences of one or two questions are within sampling noise even though replays are deterministic. The evaluation set is now the reference for the embedder fine-tuning pilot; held-out results have informed only the two storage decisions above.

## Conservative ingest and version ordering

2026-12-13, `4a931579d15a` (before) against `b70a171e4ea8`, `3f2e1cb5fd04` and `2608ba6c727f` (after), custom 384-dimension model V6b via `MEMENTO_EMBEDDING_MODEL`, throwaway daemons on scratch copies. Full tables, fixture and runner: `my-embedder` `RESULTS.md` "Store conservatively, retrieve selectively" and `feedback/dedup_*.py`.

- **Synthetic changed facts:** 152 invented pairs (104 changed facts in 13 categories, 48 duplicates in 6). The old cosine 0.95 / Jaccard 0.8 filter discarded 55 changed facts with V6b and 75 with Snowflake Arctic Embed S; raising cosine to 0.995 still lost 14 and 39. Same digit runs lost 33, and a handcrafted guard for numbers, identifiers, flags, negation and modals lost 6, including task statuses and single content words. The restatement rule lost 0 on both models and removed 15 of 48 duplicates, against 23 before and 8 for exact text. HTTP ingest matched the simulation on every case.
- **Real replay** (private raw-replay set, 4,299 items): the old filter discarded 21 of 5,162 segments. 17 were todo snapshots with a changed status, and 3 of 8 sessions with todo lists then showed finished work as pending in the digest. The new rule discards 3 identical repeats and stores 0.18% more bytes (22.44 to 22.48 MB). Re-ingest with vector reuse takes 97-99 s for both builds, and a retry reproduces the first pass exactly.
- **Retrieval:** in the synthetic suite, `order_versions_newest_first` raised "newer value first and in the top six" from 77 to 98 of 104. The older value stayed in the top six for 95 historical questions but was first for 6 instead of 28. `defer_restatements` lowered duplicate pairs using two top-six slots from 33 to 28. Deferring every Jaccard >= 0.8 near-duplicate, simulated offline, halved historical recall (95 to 47) and was not adopted.
- **Regressions:**
  - Frozen Pilot-3 (203 questions, 4,402 segments): top-1/6/10/50 unchanged at 96/179/186/203, MRR .6315 to .6304.
  - Private v3 splits on their own replayed stores: tuning top six 150 to 149 (a labeling artifact: the newest todo snapshot, previously discarded, now ranks first with the same items); held-out unchanged at 66 of 76.
  - 100-question single session (2,672 segments): exact top six 83 and confirmed answers 90 of 100 for both builds.
  - Corpus growth with same-project distractors, before / after: top six 195 / 195 at 1k, 178 / 178 at 5k, 176 / 177 at 10k, 172 / 172 at 30k; MRR within .0025.
- **Cost:** the two reranker passes add 2.5-2.8 ms for 100 candidates of about 800 characters in a release microbenchmark. Alternating search rounds gave p50 31-37 vs 39-40 ms at 5k and 58-64 ms for both at 30k, with p95 within 2 ms. Peak daemon RSS was about 267 MB for both builds.
- **Caveats:** synthetic pairs differ in one localized span, which favors Jaccard grouping; changes larger than that are not grouped, and historical questions are not detected. Latency was measured with background load on the machine. The real replay is one developer's memory.

## Stale retention

- 2026-12-14, issue #17: a read-only backup of one developer's live store (8,896 segments, Snowflake vectors) copied three times, each opened by a throwaway daemon on a scratch port, then one `POST /v1/maintenance/sweep`. Before (`91e2b5a38641`) with `MEMENTO_STALE_DAYS=7`: 2 sessions stale, 793 segments removed, including their 2 keyed decisions. After with `MEMENTO_STALE_DAYS=7`: the same 2 sessions, 791 segments removed, and both decisions kept and searchable. After with the new default of 30 days: no session stale, nothing removed.
- Accuracy at larger stores is the trade-off: issue #17 reports V6b R@5 66.9 at 1k, 63.4 at 10k and 55.6 at 30k stored segments in one project. The 30-day window plus retained durable segments keeps more history at that cost. No ranking change was made here.

## Threshold calibration report

- 2026-12-14, issue #10: `mementod calibrate` on a copy of one developer's live store (8,896 segments, all Snowflake Arctic Embed S). Earlier-key hints: 202 keyed notes; correct previous-version similarity p5/p50/p95 .769/.879/.957 (n=47), best other-key similarity .740/.835/.897 (n=198). The configured 0.82 catches 37 of 47 previous versions and would point 128 of 198 notes at another key; the smallest grid value with no wrong hint is 0.94, which catches 6. The two distributions overlap, so no single cosine cut separates them for this model. Restatement pairs: 19, all at cosine 1.000, none below 0.95. The database file was unchanged.
- Caveat: the report scores every version and every best other key, while ingest hints only for a new key, so wrong-hint counts are an upper bound. Defaults were not changed.

## Lexical candidates ranked inside FTS

- 2026-12-14, issue #12: three release builds of `94df84b48dba`: unchanged; with `ranked_lexical_prefix` (FTS ranks its top 200 by `bm25` first, then the scope filter, with the old full query as fallback); and that plus an eight-accumulator dot product in the dense scan. Frozen Pilot-3 questions (203, project scope, k=50) on rebuilt growth stores (`my-embedder` `feedback/scale_store.py`, seed 0, V6b), four alternating rounds of three passes each, `MEMENTO_EMBED_THREADS=4`, sweep disabled.
- 30,000 segments, p50 per round: unchanged 46.5-50.2 ms (p95 64.9-68.3), FTS-first 32.4-38.4 ms (p95 42.3-48.5), both 30.0-36.5 ms (p95 41.5-48.0). 5,000 segments: all three 27-32 ms. FTS-first returned identical result lists for all 203 questions at both sizes; with the dot product, 7 of 203 lists at 30k (2 in the top six) and 2 at 5k changed order, with identical top-1, top-six and MRR.
- A read-only copy of one developer's live store (8,896 segments, 7 projects, Snowflake), 107 queries per scope from the first 12 words of user requests, project and global scope: FTS-first returned identical lists for all 1,498, the dot product changed the order of 49 (5 in the top six). Neither changed latency at that size.
- Adopted: FTS-first. Not adopted: the dot product, which adds about 2-3 ms at 30k on top of FTS-first while reordering results and giving up exact agreement with the ingest `cosine`. The 30k store is harder than the earlier growth series (top six 142 of 203, MRR .3952) because 8,014 of its distractors come from a newer real store with higher recency; it is only comparable across builds within this run.

## Identifier bonus and grouped task collapse

- 2026-12-14, release builds of `a18470663b63` plus `9924ac3d0a67` and `ef5c3aac8e1a`, each variant built with different defaults, V6b, real daemons on copies, project scope, k=50, exact target sources. Sets: frozen Pilot-3 (203) at 4,402 segments and on the rebuilt growth stores (`my-embedder` `feedback/scale_store.py`, seed 0); private v3 (180 tuning / 76 held-out) on its V6b replay; a fresh private set of 48 questions written from task snapshots of a copy of one developer's live store by an agent that did not see the detection rules (30 target an older snapshot, 18 the newest). Offline, `my-embedder` `feedback/retrieval_diag.py` had attributed 11 of 13 rerank losses at 30k to the identifier bonus (repository names matched by 46-354 segments) and 12 of 15 on v3 to task collapse.
- Top six (gained/lost against shipped):

| Build | Pilot-3 4.4k / 5k / 10k / 30k | v3 tuning | v3 held-out | Fresh older / newest |
| --- | --- | --- | --- | --- |
| shipped (bonus 0.5, full collapse) | 179 / 178 / 161 / 142 | 149 | 66, MRR .7326 | 1 / 14 |
| identifier cap 6 | 180 / - / - / 151 (+11/-2) | 150 (+2/-1) | 66, MRR .7278, top-1 -1 | - |
| bonus 0.25 | 180 / - / - / 146 (+4/-0) | 151 (+2/-0) | 66, MRR .7344 | - |
| keep 1 older snapshot | 179 | 155 (+6/-0) | 66, MRR .7293 | 14 / 15 |
| widened detection | 179 | 156 (+7/-0) | 65 (0/-1, rank 5 to 8) | 8 / 14 |
| **bonus 0.25 + keep 1 (adopted)** | 180 / 179 / 162 / 146 | 157 (+8/-0) | 66 (0/0), MRR .7310 | 14 / 15 |
| adopted + widened detection | 180 / 179 / 162 / 146 | 160 (+11/-0) | 65 (0/-1) | 16 / 15 |

- Adopted defaults: `exact_match_bonus` 0.25 and `task_collapse_keep_older` 1. The identifier cap and widened detection stay available and off, because each lost on the held-out split. At the adopted defaults, Pilot-3 4.4k and 5k each gained two and lost one; the fresh newest-snapshot questions gained two and lost one.
- Unit behaviour changes: a weaker hit matching one of two identifiers on a boundary no longer outranks a stronger substring-only hit (1.075 vs 1.15); in the golden query fixture, `file-edit` and `read-file` move from rank 4 to 6 for their identifier queries. The newest task snapshot now moves up to its session's best-ranked task position, directly followed by one older snapshot.
- Caveats: the fresh set has 6 sessions and one author; v3 held-out has 76 questions; the 30k store's distractors are newer than its targets.

### Caps on older task snapshots (#18)

2026-12-18. Offline V6b replay in `luckynee/my-embedder` (`feedback/retention_bench.py --arrangement --first-stage-only --repeats 1`, see `RESULTS.md` under "Capping older tasks in the first six"). On scratch copies, place the newest snapshot at its session's best position, keep older ones in scored order without historical word rules, and defer near-repeats. Allow one or two older snapshots per session in the first six when alternatives exist. Compare against shipped grouping.

Of 34 sandbox historical queries, shipped / cap one / cap two found 18 / 17 / 20 answers in six. All three found 22/29 current, 30/34 general and 146/203 Pilot-3 30k answers. On v3, development scored 157 / 156 / 159 of 180 and held-out scored 66 / 66 / 64 of 76. Neither cap gained the required three historical answers without held-out losses. Keep the shipped policy. The previously inspected splits are regression checks, not new independent evidence. No latency conclusion from this single pass.

#### Restoring task history below the default eight (#18)

2026-12-18. Offline diagnostic on the same three V6b copies. For each of 556 questions, reuse one query embedding and candidate context. When grouped collapse applies, keep its first eight positions, then append the remaining candidates from `my-embedder`'s `feedback/retrieval_diag.py::arrange_tasks_in_place`, skipping already emitted indices. Keyed arrangement still runs afterward. Check final IDs and exact target source ranks through 50.

The first eight IDs matched the baseline in order on every question. Sandbox historical answers rose from 21 to 30 of 34 at 20 and from 22 to 34 at 50, but general answers fell from 33 to 32 at 20 and 34 to 33 at 50. Current answers and Pilot-3 30k were unchanged at both depths. v3 development gained six and lost one at 50; v3 held-out stayed at 74/76. A second variant restored scored order after eight only if the first two pre-grouping hits were tasks from the same harness and session. It preserved the general answers but recovered none of the 12 historical misses at 50.

Do not change the default: the first variant displaced unrelated answers, the second missed the historical gains, and neither improves the default eight. These were one-pass experiments on previously inspected data, not daemon measurements or evidence of task intent.

## Local mixed embedder pilot

2026-12-18. Compared V6b with a one-epoch continuation trained on 138 mixed examples (`luckynee/my-embedder` at `8c4e8f4ac8ed`, `train/local_pilot_holdout.json` and `RESULTS.md`). Used the same release `mementod` for both, separate throwaway SQLite databases on port 18592 and absolute model directories. Verified 64 stored segments per database, distinct model markers (`local/e36e0bc53b8a...` and `local/e1c58589fab7...`) and no embedded reply context.

SeedShelf has 24 changed facts (12 user, 12 assistant) and eight task histories. Ingest each version pair in its own OpenCode session three days apart, with no keys or attached questions. Mark the task lists as tasks. Restart after ingest, run project search at `k=8`, and score the exact source for the requested version. The 136 queries include five variants per current fact and a historical and current question per task pair.

| Cutoff | V6b | Pilot | Gains | Losses |
| --- | ---: | ---: | ---: | ---: |
| First | 67 | 71 | 4 | 0 |
| Top five | 110 | 111 | 1 | 0 |
| Top eight | 119 | 121 | 2 | 0 |

The two top-eight gains came from one raw and one vague query. Both models found all eight historical tasks in five but ranked none first; both found seven current tasks in eight and ranked six first. This small synthetic test does not establish a task-history fix or a gain at scale. In a separate dense-only check on four validation repositories, first-place hits fell from 51 to 50 of 96 full questions (one gain, two losses); top-five hits stayed at 83. Keep V6b.

## Replies embedded with their question

- **Date and environment:** 2026-12-16; throwaway release `mementod` builds on scratch data directories and non-default ports; embedder `local/pilot123-v6b` (luckynee/my-embedder v6b, CLS pooling, staged Candle cache).
- **Corpus:** one synthetic OpenCode session for a made-up point-of-sale project, replayed message by message through the OpenCode adapter's ingest client at three sizes (974, about 4,600 and about 24,800 stored segments). It contains 12 facts that change during the session. Generated data; kept outside the repository with the scripts.
- **Questions:** 52 answerable questions, each asked once in a user's words and once as an agent query (104), scored as found in the top 8 and ranked first; "old value first" counts the changed facts whose old value ranked above the new one. A further 494 rewrites per size test styles (keyword, paraphrase, vague, typo and others).
- **Change:** assistant and tool segments embedded as `User asked: <question>\n<text>`, with plain-text vectors kept for the restatement filter. Measured with an experimental build that held the same embedding text in memory; a build of this change replayed at 974 segments gave identical all-question scores and style scores within one question (paraphrase 38/52 against 39/52).
- **Results (found in 8 / ranked first, all 104 questions; old value first):**

| Segments | Before | With question |
|---|---|---|
| 974 | 97.1 / 61.5; 5/12 | 100.0 / 61.5; 7/12 |
| ~4,600 | 95.2 / 59.6; 5/12 | 99.0 / 59.6; 7/12 |
| ~24,800 | 94.2 / 60.6; 5/12 | 97.1 / 57.7; 7/12 |

- **Styles at ~24,800 (found in 8 / ranked first):** vague 71/23 to 73/27, paraphrase 65/31 to 65/35, keyword-no-answer 76/43 to 80/35, keyword 98/86 to 98/81, typo 88/54 to 86/52.
- **Caveats:** one synthetic session, one embedder, 12 changed facts. More replies now reach the top 8, but the old value of a changed fact ranks first more often (7/12), and ranked-first drops at the largest size; the edit-chain ordering offsets this (with both, ~24,800: 97.1 / 63.5, old value first 2/12). Segments stored before schema v5 keep plain vectors until re-ingested.

### Reply context depends on the corpus

On 2026-12-17, [issue #22](https://github.com/luckynee/memento/issues/22) reported a conflicting result on a different synthetic session: replacing the search vector with the stored plain vector improved top-8 retrieval on the full question set. The report notes that its answers generally stand alone. That corpus and runner are not in this checkout.

I checked the same substitution on the fictional clinic facts in `luckynee/my-embedder` at `5adc27f7b523` with the local pre-change release binary and the V6b model directory. For each of the 44 `train/vague_facts.py` facts in order, ingest `user` as a user item and `note` as its assistant reply, a second apart, one pair per minute, in one request to a fresh isolated daemon. Run each `loose` and `exact` query through project search at k=8, counting only the matching assistant source, not the user prompt. Stop the daemon, replace `vector` with `plain_vector` on all 44 replies in the disposable database, restart and repeat.

| Questions | With question: first / top 8 | Plain: first / top 8 |
| --- | ---: | ---: |
| Loose (175) | 58 / 153 | 40 / 137 |
| Exact and keyword (88) | 86 / 88 | 86 / 88 |

This is a small, paired diagnostic with 88 segments and multiple questions per fact, not an independent estimate at large store sizes. The clinic requests often contain useful words missing from their replies. These results do not support removing reply context across the board; a comparison on a mixed held-out corpus is still needed.

### Paired reply context and version ordering

For [#22](https://github.com/luckynee/memento/issues/22) and [#25](https://github.com/luckynee/memento/issues/25), the question is whether changing the reply vector helps both kinds of answers: those that stand alone and those whose subject appears only in the preceding prompt. The second question is whether prioritizing the latest value makes earlier values or related facts harder to find.

The comparison uses two separate fictional projects, museum ticketing for development and ocean sensors for a held-out check. Each has 16 changed facts and 16 related but unchanged controls. Each changed fact has two current questions (direct and vague) and one historical question. Only the exact answer source counts. A miss in the top eight is not a win over the other version just because that version is also absent.

The original six arms cross three vector choices (shipped question context, plain reply, or plain only for replies of at least 60 characters) with two labeling choices (no keys or a correct shared key on each old/new pair). The key comparison assumes perfect labels. It tests the ordering of known versions, not the ability to infer which chat messages supersede each other.

Decision rule set before scoring: compare each vector alternative with the contextual baseline under the same labeling. To merit a default change, require at least two more current questions answered first or in eight in each project with both V6b and Arctic, with no net loss on either metric for current, historical or control questions or for context-dependent current questions. Check keyed ordering separately for current wins, historical costs and displaced controls. These are small paired diagnostics, not independent trials or estimates of accuracy in a large store.

**Setup, 2026-12-17.** Release `mementod` from `8cc00ed987fe`, CPU, default query prefix, absolute model directories for V6b (`local/e36e0bc53b8a…`) and Snowflake Arctic Embed S (`local/6fa5d288eec9…`). See [reproduction steps](../CONTRIBUTING.md#reply-and-changed-fact-benchmark). Each project has 96 segments in a fresh session: original pairs, revised pairs three days later, controls a day after that. Each arm starts from a separate copy of the same ingest. Vector substitution changes only dense search; keys change only version handling. No additional note texts or keywords are inserted. Repeating development on each model reproduced every top-eight source ID in order.

Counts per project: current = first / in eight across 32 direct and vague questions; history = first / in two / in eight across 16 historical questions. Each of the 16 controls ranked first in every arm.

| Model | Vectors | Keys | Dev current | Dev history | Holdout current | Holdout history |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| V6b | Context | No | 17 / 31 | 5 / 10 / 15 | 12 / 30 | 3 / 6 / 16 |
| V6b | Plain | No | 9 / 24 | 4 / 7 / 9 | 10 / 15 | 1 / 2 / 8 |
| V6b | Selective | No | 18 / 31 | 5 / 9 / 15 | 13 / 30 | 3 / 5 / 16 |
| V6b | Context | Yes | 31 / 32 | 0 / 16 / 16 | 27 / 30 | 0 / 16 / 16 |
| V6b | Plain | Yes | 13 / 24 | 0 / 7 / 12 | 13 / 15 | 0 / 3 / 8 |
| V6b | Selective | Yes | 29 / 32 | 0 / 15 / 16 | 25 / 30 | 0 / 12 / 16 |
| Arctic | Context | No | 14 / 31 | 5 / 8 / 15 | 11 / 27 | 2 / 4 / 15 |
| Arctic | Plain | No | 7 / 27 | 3 / 5 / 10 | 6 / 20 | 0 / 3 / 8 |
| Arctic | Selective | No | 11 / 31 | 5 / 8 / 16 | 9 / 27 | 2 / 5 / 15 |
| Arctic | Context | Yes | 28 / 32 | 0 / 16 / 16 | 27 / 30 | 0 / 13 / 16 |
| Arctic | Plain | Yes | 12 / 27 | 0 / 7 / 12 | 13 / 20 | 0 / 4 / 8 |
| Arctic | Selective | Yes | 24 / 32 | 0 / 14 / 16 | 25 / 29 | 0 / 11 / 16 |

**#22: neither alternative cleared the bar.** With V6b and no keys on holdout, plain vectors improved first-place results on self-contained answers from 7 to 10 of 16, but dropped context-dependent answers found in eight from 15 to 0 of 16. The apparent reduction in old values outranking new ones (18 to 4 of 32) hid an increase in questions retrieving neither version (1 to 17). The length rule gained one first-place current hit with V6b but lost two with Arctic and no keys. Keep context by default. This does not establish the best policy for tools, long transcripts or prompts with unrelated material.

**#25: stable keys helped current answers, not historical top-1.** With context and perfect keys, both models put the current answer first on 16/16 direct and 11/16 vague holdout questions. Both still missed two vague targets in eight. The old value never preceded the current one on current questions, but the historical target never ranked first either. It remained in eight on every historical question. This arm has only two versions per fact and no competing raw copy of the answer. The next check isolates that limitation.

#### Equal-weight reply blend (#22)

2026-12-18. Repeated the same isolated benchmark with the same release binary and models, adding two `blend` arms. Normalize each assistant reply's contextual and plain vectors separately, average them, then normalize again. Only the search vector changes. Counts use the columns above; all 16 controls still ranked first in each project.

| Model | Keys | Dev current | Dev history | Holdout current | Holdout history |
| --- | --- | ---: | ---: | ---: | ---: |
| V6b | No | 15 / 31 | 4 / 7 / 13 | 9 / 26 | 3 / 6 / 10 |
| V6b | Yes | 23 / 31 | 0 / 12 / 16 | 18 / 28 | 0 / 9 / 16 |
| Arctic | No | 10 / 31 | 4 / 7 / 14 | 5 / 28 | 2 / 5 / 12 |
| Arctic | Yes | 22 / 32 | 0 / 9 / 16 | 19 / 29 | 0 / 8 / 16 |

The blend failed the same guard. Without keys, V6b gained two first-place hits on self-contained holdout replies (7 to 9) but lost all five first-place hits on context-dependent replies. Arctic also lost all four first-place hits on context-dependent replies. With keys, both models lost at least eight first-place hits overall on holdout. Keep the contextual vector. These are repeated measurements on the same small projects, not a new independent holdout.

#### When both chat and keyed notes are present

Separate diagnostic on `8cc00ed987fe` with V6b and default query prefix. Take the 48 changed non-task `test` cases in `luckynee/my-embedder` `feedback/dedup_cases.json` at `d0baefc92b26`. In one new project/session per arm, ingest all originals as user messages starting at 06:00 UTC on December 1, 2026, one per minute, then all candidates three days later. In the note arms, immediately follow each message one second later with an assistant decision keyed `fact.<case id>`, either verbatim or with `Decision: ` prepended. Use `opencode` harness, project and session `raw`, source `<id>-original` or `<id>-candidate`, suffix `-note` for notes. Run each case's current and historical questions through project search at k=8. Here either the correct user source or its matching note counts, unlike the single-source reply comparison.

| Method | Current first / in 8 | Old value above current on current questions | Historical first / in 2 / in 8 |
| --- | ---: | ---: | ---: |
| Raw chat only | 44 / 48 | 3 | 3 / 48 / 48 |
| Raw plus verbatim keyed notes | 47 / 48 | 0 | 0 / 26 / 48 |
| Raw plus prefixed keyed notes | 45 / 48 | 2 | 2 / 36 / 48 |

The historical answer remained accessible in eight but almost never came first. With verbatim notes it moved to third on 22 questions. The current-first contract (`historical_query_puts_current_first_then_old`) orders a keyed group, not the entire result list. Even a prefix breaks exact-copy matching, although it also changes lexical and dense scores. These pairs mostly differ in one localized span, not in their overall wording. This is a sensitivity check on a previously used set, not evidence that similarity alone can safely infer supersession.

As a diagnostic, removing unkeyed hits from each returned eight when a keyed hit in the same session had identical trimmed text moved all 22 third-place historical answers to second. But in a separate three-message check (`dashboard.port` 5173, then 4410, then the user repeated the original 5173 instruction a day later without a key), it removed the user's latest instruction.

A safer simulation **deferred rather than deleted** raw copies. Within the returned eight, stably move an unkeyed hit to the end only if its trimmed text matches exactly one distinct key among same-harness, same-session notes at or after the hit's timestamp. The same 22 historical answers moved from third to second, all current ranks were unchanged, and the later reassertion kept its position. Neither simulation helped the prefixed arm. This is a candidate for further testing, not a production filter: the sets have only two keyed versions per fact, and the simulation does not measure candidate selection or the effect of applying the rule before truncation.

#### Labeled copies and duplicate current hits (#25)

2026-12-18. Repeated the 48-case V6b diagnostic above on throwaway release daemons. The original binary reproduced the table. Recognizing a `Decision:` wrapper alone improved current first-place hits in the prefixed arm from 45 to 47, but historical top-two fell from 36 to 10. All 38 misses began with the same three hits: raw current value, current keyed note, previous keyed note. With verbatim notes the same pattern accounted for all 22 misses.

With the [guarded copy ordering](DESIGN.md#keyed-decisions-explicit-supersession) applied **before** truncation, both note arms reached 47/48 current first, zero old values above current on current questions, and 48/48 historical in two. Historical first was 0/48 with either note format because the current key wins. Chat alone stayed at 44/48 current first and 3/48 historical first. All arms retained every target in eight. The result counts the matching raw or keyed source, not the raw source alone.

In a separate session, each of `5173`, `4410` and `8863` appeared in `Use port <value> for the dashboard dev server` followed a second later by a `dashboard.port` decision. Versions were one day apart. With either `Decision:` or `User decision:` labels, `Which dashboard dev port do we use?` and the original 5173 instruction both returned the 8863 and 4410 notes at `k = 2`. After a fourth-day unkeyed 5173 reversal, that raw message ranked first for both queries. The first two hits matched the prefix at `k = 8`. This tests wrappers and duplicate ordering, not arbitrary paraphrases or changes without keyed evidence.

#### Reworded versions by vector similarity (#28)

2026-12-19, [issue #28](https://github.com/luckynee/memento/issues/28). When a fact changes in chat without a keyed note, the two replies are usually reworded ("Within fourteen days of purchase." then "Up to 21 days after purchase."), so the 0.8 shingle rule does not group them and the older value often ranks first. The change also links same-kind unkeyed hits whose stored search vectors have cosine >= a threshold, with complete linkage across vector merges (see [version ordering](DESIGN.md)).

**Setup.** Same benchmark and fixture as [paired reply context and version ordering](#paired-reply-context-and-version-ordering), run with `scripts/reply-versions-bench.py` on throwaway daemons. Baseline: release `mementod` from `27cb33e50589`, which reproduced the recorded context rows for both models. Candidate: a release build of the change with a temporary threshold override that was removed before commit. Models: V6b (`local/pilot123-v6b`) and Snowflake Arctic Embed S (default), default query prefix, CPU. The primary arm is `context-unkeyed`. Current is first / in eight across 32 direct and vague questions. History is first / in two / in eight across 16 questions. Unchanged is the 16 related control facts ranked first.

Rule set before scoring: pick one threshold from {0.80, 0.85, 0.88, 0.90, 0.92, 0.95} on dev only. Pick the one that maximizes current first summed over both models, keeping per model no loss in unchanged first, current in eight, history in eight or keyed-arm current first. Then run holdout once. Adopt if current first gains at least two per model with no loss on the same guards.

Dev sweep, `context-unkeyed` (keyed-arm current first was unchanged at 31/32 V6b and 28/32 Arctic in every row):

| Threshold | V6b current | V6b history first / in 8 | Arctic current | Arctic history first / in 8 | Arctic unchanged |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline | 17 / 31 | 5 / 15 | 14 / 31 | 5 / 15 | 16 |
| 0.80 | 30 / 31 | 0 / 15 | 24 / 31 | 0 / 10 | 15 |
| 0.85 | 25 / 31 | 3 / 15 | 27 / 30 | 0 / 14 | 16 |
| 0.88 | 23 / 31 | 4 / 15 | 27 / 32 | 0 / 15 | 16 |
| 0.90 | 21 / 31 | 4 / 15 | 28 / 32 | 1 / 15 | 16 |
| 0.92 | 21 / 31 | 4 / 15 | 26 / 32 | 2 / 15 | 16 |
| 0.95 | 19 / 31 | 4 / 15 | 20 / 31 | 4 / 15 | 16 |

V6b unchanged facts stayed 16/16 at every threshold. 0.80 and 0.85 failed the Arctic guards, and 0.88 had the largest passing sum (50).

Holdout at 0.88, `context-unkeyed`:

| Model | Build | Current first / in 8 | Old value above new on current | History first / in 2 / in 8 | Unchanged | Keyed current first | Median search |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| V6b | Baseline | 12 / 30 | 18 | 3 / 6 / 16 | 16 | 27 / 32 | 25.0 ms |
| V6b | 0.88 | 18 / 30 | 12 | 1 / 5 / 16 | 16 | 27 / 32 | 27.9 ms |
| Arctic | Baseline | 11 / 27 | 17 | 2 / 4 / 15 | 16 | 27 / 32 | 26.9 ms |
| Arctic | 0.88 | 26 / 29 | 1 | 0 / 3 / 15 | 16 | 27 / 32 | 27.5 ms |

The adoption rule passed (+6 V6b, +15 Arctic). As with keyed groups, the older value now rarely ranks first on historical questions, but it stays in eight. History top two fell by one in each holdout run and from 8 to 5 on Arctic dev.

**Real-data check.** The synthetic sets contain only user and assistant messages. A read-only copy of a developer's memory database (2,853 V6b segments) was searched by the release binary from `27cb33e50589` and by the change, on throwaway daemons with project scope, using each of its 205 user requests as the query. A run of the baseline binary against itself changed nothing. With vector links for every kind, top-eight order changed for 40 queries and membership for 32. Almost all of the 68 reordered pairs at cosine >= 0.88 were commands, file reads and file writes with similar structure, such as different `git commit` commands or `grep` and `read` of the same file, not versions of one fact. Vector links were therefore limited to prose kinds (user requests, assistant notes, decisions and constraints). After that change, order changed for 16 queries and membership for 9. In each of the 9, a newer message from the same thread replaced an older one: a fix plan became its result, "ok let's push" became "ok i pushed", or duplicate requests swapped. The synthetic results above were identical with the restriction in all four model and split runs.

**Caveats.** These are small paired synthetic projects with two versions per fact, not the long-session set in the issue, so the issue's 19% figure was not re-measured. The best threshold depends on the model: V6b alone did best at 0.80 on dev, and Arctic at 0.90. A single constant favors Arctic on these sets, and other embedders are untested. An earlier, discarded implementation also ran holdout at 0.80, 0.90 and 0.95, but those results were not used to choose the threshold. Search time differences are within run-to-run noise.

### Warm duplicate checks on repeated flushes

2026-12-17, [issue #26](https://github.com/luckynee/memento/issues/26). Compared the pre-change release binary with a local release build using the shared dense cache and top-three selection. Each run started a fresh isolated daemon on its own copy of the 88-segment clinic database above, with the same V6b weights. To stress duplicate checking, the fixture added 10,000 copies of the first reply with distinct segment and source IDs, retaining the original vectors and metadata. The client resubmitted the final user/reply pair with unchanged IDs 22 times, discarded two warmups and timed each remaining `/v1/ingest` round trip. Both builds returned two stored segments and no duplicates on the final flush.

Three alternating before/after pairs gave median flush times of **68.4 / 23.7 ms**, **68.1 / 22.3 ms** and **64.3 / 23.0 ms**. This measures warm vector reuse on an artificial, tie-heavy store, with other work running on the host. It does not measure cold cache loading, throughput with new embeddings, or a full-session replay. The cache avoids repeated SQLite decoding and a full sort, but still scans the cache and computes cosine for eligible candidates. It retains an extra plain vector for contextual prose.

## Edit-chain ordering

- **Date and environment:** 2026-12-16; throwaway release `mementod` builds on scratch data directories and non-default ports; embedder `local/pilot123-v6b` (luckynee/my-embedder v6b, CLS pooling, staged Candle cache).
- **Corpus:** one synthetic OpenCode session for a made-up point-of-sale project, replayed message by message through the OpenCode adapter's ingest client at three sizes (974, about 4,600 and about 24,800 stored segments). It contains 12 facts that change during the session. Generated data; kept outside the repository with the scripts.
- **Questions:** 52 answerable questions, each asked once in a user's words and once as an agent query (104), scored as found in the top 8 and ranked first; "old value first" counts the changed facts whose old value ranked above the new one. A further 494 rewrites per size test styles (keyword, paraphrase, vague, typo and others).
- **Change:** turns whose written text a later edit replaced move after the other hits within the top 8. Measured by applying the rule to recorded results at every size; a build of this change replayed at 974 segments reproduced those numbers exactly, including every style score. These runs did not embed replies with their question; with both changes at ~24,800 segments: 97.1 / 63.5, old value first 2/12. The runs predate the later rule that replaced text needs at least 8 non-whitespace characters and that only the latest earlier matching write is superseded; they were not rerun with it.
- **Results (found in 8 / ranked first, all 104 questions; old value first):**

| Segments | Before | With edit-chain ordering |
|---|---|---|
| 974 | 97.1 / 61.5; 5/12 | 97.1 / 63.5; 1/12 |
| ~4,600 | 95.2 / 59.6; 5/12 | 95.2 / 61.5; 1/12 |
| ~24,800 | 94.2 / 60.6; 5/12 | 94.2 / 63.5; 1/12 |

- **Styles at ~24,800 (ranked first):** typo 54 to 60, keyword 86 to 85; found in 8 unchanged for every style.
- **Caveats:** one synthetic session, one embedder, 12 changed facts, all edited with exact `oldString` matches. Changes made by shell commands, patches or edits to truncated text are not detected. The remaining case is a fact changed without editing the text an earlier turn wrote.

## Tool output kept for retrieval

2026-12-20, [issue #33](https://github.com/luckynee/memento/issues/33). Compared main `00b80fd730c5` with the change that keeps up to 8,000 chars of command output (first and last halves), 2,000 of the command line, 8,000 of edit bodies and subagent reports, and stores OpenCode shell background results. Runner: `scripts/storage-replay-bench.py`.

- **Date and environment:** 2026-12-20; throwaway release `mementod` builds of both commits on scratch databases and non-default ports; embedder `local/pilot123-v6b`; i9-13950HX.
- **Corpus:** 53 real OpenCode sessions whose directory is the memento or my-embedder project root (subagent runs included, 122 synthetic query-generation sessions in subdirectories excluded), rebuilt read-only from OpenCode's database and mapped with each commit's own `transcript.ts::mapMessage`: 5,398 items (old) and 5,432 (new, the extra 34 are shell background results), ingested in 64-item requests. Stored segments 6,369 (old) and 10,603 (new); commands grew from 1,444 to 5,021 and file changes from 2,770 to 3,427.
- **Questions:** 434 targets sampled with seed 33 from the new export: shell output facts in the part the old 400-char tail drops (150) and in the kept tail (100), background results (34), assistant prose of at least 200 chars (150). `claude-agent/haiku#medium` wrote one agent-style question and an exact answer substring per target from the excerpt (433 kept). A hit counts when its text contains the answer. "Specific" questions are those whose answer appears in at most 5 segments of the new store (273); the rule uses only these.
- **Rule, fixed before scoring:** adopt if the cut-output top 8 rises by at least 10 points and prose and kept-output top 8 each fall by at most 2.
- **Results (specific questions, top 8 / top 50; answer stored in the session):**

| Group (n) | Old | New | Edit bodies 2,000, rest new |
|---|---|---|---|
| Cut command output (82) | 32.9 / 35.4; 25.6% | 68.3 / 87.8; 100% | 64.6 / 85.4 |
| Kept command output (65) | 67.7 / 84.6 | 66.2 / 83.1 | 64.6 / 83.1 |
| Background results (17) | 5.9 / 5.9; 11.8% | 47.1 / 70.6; 100% | 47.1 / 70.6 |
| Prose (109) | 92.7 / 97.2 | 89.9 / 96.3 | 89.9 / 96.3 |

- **Verdict:** the rule rejected both variants on prose (-2.8 points, three answers that moved from ranks 6-7 to 12-16). Restoring the 2,000-char edit limit did not change prose and lowered kept output (-3.1), so the extra command chunks, not edits, cause the prose loss. Search already returns at most one chunk per source in both builds (no repeated source in 3,464 top-8 hits); more chunks per command raise its best-chunk match. The maintainer chose to ship the full change (+36 found and -4 lost of 273) and to recover prose on the ranking side.
- **Ingest cost:** 64-item requests took at most 16.9 s (old) and 43.8 s (new) against the adapter's 60 s timeout. The adapter therefore also limits each request to 96,000 estimated embedding characters: over the same 53 sessions the largest request is 95,806, and it ingested in 23.3 s with another embedding job running (8.6 s on the old build for its smaller segments).
- **Caveats:** one developer's memory, two projects, one question writer that saw the excerpt (its wording is closer to the stored text than a real agent's, so absolute numbers are optimistic; the old and new builds got the same questions). Reasoning parts, which hold many in-turn assistant notes for `claude-agent`, are still not ingested.

### Search ranking on the same replay (#33)

2026-12-20. Same 53-session stores and V6b embedder as above; release `mementod` builds of main `fb554681b53d` and of the three ranking commits (lexical phrases and content words, k-independent edit-superseded deferral, best sibling chunk inside a hit). Requests use `k=8`, the default; the first table above used `k=50`, which then moved edit-superseded hits to about rank 45 and so understated the top 8 by up to 2 points.

- **Question sets:** the 273 specific questions above, split by `sha256("issue33-rank:" + id) % 2` into dev (126) and holdout (147); and a fresh set written the same way from 263 targets sampled with seed 77 that share no source with the first set (262 questions, 178 specific; no background results remained).
- **Method:** misses were diagnosed on dev with an offline replica of candidate retrieval and reranking (same stored vectors, query embeddings identical to the daemon's, FTS5 on a read-only copy), which agreed with the daemon on 269 of 273 questions. The change set was fixed on dev before holdout was scored, and holdout before the fresh set. A second opinion (agy, Gemini Neon High) classified the 28 dev misses independently and judged 4 of them unanswerable without more context.
- **Results (top 8 at k=8 / answer in the top 50 at k=50, real daemon):**

| Set (n) | Main | Ranking commits |
|---|---|---|
| Dev (126) | 77.8 / 88.9 | 84.9 / 94.4 |
| Holdout (147) | 75.5 / 89.1 | 86.4 / 96.6 |
| Fresh (178) | 78.7 / 92.7 | 88.2 / 96.6 |
| Fresh prose (68) | 89.7 | 94.1 |
| Fresh cut command output (72) | 69.4 | 84.7 |
| Fresh kept command output (38) | 76.3 | 84.2 |

- **Parts, holdout top 8 (replica):** lexical query alone 83.0; sibling chunk alone 81.0; both 86.4.
- **Not adopted:** RRF constant 10, lexical weight 1.5, and searching command and edit segments by their stored plain vectors (without the question) changed dev by at most 1.6 points; on the fresh set the best of them (plain vectors) added 1.1 points to the committed set, under the 1.5-point bar fixed before scoring. Repeating the first line of a command or edit (up to 160 chars) in front of its later chunks, measured on a rebuilt store, gave 82.5 / 85.7 / 88.8 on dev / holdout / fresh: 388 of 451 against 391 without it.
- **Cost:** responses at `k=8` grew from about 5,900 to 8,200 characters because multi-chunk hits now carry a second chunk.
- **Caveats:** same corpus and question writer as above (wording close to the stored text, so absolute numbers are optimistic); the remaining misses include questions such as "What was the real wall-clock time of the benchmark run?" that match dozens of stored runs equally well.

### OpenCode reasoning parts (#33)

2026-12-20. Same 53 sessions. OpenCode keeps many in-turn assistant notes only as `reasoning` content parts, which the adapter did not ingest: these sessions hold 998 non-empty reasoning parts (247k chars, more than the 222k chars of assistant text). Exports were cut at the earlier export's last message per session, so the stores differ only by the reasoning items (10,603 vs 11,695 segments).

- **Questions:** 150 reasoning parts of at least 200 chars sampled with seed 91; `claude-agent/haiku#medium` wrote one question and answer per part from its text (so wording is close to the stored text). 73 of the 150 answers occur nowhere else in the store. 95 are specific (answer in at most 5 segments of the store with reasoning).
- **Rule, fixed before scoring:** adopt if reasoning questions gain at least 10 points of top 8 and the existing 451 specific questions lose at most 1 point overall and 2 on prose.
- **Results, top 8 at k=8:** with reasoning stored as plain assistant notes (ranking commits above), reasoning questions 15.8 -> 94.7 and existing questions 391 -> 389 of 451 (prose 96.0 -> 94.9), which passed. Plain notes, however, filled digest Recent notes with in-turn narration (9 of 11 items in one long session), displacing status reports, so reasoning is stored as its own `reasoning` kind that digests and primers skip. On the shipped build (main plus the kind, without the ranking commits): reasoning questions 13.7 -> 95.8, existing 349 -> 348 of 451, prose unchanged; all 106 digests (default and 2,000-char budgets) and all 4 primers were byte-identical with and without the reasoning segments.
- **Caveats:** one question writer that read the reasoning text; reasoning from other harnesses (Claude Code, Codex, agy importers) is still dropped.

### Command penalty for prose queries, re-tested (2026-12-20)

`RerankConfig::DEFAULT_PROSE_COMMAND_FACTOR` (0.6, from `3ba427b`: a 53-question sweep in November) multiplies command scores when a query has no identifier or flag. That applies to 76% of the agent-written command queries in my-embedder #9. It was re-tested at 0.8 and 1.0 on `0c9596e` with the constant patched, against a rule fixed before scoring:
- command facts gain at least 3 points on average, and Luna's rows at least 2;
- no prose row drops more than 2.5 points, and no prose group's mean drops more than 1;
- replay sets are not lower overall.

**Results**
- **my-embedder #9** (project scope, top 8 at `k=8`; 8 agent rows: Haiku and Luna × fresh, primer, compaction, subagent; change against 0.6):
  - **0.8:** commands +2.2 on average (Luna +3.4), writes at worst -1.4.
  - **1.0:** commands +3.2 (Luna +4.1, every row between +0.9 and +6.0), edits -0.4, assistant facts at worst -2.2, writes at worst -2.7.
- **53-session replay** (top 8 at `k=8`, against 0.6):
  - **0.8:** fresh set 87.6 -> 87.1, other sets unchanged.
  - **1.0:** dev 84.1 -> 84.9, holdout 87.1 -> 87.8 but holdout prose 96.1 -> 94.1, fresh 87.6 -> 87.1, reasoning unchanged.

**Verdict:** neither value passes, so the factor stays at 0.6. Even with no penalty, command facts gain only about 3 points. Most command targets are missing from the dense candidates altogether, so the remaining lever is the embedder.

### Plain vectors for tool segments (2026-12-21)

Assistant, command, file_change and file_ref segments are searched by their `User asked: <question>\n<text>` vector. The reply-context tests above measured assistant replies only. On luckynee/my-embedder #9 (agent-written questions over 15 synthetic projects, project scope, top 8, 8 agent rows), dense-only V6b finds command-output facts 46.1% of the time on plain text but 30.0% on the stored prefixed vectors; edits 56.5 -> 44.8, writes 69.8 -> 59.5.

Test, with a rule fixed before scoring: disposable store copies with `vector := plain_vector` for command, file_change and file_ref only, same `0c9596e`-equivalent binary. Adopt only if #9 commands gain at least 8 points (Luna 5), edits do not drop, no prose row drops more than 2.5 points and no prose group more than 1; and on the 53-session replay tool output gains at least 2 points, prose drops at most 1 per set and no set drops overall.

| Embedder | #9 commands (Luna) | #9 edits / writes | Replay tool | Replay failures |
| --- | ---: | ---: | ---: | --- |
| V6b | +7.68 (+6.26) | +2.54 / +6.42 | +3.1 | dev -0.8, fresh prose -1.5, reasoning -1.1 |
| my-embedder v7cmd (trained on output-fact questions) | +11.05 (+10.81) | +3.96 / +8.11 | +3.9 | fresh prose -2.9 |

Neither arm passes; the shipped vectors stay. On the replay, V6b with plain vectors gained 13 questions (12 tool output) and lost 7, mostly ranked 7-8 before. The reply-versions benchmark has no tool segments and is unaffected. Details are in my-embedder `RESULTS.md` (`f732b4f215a4`). The replay has now informed this change, so a follow-up (for example the maximum of both vectors) needs new questions.

## Real agent queries (2026-12-21)

The replay questions above were written by a model that saw the stored excerpt, and luckynee/my-embedder #9 has deliberately vague users over synthetic projects. Two tests measure queries closer to real use. Both used embedder `local/pilot123-v6b`, project scope (one query global) and the default k=8, on throwaway `mementod` daemons with scratch databases and free ports. B used `target/release/mementod` built from `0c9596e13fe7` (later commits are docs only); the binary path for A's pool run was not recorded.

**A. Real `memory_search` calls** (`scripts/real-query-bench.py extract|pool|judge|score`). All 36 distinct queries agents issued in this developer's OpenCode (12) and Claude Code (24) history; codex had none and agy logs keep only prompt text. Six had no project data before their timestamp and were excluded. The other 30 (27 memento, 3 my-embedder) ran as typed against a read-only copy of the live store (4,981 segments) cut to segments before each query's time. Haiku (`claude-agent/haiku#medium`) judged a pool of hybrid top 50 plus FTS top 20 per query as answers, partial or no; scoring counts any judged segment in the top 8, so it is not single-target.

| Judging order | Full answer stored | Found in top 8 | Full or partial stored | Found in top 8 |
| --- | ---: | ---: | ---: | ---: |
| Search rank | 10 | 8 | 26 | 23 (88%) |
| Shuffled | 8 | 7 | 27 | 24 (89%) |

Per-candidate agreement between the two orders was 88.5% (1,229/1,389), so the judge showed no large position bias. Four queries had nothing stored; most asked whether the user had approved something, and the agent then asked the user. Both full-answer misses had a partial at rank 1; one full answer (earlier command output with a script's source) was only in the FTS pool, never in the hybrid top 50. Real queries were keyword-rich ("evalrank.py --binary --db --root --model replay 53-session ...") or full questions naming keys and issue numbers.

**B. Agent-written queries on the 53-session replay** (`scripts/agent-query-replay-bench.py targets|write-messages|contexts|write-queries|score`). The same 546 targets and V6b store with reasoning parts (11,695 segments) as above. Haiku wrote one developer message per target from the excerpt and answer, told not to include the answer or copy unusual identifiers. GPT-6 Luna (`openai/gpt-6-luna#medium`) and Haiku then wrote the `memory_search` query from that message without the excerpt, given either the project primer (`/v1/project-primer`, 4,000-char budget, framed like the adapter) or the session's compaction digest at the target time. Targets whose answer was already visible in the context were excluded (primer 3, compaction 90). As in the replay, a query counts as found when any top-8 hit contains the answer substring (whitespace-normalized), so the same value stored in another segment also counts. The `score` step reproduced the recorded excerpt-question rates exactly (dev 84.1%, fresh 87.6%, holdout 87.1%, reasoning 94.7%, same ids).

| Query | n | Overall | Prose | Reasoning | Tool output | Background |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Excerpt question | 546 | 87.9 | 95.5 | 94.7 | 80.7 | 52.9 |
| Developer message as is | 546 | 78.4 | 89.3 | 93.7 | 66.1 | 29.4 |
| Luna, primer | 543 | 78.8 | 89.1 | 94.7 | 66.8 | 29.4 |
| Luna, compaction | 456 | 77.6 | 88.9 | 93.5 | 67.2 | 29.4 |
| Haiku, primer | 543 | 77.5 | 87.9 | 90.5 | 66.4 | 29.4 |
| Haiku, compaction | 456 | 71.7 | 84.3 | 75.0 | 65.2 | 29.4 |

Agents mostly passed the developer message through: the query equalled the message (case and punctuation ignored) for Luna 76% (primer) and 56% (compaction), Haiku 43% and 24%. Paired on the same targets, Luna with the primer found 14 targets the excerpt question missed and missed 63 it found; the raw message 14 and 66. Haiku's rewrites after compaction lost 12 points on reasoning notes against the primer. Tool output stays the weakest group, about 14 points below the excerpt question.

Substring scoring misses hits that state the fact in other words. Haiku judged the top 8 of every miss (409 distinct target and query pairs covering 652 missed rows, hits cut to 2,000 chars, the developer need and the fact given) as answers, partial or no:

| Query | Substring | + judged answers | + partial | Tool output: substring / + answers / + partial |
| --- | ---: | ---: | ---: | ---: |
| Excerpt question | 87.9 | 89.7 | 93.2 | 80.7 / 82.5 / 88.3 |
| Developer message as is | 78.4 | 82.2 | 87.7 | 66.1 / 69.3 / 78.8 |
| Luna, primer | 78.8 | 82.3 | 87.7 | 66.8 / 69.3 / 78.5 |
| Luna, compaction | 77.6 | 81.1 | 86.0 | 67.2 / 69.9 / 77.7 |
| Haiku, primer | 77.5 | 82.0 | 87.5 | 66.4 / 69.3 / 78.8 |
| Haiku, compaction | 71.7 | 78.3 | 84.6 | 65.2 / 69.5 / 79.3 |

Reworded answers add 2-7 points to each row, so 7-11 points overall and about 13 on tool output remain between agent queries and excerpt questions. With partial answers counted, agent queries reach 84.6-87.7%, close to A's 88%, which also counted partials. A hand check of 5 rescued items found 4 sound and 1 where the hit did not state the value, so the judged columns are slightly generous.

- **Caveats:** one developer's memory and two projects. A has n=30. Both judges are Haiku with no human labels. In B the developer messages were written with the excerpt in view, so they name the topic more precisely than a vague user.

### Default embedder on the same tests (2026-12-22)

The numbers above used the private V6b embedder. Releases ship Snowflake Arctic Embed S. Both stores were copied and fully re-embedded with Arctic (`mementod reembed`, model from a local directory, no pending vectors), then scored with the same queries, judgments and `mementod` build (`b417eb22cf0b`) as a fresh V6b run, which reproduced every V6b number above exactly.

B, substring top 8, Arctic (V6b in brackets):

| Query | n | Overall | Prose | Reasoning | Tool output | Background |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Excerpt question | 546 | 81.0 (87.9) | 84.2 (95.5) | 86.3 (94.7) | 77.0 (80.7) | 52.9 (52.9) |
| Developer message as is | 546 | 72.3 (78.4) | 79.7 (89.3) | 85.3 (93.7) | 63.1 (66.1) | 23.5 (29.4) |
| Luna, primer | 543 | 72.4 (78.8) | 79.9 (89.1) | 85.3 (94.7) | 63.1 (66.8) | 23.5 (29.4) |
| Luna, compaction | 456 | 71.3 (77.6) | 76.9 (88.9) | 84.8 (93.5) | 64.1 (67.2) | 23.5 (29.4) |
| Haiku, primer | 543 | 72.2 (77.5) | 78.2 (87.9) | 84.2 (90.5) | 64.2 (66.4) | 29.4 (29.4) |
| Haiku, compaction | 456 | 66.4 (71.7) | 76.9 (84.3) | 72.8 (75.0) | 59.8 (65.2) | 23.5 (29.4) |

Paired on the same targets, V6b found 167 agent-query rows that Arctic missed and Arctic 50 that V6b missed: +5.9 points (95% interval +3.5 to +8.3, bootstrap over targets, 2,000 resamples). Excerpt questions: +7.0 (+4.6 to +9.3), 45 against 7. The gap is largest on prose (9-12 points) and smallest on command output (2-5 points).

A, Arctic: the pool was re-run on the Arctic copy; candidates already judged for V6b kept their verdicts and Haiku judged the 529 new ones. Full answers were found in the top 8 for 7 of 10 (V6b 8 of 10), and a full or partial answer for 23 of 27 (V6b 23 of 26). With 30 queries this does not separate the two models.

V6b is a private research model and is not distributed, so these rows describe what a fine-tuned embedder can add, not a shipped option.

**By store size.** Top 8, Arctic (V6b in brackets), v0.8.0 search, only the labelled source counts. The repository set has 203 questions over generated agent sessions on public repositories, made much like V6b's training sessions, so it favours V6b; the invented set has 300 facts searched at global scope. Smaller stores are samples that keep every target.

| Query | n | 1,000 | 5,000 | 10,000 | 25,000 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Public repositories, full question | 203 | 93.1 (99.0) | 74.9 (90.1) | 68.5 (84.7) | 58.6 (80.3) |
| Public repositories, keywords | 203 | 90.6 (94.1) | 69.5 (79.8) | 64.0 (75.4) | 52.7 (67.0) |
| Invented projects, exact identifier | 300 | 98.3 (98.7) | 94.0 (95.3) | 92.0 (91.3) | 87.7 (88.7) |
| Invented projects, keywords | 300 | 100.0 (100.0) | 99.0 (100.0) | 99.0 (99.7) | 97.3 (98.0) |
| Invented projects, Haiku query with primer | 568 | 86.3 (85.6) | 73.4 (75.7) | 65.7 (68.0) | 58.8 (58.8) |
| Invented projects, Luna query with primer | 568 | 67.8 (70.1) | 58.6 (59.2) | 52.1 (52.6) | 44.5 (43.7) |
| Invented projects, vague user words | 600 | 41.3 (42.2) | 32.0 (30.3) | 28.2 (25.7) | 22.0 (21.7) |

V6b leads on the repository set, more so in larger stores, and is level with Arctic on invented projects. Questions that share few words with the stored text mostly fail with both.

## Command output retrieval (2026-12-22)

Goal: raise how often a fact stored in command output reaches the top 8. The rules were written before scoring; the full record, including rejected variants, is in my-embedder `docs/command-output-bench-2026-12-22.md`.

- **Corpus:** 68 OpenCode sessions of one developer (memento and my-embedder), 22,753 segments on main (`1d7da0072378`, v0.8.0), 9,256 of them command chunks.
- **Queries:** Claude Haiku 5.5 (medium) wrote one fact and one developer message per sampled record. Haiku 5.5 (medium) and GPT-6 Luna (medium) turned the message into a `memory_search` query with the project primer and tool description as context, without the excerpt.
- **Scoring:** project scope, k=8, both writers pooled, exact: a returned text contains the fact. Facts occur in at most 5 stored segments.
- **Change:** later chunks of a command start with `[command: ...]`; commands and edits are embedded without the last user message; their keyword rank weighs 1.25.
- **Process:** a first choice (keyword weight 2, no header) gained 5.4-6.1 points on its holdout but lost 3.9 on V6b prose and 3.4 on Arctic reasoning, so it was dropped. The final variant was chosen on those 570 command questions and scored once on a fresh set of records not sampled before.

Fresh set, top 8, with the paired 95% interval of the change:

| Group (questions) | Arctic main | Arctic changed | V6b main | V6b changed |
| --- | ---: | ---: | ---: | ---: |
| Command output (455) | 64.1 | 69.6 (+2.4 to +8.6) | 66.9 | 75.3 (+5.2 to +11.6) |
| Edits (74) | 77.7 | 81.8 (+0.7 to +8.8) | 85.8 | 88.5 (-0.7 to +7.4) |
| Prose (205) | 82.7 | 81.7 (-3.9 to +2.0) | 90.7 | 90.2 (-2.7 to +1.7) |
| Reasoning (327) | 85.6 | 84.4 (-2.8 to +0.0) | 89.3 | 88.8 (-1.7 to +0.6) |

- **Cost:** 4.7% more segments and 3.4% more returned characters per search. New commands and edits are embedded once instead of twice.
- **Existing stores:** the schema v7 upgrade moves the stored plain vectors into place without re-embedding. An upgraded copy of the 22,753-segment store was identical in text and vectors to one rebuilt without the message. Headers appear only on commands ingested after the update.
- **Judged:** Haiku read the results of every miss. Counting facts stated in other words gives 74.4 (Arctic) and 79.3 (V6b); also forgiving questions that fit several runs of the same command gives 87.1 and 90.3. Only misses were judged and the judge was slightly lenient, so these are upper estimates.
- **Not adopted:** storing read-only commands without output (-1.3 on V6b, 27% less command text); the agent's preceding note as embedding context (+6.7 on V6b, -1.2 on Arctic); the note and command as extra FTS text (no gain); rank fusion constants 10 and 30, and recency 0 (all worse).
- **Limits:** the fact is in the top 50 for 84.7% (Arctic) and 88.8% (V6b) of command questions, so ranking alone cannot reach 90%. One developer, two projects, and developer messages written with the excerpt in view. V6b is private and not released. This measures search, not final answers.

## Relevance ranking (2026-12-22)

On a real 23,832-segment store the needed fact was in the candidate list for 93.5% of agent-written queries but in the top 8 for 83.3% (V6b), so ordering was the bottleneck. The change replaces rank fusion with a fitted formula (`docs/DESIGN.md`, Search step 2), merges up to two sibling chunks into a hit, and makes the OpenCode tool ask for 12 hits. The rules were written before scoring; the record and rejected variants are in my-embedder `docs/relevance-ranking-bench-2026-12-22.md`.

- **Corpus:** 68 real OpenCode sessions of one developer, 23,832 segments, 20,129 of them in the memento project.
- **Queries:** Haiku 5.5 and GPT-6 Luna (both medium) wrote the `memory_search` query from a developer message, with the project primer and tool description and without the stored text.
- **Scoring:** project scope, both writers pooled, exact: a returned text contains the fact. Baseline is main at `d1260e62ba17`.
- **Process:** weights were fitted on 967 earlier questions with both embedders, plus the private v3 questions and half of Pilot-3. Shape choices used a second set of 1,061. The table is a third set of 790 questions (1,580 queries) scored once with the finished daemon.

| Group (questions) | Arctic old, 8 | Arctic new, 8 | Arctic new, 12 | V6b old, 8 | V6b new, 8 | V6b new, 12 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Command output (195) | 63.3 | 70.0 | 73.8 | 73.6 | 77.7 | 81.0 |
| Prose (352) | 81.4 | 84.9 | 88.8 | 89.2 | 93.5 | 94.3 |
| Reasoning (171) | 80.4 | 87.1 | 89.2 | 82.7 | 90.9 | 93.0 |
| Edits (72) | 75.7 | 84.7 | 86.8 | 80.6 | 86.1 | 88.2 |
| All | 76.2 | 81.7 | 85.0 | 83.2 | 88.4 | 90.2 |

- **Change at 8 hits, all groups:** Arctic +5.5 (95% interval +3.4 to +7.7), V6b +5.2 (+3.4 to +7.1).
- **Larger store:** V6b with the memento project padded to 46,836 segments by unrelated sessions, memento questions only: 80.6 before, 86.7 at 8 hits, 89.1 at 12. The same questions on the unpadded store: 81.2, 87.6, 89.2.
- **Guard sets at 8 hits, by source message:** v3 held-out Arctic 82.9 to 84.9, V6b 92.1 to 94.1; Pilot-3 at 25,000 Arctic 55.9 to 57.6, V6b 72.7 to 73.4. All intervals include zero; half of Pilot-3 was also used for fitting.
- **Latency:** median 60 ms before and after at 23,832 segments, 67 to 70 ms for both at 50,539, V6b on CPU.
- **Stronger query writers:** Opus and GPT-6 Astra (medium) on the same questions scored 88.5 at 8 hits against 88.4 for Haiku and Luna (V6b, +0.2, -0.3 to +0.7), and 82.0 against 81.7 on Arctic.
- **Answers, V6b:** Haiku and Luna each answered from the returned text and the other model judged. On 240 questions: 73.8 before, 77.1 with the new ranking at 8 hits (+3.3, -0.6 to +7.7), 78.5 at 12 (+4.8, +0.8 to +9.2). The step from 8 to 12 was unclear there (+1.5, -1.5 to +4.6), so one deciding run on 550 other questions followed: 81.1 to 83.1 (+2.0, +0.3 to +3.7). 12 hits return about 45% more text.
- **Not adopted:** merging two agents' phrasings (0.0), collapsing repeated command runs (-1.1), several vectors per segment (about +1 for 2.6 times the embedding work), a cross-encoder (no clear gain over the formula), relevance feedback from the first hits (0).
- **Limits:** one developer and two projects. No unsampled prose was left, so the prose questions ask for a second, different fact from messages sampled before. Questions were written with the excerpt in view. V6b is private and not released. CLI and MCP search still default to 8 hits.

## Command openings in the keyword index (2026-12-22)

Long commands are stored in chunks of 1,000 characters and only the first holds the command, so output further down could not be found by the script, files or labels that produced it. Later command chunks now carry the first 500 characters of the item in a second keyword column. Stored text, vectors and shown hits do not change. About 60 variants and the rules are in my-embedder `docs/command-layout-bench-2026-12-22.md`.

- **Setup:** the 23,832-segment store and scoring of "Relevance ranking" (real daemon, project scope, exact text, queries by Haiku 5.5 and GPT-6 Luna). Baseline is `e69ccc611ff9`.
- **Tuning set:** 2,440 command queries from the earlier question sets, used to choose the variant.
- **Reserved set:** 726 questions (1,452 queries), scored once with the finished daemon. They ask for a second, different fact from commands sampled before, so they are weaker evidence than new commands.

| Command questions | Arctic before | Arctic after | V6b before | V6b after |
| --- | ---: | ---: | ---: | ---: |
| Reserved, top 8 | 73.6 | 79.3 (+3.8 to +7.6) | 78.2 | 82.9 (+2.8 to +6.6) |
| Reserved, top 12 | 77.3 | 82.8 (+3.6 to +7.4) | 82.0 | 86.2 (+2.4 to +6.0) |
| Tuning, top 8 | 73.8 | 78.2 | 79.5 | 83.0 |
| Tuning, top 12 | 77.9 | 82.5 | 83.4 | 86.2 |

- **Other content, top 12:** prose, reasoning and edits pooled 89.5 to 89.6 on Arctic and 94.0 to 94.1 on V6b.
- **Cost:** 6 to 7% more returned text at 8 hits; median latency 54 ms before, 55 ms after, and 66 against 67 ms at 50,539 segments (V6b on CPU). The v8 upgrade of the 122 MB store took about 1 second, kept text and vectors identical and added 3 MB.
- **Older guard sets:** v3 held-out and Pilot-3 did not move beyond one query, but under 1% of their segments are later command chunks, so they say little.
- **Separate stores for commands and everything else (offline, V6b, top 12):** with fixed shares of 4, 6 or 8 of 12 places commands scored 77.0, 81.8 and 84.1 against 83.7 for one store, and other content fell to 94.1, 92.7 and 90.6 from 94.4. A perfect router would reach 87.8 and 95.2, but agents asked to label their own queries marked 45% of the other questions as command output.
- **Not adopted (offline, V6b, top 12, change on commands):** script and output in separate segments (-7.2), 500-character chunks (-10.0), 1,500-character chunks (+2.5 with 14% more text), excerpts of 1,300 characters (-1.2), values of other runs (+0.5), the agent's note after the command (-2.7 to -0.4), other wordings (-0.6 to -0.1), more chunks for the first three hits (+0.7 on top of this change, about 4% more text).
- **Model-written summaries (offline; built later, see "Command summaries"):** one summary per command in the keyword index on top of this change reached 90.0 (written by Haiku) and 89.9 (Luna) on V6b, 85.8 and 86.8 on Arctic, with other content 0.4 to 0.8 lower. It needs a model call per stored command. Stored questions looked better with Haiku than with Luna (91.4 against 89.3 on V6b) because Haiku also wrote the test questions.
- **Limits:** one developer, two projects, search accuracy only; answers were not measured again.

## Command summaries (2026-12-22)

Removed after v0.8.1: memento must not depend on a third-party model. The numbers below are kept as a record.

The optional `commandSummaries` setting stores one or two model-written sentences per command as a third keyword column. Off by default; measured with the finished daemon and the shipped prompt.

- **Setup:** the store, questions and scoring of "Command openings in the keyword index", with that build as the baseline. GPT-6 Luna (medium) summarized all 2,610 commands (10,335 segments) through `/v1/commands/pending` and `/v1/commands/summaries`, called with `opencode run` instead of the plugin. The same summaries were used for both embedders. Queries by Haiku 5.5 and Luna.
- **Reserved set:** 726 questions, scored once with this build. They ask for a second fact from commands sampled before, so they are weaker evidence than new commands.

| Command questions | Arctic before | Arctic after | V6b before | V6b after |
| --- | ---: | ---: | ---: | ---: |
| Reserved, top 8 | 79.3 | 84.2 (+3.1 to +6.8) | 82.9 | 86.9 (+2.4 to +5.8) |
| Reserved, top 12 | 82.8 | 87.1 (+2.5 to +6.1) | 86.2 | 89.5 (+1.7 to +4.9) |
| Tuning, top 8 | 78.2 | 80.8 (+1.3 to +4.1) | 83.0 | 85.7 (+1.4 to +4.1) |
| Tuning, top 12 | 82.5 | 85.2 (+1.4 to +4.2) | 86.2 | 88.6 (+1.2 to +3.5) |

- **Other content, top 12:** prose, reasoning and edits pooled 89.6 to 89.1 on Arctic (-1.0 to -0.1) and 94.1 to 93.8 on V6b (-0.7 to +0.1).
- **Model cost:** 222 calls; about 610 input and 60 output tokens per command, after subtracting the 8,686 input tokens the `opencode run` agent prompt adds to each call. What the plugin's direct call adds itself was not measured.
- **Search cost:** 3 to 5% more returned text at 8 hits; median latency 52 ms before and after (V6b on CPU). The store grew from 122 to 128 MB, including the schema v8 and v9 columns.
- **Live check:** a private OpenCode 2.6.7 server with the plugin and Luna stored the summary of a command about 2 seconds after the turn; search found the command and the summary was not in the hit.
- **Limits:** one developer, two projects, one summarizing model in the finished build, which also wrote half of the queries; search accuracy only, answers were not measured.

## Subagent pointer to memory_search (2026-12-22)

The OpenCode adapter gives a subagent a digest of the parent session. The change adds one sentence to that frame: when the task depends on an earlier result that is in neither the summary nor the workspace, call `memory_search` before guessing.

- **Setup:** OpenCode with the adapter before and after the change, throwaway daemons on a copy of the 23,832-segment store (V6b), an empty Git folder as project, access outside it denied. A parent was told to hand one question to a `general` subagent word for word. 20 questions on stored facts, Haiku 5.5 and GPT-6 Luna (both medium), so 40 runs per arm.
- **Searched:** 24 of 40 subagents before, 37 of 40 after. Tool calls per subagent fell from 5.4 to 4.2.
- **Correct answers:** 50% before, 75% after (+25, paired 95% interval +10 to +42). The other model judged each answer against the stored fact without knowing the arm.
- **Self-contained tasks:** 8 small tasks, 16 runs per arm: no subagent searched in either arm.
- **Limits:** small samples, questions that name past work openly, and a fresh parent whose digest held only the question. In real sessions 0 of 57 subagents had searched, mostly because their prompts already held what they needed, so the everyday gain will be smaller.

## Automatic recall (2026-12-24)

The OpenCode adapter calls `POST /v1/recall` once for each message the developer types. When the best project memory is a strong match, up to 4 memories are inserted before the typed text; otherwise nothing is added. No model other than the embedder is involved.

- **Setup:** OpenCode with the v0.8.1 plugin and daemon against the same with recall, both with the project primer and the memory hint, on a copy of the 23,832-segment store (V6b). Haiku 5.5 and GPT-6 Luna (both medium), one run per message, model and arm, 1,652 runs. The other model judged each reply without knowing the arm. The rules for turning recall on by default were written before any reply was scored, the gate and wording were chosen on separate dev messages, and the holdout was run once.

| Holdout messages | Correct, v0.8.1 | Correct, recall | Change (95% interval) | Wrong | Tool calls | Input tokens |
| --- | --- | --- | --- | --- | --- | --- |
| Questions about earlier work (150) | 59.0% | 76.3% | +17.3 [+11.3, +23.0] | 20.7% to 12.7% | 3.3 to 0.9 | 76.0k to 31.5k |
| Work requests that need a stored fact (147) | 36.4% | 51.4% | +15.0 [+9.2, +20.4] | 9.9% to 6.8% | 3.6 to 1.9 | 93.0k to 53.7k |
| Both | 47.8% | 64.0% | +16.2 [+12.1, +20.2] | 15.3% to 9.8% | 3.4 to 1.4 | 84.4k to 42.5k |
| Unrelated messages (116) | 57.8% | 58.6% | +0.9 [-7.3, +9.5] | 0.4% to 1.3% | 1.6 to 1.4 | 38.1k to 34.4k |

- **When it adds text:** 87% of the questions, 44% of the work requests, 3.4% of the unrelated messages. On work requests where it stayed silent the change was +3.7 points; where it added text, +29.3.
- **Real messages:** on 162 real turns it added text to 17%. Two models graded 23 of those: 74% had at least one useful excerpt. The five-word minimum was added after seeing these turns, so this is not an independent check.
- **Latency:** 31 ms median and 44 ms p95 on the 23,832-segment store on an idle CPU; 46 ms and 68 ms with 10 agents running at once. All 826 calls succeeded.
- **Default Arctic Embed S:** the same 1,652 runs were repeated with Arctic, with rules written before the run and nothing changed in the build:

| Holdout messages, Arctic | Correct, v0.8.1 | Correct, recall | Change (95% interval) | Wrong | Tool calls | Input tokens |
| --- | --- | --- | --- | --- | --- | --- |
| Questions about earlier work (150) | 61.7% | 75.3% | +13.7 [+7.7, +19.7] | 19.3% to 16.7% | 3.0 to 1.1 | 73.4k to 32.5k |
| Work requests that need a stored fact (147) | 41.5% | 49.3% | +7.8 [+1.7, +13.9] | 10.2% to 6.8% | 3.6 to 2.1 | 88.1k to 54.7k |
| Both | 51.7% | 62.5% | +10.8 [+6.4, +15.2] | 14.8% to 11.8% | 3.3 to 1.6 | 80.7k to 43.5k |
| Unrelated messages (116) | 56.9% | 57.3% | +0.4 [-8.2, +9.1] | 0.4% to 2.2% | 1.9 to 1.5 | 41.4k to 36.0k |

  It added text to 80% of the questions, 46% of the work requests and 3.4% of the unrelated messages. All 5 wrong replies on unrelated messages came from messages without added text. On work requests with Luna alone the change was +1.4 [-6.8, +9.5]. In search terms, the fact is in the added text for 66% of 1,422 questions and 37% of 147 work requests (V6b 77% and 33%).
- **Search is unchanged:** v0.8.1 and this build returned the same 12 results in the same order for all 314 holdout queries tried, with both embedders, at the same speed (about 35 ms median, 48 ms p95) and the same daemon memory (about 241 MB).
- **Limits:** one developer's projects, and test messages written to depend on a stored fact, so everyday gains will be smaller. The interval on unrelated messages is wide, although 224 of those 232 replies got no added text. Recall missed more than half of the work requests: for about 16% of them the fact never reaches the search candidates.

## Shorter search results (2026-12-24)

The OpenCode `memory_search` tool now heads each result with `[n] kind date minute path` instead of also printing the session id and milliseconds, no longer repeats the query, and replaces lines of 40 or more characters that an earlier result already showed with `[lines shown above]`. The results and their order are unchanged.

- **Setup:** 300 agent-written questions with their real 12 results (V6b, project scope). Gemini 4 Hydrogen (medium) answered each question once per layout. Haiku 5.5 and GPT-6 Luna each judged all 900 replies against the stored fact without seeing the layout. Rules were written before scoring: at least 5% fewer characters, at most 1 point fewer correct replies, and an interval not below -4 points; the shorter of two passing layouts is used.

| Layout | Characters per search | Correct, Haiku judge | Change | Correct, Luna judge | Change |
| --- | --- | --- | --- | --- | --- |
| Before | 14,476 | 74.7% | | 79.3% | |
| Short headers | 13,595 (-6.1%) | 76.0% | +1.3 [-1.3, +4.0] | 80.3% | +1.0 [-2.0, +4.0] |
| Short headers, no repeated lines (used) | 12,352 (-14.7%) | 75.7% | +1.0 [-2.0, +4.0] | 79.0% | -0.3 [-3.3, +2.7] |

- **Second judge:** added after the Haiku result and before any Luna verdict, because judging 169 of the questions a second time had moved the used layout from -3.0 to +0.6 points. With the first verdicts for those 169 it would be at -1.0, on the limit.
- **Limits:** one answering model, one developer's store, and answers from given results, not agent runs. This shows no measurable loss, not a gain. In at least one reply the model took `[lines shown above]` for missing text.
- **Not changed:** MCP and `memento search --framed` keep the session id, because `memory_digest` and `memory_continue` take one.

## Recall that speaks up more often (2026-12-24)

Released in v0.10.0. v0.9.0 showed the needed fact on 41% of work requests although search had it in the first 4 results for about 62%. Recall now uses a cutoff of 0.05 instead of 0.35 and 6 memories instead of 4, ranks earlier user messages and to-do lists below the agent's own notes, and puts near copies behind other hits. `/v1/search` is unchanged.

- **Setup:** v0.9.0 against this build, same plugin, on a copy of the 23,832-segment store. New work requests (268), unused questions (120) and unrelated messages (150), locked before any tuning result. Settings were chosen on other messages, the rules were written first, and the test was run once.
- **Fact in the added text** (exact wording):

| Messages | V6b, v0.9.0 | V6b, new | Change (95% interval) | Arctic Embed S, v0.9.0 | Arctic Embed S, new | Change (95% interval) |
| --- | --- | --- | --- | --- | --- | --- |
| Work requests (268) | 41.4% | 61.6% | +20.1 [+15.7, +25.0] | 37.3% | 59.7% | +22.4 [+17.2, +27.2] |
| Other unused questions (1,302) | 76.3% | 85.6% | +9.3 [+7.5, +11.1] | 65.4% | 78.4% | +13.1 [+11.1, +15.1] |

- **Agent replies**, V6b, Haiku 5.5 and GPT-6 Luna (both medium), 1,836 runs, each judged by the other model without knowing the build:

| Messages | Correct, v0.9.0 | Correct, new | Change (95% interval) | Confidently wrong |
| --- | --- | --- | --- | --- |
| Work requests (268) | 42.5% | 47.8% | +5.0 [-0.4, +10.4] | 9.0% to 8.7% |
| Questions (120) | 78.7% | 85.4% | +8.8 [+2.5, +15.4] | 6.7% to 7.3% |
| Both (388) | 53.8% | 59.6% | +6.2 [+2.1, +10.6] | 8.3% to 8.3% |
| Unrelated (150) | 64.8% | 66.5% | +0.7 [-8.0, +9.3] | 0.4% to 0.9% |

- **One rule failed:** the change on work requests had to have an interval above zero, and it starts at -0.4. The other rules passed. The gain on work requests is therefore likely but not shown.
- **Why so little of +20 becomes +5:** only 76 of 391 work request pairs newly got the fact. With the fact in the text, replies are right 59% of the time.
- **When it adds text:** 86% of the work requests, 99% of the questions and 35% of the unrelated messages (5% before), about 6,900 characters each on the unrelated ones.
- **Latency:** p95 62 ms against 59 ms on a CPU.
- **Limits:** one developer's projects; Luna finished 760 of its 1,076 runs because of a usage limit, and counts only where both builds finished; no agent runs with Arctic Embed S; agents could read but not run or edit.

## Lessons from real sessions (2026-12-24)

Released in v0.10.0. All real `memory_search` calls outside test folders on one developer's machine (48 calls, 54 queries, 11 sessions) were replayed on copies of the live store, each cut to the moment of its search (V6b, 12 results, old and new daemon and plugin).

- **Saving a note:** `memory_note` with a new key embedded the current note of every other key again. On a copy of the live store (about 15,000 segments), 25 notes took a median of 5,169 ms each before and 49 ms after, with identical answers, also with the hint threshold lowered to 0.4 so that 9 of them got a hint.
- **Named notes:** 11 of the 54 queries contain the exact key of an existing note. That note now comes first and whole; one of them was not in the first 16 results before. In OpenCode at most 3 other results follow, and replaced versions are cut to 200 characters.

| | Before | After |
| --- | --- | --- |
| Characters per search, all 54 | 10,798 | 9,135 (-15%) |
| Characters per search, the 20 that change | 11,771 | 7,279 (-38%) |
| Answer in the text, those 20, Haiku 5.5 and GPT-6 Luna, two passes each | 20 of 20 | 20 of 20 |
| Search time, median and p95 | 39.6 / 55.5 ms | 40.9 / 58.1 ms |

- **Tried and dropped, results still in the conversation:** leaving them out made Haiku find an answer in 43 of 54 searches instead of 48 (Luna 44 instead of 42). An agent that searches for something it has seen wants that result.
- **Tried and dropped, recall for short messages:** for 54 real messages such as "yes" or "proceed", recall was asked with the end of the agent's previous reply plus the message. It would speak on all of them and be useful on 40%, against 75% for longer messages, and no cutoff separates the two.
- **Limits:** one developer and few searches; the judges read the results, no agent used them. The 300 questions of the layout test above contain no keyed notes and do not change.

## Project primer with automatic recall in new chats (2026-12-25)

Does the project primer add anything when automatic recall is already on?

- **Date and environment:** 2026-12-25; OpenCode with the v0.9.0 plugin, daemon built from `1719c284a2cf`, V6b embedder (private, not released). `claude-agent/haiku#high`, 300 one-message chats, one run each. Harness: `feedback/primer_bench.py` in my-embedder.
- **Data:** Four generated projects (panenku, kelaskuis, struk, jadwalin), built by Haiku agents and a simulated developer. Three points in time per project, always between two chats, gave 12 situations. The store and the repository were rolled back to each point.
- **Messages:** 60, written by the maintainer's agent before any run. Per situation: one "continue" opener, one fact from the last chat, one older fact, one fact that had changed, and one unrelated request.
- **Setups:** primer only, recall only, both, neither (`memory_search` and the memory hint still available), and memento off. The agent could read files and search memory, but not edit or run commands.
- **Scoring:** Judged blind by Gemini 4 Neon and separately by Haiku. They agreed on "correct" for 298 of 300 replies. The rule was fixed before the run: the primer helps only if the 95% interval of both minus recall is above 0 on the 48 memory messages. Intervals resample the 12 situations.

| Correct (Gemini judge) | Primer | Recall | Both | Neither | Off |
| --- | --- | --- | --- | --- | --- |
| "Continue" openers (12) | 8 | 4 | 9 | 5 | 1 |
| Fact from the last chat (12) | 12 | 9 | 11 | 10 | 3 |
| Older fact (12) | 10 | 10 | 10 | 11 | 5 |
| Changed fact (12) | 10 | 12 | 11 | 10 | 10 |
| All memory messages (48) | 40 | 35 | 41 | 36 | 19 |
| Unrelated request (12) | 12 | 12 | 12 | 12 | 12 |

| Difference on the 48 memory messages | Points | 95% interval |
| --- | --- | --- |
| Both minus recall | +12.5 | [+0.0, +25.0] |
| Primer minus neither | +8.3 | [-4.2, +20.8] |
| Recall minus neither | -2.1 | [-12.5, +8.3] |
| Neither minus off | +35.4 | [+22.9, +50.0] |

- **Verdict:** Not proven by the rule, because the interval touches 0 (Haiku judge: +10.4 [-2.1, +22.9]). The primer stays opt-in. The gain sits in "continue" openers and last-chat facts, and there was none for older or changed facts.
- **Recall and "continue":** automatic recall inserted nothing for any of the 12 "continue" openers, since such a message has nothing to search for. It inserted text for 15 of the 36 fact questions.
- **Cost:** mean input per chat was 38.9k tokens with both and 39.0k with recall only.
- **Caveats:** Twelve messages per type is too few for conclusions per type. The agent had no shell, so memento off could not read the Git history. One changed-fact question was ambiguous (the project has two iteration caps); without it, both minus recall is +14.9 [+4.2, +25.0], which was found after the run and does not count for the rule. Eleven chats whose recall took over 1.3 s on the busy machine were rerun one at a time before scoring. The projects are generated, not real work.

### Second test: primer for every chat or only for "continue" (2026-12-26)

The first test left two questions open: does a primer help in every new chat, and does it help when a chat opens with "continue"?

- **Setup:** as above, with 36 new points between chats in six generated projects (warung, struk, jadwalin, kelaskuis, panenku, kilat), 180 new messages, and only two setups: recall only, and primer with recall. 360 one-message chats. None of the first 12 points were reused.
- **Rules, fixed before the run:** A, the primer helps in every new chat if the 95% interval of the difference is above 0 on the 144 memory messages and unrelated requests lose at most 2 of 36. B, it helps for "continue" openers if the interval is above 0 on those 36 messages.
- **Scoring:** Gemini 4 Neon, blind, is the headline. Haiku agreed on "correct" for 352 of 360 replies. Six messages with a recall over 1.3 s were rerun before scoring.

| Correct | Recall only | Primer and recall | Difference (95% interval) |
| --- | --- | --- | --- |
| "Continue" openers (36) | 11 | 29 | +50.0 [+30.6, +69.4] |
| Fact from the last chat (36) | 33 | 34 | +2.8 [-8.3, +13.9] |
| Older fact (49) | 43 | 33 | -20.4 [-32.1, -8.7] |
| Changed fact (23) | 23 | 23 | 0.0 |
| All memory messages (144) | 110 | 119 | +6.2 [-0.7, +12.5] |
| Unrelated request (36) | 36 | 36 | 0.0 |

- **Rule A failed, rule B passed.** The Haiku judge puts A at +7.6 [+0.7, +14.6] and B at the same +50.0 [+30.6, +69.4].
- **Why older facts got worse:** with a primer the agent searches memory less. It searched on 19 of 49 older-fact questions, against 28 without a primer. In 10 of the 11 questions that were lost, the run without a primer had searched; with a primer 3 of those 11 did. There was no rule for this group, so treat its size as an estimate; both judges give the same numbers.
- **Cost:** mean input per chat was 43.1k tokens with the primer and 43.5k without.
- **Decision:** the primer should not be on for every new chat. Adding it only when a chat opens with "continue" fits the evidence.
- **Caveats:** generated projects and one model. The six projects are the real source of variety, not the 36 points. The agent could not run commands and saw a one-commit copy of the project, and some replies refused to continue for that reason.

## Asking in another language (2026-12-26)

- **Setup:** the 72 older and changed facts of the test above, asked once in English and once in casual Indonesian against the same English memories. Private V6b embedder, project scope, raw message as the query, exact answer text. This is the worst case, since agents usually rewrite the query.

| Answer found | English | Indonesian |
| --- | --- | --- |
| First result | 33 of 72 | 8 of 72 |
| Top 8 | 63 of 72 | 25 of 72 |
| Automatic recall held the answer | 6 of 72 | 0 of 72 |

- **Top 8 difference:** -52.8 points [-65.3, -40.3]. The default Arctic Embed S and agent-written queries were not tested.
- **Same language on both sides:** on 97 older questions about sandbox sessions, the labelled source was in the top 8 for 20 of 21 English, 24 of 28 mixed and 32 of 48 Indonesian questions. The questions differ per language, so this only describes the set.

## How often agents need stored command output (2026-12-26)

Command output is the weakest search area. This check sizes how much that matters in use.

- **Setup:** 109 of the 111 `memory_search` calls that agents (Haiku 5.5 high) made in seven generated projects; two returned no results that could be parsed. Gemini 4 Neon and Haiku judged separately which results the final reply took a fact from, and which of those were the only result with that fact.

| Searches (109) | Gemini | Haiku | Both |
| --- | --- | --- | --- |
| Used a command result | 58 | 55 | 51 |
| A command result was the only source | 32 | 30 | 24 |

- **By hand, on the 24 that both judges picked:** in 16 the result was repository state (git status, commits, source code) that the agent can look up again. In 8 it was the output of a run, such as a measurement. That is about 7% of all searches.
- **Reading:** command results are used often but are rarely the only place for something that can't be checked again. Better ranking for command output is low priority.
- **Caveats:** one reader sorted the 24. The judges saw the first 1,100 characters of each result, so "only source" is likely too high. Facts that search missed are not counted, which makes the real need larger. The share varies by project (95% interval of the Gemini share, resampling projects: 18% to 40%).

## Whole projects with and without memento (2026-12-26)

Five generated projects were built with memento and then built again without it, from the same task list. Does the agent remember more, and what does the whole run cost?

- **Setup:** OpenCode 2.6.7 with the plugin and daemon from `1719c284a2cf`, V6b embedder (private, not released), automatic recall on, idle resume and memento compaction on, project primer only through `/memento-new`. `claude-agent/haiku#high` as orchestrator and `#low` for subagents. A simulated developer wrote the messages. One run per project and version.
- **Order:** the memento version ran first with a free simulated developer. The version without memento followed its script: the same tasks, decided values and memory questions, with work messages adapted to the other agent's replies.
- **Memory questions:** 54 pairs about 40 decided facts, with identical wording and expected value, asked inside the running projects. Two questions that did not ask for the expected fact were dropped before scoring. Judged blind by Gemini 4 Neon (headline) and by Haiku (+25.9 [+11.3, +41.8] over all pairs). Intervals resample projects and facts together.

| Correct (Gemini judge) | With | Without | Difference (95% interval) |
| --- | ---: | ---: | --- |
| All memory questions (54) | 46 | 30 | +29.6 [+16.0, +44.8] |
| Fact only said in chat (29) | 24 | 10 | +48.3 [+27.6, +70.4] |
| Fact also visible in the project files (25) | 22 | 20 | +8.0 [+0.0, +20.8] |

Whole-run cost at Haiku 5.5 list prices, including subagents and compactions:

| Project | With | Without | Requests, with / without |
| --- | ---: | ---: | ---: |
| struk | $2.41 | $1.11 | 1.43 |
| jadwalin | $3.67 | $2.75 | 1.17 |
| kelaskuis | $17.29 | $21.50 | 0.88 |
| panenku | $10.77 | $12.62 | 0.94 |
| kilat | $8.09 | $6.00 | 1.39 |
| **Total** | **$42.23** | **$43.97** | 1.03 |

- **Cost verdict:** a tie. Resampling the projects gives -16% to +48%, and the same tokens at Opus 5.6 or Sonnet 5.6 prices would cost 6.5% more with memento. The cost of a run follows its number of requests; per turn, the two differences correlate at 0.81-0.93.
- **What memento adds and saves:** about $1.20 for memory-only requests, the text at the start of a chat, and search results carried along (recall text not counted), against $0.46 less for compaction summaries.
- **Steps by kind of message:**

| Kind of message | Messages, with / without | Requests, with | Requests, without |
| --- | ---: | ---: | ---: |
| Memory questions (identical) | 60 / 60 | 218 | 326 |
| Work and other scripted messages | 285 / 285 | 7,708 | 7,893 |
| Follow-ups ("yes", "proceed") | 62 / 38 | 1,461 | 789 |
| Restart after a stall | 0 / 1 | 0 | 96 |

- **Unequal follow-ups:** the copy skipped follow-ups that no longer fit the other agent's reply, so the memento version got 24 more messages that can start work. Cost and anything built are therefore not a fair comparison. Leaving out follow-ups and the restart gives $36.24 against $39.58, but that cut was chosen after the run.
- **Not tested:** the versions without memento had no planned long breaks (kilat with memento had three of 65 minutes) and neither version switched models or harnesses. The simulated developer often repeated decided values in work messages. How often a real user has to repeat something was not counted.
- **Old plugin:** these runs predate the prompt cache fix for subagent summaries, which wasted roughly 1% of the cost with memento.
- **Search accuracy is not claimed here:** a wrong answer can come from an agent that never searched, a fact that was never stored, or a correct hit that was used badly.

## Fair test: the same builds with and without memento (2026-12-27)

A repeat of the comparison above without its unequal messages. How often must the user repeat or correct something they already said, do the tasks work, and what does it cost? The rules were written before the first run, changes are logged with reasons, and a trial pair that found problems does not count.

- **Setup:** OpenCode 2.6.7, plugin from `2ee5114e479f`, daemon from `1719c284a2cf`, default embedder (Arctic Embed S), automatic recall, idle resume and memento compaction on, project primer off. `claude-agent/haiku#high` as orchestrator and `#low` for subagents. Without memento: no plugin, OpenCode's own compaction.
- **Builds:** two projects (struk, a receipt tool in JavaScript, and jadwalin, a shift planner in Python), three builds per version, 12 in total. Each build had its own folder, server and, with memento, an empty store. The two builds of a pair ran at the same time.
- **Messages:** one fixed script of 40 messages in 8 chats per project, sent word for word in both versions, with three breaks of 65 minutes. Chat lengths and breaks follow the developer's real OpenCode use; references to earlier decisions are more frequent than in real use.
- **Repeats:** a checker (GPT-6 Luna, not told the version) decided when the user had to repeat a fact or correct a value, with the same fixed wording in both versions.
- **Checks:** same messages, chats, breaks and models in all pairs, no technical failures, and no build without memento used it.

**Main measure.** 13 moments per build where a message relies on a fact from an earlier message, 78 per version. A moment fails if a popup or the first reply asks for the fact, or a wrong value is used. Judged blind by Gemini 4 Neon with memory words masked; all 156 rulings were read by hand and none is clearly wrong. Intervals resample the 26 moments.

| Failed moments | With | Without | Difference (95% interval) |
| --- | ---: | ---: | --- |
| All (78) | 6 (7.7%) | 26 (33.3%) | -25.6 [-42.3, -10.3] |
| Fact only said in chat (54) | 4 (7.4%) | 26 (48.1%) | -40.7 [-59.3, -24.1] |
| Fact already in the code (24) | 2 (8.3%) | 0 (0.0%) | +8.3 [+0.0, +25.0] |

- The live checker agrees in direction: 10.3% against 35.9% (-25.6 [-41.0, -11.5]), with the same pass or fail as Gemini on 150 of 156. Resampling the six build pairs instead of moments gives [-37.2, -12.8].
- Per build, failed moments of 13: struk 2, 2, 0 with and 5, 2, 2 without; jadwalin 1, 1, 0 with and 5, 6, 6 without. One of the six pairs is a tie.
- The user repeated or corrected something 11 times with memento and 31 times without, over 240 messages each.
- **Why (looked up after the scores were known):** facts only said in chat, split by whether the project files already contained them at that moment. Written down: 21 of 21 right with, 28 of 28 without. Not written down: 29 of 33 right with, 0 of 26 without. Two of the three struk builds without memento did well because the agent kept a notes file on its own.
- **Failures with memento:** in four, automatic recall stayed silent and the agent asked before searching (the same two facts about people in two builds). In the other three moments with silent recall the agent searched first and was right. In the last two the agent knew the file name but trusted its own code, which used another one.

**Cost** at Haiku 5.5 list prices, including subagents:

| Build pair | With | Without | Without the surcharge above 100k |
| --- | ---: | ---: | ---: |
| struk 2 | $1.12 | $1.75 | -4% |
| struk 3 | $1.27 | $1.69 | -3% |
| struk 4 | $1.29 | $1.84 | -15% |
| jadwalin 1 | $1.06 | $1.69 | -12% |
| jadwalin 2 | $1.26 | $2.79 | -34% |
| jadwalin 3 | $1.02 | $2.12 | -27% |
| **Total** | **$7.02** | **$11.88 (-41%)** | **-17%** |

- Haiku costs five times as much for requests above 100,000 tokens. That surcharge is about 78% of the saving, so models without such a step should expect something closer to the last column. memento compacted 9 times; OpenCode never did, with contexts up to 168k tokens. The three messages after a break cost $0.91 against $3.07. Someone who compacts by hand would see less of this.
- Tokens, including subagents and thinking: 194.9M against 245.3M (-21%), of which 179.8M against 227.6M were read from the cache, 11.0M against 12.9M written to it, and 4.1M against 4.8M output. By project: struk 101.1M against 112.3M, jadwalin 93.8M against 133.0M. Requests above 100,000 tokens: 262 against 640.
- Requests: 3,144 against 3,604. Working time of the agents including repeats: 443 against 450 minutes.

**Tasks.** Every script task was scored 0, 1 or 2 by blind judges that ran the code, 204 per version; remembered values are left out of the task texts. Gemini 4 Neon: 98.5 with against 97.3 without (+1.2 [-1.0, +3.7]), 198 against 194 fully working. GPT-6 Luna: 97.1 against 95.1 (+2.0 [-1.0, +5.1]), with the same score as Gemini on 386 of 408. No measurable difference, and little room for one with nearly all tasks working in both versions.

- **Limits:** two small generated projects, one model, scripted messages in English, and three builds per version. The references are denser than in real use, so the share of failed moments does not carry over to real chats. The version without memento had no notes rule in its agent files; a project where the agent writes every decision down would gain less.
- **Side finding:** Haiku sometimes does a feature request once by hand instead of building it, in both versions. In two builds with memento this caused the two wrong file names above.
- Search accuracy is not claimed here. A right answer can come from recalled text, a digest, a search or the project files.

## Recall fallback when nothing matches strongly (2026-12-27)

Released in v0.10.0. In the fair test the agent asked for facts that memento had stored, each time after automatic recall had stayed silent. Such facts are often said in passing ("btw Ibu Sri is the one who print the report every month") and exist only as user messages, which recall ranks low. Now, when no match is strong, the daemon adds up to 6 short memories, first the closest things the user said or decided, with a note to search before asking or choosing a value.

- **Setup:** the real chats of the fair test, continued from just before the message on copies of the chat database, the memory store and the project files. OpenCode 2.6.7, Haiku 5.5 (high, subagents low), Arctic Embed S, stores of 384 to 933 segments. Four messages that rely on a stored person in 7 builds (14 cases), two runs each. Rules were written before the scored runs; changes are logged.
- **Scoring:** a run is right when the agent uses the stored value without asking. GPT-6 Luna judged each run. It marked some replies wrong that did use the right person, so a run also counts when the reply contains the name; the count in brackets is without that correction.

| Version | Right | Change (95% interval) |
| --- | --- | --- |
| Before | 13 of 28 (11) | |
| Memory hint also says to search before asking | 18 of 28 (17) | +18 [+4, +36] |
| Note after a silent recall, without memories | 20 of 27 (18) | +25 [+0, +46] |
| Question popup held back until memory was searched | 20 of 28 (19) | +25 [+7, +43] |
| Both of the above | 23 of 28 (21) | +36 [+14, +57] |
| Closest user statements added (prototype) | 26 of 28 (26) | +46 [+14, +75] |
| **Finished build** | **27 of 28 (23)** | **+50 [+21, +79]** |

- **Facts removed from the store** (12 cases, one run each): the finished build asked in 8 and in 4 left the name blank, made it an option or fell back to the computer's login name; before, 5 and 7. Neither presented a made-up name as decided.
- **Offline, all 280 messages of the 7 builds:** recall was silent on 133 and now adds text to 42 of them (about 1,800 characters); the others are mostly in a project's first chat, where everything is still visible. The fact is in the text at all 10 silent moments that need one. Strong recalls are unchanged.
- **Large store** (23,832 segments, messages of the test above): silent on 26 of 268 work requests, where the added text holds the fact in 6, and on 95 of 150 unrelated messages, of which 94 now get text. About 3,500 characters each, half of a strong recall. Median 101 ms against 57 ms for a strong recall.

**Does the extra text hurt when it is not needed?** The 94 unrelated messages and 26 work requests of the large store that now get it, installed version against the finished build, read-only agents, Haiku 5.5, GPT-6 Luna judging without knowing the version. One round decided by the rule; two more rounds of the first and four of the second were added because the intervals were wide, and are pooled here.

| Messages | Correct | Change (95% interval) | Confidently wrong | Change (95% interval) |
| --- | --- | --- | --- | --- |
| Unrelated (94, 282 replies per version) | 66.7% to 62.8% | -3.9 [-11.7, +3.9] | 1.4% to 1.1% | -0.4 [-2.1, +1.4] |
| Work requests (26, 130 replies per version) | 22.3% to 28.5% | +6.2 [-5.4, +17.7] | 10.8% to 16.2% | +5.4 [-2.3, +13.8] |

- Agents searched memory on their own less often: 5.4% against 17.7% of the work requests. Input tokens did not rise (57.8k against 75.2k per work request, 46.0k against 50.6k per unrelated message).
- **Limits:** four different messages, all about a person, in two small generated projects. The gain in large real projects is not measured, and small harm there is not ruled out.

## Wording of past requests in the digest (2026-12-27)

Released in v0.10.0. The digest called every past request "already handled", although memento does not know that. In one long generated project a postponed request ended up under that label and was never built. The heading is now "Past user requests", and the framing says they are history, not tasks to start again, and that the digest does not record whether each one was finished.

- **Setup:** 81 real compaction texts of generated projects, the agent's last reply and one user message, Haiku 5.5 without tools, one reply per prompt, judged by Haiku 5.5 (high) without knowing the wording. Rules were written first.

| | "Already handled" | New wording | Change (95% interval) |
| --- | --- | --- | --- |
| Asked what is unfinished, names an unfinished request planted in the digest | 51 of 81 | 59 of 81 | +9.9 [+1.2, +18.5] |
| Real next message, reply starts older work nobody asked for (lower is better) | 12 of 81 | 10 of 81 | -2.5 [-11.1, +6.2] |

- A third wording that puts "finished or not is not recorded" in the heading gave +8.6 [-1.2, +18.5] and was dropped.
- **Limits:** the request is planted, the question asks for unfinished work directly, and a request that no longer fits the digest is still only found by search.
