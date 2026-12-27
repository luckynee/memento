import { expect, test } from "bun:test";
import { createAutoRecallController } from "../src/auto-recall";

function fixture(history: unknown[] = []) {
    const values = new Map<string, unknown>();
    const calls: unknown[] = [];
    const logs: unknown[] = [];
    const activity: unknown[] = [];
    let response: { recall: { text: string; ids: string[] } | null; confidence: number; fallback?: boolean } = {
        recall: { text: "<memento-recall>fact</memento-recall>", ids: ["memory-1"] },
        confidence: 0.9,
    };
    let reject = false;
    let hang = false;
    const controller = createAutoRecallController({
        enabled: true,
        harness: "opencode",
        project: "project",
        client: {
            async recall(request) {
                calls.push(request);
                if (reject) {
                    throw new Error("offline");
                }
                if (hang) {
                    return await new Promise(() => {});
                }
                return response;
            },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) { values.set(key, value); },
        },
        async loadContext() { return history; },
        now: () => 100,
        activity: { record(entry) { activity.push(entry); } },
        log(message) { logs.push(message); },
    });
    const event = (messages: Array<{ id: string; role: string; content: unknown[] }>) => ({
        sessionID: "session",
        system: [],
        messages,
    });
    return {
        values, calls, logs, activity, controller, event,
        setHistory(value: unknown[]) { history = value; },
        setNull() { response = { recall: null, confidence: 0 }; },
        setFallback() { response = { recall: { text: "<memento-recall>earlier</memento-recall>", ids: ["memory-2"] }, confidence: 0.01, fallback: true }; },
        fail() { reject = true; },
        timeout() { hang = true; },
    };
}

const typed = (id: string, text: string) => ({ id, type: "user", text, time: { created: 1000 } });
const user = (id: string, text: string) => ({ id, role: "user", content: [{ type: "text", text }] });
const texts = (message: { content: unknown[] }) => message.content.map((part) =>
    part && typeof part === "object" && "text" in part ? part.text : undefined);

test("injects before typed text after memento parts and reuses stored text", async () => {
    const f = fixture([typed("u1", " first ")]);
    const original = user("u1", "first");
    const event = f.event([{ ...original, content: [{ type: "text", text: "<memento-project-primer>p</memento-project-primer>" }, ...original.content] }]);
    const originalMessages = event.messages;
    await f.controller.onContext(event);
    expect(f.calls[0]).toMatchObject({ fallback: true });
    expect(texts(event.messages[0])).toEqual([
        "<memento-project-primer>p</memento-project-primer>",
        "<memento-recall>fact</memento-recall>",
        "first",
    ]);
    expect(originalMessages[0].content).toHaveLength(2);
    const recreated = createAutoRecallController({
        enabled: true, harness: "opencode", project: "project",
        client: { async recall() { throw new Error("must not call"); } },
        storage: { async get(key) { return f.values.get(key); }, async set(key, value) { f.values.set(key, value); } },
        async loadContext() { return [typed("u1", "first")]; }, now: Date.now, log() {},
    });
    const again = f.event([user("u1", "first")]);
    await recreated.onContext(again);
    expect(texts(again.messages[0])[0]).toBe("<memento-recall>fact</memento-recall>");
    expect(f.calls).toHaveLength(1);
});

test("records fallback recalls with the fallback outcome", async () => {
    const f = fixture([typed("u1", "first")]);
    f.setFallback();
    await f.controller.onContext(f.event([user("u1", "first")]));
    expect(f.activity[0]).toMatchObject({
        event: "recall",
        detail: { outcome: "fallback", segments: 1 },
    });
});

test("skips synthetic messages and recalls a second typed message excluding the first ids", async () => {
    const f = fixture([typed("u1", "first")]);
    await f.controller.onContext(f.event([user("u1", "first")]));
    expect(f.calls).toHaveLength(1);
    await f.controller.onContext(f.event([user("u1", "first"), user("synthetic", "background")]));
    expect(f.calls).toHaveLength(1);
    f.setHistory([typed("u1", "first"), typed("u2", "second")]);
    const event = f.event([user("u1", "first"), user("u2", "second")]);
    await f.controller.onContext(event);
    expect(f.calls).toHaveLength(2);
    expect(f.calls[1]).toMatchObject({ message: "second", exclude_ids: ["memory-1"] });
    expect(texts(event.messages[0])[0]).toContain("<memento-recall>");
    expect(texts(event.messages[1])[0]).toContain("<memento-recall>");
});

test("null, rejection and timeout freeze empty results", async () => {
    const f = fixture([typed("u1", "first")]);
    f.setNull();
    await f.controller.onContext(f.event([user("u1", "first")]));
    await f.controller.onContext(f.event([user("u1", "first")]));
    expect(f.calls).toHaveLength(1);
    expect(f.logs).toHaveLength(0);
    const failed = fixture([typed("u1", "first")]);
    failed.fail();
    await failed.controller.onContext(failed.event([user("u1", "first")]));
    await failed.controller.onContext(failed.event([user("u1", "first")]));
    expect(failed.calls).toHaveLength(1);
    expect(failed.logs).toHaveLength(1);
    const timedOut = fixture([typed("u1", "first")]);
    timedOut.timeout();
    await timedOut.controller.onContext(timedOut.event([user("u1", "first")]));
    await timedOut.controller.onContext(timedOut.event([user("u1", "first")]));
    expect(timedOut.calls).toHaveLength(1);
    expect(timedOut.logs).toHaveLength(1);
});

test("sets visibility boundary and skips finished old turns", async () => {
    const f = fixture([{ type: "compaction", time: { created: 2000 } }, typed("u1", "first")]);
    await f.controller.onContext(f.event([user("u1", "first")]));
    expect(f.calls[0]).toMatchObject({ visible_since: new Date(2000).toISOString() });
    const noCompaction = fixture([typed("u1", "first")]);
    await noCompaction.controller.onContext(noCompaction.event([user("u1", "first")]));
    expect(noCompaction.calls[0]).toMatchObject({ visible_since: new Date(1000).toISOString() });
    const old = fixture([typed("u1", "first"), { type: "assistant" }, typed("u2", "second")]);
    await old.controller.onContext(old.event([user("u1", "first")]));
    expect(old.calls).toHaveLength(0);
});

test("disabled controller does nothing", async () => {
    const f = fixture([typed("u1", "first")]);
    const disabled = createAutoRecallController({
        enabled: false, harness: "opencode", project: "project", client: { async recall() { throw new Error(); } },
        storage: { async get() { return undefined; }, async set() {} }, async loadContext() { return []; }, now: Date.now, log() {},
    });
    const event = f.event([user("u1", "first")]);
    await disabled.onContext(event);
    expect(event.messages[0].content).toHaveLength(1);
});

test("keeps earlier recalls in place when a synthetic message arrives", async () => {
    const f = fixture([typed("u1", "first")]);
    await f.controller.onContext(f.event([user("u1", "first")]));
    f.setHistory([typed("u1", "first"), { type: "assistant" }, { id: "s1", type: "synthetic", text: "done" }]);
    const event = f.event([user("u1", "first"), user("s1", "done")]);
    await f.controller.onContext(event);
    expect(texts(event.messages[0])[0]).toContain("<memento-recall>");
    expect(event.messages[1].content).toHaveLength(1);
    expect(f.calls).toHaveLength(1);
});

test("recalls a typed message that a synthetic message follows before any reply", async () => {
    const f = fixture([typed("u1", "first"), { id: "s1", type: "synthetic", text: "done" }]);
    const event = f.event([user("u1", "first"), user("s1", "done")]);
    await f.controller.onContext(event);
    expect(f.calls).toHaveLength(1);
    expect(texts(event.messages[0])).toEqual(["<memento-recall>fact</memento-recall>", "first"]);
});

test("overlapping requests share one call and both receive the text", async () => {
    const f = fixture([typed("u1", "first")]);
    const events = [f.event([user("u1", "first")]), f.event([user("u1", "first")])];
    await Promise.all(events.map((event) => f.controller.onContext(event)));
    expect(f.calls).toHaveLength(1);
    expect(events.map((event) => texts(event.messages[0])[0])).toEqual(Array(2).fill("<memento-recall>fact</memento-recall>"));
});

test("writes storage only when the stored recalls change", async () => {
    const f = fixture([typed("u1", "first")]);
    const writes: string[] = [];
    const set = f.values.set.bind(f.values);
    f.values.set = (key, value) => { writes.push(key); return set(key, value); };
    await f.controller.onContext(f.event([user("u1", "first")]));
    await f.controller.onContext(f.event([user("u1", "first")]));
    expect(writes).toEqual(["memento/recall/session"]);
    f.setHistory([typed("u2", "second")]);
    f.setNull();
    await f.controller.onContext(f.event([user("u2", "second")]));
    expect(JSON.parse(String(f.values.get("memento/recall/session")))).toEqual({ u2: { text: "", ids: [] } });
});

test("injectStored preserves recalls when a partial compaction event omits their messages", async () => {
    const f = fixture([typed("u1", "first")]);
    await f.controller.onContext(f.event([user("u1", "first")]));
    const partial = f.event([]);
    await f.controller.injectStored(partial);
    expect(f.values.get("memento/recall/session")).toBe(JSON.stringify({
        u1: { text: "<memento-recall>fact</memento-recall>", ids: ["memory-1"] },
    }));
    const later = f.event([user("u1", "first")]);
    await f.controller.onContext(later);
    expect(texts(later.messages[0])[0]).toBe("<memento-recall>fact</memento-recall>");
    expect(f.calls).toHaveLength(1);
});
