import { expect, test } from "bun:test";
import { injectRecordHint, RECORD_HINT } from "../src/record-hint";

test("record hint has exact stable bytes and appends once to system", () => {
    const expected = "<memento-record-hint>\nWhen the user states or changes a project decision, constraint, or preference, record it with memory_note before continuing: one decision per note with a specific stable key (for example release.codename), including the reason when the user gives one, and the same key when a decision changes. If memory_note names a possible earlier version, record the note again under that key when it is the same decision.\n</memento-record-hint>";
    const event = {
        system: [{ type: "text" as const, text: "base system" }],
        messages: [{ role: "user", content: [{ type: "text", text: "hello" }] }],
    };
    expect(RECORD_HINT).toBe(expected);
    injectRecordHint(event);
    injectRecordHint(event);
    expect(event.system).toEqual([
        { type: "text", text: "base system" },
        { type: "text", text: expected },
    ]);
    expect(event.messages[0].content).toEqual([{ type: "text", text: "hello" }]);
});

test("record hint detects an existing tag in messages", () => {
    const event = {
        system: [] as { type: "text"; text: string }[],
        messages: [{ role: "user", content: [{ type: "text", text: "existing <memento-record-hint> instruction" }] }],
    };
    injectRecordHint(event);
    expect(event.system).toEqual([]);
});
