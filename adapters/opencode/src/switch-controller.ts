import { recordActivity, type ActivitySink } from "./activity-log";
import type { MementoClient } from "./client";
import type { CompactionTrigger } from "./compaction-trigger";
import { chooseCompactionPolicy, planCompactionSummary } from "./compaction-policy";
import { cloneMessage, dedupeCompactionSummary, forkNoticeText, isUserTurn, partSize, rewriteForSwitch, sameModel, type ConversationMessage, type ModelRef, type SwitchSnapshot, type SwitchState, type SystemText } from "./switch";

const SNAPSHOT_CACHE_TTL_MS = 300000;

function settlePreparedCompaction(snapshot: SwitchSnapshot, messages: ReadonlyArray<ConversationMessage>): SwitchSnapshot {
    const prepared = snapshot.preparedCompaction;
    if (!prepared || messages.some((message) => message.id === prepared.firstMessageID)) {
        return snapshot;
    }
    return { cutMessageID: null, digest: prepared.digest, compacted: true };
}

type Storage = {
    get(key: string): Promise<unknown>;
    set(key: string, value: SwitchState): Promise<unknown>;
};

export function createSwitchController(deps: {
    client: Pick<MementoClient, "digest">;
    storage: Storage;
    flushWithin(sessionID: string, timeoutMs: number): Promise<"complete" | "timeout">;
    flushTimeoutMs: number;
    loadContext(sessionID: string): Promise<unknown[]>;
    postSynthetic(input: { sessionID: string; text: string; description: string; delivery: "steer"; resume: false }): Promise<unknown>;
    harness: string;
    project: string;
    activity?: ActivitySink;
    digestBudget?: number;
    compactionMode?: "native" | "memento";
    compactionTrigger?: CompactionTrigger;
    tailUserTurns: number;
    tailCharBudget: number;
    compactionTailCharBudget: number;
    now?(): number;
    log(message: string, error?: unknown): void;
}) {
    const states = new Map<string, SwitchState>();
    const syntheticIDCache = new Map<string, { cutMessageID: string; ids: ReadonlySet<string> }>();
    const chains = new Map<string, Promise<void>>();

    function cache(sessionID: string, state: SwitchState): void {
        states.delete(sessionID);
        states.set(sessionID, state);
        if (states.size > 64) {
            const oldestSession = states.keys().next().value;
            if (oldestSession !== undefined) {
                states.delete(oldestSession);
            }
        }
    }

    function extractSyntheticIDs(context: unknown[]): ReadonlySet<string> {
        return new Set(context.flatMap((entry) => {
            if (!entry || typeof entry !== "object" || !("id" in entry) || typeof entry.id !== "string"
                || !("type" in entry) || entry.type !== "synthetic") {
                return [];
            }
            return [entry.id];
        }));
    }

    async function loadSyntheticIDs(sessionID: string): Promise<ReadonlySet<string> | undefined> {
        try {
            return extractSyntheticIDs(await deps.loadContext(sessionID));
        } catch (error) {
            deps.log(`Failed to load context for switch rewrite of session ${sessionID}`, error);
            return undefined;
        }
    }

    async function syntheticIDs(sessionID: string, cutMessageID: string): Promise<ReadonlySet<string> | undefined> {
        const cached = syntheticIDCache.get(sessionID);
        if (cached?.cutMessageID === cutMessageID) {
            syntheticIDCache.delete(sessionID);
            syntheticIDCache.set(sessionID, cached);
            return cached.ids;
        }
        const ids = await loadSyntheticIDs(sessionID);
        if (ids === undefined) {
            return undefined;
        }
        syntheticIDCache.delete(sessionID);
        syntheticIDCache.set(sessionID, { cutMessageID, ids });
        if (syntheticIDCache.size > 64) {
            const oldestSession = syntheticIDCache.keys().next().value;
            if (oldestSession !== undefined) {
                syntheticIDCache.delete(oldestSession);
            }
        }
        return ids;
    }

    async function load(sessionID: string): Promise<SwitchState> {
        const cached = states.get(sessionID);
        if (cached) {
            cache(sessionID, cached);
            return cached;
        }
        const stored = await deps.storage.get(`memento/switch/${sessionID}`);
        const value = stored && typeof stored === "object" ? stored as Partial<SwitchState> : {};
        const state = { ...value, snapshots: value.snapshots ?? {} };
        cache(sessionID, state);
        return state;
    }

    async function persist(sessionID: string, state: SwitchState): Promise<void> {
        await deps.storage.set(`memento/switch/${sessionID}`, state);
        cache(sessionID, state);
    }

    function serialize(sessionID: string, action: () => Promise<void>): Promise<void> {
        const current = (chains.get(sessionID) ?? Promise.resolve()).then(action).catch((error: unknown) => {
            deps.log(`Failed to process model switch for session ${sessionID}`, error);
        });
        chains.set(sessionID, current);
        void current.then(() => {
            if (chains.get(sessionID) === current) {
                chains.delete(sessionID);
            }
        });
        return current;
    }

    function onModelSelected(sessionID: string, model: ModelRef, previous?: ModelRef): Promise<void> {
        return serialize(sessionID, async () => {
            const state = await load(sessionID);
            if (!state.origin) {
                const messages = await deps.loadContext(sessionID);
                const origin = historyModel(messages) ?? previous ?? model;
                await persist(sessionID, { ...state, origin: { providerID: origin.providerID, id: origin.id } });
            }
        });
    }

    function historyModel(messages: unknown[]): ModelRef | undefined {
        for (let index = messages.length - 1; index >= 0; index--) {
            const message = messages[index];
            if (!message || typeof message !== "object" || !("type" in message) || message.type !== "assistant" || !("model" in message)) {
                continue;
            }
            const model = message.model;
            if (model && typeof model === "object" && "providerID" in model && typeof model.providerID === "string" && "id" in model && typeof model.id === "string") {
                return { providerID: model.providerID, id: model.id };
            }
        }
        return undefined;
    }

    function snapshotIsStale(snapshot: SwitchSnapshot, messages: ConversationMessage[], now: number): boolean {
        if (snapshot.compacted || typeof snapshot.lastMessageID !== "string" || typeof snapshot.lastRequestAt !== "number" || !Number.isFinite(snapshot.lastRequestAt)) {
            return true;
        }
        if (now - snapshot.lastRequestAt > SNAPSHOT_CACHE_TTL_MS) {
            return true;
        }
        const lastMessageIndex = messages.findIndex((message) => message.id === snapshot.lastMessageID);
        if (lastMessageIndex < 0) {
            return true;
        }
        const addedSize = messages.slice(lastMessageIndex + 1).reduce(
            (sum, message) => sum + message.content.reduce<number>((total, part) => total + partSize(part), 0), 0,
        );
        return addedSize > deps.tailCharBudget;
    }

    function onPrompt(sessionID: string): Promise<void> {
        return serialize(sessionID, async () => {
            const state = await load(sessionID);
            const pendingForkNotice = state.pendingForkNotice;
            if (!pendingForkNotice) {
                return;
            }
            const { pendingForkNotice: _discarded, ...stateWithoutNotice } = state;
            const context = await deps.loadContext(sessionID);
            const noticeStillInContext = context.some((entry) => {
                const value = entry && typeof entry === "object" ? entry as { type?: unknown; text?: unknown } : undefined;
                return value?.type === "synthetic" && typeof value.text === "string" && value.text.trimStart().startsWith("<fork-notice>");
            });
            if (noticeStillInContext) {
                await persist(sessionID, stateWithoutNotice);
                return;
            }
            try {
                await deps.postSynthetic({
                    sessionID,
                    text: pendingForkNotice.text,
                    description: pendingForkNotice.description,
                    delivery: "steer",
                    resume: false,
                });
                await persist(sessionID, stateWithoutNotice);
            } catch (error) {
                deps.log(`Failed to post fork notice for session ${sessionID}`, error);
            }
        });
    }

    function injectPendingForkNotice<M extends ConversationMessage>(messages: M[], text: string): M[] {
        if (messages.some((message) => forkNoticeText(message) !== undefined)) {
            return messages;
        }
        const isSummaryPart = (part: unknown) => {
            const value = part && typeof part === "object" ? part as { type?: unknown; text?: unknown } : undefined;
            return value?.type === "text" && typeof value.text === "string" && value.text.includes("<memento-digest");
        };
        const targetIndex = messages.findIndex((message) => message.content.some(isSummaryPart));
        const index = targetIndex >= 0 ? targetIndex : messages.length > 0 ? 0 : -1;
        if (index < 0) {
            return messages;
        }
        const target = messages[index];
        const summaryPartIndex = Math.max(0, target.content.findIndex(isSummaryPart));
        const content = [...target.content.slice(0, summaryPartIndex), { type: "text", text }, ...target.content.slice(summaryPartIndex)];
        const result = [...messages];
        result[index] = cloneMessage(target, content);
        return result;
    }

    function onCompaction(event: { sessionID: string; model: ModelRef; messages?: ReadonlyArray<ConversationMessage>; result?: { summary: string; metadata?: Record<string, unknown> } }): Promise<void> {
        const resumeRequested = deps.compactionTrigger?.consume(event.sessionID) ?? false;
        return serialize(event.sessionID, async () => {
            const started = Date.now();
            const state = await load(event.sessionID);
            let context: unknown[];
            try {
                context = await deps.loadContext(event.sessionID);
            } catch (error) {
                throw new Error(`Failed to load context for compaction of session ${event.sessionID}`, { cause: error });
            }
            const previous = state.lastModel ?? historyModel(context) ?? state.origin;
            const policy = chooseCompactionPolicy({
                mode: deps.compactionMode,
                requestedByResume: resumeRequested,
                currentModel: event.model,
                previousModel: previous,
            });
            if (!policy.useMemento) {
                return;
            }
            const flushResult = await deps.flushWithin(event.sessionID, deps.flushTimeoutMs);
            if (flushResult === "timeout") {
                recordActivity(deps.activity, { level: "info", event: "ingest", session: event.sessionID, project: deps.project, detail: { reason: "flush_timeout", durationMs: deps.flushTimeoutMs } });
            }
            const digest = await deps.client.digest({
                harness: deps.harness,
                project: deps.project,
                session: event.sessionID,
                budget: deps.digestBudget,
            });
            const model = { providerID: event.model.providerID, id: event.model.id };
            const modelKey = `${model.providerID}/${model.id}`;
            const messages = event.messages ?? [];
            const syntheticEntries = context.flatMap((message) => {
                if (!message || typeof message !== "object" || !("id" in message) || typeof message.id !== "string" || !("type" in message) || message.type !== "synthetic") {
                    return [];
                }
                return [message as { id: string; description?: unknown }];
            });
            const syntheticIDs = new Set(syntheticEntries.map((message) => message.id));
            const forkNotices = messages.filter((message) => typeof message.id === "string"
                && syntheticIDs.has(message.id)
                && message.content.some((part) => {
                    const value = part && typeof part === "object" ? part as { type?: unknown; text?: unknown } : undefined;
                    return value?.type === "text" && typeof value.text === "string" && value.text.trimStart().startsWith("<fork-notice>");
                }));
            const latestForkNotice = forkNotices.at(-1);
            const forkNoticeText = latestForkNotice?.content.flatMap((part) => {
                const value = part && typeof part === "object" ? part as { type?: unknown; text?: unknown } : undefined;
                return value?.type === "text" && typeof value.text === "string" ? [value.text] : [];
            }).join("\n");
            const forkNoticeEntry = latestForkNotice && syntheticEntries.find((entry) => entry.id === latestForkNotice.id);
            const pendingForkNotice = latestForkNotice && forkNoticeText
                ? { text: forkNoticeText, description: typeof forkNoticeEntry?.description === "string" ? forkNoticeEntry.description : "Fork notice" }
                : undefined;
            let compactedMessages = messages;
            let forkNoticeDetail: string | undefined;
            if (pendingForkNotice) {
                compactedMessages = messages.filter((message) => !forkNotices.includes(message));
                forkNoticeDetail = "pending";
            }
            const summary = planCompactionSummary({
                digest: digest.text,
                messages: compactedMessages,
                syntheticIDs,
                sameModel: policy.sameModel,
                tailUserTurns: deps.tailUserTurns,
                tailCharBudget: deps.compactionTailCharBudget,
            });
            const firstMessageID = messages.find((message) => typeof message.id === "string")?.id;
            const current = state.snapshots[modelKey]
                ? settlePreparedCompaction(state.snapshots[modelKey], messages)
                : undefined;
            const snapshot = current && !current.compacted && firstMessageID
                ? { ...current, preparedCompaction: { firstMessageID, digest: digest.text } }
                : { cutMessageID: null, digest: digest.text, compacted: true };
            try {
                await persist(event.sessionID, {
                    ...state,
                    origin: state.origin ?? previous ?? model,
                    lastModel: model,
                    snapshots: { ...state.snapshots, [modelKey]: snapshot },
                    ...(pendingForkNotice ? { pendingForkNotice } : {}),
                });
            } catch (error) {
                if (!pendingForkNotice) {
                    throw error;
                }
                deps.log(`Failed to persist fork notice for session ${event.sessionID}`, error);
                forkNoticeDetail = "kept";
                const fallbackSummary = planCompactionSummary({
                    digest: digest.text,
                    messages,
                    syntheticIDs,
                    sameModel: policy.sameModel,
                    tailUserTurns: deps.tailUserTurns,
                    tailCharBudget: deps.compactionTailCharBudget,
                });
                event.result = { summary: fallbackSummary, metadata: policy.sameModel ? { source: "memento", mode: "same-model", trigger: policy.trigger } : { source: "memento", trigger: policy.trigger } };
                recordActivity(deps.activity, { level: "info", event: "compaction", session: event.sessionID, project: deps.project, detail: { mode: policy.sameModel ? "same-model" : "switch", trigger: policy.trigger, model: modelKey, chars: fallbackSummary.length, durationMs: Date.now() - started, forkNotice: forkNoticeDetail } });
                return;
            }
            event.result = { summary, metadata: policy.sameModel ? { source: "memento", mode: "same-model", trigger: policy.trigger } : { source: "memento", trigger: policy.trigger } };
            recordActivity(deps.activity, { level: "info", event: "compaction", session: event.sessionID, project: deps.project, detail: { mode: policy.sameModel ? "same-model" : "switch", trigger: policy.trigger, model: modelKey, chars: summary.length, durationMs: Date.now() - started, ...(forkNoticeDetail ? { forkNotice: forkNoticeDetail } : {}) } });
        });
    }

    function onContext<M extends ConversationMessage, S extends SystemText>(event: { sessionID: string; model: ModelRef; system: S[]; messages: M[] }): Promise<void> {
        return serialize(event.sessionID, async () => {
            event.messages = dedupeCompactionSummary(event.messages);
            let state = await load(event.sessionID);
            const modelKey = `${event.model.providerID}/${event.model.id}`;
            let snapshot = state.snapshots[modelKey];
            if (snapshot) {
                snapshot = settlePreparedCompaction(snapshot, event.messages);
                state = { ...state, snapshots: { ...state.snapshots, [modelKey]: snapshot } };
            }
            if (state.pendingForkNotice) {
                event.messages = injectPendingForkNotice(event.messages, state.pendingForkNotice.text);
            }
            let changed = false;
            if (!state.origin) {
                const messages = await deps.loadContext(event.sessionID);
                const origin = historyModel(messages) ?? event.model;
                state = { ...state, origin: { providerID: origin.providerID, id: origin.id } };
                changed = true;
            }
            if (!state.lastModel) {
                state = { ...state, lastModel: state.origin };
                changed = true;
            }
            const previousModel = state.lastModel;
            if (!previousModel) {
                throw new Error(`Session ${event.sessionID} has no model state after initialization`);
            }
            if (Object.keys(state.snapshots).length === 0 && sameModel(event.model, previousModel)) {
                if (changed) {
                    await persist(event.sessionID, state);
                }
                return;
            }
            const now = (deps.now ?? Date.now)();
            const switched = !sameModel(event.model, previousModel);
            let reused = true;
            if (!snapshot || (switched && snapshotIsStale(snapshot, event.messages, now))) {
                reused = false;
                try {
                    const flushResult = await deps.flushWithin(event.sessionID, deps.flushTimeoutMs);
                    if (flushResult === "timeout") {
                        recordActivity(deps.activity, { level: "info", event: "ingest", session: event.sessionID, project: deps.project, detail: { reason: "flush_timeout", durationMs: deps.flushTimeoutMs } });
                    }
                } catch (error) {
                    deps.log(`Failed to flush session ${event.sessionID} before snapshot`, error);
                    return;
                }
                const digest = await deps.client.digest({
                    harness: deps.harness,
                    project: deps.project,
                    session: event.sessionID,
                    budget: deps.digestBudget,
                });
                const contextIDs = await loadSyntheticIDs(event.sessionID);
                const initialSyntheticIDs = contextIDs ?? new Set<string>();
                let cutMessageID: string | null = null;
                for (const message of event.messages) {
                    if (isUserTurn(message, initialSyntheticIDs) && typeof message.id === "string") {
                        cutMessageID = message.id;
                    }
                }
                const cutSyntheticIDs = cutMessageID === null ? contextIDs : initialSyntheticIDs;
                if (cutMessageID !== null && cutSyntheticIDs !== undefined) {
                    syntheticIDCache.delete(event.sessionID);
                    syntheticIDCache.set(event.sessionID, { cutMessageID, ids: cutSyntheticIDs });
                    if (syntheticIDCache.size > 64) {
                        const oldestSession = syntheticIDCache.keys().next().value;
                        if (oldestSession !== undefined) {
                            syntheticIDCache.delete(oldestSession);
                        }
                    }
                }
                snapshot = {
                    cutMessageID,
                    digest: digest.text,
                    ...(snapshot?.preparedCompaction ? { preparedCompaction: snapshot.preparedCompaction } : {}),
                };
            }
            let lastMessageID: string | undefined;
            for (const message of event.messages) {
                if (typeof message.id === "string") {
                    lastMessageID = message.id;
                }
            }
            snapshot = { ...snapshot, lastMessageID, lastRequestAt: now };
            state = {
                ...state,
                lastModel: { providerID: event.model.providerID, id: event.model.id },
                snapshots: { ...state.snapshots, [modelKey]: snapshot },
            };
            await persist(event.sessionID, state);
            if (switched) {
                recordActivity(deps.activity, { level: "info", event: "switch", session: event.sessionID, project: deps.project, detail: { fromModel: `${previousModel.providerID}/${previousModel.id}`, toModel: modelKey, reused, chars: snapshot.digest.length } });
            }
            if (snapshot.compacted) {
                return;
            }
            const synthetic = snapshot.cutMessageID === null
                ? undefined
                : await syntheticIDs(event.sessionID, snapshot.cutMessageID);
            const rewritten = rewriteForSwitch(event, snapshot, {
                tailUserTurns: deps.tailUserTurns,
                tailCharBudget: deps.tailCharBudget,
                syntheticIDs: synthetic,
                cloneMessage,
            });
            event.system = rewritten.system;
            event.messages = rewritten.messages;
        });
    }

    async function forget(sessionID: string): Promise<void> {
        while (chains.has(sessionID)) {
            await chains.get(sessionID);
        }
        states.delete(sessionID);
        syntheticIDCache.delete(sessionID);
    }

    return { onModelSelected, onCompaction, onContext, onPrompt, forget };
}
