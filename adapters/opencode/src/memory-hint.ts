import { cloneMessage, type ConversationMessage, type SystemText } from "./switch";

export const MEMORY_HINT = "<memento-memory-hint>\nPrior sessions in this project are indexed in memory_search. When a request depends on earlier decisions, experiments, or history missing from this conversation and the workspace files, call memory_search before guessing; use workspace tools for current code.\n</memento-memory-hint>";

export function injectMemoryHint<M extends ConversationMessage, S extends SystemText>(
    event: { system: S[]; messages: M[] },
): void {
    const containsHint = (part: unknown) => Boolean(part && typeof part === "object" && "text" in part
        && typeof part.text === "string" && part.text.includes("<memento-memory-hint>"));
    if (event.system.some(containsHint) || event.messages.some((message) => message.content.some(containsHint))) {
        return;
    }
    const part = { type: "text" as const, text: MEMORY_HINT };
    const userIndex = event.messages.findIndex((message) => message.role === "user");
    if (userIndex < 0) {
        event.system = [...event.system, part as S];
        return;
    }
    const original = event.messages[userIndex];
    event.messages = [...event.messages];
    event.messages[userIndex] = cloneMessage(original, [part, ...original.content]);
}
