import { afterEach, expect, test } from "bun:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createJevFallbackDecider, createJevGate, DEFAULT_JEV_MODEL, type DecisionsFn } from "../src/jev";
import { createSystemOneDecisions } from "../src/systemone";

const originalFetch = globalThis.fetch;
const originalKey = process.env.MEMENTO_TEST_SYSTEMONE_KEY;
const input: Parameters<DecisionsFn>[0] = {
    model: DEFAULT_JEV_MODEL,
    input: [{ type: "text", text: "first" }, { type: "text", text: "second" }],
    questions: [
        { type: "predicate", name: "relevant", instructions: "Relevant?" },
        { type: "choice", name: "kind", instructions: "Which?", choices: [
            { value: "decision", description: "A decision" }, { value: "note" },
        ] },
        { type: "choice", name: "flag", instructions: "Flag?", choices: [{ value: true }, { value: false }] },
        { type: "predicate", name: "missing", instructions: "Missing?" },
        { type: "predicate", name: "invalid", instructions: "Invalid?" },
    ],
};

afterEach(() => {
    globalThis.fetch = originalFetch;
    if (originalKey === undefined) {
        delete process.env.MEMENTO_TEST_SYSTEMONE_KEY;
    } else {
        process.env.MEMENTO_TEST_SYSTEMONE_KEY = originalKey;
    }
});

test("maps System One requests and answers without authentication", async () => {
    let request: RequestInit | undefined;
    globalThis.fetch = (async (_url, init) => {
        request = init;
        return Response.json({ answers: {
            relevant: { type: "noul", noul: 0.94 },
            kind: { type: "choice", choice: "decision", confidence: 0.8 },
            flag: { type: "choice", choice: "false" },
            invalid: { type: "noul", noul: 3 },
        } });
    }) as typeof fetch;
    const result = await createSystemOneDecisions({ url: "https://example.invalid/v1/systemone", model: "openrouter/typesafe/jev" })(input);
    const headers = new Headers(request?.headers);
    expect(headers.get("authorization")).toBeNull();
    expect(headers.get("content-type")).toBe("application/json");
    expect(headers.get("user-agent")).toBe("memento-opencode/plugin");
    expect(request?.redirect).toBe("error");
    expect(JSON.parse(String(request?.body))).toEqual({
        model: "openrouter/typesafe/jev",
        state: "first\nsecond",
        questions: {
            relevant: { type: "noul", instructions: "Relevant?" },
            kind: { type: "choice", instructions: "Which?", criteria: { decision: "A decision", note: "note" } },
            flag: { type: "choice", instructions: "Flag?", criteria: { true: "true", false: "false" } },
            missing: { type: "noul", instructions: "Missing?" },
            invalid: { type: "noul", instructions: "Invalid?" },
        },
    });
    expect(result.answers).toEqual([
        { type: "predicate", name: "relevant", probability: 0.94 },
        { type: "choice", name: "kind", choice: "decision", confidence: 0.8 },
        { type: "choice", name: "flag", choice: false },
        { type: "error", name: "missing", reason: "missing" },
        { type: "error", name: "invalid", reason: "missing" },
    ]);
});

test("reads an environment key lazily and never exposes it in HTTP errors", async () => {
    const key = "private-value";
    process.env.MEMENTO_TEST_SYSTEMONE_KEY = ` ${key} `;
    const authorizations: (string | null)[] = [];
    globalThis.fetch = (async (_url, init) => {
        authorizations.push(new Headers(init?.headers).get("authorization"));
        return Response.json({ error: { message: key, retryAfterMs: 1 } }, { status: 429, headers: { "Retry-After": "120" } });
    }) as typeof fetch;
    const decide = createSystemOneDecisions({ url: "https://example.invalid", model: "m", apiKeyEnv: "MEMENTO_TEST_SYSTEMONE_KEY" });
    let error: unknown;
    try {
        await decide(input);
    } catch (caught) {
        error = caught;
    }
    expect(authorizations).toEqual([`Bearer ${key}`]);
    expect(error).toMatchObject({ status: 429, reason: "rate_limit", retryAfterMs: 120000 });
    expect(JSON.stringify(Object.getOwnPropertyDescriptors(error))).not.toContain(key);
});

test("reads a trimmed key from a file", async () => {
    const dir = await mkdtemp(join(tmpdir(), "memento-systemone-"));
    try {
        const path = join(dir, "key");
        await writeFile(path, " file-key \n");
        const authorizations: (string | null)[] = [];
        globalThis.fetch = (async (_url, init) => {
            authorizations.push(new Headers(init?.headers).get("authorization"));
            return Response.json({ answers: {} });
        }) as typeof fetch;
        await createSystemOneDecisions({ url: "https://example.invalid", model: "m", apiKeyFile: path })(input);
        expect(authorizations).toEqual(["Bearer file-key"]);
    } finally {
        await rm(dir, { recursive: true, force: true });
    }
});

test("uses body retry information and sanitizes transport errors", async () => {
    globalThis.fetch = (async () => Response.json({ error: { retryAfter: 7 } }, { status: 503 })) as unknown as typeof fetch;
    const decide = createSystemOneDecisions({ url: "https://example.invalid", model: "m" });
    await expect(decide(input)).rejects.toMatchObject({ status: 503, reason: "http_503", retryAfterMs: 7000 });
    process.env.MEMENTO_TEST_SYSTEMONE_KEY = "private-value";
    globalThis.fetch = (async () => { throw new Error("private-value"); }) as unknown as typeof fetch;
    await expect(createSystemOneDecisions({
        url: "https://example.invalid", model: "m", apiKeyEnv: "MEMENTO_TEST_SYSTEMONE_KEY",
    })(input)).rejects.toThrow("System One request failed");
});

test("gate timeout aborts the System One fetch", async () => {
    let expire: (() => void) | undefined;
    let signal: AbortSignal | null | undefined;
    globalThis.fetch = ((_url, init) => {
        signal = init?.signal;
        return new Promise((_resolve, reject) => signal?.addEventListener("abort", () => reject(new Error("aborted"))));
    }) as typeof fetch;
    const decide = createJevGate({
        decide: createSystemOneDecisions({ url: "https://example.invalid", model: "m" }),
        cooldownMs: 100,
        scheduleTimeout(callback) { expire = callback; return () => {}; },
        log() {},
    });
    const result = decide(input);
    await Promise.resolve();
    expect(signal?.aborted).toBe(false);
    expire!();
    await expect(result).rejects.toThrow("Jev request timed out");
    expect(signal?.aborted).toBe(true);
});

test("System One fallback transport observes independent cooldown and fallback recovery", async () => {
    let now = 0;
    let fallbackFails = true;
    const requests: string[] = [];
    globalThis.fetch = (async (url) => {
        requests.push(String(url));
        if (String(url).includes("primary")) {
            if (now < 101) {
                return Response.json({ error: { retryAfterMs: 100 } }, { status: 429 });
            }
            return Response.json({ answers: {} });
        }
        if (fallbackFails) {
            fallbackFails = false;
            return Response.json({ error: { retryAfterMs: 50 } }, { status: 429 });
        }
        return Response.json({ answers: {} });
    }) as typeof fetch;
    const createGate = (url: string, model: string) => createJevGate({
        decide: createSystemOneDecisions({ url: `https://${url}.example/v1/systemone`, model }),
        cooldownMs: 1,
        now: () => now,
        scheduleTimeout: () => () => {},
        log() {},
    });
    const decide = createJevFallbackDecider(
        createGate("primary", "primary-model"),
        createGate("fallback", "fallback-model"),
    );
    const shortInput = { ...input, input: [], questions: [] };
    await expect(decide(shortInput)).rejects.toMatchObject({ status: 429 });
    expect(requests).toEqual(["https://primary.example/v1/systemone", "https://fallback.example/v1/systemone"]);
    await expect(decide(shortInput)).rejects.toThrow("Jev cooldown active");
    expect(requests).toHaveLength(2);
    now = 51;
    await decide(shortInput);
    expect(requests).toEqual([
        "https://primary.example/v1/systemone",
        "https://fallback.example/v1/systemone",
        "https://fallback.example/v1/systemone",
    ]);
    now = 102;
    await decide(shortInput);
    expect(requests.at(-1)).toBe("https://primary.example/v1/systemone");
});

test("concurrent primary failures start independent cooldown before later fallback routing", async () => {
    let now = 0;
    let primaryCalls = 0;
    let fallbackCalls = 0;
    globalThis.fetch = (async (url) => {
        if (String(url).includes("primary")) {
            primaryCalls++;
            if (now >= 100) {
                return Response.json({ answers: {} });
            }
            return Response.json({ error: { retryAfterMs: 100 } }, { status: 429 });
        }
        fallbackCalls++;
        return Response.json({ answers: {} });
    }) as typeof fetch;
    const makeGate = (url: string, model: string) => createJevGate({
        decide: createSystemOneDecisions({ url: `https://${url}.example`, model }),
        cooldownMs: 50,
        now: () => now,
        scheduleTimeout: () => () => {},
        log() {},
    });
    const decide = createJevFallbackDecider(makeGate("primary", "primary-model"), makeGate("fallback", "fallback-model"));
    const shortInput = { ...input, input: [], questions: [] };
    await Promise.all(Array.from({ length: 3 }, () => decide(shortInput)));
    expect([primaryCalls, fallbackCalls]).toEqual([3, 3]);
    await decide(shortInput);
    expect([primaryCalls, fallbackCalls]).toEqual([3, 4]);
    now = 101;
    await decide(shortInput);
    expect([primaryCalls, fallbackCalls]).toEqual([4, 4]);
});
