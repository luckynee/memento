import { expect, test } from "bun:test";
import type { Plugin } from "@opencode/plugin";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import plugin from "../src/index";

test("plugin routes shared and overridden Jev configuration without network access", async () => {
    const directory = mkdtempSync(join("/tmp/opencode", "memento-jev-"));
    const previousXdg = process.env.XDG_CONFIG_HOME;
    const previousFetch = globalThis.fetch;
    const previousWarn = console.warn;
    const logs: string[] = [];
    process.env.XDG_CONFIG_HOME = directory;
    console.warn = (...args) => { logs.push(String(args[0])); };
    mkdirSync(join(directory, "memento"));
    const configPath = join(directory, "memento", "jev.json");
    try {
        for (const scenario of [
            {
                file: { primary: { url: "https://file-primary.test/systemone", model: "file-primary" } },
                options: {},
                expected: ["https://file-primary.test/systemone"],
                expectedModels: ["file-primary"],
                builtInCalls: 0,
            },
            {
                file: { primary: { url: "https://file-primary.test/systemone", model: "file-primary" } },
                options: { jevUrl: "https://plugin-primary.test/systemone", jevModel: "plugin-primary" },
                expected: ["https://plugin-primary.test/systemone"],
                expectedModels: ["plugin-primary"],
                builtInCalls: 0,
            },
            {
                file: { fallback: { url: "https://file-fallback.test/systemone", model: "file-fallback" } },
                options: {},
                expected: ["https://file-fallback.test/systemone"],
                expectedModels: ["file-fallback"],
                builtInCalls: 1,
                builtinFails: true,
            },
            {
                file: { enabled: false, primary: { url: "https://file-primary.test/systemone", model: "file-primary" } },
                options: {},
                expected: [],
                expectedModels: [],
                builtInCalls: 0,
            },
            {
                file: {},
                options: {},
                expected: [],
                expectedModels: [],
                builtInCalls: 1,
            },
            {
                file: { primary: { url: "https://file-primary.test/systemone" } },
                options: {},
                expected: [],
                expectedModels: [],
                builtInCalls: 0,
                warning: "Jev disabled: model is required for the jev.json primary endpoint",
            },
            {
                file: { fallback: { url: "https://file-fallback.test/systemone" } },
                options: {},
                expected: [],
                expectedModels: [],
                builtInCalls: 1,
                warning: "Jev fallback disabled: model is required for the jev.json fallback endpoint",
            },
        ]) {
            writeFileSync(configPath, JSON.stringify(scenario.file));
            const requests: string[] = [];
            const models: string[] = [];
            let builtInCalls = 0;
            let registeredTool: any;
            logs.length = 0;
            globalThis.fetch = (async (url, init) => {
                const requestUrl = String(url);
                if (requestUrl.startsWith("https://")) {
                    requests.push(requestUrl);
                    models.push(JSON.parse(String(init?.body)).model);
                    return Response.json({ answers: { relevant: { type: "noul", noul: 0.9 } } });
                }
                return Response.json({ hits: [{ id: "1", score: 1, kind: "task", text: "memory", session: "s", ts: "t" }] });
            }) as typeof fetch;
            const registration = () => ({ async dispose() {} });
            const ctx = {
                options: { reconcile: false, activityLog: false, ...scenario.options },
                location: { project: { id: "p" }, directory: "/project" },
                storage: { async get() { return undefined; }, async set() {} },
                session: {
                    async get() { return { projectID: "p", time: { created: 0 } }; },
                    async hook() { return registration(); },
                    instructions: { entry: { async put() {} } },
                },
                experimental: { generate: { async decisions() {
                    builtInCalls++;
                    if (scenario.builtinFails) {
                        throw new Error("offline");
                    }
                    return { answers: [{ type: "predicate", name: "relevant", probability: 0.9 }] };
                } } },
                tool: { async transform(transform: (editor: any) => void) {
                    transform({ add(tool: unknown) { registeredTool = tool; } });
                    return registration();
                } },
                command: { async transform() { return registration(); } },
                event: { async *subscribe(input: { signal: AbortSignal }) {
                    if (!input.signal.aborted) {
                        await new Promise<void>((resolve) => input.signal.addEventListener("abort", () => resolve(), { once: true }));
                    }
                } },
            } as unknown as Plugin.Context;
            const cleanup = await plugin.setup(ctx);
            try {
                const result = await registeredTool.execute({ query: "query" }, { sessionID: "s", signal: new AbortController().signal });
                expect(result.content).toContain("memory");
                expect(requests).toEqual(scenario.expected);
                expect(models).toEqual(scenario.expectedModels);
                expect(builtInCalls).toBe(scenario.builtInCalls);
                if (scenario.warning) {
                    expect(logs).toContain(`[memento] ${scenario.warning}`);
                }
            } finally {
                await cleanup?.();
            }
        }
    } finally {
        if (previousXdg === undefined) {
            delete process.env.XDG_CONFIG_HOME;
        } else {
            process.env.XDG_CONFIG_HOME = previousXdg;
        }
        globalThis.fetch = previousFetch;
        console.warn = previousWarn;
        rmSync(directory, { recursive: true, force: true });
    }
});
