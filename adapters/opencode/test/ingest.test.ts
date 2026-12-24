import { afterEach, describe, expect, test } from "bun:test";
import type { ActivityEntry } from "../src/activity-log";
import { MementoClient, MementoError } from "../src/client";
import { applyRecall, batchMessages, createIngestor, estimatedEmbedChars, removedByCompaction } from "../src/ingest";
import type { IngestItem } from "../src/transcript";

const user = (id: string) => ({ id, type: "user", time: { created: 0 }, text: id });
const assistant = (id: string, text: string) => ({ id, type: "assistant", time: { created: 0 }, content: [{ type: "text", text }] });
const originalSetTimeout = globalThis.setTimeout;
const originalClearTimeout = globalThis.clearTimeout;

afterEach(() => {
    globalThis.setTimeout = originalSetTimeout;
    globalThis.clearTimeout = originalClearTimeout;
});

function setup(
    loadSession?: (sessionID: string) => Promise<{ fork?: { sessionID: string }; time: { created: number | Date | string } }>,
    overrides: {
        ingest?(value: { session: string; items: IngestItem[]; recall?: { source_ids: string[]; text: string }[] }): Promise<{ segments: number; skipped: number }>;
        putSession?(value: unknown): Promise<void>;
        lateRetryDelaysMs?: number[];
    } = {},
) {
    const values = new Map<string, unknown>();
    const contexts = new Map<string, unknown[]>();
    const puts: unknown[] = [];
    const ingests: { session: string; items: IngestItem[]; recall?: { source_ids: string[]; text: string }[] }[] = [];
    const errors: unknown[] = [];
    const logs: string[] = [];
    const activity: ActivityEntry[] = [];
    let fail = false;
    const ingestor = createIngestor({
        client: {
            async claimContinuation() { return { claimed: false }; },
            async putSession(value) {
                puts.push(value);
                await overrides.putSession?.(value);
            },
            async ingest(value) {
                if (fail) { throw new Error("ingest failed"); }
                ingests.push(value);
                if (overrides.ingest) {
                    return overrides.ingest(value);
                }
                return { segments: value.items.length, skipped: 0 };
            },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) { values.set(key, value); },
        },
        async loadContext(sessionID) { return contexts.get(sessionID) ?? []; },
        loadSession,
        async putInstruction() {},
        harness: "opencode",
        project: "p",
        activity: { record(entry) { activity.push(entry); } },
        log(message, error) {
            logs.push(message);
            errors.push(error);
        },
        lateRetryDelaysMs: overrides.lateRetryDelaysMs,
    });
    return { ingestor, values, contexts, puts, ingests, errors, logs, activity, setFail(value: boolean) { fail = value; } };
}

describe("incremental ingestion", () => {
    test("re-homes once after cross-project ingest and retries the same payload", async () => {
        let calls = 0;
        const fake = setup(undefined, {
            async ingest() {
                calls++;
                if (calls === 1) {
                    throw new MementoError("moved", "cross_project", 409);
                }
                return { segments: 1, skipped: 0 };
            },
        });
        fake.contexts.set("s", [user("message")]);
        await fake.ingestor.flush("s");
        expect(fake.puts.filter((value) => Boolean(value && typeof value === "object" && "moved" in value))).toEqual([
            { harness: "opencode", project: "p", session: "s", moved: true },
        ]);
        expect(calls).toBe(2);
    });

    test("propagates a second cross-project ingest failure", async () => {
        const fake = setup(undefined, {
            async ingest() {
                throw new MementoError("moved", "cross_project", 409);
            },
        });
        fake.contexts.set("s", [user("message")]);
        await expect(fake.ingestor.flush("s")).rejects.toMatchObject({ code: "cross_project" });
        expect(fake.puts.filter((value) => Boolean(value && typeof value === "object" && "moved" in value))).toEqual([
            { harness: "opencode", project: "p", session: "s", moved: true },
        ]);
    });

    test("re-homes registration without sending fork parent fields", async () => {
        let puts = 0;
        const fake = setup(undefined, {
            async putSession() {
                puts++;
                if (puts === 1) {
                    throw new MementoError("moved", "cross_project", 409);
                }
            },
        });
        await fake.ingestor.ensureRegistered("s");
        expect(fake.puts).toEqual([
            { harness: "opencode", project: "p", session: "s" },
            { harness: "opencode", project: "p", session: "s", moved: true },
        ]);
    });

    test("recovers captured messages removed by compaction before post-compaction messages", async () => {
        const fake = setup();
        const finished = assistant("finished", "answer");
        fake.ingestor.capture("s", [user("request"), finished]);
        fake.contexts.set("s", [{ id: "compact", type: "compaction", time: { created: 3 } }]);
        await fake.ingestor.flush("s");
        fake.contexts.set("s", [
            { id: "compact", type: "compaction", time: { created: 3 } },
            user("after"),
        ]);
        await fake.ingestor.flush("s");
        const ids = fake.ingests.flatMap((entry) => entry.items.map((item) => item.source_id));
        expect(ids.filter((id) => id === "finished:text:0")).toHaveLength(1);
        expect(ids.indexOf("finished:text:0")).toBeLessThan(ids.indexOf("after"));
    });

    test("keeps removed messages after a failed ingest and ignores undone captures", async () => {
        const fake = setup();
        fake.ingestor.capture("s", [user("undone"), assistant("kept", "answer")]);
        fake.ingestor.capture("s", [user("newer")]);
        const held = [
            ["undone", { ...user("undone"), time: { created: 4 } }],
            ["kept", assistant("kept", "answer")],
        ] as Array<[string, unknown]>;
        expect(removedByCompaction(held, [{ id: "compact", type: "compaction", time: { created: 3 } }]).map((entry) => (entry as { id: string }).id)).toEqual(["kept"]);
        expect(removedByCompaction(held, [user("undone")])).toEqual([]);
        fake.contexts.set("s", [{ id: "compact", type: "compaction", time: { created: 3 } }]);
        fake.setFail(true);
        await expect(fake.ingestor.flush("s")).rejects.toThrow("ingest failed");
        fake.setFail(false);
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((entry) => entry.items.map((item) => item.source_id))).toContain("kept:text:0");
    });

    test("captures a delivered queued input after the cursor reached compaction", async () => {
        const fake = setup();
        fake.contexts.set("s", [{ id: "compact", type: "compaction", time: { created: 5 } }]);
        await fake.ingestor.flush("s");
        fake.ingestor.noteQueuedInput("s", "inbox", { type: "user", payload: { text: "shell finished" } });
        fake.ingestor.noteDeliveredInput("s", "inbox", 4);
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((entry) => entry.items.map((item) => item.text))).toContain("shell finished");
    });

    test("late retries stop after the final unreachable attempt", async () => {
        let attempts = 0;
        const fake = setup(undefined, {
            lateRetryDelaysMs: [1, 1],
            async ingest() {
                attempts++;
                const error = new MementoError("unavailable", "unavailable", undefined, true);
                if (attempts === 1) {
                    error.startup = Promise.resolve(false);
                }
                throw error;
            },
        });
        fake.contexts.set("s", [user("message")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        await Bun.sleep(30);
        expect(attempts).toBe(3);
        expect(fake.logs.filter((message) => message.includes("memento is still unreachable"))).toHaveLength(1);
    });

    test("a second-attempt late retry saves when the daemon becomes reachable", async () => {
        let attempts = 0;
        const fake = setup(undefined, {
            lateRetryDelaysMs: [1, 1],
            async ingest() {
                attempts++;
                if (attempts < 3) {
                    const error = new MementoError("unavailable", "unavailable", undefined, true);
                    if (attempts === 1) {
                        error.startup = Promise.resolve(false);
                    }
                    throw error;
                }
                return { segments: 1, skipped: 0 };
            },
        });
        fake.contexts.set("s", [user("message")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        await Bun.sleep(30);
        expect(attempts).toBe(3);
        expect(fake.values.get("memento/ingest/s")).toBe("message");
        expect(fake.errors).toHaveLength(1);
    });

    test("late retry uses a successful startup from a later connection failure immediately", async () => {
        let attempts = 0;
        const fake = setup(undefined, {
            lateRetryDelaysMs: [1, 100],
            async ingest() {
                attempts++;
                if (attempts === 1) {
                    const error = new MementoError("unavailable", "unavailable", undefined, true);
                    error.startup = Promise.resolve(false);
                    throw error;
                }
                if (attempts === 2) {
                    const error = new MementoError("unavailable", "unavailable", undefined, true);
                    error.startup = Promise.resolve(true);
                    throw error;
                }
                return { segments: 1, skipped: 0 };
            },
        });
        fake.contexts.set("s", [user("message")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        await Bun.sleep(20);
        expect(attempts).toBe(3);
        expect(fake.values.get("memento/ingest/s")).toBe("message");
    });

    test("stop, forget, and successful flush cancel pending late retries", async () => {
        for (const cancellation of ["stop", "forget", "flush"] as const) {
            let attempts = 0;
            const fake = setup(undefined, {
                lateRetryDelaysMs: [20],
                async ingest() {
                    attempts++;
                    if (attempts === 1) {
                        const error = new MementoError("unavailable", "unavailable", undefined, true);
                        error.startup = Promise.resolve(false);
                        throw error;
                    }
                    return { segments: 1, skipped: 0 };
                },
            });
            fake.contexts.set("s", [user("message")]);
            await fake.ingestor.handleExecutionSucceeded("s");
            if (cancellation === "stop") {
                fake.ingestor.stop();
            } else if (cancellation === "forget") {
                await fake.ingestor.forget("s");
            } else {
                await fake.ingestor.flush("s");
            }
            await Bun.sleep(30);
            expect(attempts).toBe(cancellation === "flush" ? 2 : 1);
        }
    });

    test("forget prevents an in-flight late startup from scheduling another retry", async () => {
        let attempts = 0;
        let resolveStartup!: (ready: boolean) => void;
        const startup = new Promise<boolean>((resolve) => { resolveStartup = resolve; });
        const fake = setup(undefined, {
            lateRetryDelaysMs: [1, 10],
            async ingest() {
                attempts++;
                const error = new MementoError("unavailable", "unavailable", undefined, true);
                if (attempts === 1) {
                    error.startup = Promise.resolve(false);
                } else {
                    error.startup = startup;
                }
                throw error;
            },
        });
        fake.contexts.set("s", [user("message")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        await Bun.sleep(5);
        expect(attempts).toBe(2);
        await fake.ingestor.forget("s");
        resolveStartup(true);
        await Bun.sleep(20);
        expect(attempts).toBe(2);
    });

    test("records successful claims, registrations, and sent batches without message content", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("private-text")]);
        await fake.ingestor.flush("s");
        await fake.ingestor.flush("s");
        expect(fake.activity).toEqual([
            { level: "info", event: "continuation", session: "s", project: "p", detail: { claimed: false } },
            { level: "info", event: "register", session: "s", project: "p" },
            { level: "info", event: "ingest", session: "s", project: "p", detail: { items: 1, segments: 1, skipped: 0, durationMs: expect.any(Number) } },
        ]);
        expect(JSON.stringify(fake.activity)).not.toContain("private-text");
    });
    test("links forks and ingests only messages created at or after the fork", async () => {
        const fake = setup(async () => ({ fork: { sessionID: "parent" }, time: { created: 100 } }));
        fake.contexts.set("fork", [
            { ...user("copied-user"), time: { created: 10 } },
            { ...assistant("copied-assistant", "old"), time: { created: 20 } },
            { ...user("new-user"), time: { created: 100 } },
            { ...assistant("new-assistant", "new"), time: { created: 101 } },
        ]);
        await fake.ingestor.ensureRegistered("fork");
        await fake.ingestor.flush("fork");
        expect(fake.puts).toEqual([{ harness: "opencode", project: "p", session: "fork", parent_harness: "opencode", parent: "parent", parent_cutoff: "1970-01-01T00:00:00.100Z", require_parent: true }]);
        expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["new-user", "new-assistant:text:0"]);
        expect(fake.values.get("memento/ingest/fork")).toBe("new-assistant");
    });

    test("normalizes numeric, Date, and string fork creation times", async () => {
        for (const created of [100, new Date(100), "1970-01-01T01:00:00.100+01:00"]) {
            const fake = setup(async () => ({ fork: { sessionID: "parent" }, time: { created } }));
            fake.contexts.set("fork", [
                { ...user("copied"), time: { created: 99 } },
                { ...user("new"), time: { created: 100 } },
            ]);
            await fake.ingestor.flush("fork");
            expect(fake.puts).toEqual([{ harness: "opencode", project: "p", session: "fork", parent_harness: "opencode", parent: "parent", parent_cutoff: "1970-01-01T00:00:00.100Z", require_parent: true }]);
            expect(JSON.parse(String(fake.values.get("memento/fork/fork")))).toEqual({ sessionID: "parent", created: 100 });
            expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["new"]);
        }
    });

    test("invalid fork creation times log and backfill without a parent", async () => {
        for (const created of [Number.NaN, new Date(Number.NaN), "invalid", 9e15]) {
            const fake = setup(async () => ({ fork: { sessionID: "parent" }, time: { created } }));
            fake.contexts.set("fork", [user("copied")]);
            await fake.ingestor.flush("fork");
            expect(fake.puts).toEqual([{ harness: "opencode", project: "p", session: "fork" }]);
            expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["copied"]);
            expect(fake.errors).toHaveLength(1);
        }
    });

    test("backfills a fork when its parent is unavailable", async () => {
        const values = new Map<string, unknown>();
        const puts: unknown[] = [];
        const ingests: IngestItem[] = [];
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession(value) {
                    puts.push(value);
                    if (value.require_parent) {
                        throw new MementoError("missing parent", "parent_unavailable", 409);
                    }
                },
                async ingest(value) { ingests.push(...value.items); return { segments: value.items.length, skipped: 0 }; },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
                async remove(key) { values.delete(key); },
            },
            async loadSession() { return { fork: { sessionID: "parent" }, time: { created: 100 } }; },
            async loadContext() { return [{ ...user("copied"), time: { created: 1 } }, { ...user("new"), time: { created: 100 } }]; },
            async putInstruction() {},
            harness: "opencode", project: "p", log() {},
        });
        await ingestor.flush("fork");
        expect(puts).toEqual([
            { harness: "opencode", project: "p", session: "fork", parent_harness: "opencode", parent: "parent", parent_cutoff: "1970-01-01T00:00:00.100Z", require_parent: true },
            { harness: "opencode", project: "p", session: "fork" },
        ]);
        expect(values.has("memento/fork/fork")).toBe(false);
        expect(ingests.map((item) => item.source_id)).toEqual(["copied", "new"]);
    });

    test("forget clears cached registration", async () => {
        const fake = setup();
        fake.contexts.set("s", [assistant("a", "text")]);
        await fake.ingestor.flush("s");
        await fake.ingestor.forget("s");
        fake.values.delete("memento/registered/s");
        fake.values.delete("memento/ingest/s");
        await fake.ingestor.flush("s");
        expect(fake.puts).toHaveLength(2);
    });

    test("fork filtering survives a restart and a context without the cursor", async () => {
        const fake = setup(async () => ({ fork: { sessionID: "parent" }, time: { created: 100 } }));
        fake.contexts.set("fork", [{ ...user("copied"), time: { created: 1 } }]);
        await fake.ingestor.flush("fork");
        expect(fake.ingests).toHaveLength(0);
        fake.contexts.set("fork", [
            { ...user("copied"), time: { created: 1 } },
            { ...user("new"), time: { created: 101 } },
        ]);
        await fake.ingestor.flush("fork");
        fake.values.set("memento/ingest/fork", "missing");
        await fake.ingestor.flush("fork");
        expect(fake.ingests.map((entry) => entry.items.map((item) => item.source_id))).toEqual([["new"], ["new"]]);
    });

    test("session lookup failure logs and backfills without a parent", async () => {
        const fake = setup(async () => { throw new Error("lookup failed"); });
        fake.contexts.set("s", [user("a")]);
        await fake.ingestor.flush("s");
        expect(fake.puts).toEqual([{ harness: "opencode", project: "p", session: "s" }]);
        expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["a"]);
        expect(fake.errors).toHaveLength(1);
    });

    test("a non-fork lookup preserves full backfill", async () => {
        const fake = setup(async () => ({ time: { created: 100 } }));
        fake.contexts.set("s", [user("a")]);
        await fake.ingestor.flush("s");
        expect(fake.puts).toEqual([{ harness: "opencode", project: "p", session: "s" }]);
        expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["a"]);
    });

    test("backfills, registers once, and ingests only new messages", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a"), user("b")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        fake.contexts.set("s", [user("a"), user("b"), user("c")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        expect(fake.puts).toHaveLength(1);
        expect(fake.ingests.map((entry) => entry.items.map((item) => item.source_id))).toEqual([["a", "b"], ["c"]]);
        expect(fake.values.get("memento/ingest/s")).toBe("c");
    });

    test("does not advance cursor on failure and retries", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a")]);
        fake.setFail(true);
        await fake.ingestor.handleExecutionSucceeded("s");
        expect(fake.values.get("memento/ingest/s")).toBeUndefined();
        expect(fake.errors).toHaveLength(1);
        fake.setFail(false);
        await fake.ingestor.handleExecutionSucceeded("s");
        expect(fake.values.get("memento/ingest/s")).toBe("a");
        expect(fake.puts).toHaveLength(1);
    });

    test("background ingest retries once after autostart becomes healthy", async () => {
        let ready = false;
        let starts = 0;
        let ingestCalls = 0;
        let successfulIngests = 0;
        const activity: ActivityEntry[] = [];
        const errors: unknown[] = [];
        const values = new Map<string, unknown>([["memento/registered/s", true]]);
        const client = new MementoClient({
            autostart: true,
            mementoBin: "/scratch/memento",
            startupWaitMs: 1000,
            startupPollMs: 5,
            startDaemon() { starts++; },
            fetch: (async (url: string | URL | Request) => {
                const path = new URL(String(url)).pathname;
                if (path === "/v1/ingest") {
                    ingestCalls++;
                }
                if (!ready) {
                    throw Object.assign(new Error("connection refused"), { code: "ECONNREFUSED" });
                }
                if (path === "/health") {
                    return Response.json({ ok: true });
                }
                successfulIngests++;
                return Response.json({ segments: 1, skipped: 0 });
            }) as unknown as typeof fetch,
        });
        const ingestor = createIngestor({
            client,
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return [user("private-text")]; },
            async putInstruction() {},
            harness: "opencode", project: "p",
            activity: { record(entry) { activity.push(entry); } },
            log(_message, error) { errors.push(error); },
        });
        await ingestor.handleExecutionSucceeded("s");
        expect(starts).toBe(1);
        expect(values.has("memento/ingest/s")).toBe(false);
        ready = true;
        await Bun.sleep(30);
        await ingestor.idle();
        expect(ingestCalls).toBe(2);
        expect(successfulIngests).toBe(1);
        expect(values.get("memento/ingest/s")).toBe("private-text");
        expect(errors).toEqual([]);
        expect(activity.filter((entry) => entry.detail?.reason === "autostart_deferred")).toEqual([
            { level: "info", event: "ingest", session: "s", project: "p", detail: { reason: "autostart_deferred" } },
        ]);
        expect(activity.filter((entry) => entry.detail?.reason === "autostart_retry")).toEqual([
            { level: "info", event: "ingest", session: "s", project: "p", detail: { count: 1, reason: "autostart_retry" } },
        ]);
        expect(JSON.stringify(activity)).not.toContain("private-text");
    });

    test("concurrent failures share one background retry", async () => {
        let completeStartup!: (ready: boolean) => void;
        const startup = new Promise<boolean>((resolve) => { completeStartup = resolve; });
        let ready = false;
        let attempts = 0;
        const activity: ActivityEntry[] = [];
        const values = new Map<string, unknown>([["memento/registered/s", true]]);
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                async ingest() {
                    attempts++;
                    if (!ready) {
                        const error = new MementoError("refused", "unavailable", undefined, true);
                        error.startup = startup;
                        throw error;
                    }
                    return { segments: 1, skipped: 0 };
                },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "opencode", project: "p",
            activity: { record(entry) { activity.push(entry); } },
            log() {},
        });
        await Promise.all([ingestor.handleExecutionSucceeded("s"), ingestor.handleExecutionSucceeded("s")]);
        expect(attempts).toBe(2);
        ready = true;
        completeStartup(true);
        await Bun.sleep(0);
        await ingestor.idle();
        expect(attempts).toBe(3);
        expect(activity.filter((entry) => entry.detail?.reason === "autostart_retry")).toHaveLength(1);
    });

    test("startup timeout does not create an ingest retry loop", async () => {
        let starts = 0;
        let attempts = 0;
        const values = new Map<string, unknown>([["memento/registered/s", true]]);
        const activity: ActivityEntry[] = [];
        const errors: string[] = [];
        const client = new MementoClient({
            autostart: true,
            mementoBin: "/scratch/memento",
            startupWaitMs: 10,
            startupPollMs: 2,
            startDaemon() { starts++; },
            fetch: (async (url: string | URL | Request) => {
                if (new URL(String(url)).pathname === "/v1/ingest") {
                    attempts++;
                }
                throw Object.assign(new Error("connection refused"), { code: "ECONNREFUSED" });
            }) as unknown as typeof fetch,
        });
        const ingestor = createIngestor({
            client,
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "opencode", project: "p",
            activity: { record(entry) { activity.push(entry); } },
            log(message) { errors.push(message); },
        });
        await ingestor.handleExecutionSucceeded("s");
        await Bun.sleep(30);
        await ingestor.idle();
        expect(starts).toBe(1);
        expect(attempts).toBe(1);
        expect(values.has("memento/ingest/s")).toBe(false);
        expect(activity.filter((entry) => entry.detail?.reason === "autostart_retry")).toHaveLength(0);
        expect(errors).toEqual(["Failed to ingest session s: autostart failed"]);
    });

    test("new session claim waits for autostart without a warning", async () => {
        let completeStartup!: (ready: boolean) => void;
        const startup = new Promise<boolean>((resolve) => { completeStartup = resolve; });
        const values = new Map<string, unknown>();
        const errors: string[] = [];
        let ready = false;
        const ingestor = createIngestor({
            client: {
                async claimContinuation() {
                    if (!ready) {
                        const error = new MementoError("refused", "unavailable", undefined, true);
                        error.startup = startup;
                        throw error;
                    }
                    return { claimed: false };
                },
                async putSession() {},
                async ingest() { return { segments: 1, skipped: 0 }; },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "opencode", project: "p",
            log(message) { errors.push(message); },
        });
        await ingestor.handleExecutionSucceeded("s");
        expect(errors).toEqual([]);
        ready = true;
        completeStartup(true);
        await Bun.sleep(0);
        await ingestor.idle();
        expect(values.get("memento/ingest/s")).toBe("a");
        expect(errors).toEqual([]);
    });

    test("failed autostart retry is logged", async () => {
        let completeStartup!: (ready: boolean) => void;
        const startup = new Promise<boolean>((resolve) => { completeStartup = resolve; });
        const values = new Map<string, unknown>([["memento/registered/s", true]]);
        const errors: string[] = [];
        let attempts = 0;
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                async ingest() {
                    if (++attempts === 1) {
                        const error = new MementoError("refused", "unavailable", undefined, true);
                        error.startup = startup;
                        throw error;
                    }
                    throw new Error("retry failed");
                },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "opencode", project: "p",
            log(message) { errors.push(message); },
        });
        await ingestor.handleExecutionSucceeded("s");
        completeStartup(true);
        await Bun.sleep(0);
        await ingestor.idle();
        expect(errors).toEqual(["Failed to retry ingest for session s"]);
        expect(values.has("memento/ingest/s")).toBe(false);
    });

    test("serializes same-session events and advances empty mapped messages", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a"), { id: "ignored", type: "other" }]);
        await Promise.all([fake.ingestor.handleExecutionSucceeded("s"), fake.ingestor.handleExecutionSucceeded("s")]);
        await fake.ingestor.idle();
        expect(fake.ingests).toHaveLength(1);
        expect(fake.ingests[0].items.map((item) => item.source_id)).toEqual(["a"]);
        expect(fake.values.get("memento/ingest/s")).toBe("ignored");
    });

    test("registered sessions skip the ingest queue while an ingest is in flight", async () => {
        const values = new Map<string, unknown>();
        const contexts = new Map<string, unknown[]>([["s", [user("a")]]]);
        let releaseIngest!: () => void;
        const ingestHeld = new Promise<void>((resolve) => { releaseIngest = resolve; });
        let ingestStarted!: () => void;
        const ingestStartedSignal = new Promise<void>((resolve) => { ingestStarted = resolve; });
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                async ingest() {
                    ingestStarted();
                    await ingestHeld;
                    return { segments: 1, skipped: 0 };
                },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext(sessionID) { return contexts.get(sessionID) ?? []; },
            async putInstruction() {},
            harness: "opencode",
            project: "p",
            log() {},
        });
        await ingestor.ensureRegistered("s");
        const pendingIngest = ingestor.handleExecutionSucceeded("s");
        await ingestStartedSignal;
        let registrationResolved = false;
        const registration = ingestor.ensureRegistered("s").then(() => { registrationResolved = true; });
        await registration;
        expect(registrationResolved).toBe(true);
        releaseIngest();
        await pendingIngest;
        await ingestor.idle();
    });

    test("unregistered sessions still wait on the ingest queue before registering", async () => {
        const values = new Map<string, unknown>();
        let releaseLoad!: () => void;
        const loadHeld = new Promise<void>((resolve) => { releaseLoad = resolve; });
        let loadStarted!: () => void;
        const loadStartedSignal = new Promise<void>((resolve) => { loadStarted = resolve; });
        let putSessionCalls = 0;
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() { putSessionCalls += 1; },
                async ingest() { return { segments: 0, skipped: 0 }; },
            },
            storage: {
                async get(key) { return values.get(key); },
                async set(key, value) { values.set(key, value); },
            },
            async loadContext() { return []; },
            async loadSession() {
                loadStarted();
                await loadHeld;
                return { time: { created: 0 } };
            },
            async putInstruction() {},
            harness: "opencode",
            project: "p",
            log() {},
        });
        const blockedQueue = ingestor.flush("s");
        await loadStartedSignal;
        const registration = ingestor.ensureRegistered("s");
        await Promise.resolve();
        await Promise.resolve();
        expect(putSessionCalls).toBe(0);
        releaseLoad();
        await blockedQueue;
        await registration;
        expect(putSessionCalls).toBe(1);
    });

    test("imports user and assistant items without kind hints", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a"), assistant("b", "decision")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests[0].items.map((item) => item.kind_hint)).toEqual([null, null]);
    });

    test("markRegistered prevents a parent-clearing registration", async () => {
        const fake = setup();
        await fake.ingestor.markRegistered("s");
        fake.contexts.set("s", [user("a")]);
        await fake.ingestor.handleExecutionSucceeded("s");
        expect(fake.puts).toHaveLength(0);
        expect(fake.values.get("memento/registered/s")).toBe(true);
    });

    test("skips identical assistant payloads and sends grown content", async () => {
        const fake = setup();
        fake.contexts.set("s", [assistant("a", "first")]);
        await fake.ingestor.flush("s");
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(1);
        fake.contexts.set("s", [assistant("a", "first and more")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(2);
        expect(fake.ingests[1].items[0].text).toBe("first and more");
    });

    test("sends changed tool results and new messages", async () => {
        const fake = setup();
        const message = (output: string) => ({
            id: "a",
            type: "assistant",
            time: { created: 0 },
            content: [
                { type: "text", text: "first" },
                { type: "tool", id: "t", name: "bash", state: { status: "completed", input: {}, content: [{ type: "text", text: output }] } },
            ],
        });
        fake.contexts.set("s", [message("before")]);
        await fake.ingestor.flush("s");
        fake.contexts.set("s", [message("after")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(2);
        expect(fake.ingests[1].items[1].tool?.output).toBe("after");
        fake.contexts.set("s", [message("after"), user("b")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(3);
        expect(fake.ingests[2].items.map((item) => item.source_id)).toEqual(["a:text:0", "a:tool:t", "b"]);
    });

    test("retries a failed changed payload without caching it", async () => {
        const fake = setup();
        fake.contexts.set("s", [assistant("a", "first")]);
        await fake.ingestor.flush("s");
        fake.contexts.set("s", [assistant("a", "changed")]);
        fake.setFail(true);
        await expect(fake.ingestor.flush("s")).rejects.toThrow("ingest failed");
        fake.setFail(false);
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(2);
        expect(fake.ingests[1].items[0].text).toBe("changed");
    });

    test("forget clears the successful payload hash", async () => {
        const fake = setup();
        fake.contexts.set("s", [assistant("a", "first")]);
        await fake.ingestor.flush("s");
        await fake.ingestor.forget("s");
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(2);
    });

    test("evicts least recently used sessions and reloads durable registration", async () => {
        const fake = setup();
        for (let i = 0; i < 64; i++) {
            fake.contexts.set(`s${i}`, [assistant("a", "text")]);
            await fake.ingestor.flush(`s${i}`);
        }
        await fake.ingestor.flush("s0");
        fake.contexts.set("s64", [assistant("a", "text")]);
        await fake.ingestor.flush("s64");
        await fake.ingestor.flush("s0");
        await fake.ingestor.flush("s1");
        expect(fake.puts).toHaveLength(65);
    });

    test("flush rejects to its caller but leaves the queue healthy", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a")]);
        fake.setFail(true);
        await expect(fake.ingestor.flush("s")).rejects.toThrow("ingest failed");
        fake.setFail(false);
        await fake.ingestor.flush("s");
        expect(fake.ingests).toHaveLength(1);
    });

    test("flush waits for an in-flight background ingest", async () => {
        const order: string[] = [];
        let release: (() => void) | undefined;
        const gate = new Promise<void>((resolve) => { release = resolve; });
        let count = 0;
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                async ingest() {
                    order.push(`start-${++count}`);
                    if (count === 1) { await gate; }
                    order.push(`end-${count}`);
                    return { segments: 1, skipped: 0 };
                },
            },
            storage: { async get() { return undefined; }, async set() {} },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "h", project: "p", log() {},
        });
        const first = ingestor.handleExecutionSucceeded("s");
        while (!order.length) { await Promise.resolve(); }
        const second = ingestor.flush("s");
        expect(order).toEqual(["start-1"]);
        release!();
        await Promise.all([first, second]);
        expect(order).toEqual(["start-1", "end-1", "start-2", "end-2"]);
    });

    test("flushWithin reports completion and timeout without cancelling serialized ingest", async () => {
        const fast = setup();
        fast.contexts.set("fast", [user("a")]);
        expect(await fast.ingestor.flushWithin("fast", 1000)).toBe("complete");

        const values = new Map<string, unknown>();
        let release!: () => void;
        let started!: () => void;
        const gate = new Promise<void>((resolve) => { release = resolve; });
        const begin = new Promise<void>((resolve) => { started = resolve; });
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                async ingest() { started(); await gate; return { segments: 1, skipped: 0 }; },
            },
            storage: { async get(key) { return values.get(key); }, async set(key, value) { values.set(key, value); } },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "h", project: "p", log() {},
        });
        expect(await ingestor.flushWithin("slow", 1)).toBe("timeout");
        await begin;
        let idleFinished = false;
        const idle = ingestor.idle().then(() => { idleFinished = true; });
        await Promise.resolve();
        expect(idleFinished).toBe(false);
        release();
        await idle;
        expect(idleFinished).toBe(true);
        expect(values.get("memento/ingest/slow")).toBe("a");
    });

    test("flushWithin propagates a rejection that wins before the timeout", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("a")]);
        fake.setFail(true);
        await expect(fake.ingestor.flushWithin("s", 1000)).rejects.toThrow("ingest failed");
    });

    test("flushWithin logs a late rejection after its timeout", async () => {
        const logs: unknown[] = [];
        let rejectIngest!: (error: Error) => void;
        let started!: () => void;
        const begin = new Promise<void>((resolve) => { started = resolve; });
        const values = new Map<string, unknown>();
        const ingestor = createIngestor({
            client: {
                async claimContinuation() { return { claimed: false }; },
                async putSession() {},
                ingest() {
                    started();
                    return new Promise<never>((_resolve, reject) => { rejectIngest = reject; });
                },
            },
            storage: { async get(key) { return values.get(key); }, async set(key, value) { values.set(key, value); } },
            async loadContext() { return [user("a")]; },
            async putInstruction() {},
            harness: "h", project: "p",
            log(message, error) { logs.push([message, error]); },
        });
        expect(await ingestor.flushWithin("s", 1)).toBe("timeout");
        await begin;
        const failure = new Error("late failure");
        rejectIngest(failure);
        await ingestor.idle();
        expect(logs).toEqual([["Failed to finish background flush for session s", failure]]);
    });

    test("flushWithin clears its timer when ingestion wins", async () => {
        const cleared: unknown[] = [];
        globalThis.setTimeout = ((callback: TimerHandler) => {
            void callback;
            return 123 as unknown as ReturnType<typeof setTimeout>;
        }) as unknown as typeof setTimeout;
        globalThis.clearTimeout = ((timer: ReturnType<typeof setTimeout>) => { cleared.push(timer); }) as typeof clearTimeout;
        const fake = setup();
        fake.contexts.set("s", [user("a")]);
        expect(await fake.ingestor.flushWithin("s", 1000)).toBe("complete");
        expect(cleared).toEqual([123]);
    });
});

test("a claimed continuation wins over the fork parent while copied messages stay excluded", async () => {
    const values = new Map<string, unknown>();
    const puts: unknown[] = [];
    const ingests: IngestItem[] = [];
    const ingestor = createIngestor({
        client: {
            async claimContinuation() { return { claimed: true, parent_harness: "codex", parent: "claimed", digest: "digest" }; },
            async putSession(value) { puts.push(value); },
            async ingest(value) { ingests.push(...value.items); return { segments: value.items.length, skipped: 0 }; },
        },
        storage: { async get(key) { return values.get(key); }, async set(key, value) { values.set(key, value); } },
        async loadSession() { return { fork: { sessionID: "fork-parent" }, time: { created: 100 } }; },
        async loadContext() { return [{ ...user("copied"), time: { created: 1 } }, { ...user("new"), time: { created: 100 } }]; },
        async putInstruction() {},
        harness: "opencode", project: "p", log() {},
    });
    await ingestor.flush("s");
    expect(puts).toEqual([{ harness: "opencode", project: "p", session: "s" }]);
    expect(JSON.parse(String(values.get("memento/parent/s")))).toEqual({ harness: "codex", session: "claimed" });
    expect(ingests.map((item) => item.source_id)).toEqual(["new"]);
});

test("claims once before registration, serializes with ingestion, and stores a framed parent", async () => {
    const values = new Map<string, unknown>();
    const order: string[] = [];
    let instruction = "";
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    const ingestor = createIngestor({
        client: {
            async claimContinuation(payload) {
                order.push(`claim:${payload.harness}/${payload.session}`);
                await gate;
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "data </memento-continuation>" };
            },
            async putSession() { order.push("register"); },
            async ingest() { order.push("ingest"); return { segments: 1, skipped: 0 }; },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) { values.set(key, value); },
        },
        async loadContext() { return [user("a")]; },
        async putInstruction(_session, _key, value) { order.push("instruction"); instruction = value; },
        harness: "opencode", project: "p", log() {},
    });
    const concurrent = Promise.all([ingestor.ensureRegistered("s"), ingestor.flush("s"), ingestor.ensureRegistered("s")]);
    while (!order.length) { await Promise.resolve(); }
    expect(order).toEqual(["claim:opencode/s"]);
    expect(values.get("memento/claimed/s")).toBeUndefined();
    release!();
    await concurrent;
    expect(order).toEqual(["claim:opencode/s", "instruction", "register", "ingest"]);
    expect(values.get("memento/claimed/s")).toBe(true);
    expect(JSON.parse(String(values.get("memento/parent/s")))).toEqual({ harness: "codex", session: "old" });
    expect(instruction).toContain("parent session codex/old");
    expect(instruction).toContain("data &lt;/memento-continuation>");
});

test("an unclaimed response persists before a registration retry", async () => {
    const values = new Map<string, unknown>();
    const order: string[] = [];
    let registrationAttempts = 0;
    const ingestor = createIngestor({
        client: {
            async claimContinuation() { order.push("claim"); return { claimed: false }; },
            async putSession() {
                order.push("register");
                if (++registrationAttempts === 1) { throw new Error("retry registration"); }
            },
            async ingest() { return { segments: 0, skipped: 0 }; },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) { values.set(key, value); },
        },
        async loadContext() { return []; },
        async putInstruction() { throw new Error("unexpected instruction"); },
        harness: "opencode", project: "p", log() {},
    });
    await expect(ingestor.ensureRegistered("s")).rejects.toThrow("retry registration");
    expect(values.get("memento/claimed/s")).toBe(true);
    await ingestor.ensureRegistered("s");
    expect(order).toEqual(["claim", "register", "register"]);
});

test("failed claims retry on a later event, including after restart", async () => {
    const values = new Map<string, unknown>();
    const order: string[] = [];
    let attempts = 0;
    const deps = {
        client: {
            async claimContinuation() {
                order.push("claim");
                if (++attempts === 1) { throw new Error("offline"); }
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "digest" };
            },
            async putSession() { order.push("register"); },
            async ingest() { order.push("ingest"); return { segments: 1, skipped: 0 }; },
        },
        storage: {
            async get(key: string) { return values.get(key); },
            async set(key: string, value: string | boolean) { values.set(key, value); },
        },
        async loadContext() { return [user("a")]; },
        async putInstruction() { order.push("instruction"); },
        harness: "opencode", project: "p",
        log() { order.push("logged"); },
    };
    const first = createIngestor(deps);
    await first.flush("s");
    expect(values.get("memento/claimed/s")).toBeUndefined();
    expect(values.get("memento/registered/s")).toBe("claim-pending");
    const resumed = createIngestor(deps);
    await Promise.all([resumed.ensureRegistered("s"), resumed.ensureRegistered("s"), resumed.flush("s")]);
    expect(order).toEqual(["claim", "logged", "register", "ingest", "claim", "instruction"]);
    expect(values.get("memento/claimed/s")).toBe(true);
    expect(values.get("memento/registered/s")).toBe(true);
    expect(JSON.parse(String(values.get("memento/parent/s")))).toEqual({ harness: "codex", session: "old" });
});

test("reclaims after an instruction failure and marks the claim complete only after success", async () => {
    const values = new Map<string, unknown>();
    const instructions = new Map<string, string>();
    const order: string[] = [];
    let instructionAttempts = 0;
    const ingestor = createIngestor({
        client: {
            async claimContinuation() {
                order.push("claim");
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "digest" };
            },
            async putSession() { order.push("register"); },
            async ingest() { return { segments: 0, skipped: 0 }; },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) {
                if (key === "memento/parent/s") { order.push("parent"); }
                if (key === "memento/claimed/s") { order.push("completed"); }
                values.set(key, value);
            },
        },
        async loadContext() { return []; },
        async putInstruction(session, key, value) {
            order.push("instruction");
            expect(values.get("memento/claimed/s")).toBeUndefined();
            if (++instructionAttempts === 1) { throw new Error("instruction unavailable"); }
            instructions.set(`${session}/${key}`, value);
        },
        harness: "opencode", project: "p",
        log() { order.push("logged"); },
    });
    await ingestor.ensureRegistered("s");
    expect(values.get("memento/claimed/s")).toBeUndefined();
    expect(values.get("memento/registered/s")).toBe("claim-pending");
    expect(instructions.size).toBe(0);
    await ingestor.ensureRegistered("s");
    expect(order).toEqual(["claim", "parent", "instruction", "logged", "register", "claim", "parent", "instruction", "completed"]);
    expect(values.get("memento/claimed/s")).toBe(true);
    expect(values.get("memento/registered/s")).toBe(true);
    expect(JSON.parse(String(values.get("memento/parent/s")))).toEqual({ harness: "codex", session: "old" });
    expect(instructions.get("s/memento-continuation")).toContain("parent session codex/old");
});

test("reclaims after a parent save failure", async () => {
    const values = new Map<string, unknown>();
    let claims = 0;
    let failParent = true;
    let instructions = 0;
    const ingestor = createIngestor({
        client: {
            async claimContinuation() {
                claims++;
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "digest" };
            },
            async putSession() {},
            async ingest() { return { segments: 0, skipped: 0 }; },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) {
                if (key === "memento/parent/s" && failParent) {
                    failParent = false;
                    throw new Error("parent unavailable");
                }
                values.set(key, value);
            },
        },
        async loadContext() { return []; },
        async putInstruction() { instructions++; },
        harness: "opencode", project: "p", log() {},
    });
    await ingestor.ensureRegistered("s");
    expect(values.get("memento/claimed/s")).toBeUndefined();
    expect(instructions).toBe(0);
    await ingestor.ensureRegistered("s");
    expect(claims).toBe(2);
    expect(instructions).toBe(1);
    expect(values.get("memento/claimed/s")).toBe(true);
});

test("repeated successful claims replace the fixed continuation instruction", async () => {
    const values = new Map<string, unknown>();
    const instructions = new Map<string, string>();
    let attempts = 0;
    let failClaimMarker = true;
    const ingestor = createIngestor({
        client: {
            async claimContinuation() {
                attempts++;
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "digest" };
            },
            async putSession() {},
            async ingest() { return { segments: 0, skipped: 0 }; },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) {
                if (key === "memento/claimed/s" && failClaimMarker) {
                    failClaimMarker = false;
                    throw new Error("claim marker unavailable");
                }
                values.set(key, value);
            },
        },
        async loadContext() { return []; },
        async putInstruction(session, key, value) { instructions.set(`${session}/${key}`, value); },
        harness: "opencode", project: "p", log() {},
    });
    await ingestor.ensureRegistered("s");
    await ingestor.ensureRegistered("s");
    expect(attempts).toBe(2);
    expect(instructions.size).toBe(1);
    expect(instructions.get("s/memento-continuation")).toContain("parent session codex/old");
    values.delete("memento/registered/s");
    values.delete("memento/claimed/s");
    await createIngestor({
        client: {
            async claimContinuation() {
                attempts++;
                return { claimed: true, parent_harness: "codex", parent: "old", digest: "digest" };
            },
            async putSession() {},
            async ingest() { return { segments: 0, skipped: 0 }; },
        },
        storage: { async get(key) { return values.get(key); }, async set(key, value) { values.set(key, value); } },
        async loadContext() { return []; },
        async putInstruction(session, key, value) { instructions.set(`${session}/${key}`, value); },
        harness: "opencode", project: "p", log() {},
    }).ensureRegistered("s");
    expect(attempts).toBe(3);
    expect(instructions.size).toBe(1);
});

describe("batched backlog ingestion", () => {
    const backlog = (count: number) => Array.from({ length: count }, (_, index) => user(`m${index}`));

    const toolItem = (name: string, input: unknown, output: string | null = null): IngestItem => ({
        source_id: "tool",
        ts: "2026-01-01T00:00:00.000Z",
        role: "tool",
        text: "",
        kind_hint: null,
        tool: { name, input, output, ok: true },
    });

    test("estimates embedding characters by item type and tool caps", () => {
        expect(estimatedEmbedChars({ ...toolItem("unused", null), role: "assistant", text: "hello", tool: null })).toBe(5);
        expect(estimatedEmbedChars(toolItem("bash", { command: "c".repeat(3000) }, "o".repeat(9000)))).toBe(10_000);
        expect(estimatedEmbedChars(toolItem("edit", { body: "x".repeat(9000) }))).toBe(8000);
        expect(estimatedEmbedChars(toolItem("task", {}, "o".repeat(9000)))).toBe(8000);
        expect(estimatedEmbedChars(toolItem("other", { value: "x".repeat(600) }))).toBe(500);
    });

    test("embed budget starts a new batch between units", () => {
        const batches = batchMessages([assistant("a", "x".repeat(60)), assistant("b", "y".repeat(60))], 64, 100_000, new Map(), 100);
        expect(batches.map((batch) => batch.items.map((item) => item.source_id))).toEqual([["a:text:0"], ["b:text:0"]]);
    });

    test("splits oversized units at item boundaries and keeps cursor on the final part", () => {
        const message = {
            id: "large",
            type: "assistant",
            time: { created: 0 },
            content: [
                { type: "text", text: "x".repeat(60) },
                { type: "text", text: "y".repeat(60) },
                { type: "text", text: "z".repeat(101) },
            ],
        };
        const batches = batchMessages([user("previous"), message], 64, 100_000, new Map(), 100);
        expect(batches.map((batch) => batch.items.map((item) => item.source_id))).toEqual([
            ["previous"],
            ["large:text:0"],
            ["large:text:1"],
            ["large:text:2"],
        ]);
        expect(batches.map((batch) => batch.cursor)).toEqual(["previous", undefined, undefined, "large"]);
    });

    test("keeps recall references with the split items they reference", () => {
        const message = {
            id: "large",
            type: "assistant",
            time: { created: 0 },
            content: [
                { type: "text", text: "x".repeat(60) },
                { type: "text", text: "y".repeat(60) },
            ],
        };
        const provenance = new Map([
            ["large:text:0", new Set(["first reference"])],
            ["large:text:1", new Set(["second reference"])],
        ]);
        const batches = batchMessages([message], 64, 100_000, provenance, 100);
        expect(batches.map((batch) => batch.recall)).toEqual([
            [{ source_ids: ["large:text:0"], text: "first reference" }],
            [{ source_ids: ["large:text:1"], text: "second reference" }],
        ]);
    });

    test("keeps an item over the embed budget alone", () => {
        const batches = batchMessages([assistant("large", "x".repeat(101)), assistant("small", "y")], 64, 100_000, new Map(), 100);
        expect(batches.map((batch) => batch.items.map((item) => item.source_id))).toEqual([["large:text:0"], ["small:text:0"]]);
    });

    test("batches large tool units in linear time", () => {
        const largeUnit = {
            id: "large-unit",
            type: "assistant",
            time: { created: 0 },
            content: Array.from({ length: 400 }, (_, index) => ({
                type: "tool",
                id: `tool-${index}`,
                name: "task",
                state: { status: "completed", input: {}, content: [{ type: "text", text: "x".repeat(60_000) }] },
            })),
        };
        const messages = [largeUnit, ...Array.from({ length: 50 }, (_, index) => user(`small-${index}`))];
        const started = performance.now();
        const batches = batchMessages(messages);
        expect(performance.now() - started).toBeLessThan(500);
        for (const batch of batches) {
            expect(batch.items.length <= 64 || batch.items.length === 1).toBe(true);
            expect(batch.items.reduce((total, item) => total + estimatedEmbedChars(item), 0) <= 96_000
                || batch.items.length === 1).toBe(true);
            expect(new TextEncoder().encode(JSON.stringify(batch.items)).length <= 2 * 1024 * 1024
                || batch.items.length === 1).toBe(true);
        }
    });

    test("splits a backlog into bounded batches and advances the cursor per batch", async () => {
        const fake = setup();
        fake.contexts.set("s", backlog(150));
        await fake.ingestor.flush("s");
        expect(fake.ingests.map((value) => value.items.length)).toEqual([64, 64, 22]);
        expect(fake.values.get("memento/ingest/s")).toBe("m149");
        const batchDetails = fake.activity.filter((entry) => entry.event === "ingest").map((entry) => [entry.detail?.batch, entry.detail?.batches]);
        expect(batchDetails).toEqual([[1, 3], [2, 3], [3, 3]]);
    });

    test("a failure on batch N keeps the cursor of batch N-1 and resumes from N", async () => {
        const fake = setup();
        fake.contexts.set("s", backlog(150));
        let calls = 0;
        const original = fake.ingests.push.bind(fake.ingests);
        fake.ingests.push = ((value: { session: string; items: IngestItem[]; recall?: { source_ids: string[]; text: string }[] }) => {
            calls += 1;
            if (calls === 3) { throw new Error("timeout"); }
            return original(value);
        }) as typeof fake.ingests.push;
        await expect(fake.ingestor.flush("s")).rejects.toThrow("timeout");
        expect(fake.values.get("memento/ingest/s")).toBe("m127");
        fake.ingests.push = original;
        await fake.ingestor.flush("s");
        expect(fake.ingests.map((value) => value.items.length)).toEqual([64, 64, 22]);
        expect(fake.ingests[2].items[0].source_id).toBe("m128");
    });

    test("overlapping flushes drain a session once", async () => {
        const fake = setup();
        fake.contexts.set("s", backlog(130));
        await Promise.all([fake.ingestor.flush("s"), fake.ingestor.flush("s"), fake.ingestor.flush("s")]);
        const sent = fake.ingests.flatMap((value) => value.items.map((item) => item.source_id));
        expect(sent).toHaveLength(130);
        expect(new Set(sent).size).toBe(130);
    });

    test("byte limit starts a new batch", async () => {
        const { batchMessages } = await import("../src/ingest");
        const batches = batchMessages([user("a"), user("b"), user("c")], 64, 1);
        expect(batches.map((batch) => batch.items.length)).toEqual([1, 1, 1]);
    });
    test("provenance groups equal references and counts their UTF-8 bytes", async () => {
        const { batchMessages } = await import("../src/ingest");
        const transcript = await import("../src/transcript");
        const messages = [assistant("a", "reply"), assistant("b", "reply")];
        const text = "recalled café facts";
        const group = { source_ids: ["a:text:0", "b:text:0"], text };
        const entries = [...messages.flatMap(transcript.mapMessage), group];
        const bytes = entries.reduce((total, entry) => total + new TextEncoder().encode(JSON.stringify(entry)).length + 1, 0);
        const provenance = new Map(group.source_ids.map((sourceID) => [sourceID, new Set([text])]));
        expect(batchMessages(messages, 64, bytes, provenance).map((batch) => batch.recall)).toEqual([[group]]);
        expect(batchMessages(messages, 64, bytes - 1, provenance)).toHaveLength(2);
    });
    test("an oversized single message still uploads alone", async () => {
        const fake = setup();
        const message = assistant("large", "x".repeat(2 * 1024 * 1024 + 32));
        fake.contexts.set("s", [message, user("next")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.map((call) => call.items.length)).toEqual([1, 1]);
        expect(fake.values.get("memento/ingest/s")).toBe("next");
    });
    test("only assistant text after the recall tool carries tool provenance", async () => {
        const fake = setup();
        const toolMessage = (id: string, name: string) => ({
            id, type: "assistant", time: { created: 0 },
            content: [
                { type: "text", text: "before" },
                { type: "tool", id: `${id}-call`, name, state: { status: "completed", input: {}, content: [{ type: "text", text: "found" }] } },
                { type: "text", text: "after" },
            ],
        });
        fake.contexts.set("s", [user("u1"), toolMessage("a1", "memento_memento/memory_search")]);
        await fake.ingestor.flush("s");
        const recall = fake.ingests.flatMap((call) => call.recall ?? []);
        expect(recall).toEqual([{ source_ids: ["a1:text:2"], text: "found" }]);
    });
    test("reasoning items in a recalled message carry the same provenance as its text", async () => {
        const fake = setup();
        fake.contexts.set("s", [{
            id: "a1",
            type: "assistant",
            time: { created: 0 },
            content: [
                { type: "tool", id: "call", name: "memento/memory_search", state: { status: "completed", input: {}, content: [{ type: "text", text: "found" }] } },
                { type: "text", text: "answer" },
                { type: "reasoning", text: "because" },
            ],
        }]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((call) => call.recall ?? [])).toEqual([{
            source_ids: ["a1:text:1", "a1:reasoning:2"],
            text: "found",
        }]);
    });
    test("reasoning between assistant text and tool items does not split recall state", () => {
        const textItem: IngestItem = {
            source_id: "a1:text:0",
            ts: "1970-01-01T00:00:00.000Z",
            role: "assistant",
            text: "answer",
            kind_hint: null,
            tool: null,
        };
        const reasoningItem: IngestItem = {
            source_id: "a1:reasoning:1",
            ts: "1970-01-01T00:00:00.000Z",
            role: "assistant",
            text: "because",
            kind_hint: null,
            tool: null,
            reasoning: true,
        };
        const toolItemForMessage: IngestItem = {
            source_id: "a1:tool:call",
            ts: "1970-01-01T00:00:00.000Z",
            role: "tool",
            text: "",
            kind_hint: null,
            tool: { name: "shell", input: {}, output: "", ok: true },
        };
        const initialState = {
            turnRecalled: true,
            turnText: "found",
            lastMessageKey: "a1",
            beforeLastMessage: { turnRecalled: true, injectionPending: false, turnText: "found", injectionText: "" },
        };
        const withoutReasoning = applyRecall(initialState, [{ items: [textItem, toolItemForMessage] }]);
        const withReasoning = applyRecall(initialState, [{ items: [textItem, reasoningItem, toolItemForMessage] }]);
        expect(withReasoning.turnRecalled).toBe(withoutReasoning.turnRecalled);
        expect(withReasoning.injectionPending).toBe(withoutReasoning.injectionPending);
        expect(withReasoning.turnText).toBe(withoutReasoning.turnText);
        expect(withReasoning.injectionText).toBe(withoutReasoning.injectionText);
        expect(withReasoning.lastMessageKey).toBe(withoutReasoning.lastMessageKey);
        expect(withReasoning.beforeLastMessage).toEqual(withoutReasoning.beforeLastMessage);
        expect(withReasoning.references.get("a1:text:0")).toEqual(withoutReasoning.references.get("a1:text:0"));
        expect(withReasoning.references.get("a1:reasoning:1")).toEqual(new Set(["found"]));
    });
    test("recall reference ends at the next user message", async () => {
        const fake = setup();
        fake.contexts.set("s", [
            user("u1"),
            {
                id: "a1", type: "assistant", time: { created: 0 },
                content: [
                    { type: "tool", id: "call", name: "memento/memory_search", state: { status: "completed", input: {}, content: [{ type: "text", text: "result one" }] } },
                    { type: "text", text: "answer one" },
                ],
            },
            user("u2"),
            {
                id: "a2", type: "assistant", time: { created: 0 },
                content: [
                    { type: "tool", id: "other", name: "shell", state: { status: "completed", input: {}, content: [{ type: "text", text: "other output" }] } },
                    { type: "text", text: "answer two" },
                ],
            },
        ]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((call) => call.recall ?? [])).toEqual([{ source_ids: ["a1:text:1"], text: "result one" }]);
    });
    test("injection provenance does not leak to a following user turn", async () => {
        const fake = setup();
        fake.ingestor.noteInjection("s", "h1", "injected reference");
        fake.contexts.set("s", [user("u1"), assistant("a1", "first answer"), user("u2"), assistant("a2", "second answer")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((call) => call.recall ?? [])).toEqual([{ source_ids: ["a1:text:0"], text: "injected reference" }]);
    });
    const DIGEST_FACTS = "The storage backend is SQLite for native mode and Qdrant for docker mode. Embedding model snowflake arctic embed small with migration from qdrant to sqlite.";
    const ECHO_NOTE = "Remember we decided the storage backend is SQLite in native mode and Qdrant in docker mode, with embedding model snowflake arctic embed small.";
    const NEW_WORK_NOTE = "Implemented the echo tokenizer in crates memento core and added fixture tests for the parity suite across rust and typescript, storage backend unchanged.";
    const referencesByText = (fake: ReturnType<typeof setup>) => Object.fromEntries(fake.ingests.flatMap((call) => call.items.flatMap((item) => {
        const references = fake.ingests.flatMap((ingest) => ingest.recall ?? []).filter((group) => group.source_ids.includes(item.source_id));
        return references.map((reference) => [`${item.text},${reference.text}`, true]);
    })));

    test("injection text is attached as provenance to assistant items in its turn", async () => {
        const fake = setup();
        fake.ingestor.noteInjection("s", "h1", DIGEST_FACTS);
        fake.contexts.set("s", [user("u1"), assistant("a1", ECHO_NOTE), assistant("a2", NEW_WORK_NOTE)]);
        await fake.ingestor.flush("s");
        expect(Object.keys(referencesByText(fake))).toEqual([`${ECHO_NOTE},${DIGEST_FACTS}`, `${NEW_WORK_NOTE},${DIGEST_FACTS}`]);
    });
    test("injection without text keeps flagging every assistant item", async () => {
        const fake = setup();
        fake.ingestor.noteInjection("s", "h1");
        fake.contexts.set("s", [user("u1"), assistant("a1", NEW_WORK_NOTE)]);
        await fake.ingestor.flush("s");
        expect(Object.keys(referencesByText(fake))).toEqual([`${NEW_WORK_NOTE},`]);
    });
    test("tool part output is the reference and empty output keeps flagging", async () => {
        const fake = setup();
        const recallMessage = (id: string, output: string, texts: string[]) => ({
            id, type: "assistant", time: { created: 0 },
            content: [
                { type: "tool", id: `${id}-call`, name: "mcp__memento__memory_search", state: { status: "completed", input: {}, content: output ? [{ type: "text", text: output }] : [] } },
                ...texts.map((text) => ({ type: "text", text })),
            ],
        });
        fake.contexts.set("s", [user("u1"), recallMessage("a1", DIGEST_FACTS, [ECHO_NOTE, NEW_WORK_NOTE]), user("u2"), recallMessage("a2", "", ["second turn new work item written without any recalled text available"])]);
        await fake.ingestor.flush("s");
        expect(Object.keys(referencesByText(fake))).toEqual([
            `${ECHO_NOTE},${DIGEST_FACTS}`,
            `${NEW_WORK_NOTE},${DIGEST_FACTS}`,
            "second turn new work item written without any recalled text available,",
        ]);
    });
    test("explicit recall accumulates search output across cursor replay without tool parts", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("u1"), assistant("a1", "before")]);
        await fake.ingestor.flush("s");
        await fake.ingestor.noteRecall("s", DIGEST_FACTS);
        await fake.ingestor.noteRecall("s");
        await fake.ingestor.noteRecall("s", "second result");
        fake.contexts.set("s", [user("u1"), assistant("a1", ECHO_NOTE), assistant("a2", NEW_WORK_NOTE)]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.at(-1)!.recall).toEqual([{ source_ids: ["a1:text:0", "a2:text:0"], text: `${DIGEST_FACTS}\nsecond result` }]);
    });
    test("rewind keeps the recalled text of the re-sent last assistant message", async () => {
        const fake = setup();
        const recallMessage = (id: string, texts: string[]) => ({
            id, type: "assistant", time: { created: 0 },
            content: [
                { type: "tool", id: `${id}-call`, name: "mcp__memento__memory_search", state: { status: "completed", input: {}, content: [{ type: "text", text: DIGEST_FACTS }] } },
                ...texts.map((text) => ({ type: "text", text })),
            ],
        });
        fake.contexts.set("s", [user("u1"), recallMessage("a1", [ECHO_NOTE])]);
        await fake.ingestor.flush("s");
        fake.contexts.set("s", [user("u1"), recallMessage("a1", [ECHO_NOTE, NEW_WORK_NOTE])]);
        await fake.ingestor.flush("s");
        expect(fake.ingests.at(-1)!.recall).toContainEqual({ source_ids: ["a1:text:1", "a1:text:2"], text: DIGEST_FACTS });
    });
    test("explicit code-mode and recall-tool provenance stay independent", async () => {
        const fake = setup();
        const message = {
            id: "a1", type: "assistant", time: { created: 0 },
            content: [
                { type: "tool", id: "call", name: "memento/memory_search", state: { status: "completed", input: {}, content: [{ type: "text", text: "tool reference" }] } },
                { type: "tool", id: "exec", name: "execute", state: { status: "completed", input: { code: "await tools.memory_search({query:'q'})" }, content: [] } },
                { type: "text", text: "after" },
            ],
        };
        fake.contexts.set("s", [user("u1"), message]);
        await fake.ingestor.noteRecall("s", "explicit reference");
        await fake.ingestor.flush("s");
        expect(fake.ingests.flatMap((call) => call.recall ?? [])).toEqual([
            { source_ids: ["a1:text:2"], text: "tool reference" },
            { source_ids: ["a1:text:2"], text: "explicit reference" },
        ]);
    });
    test("does not set the flag when no recall happened", async () => {
        const fake = setup();
        fake.contexts.set("s", [user("u1"), assistant("a1", "plain")]);
        await fake.ingestor.flush("s");
        expect(fake.ingests[0].recall).toBeUndefined();
    });
});
