import { recordActivity, type ActivitySink } from "./activity-log";
import type { MementoClient, RecallRequest, RecallResponse } from "./client";
import { cloneMessage, type ConversationMessage } from "./switch";

type RecallEntry = { text: string; ids: string[] };
type ContextEntry = { id?: string; type?: string; text?: string; time?: { created?: number | string } };

function isRecord(value: unknown): value is Record<string, unknown> {
    return value !== null && typeof value === "object" && !Array.isArray(value);
}

function parseState(value: unknown): Map<string, RecallEntry> {
    if (typeof value !== "string") {
        return new Map();
    }
    try {
        const parsed: unknown = JSON.parse(value);
        if (!isRecord(parsed)) {
            return new Map();
        }
        return new Map(Object.entries(parsed).filter((entry): entry is [string, RecallEntry] =>
            isRecord(entry[1]) && typeof entry[1].text === "string"
            && Array.isArray(entry[1].ids) && entry[1].ids.every((id) => typeof id === "string")));
    } catch {
        return new Map();
    }
}

function partText(value: unknown): string | undefined {
    return isRecord(value) && value.type === "text" && typeof value.text === "string" ? value.text : undefined;
}

function visibleSince(context: ContextEntry[]): string | undefined {
    const compactions = context.filter((entry) => entry.type === "compaction");
    const candidates = compactions.length ? compactions : context;
    const times = candidates.map((entry) => entry.time?.created)
        .map((value) => typeof value === "number" ? value : typeof value === "string" ? Date.parse(value) : NaN)
        .filter(Number.isFinite);
    return times.length ? new Date(compactions.length ? times[times.length - 1] : Math.min(...times)).toISOString() : undefined;
}

const RECALL_TIMEOUT_MS = 1500;
const MAX_EXCLUDED_IDS = 64;

function messageIDs(messages: readonly ConversationMessage[], role?: string): string[] {
    return messages.filter((message) => role === undefined || message.role === role)
        .map((message) => message.id)
        .filter((id): id is string => typeof id === "string");
}

function injectRecalls<M extends ConversationMessage>(event: { messages: M[] }, state: ReadonlyMap<string, RecallEntry>): void {
    if (![...state.values()].some((entry) => entry.text)) {
        return;
    }
    event.messages = event.messages.map((message) => {
        const recall = typeof message.id === "string" ? state.get(message.id) : undefined;
        if (!recall?.text || message.content.some((part) => partText(part)?.includes("<memento-recall"))) {
            return message;
        }
        const typedIndex = message.content.findIndex((part) => !partText(part)?.startsWith("<memento-"));
        const position = typedIndex < 0 ? message.content.length : typedIndex;
        return cloneMessage(message, [
            ...message.content.slice(0, position),
            { type: "text", text: recall.text },
            ...message.content.slice(position),
        ]);
    });
}

export function createAutoRecallController(deps: {
    enabled: boolean;
    harness: string;
    project: string;
    client: Pick<MementoClient, "recall">;
    storage: { get(key: string): Promise<unknown>; set(key: string, value: string): Promise<unknown> };
    loadContext(sessionID: string): Promise<unknown[]>;
    now(): number;
    activity?: ActivitySink;
    log(message: string, error?: unknown): void;
}) {
    const states = new Map<string, Map<string, RecallEntry>>();
    const untypedMessages = new Map<string, Set<string>>();
    const pending = new Map<string, Promise<void>>();
    const failedSessions = new Set<string>();

    function logOnce(sessionID: string, error: unknown): void {
        if (!failedSessions.has(sessionID)) {
            failedSessions.add(sessionID);
            deps.log(`Failed to recall memory for session ${sessionID}`, error);
        }
    }

    async function stateFor(sessionID: string): Promise<Map<string, RecallEntry>> {
        let state = states.get(sessionID);
        if (!state) {
            state = parseState(await deps.storage.get(`memento/recall/${sessionID}`));
            states.set(sessionID, state);
        }
        return state;
    }

    async function requestRecall(request: RecallRequest): Promise<RecallEntry> {
        const started = deps.now();
        let entry: RecallEntry = { text: "", ids: [] };
        let outcome: "injected" | "fallback" | "none" | "failed" = "none";
        try {
            const signal = AbortSignal.timeout(RECALL_TIMEOUT_MS);
            const response: RecallResponse = await Promise.race([
                deps.client.recall(request, signal),
                new Promise<never>((_, reject) => signal.addEventListener("abort", () => reject(new Error("Recall timed out")), { once: true })),
            ]);
            if (response.recall?.text) {
                entry = { text: response.recall.text, ids: response.recall.ids };
                outcome = response.fallback ? "fallback" : "injected";
            }
        } catch (error) {
            outcome = "failed";
            logOnce(request.session, error);
        }
        recordActivity(deps.activity, {
            level: outcome === "failed" ? "warn" : "info",
            event: "recall",
            session: request.session,
            project: deps.project,
            detail: { outcome, chars: entry.text.length, segments: entry.ids.length, durationMs: Math.max(0, deps.now() - started) },
        });
        return entry;
    }

    async function resolveMessages(sessionID: string, unresolved: string[], present: ReadonlySet<string>, state: Map<string, RecallEntry>): Promise<void> {
        const context = (await deps.loadContext(sessionID)).filter(isRecord) as ContextEntry[];
        const typedIDs = context.filter((entry) => entry.type === "user").map((entry) => entry.id);
        const newestIndex = context.map((entry) => entry.type).lastIndexOf("user");
        const newest = context[newestIndex];
        const answered = context.slice(newestIndex + 1).some((entry) => entry.type === "assistant");
        const untyped = untypedMessages.get(sessionID) ?? new Set<string>();
        untypedMessages.set(sessionID, untyped);
        for (const id of unresolved) {
            if (!typedIDs.includes(id)) {
                untyped.add(id);
                continue;
            }
            const message = newest?.id === id && !answered ? newest.text?.trim() : undefined;
            const since = visibleSince(context);
            state.set(id, message
                ? await requestRecall({
                    harness: deps.harness,
                    project: deps.project,
                    session: sessionID,
                    message,
                    fallback: true,
                    ...(since ? { visible_since: since } : {}),
                    exclude_ids: [...state].filter(([key]) => present.has(key)).flatMap(([, entry]) => entry.ids).slice(-MAX_EXCLUDED_IDS),
                })
                : { text: "", ids: [] });
        }
    }

    async function refresh(sessionID: string, messages: readonly ConversationMessage[]): Promise<void> {
        const state = await stateFor(sessionID);
        const present = new Set(messageIDs(messages));
        const stale = [...state.keys()].filter((id) => !present.has(id));
        const unresolved = messageIDs(messages, "user").filter((id) => !state.has(id) && !untypedMessages.get(sessionID)?.has(id));
        if (unresolved.length) {
            await resolveMessages(sessionID, unresolved, present, state);
        }
        for (const id of stale) {
            state.delete(id);
        }
        if (stale.length || unresolved.some((id) => state.has(id))) {
            await deps.storage.set(`memento/recall/${sessionID}`, JSON.stringify(Object.fromEntries(state)));
        }
    }

    async function onContext<M extends ConversationMessage>(event: { sessionID: string; system: unknown[]; messages: M[] }): Promise<void> {
        if (!deps.enabled) {
            return;
        }
        const { sessionID } = event;
        const refreshing = pending.get(sessionID) ?? refresh(sessionID, event.messages);
        pending.set(sessionID, refreshing);
        try {
            await refreshing;
        } catch (error) {
            logOnce(sessionID, error);
        } finally {
            if (pending.get(sessionID) === refreshing) {
                pending.delete(sessionID);
            }
        }
        injectRecalls(event, states.get(sessionID) ?? new Map());
    }

    async function injectStored<M extends ConversationMessage>(event: { sessionID: string; messages: M[] }): Promise<void> {
        if (!deps.enabled) {
            return;
        }
        try {
            await pending.get(event.sessionID)?.catch(() => undefined);
            injectRecalls(event, await stateFor(event.sessionID));
        } catch (error) {
            logOnce(event.sessionID, error);
        }
    }

    async function forget(sessionID: string): Promise<void> {
        await pending.get(sessionID)?.catch(() => undefined);
        states.delete(sessionID);
        untypedMessages.delete(sessionID);
        failedSessions.delete(sessionID);
    }

    return { onContext, injectStored, forget };
}
