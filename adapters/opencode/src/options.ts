export type SubagentMemoryMode = "off" | "digest" | "filtered";
export type CommandSummaryModel = { providerID: string; id: string; variant?: string };
export type CommandSummariesOption = { model: CommandSummaryModel; backfill: boolean };

export const DEFAULT_COMPACTION_TAIL_CHAR_BUDGET = 24000;
export const MIN_COMPACTION_TAIL_CHAR_BUDGET = 512;
export const DEFAULT_HOOK_FLUSH_TIMEOUT_MS = 10000;

function isSubagentMemoryMode(value: unknown): value is SubagentMemoryMode {
    return value === "off" || value === "digest" || value === "filtered";
}

function commandSummariesOption(value: unknown): CommandSummariesOption | undefined {
    const input = value && typeof value === "object" ? value as Record<string, unknown> : {};
    const parts = typeof input.model === "string" ? /^([^/#\s]+)\/([^#\s]*[^/#\s])(?:#([^#\s]+))?$/.exec(input.model.trim()) : null;
    if (!parts) {
        return undefined;
    }
    const [, providerID, id, variant] = parts;
    return { model: { providerID, id, ...(variant ? { variant } : {}) }, backfill: input.backfill === true };
}

export function resolveOptions(raw: Record<string, unknown>) {
    const resumeInput = raw.resume === true ? {} : raw.resume && typeof raw.resume === "object" && !Array.isArray(raw.resume)
        ? raw.resume as Record<string, unknown> : undefined;
    const positiveNumber = (value: unknown, fallback: number) =>
        typeof value === "number" && Number.isFinite(value) && value > 0 ? value : fallback;
    const resume = resumeInput ? {
        idleMinutes: positiveNumber(resumeInput.idleMinutes, 60),
        minContextTokens: positiveNumber(resumeInput.minContextTokens, 100000),
    } : undefined;
    const primerInput = raw.projectPrimer === true ? {} : raw.projectPrimer && typeof raw.projectPrimer === "object" && !Array.isArray(raw.projectPrimer)
        ? raw.projectPrimer as Record<string, unknown> : undefined;
    const projectPrimer = primerInput ? {
        ...(typeof primerInput.budget === "number" && Number.isSafeInteger(primerInput.budget) && primerInput.budget > 0
            ? { budget: primerInput.budget } : {}),
        ...(typeof primerInput.maxAgeHours === "number" && Number.isFinite(primerInput.maxAgeHours) && primerInput.maxAgeHours > 0
            ? { maxAgeHours: primerInput.maxAgeHours } : {}),
    } : undefined;
    const url = typeof raw.url === "string" && raw.url.trim()
        ? raw.url
        : typeof process.env.MEMENTO_URL === "string" && process.env.MEMENTO_URL.trim()
            ? process.env.MEMENTO_URL
            : "http://127.0.0.1:7377";
    const token = raw.token === undefined ? process.env.MEMENTO_TOKEN : typeof raw.token === "string" && raw.token ? raw.token : undefined;
    const tailUserTurns = typeof raw.tailUserTurns === "number" && Number.isInteger(raw.tailUserTurns) && raw.tailUserTurns >= 1
        ? raw.tailUserTurns : 3;
    const digestBudget = typeof raw.digestBudget === "number" && Number.isSafeInteger(raw.digestBudget) && raw.digestBudget > 0
        ? raw.digestBudget : undefined;
    const subagentDigestBudget = typeof raw.subagentDigestBudget === "number" && Number.isSafeInteger(raw.subagentDigestBudget) && raw.subagentDigestBudget > 0
        ? raw.subagentDigestBudget : undefined;
    const tailCharBudget = typeof raw.tailCharBudget === "number" && Number.isInteger(raw.tailCharBudget) && raw.tailCharBudget > 0
        ? raw.tailCharBudget : 40000;
    const compactionTailCharBudget = typeof raw.compactionTailCharBudget === "number" && Number.isInteger(raw.compactionTailCharBudget) && raw.compactionTailCharBudget >= MIN_COMPACTION_TAIL_CHAR_BUDGET
        ? raw.compactionTailCharBudget : DEFAULT_COMPACTION_TAIL_CHAR_BUDGET;
    const hookFlushTimeoutMs = typeof raw.hookFlushTimeoutMs === "number" && Number.isSafeInteger(raw.hookFlushTimeoutMs) && raw.hookFlushTimeoutMs > 0
        ? raw.hookFlushTimeoutMs : DEFAULT_HOOK_FLUSH_TIMEOUT_MS;
    const subagentMemoryAgents: Record<string, SubagentMemoryMode> = Object.fromEntries(
        raw.subagentMemoryAgents && typeof raw.subagentMemoryAgents === "object" && !Array.isArray(raw.subagentMemoryAgents)
            ? Object.entries(raw.subagentMemoryAgents).filter((entry): entry is [string, SubagentMemoryMode] => isSubagentMemoryMode(entry[1]))
            : [],
    );
    return {
        url,
        token,
        autostart: raw.autostart === true,
        mementoBin: typeof raw.mementoBin === "string" ? raw.mementoBin : undefined,
        tailUserTurns,
        tailCharBudget,
        compactionTailCharBudget,
        hookFlushTimeoutMs,
        digestBudget,
        compaction: raw.compaction === "memento" ? "memento" as const : "native" as const,
        resume,
        projectPrimer,
        commandSummaries: commandSummariesOption(raw.commandSummaries),
        memoryHint: raw.memoryHint === true,
        recordHint: raw.recordHint !== false,
        subagentMemory: isSubagentMemoryMode(raw.subagentMemory) ? raw.subagentMemory : "digest" as const,
        subagentMemoryAgents,
        subagentDigestBudget,
        enabled: typeof raw.enabled === "boolean" ? raw.enabled : true,
        activityLog: raw.activityLog === false ? false : typeof raw.activityLog === "string" && raw.activityLog.trim() ? raw.activityLog : true,
        reconcile: typeof raw.reconcile === "boolean" ? raw.reconcile : true,
        harness: typeof raw.harness === "string" && raw.harness.trim() ? raw.harness : "opencode",
    };
}
