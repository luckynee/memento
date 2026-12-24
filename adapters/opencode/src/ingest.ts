import { Buffer } from "node:buffer";
import { createHash } from "node:crypto";
import { recordActivity, type ActivitySink } from "./activity-log";
import { MementoError, type MementoClient, type RecallReference } from "./client";
import { frameContinuation } from "./commands";
import { mapMessage, selectNewMessages, type IngestItem } from "./transcript";

type Storage = {
    get(key: string): Promise<unknown>;
    set(key: string, value: string | boolean): Promise<unknown>;
    remove?(key: string): Promise<unknown>;
};

export const INGEST_BATCH_MAX_ITEMS = 64;
export const INGEST_BATCH_MAX_BYTES = 2 * 1024 * 1024;
export const INGEST_BATCH_MAX_EMBED_CHARS = 96_000;

type MessageUnit = { items: IngestItem[]; cursor?: string };
type RecallBatch = { items: IngestItem[]; cursor?: string; recall: RecallReference[] };
type MutableRecallBatch = { items: IngestItem[]; cursor?: string; bytes: number; embedChars: number; recall: Map<string, RecallReference> };
type PackedItem = { item: IngestItem; bytes: number; embedChars: number; recall: RecallReference[] };

export function estimatedEmbedChars(item: IngestItem): number {
    if (item.role !== "tool" || !item.tool) {
        return item.text.length;
    }
    const name = item.tool.name.toLowerCase();
    const outputLength = item.tool.output?.length ?? 0;
    if (name === "bash" || name === "shell") {
        const command = item.tool.input && typeof item.tool.input === "object" && "command" in item.tool.input
            ? item.tool.input.command
            : undefined;
        const commandLength = typeof command === "string" ? command.length : 0;
        return Math.min(commandLength, 2000) + Math.min(outputLength, 8000);
    }
    if (["edit", "write", "patch", "apply_patch", "multiedit"].includes(name)) {
        return Math.min(JSON.stringify(item.tool.input).length, 8000);
    }
    if (name === "task" || name === "subagent") {
        return Math.min(outputLength, 8000);
    }
    return Math.min(JSON.stringify(item.tool.input).length, 500);
}

function normalizeMessages(messages: unknown[]): MessageUnit[] {
    return messages.map((message) => {
        const items = mapMessage(message);
        const cursor = message && typeof message === "object" ? (message as { id?: unknown }).id : undefined;
        return { items, ...(typeof cursor === "string" ? { cursor } : {}) };
    });
}

function provenanceForItems(
    items: IngestItem[],
    references: ReadonlyMap<string, Set<string>>,
): RecallReference[] {
    const groups = new Map<string, string[]>();
    for (const item of items) {
        if (item.role !== "assistant") {
            continue;
        }
        for (const text of references.get(item.source_id) ?? []) {
            const sourceIDs = groups.get(text) ?? [];
            sourceIDs.push(item.source_id);
            groups.set(text, sourceIDs);
        }
    }
    return [...groups].map(([text, source_ids]) => ({ source_ids, text }));
}

function jsonEntryBytes(value: unknown): number {
    return Buffer.byteLength(JSON.stringify(value)) + 1;
}

function packMessages(
    units: MessageUnit[],
    provenance: ReadonlyMap<string, Set<string>>,
    maxItems = INGEST_BATCH_MAX_ITEMS,
    maxBytes = INGEST_BATCH_MAX_BYTES,
    maxEmbedChars = INGEST_BATCH_MAX_EMBED_CHARS,
): RecallBatch[] {
    const batches: RecallBatch[] = [];
    let current: MutableRecallBatch | undefined;
    function finish(batch: MutableRecallBatch) {
        batches.push({ items: batch.items, ...(batch.cursor !== undefined ? { cursor: batch.cursor } : {}), recall: [...batch.recall.values()] });
    }
    function startBatch(previousCursor?: string): MutableRecallBatch {
        return { items: [], cursor: previousCursor, recall: new Map(), bytes: 0, embedChars: 0 };
    }
    function exceedsLimit(items: number, bytes: number, chars: number): boolean {
        return items > maxItems || bytes > maxBytes || chars > maxEmbedChars;
    }
    function addRecall(target: MutableRecallBatch, incoming: RecallReference[]): void {
        for (const group of incoming) {
            const existing = target.recall.get(group.text);
            if (existing) {
                existing.source_ids.push(...group.source_ids);
            } else {
                target.recall.set(group.text, { ...group, source_ids: [...group.source_ids] });
            }
        }
    }
    for (const unit of units) {
        const previousCursor = current?.cursor ?? batches.at(-1)?.cursor;
        const packedItems: PackedItem[] = unit.items.map((item) => ({
            item,
            bytes: jsonEntryBytes(item),
            embedChars: estimatedEmbedChars(item),
            recall: provenanceForItems([item], provenance),
        }));
        const unitParts: MutableRecallBatch[] = [];
        let part = startBatch(previousCursor);
        for (const packed of packedItems) {
            const referenceBytes = recallBytesIfAdded(part, packed.recall);
            if (part.items.length && exceedsLimit(
                part.items.length + 1,
                part.bytes + packed.bytes + referenceBytes,
                part.embedChars + packed.embedChars,
            )) {
                unitParts.push(part);
                part = startBatch(previousCursor);
            }
            const addedReferences = recallBytesIfAdded(part, packed.recall);
            addRecall(part, packed.recall);
            part.items.push(packed.item);
            part.bytes += packed.bytes + addedReferences;
            part.embedChars += packed.embedChars;
        }
        if (part.items.length) {
            unitParts.push(part);
        }
        if (!unitParts.length) {
            continue;
        }
        const firstPart = unitParts[0];
        const canJoinCurrent = current && unitParts.length === 1 && !exceedsLimit(
            current.items.length + firstPart.items.length,
            current.bytes + firstPart.bytes - [...firstPart.recall.values()].reduce((total, group) => total + jsonEntryBytes(group), 0)
                + recallBytesIfAdded(current, provenanceForItems(firstPart.items, provenance)),
            current.embedChars + firstPart.embedChars,
        );
        if (canJoinCurrent && current) {
            mergeBatch(current, firstPart, provenance);
            unitParts.shift();
        } else if (current) {
            finish(current);
            current = undefined;
        }
        if (!canJoinCurrent && unitParts.length > 1) {
            unitParts[0].cursor = previousCursor;
        }
        for (const [index, nextPart] of unitParts.entries()) {
            if (current) {
                finish(current);
            }
            current = nextPart;
            if (index < unitParts.length - 1) {
                current.cursor = undefined;
            } else {
                current.cursor = unit.cursor ?? current.cursor;
            }
        }
        if (current && unitParts.length === 0) {
            current.cursor = unit.cursor ?? current.cursor;
        }
    }
    if (current) {
        finish(current);
    }
    return batches;
}

function recallBytesIfAdded(current: MutableRecallBatch, incoming: RecallReference[]): number {
    return incoming.reduce((total, group) => {
        const existing = current.recall.get(group.text);
        return total + (existing
            ? group.source_ids.reduce((bytes, id) => bytes + jsonEntryBytes(id), 0)
            : jsonEntryBytes(group));
    }, 0);
}

function addRecall(target: MutableRecallBatch, incoming: RecallReference[]): void {
    for (const group of incoming) {
        const existing = target.recall.get(group.text);
        if (existing) {
            existing.source_ids.push(...group.source_ids);
        } else {
            target.recall.set(group.text, { ...group, source_ids: [...group.source_ids] });
        }
    }
}

function mergeBatch(target: MutableRecallBatch, incoming: MutableRecallBatch, provenance: ReadonlyMap<string, Set<string>>): void {
    target.items.push(...incoming.items);
    target.embedChars += incoming.embedChars;
    const references = provenanceForItems(incoming.items, provenance);
    const referenceBytes = references.reduce((total, group) => {
        const existing = target.recall.get(group.text);
        return total + (existing
            ? group.source_ids.reduce((bytes, id) => bytes + jsonEntryBytes(id), 0)
            : jsonEntryBytes(group));
    }, 0);
    target.bytes += incoming.bytes + referenceBytes;
    addRecall(target, references);
}

export function batchMessages(
    messages: unknown[],
    maxItems = INGEST_BATCH_MAX_ITEMS,
    maxBytes = INGEST_BATCH_MAX_BYTES,
    provenance: ReadonlyMap<string, Set<string>> = new Map(),
    maxEmbedChars = INGEST_BATCH_MAX_EMBED_CHARS,
): RecallBatch[] {
    return packMessages(normalizeMessages(messages), provenance, maxItems, maxBytes, maxEmbedChars);
}

export function removedByCompaction(held: ReadonlyArray<[string, unknown]>, context: unknown[]): unknown[] {
    const compaction = [...context].reverse().find((message) => message && typeof message === "object"
        && "type" in message && message.type === "compaction");
    if (!compaction || typeof compaction !== "object" || !("time" in compaction)
        || !compaction.time || typeof compaction.time !== "object" || !("created" in compaction.time)
        || typeof compaction.time.created !== "number") {
        return [];
    }
    const compactionCreated = compaction.time.created;
    const contextIDs = new Set(context.flatMap((message) => message && typeof message === "object"
        && "id" in message && typeof message.id === "string" ? [message.id] : []));
    return held.flatMap(([id, message]) => {
        if (contextIDs.has(id) || !message || typeof message !== "object" || !("type" in message)
            || message.type === "compaction" || !("time" in message) || !message.time || typeof message.time !== "object"
            || !("created" in message.time) || typeof message.time.created !== "number"
            || message.time.created > compactionCreated) {
            return [];
        }
        return [message];
    });
}

function filterByForkTime(messages: unknown[], forkCreated: number | undefined): unknown[] {
    if (forkCreated === undefined) {
        return messages;
    }
    return messages.filter((value) => {
        if (!value || typeof value !== "object" || !("time" in value)) {
            return true;
        }
        const time = value.time;
        if (!time || typeof time !== "object" || !("created" in time) || typeof time.created !== "number") {
            return true;
        }
        return time.created >= forkCreated;
    });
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

function messageKey(item: IngestItem): string {
    return item.source_id.replace(/:(?:text|tool|reasoning):.*$/, "");
}

export function applyRecall(
    state: RecallState,
    units: MessageUnit[],
): RecallState & RecallFlags & { references: Map<string, Set<string>> } {
    let current: RecallFlags = {
        turnRecalled: state.turnRecalled ?? false,
        injectionPending: state.injectionPending ?? false,
        turnText: state.turnText ?? "",
        injectionText: state.injectionText ?? "",
    };
    let lastMessageKey = state.lastMessageKey;
    let beforeLastMessage: RecallFlags = state.beforeLastMessage ?? { ...current };
    const itemReferences = new Map<string, Set<string>>();
    let first = true;
    for (const unit of units) {
        for (const item of unit.items) {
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
            } else if (item.role === "assistant" && current.turnRecalled) {
                const itemReferenceSet = itemReferences.get(item.source_id) ?? new Set<string>();
                itemReferenceSet.add(current.turnText);
                itemReferences.set(item.source_id, itemReferenceSet);
            }
        }
    }
    return { ...current, lastMessageKey, beforeLastMessage, references: itemReferences };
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
    lateRetryDelaysMs?: number[];
}) {
    const chains = new Map<string, Promise<void>>();
    const retries = new Map<string, Promise<void>>();
    const recalledTurns = new Map<string, Map<string, string>>();
    const captured = new Map<string, Map<string, unknown>>();
    const queuedInputs = new Map<string, Map<string, { type: string; payload: Record<string, unknown> }>>();
    const lateRetries = new Map<string, { timer: ReturnType<typeof setTimeout>; attempt: number }>();
    const lateRetryEpochs = new Map<string, number>();
    let stopped = false;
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
            const oldestSession = sessions.keys().next().value;
            if (oldestSession !== undefined) {
                sessions.delete(oldestSession);
            }
        }
        return state;
    }

    async function markRegistered(sessionID: string): Promise<void> {
        await deps.storage.set(`memento/registered/${sessionID}`, true);
        sessionState(sessionID).registered = true;
    }

    async function rehomeSession(sessionID: string, waitForStartup: boolean): Promise<void> {
        const identity = { harness: deps.harness, project: deps.project, session: sessionID };
        await deps.client.putSession({ ...identity, moved: true }, waitForStartup);
        recordActivity(deps.activity, {
            level: "info",
            event: "ownership",
            session: sessionID,
            project: deps.project,
            detail: { outcome: "moved" },
        });
    }

    function capture(sessionID: string, messages: unknown[]): void {
        const held = captured.get(sessionID) ?? new Map<string, unknown>();
        captured.delete(sessionID);
        captured.set(sessionID, held);
        for (const message of messages) {
            if (message && typeof message === "object" && "id" in message && typeof message.id === "string") {
                held.set(message.id, message);
            }
        }
        while (captured.size > 64) {
            const oldest = captured.keys().next().value;
            if (oldest === undefined) {
                break;
            }
            captured.delete(oldest);
            queuedInputs.delete(oldest);
        }
    }

    function noteQueuedInput(sessionID: string, inboxID: string, item: unknown): void {
        if (!item || typeof item !== "object" || !("type" in item) || !("payload" in item)
            || (item.type !== "user" && item.type !== "synthetic") || !item.payload || typeof item.payload !== "object") {
            return;
        }
        const inputs = queuedInputs.get(sessionID) ?? new Map();
        inputs.set(inboxID, { type: item.type, payload: item.payload as Record<string, unknown> });
        queuedInputs.delete(sessionID);
        queuedInputs.set(sessionID, inputs);
        while (queuedInputs.size > 64) {
            const oldest = queuedInputs.keys().next().value;
            if (oldest === undefined) {
                break;
            }
            queuedInputs.delete(oldest);
        }
        while (inputs.size > 64) {
            const oldest = inputs.keys().next().value;
            if (oldest === undefined) {
                break;
            }
            inputs.delete(oldest);
        }
    }

    function noteDeliveredInput(sessionID: string, inboxID: string, createdAt: number): void {
        const inputs = queuedInputs.get(sessionID);
        const item = inputs?.get(inboxID);
        if (!item) {
            return;
        }
        inputs?.delete(inboxID);
        capture(sessionID, [{ ...item.payload, id: inboxID, type: item.type, time: { created: createdAt } }]);
    }

    function clearCaptured(sessionID: string, taken: Array<[string, unknown]>): void {
        const held = captured.get(sessionID);
        if (!held) {
            return;
        }
        for (const [id, message] of taken) {
            if (held.get(id) === message) {
                held.delete(id);
            }
        }
        if (held.size === 0) {
            captured.delete(sessionID);
        }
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
                    const { parent_harness: parentHarness, parent, digest } = claim;
                    if (typeof parentHarness !== "string" || typeof parent !== "string" || typeof digest !== "string") {
                        throw new Error("Claimed continuation is missing its parent or digest");
                    }
                    claimedParent = true;
                    await deps.storage.set(`memento/parent/${sessionID}`, JSON.stringify({ harness: parentHarness, session: parent }));
                    const framed = frameContinuation(parentHarness, parent, digest);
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
                if (error instanceof MementoError && error.code === "cross_project") {
                    await rehomeSession(sessionID, waitForStartup);
                } else {
                    if (!fork || hasClaimedParent || !(error instanceof MementoError) || error.code !== "parent_unavailable") {
                        throw error;
                    }
                    if (!deps.storage.remove) {
                        throw new Error(`Cannot clear fork state for session ${sessionID}`);
                    }
                    await deps.storage.remove(`memento/fork/${sessionID}`);
                    await deps.client.putSession(identity, waitForStartup);
                }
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
        const held = [...(captured.get(sessionID) ?? new Map<string, unknown>())];
        const removed = removedByCompaction(held, context);
        const forkValue = await deps.storage.get(`memento/fork/${sessionID}`);
        let forkCreated: number | undefined;
        if (typeof forkValue === "string") {
            const fork = JSON.parse(forkValue) as { created?: unknown };
            if (typeof fork.created === "number" && Number.isFinite(fork.created)) {
                forkCreated = fork.created;
            }
        }
        const forkContext = filterByForkTime(context, forkCreated);
        const filteredRemoved = filterByForkTime(removed, forkCreated);
        const selection = selectNewMessages(forkContext, cursor);
        const removedMessages = selectNewMessages(filteredRemoved, cursor).messages;
        const units = normalizeMessages([...removedMessages, ...selection.messages]);
        const recallState = applyRecall(sessionState(sessionID), units);
        const references = recallState.references;
        const recalled = recalledTurns.get(sessionID);
        if (recalled?.size) {
            applyExplicitRecallReferences([...filteredRemoved, ...forkContext], units, recalled, references);
        }
        const batches = packMessages(units, references);
        const totalItems = batches.reduce((sum, batch) => sum + batch.items.length, 0);
        if (totalItems) {
            const hash = createHash("sha256").update(JSON.stringify(batches.map((batch) => ({ items: batch.items, recall: batch.recall })))).digest("hex");
            if (selection.nextCursor === cursor && sessionState(sessionID).lastIngestHash === hash) {
                if (context.length) {
                    clearCaptured(sessionID, held);
                }
                cancelLateRetry(sessionID);
                return;
            }
            for (const [index, batch] of batches.entries()) {
                const items = batch.items;
                if (items.length) {
                    const started = Date.now();
                    const payload = {
                        harness: deps.harness,
                        project: deps.project,
                        session: sessionID,
                        items,
                        ...(batch.recall.length ? { recall: batch.recall } : {}),
                    };
                    let result: Awaited<ReturnType<MementoClient["ingest"]>>;
                    try {
                        result = await deps.client.ingest(payload, waitForStartup);
                    } catch (error) {
                        if (!(error instanceof MementoError) || error.code !== "cross_project") {
                            throw error;
                        }
                        await rehomeSession(sessionID, waitForStartup);
                        result = await deps.client.ingest(payload, waitForStartup);
                    }
                    recordActivity(deps.activity, { level: "info", event: "ingest", session: sessionID, project: deps.project, detail: { items: items.length, segments: result.segments, skipped: result.skipped, durationMs: Date.now() - started, ...(batches.length > 1 ? { batch: index + 1, batches: batches.length } : {}) } });
                }
                if (index < batches.length - 1 && batch.cursor !== undefined) {
                    await deps.storage.set(`memento/ingest/${sessionID}`, batch.cursor);
                }
            }
            sessionState(sessionID).lastIngestHash = hash;
        }
        if (context.length) {
            clearCaptured(sessionID, held);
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
        cancelLateRetry(sessionID);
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
        const known = sessions.get(sessionID);
        if (known?.registered && !known.retryClaim) {
            return Promise.resolve(undefined);
        }
        return serialize(sessionID, () => registerSession(sessionID));
    }

    function flush(sessionID: string): Promise<void> {
        return serialize(sessionID, () => ingestSession(sessionID));
    }

    function flushWithin(sessionID: string, timeoutMs: number): Promise<"complete" | "timeout"> {
        const pending = flush(sessionID);
        if (!Number.isSafeInteger(timeoutMs) || timeoutMs <= 0) {
            return pending.then(() => "complete");
        }
        return new Promise((resolve, reject) => {
            let settled = false;
            const timer = setTimeout(() => {
                settled = true;
                void pending.catch((error: unknown) => {
                    deps.log(`Failed to finish background flush for session ${sessionID}`, error);
                });
                resolve("timeout");
            }, timeoutMs);
            pending.then(() => {
                if (settled) {
                    return;
                }
                settled = true;
                clearTimeout(timer);
                resolve("complete");
            }, (error: unknown) => {
                if (settled) {
                    return;
                }
                settled = true;
                clearTimeout(timer);
                reject(error);
            });
        });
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
                    scheduleLateRetry(sessionID, 0);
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

    function scheduleLateRetry(sessionID: string, attempt: number): void {
        if (stopped || lateRetries.has(sessionID)) {
            return;
        }
        const delays = deps.lateRetryDelaysMs ?? [15_000, 65_000, 300_000];
        if (attempt >= delays.length) {
            deps.log(`Failed to ingest session ${sessionID}: memento is still unreachable`);
            return;
        }
        const timer = setTimeout(() => {
            if (lateRetries.get(sessionID)?.timer !== timer || stopped) {
                return;
            }
            const retryEpoch = lateRetryEpochs.get(sessionID) ?? 0;
            lateRetries.delete(sessionID);
            recordActivity(deps.activity, { level: "info", event: "ingest", session: sessionID, project: deps.project, detail: { reason: "late_retry", count: attempt + 1 } });
            void serialize(sessionID, () => ingestSession(sessionID, false)).then(() => {
                cancelLateRetry(sessionID);
            }, (error: unknown) => {
                if (error instanceof MementoError && error.connectionFailure) {
                    void (async () => {
                        let ready = false;
                        if (error.startup) {
                            try {
                                ready = await error.startup;
                            } catch {
                                ready = false;
                            }
                        }
                        if (stopped || (lateRetryEpochs.get(sessionID) ?? 0) !== retryEpoch) {
                            return;
                        }
                        if (ready) {
                            await handleExecutionSucceeded(sessionID);
                            return;
                        }
                        scheduleLateRetry(sessionID, attempt + 1);
                    })();
                    return;
                }
                deps.log(`Failed to retry ingest for session ${sessionID}`, error);
            });
        }, delays[attempt]);
        timer.unref?.();
        lateRetries.set(sessionID, { timer, attempt });
    }

    function cancelLateRetry(sessionID: string): void {
        const retry = lateRetries.get(sessionID);
        if (!retry) {
            return;
        }
        clearTimeout(retry.timer);
        lateRetries.delete(sessionID);
    }

    function stop(): void {
        stopped = true;
        for (const sessionID of lateRetries.keys()) {
            cancelLateRetry(sessionID);
        }
    }

    async function idle(): Promise<void> {
        while (chains.size) {
            await Promise.all(chains.values());
        }
    }

    async function forget(sessionID: string): Promise<void> {
        lateRetryEpochs.set(sessionID, (lateRetryEpochs.get(sessionID) ?? 0) + 1);
        retries.delete(sessionID);
        cancelLateRetry(sessionID);
        while (chains.has(sessionID)) {
            await chains.get(sessionID);
        }
        cancelLateRetry(sessionID);
        sessions.delete(sessionID);
        recalledTurns.delete(sessionID);
        captured.delete(sessionID);
        queuedInputs.delete(sessionID);
    }

    async function noteRecall(sessionID: string, recalledText = ""): Promise<void> {
        const context = await deps.loadContext(sessionID);
        for (const message of [...context].reverse()) {
            if (message && typeof message === "object" && "type" in message && message.type === "user" && "id" in message && typeof message.id === "string") {
                const earlier = recalledTurns.get(sessionID)?.get(message.id) ?? "";
                recalledTurns.set(sessionID, new Map([[message.id, [earlier, recalledText].filter(Boolean).join("\n")]]));
                if (recalledTurns.size > 64) {
                    const oldestSession = recalledTurns.keys().next().value;
                    if (oldestSession !== undefined) {
                        recalledTurns.delete(oldestSession);
                    }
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

    return { handleExecutionSucceeded, flush, flushWithin, idle, forget, markRegistered, ensureRegistered, noteInjection, noteRecall, capture, noteQueuedInput, noteDeliveredInput, stop };
}

function applyExplicitRecallReferences(
    messages: unknown[],
    units: MessageUnit[],
    recalledTurns: Map<string, string>,
    references: Map<string, Set<string>>,
): void {
    const recalledMessages = new Map<string, string>();
    let currentUser: string | undefined;
    for (const message of messages) {
        if (!message || typeof message !== "object" || !("id" in message) || typeof message.id !== "string" || !("type" in message)) {
            continue;
        }
        if (message.type === "user") {
            currentUser = message.id;
        } else if (message.type === "assistant" && currentUser && recalledTurns.has(currentUser)) {
            recalledMessages.set(message.id, recalledTurns.get(currentUser) ?? "");
        }
    }
    for (const turn of recalledTurns.keys()) {
        if (turn !== currentUser) {
            recalledTurns.delete(turn);
        }
    }
    for (const unit of units) {
        for (const item of unit.items) {
            const reference = item.role === "assistant" ? recalledMessages.get(messageKey(item)) : undefined;
            if (reference !== undefined) {
                const itemReferences = references.get(item.source_id) ?? new Set<string>();
                itemReferences.add(reference);
                references.set(item.source_id, itemReferences);
            }
        }
    }
}
