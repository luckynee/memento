import { expect, test } from "bun:test";
import { injectMemoryHint, MEMORY_HINT } from "../src/memory-hint";

test("memory hint has exact stable bytes and prepends once without changing the original message", () => {
    const expected = "<memento-memory-hint>\nPrior sessions in this project are indexed in memory_search. When a request depends on earlier decisions, experiments, or history missing from this conversation and the workspace files, call memory_search before guessing; use workspace tools for current code.\n</memento-memory-hint>";
    const user = { role: "user", content: [{ type: "text", text: "hello" }] };
    const first = { system: [] as { type: "text"; text: string }[], messages: [user] };
    const second = { system: [] as { type: "text"; text: string }[], messages: [user, { role: "user", content: [{ type: "text", text: "next" }] }] };
    expect(MEMORY_HINT).toBe(expected);
    injectMemoryHint(first);
    injectMemoryHint(first);
    injectMemoryHint(second);
    expect(first.messages[0].content).toEqual([{ type: "text", text: expected }, ...user.content]);
    expect(second.messages[0].content).toEqual(first.messages[0].content);
    expect(user.content).toEqual([{ type: "text", text: "hello" }]);
});

test("memory hint falls back to system text and detects existing tags", () => {
    const event = { system: [] as { type: "text"; text: string }[], messages: [] as { role: string; content: { type: string; text: string }[] }[] };
    injectMemoryHint(event);
    injectMemoryHint(event);
    expect(event.system).toEqual([{ type: "text", text: MEMORY_HINT }]);
    const withUser = { ...event, messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }] };
    injectMemoryHint(withUser);
    expect(withUser.messages[0].content).toEqual([{ type: "text", text: "hello" }]);
});
