import { expect, test } from "bun:test";
import type { Plugin } from "@opencode/plugin";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { frameContinuation } from "../src/commands";
import plugin, { injectedMemoryText, projectKey } from "../src/index";
import { MEMORY_HINT } from "../src/memory-hint";
import { RECORD_HINT } from "../src/record-hint";
import { buildDigestText } from "../src/switch";

test("injection tracking excludes compaction summaries but keeps switch digests", () => {
    const digestPart = { type: "text", text: buildDigestText("old history") };
    const summary = { role: "user", id: "summary", content: [digestPart] };
    const summaryWithForkNotice = {
        role: "user",
        id: "summary-fork",
        content: [digestPart, { type: "text", text: "<fork-notice>Continue from parent</fork-notice>" }],
    };
    const switchedUser = {
        role: "user",
        id: "switched",
        content: [digestPart, { type: "text", text: "Current request" }],
    };
    expect(injectedMemoryText({ system: [], messages: [summary] })).toBeUndefined();
    expect(injectedMemoryText({ system: [], messages: [summaryWithForkNotice] })).toBeUndefined();
    expect(injectedMemoryText({ system: [], messages: [switchedUser] })).toContain("<memento-digest>");
    expect(injectedMemoryText({ system: [{ type: "text", text: buildDigestText("system digest") }], messages: [] })).toContain("<memento-digest>");
});

test("uses the canonical project path when available", () => {
    expect(projectKey({ id: "id", canonical: "/checkout" }, "/location")).toBe("/checkout");
    expect(projectKey({ id: "id", canonical: "" }, "/location")).toBe("id");
    expect(projectKey({ id: "id", canonical: null }, "/location")).toBe("id");
    expect(projectKey({ id: "id" }, "/location")).toBe("id");
    expect(projectKey({ id: "global", canonical: "/shared" }, "/location")).toBe("/location");
});

test("global project keys resolve directory symlinks", () => {
    const temporaryDirectory = mkdtempSync(join(tmpdir(), "memento-project-key-"));
    try {
        const directory = join(temporaryDirectory, "project");
        const alias = join(temporaryDirectory, "alias");
        mkdirSync(directory);
        symlinkSync(directory, alias, "dir");
        expect(projectKey({ id: "global", canonical: "/" }, alias)).toBe(realpathSync.native(directory));
    } finally {
        rmSync(temporaryDirectory, { recursive: true, force: true });
    }
});

test("global project keys resolve missing directories without throwing", () => {
    const temporaryDirectory = mkdtempSync(join(tmpdir(), "memento-project-key-"));
    try {
        const missingDirectory = join(temporaryDirectory, "missing");
        expect(projectKey({ id: "global" }, `${missingDirectory}//`)).toBe(resolve(missingDirectory));
    } finally {
        rmSync(temporaryDirectory, { recursive: true, force: true });
    }
});

test("memory search excludes only the latest real user message", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const registeredTools: Array<{
        name: string;
        execute(input: unknown, context: { sessionID: string; signal: AbortSignal }): Promise<{ content: string }>;
    }> = [];
    const originalFetch = globalThis.fetch;
    const calls: Record<string, unknown>[] = [];
    globalThis.fetch = (async (url, init) => {
        if (String(url).endsWith("/v1/search")) {
            calls.push(JSON.parse(String(init?.body)) as Record<string, unknown>);
        }
        return Response.json({ hits: [] });
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, recordHint: false },
        location: { project: { id: "p" }, directory: "/project" },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return { projectID: "p", ...(sessionID === "child" ? { parentID: "root" } : {}) };
            },
            async context({ sessionID }: { sessionID: string }) {
                if (sessionID === "failure") {
                    throw new Error("context unavailable");
                }
                return [
                    { id: "old-user", type: "user" },
                    { id: "synthetic", type: "synthetic" },
                    { id: "latest-user", type: "user" },
                ];
            },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: {
            async transform(callback: (editor: { add(tool: { name: string; execute: (input: unknown, context: { sessionID: string; signal: AbortSignal }) => Promise<{ content: string }> }): void }) => void) {
                callback({ add(tool) { registeredTools.push(tool); } });
                return registration();
            },
        },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const execute = registeredTools.find((tool) => tool.name === "memory_search")?.execute;
        expect(execute).toBeDefined();
        await execute!({ query: "q" }, { sessionID: "root", signal: new AbortController().signal });
        await execute!({ query: "q" }, { sessionID: "child", signal: new AbortController().signal });
        await execute!({ query: "q" }, { sessionID: "failure", signal: new AbortController().signal });
        expect(calls[0]).toMatchObject({ exclude_sources: ["latest-user"] });
        expect(calls[1]).not.toHaveProperty("exclude_sources");
        expect(calls[2]).not.toHaveProperty("exclude_sources");
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("context claims inject once, preserve existing continuation, and coexist with switch rewrites", async () => {
    const values = new Map<string, unknown>();
    const instructions = new Map<string, string>();
    const warnings: unknown[][] = [];
    const originalWarn = console.warn;
    console.warn = (...args: unknown[]) => { warnings.push(args); };
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const originalFetch = globalThis.fetch;
    const recallRequests: unknown[] = [];
    globalThis.fetch = (async (url, init) => {
        const path = new URL(String(url)).pathname;
        if (path === "/v1/recall") {
            recallRequests.push(JSON.parse(String(init?.body)));
            return Response.json({ recall: { text: "<memento-recall>fact</memento-recall>", ids: ["memory"] }, confidence: 1 });
        }
        if (path === "/v1/continuations/claim") {
            const { session } = JSON.parse(String(init?.body));
            return Response.json(session === "unclaimed"
                ? { claimed: false }
                : { claimed: true, parent_harness: "codex", parent: "parent", digest: "parent digest" });
        }
        if (path === "/v1/digest") {
            return Response.json({ text: "switch digest", segments: 1 });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { jev: false, jevUrl: "ignored", commandSummaries: true, reconcile: false, tailUserTurns: 1, recordHint: false, autoRecall: true },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context({ sessionID }: { sessionID: string }) {
                if (sessionID === "recall") {
                    return [{ id: "recall-user", type: "user", text: "remember this", time: { created: 1 } }];
                }
                return sessionID === "switched"
                    ? [{ type: "assistant", model: { providerID: "p", id: "old" } }]
                    : [];
            },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put({ sessionID, key, value }: { sessionID: string; key: string; value: string }) {
                expect(key).toBe("memento-continuation");
                instructions.set(sessionID, value);
            } } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        expect(warnings.filter(([message]) => message === "[memento] Jev was removed; jev options are ignored")).toHaveLength(1);
        expect(warnings.filter(([message]) => message === "[memento] Command summaries were removed; the commandSummaries option is ignored")).toHaveLength(1);
        const continuation = frameContinuation("codex", "parent", "parent digest");
        const user = { id: "u", role: "user", content: [{ type: "text", text: "hello" }] };
        const first = { sessionID: "first", model: { providerID: "p", id: "new" }, system: [] as { type: string; text: string }[], messages: [user] };
        await hooks.get("context")!(first);
        expect(recallRequests).toEqual([]);
        expect(values.get("memento/resume/first")).toEqual({ lastRequestAt: expect.any(Number) });
        expect(instructions.get("first")).toBe(continuation);
        expect(first.messages[0]).not.toBe(user);
        expect(user.content).toEqual([{ type: "text", text: "hello" }]);
        expect(first.messages[0].content).toEqual([{ type: "text", text: continuation }, ...user.content]);
        const second = { ...first, system: [{ type: "text", text: continuation }], messages: [user] };
        await hooks.get("context")!(second);
        expect(second.system).toEqual([{ type: "text", text: continuation }]);
        expect(second.messages).toEqual([user]);
        const unclaimed = { ...first, sessionID: "unclaimed", messages: [user] };
        await hooks.get("context")!(unclaimed);
        expect(unclaimed.messages[0]).toBe(user);
        expect(unclaimed.messages).toEqual([user]);
        expect(unclaimed.system).toEqual([]);
        const existingSystem = { ...first, sessionID: "existing-system", system: [{ type: "text", text: continuation }], messages: [user] };
        await hooks.get("context")!(existingSystem);
        expect(existingSystem.messages[0]).toBe(user);
        const existingMessage = { ...first, sessionID: "existing-message", messages: [{ ...user, content: [{ type: "text", text: continuation }] }] };
        await hooks.get("context")!(existingMessage);
        expect(existingMessage.messages[0].content).toHaveLength(1);
        const noUser = { ...first, sessionID: "no-user", messages: [] };
        await hooks.get("context")!(noUser);
        expect(noUser.system).toEqual([{ type: "text", text: continuation }]);
        const switched = {
            ...first,
            sessionID: "switched",
            messages: [
                { ...user, id: "oldest" },
                { ...user, id: "recent" },
                { ...user, id: "current" },
            ],
        };
        await hooks.get("context")!(switched);
        expect(switched.messages.map((message) => message.id)).toEqual(["recent", "current"]);
        expect(switched.messages[0].content[0].text).toBe(continuation);
        expect(switched.messages[0].content[1].text).toContain("<memento-digest>");
        expect(switched.messages[0].content[1].text).toContain("switch digest");
        const recalled = {
            ...first,
            sessionID: "recall",
            messages: [{ ...user, id: "recall-user" }],
        };
        await hooks.get("context")!(recalled);
        expect(recallRequests).toHaveLength(1);
        expect(recalled.messages[0].content.map((part) => part.text)).toContain("<memento-recall>fact</memento-recall>");
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
        console.warn = originalWarn;
    }
});

test("native compaction reuses stored context injection without recalling", async () => {
    const values = new Map<string, unknown>([
        ["memento/claimed/s", true],
        ["memento/primer/s", "<memento-project-primer>primer</memento-project-primer>"],
        ["memento/recall/s", JSON.stringify({ u: { text: "<memento-recall>fact</memento-recall>", ids: ["memory"] } })],
    ]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    let recallCalls = 0;
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url) => {
        if (new URL(String(url)).pathname === "/v1/recall") {
            recallCalls++;
            return Response.json({ recall: null, confidence: 0 });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, memoryHint: true, recordHint: true, projectPrimer: true, compaction: "native" },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context() { return []; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: { async *subscribe(input: { signal: AbortSignal }) { if (!input.signal.aborted) { await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true })); } } },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const raw = {
            id: "u",
            role: "user",
            content: [{ type: "text", text: "hello" }],
        };
        const contextEvent: any = { sessionID: "s", model: { providerID: "p", id: "m" }, system: [] as unknown[], messages: [raw] };
        const compactionEvent: any = { ...contextEvent, system: [], messages: [raw] };
        await hooks.get("context")!(contextEvent);
        await hooks.get("compaction")!(compactionEvent);
        expect(compactionEvent.system).toEqual(contextEvent.system);
        expect(compactionEvent.messages).toEqual(contextEvent.messages);
        expect(compactionEvent.result).toBeUndefined();
        expect(recallCalls).toBe(0);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("memento compaction leaves native messages unchanged", async () => {
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url) => Response.json(
        new URL(String(url)).pathname === "/v1/digest" ? { text: "stored digest", segments: 1 } : {},
    )) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, compaction: "memento" },
        location: { project: { id: "p" } },
        storage: { async get() { return undefined; }, async set() {} },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context() { return []; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: { async *subscribe(input: { signal: AbortSignal }) { if (!input.signal.aborted) { await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true })); } } },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const messages = [{ id: "u", role: "user", content: [{ type: "text", text: "hello" }] }];
        const event: any = { sessionID: "s", model: { providerID: "p", id: "m" }, system: [], messages };
        await hooks.get("compaction")!(event);
        expect(event.result).toBeDefined();
        expect(event.messages).toBe(messages);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("context load errors are logged once per session and return an empty history", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const warnings: unknown[][] = [];
    const originalWarn = console.warn;
    console.warn = (...args: unknown[]) => { warnings.push(args); };
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: false, recordHint: false, subagentMemory: "off" },
        location: { project: { id: "p" }, directory: "/tmp/project" },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context() { throw new Error("context unavailable"); },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const user = { id: "u", role: "user", content: [{ type: "text", text: "hello" }] };
        for (let attempt = 0; attempt < 2; attempt++) {
            const event = { sessionID: "failed-context", model: { providerID: "p", id: "m" }, system: [], messages: [user] };
            await hooks.get("context")!(event);
            expect(event.messages).toEqual([user]);
        }
        const logs = warnings.filter(([message]) => message === "[memento] Failed to load context for session failed-context");
        expect(logs).toHaveLength(1);
        expect(logs[0]?.[1]).toMatchObject({ message: "context unavailable" });
    } finally {
        await cleanup?.();
        console.warn = originalWarn;
    }
});

test("record hint is injected for owned sessions by default and omitted when disabled or not owned", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const registration = () => ({ async dispose() {} });
    const createContext = (recordHint?: boolean) => ({
        options: { reconcile: false, activityLog: false, ...(recordHint === undefined ? {} : { recordHint }) },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return { projectID: "p", ...(sessionID === "child" ? { parentID: "parent" } : {}) };
            },
            async context() { return []; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    }) as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(createContext());
        const event = (sessionID: string) => ({
            sessionID,
            model: { providerID: "p", id: "m" },
            system: [] as { type: string; text: string }[],
            messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }],
        });
        const owned = event("primary");
        await hooks.get("context")!(owned);
        expect(owned.system).toEqual([{ type: "text", text: RECORD_HINT }]);
        const disabled = event("disabled");
        cleanup = await plugin.setup(createContext(false));
        await hooks.get("context")!(disabled);
        expect(disabled.system).toEqual([]);
        const child = event("child");
        await hooks.get("context")!(child);
        expect(child.system).toEqual([]);
    } finally {
        await cleanup?.();
    }
});

test("memory hint survives switch rewriting and coexists with a continuation", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url) => {
        const path = new URL(String(url)).pathname;
        if (path === "/v1/continuations/claim") {
            return Response.json({ claimed: true, parent_harness: "codex", parent: "parent", digest: "parent digest" });
        }
        if (path === "/v1/digest") {
            return Response.json({ text: "switch digest", segments: 1 });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: false, memoryHint: true, recordHint: false, subagentMemory: "off", tailUserTurns: 1 },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return { projectID: "p", ...(sessionID === "child" ? { parentID: "parent" } : {}), time: { created: 0 } };
            },
            async context({ sessionID }: { sessionID: string }) {
                return sessionID === "switched" ? [{ type: "assistant", model: { providerID: "p", id: "old" } }] : [];
            },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const user = { id: "u", role: "user", content: [{ type: "text", text: "hello" }] };
        const event = (sessionID: string) => ({ sessionID, model: { providerID: "p", id: "new" }, system: [] as { type: string; text: string }[], messages: [user] });
        const first = event("first");
        await hooks.get("context")!(first);
        const continuation = frameContinuation("codex", "parent", "parent digest");
        expect(first.messages[0].content).toEqual([{ type: "text", text: MEMORY_HINT }, { type: "text", text: continuation }, ...user.content]);
        await hooks.get("context")!(first);
        expect(first.messages[0].content).toEqual([{ type: "text", text: MEMORY_HINT }, { type: "text", text: continuation }, ...user.content]);
        const next = event("first");
        next.messages.push({ ...user, id: "next" });
        await hooks.get("context")!(next);
        expect(next.messages[0].content[0].text).toBe(MEMORY_HINT);
        const child = event("child");
        await hooks.get("context")!(child);
        expect(child.messages).toEqual([user]);
        expect(child.system).toEqual([]);
        const noUser = { ...event("no-user"), messages: [] };
        await hooks.get("context")!(noUser);
        expect(noUser.system).toEqual([{ type: "text", text: continuation }, { type: "text", text: MEMORY_HINT }]);
        const switched = event("switched");
        switched.messages = [{ ...user, id: "oldest" }, { ...user, id: "recent" }, { ...user, id: "current" }];
        await hooks.get("context")!(switched);
        expect(switched.messages.map((message) => message.id)).toEqual(["recent", "current"]);
        expect(switched.messages[0].content.map((part) => part.text)).toEqual([
            MEMORY_HINT,
            continuation,
            expect.stringContaining("switch digest"),
            "hello",
        ]);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("project primer skips subagents and claimed continuations", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const requests: string[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const path = new URL(String(url)).pathname;
        requests.push(`${init?.method ?? "GET"} ${path}`);
        if (path === "/v1/continuations/claim") {
            return Response.json({ claimed: true, parent_harness: "codex", parent: "parent", digest: "memory" });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: false, projectPrimer: true, recordHint: false, subagentMemory: "off" },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) { return { projectID: "p", ...(sessionID === "child" ? { parentID: "parent" } : {}), time: { created: 0 } }; },
            async context() { return [{ type: "user" }]; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        for (const sessionID of ["child", "primary"]) {
            await hooks.get("context")!({ sessionID, model: { providerID: "p", id: "m" }, system: [], messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }] });
        }
        expect(values.has("memento/primer/child")).toBe(false);
        expect(values.get("memento/primer/primary")).toBe("");
        expect(requests).not.toContain("GET /v1/project-primer");
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("project primer sends configured policy to one daemon request for an eligible fresh session", async () => {
    const values = new Map<string, unknown>([["memento/claimed/primary", true]]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const requests: URL[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url) => {
        const request = new URL(String(url));
        requests.push(request);
        if (request.pathname === "/v1/continuations/claim") {
            return Response.json({ claimed: false });
        }
        if (request.pathname === "/v1/sessions") {
            return Response.json({ registered: true });
        }
        if (request.pathname === "/v1/project-primer") {
            return Response.json({ primer: null });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: false, harness: "custom-opencode", projectPrimer: true, recordHint: false },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context() { return [{ type: "user" }]; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await hooks.get("context")!({
            sessionID: "primary",
            model: { providerID: "p", id: "m" },
            system: [],
            messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }],
        });
        const primerRequests = requests.filter((request) => request.pathname === "/v1/project-primer");
        expect(primerRequests).toHaveLength(1);
        expect(Object.fromEntries(primerRequests[0].searchParams)).toEqual({
            harness: "custom-opencode",
            project: "p",
            session: "primary",
        });
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("project primer skips API calls for ineligible sessions", async () => {
    const values = new Map<string, unknown>([["memento/claimed/new", true]]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const requests: string[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const path = new URL(String(url)).pathname;
        requests.push(`${init?.method ?? "GET"} ${path}`);
        if (path === "/v1/sessions") {
            return Response.json({ registered: true });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: false, projectPrimer: true, memoryHint: true, recordHint: false },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", time: { created: 0 } }; },
            async context() { return [{ type: "user" }, { type: "assistant" }]; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await hooks.get("context")!({
            sessionID: "new",
            model: { providerID: "p", id: "m" },
            system: [],
            messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }],
        });
        expect(values.get("memento/primer/new")).toBe("");
        expect(requests).not.toContain("POST /v1/continuations/claim");
        expect(requests).not.toContain("GET /v1/project-primer");
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("step ended dispatches ingestion and cleanup stops the subscription", async () => {
    const values = new Map<string, unknown>();
    const ingests: unknown[] = [];
    const hooks: string[] = [];
    const disposedHooks: string[] = [];
    let subscriptionTypes: readonly string[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        if (String(url).endsWith("/v1/continuations/claim")) {
            return Response.json({ claimed: false });
        }
        if (String(url).endsWith("/v1/ingest")) {
            ingests.push(JSON.parse(String(init?.body)));
            return Response.json({ segments: 1, skipped: 0 });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p" }; },
            async context() { return [{ id: "u", type: "user", time: { created: 0 }, text: "hello" }]; },
            async hook(name: string) {
                hooks.push(name);
                return { async dispose() { disposedHooks.push(name); } };
            },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { types: readonly string[]; signal: AbortSignal }) {
                subscriptionTypes = input.types;
                yield { type: "session.step.ended", data: { sessionID: "s", assistantMessageID: "a", finish: "stop" } };
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    try {
        const cleanup = await plugin.setup(ctx);
        await new Promise<void>((resolve, reject) => {
            let attempts = 0;
            const check = () => {
                if (ingests.length) {
                    resolve();
                } else if (++attempts >= 1000) {
                    reject(new Error("ingest did not arrive"));
                } else {
                    setTimeout(check, 1);
                }
            };
            check();
        });
        expect(subscriptionTypes).toContain("session.step.ended");
        expect(subscriptionTypes).toEqual(expect.arrayContaining(["session.inbox.enqueued", "session.inbox.delivered", "session.compaction.ended", "session.moved"]));
        expect(ingests).toHaveLength(1);
        expect(hooks).toEqual(["context", "experimental.step", "compaction", "prompt"]);
        if (cleanup) { await cleanup(); }
        expect(disposedHooks).toEqual(["context", "experimental.step", "compaction", "prompt"]);
    } finally {
        globalThis.fetch = originalFetch;
    }
});

test("captures step and inbox messages before compaction and ingests both", async () => {
    const values = new Map<string, unknown>();
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const requests: Record<string, unknown>[] = [];
    const originalFetch = globalThis.fetch;
    let context: unknown[] = [{
        id: "assistant-before-compaction",
        type: "assistant",
        time: { created: 1 },
        content: [{ type: "text", text: "finished work" }],
    }];
    const queuedEvents: unknown[] = [];
    let wakeEvent: ((event: unknown) => void) | undefined;
    const pushEvent = (event: unknown) => {
        if (wakeEvent) {
            const wake = wakeEvent;
            wakeEvent = undefined;
            wake(event);
        } else {
            queuedEvents.push(event);
        }
    };
    globalThis.fetch = (async (url, init) => {
        if (String(url).endsWith("/v1/continuations/claim")) {
            return Response.json({ claimed: false });
        }
        if (String(url).endsWith("/v1/ingest")) {
            requests.push(JSON.parse(String(init?.body)) as Record<string, unknown>);
            return Response.json({ segments: 1, skipped: 0 });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false },
        location: { project: { id: "p" }, directory: "/project" },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", location: { directory: "/project" } }; },
            async context() { return context; },
            async hook(name: string, handler: (event: any) => Promise<void>) {
                hooks.set(name, handler);
                return registration();
            },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                while (!input.signal.aborted) {
                    const event = queuedEvents.length
                        ? queuedEvents.shift()
                        : await new Promise<unknown | undefined>((resolve) => {
                            wakeEvent = resolve;
                            input.signal.addEventListener("abort", () => resolve(undefined), { once: true });
                        });
                    if (event === undefined) {
                        return;
                    }
                    yield event;
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await hooks.get("experimental.step")?.({ sessionID: "s", first: true, messages: context });
        pushEvent({
            type: "session.inbox.enqueued",
            data: {
                sessionID: "s",
                inboxID: "background-result",
                item: {
                    type: "synthetic",
                    payload: {
                        text: '<background-result kind="shell" state="completed" command="CMD">\nOUTPUT\n</background-result>',
                        description: "CMD",
                        metadata: { source: "shell", state: "completed" },
                    },
                    delivery: "background",
                },
            },
        });
        pushEvent({ type: "session.inbox.delivered", data: { sessionID: "s", inboxID: "background-result" }, created: 2 });
        context = [{ id: "compaction", type: "compaction", time: { created: 3 } }];
        pushEvent({ type: "session.compaction.ended", data: { sessionID: "s" } });
        await new Promise<void>((resolve, reject) => {
            let attempts = 0;
            const check = () => {
                if (requests.length) {
                    resolve();
                } else if (++attempts >= 1000) {
                    reject(new Error("compaction ingestion did not arrive"));
                } else {
                    setTimeout(check, 1);
                }
            };
            check();
        });
        const items = requests.flatMap((request) => request.items as Array<{ source_id: string }>);
        expect(items.map((item) => item.source_id)).toContain("assistant-before-compaction:text:0");
        expect(items.map((item) => item.source_id)).toContain("background-result");
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("experimental step hook registration failure does not prevent setup or cleanup", async () => {
    const values = new Map<string, unknown>();
    const hooks: string[] = [];
    const disposed: string[] = [];
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async () => Response.json({})) as unknown as typeof fetch;
    const ctx = {
        options: { reconcile: false },
        location: { project: { id: "p" }, directory: "/project" },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p", location: { directory: "/project" } }; },
            async context() { return []; },
            async hook(name: string) {
                if (name === "experimental.step") {
                    throw new Error("unsupported hook");
                }
                hooks.push(name);
                return { async dispose() { disposed.push(name); } };
            },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return { async dispose() {} }; } },
        command: { async transform() { return { async dispose() {} }; } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
            },
        },
    } as unknown as Plugin.Context;
    try {
        const cleanup = await plugin.setup(ctx);
        expect(hooks).toEqual(["context", "compaction", "prompt"]);
        await cleanup?.();
        expect(disposed).toEqual(["context", "compaction", "prompt"]);
    } finally {
        globalThis.fetch = originalFetch;
    }
});

test("session moved hands a session to the instance of its new directory", async () => {
    const values = new Map<string, unknown>();
    const requests: string[] = [];
    const originalFetch = globalThis.fetch;
    let directory = "/foreign";
    let wakeEvent: ((event: unknown) => void) | undefined;
    const eventQueue: unknown[] = [];
    globalThis.fetch = (async (url) => {
        requests.push(String(url));
        if (String(url).endsWith("/v1/continuations/claim")) {
            return Response.json({ claimed: false });
        }
        if (String(url).endsWith("/v1/ingest")) {
            return Response.json({ segments: 1, skipped: 0 });
        }
        return Response.json({});
    }) as typeof fetch;
    const ctx = {
        options: { reconcile: false },
        location: { project: { id: "p" }, directory: "/project" },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "other", location: { directory } }; },
            async context() { return [{ id: `message-in${directory}`, type: "user", time: { created: 1 }, text: "hello" }]; },
            async hook() { return { async dispose() {} }; },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return { async dispose() {} }; } },
        command: { async transform() { return { async dispose() {} }; } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                while (!input.signal.aborted) {
                    const event = eventQueue.length ? eventQueue.shift() : await new Promise<unknown | undefined>((resolve) => {
                        wakeEvent = resolve;
                        input.signal.addEventListener("abort", () => resolve(undefined), { once: true });
                    });
                    if (event === undefined) {
                        return;
                    }
                    yield event;
                }
            },
        },
    } as unknown as Plugin.Context;
    const send = (event: unknown) => {
        const wake = wakeEvent;
        if (wake) {
            wakeEvent = undefined;
            wake(event);
        } else {
            eventQueue.push(event);
        }
    };
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        send({ type: "session.execution.succeeded", data: { sessionID: "s" } });
        await Bun.sleep(5);
        expect(requests.some((url) => url.endsWith("/v1/ingest"))).toBe(false);
        directory = "/project";
        send({ type: "session.moved", data: { sessionID: "s", location: { directory }, projectID: "p", subpath: "" } });
        send({ type: "session.execution.succeeded", data: { sessionID: "s" } });
        await new Promise<void>((resolve, reject) => {
            let attempts = 0;
            const check = () => {
                if (requests.some((url) => url.endsWith("/v1/ingest"))) {
                    resolve();
                } else if (++attempts >= 1000) {
                    reject(new Error("moved session was not ingested"));
                } else {
                    setTimeout(check, 1);
                }
            };
            check();
        });
        await Bun.sleep(5);
        const savedWhileOwned = requests.filter((url) => url.endsWith("/v1/ingest")).length;
        directory = "/elsewhere";
        send({ type: "session.moved", data: { sessionID: "s", location: { directory }, projectID: "other", subpath: "" } });
        send({ type: "session.execution.succeeded", data: { sessionID: "s" } });
        await Bun.sleep(20);
        expect(requests.filter((url) => url.endsWith("/v1/ingest"))).toHaveLength(savedWhileOwned);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("foreign sessions cannot ingest, rewrite, compact, use commands, or search", async () => {
    const requests: string[] = [];
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const commands = new Map<string, any>();
    let tool: any;
    let noteTool: any;
    let lookups = 0;
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url) => {
        requests.push(String(url));
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, resume: true },
        location: { project: { id: "p" } },
        storage: {
            async get() { throw new Error("foreign session accessed storage"); },
            async set() { throw new Error("foreign session accessed storage"); },
        },
        session: {
            async get() { lookups++; return { projectID: "other" }; },
            async context() { throw new Error("foreign session loaded context"); },
            async hook(name: string, handler: (event: any) => Promise<void>) {
                hooks.set(name, handler);
                return registration();
            },
            instructions: { entry: { async put() { throw new Error("foreign session wrote instruction"); } } },
        },
        tool: { async transform(callback: (editor: any) => void) { callback({ add(value: any) { if (value.name === "memory_search") { tool = value; } else { noteTool = value; } } }); return registration(); } },
        command: { async transform(callback: (editor: any) => void) { callback({ add(value: any) { commands.set(value.name, value); } }); return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                yield { type: "session.step.ended", data: { sessionID: "foreign" } };
                yield { type: "session.execution.succeeded", data: { sessionID: "foreign" } };
                yield { type: "session.model.selected", data: { sessionID: "foreign", model: { providerID: "p", id: "m" } } };
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const context = { sessionID: "foreign", system: [], messages: [], model: { providerID: "p", id: "m" } };
        const compaction = { ...context };
        await hooks.get("context")!(context);
        await hooks.get("compaction")!(compaction);
        await hooks.get("prompt")!({ sessionID: "foreign" });
        expect(context).toEqual({ sessionID: "foreign", system: [], messages: [], model: { providerID: "p", id: "m" } });
        expect(compaction).toEqual(context);
        for (const name of ["memento-continue", "memento-handoff"]) {
            await expect(commands.get(name).execute({ sessionID: "foreign", prompt: { text: "parent" } })).rejects.toThrow("not enabled");
        }
        expect(await tool.execute({ query: "test" }, { sessionID: "foreign", signal: new AbortController().signal })).toEqual({
            content: "memory_search: memento is not enabled for this project.",
        });
        expect(await noteTool.execute({ text: "x", kind: "note" }, { sessionID: "foreign", signal: new AbortController().signal })).toEqual({
            content: "memory_note: memento is not enabled for this project.",
        });
        await cleanup?.();
        cleanup = undefined;
        expect(requests).toEqual([]);
        expect(lookups).toBe(1);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("deletion waits for ingest, releases without ownership lookup, and clears session state", async () => {
    const values = new Map<string, unknown>();
    const keys = ["ingest", "registered", "fork", "claimed", "parent", "switch", "subagent", "resume"];
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const requests: { path: string; body: any }[] = [];
    let lookups = 0;
    let releaseIngest!: () => void;
    let ingestStarted!: () => void;
    let deletionStarted!: () => void;
    let deletionFinished!: () => void;
    let allowDeletion!: () => void;
    const ingestGate = new Promise<void>((resolve) => { releaseIngest = resolve; });
    const started = new Promise<void>((resolve) => { ingestStarted = resolve; });
    const deleting = new Promise<void>((resolve) => { deletionStarted = resolve; });
    const deletionGate = new Promise<void>((resolve) => { allowDeletion = resolve; });
    const deleted = new Promise<void>((resolve) => { deletionFinished = resolve; });
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const path = new URL(String(url)).pathname;
        requests.push({ path, body: init?.body ? JSON.parse(String(init.body)) : undefined });
        if (path === "/v1/continuations/claim") { return Response.json({ claimed: false }); }
        if (path === "/v1/ingest") {
            ingestStarted();
            await ingestGate;
            return Response.json({ segments: 1, skipped: 0 });
        }
        if (path === "/v1/sessions/release") { return Response.json({ released: true, removed: [] }); }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, harness: "custom" },
        location: { project: { id: "p", canonical: "/project" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
            async remove(key: string) { values.delete(key); },
        },
        session: {
            async get() { lookups++; return { projectID: "p", time: { created: 0 } }; },
            async context() { return [{ id: "u", type: "user", time: { created: 0 }, text: "hello" }]; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { types: readonly string[]; signal: AbortSignal }) {
                expect(input.types).toContain("session.deleted");
                expect(input.types).not.toContain("session.archived");
                yield { type: "session.step.ended", data: { sessionID: "s" } };
                await started;
                deletionStarted();
                await deletionGate;
                yield { type: "session.deleted", data: { sessionID: "s" }, location: null };
                deletionFinished();
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await deleting;
        const context = { sessionID: "s", model: { providerID: "p", id: "m" }, system: [], messages: [] };
        await hooks.get("compaction")!(context);
        expect(values.has("memento/switch/s")).toBe(false);
        allowDeletion();
        await Promise.resolve();
        for (const key of keys) { values.set(`memento/${key}/s`, "value"); }
        expect(requests.some((request) => request.path === "/v1/sessions/release")).toBe(false);
        const lookupCount = lookups;
        releaseIngest();
        await deleted;
        expect(requests.filter((request) => request.path === "/v1/sessions/release")).toEqual([
            { path: "/v1/sessions/release", body: { harness: "custom", project: "/project", session: "s" } },
        ]);
        expect(lookups).toBe(lookupCount);
        expect(keys.every((key) => !values.has(`memento/${key}/s`))).toBe(true);
        await hooks.get("context")!(context);
        expect(lookups).toBeGreaterThan(lookupCount);
        expect(values.has("memento/switch/s")).toBe(true);
    } finally {
        allowDeletion();
        releaseIngest();
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("release failure is logged and later events are processed", async () => {
    const directory = mkdtempSync(join(tmpdir(), "memento-plugin-activity-"));
    const activityPath = join(directory, "activity.jsonl");
    const values = new Map<string, unknown>([["memento/registered/deleted", true]]);
    const requests: string[] = [];
    const warnings: unknown[][] = [];
    let finished!: () => void;
    const done = new Promise<void>((resolve) => { finished = resolve; });
    const originalFetch = globalThis.fetch;
    const originalWarn = console.warn;
    console.warn = (...args: unknown[]) => { warnings.push(args); };
    globalThis.fetch = (async (url) => {
        const path = new URL(String(url)).pathname;
        requests.push(path);
        if (path === "/v1/sessions/release") { return Response.json({ error: { code: "offline", message: "release failed" } }, { status: 503 }); }
        if (path === "/v1/continuations/claim") { return Response.json({ claimed: false }); }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, activityLog: activityPath },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
            async remove(key: string) { values.delete(key); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                if (sessionID === "deleted") { throw new Error("deleted session lookup"); }
                return { projectID: "p", time: { created: 0 } };
            },
            async context() { return []; },
            async hook() { return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                yield { type: "session.deleted", data: { sessionID: "deleted" }, location: null };
                yield { type: "session.archived", data: { sessionID: "archived" } };
                yield { type: "session.model.selected", data: { sessionID: "next", model: { providerID: "p", id: "m" } } };
                finished();
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await done;
        expect(warnings.some((args) => String(args[0]).includes("Failed to release session deleted"))).toBe(true);
        expect(values.has("memento/registered/deleted")).toBe(false);
        expect(values.has("memento/switch/next")).toBe(true);
        expect(requests).toContain("/v1/sessions/release");
        expect(requests.filter((path) => path === "/v1/sessions/release")).toHaveLength(1);
        await cleanup?.();
        cleanup = undefined;
        const entries = readFileSync(activityPath, "utf8").trim().split("\n").map((line) => JSON.parse(line));
        expect(entries).toContainEqual({ ts: expect.any(Number), level: "warn", event: "error", project: "p", message: "Failed to release session deleted", detail: { errorClass: "MementoError" } });
        expect(JSON.stringify(entries)).not.toContain("release failed");
        expect(entries).toContainEqual({ ts: expect.any(Number), level: "info", event: "register", project: "p", session: "next" });
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
        console.warn = originalWarn;
        rmSync(directory, { recursive: true, force: true });
    }
});

test("disabled plugin registers nothing", async () => {
    const ctx = { options: { enabled: false } } as unknown as Plugin.Context;
    const cleanup = await plugin.setup(ctx);
    expect(typeof cleanup).toBe("function");
    if (cleanup) { await cleanup(); }
});

test("resume prompt hook compacts owned primary sessions after idle time", async () => {
    const values = new Map<string, unknown>([["memento/resume/s", { lastRequestAt: Date.now() - 120000 }]]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const calls: unknown[] = [];
    const warnings: unknown[][] = [];
    const originalWarn = console.warn;
    console.warn = (...args: unknown[]) => { warnings.push(args); };
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, resume: { idleMinutes: 1, minContextTokens: 1 } },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get() { return { projectID: "p" }; },
            async context() { return [{ type: "user", text: "1234" }]; },
            async compact(input: unknown) { calls.push(input); },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await hooks.get("prompt")!({ sessionID: "s" });
        await hooks.get("prompt")!({ sessionID: "s" });
        expect(calls).toEqual([{ sessionID: "s", delivery: "steer" }]);
        expect(values.get("memento/resume/s")).toEqual({ lastRequestAt: expect.any(Number) });
        expect(warnings.some((args) => String(args[0]).includes("resume compaction for s"))).toBe(true);
    } finally {
        await cleanup?.();
        console.warn = originalWarn;
    }
});

test("resume step hook compacts an idle first step only once for owned sessions", async () => {
    const values = new Map<string, unknown>([["memento/resume/owned", { lastRequestAt: Date.now() - 120000 }]]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const calls: unknown[] = [];
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, resume: { idleMinutes: 1, minContextTokens: 1 } },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return { projectID: sessionID === "owned" ? "p" : "other" };
            },
            async context() { return [{ type: "user", text: "1234" }]; },
            async compact(input: unknown) { calls.push(input); },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: { async *subscribe(input: { signal: AbortSignal }) { await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true })); } },
    } as unknown as Plugin.Context;
    const cleanup = await plugin.setup(ctx);
    try {
        const step = hooks.get("experimental.step")!;
        await step({ sessionID: "owned", first: true, messages: [] });
        await step({ sessionID: "owned", first: true, messages: [] });
        await step({ sessionID: "owned", first: false, messages: [] });
        await step({ sessionID: "foreign", first: true, messages: [] });
        expect(calls).toEqual([{ sessionID: "owned", delivery: "steer" }]);
    } finally {
        await cleanup?.();
    }
});

test("subagent compaction receives the same frozen digest injection as context", async () => {
    const values = new Map<string, unknown>([["memento/subagent/child", "<memento-parent-memory>parent</memento-parent-memory>"]]);
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, subagentMemory: "digest" },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return sessionID === "child" ? { projectID: "p", parentID: "parent" } : { projectID: "p" };
            },
            async context() { return []; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: { async *subscribe(input: { signal: AbortSignal }) { await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true })); } },
    } as unknown as Plugin.Context;
    const cleanup = await plugin.setup(ctx);
    try {
        const raw = { id: "u", role: "user", content: [{ type: "text", text: "hello" }] };
        const contextEvent: any = { sessionID: "child", model: { providerID: "p", id: "m" }, system: [] as unknown[], messages: [raw] };
        const compactionEvent: any = { ...contextEvent, system: [], messages: [raw] };
        await hooks.get("context")!(contextEvent);
        await hooks.get("compaction")!(compactionEvent);
        expect(compactionEvent.messages).toEqual(contextEvent.messages);
        expect(compactionEvent.result).toBeUndefined();
    } finally {
        await cleanup?.();
    }
});

test("subagents skip session processing while search uses the root and forks remain enabled", async () => {
    const values = new Map<string, unknown>();
    const requests: { path: string; body: any }[] = [];
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const commands = new Map<string, any>();
    let tool: any;
    let finished!: () => void;
    const done = new Promise<void>((resolve) => { finished = resolve; });
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const path = new URL(String(url)).pathname;
        requests.push({ path, body: init?.body ? JSON.parse(String(init.body)) : undefined });
        if (path === "/v1/continuations/claim") { return Response.json({ claimed: false }); }
        if (path === "/v1/search") { return Response.json({ hits: [] }); }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, subagentMemory: "off", resume: true },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
            async remove(key: string) { values.delete(key); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                if (sessionID === "child") { return { projectID: "p", parentID: "middle" }; }
                if (sessionID === "middle") { return { projectID: "p", parentID: "root" }; }
                if (sessionID === "fork") { return { projectID: "p", fork: { sessionID: "root" }, time: { created: 1 } }; }
                return { projectID: "p", time: { created: 0 } };
            },
            async context() { return []; },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform(callback: (editor: any) => void) { callback({ add(value: any) { if (value.name === "memory_search") { tool = value; } } }); return registration(); } },
        command: { async transform(callback: (editor: any) => void) { callback({ add(value: any) { commands.set(value.name, value); } }); return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                yield { type: "session.step.ended", data: { sessionID: "child" } };
                yield { type: "session.execution.succeeded", data: { sessionID: "child" } };
                yield { type: "session.model.selected", data: { sessionID: "child", model: { providerID: "p", id: "m" } } };
                finished();
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await done;
        const context = { sessionID: "child", system: [], messages: [], model: { providerID: "p", id: "m" } };
        const compaction = { ...context };
        await hooks.get("context")!(context);
        await hooks.get("compaction")!(compaction);
        await hooks.get("prompt")!({ sessionID: "child" });
        expect(context).toEqual({ sessionID: "child", system: [], messages: [], model: { providerID: "p", id: "m" } });
        expect(compaction).toEqual(context);
        expect(values.size).toBe(0);
        expect(requests).toEqual([]);
        for (const name of ["memento-continue", "memento-handoff"]) {
            await expect(commands.get(name).execute({ sessionID: "child", prompt: { text: "parent" } })).rejects.toThrow("subagent");
        }
        await tool.execute({ query: "test" }, { sessionID: "child", signal: new AbortController().signal });
        expect(requests).toEqual([{ path: "/v1/search", body: { harness: "opencode", project: "p", session: "root", query: "test", scope: "project", k: 12 } }]);
        await hooks.get("context")!({ ...context, sessionID: "fork" });
        expect(requests.some((request) => request.path === "/v1/sessions" && request.body?.parent === "root")).toBe(true);
        expect(values.has("memento/registered/fork")).toBe(true);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("opt-in child context receives the flushed root digest without child registration", async () => {
    const values = new Map<string, unknown>();
    const requests: { path: string; session?: string }[] = [];
    const hooks = new Map<string, (event: any) => Promise<void>>();
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const request = new URL(String(url));
        const body = init?.body ? JSON.parse(String(init.body)) : undefined;
        requests.push({ path: request.pathname, session: request.searchParams.get("session") ?? body?.session });
        if (request.pathname === "/v1/continuations/claim") { return Response.json({ claimed: false }); }
        if (request.pathname === "/v1/digest") {
            expect(request.searchParams.get("budget")).toBe("700");
            expect(request.searchParams.get("profile")).toBe("subagent");
            return Response.json({ text: "root memory", segments: 1 });
        }
        if (request.pathname === "/v1/ingest") { return Response.json({ segments: 1, skipped: 0 }); }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false, subagentMemory: "off", subagentMemoryAgents: { reviewer: "filtered" }, subagentDigestBudget: 700 },
        location: { project: { id: "p" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                return sessionID === "child" ? { projectID: "p", parentID: "root", agent: "reviewer" } : { projectID: "p", time: { created: 0 } };
            },
            async context({ sessionID }: { sessionID: string }) {
                expect(sessionID).toBe("root");
                return [{ id: "u", type: "user", time: { created: 0 }, text: "parent turn" }];
            },
            async hook(name: string, handler: (event: any) => Promise<void>) { hooks.set(name, handler); return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        const first = { sessionID: "child", model: { providerID: "p", id: "m" }, system: [], messages: [{ role: "user", content: [{ type: "text", text: "task" }] }] };
        const second = { ...first, messages: [{ role: "user", content: [{ type: "text", text: "task" }] }] };
        await hooks.get("context")!(first);
        await hooks.get("context")!(second);
        expect(first.messages[0].content[0].text).toContain("root memory");
        expect(second.messages[0].content[0]).toEqual(first.messages[0].content[0]);
        expect(requests.filter((request) => request.path === "/v1/digest")).toEqual([{ path: "/v1/digest", session: "root" }]);
        expect(requests.findIndex((request) => request.path === "/v1/ingest")).toBeLessThan(requests.findIndex((request) => request.path === "/v1/digest"));
        expect(requests.some((request) => request.session === "child")).toBe(false);
        expect([...values.keys()].filter((key) => key.endsWith("/child"))).toEqual(["memento/subagent/child"]);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});

test("startup and periodic reconciliation release deleted sessions and subagents, then dispose the timer", async () => {
    const keys = ["ingest", "registered", "fork", "claimed", "parent", "switch"];
    const values = new Map<string, unknown>();
    for (const session of ["missing", "tagged", "child", "unknown", "fork"]) {
        for (const key of keys) { values.set(`memento/${key}/${session}`, true); }
    }
    const releases: any[] = [];
    const requests: string[] = [];
    let done!: () => void;
    const completed = new Promise<void>((resolve) => { done = resolve; });
    let periodic!: () => void;
    let cleared: unknown;
    const timer = {} as ReturnType<typeof setInterval>;
    const originalFetch = globalThis.fetch;
    const originalSetInterval = globalThis.setInterval;
    const originalClearInterval = globalThis.clearInterval;
    globalThis.setInterval = ((callback: () => void, delay: number) => {
        expect(delay).toBe(24 * 60 * 60 * 1000);
        periodic = callback;
        return timer;
    }) as typeof setInterval;
    globalThis.clearInterval = ((handle: unknown) => { cleared = handle; }) as typeof clearInterval;
    globalThis.fetch = (async (url, init) => {
        const request = new URL(String(url));
        requests.push(request.pathname);
        if (request.pathname === "/v1/sessions") {
            requests.push(request.search);
            return Response.json({ sessions: [
                ...["missing", "tagged", "child", "unknown", "fork"].map((session) => ({ harness: "custom", project: "/project", session })),
                { harness: "opencode", project: "/project", session: "other-harness" },
                { harness: "custom", project: "/other-project", session: "other-project" },
            ] });
        }
        if (request.pathname === "/v1/sessions/release") {
            releases.push(JSON.parse(String(init?.body)));
            return Response.json({ released: true, removed: [] });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { harness: "custom" },
        location: { project: { id: "p", canonical: "/project" } },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: unknown) { values.set(key, value); },
            async remove(key: string) { values.delete(key); },
        },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                if (sessionID === "missing") { throw new Error("Session.NotFoundError"); }
                if (sessionID === "tagged") { throw { _tag: "SessionNotFoundError" }; }
                if (sessionID === "unknown") { throw new Error("server unavailable"); }
                if (sessionID === "child") { return { projectID: "p", parentID: "root" }; }
                done();
                return { projectID: "p", fork: { sessionID: "root" } };
            },
            async context() { return []; },
            async hook() { return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await completed;
        expect(requests).toContain("?harness=custom&project=%2Fproject");
        expect(releases).toEqual([
            { harness: "custom", project: "/project", session: "missing", reason: "deleted" },
            { harness: "custom", project: "/project", session: "tagged", reason: "deleted" },
            { harness: "custom", project: "/project", session: "child", reason: "subagent" },
        ]);
        for (const session of ["missing", "tagged", "child"]) {
            expect(keys.every((key) => !values.has(`memento/${key}/${session}`))).toBe(true);
        }
        for (const session of ["unknown", "fork"]) {
            expect(keys.every((key) => values.has(`memento/${key}/${session}`))).toBe(true);
        }
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
        periodic();
        await Promise.resolve();
        expect(requests.filter((path) => path === "/v1/sessions")).toHaveLength(2);
    } finally {
        await cleanup?.();
        expect(cleared).toBe(timer);
        globalThis.fetch = originalFetch;
        globalThis.setInterval = originalSetInterval;
        globalThis.clearInterval = originalClearInterval;
    }
});

test("disabled reconciliation creates no timer or startup request", async () => {
    const originalFetch = globalThis.fetch;
    const originalSetInterval = globalThis.setInterval;
    let requests = 0;
    let timers = 0;
    globalThis.fetch = (async () => { requests++; return Response.json({ sessions: [] }); }) as unknown as typeof fetch;
    globalThis.setInterval = ((..._args: unknown[]) => { timers++; return {} as ReturnType<typeof setInterval>; }) as unknown as typeof setInterval;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: { reconcile: false },
        location: { project: { id: "p" } },
        storage: {},
        session: { async hook() { return registration(); } },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        expect(requests).toBe(0);
        expect(timers).toBe(0);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
        globalThis.setInterval = originalSetInterval;
    }
});

test("global reconciliation releases only subagents from the plugin directory", async () => {
    const releases: unknown[] = [];
    let completed!: () => void;
    const done = new Promise<void>((resolve) => { completed = resolve; });
    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (url, init) => {
        const request = new URL(String(url));
        if (request.pathname === "/v1/sessions") {
            expect(request.searchParams.get("project")).toBe("/project");
            return Response.json({ sessions: ["foreign", "missing", "local"].map((session) => ({
                harness: "opencode", project: "/project", session,
            })) });
        }
        if (request.pathname === "/v1/sessions/release") {
            releases.push(JSON.parse(String(init?.body)));
            completed();
            return Response.json({ released: true, removed: [] });
        }
        return Response.json({});
    }) as typeof fetch;
    const registration = () => ({ async dispose() {} });
    const ctx = {
        options: {},
        location: { directory: "/project", project: { id: "global", canonical: "/shared" } },
        storage: { async remove() {} },
        session: {
            async get({ sessionID }: { sessionID: string }) {
                const location = sessionID === "missing" ? undefined
                    : { directory: sessionID === "foreign" ? "/other" : "/project/" };
                return { projectID: "global", parentID: "root", location };
            },
            async hook() { return registration(); },
            instructions: { entry: { async put() {} } },
        },
        tool: { async transform() { return registration(); } },
        command: { async transform() { return registration(); } },
        event: {
            async *subscribe(input: { signal: AbortSignal }) {
                if (!input.signal.aborted) {
                    await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                }
            },
        },
    } as unknown as Plugin.Context;
    let cleanup: void | (() => void | Promise<void>) = undefined;
    try {
        cleanup = await plugin.setup(ctx);
        await done;
        expect(releases).toEqual([
            { harness: "opencode", project: "/project", session: "local", reason: "subagent" },
        ]);
    } finally {
        await cleanup?.();
        globalThis.fetch = originalFetch;
    }
});
