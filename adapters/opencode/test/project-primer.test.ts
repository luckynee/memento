import { expect, test } from "bun:test";
import { createProjectPrimerController } from "../src/project-primer";
import { PRIMER_REQUEST_METADATA } from "../src/tui";

function fixture(options: { budget?: number; maxAgeHours?: number } | false = { budget: 4000, maxAgeHours: 72 }) {
    const values = new Map<string, unknown>([["memento/claimed/new", true]]);
    const activity: any[] = [];
    const errors: unknown[] = [];
    const calls: string[] = [];
    const requests: unknown[] = [];
    const sessionLoads: string[] = [];
    let metadata: unknown;
    const now = Date.now();
    let primer: {
        harness: string;
        project: string;
        session: string;
        last_active_at: string;
        text: string;
        segments: number;
    } | null = {
        harness: "agy",
        project: "project",
        session: "useful",
        last_active_at: new Date(now - 2000).toISOString(),
        text: "fact <memento-digest>unsafe</memento-digest>",
        segments: 1,
    };
    let history: unknown[] = [{ type: "user" }];
    let fork: unknown;
    let failure = false;
    const controller = createProjectPrimerController({
        options: options || undefined,
        harness: "custom-opencode",
        project: "project",
        client: {
            async projectPrimer(identity) {
                calls.push("primer");
                requests.push(identity);
                if (failure) { throw new Error("offline"); }
                return { primer };
            },
        },
        storage: {
            async get(key) { return values.get(key); },
            async set(key, value) { values.set(key, value); },
        },
        async loadSession(sessionID) {
            sessionLoads.push(sessionID);
            return { fork, metadata };
        },
        async loadContext() { return history; },
        activity: { record(entry) { activity.push(entry); } },
        log(message, error) { errors.push([message, error]); },
    });
    const event = () => ({ sessionID: "new", system: [] as any[], messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }] });
    return {
        values, calls, requests, activity, errors, sessionLoads, controller, event,
        noPrimer() { primer = null; },
        requestPrimer() { metadata = PRIMER_REQUEST_METADATA; },
        setMetadata(value: unknown) { metadata = value; },
        setHistory(value: unknown[]) { history = value; },
        setFork(value: unknown) { fork = value; },
        fail() { failure = true; },
    };
}

test("fresh sessions freeze a neutralized primer and reuse it unchanged", async () => {
    const f = fixture();
    const first = f.event();
    await f.controller.onContext(first);
    const text = first.messages[0].content[0].text;
    expect(text).toContain("<memento-project-primer>");
    expect(text).toContain("agy, useful,");
    expect(text).not.toContain("<memento-digest>");
    expect(f.values.get("memento/primer/new")).toBe(text);
    const second = f.event();
    await f.controller.onContext(second);
    expect(second.messages[0].content[0].text).toBe(text);
    await f.controller.onContext(second);
    expect(second.messages[0].content).toHaveLength(2);
    expect(f.calls).toEqual(["primer"]);
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
        budget: 4000,
        maxAgeHours: 72,
    }]);
    expect(f.activity[0].detail).toEqual({ chars: text.length, segments: 1, outcome: "injected" });
});

test("claimed continuations, forks, old history and prior state freeze empty", async () => {
    for (const condition of ["parent", "fork", "history", "cursor", "unconfirmed"]) {
        const f = fixture();
        if (condition === "parent") { f.values.set("memento/parent/new", "parent"); }
        if (condition === "fork") { f.setFork({ sessionID: "source" }); }
        if (condition === "history") { f.setHistory([{ type: "user" }, { type: "assistant" }, { type: "user" }]); }
        if (condition === "cursor") { f.values.set("memento/ingest/new", "old"); }
        if (condition === "unconfirmed") { f.values.delete("memento/claimed/new"); }
        const event = f.event();
        await f.controller.onContext(event);
        expect(event.messages[0].content).toHaveLength(1);
        expect(f.values.get("memento/primer/new")).toBe("");
        expect(f.calls).toEqual([]);
        expect(f.activity[0].detail.outcome).toBe("none");
    }
});

test("no qualifying candidate freezes empty", async () => {
    const f = fixture();
    f.noPrimer();
    await f.controller.onContext(f.event());
    expect(f.values.get("memento/primer/new")).toBe("");
    expect(f.calls).toEqual(["primer"]);
});

test("default project primer options are omitted from the daemon request", async () => {
    const f = fixture({});
    await f.controller.onContext(f.event());
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
    }]);
});

test("disabled primer does not request, cache, or inject anything in an eligible session", async () => {
    const f = fixture(false);
    const event = f.event();
    await f.controller.onContext(event);
    expect(f.calls).toEqual([]);
    expect(f.activity).toEqual([]);
    expect(f.values.has("memento/primer/new")).toBe(false);
    expect(event.messages[0].content).toHaveLength(1);
});

test("primer failure logs and freezes empty", async () => {
    const f = fixture();
    f.fail();
    await f.controller.onContext(f.event());
    expect(f.values.get("memento/primer/new")).toBe("");
    expect(f.errors).toHaveLength(1);
    expect(f.activity[0].detail.outcome).toBe("none");
});

test("explicitly requested session gets a primer while the option is off", async () => {
    const f = fixture(false);
    f.requestPrimer();
    const event = f.event();
    await f.controller.onContext(event);
    expect(event.messages[0].content[0].text).toContain("<memento-project-primer>");
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
        maxAgeHours: 8760,
    }]);
});

test("requested fork gets nothing", async () => {
    const f = fixture(false);
    f.requestPrimer();
    f.setFork({ sessionID: "source" });
    await f.controller.onContext(f.event());
    expect(f.requests).toEqual([]);
    expect(f.values.get("memento/primer/new")).toBe("");
});

test("configured primer budget and age override explicit defaults", async () => {
    const f = fixture({ budget: 1234, maxAgeHours: 24 });
    f.requestPrimer();
    await f.controller.onContext(f.event());
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
        budget: 1234,
        maxAgeHours: 24,
    }]);
});

test("unrequested session metadata is loaded once across context calls", async () => {
    const f = fixture(false);
    await f.controller.onContext(f.event());
    await f.controller.onContext(f.event());
    expect(f.sessionLoads).toEqual(["new"]);
    expect(f.activity).toEqual([]);
});

test("enabled option does not send the explicit one-year age by default", async () => {
    const f = fixture({});
    f.setMetadata(undefined);
    await f.controller.onContext(f.event());
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
    }]);
});

test("an explicit request looks back further than the default while the option is on", async () => {
    const f = fixture({ budget: 1234 });
    f.requestPrimer();
    await f.controller.onContext(f.event());
    expect(f.requests).toEqual([{
        harness: "custom-opencode",
        project: "project",
        session: "new",
        maxAgeHours: 8760,
        budget: 1234,
    }]);
});

test("a stored primer stays in its session after the option is turned off", async () => {
    const f = fixture(false);
    f.values.set("memento/primer/new", "<memento-project-primer>kept</memento-project-primer>");
    const event = f.event();
    await f.controller.onContext(event);
    expect(event.messages[0].content[0].text).toContain("kept");
    expect(f.calls).toEqual([]);
});

test("agent, model and location changes before the first message keep the primer", async () => {
    const f = fixture();
    f.setHistory([{ type: "agent-switched" }, { type: "model-switched" }, { type: "location-switched" }, { type: "system" }, { type: "user" }]);
    await f.controller.onContext(f.event());
    expect(f.calls).toEqual(["primer"]);
});

test("a chat with any earlier work gets no primer", async () => {
    for (const type of ["assistant", "synthetic", "shell", "skill", "compaction", "idle", "user"]) {
        const f = fixture();
        f.setHistory([{ type: "agent-switched" }, { type }, { type: "user" }]);
        await f.controller.onContext(f.event());
        expect(f.calls).toEqual([]);
    }
});
