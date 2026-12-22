import { expect, test } from "bun:test";
import { createCommandSummariesController } from "../src/command-summaries";
import type { PendingCommand } from "../src/client";

const model = { providerID: "provider", id: "model", variant: "variant" };

function fixture(overrides: Record<string, unknown> = {}) {
    const commands: PendingCommand[][] = [];
    const saved: { session: string; source_id: string; summary: string }[][] = [];
    const generations: string[] = [];
    const activities: unknown[] = [];
    const logs: string[] = [];
    const storage = new Map<string, unknown>();
    let pendingCalls = 0;
    const client = {
        async pendingCommands(_input: unknown, signal?: AbortSignal) {
            if (signal?.aborted) {
                throw new Error("aborted");
            }
            return { commands: commands[pendingCalls++] ?? [], remaining: 0 };
        },
        async storeCommandSummaries(input: { summaries: { session: string; source_id: string; summary: string }[] }) {
            saved.push(input.summaries);
            return { stored: input.summaries.length };
        },
    };
    const controller = createCommandSummariesController({
        model,
        backfill: false,
        client,
        generate: async ({ prompt }) => {
            generations.push(prompt);
            return { text: "[]" };
        },
        storage: {
            async get(key: string) { return storage.get(key); },
            async set(key: string, value: string) { storage.set(key, value); },
        },
        activity: { record(entry) { activities.push(entry); } },
        log(message) { logs.push(message); },
        harness: "opencode",
        project: "project",
        clock: () => 1000,
        ...overrides,
    } as Parameters<typeof createCommandSummariesController>[0]);
    return { controller, commands, saved, generations, activities, storage, logs };
}

async function finish(): Promise<void> {
    await new Promise((resolve) => setTimeout(resolve, 0));
}

test("off makes no daemon or model requests", async () => {
    let requested = false;
    const { controller } = fixture({ model: undefined, client: { async pendingCommands() { requested = true; }, async storeCommandSummaries() {} } });
    controller.trigger(new AbortController().signal);
    await finish();
    expect(requested).toBe(false);
});

test("stores two batches and persists the enabled-at boundary", async () => {
    let generated = 0;
    const { controller, commands, saved, storage, logs } = fixture({
        generate: async ({ prompt }: { prompt: string }) => {
            generated += 1;
            const values = JSON.parse(prompt.slice(prompt.indexOf("\n\n") + 2)) as { id: string }[];
            return { text: JSON.stringify(values.map(({ id }) => ({ id, summary: `summary ${id}` }))) };
        },
    });
    commands.push(
        Array.from({ length: 12 }, (_, index) => ({ session: "s", source_id: `a${index}`, text: "first command" })),
        [{ session: "s", source_id: "last", text: "second batch command" }],
    );
    controller.trigger(new AbortController().signal);
    await finish();
    expect(saved).toHaveLength(2);
    expect(generated).toBe(2);
    expect(logs).toEqual([]);
    expect(saved[1][0].summary).toBe("summary c1");
    expect(storage.get("memento/command-summaries/enabled-at/project")).toBe(new Date(1000).toISOString());
});

test("parses fenced output, ignores unknown ids, retries missing items, then stores empty", async () => {
    let call = 0;
    const { controller, commands, saved, logs } = fixture({
        generate: async () => ++call === 1
            ? { text: "Here you go:\n```json\n[{\"id\":\"c1\",\"summary\":\"  checked\\n value \"},{\"id\":\"unknown\",\"summary\":\"ignore\"}]\n```\nDone." }
            : { text: "[]" },
    });
    commands.push([
        { session: "s", source_id: "one", text: "sensitive command" },
        { session: "s", source_id: "two", text: "another command" },
    ]);
    controller.trigger(new AbortController().signal);
    await finish();
    expect(call).toBe(2);
    expect(logs).toEqual([]);
    expect(saved[0]).toEqual([
        { session: "s", source_id: "one", summary: "checked value" },
        { session: "s", source_id: "two", summary: "" },
    ]);
});

test("backfill omits since and abort stops before storage", async () => {
    let since: unknown = "unset";
    const abort = new AbortController();
    const { controller, commands, saved } = fixture({
        backfill: true,
        client: {
            async pendingCommands(input: { since?: string }) {
                since = input.since;
                abort.abort();
                return { commands: [{ session: "s", source_id: "one", text: "command" }], remaining: 0 };
            },
            async storeCommandSummaries(input: { summaries: { session: string; source_id: string; summary: string }[] }) {
                saved.push(input.summaries);
                return { stored: input.summaries.length };
            },
        },
    });
    commands.push([{ session: "s", source_id: "never-used", text: "command" }]);
    controller.trigger(abort.signal);
    await finish();
    expect(since).toBeUndefined();
    expect(saved).toHaveLength(0);
});

test("activity contains counts but no command text", async () => {
    const { controller, commands, activities } = fixture({
        generate: async () => ({ text: "[]" }),
    });
    commands.push([{ session: "s", source_id: "one", text: "private output text" }]);
    controller.trigger(new AbortController().signal);
    await finish();
    const activity = JSON.stringify(activities);
    expect(activity).not.toContain("private output text");
    expect(activity).toContain("batches");
    expect(activity).toContain("durationMs");
});

test("a 404 disables the feature until restart", async () => {
    let requests = 0;
    const logs: string[] = [];
    const { controller } = fixture({
        client: {
            async pendingCommands() {
                requests += 1;
                throw Object.assign(new Error("missing"), { status: 404 });
            },
            async storeCommandSummaries() { return { stored: 0 }; },
        },
        log(message: string) { logs.push(message); },
    });
    controller.trigger(new AbortController().signal);
    await finish();
    controller.trigger(new AbortController().signal);
    await finish();
    expect(requests).toBe(1);
    expect(logs).toHaveLength(1);
});

test("a failed run backs off and a trigger during a run causes one follow-up", async () => {
    let time = 1000;
    let requests = 0;
    let finishFirst: (() => void) | undefined;
    const { controller, logs } = fixture({
        clock: () => time,
        client: {
            async pendingCommands() {
                requests += 1;
                if (requests === 1) {
                    await new Promise<void>((resolve) => { finishFirst = resolve; });
                    throw new Error("daemon failed");
                }
                return { commands: [], remaining: 0 };
            },
            async storeCommandSummaries() { return { stored: 0 }; },
        },
        log(message: string) { logs.push(message); },
    });
    const signal = new AbortController().signal;
    controller.trigger(signal);
    await finish();
    controller.trigger(signal);
    finishFirst?.();
    await finish();
    await finish();
    expect(requests).toBe(1);
    expect(logs).toHaveLength(1);
    time += 300000;
    controller.trigger(signal);
    await finish();
    expect(requests).toBe(2);
});

test("a trigger during a successful run schedules exactly one follow-up", async () => {
    let requests = 0;
    let finishFirst: (() => void) | undefined;
    const { controller } = fixture({
        client: {
            async pendingCommands() {
                requests += 1;
                if (requests === 1) {
                    await new Promise<void>((resolve) => { finishFirst = resolve; });
                }
                return { commands: [], remaining: 0 };
            },
            async storeCommandSummaries() { return { stored: 0 }; },
        },
    });
    const signal = new AbortController().signal;
    controller.trigger(signal);
    await finish();
    controller.trigger(signal);
    controller.trigger(signal);
    finishFirst?.();
    await finish();
    await finish();
    expect(requests).toBe(2);
});

test("a reply without any usable summary backs off instead of marking commands as handled", async () => {
    let requests = 0;
    const { controller, commands, saved, logs, activities } = fixture({
        generate: async () => {
            requests += 1;
            return { text: "I cannot help with that." };
        },
    });
    commands.push([
        { session: "s", source_id: "one", text: "first" },
        { session: "s", source_id: "two", text: "second" },
    ]);
    const signal = new AbortController().signal;
    await controller.trigger(signal);
    await controller.trigger(signal);
    expect(requests).toBe(2);
    expect(saved).toEqual([]);
    expect(logs).toHaveLength(1);
    expect(activities).toHaveLength(1);
});

test("a run without pending commands is not recorded", async () => {
    const { controller, generations, activities } = fixture();
    await controller.trigger(new AbortController().signal);
    expect(generations).toEqual([]);
    expect(activities).toEqual([]);
});

test("commands of the first turn count as newer than the enabled-at boundary", async () => {
    let time = 1000;
    const boundaries: (string | undefined)[] = [];
    const storage = new Map<string, string>();
    const overrides = {
        clock: () => time,
        storage: {
            async get(key: string) { return storage.get(key); },
            async set(key: string, value: string) { storage.set(key, value); },
        },
        client: {
            async pendingCommands(input: { since?: string }) {
                boundaries.push(input.since);
                return { commands: [], remaining: 0 };
            },
            async storeCommandSummaries() { return { stored: 0 }; },
        },
    };
    const first = fixture(overrides).controller;
    time = 60000;
    await first.trigger(new AbortController().signal);
    await fixture(overrides).controller.trigger(new AbortController().signal);
    expect(boundaries).toEqual([new Date(1000).toISOString(), new Date(1000).toISOString()]);
});
