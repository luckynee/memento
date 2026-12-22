import { expect, test } from "bun:test";
import { DEFAULT_COMPACTION_TAIL_CHAR_BUDGET, DEFAULT_HOOK_FLUSH_TIMEOUT_MS, MIN_COMPACTION_TAIL_CHAR_BUDGET, resolveOptions } from "../src/options";
test("validates adapter options", () => {
    const defaults = resolveOptions({ tailUserTurns: 0, tailCharBudget: -1, digestBudget: 1.5, enabled: "no", harness: "" });
    expect(defaults).toMatchObject({ tailUserTurns: 3, tailCharBudget: 40000, enabled: true, reconcile: true, harness: "opencode" });
    expect(defaults.digestBudget).toBeUndefined();
    expect(resolveOptions({ enabled: false, reconcile: false, harness: "custom", tailCharBudget: 99 })).toMatchObject({ enabled: false, reconcile: false, harness: "custom", tailCharBudget: 99 });
    expect(resolveOptions({})).toMatchObject({ subagentMemory: "digest", subagentMemoryAgents: {} });
    expect(resolveOptions({}).subagentDigestBudget).toBeUndefined();
    expect(resolveOptions({}).compaction).toBe("native");
    expect(resolveOptions({}).activityLog).toBe(true);
    expect(resolveOptions({}).hookFlushTimeoutMs).toBe(DEFAULT_HOOK_FLUSH_TIMEOUT_MS);
    expect(resolveOptions({ activityLog: false }).activityLog).toBe(false);
    expect(resolveOptions({ activityLog: "/custom/activity.jsonl" }).activityLog).toBe("/custom/activity.jsonl");
    expect(resolveOptions({ activityLog: "" }).activityLog).toBe(true);
    expect(resolveOptions({ compaction: "native" }).compaction).toBe("native");
    expect(resolveOptions({ compaction: "memento" }).compaction).toBe("memento");
    for (const value of ["other", true, null]) {
        expect(resolveOptions({ compaction: value }).compaction).toBe("native");
    }
    expect(resolveOptions({ subagentMemory: "digest", subagentDigestBudget: 42 })).toMatchObject({ subagentMemory: "digest", subagentDigestBudget: 42 });
    expect(resolveOptions({
        subagentMemory: "filtered",
        subagentMemoryAgents: { coder: "digest", reviewer: "filtered", private: "off", bad: "on", invalid: null },
    })).toMatchObject({ subagentMemory: "filtered", subagentMemoryAgents: { coder: "digest", reviewer: "filtered", private: "off" } });
    for (const value of [null, "digest", [], true]) {
        expect(resolveOptions({ subagentMemoryAgents: value }).subagentMemoryAgents).toEqual({});
    }
    for (const value of ["on", true, null]) {
        expect(resolveOptions({ subagentMemory: value }).subagentMemory).toBe("digest");
    }
    for (const value of [0, -1, 1.5, "42", Infinity, Number.MAX_SAFE_INTEGER + 1]) {
        expect(resolveOptions({ digestBudget: value }).digestBudget).toBeUndefined();
        expect(resolveOptions({ subagentDigestBudget: value }).subagentDigestBudget).toBeUndefined();
    }
    expect(resolveOptions({ digestBudget: 42, subagentDigestBudget: 43 })).toMatchObject({ digestBudget: 42, subagentDigestBudget: 43 });
});

test("command summaries are opt-in and validate model references", () => {
    const resolved = (value: unknown) => resolveOptions({ commandSummaries: value }).commandSummaries;
    expect(resolveOptions({}).commandSummaries).toBeUndefined();
    expect(resolved({ model: "openai/gpt-6#fast", backfill: true }))
        .toEqual({ model: { providerID: "openai", id: "gpt-6", variant: "fast" }, backfill: true });
    expect(resolved({ model: "provider/model/with/slashes", backfill: "yes" }))
        .toEqual({ model: { providerID: "provider", id: "model/with/slashes" }, backfill: false });
    for (const value of [null, true, "openai/gpt-6", {}, [], { model: "" }, { model: "provider/" }, { model: "/model" }, { model: "provider/model#" }, { model: "provider/model#one#two" }]) {
        expect(resolved(value)).toBeUndefined();
    }
});

test("validates the positive integer hook flush timeout", () => {
    for (const value of [0, -1, 1.5, "1000", Infinity, Number.MAX_SAFE_INTEGER + 1]) {
        expect(resolveOptions({ hookFlushTimeoutMs: value }).hookFlushTimeoutMs).toBe(DEFAULT_HOOK_FLUSH_TIMEOUT_MS);
    }
    expect(resolveOptions({ hookFlushTimeoutMs: 2500 }).hookFlushTimeoutMs).toBe(2500);
});

test("validates the independent compaction budget", () => {
    for (const value of [0, -1, 1.5, 511, "16000", Infinity, NaN]) {
        expect(resolveOptions({ compactionTailCharBudget: value }).compactionTailCharBudget).toBe(DEFAULT_COMPACTION_TAIL_CHAR_BUDGET);
    }
    expect(resolveOptions({}).compactionTailCharBudget).toBe(24000);
    expect(resolveOptions({ compactionTailCharBudget: MIN_COMPACTION_TAIL_CHAR_BUDGET, tailCharBudget: 99 }))
        .toMatchObject({ compactionTailCharBudget: 512, tailCharBudget: 99 });
});

test("resume options are opt-in and validate positive finite thresholds", () => {
    expect(resolveOptions({}).resume).toBeUndefined();
    for (const resume of [false, null, [], "true", 1]) {
        expect(resolveOptions({ resume }).resume).toBeUndefined();
    }
    expect(resolveOptions({ resume: true }).resume).toEqual({ idleMinutes: 60, minContextTokens: 100000 });
    expect(resolveOptions({ resume: {} }).resume).toEqual({ idleMinutes: 60, minContextTokens: 100000 });
    expect(resolveOptions({ resume: { idleMinutes: 0.5, minContextTokens: 42.5 } }).resume)
        .toEqual({ idleMinutes: 0.5, minContextTokens: 42.5 });
    for (const value of [0, -1, Infinity, NaN, "5", null]) {
        expect(resolveOptions({ resume: { idleMinutes: value, minContextTokens: value } }).resume)
            .toEqual({ idleMinutes: 60, minContextTokens: 100000 });
    }
});

test("project primer is opt-in and validates thresholds", () => {
    for (const projectPrimer of [undefined, false, null, [], "true", 1]) {
        expect(resolveOptions({ projectPrimer }).projectPrimer).toBeUndefined();
    }
    expect(resolveOptions({ projectPrimer: true }).projectPrimer).toEqual({});
    expect(resolveOptions({ projectPrimer: { budget: 500, maxAgeHours: 1.5 } }).projectPrimer)
        .toEqual({ budget: 500, maxAgeHours: 1.5 });
    expect(resolveOptions({ projectPrimer: { budget: 500 } }).projectPrimer).toEqual({ budget: 500 });
    for (const value of [0, -1, Infinity, NaN, "5", null]) {
        expect(resolveOptions({ projectPrimer: { budget: value, maxAgeHours: value } }).projectPrimer)
            .toEqual({});
    }
});

test("memory hint is enabled only by true", () => {
    for (const memoryHint of [undefined, false, null, [], "true", 1, {}]) {
        expect(resolveOptions({ memoryHint }).memoryHint).toBe(false);
    }
    expect(resolveOptions({ memoryHint: true }).memoryHint).toBe(true);
});

test("record hint is enabled by default and disabled only by false", () => {
    expect(resolveOptions({}).recordHint).toBe(true);
    expect(resolveOptions({ recordHint: false }).recordHint).toBe(false);
    for (const recordHint of [undefined, null, [], "false", 0, true, {}]) {
        expect(resolveOptions({ recordHint }).recordHint).toBe(true);
    }
});
