import { createHash } from "node:crypto";
import { Plugin } from "@opencode/plugin";
import { createActivityLog, recordActivity } from "./activity-log";
import { createAutoRecallController } from "./auto-recall";
import { MementoClient } from "./client";
import { createContinueCommand, createHandoffCommand } from "./commands";
import { createCompactionTrigger } from "./compaction-trigger";
import { createIngestor } from "./ingest";
import { injectMemoryHint } from "./memory-hint";
import { resolveOptions } from "./options";
import { createProjectPrimerController } from "./project-primer";
import { injectRecordHint } from "./record-hint";
import { createResumeController } from "./resume";
import { createSessionOwnership, normalizeDirectory } from "./session-ownership";
import { createSubagentMemoryController } from "./subagent-memory";
import { cloneMessage, type ConversationMessage, type SystemText } from "./switch";
import { createSwitchController } from "./switch-controller";
import { createMemoryNoteTool, createMemorySearchTool } from "./tools";

function waitForRetry(signal: AbortSignal): Promise<void> {
    return new Promise((resolve) => {
        if (signal.aborted) {
            resolve();
            return;
        }
        const finish = () => {
            clearTimeout(timer);
            signal.removeEventListener("abort", finish);
            resolve();
        };
        const timer = setTimeout(finish, 1000);
        signal.addEventListener("abort", finish, { once: true });
    });
}

export function projectKey(project: { id: string; canonical?: unknown }, directory: string): string {
    if (project.id === "global") {
        return normalizeDirectory(directory);
    }
    return typeof project.canonical === "string" && project.canonical.length > 0 ? project.canonical : project.id;
}

function isSessionNotFound(error: unknown): boolean {
    return Boolean(error && typeof error === "object" && "_tag" in error && error._tag === "SessionNotFoundError")
        || String(error).includes("NotFoundError");
}

function injectContinuation<M extends ConversationMessage, S extends SystemText>(
    event: { system: S[]; messages: M[] },
    continuation: string,
): void {
    const containsContinuation = (part: unknown) => Boolean(
        part && typeof part === "object" && "text" in part
        && typeof part.text === "string" && part.text.includes("<memento-continuation"),
    );
    if (event.system.some(containsContinuation) || event.messages.some((message) => message.content.some(containsContinuation))) {
        return;
    }
    const part = { type: "text", text: continuation };
    const userIndex = event.messages.findIndex((message) => message.role === "user");
    if (userIndex < 0) {
        event.system = [...event.system, part as S];
        return;
    }
    const original = event.messages[userIndex];
    event.messages = [...event.messages];
    event.messages[userIndex] = cloneMessage(original, [part, ...original.content]);
}

const INJECTED_MEMORY_PATTERN = /<memento-(?:digest|continuation|parent-memory|project-primer|recall)\b/i;
const MEMENTO_SUMMARY_PATTERN = /^(?:<memento-digest\b|<conversation-checkpoint\b[\s\S]*<memento-digest\b)/;
const FORK_NOTICE_PATTERN = /^<fork-notice\b/;

function isMementoCompactionSummary(message: ConversationMessage): boolean {
    if (message.role !== "user") {
        return false;
    }
    let hasSummary = false;
    for (const value of message.content) {
        if (!value || typeof value !== "object" || !("type" in value)) {
            return false;
        }
        const part = value as { type: unknown; text?: unknown };
        if (part.type === "text" && typeof part.text === "string") {
            const text = part.text.trim();
            if (!text) {
                continue;
            }
            if (MEMENTO_SUMMARY_PATTERN.test(text)) {
                hasSummary = true;
                continue;
            }
            if (FORK_NOTICE_PATTERN.test(text)) {
                continue;
            }
            return false;
        }
        if (part.type === "file" || part.type === "image") {
            return false;
        }
        return false;
    }
    return hasSummary;
}

export function injectedMemoryText(event: { system: readonly unknown[]; messages: readonly ConversationMessage[] }): string | undefined {
    const texts: string[] = [];
    const collect = (part: unknown) => {
        if (part && typeof part === "object" && "text" in part && typeof part.text === "string" && INJECTED_MEMORY_PATTERN.test(part.text)) {
            texts.push(part.text);
        }
    };
    event.system.forEach(collect);
    event.messages.filter((message) => !isMementoCompactionSummary(message)).forEach((message) => {
        message.content.forEach(collect);
    });
    return texts.length ? texts.join("\n") : undefined;
}

export function injectedMemoryHash(event: { system: readonly unknown[]; messages: readonly ConversationMessage[] }): string | undefined {
    const text = injectedMemoryText(event);
    return text === undefined ? undefined : createHash("sha256").update(text).digest("hex");
}

export default Plugin.define({
    id: "memento",
    async setup(ctx) {
        const initialOptions = resolveOptions(ctx.options);
        if (!initialOptions.enabled) {
            return () => {};
        }
        const project = projectKey(ctx.location.project, ctx.location.directory);
        const activity = initialOptions.activityLog === false ? undefined : createActivityLog(typeof initialOptions.activityLog === "string" ? { path: initialOptions.activityLog } : {});
        const log = (message: string, error?: unknown) => {
            console.warn(`[memento] ${message}`, error ?? "");
            if (error === undefined && message.startsWith("resume compaction")) {
                return;
            }
            let errorClass: string | undefined;
            try {
                errorClass = error instanceof Error ? error.constructor.name : undefined;
            } catch {
                errorClass = undefined;
            }
            recordActivity(activity, { level: "warn", event: "error", project, message, ...(errorClass ? { detail: { errorClass } } : {}) });
        };
        const contextLoadFailures = new Set<string>();
        const loadContextWithFallback = async (sessionID: string) => {
            try {
                return await ctx.session.context({ sessionID });
            } catch (error) {
                if (!contextLoadFailures.has(sessionID)) {
                    contextLoadFailures.add(sessionID);
                    log(`Failed to load context for session ${sessionID}`, error);
                }
                return [];
            }
        };
        if (Object.keys(ctx.options).some((key) => key.startsWith("jev"))) {
            log("Jev was removed; jev options are ignored");
        }
        const options = initialOptions;
        if (ctx.options.commandSummaries !== undefined) {
            log("Command summaries were removed; the commandSummaries option is ignored");
        }
        const client = new MementoClient({ url: options.url, token: options.token, autostart: options.autostart, mementoBin: options.mementoBin, activity, project });
        const ownsSession = createSessionOwnership({
            getSession: (sessionID) => ctx.session.get({ sessionID }),
            projectID: ctx.location.project.id,
            directory: ctx.location.directory,
            log,
            onProjectDrift: (sessionID) => {
                recordActivity(activity, {
                    level: "info",
                    event: "ownership",
                    session: sessionID,
                    project,
                    detail: { outcome: "project_drift" },
                });
            },
        });
        const ingestor = createIngestor({
            client,
            storage: ctx.storage,
            loadContext: loadContextWithFallback,
            loadSession: (sessionID) => ctx.session.get({ sessionID }),
            putInstruction: (sessionID, key, value) => ctx.session.instructions.entry.put({ sessionID, key, value }),
            harness: options.harness,
            project,
            activity,
            log,
        });
        const compactionTrigger = createCompactionTrigger(Date.now);
        const switchController = createSwitchController({
            client,
            storage: ctx.storage,
            flushWithin: ingestor.flushWithin,
            flushTimeoutMs: options.hookFlushTimeoutMs,
            loadContext: loadContextWithFallback,
            postSynthetic: (input) => ctx.session.synthetic(input),
            harness: options.harness,
            project,
            activity,
            digestBudget: options.digestBudget,
            compactionMode: options.compaction,
            compactionTrigger,
            tailUserTurns: options.tailUserTurns,
            tailCharBudget: options.tailCharBudget,
            compactionTailCharBudget: options.compactionTailCharBudget,
            log,
        });
        const resumeController = createResumeController({
            options: options.resume,
            storage: ctx.storage,
            loadContext: (sessionID) => ctx.session.context({ sessionID }),
            compact: (input) => ctx.session.compact(input),
            compactionTrigger,
            now: Date.now,
            project,
            activity,
            log,
        });
        const subagentMemory = createSubagentMemoryController({
            mode: options.subagentMemory,
            agents: options.subagentMemoryAgents,
            budget: options.subagentDigestBudget,
            harness: options.harness,
            project,
            activity,
            lookup: ownsSession.lookup,
            root: ownsSession.root,
            flushWithin: ingestor.flushWithin,
            flushTimeoutMs: options.hookFlushTimeoutMs,
            client,
            storage: ctx.storage,
            log,
        });
        const projectPrimer = createProjectPrimerController({
            options: options.projectPrimer,
            harness: options.harness,
            project,
            client,
            storage: ctx.storage,
            loadSession: (sessionID) => ctx.session.get({ sessionID }),
            loadContext: (sessionID) => ctx.session.context({ sessionID }),
            activity,
            log,
        });
        const autoRecall = createAutoRecallController({
            enabled: options.autoRecall,
            harness: options.harness,
            project,
            client,
            storage: ctx.storage,
            loadContext: (sessionID) => ctx.session.context({ sessionID }),
            now: Date.now,
            activity,
            log,
        });
        const currentUserSource = async (sessionID: string) => {
            const context = await ctx.session.context({ sessionID });
            for (let index = context.length - 1; index >= 0; index -= 1) {
                const entry = context[index];
                if (entry.type === "user" && typeof entry.id === "string" && entry.id.length > 0) {
                    return entry.id;
                }
            }
            return undefined;
        };
        const tool = createMemorySearchTool({
            client,
            harness: options.harness,
            project,
            noteRecall: ingestor.noteRecall,
            currentUserSource,
        });
        const noteTool = createMemoryNoteTool({ client, harness: options.harness, project });
        const command = createContinueCommand({
            client,
            putInstruction: (sessionID, key, value) => ctx.session.instructions.entry.put({ sessionID, key, value }),
            markRegistered: ingestor.markRegistered,
            harness: options.harness,
            project,
            digestBudget: options.digestBudget,
        });
        const handoff = createHandoffCommand({
            client,
            flush: ingestor.flush,
            putInstruction: (sessionID, key, value) => ctx.session.instructions.entry.put({ sessionID, key, value }),
            harness: options.harness,
            project,
        });
        const toolRegistration = await ctx.tool.transform((editor) => {
            editor.add({
                ...tool,
                async execute(input, context) {
                    const sessionID = await ownsSession.root(context.sessionID);
                    if (!sessionID) {
                        return { content: "memory_search: memento is not enabled for this project." };
                    }
                    const ownership = await ownsSession.lookup(context.sessionID);
                    return tool.execute(input, { ...context, sessionID }, ownership?.parentID === undefined ? currentUserSource : async () => undefined);
                },
            });
            editor.add({
                ...noteTool,
                async execute(input, context) {
                    const sessionID = await ownsSession.root(context.sessionID);
                    if (!sessionID) {
                        return { content: "memory_note: memento is not enabled for this project." };
                    }
                    return noteTool.execute(input, { ...context, sessionID });
                },
            });
        });
        const commandRegistration = await ctx.command.transform((editor) => {
            for (const entry of [command, handoff]) {
                editor.add({
                    ...entry,
                    async execute(input) {
                        const ownership = await ownsSession.lookup(input.sessionID);
                        if (!ownership?.owned) {
                            throw new Error("memento is not enabled for this project");
                        }
                        if (ownership.parentID !== undefined) {
                            throw new Error(`${entry.name} is not available in subagent sessions`);
                        }
                        await entry.execute(input);
                    },
                });
            }
        });
        const ensureRegistered = async (sessionID: string) => {
            try {
                return await ingestor.ensureRegistered(sessionID);
            } catch (error) {
                log(`Failed to register session ${sessionID}`, error);
            }
        };
        const injectHints = (event: { system: SystemText[]; messages: ConversationMessage[] }) => {
            if (options.memoryHint) {
                injectMemoryHint(event);
            }
            if (options.recordHint) {
                injectRecordHint(event);
            }
        };
        const hookRegistration = await ctx.session.hook("context", async (event) => {
            if (!await ownsSession(event.sessionID)) {
                await subagentMemory.onContext(event);
                return;
            }
            await resumeController.onContext(event.sessionID);
            const continuation = await ensureRegistered(event.sessionID);
            if (continuation) {
                injectContinuation(event, continuation);
            }
            await projectPrimer.onContext(event);
            await switchController.onContext(event);
            await projectPrimer.onContext(event);
            if (continuation) {
                injectContinuation(event, continuation);
            }
            await autoRecall.onContext(event);
            const injectionHash = injectedMemoryHash(event);
            if (injectionHash) {
                ingestor.noteInjection(event.sessionID, injectionHash, injectedMemoryText(event));
            }
            injectHints(event);
        });
        let experimentalStepRegistration: { dispose(): Promise<void> } | undefined;
        try {
            experimentalStepRegistration = await ctx.session.hook("experimental.step", async (event) => {
                const owned = await ownsSession(event.sessionID);
                if (!owned) {
                    return;
                }
                try {
                    ingestor.capture(event.sessionID, await loadContextWithFallback(event.sessionID));
                } catch (error) {
                    log(`Failed to capture messages for session ${event.sessionID}`, error);
                }
                if (options.resume && event.first) {
                    try {
                        await resumeController.compactIfIdle(event.sessionID);
                    } catch (error) {
                        log(`Failed to process resume step for session ${event.sessionID}`, error);
                    }
                }
            });
        } catch (error) {
            log("Experimental step capture is unavailable", error);
        }
        const compactionRegistration = await ctx.session.hook("compaction", async (event) => {
            if (!await ownsSession(event.sessionID)) {
                await subagentMemory.onContext(event);
                return;
            }
            await switchController.onCompaction(event);
            if (event.result) {
                return;
            }
            try {
                const continuation = await ensureRegistered(event.sessionID);
                if (continuation) {
                    injectContinuation(event, continuation);
                }
                await projectPrimer.onContext(event);
                await autoRecall.injectStored(event);
                injectHints(event);
            } catch (error) {
                log(`Failed to add memento context to compaction for session ${event.sessionID}`, error);
            }
        });
        const promptRegistration = await ctx.session.hook("prompt", async (event) => {
            if (await ownsSession(event.sessionID)) {
                try {
                    await switchController.onPrompt(event.sessionID);
                } catch (error) {
                    log(`Failed to process fork notice prompt for session ${event.sessionID}`, error);
                }
            }
            try {
                if (options.resume && await ownsSession(event.sessionID)) {
                    await resumeController.compactIfIdle(event.sessionID);
                }
            } catch (error) {
                log(`Failed to process resume prompt for session ${event.sessionID}`, error);
            }
        });
        const controller = new AbortController();
        const releaseSession = async (sessionID: string, reason?: string, harness = options.harness) => {
            try {
                await subagentMemory.forget(sessionID);
                await projectPrimer.forget(sessionID);
                await autoRecall.forget(sessionID);
                await switchController.forget(sessionID);
                await resumeController.forget(sessionID);
                await ingestor.forget(sessionID);
                await client.releaseSession({ harness, project, session: sessionID, ...(reason ? { reason } : {}) });
            } catch (error) {
                log(`Failed to release session ${sessionID}`, error);
            } finally {
                for (const key of ["ingest", "registered", "fork", "claimed", "parent", "switch", "subagent", "resume", "primer", "recall"]) {
                    try {
                        await ctx.storage.remove(`memento/${key}/${sessionID}`);
                    } catch (error) {
                        log(`Failed to delete ${key} state for session ${sessionID}`, error);
                    }
                }
                ownsSession.forget(sessionID);
            }
        };
        const reconcileSessions = async () => {
            try {
                const { sessions } = await client.listSessions(options.harness, project);
                for (const session of sessions) {
                    if (controller.signal.aborted) {
                        return;
                    }
                    if (session.harness !== options.harness || session.project !== project || typeof session.session !== "string") {
                        continue;
                    }
                    let reason: string | undefined;
                    try {
                        const current = await ctx.session.get({ sessionID: session.session });
                        if (ownsSession.isOwned(current) && current.parentID !== undefined) {
                            reason = "subagent";
                        }
                    } catch (error) {
                        if (isSessionNotFound(error)) {
                            reason = "deleted";
                        }
                    }
                    if (reason && !controller.signal.aborted) {
                        await releaseSession(session.session, reason, options.harness);
                    }
                }
            } catch (error) {
                if (!controller.signal.aborted) {
                    log("Failed to reconcile sessions", error);
                }
            }
        };
        let reconciliation: Promise<void> | undefined;
        const startReconciliation = () => {
            if (!reconciliation && !controller.signal.aborted) {
                reconciliation = reconcileSessions().finally(() => { reconciliation = undefined; });
            }
        };
        const reconcileTimer = options.reconcile ? setInterval(startReconciliation, 24 * 60 * 60 * 1000) : undefined;
        if (options.reconcile) {
            startReconciliation();
        }
        const eventLoop = (async () => {
            while (!controller.signal.aborted) {
                try {
                    for await (const event of ctx.event.subscribe({
                        types: ["session.execution.succeeded", "session.step.ended", "session.model.selected", "session.deleted", "session.inbox.enqueued", "session.inbox.delivered", "session.compaction.ended", "session.moved"],
                        signal: controller.signal,
                    })) {
                        if (event.type === "session.moved") {
                            ownsSession.clear();
                            if (!await ownsSession(event.data.sessionID)) {
                                void ingestor.forget(event.data.sessionID);
                            }
                            continue;
                        }
                        if (event.type === "session.inbox.enqueued") {
                            if (await ownsSession(event.data.sessionID)) {
                                ingestor.noteQueuedInput(event.data.sessionID, event.data.inboxID, event.data.item);
                            }
                            continue;
                        }
                        if (event.type === "session.inbox.delivered") {
                            if (await ownsSession(event.data.sessionID)) {
                                ingestor.noteDeliveredInput(event.data.sessionID, event.data.inboxID, event.created);
                            }
                            continue;
                        }
                        if (event.type === "session.compaction.ended") {
                            if (await ownsSession(event.data.sessionID)) {
                                void ingestor.handleExecutionSucceeded(event.data.sessionID);
                            }
                            continue;
                        }
                        if (event.type === "session.deleted") {
                            const sessionID = event.data.sessionID;
                            await releaseSession(sessionID);
                            continue;
                        }
                        if (!await ownsSession(event.data.sessionID)) {
                            continue;
                        }
                        if (event.type === "session.execution.succeeded" || event.type === "session.step.ended") {
                            void ingestor.handleExecutionSucceeded(event.data.sessionID);
                        } else if (event.type === "session.model.selected") {
                            await ensureRegistered(event.data.sessionID);
                            await switchController.onModelSelected(event.data.sessionID, event.data.model, event.data.previous);
                        }
                    }
                    if (!controller.signal.aborted) {
                        await waitForRetry(controller.signal);
                    }
                } catch (error) {
                    if (!controller.signal.aborted) {
                        log("Event subscription failed", error);
                        await waitForRetry(controller.signal);
                    }
                }
            }
        })();
        return async () => {
            ingestor.stop();
            controller.abort();
            if (reconcileTimer !== undefined) {
                clearInterval(reconcileTimer);
            }
            const disposals = Promise.allSettled([hookRegistration.dispose(), ...(experimentalStepRegistration ? [experimentalStepRegistration.dispose()] : []), compactionRegistration.dispose(), promptRegistration.dispose(), toolRegistration.dispose(), commandRegistration.dispose()]);
            await eventLoop;
            await reconciliation;
            await ingestor.idle();
            await activity?.flush();
            const results = await disposals;
            const failure = results.find((result) => result.status === "rejected");
            if (failure?.status === "rejected") {
                throw failure.reason;
            }
        };
    },
});
