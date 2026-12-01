import type { ConversationMessage, SystemText } from "./switch";

export const RECORD_HINT = "<memento-record-hint>\nWhen the user states or changes a project decision, constraint, or preference, record it with memory_note before continuing: one decision per note with a specific stable key (for example release.codename), including the reason when the user gives one, and the same key when a decision changes. If memory_note names a possible earlier version, record the note again under that key when it is the same decision.\n</memento-record-hint>";

export function injectRecordHint<M extends ConversationMessage, S extends SystemText>(
    event: { system: S[]; messages: M[] },
): void {
    const containsHint = (part: unknown) => Boolean(part && typeof part === "object" && "text" in part
        && typeof part.text === "string" && part.text.includes("<memento-record-hint>"));
    if (event.system.some(containsHint) || event.messages.some((message) => message.content.some(containsHint))) {
        return;
    }
    event.system = [...event.system, { type: "text", text: RECORD_HINT } as S];
}
