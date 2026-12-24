import { expect, test } from "bun:test";
import { readFile } from "node:fs/promises";
import definition, { createPrimerCommand, PRIMER_REQUEST_METADATA, requestsProjectPrimer } from "../src/tui";

function fixture(options: Record<string, unknown> = {}) {
    const calls: unknown[] = [];
    const navigations: unknown[] = [];
    const toasts: unknown[] = [];
    const commands: unknown[] = [];
    let resolveCreate: ((value: { id: string }) => void) | undefined;
    let createFailure: unknown;
    let selectedModel: { providerID: string; modelID: string; variant?: string } | undefined = {
        providerID: "provider",
        modelID: "model",
        variant: "variant",
    };
    const context = {
        options,
        location: { directory: "/project" },
        data: {
            location: { default: () => ({ directory: "/default" }) },
            session: {
                get: (sessionID: string) => sessionID === "root" ? { agent: "root-agent" } : sessionID === "child" ? { agent: "child-agent" } : undefined,
                root: () => "root",
            },
        },
        ui: {
            model: { current: () => selectedModel },
            router: {
                current: () => ({ type: "session", sessionID: "child" }),
                navigate: async (route: unknown) => { navigations.push(route); },
            },
            toast: { show: (toast: unknown) => { toasts.push(toast); } },
        },
        keymap: { layer: (factory: () => unknown) => { commands.push(factory()); } },
        client: {
            session: {
                create: (input: unknown) => {
                    calls.push(input);
                    if (createFailure !== undefined) {
                        return Promise.reject(createFailure);
                    }
                    return new Promise<{ id: string }>((resolve) => { resolveCreate = resolve; });
                },
            },
        },
    };
    return {
        context,
        calls,
        commands,
        navigations,
        toasts,
        setModel(value: typeof selectedModel) { selectedModel = value; },
        fail(value: unknown) { createFailure = value; },
        resolve(value = { id: "new-session" }) { resolveCreate?.(value); },
    };
}

function registeredCommand(f: ReturnType<typeof fixture>) {
    const registered = f.commands[0] as { commands: Array<Record<string, unknown>> };
    return registered.commands[0];
}

test("registers the terminal slash command", () => {
    const f = fixture();
    definition.setup(f.context as never);
    expect(f.commands).toHaveLength(1);
    expect(registeredCommand(f)).toMatchObject({
        id: "memento.new",
        title: "New chat with project memory",
        description: "Open a new chat that starts with this project's recent memory.",
        group: "Memento",
        palette: true,
        slash: { name: "memento-new" },
    });
});

test("creates a primer session using current location, model and root agent", async () => {
    const f = fixture();
    const command = createPrimerCommand(f.context as never);
    const running = command.run();
    f.resolve();
    await running;
    expect(f.calls).toEqual([{
        location: { directory: "/project" },
        agent: "root-agent",
        model: { id: "model", providerID: "provider", variant: "variant" },
        metadata: PRIMER_REQUEST_METADATA,
    }]);
    expect(f.navigations).toEqual([{ type: "session", sessionID: "new-session" }]);
    expect(f.toasts).toEqual([{
        message: "Your first message here will include this project's recent memory, if there is any.",
        variant: "info",
    }]);
});

test("omits unknown agent and model", async () => {
    const f = fixture();
    f.setModel(undefined);
    f.context.ui.router.current = () => ({ type: "home", sessionID: "" });
    const command = createPrimerCommand(f.context as never);
    const running = command.run();
    f.resolve();
    await running;
    expect(f.calls).toEqual([{ location: { directory: "/project" }, metadata: PRIMER_REQUEST_METADATA }]);
});

test("creation failure shows an error toast and does not navigate", async () => {
    const f = fixture();
    f.fail(new Error("offline"));
    await createPrimerCommand(f.context as never).run();
    expect(f.navigations).toEqual([]);
    expect(f.toasts).toEqual([{
        message: "Could not open a new chat with project memory: offline",
        variant: "error",
    }]);
});

test("a second run while creating does not create another chat", async () => {
    const f = fixture();
    const command = createPrimerCommand(f.context as never);
    const first = command.run();
    const second = command.run();
    expect(f.calls).toHaveLength(1);
    f.resolve();
    await Promise.all([first, second]);
    expect(f.navigations).toHaveLength(1);
});

test("disabled plugin registers no command", () => {
    const f = fixture({ enabled: false });
    definition.setup(f.context as never);
    expect(f.commands).toEqual([]);
});

test("metadata requests a primer only for the exact boolean marker", () => {
    for (const metadata of [null, undefined, 1, "x", [], {}, { memento: null }, { memento: {} }, { memento: { primer: 1 } }]) {
        expect(requestsProjectPrimer(metadata)).toBe(false);
    }
    expect(requestsProjectPrimer({ memento: { primer: true } })).toBe(true);
});

test("tui module has no runtime imports", async () => {
    const source = await readFile(new URL("../src/tui.ts", import.meta.url), "utf8");
    for (const line of source.split("\n").filter((entry) => entry.startsWith("import"))) {
        expect(line.startsWith("import type ")).toBe(true);
    }
});
