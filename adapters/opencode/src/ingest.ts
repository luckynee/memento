import { createHash } from "node:crypto";
import { recordActivity, type ActivitySink } from "./activity-log";
import { MementoError, type MementoClient } from "./client";
import { frameContinuation } from "./commands";
import { isRecallEcho } from "./echo";
import { mapMessage, selectNewMessages, type IngestItem } from "./transcript";

type Storage = {
    get(key: string): Promise<unknown>;
    set(key: string, value: string | boolean): Promise<unknown>;
    remove?(key: string): Promise<unknown>;
};

export const INGEST_BATCH_MAX_ITEMS = 64;
export const INGEST_BATCH_MAX_BYTES = 2 * 1024 * 1024;

export function batchMessages(messages: unknown[], maxItems = INGEST_BATCH_MAX_ITEMS, maxBytes = INGEST_BATCH_MAX_BYTES): { items: IngestItem[]; cursor?: string }[] {
    const batches: { items: IngestItem[]; cursor?: string }[] = [];
    let current: { items: IngestItem[]; cursor?: string; bytes: number } | undefined;
    for (const message of messages) {
        const items = mapMessage(message);
        const bytes = items.reduce((sum, item) => sum + JSON.stringify(item).length, 0);
        if (current && current.items.length && (current.items.length + items.length > maxItems || current.bytes + bytes > maxBytes)) {
            batches.push({ items: current.items, cursor: current.cursor });
            current = undefined;
        }
        current ??= { items: [], bytes: 0 };
        current.items.push(...items);
        current.bytes += bytes;
        const id = message && typeof message === "object" ? (message as { id?: unknown }).id : undefined;
        if (typeof id === "string") {
            current.cursor = id;
        }
    }
    if (current) {
        batches.push({ items: current.items, cursor: current.cursor });
    }
    return batches;
}

const RECALL_TOOL_PATTERN = /(?:^|__|[/.])memory_(?:search|digest|continue)$/i;

export function isRecallTool(name: string | undefined): boolean {
    return RECALL_TOOL_PATTERN.test(name ?? "");
}

type RecallFlags = { turnRecalled: boolean; injectionPending: boolean; turnText: string; injectionText: string };

export type RecallState = {
    turnRecalled?: boolean;
    injectionPending?: boolean;
    turnText?: string;
    injectionText?: string;
    lastMessageKey?: string;
    beforeLastMessage?: RecallFlags;
};

function isEchoOfReference(text: string, reference: string): boolean {
    return !reference.trim() || isRecallEcho(text, reference);
}

function messageKey(item: IngestItem): string {
    return item.source_id.replace(/:(?:text|tool):.*$/, "");
}

export function applyRecall(
    state: RecallState,
    batches: { items: IngestItem[] }[],
): RecallState & RecallFlags {
    let current: RecallFlags = {
        turnRecalled: state.turnRecalled ?? false,
        injectionPending: state.injectionPending ?? false,
        turnText: state.turnText ?? "",
        injectionText: state.injectionText ?? "",
    };
    let lastMessageKey = state.lastMessageKey;
    let beforeLastMessage: RecallFlags = state.beforeLastMessage ?? { ...current };
    let first = true;
    for (const batch of batches) {
        for (const item of batch.items) {
            const key = messageKey(item);
            if (first && key === state.lastMessageKey) {
                current = {
                    turnRecalled: beforeLastMessage.turnRecalled,
                    turnText: beforeLastMessage.turnText ?? "",
                    injectionPending: current.injectionPending,
                    injectionText: current.injectionText,
                };
            }
            first = false;
            if (key !== lastMessageKey) {
                beforeLastMessage = { ...current };
                lastMessageKey = key;
            }
            if (item.role === "user") {
                current.turnRecalled = current.injectionPending;
                current.turnText = current.injectionPending ? current.injectionText : "";
                current.injectionPending = false;
                current.injectionText = "";
            } else if (item.role === "tool") {
                if (isRecallTool(item.tool?.name)) {
                    current.turnRecalled = true;
                    current.turnText = [current.turnText, item.tool?.output ?? ""].filter(Boolean).join("\n");
                }
            } else if (item.role === "assistant" && current.turnRecalled && isEchoOfReference(item.text, current.turnText)) {
                item.recalled = true;
            }
        }
    }
    return { ...current, lastMessageKey, beforeLastMessage };
}

export function createIngestor(deps: {
    client: Pick<MementoClient, "putSession" | "ingest" | "claimContinuation">;
    storage: Storage;
    loadContext(sessionID: string): Promise<unknown[]>;
    loadSession?(sessionID: string): Promise<{ fork?: { sessionID: string }; time: { created: number | Date | string } }>;
    putInstruction(sessionID: string, key: string, value: string): Promise<unknown>;
    harness: string;
    project: string;
    activity?: ActivitySink;
    log(message: string, error?: unknown): void;
}) {
    const chains = new Map<string, Promise<void>>();
    const retries = new Map<string, Promise<void>>();
    const recalledTurns = new Map<string, Map<string, string>>();
    const sessions = new Map<string, {
        registered: boolean;
        retryClaim: boolean;
        lastIngestHash?: string;
        lastInjectionHash?: string;
    } & RecallState>();

    function sessionState(sessionID: string) {
        const state = sessions.get(sessionID) ?? { registered: false, retryClaim: false };
        sessions.delete(sessionID);
        sessions.set(sessionID, state);
        if (sessions.size > 64) {
            sessions.delete(sessions.keys().next().value!);
        }
        return state;
    }

    async function markRegistered(sessionID: string): Promise<void> {
        await deps.storage.set(`memento/registered/${sessionID}`, true);
        sessionState(sessionID).registered = true;
    }

    async function registerSession(sessionID: string, waitForStartup = true): Promise<string | undefined> {
        const state = sessionState(sessionID);
        if (state.registered && !state.retryClaim) {
            return;
        }
        const persistedRegistration = await deps.storage.get(`memento/registered/${sessionID}`);
        if (!state.retryClaim && persistedRegistration === true) {
            state.registered = true;
            return;
        }
        if (persistedRegistration === "claim-pending") {
            state.registered = true;
            state.retryClaim = true;
        }
        let fork: { sessionID: string; created: number } | undefined;
        if (!state.registered && deps.loadSession) {
            try {
                const session = await deps.loadSession(sessionID);
                if (session.fork) {
                    const created = new Date(session.time.created).getTime();
                    if (typeof session.fork.sessionID !== "string" || !session.fork.sessionID
                        || !Number.isFinite(created)) {
                        throw new Error("Fork parent or creation time is missing");
                    }
                    fork = { sessionID: session.fork.sessionID, created };
                    await deps.storage.set(`memento/fork/${sessionID}`, JSON.stringify(fork));
                }
            } catch (error) {
                deps.log(`Failed to look up fork for session ${sessionID}`, error);
            }
        }
        const claimKey = `memento/claimed/${sessionID}`;
        let claimedParent = false;
        let continuation: string | undefined;
        if (await deps.storage.get(claimKey) !== true) {
            try {
                const claim = await deps.client.claimContinuation({ project: deps.project, harness: deps.harness, session: sessionID }, waitForStartup);
                if (!claim || typeof claim.claimed !== "boolean") {
                    throw new Error("Invalid continuation claim response");
                }
                if (claim.claimed) {
                    if (typeof claim.parent_harness !== "string" || typeof claim.parent !== "string" || typeof claim.digest !== "string") {
                        throw new Error("Claimed continuation is missing its parent or digest");
                    }
                }
                if (claim.claimed) {
                    claimedParent = true;
                    await deps.storage.set(`memento/parent/${sessionID}`, JSON.stringify({ harness: claim.parent_harness, session: claim.parent }));
                    const framed = frameContinuation(claim.parent_harness!, claim.parent!, claim.digest!);
                    await deps.putInstruction(sessionID, "memento-continuation", framed);
                    continuation = framed;
                }
                await deps.storage.set(claimKey, true);
                state.retryClaim = false;
                recordActivity(deps.activity, { level: "info", event: "continuation", session: sessionID, project: deps.project, detail: { claimed: claim.claimed } });
            } catch (error) {
                if (await deps.storage.get(claimKey) !== true) {
                    state.retryClaim = true;
                }
                if (!waitForStartup && error instanceof MementoError && error.connectionFailure && error.startup) {
                    throw error;
                }
                deps.log(`Failed to claim continuation for session ${sessionID}`, error);
            }
        }
        if (!state.registered) {
            const hasClaimedParent = claimedParent || typeof await deps.storage.get(`memento/parent/${sessionID}`) === "string";
            const identity = {
                harness: deps.harness,
                project: deps.project,
                session: sessionID,
            };
            try {
                await deps.client.putSession({
                    ...identity,
                    ...(fork && !hasClaimedParent ? { parent_harness: deps.harness, parent: fork.sessionID, parent_cutoff: new Date(fork.created).toISOString(), require_parent: true } : {}),
                }, waitForStartup);
            } catch (error) {
                if (!fork || hasClaimedParent || !(error instanceof MementoError) || error.code !== "parent_unavailable") {
                    throw error;
                }
                if (!deps.storage.remove) {
                    throw new Error(`Cannot clear fork state for session ${sessionID}`);
                }
                await deps.storage.remove(`memento/fork/${sessionID}`);
                await deps.client.putSession(identity, waitForStartup);
            }
            recordActivity(deps.activity, { level: "info", event: "register", session: sessionID, project: deps.project });
            if (state.retryClaim) {
                await deps.storage.set(`memento/registered/${sessionID}`, "claim-pending");
                state.registered = true;
            } else {
                await markRegistered(sessionID);
            }
        } else if (!state.retryClaim && persistedRegistration === "claim-pending") {
            await markRegistered(sessionID);
        }
        return continuation;
    }

    async function ingestSession(sessionID: string, waitForStartup = true): Promise<void> {
        await registerSession(sessionID, waitForStartup);
        const cursorValue = await deps.storage.get(`memento/ingest/${sessionID}`);
        const cursor = typeof cursorValue === "string" ? cursorValue : undefined;
        const context = await deps.loadContext(sessionID);
        const forkValue = await deps.storage.get(`memento/fork/${sessionID}`);
        let forkCreated: number | undefined;
        if (typeof forkValue === "string") {
            const fork = JSON.parse(forkValue) as { created?: unknown };
            if (typeof fork.created === "number" && Number.isFinite(fork.created)) {
                forkCreated = fork.created;
            }
        }
        const forkContext = forkCreated === undefined ? context : context.filter((value) => {
            if (!value || typeof value !== "object" || !("time" in value)) {
                return true;
            }
            const time = value.time;
            if (!time || typeof time !== "object" || !("created" in time) || typeof time.created !== "number") {
                return true;
            }
            return time.created >= forkCreated;
        });
        const selection = selectNewMessages(forkContext, cursor);
        const batches = batchMessages(selection.messages);
        const recallState = applyRecall(sessionState(sessionID), batches);
        const recalled = recalledTurns.get(sessionID);
        if (recalled?.size) {
            const recalledMessages = new Map<string, string>();
            let currentUser: string | undefined;
            for (const message of forkContext) {
                if (!message || typeof message !== "object" || !("id" in message) || typeof message.id !== "string" || !("type" in message)) {
                    continue;
                }
                if (message.type === "user") {
                    currentUser = message.id;
                } else if (message.type === "assistant" && currentUser && recalled.has(currentUser)) {
                    recalledMessages.set(message.id, recalled.get(currentUser) ?? "");
                }
            }
            for (const turn of [...recalled.keys()]) {
                if (turn !== currentUser) {
                    recalled.delete(turn);
                }
            }
            for (const batch of batches) {
                for (const item of batch.items) {
                    const reference = item.role === "assistant" ? recalledMessages.get(messageKey(item)) : undefined;
                    if (reference !== undefined && isEchoOfReference(item.text, reference)) {
                        item.recalled = true;
                    }
                }
            }
        }
        const totalItems = batches.reduce((sum, batch) => sum + batch.items.length, 0);
        if (totalItems) {
            const hash = createHash("sha256").update(JSON.stringify(batches.flatMap((batch) => batch.items))).digest("hex");
            if (selection.nextCursor === cursor && sessionState(sessionID).lastIngestHash === hash) {
                return;
            }
            for (const [index, batch] of batches.entries()) {
                const items = batch.items;
                if (items.length) {
                    const started = Date.now();
                    const result = await deps.client.ingest({ harness: deps.harness, project: deps.project, session: sessionID, items }, waitForStartup);
                    recordActivity(deps.activity, { level: "info", event: "ingest", session: sessionID, project: deps.project, detail: { items: items.length, segments: result.segments, skipped: result.skipped, durationMs: Date.now() - started, ...(batches.length > 1 ? { batch: index + 1, batches: batches.length } : {}) } });
                }
                if (index < batches.length - 1 && batch.cursor !== undefined) {
                    await deps.storage.set(`memento/ingest/${sessionID}`, batch.cursor);
                }
            }
            sessionState(sessionID).lastIngestHash = hash;
        }
        const committed = sessionState(sessionID);
        committed.turnRecalled = recallState.turnRecalled;
        committed.turnText = recallState.turnText;
        committed.lastMessageKey = recallState.lastMessageKey;
        committed.beforeLastMessage = recallState.beforeLastMessage;
        if (!recallState.injectionPending) {
            committed.injectionPending = false;
            committed.injectionText = "";
        }
        if (selection.nextCursor !== undefined) {
            await deps.storage.set(`memento/ingest/${sessionID}`, selection.nextCursor);
        }
    }

    function serialize<T>(sessionID: string, action: () => Promise<T>): Promise<T> {
        const previous = chains.get(sessionID) ?? Promise.resolve();
        const result = previous.then(action);
        const healthy = result.then(() => {}, () => {});
        chains.set(sessionID, healthy);
        void healthy.then(() => {
            if (chains.get(sessionID) === healthy) {
                chains.delete(sessionID);
            }
        });
        return result;
    }

    function ensureRegistered(sessionID: string): Promise<string | undefined> {
        return serialize(sessionID, () => registerSession(sessionID));
    }

    function flush(sessionID: string): Promise<void> {
        return serialize(sessionID, () => ingestSession(sessionID));
    }

    function handleExecutionSucceeded(sessionID: string): Promise<void> {
        return serialize(sessionID, () => ingestSession(sessionID, false)).catch((error: unknown) => {
            if (!(error instanceof MementoError) || !error.connectionFailure || !error.startup) {
                deps.log(`Failed to ingest session ${sessionID}`, error);
                return;
            }
            recordActivity(deps.activity, { level: "info", event: "ingest", session: sessionID, project: deps.project, detail: { reason: "autostart_deferred" } });
            if (retries.has(sessionID)) {
                return;
            }
            const retry = error.startup.then(async (ready) => {
                if (retries.get(sessionID) !== retry) {
                    return;
                }
                if (!ready) {
                    deps.log(`Failed to ingest session ${sessionID}: autostart failed`, error);
                    return;
                }
                recordActivity(deps.activity, { level: "info", event: "ingest", session: sessionID, project: deps.project, detail: { count: 1, reason: "autostart_retry" } });
                try {
                    await serialize(sessionID, () => ingestSession(sessionID, false));
                } catch (retryError) {
                    deps.log(`Failed to retry ingest for session ${sessionID}`, retryError);
                }
            }, (startupError: unknown) => {
                if (retries.get(sessionID) === retry) {
                    deps.log(`Failed to ingest session ${sessionID}: autostart failed`, startupError);
                }
            }).finally(() => {
                if (retries.get(sessionID) === retry) {
                    retries.delete(sessionID);
                }
            });
            retries.set(sessionID, retry);
        });
    }

    async function idle(): Promise<void> {
        while (chains.size) {
            await Promise.all(chains.values());
        }
    }

    async function forget(sessionID: string): Promise<void> {
        retries.delete(sessionID);
        while (chains.has(sessionID)) {
            await chains.get(sessionID);
        }
        sessions.delete(sessionID);
        recalledTurns.delete(sessionID);
    }

    async function noteRecall(sessionID: string, recalledText = ""): Promise<void> {
        const context = await deps.loadContext(sessionID);
        for (const message of [...context].reverse()) {
            if (message && typeof message === "object" && "type" in message && message.type === "user" && "id" in message && typeof message.id === "string") {
                const earlier = recalledTurns.get(sessionID)?.get(message.id) ?? "";
                recalledTurns.set(sessionID, new Map([[message.id, [earlier, recalledText].filter(Boolean).join("\n")]]));
                if (recalledTurns.size > 64) {
                    recalledTurns.delete(recalledTurns.keys().next().value!);
                }
                return;
            }
        }
    }

    function noteInjection(sessionID: string, injectionHash: string, injectedText = ""): void {
        const state = sessionState(sessionID);
        if (state.lastInjectionHash !== injectionHash) {
            state.lastInjectionHash = injectionHash;
            state.injectionPending = true;
            state.injectionText = injectedText;
        }
    }

    return { handleExecutionSucceeded, flush, idle, forget, markRegistered, ensureRegistered, noteInjection, noteRecall };
}
