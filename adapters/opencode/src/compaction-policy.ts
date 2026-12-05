import { buildDigestText, carriedSummaryTurns, isMementoSummaryMessage, isUserTurn, renderCurrentTurn, renderRecentTail, sameModel, type ConversationMessage, type ModelRef } from "./switch";

export type CompactionMode = "native" | "memento";
export type CompactionTriggerName = "resume" | "switch" | "opencode";

export function chooseCompactionPolicy(input: {
    mode?: CompactionMode;
    requestedByResume: boolean;
    currentModel: ModelRef;
    previousModel?: ModelRef;
}): { sameModel: boolean; trigger: CompactionTriggerName; useMemento: boolean } {
    const matchesPreviousModel = !input.previousModel || sameModel(input.currentModel, input.previousModel);
    return {
        sameModel: matchesPreviousModel,
        trigger: input.requestedByResume ? "resume" : matchesPreviousModel ? "opencode" : "switch",
        useMemento: !matchesPreviousModel || input.mode === "memento",
    };
}

export function planCompactionSummary(input: {
    digest: string;
    messages: ReadonlyArray<ConversationMessage>;
    syntheticIDs: ReadonlySet<string>;
    sameModel: boolean;
    tailUserTurns: number;
    tailCharBudget: number;
}): string {
    let lastUserIndex = input.messages.length;
    for (let index = input.messages.length - 1; index >= 0; index--) {
        if (isUserTurn(input.messages[index], input.syntheticIDs)) {
            lastUserIndex = index;
            break;
        }
    }
    const carried = input.sameModel && lastUserIndex < input.messages.length && isMementoSummaryMessage(input.messages[lastUserIndex])
        ? carriedSummaryTurns(input.messages[lastUserIndex])
        : undefined;
    if (carried) {
        const currentTurn = renderCurrentTurn(input.messages.slice(lastUserIndex + 1), input.tailCharBudget, input.syntheticIDs, carried.currentTurnBody);
        return [buildDigestText(input.digest), carried.recentTurns ?? "", currentTurn].filter(Boolean).join("\n\n");
    }
    const tail = input.sameModel ? renderRecentTail(input.messages.slice(0, lastUserIndex), {
        tailUserTurns: input.tailUserTurns,
        tailCharBudget: input.tailCharBudget,
        syntheticIDs: input.syntheticIDs,
    }) : "";
    const currentTurn = input.sameModel ? renderCurrentTurn(input.messages.slice(lastUserIndex), input.tailCharBudget, input.syntheticIDs) : "";
    return [buildDigestText(input.digest), tail, currentTurn].filter(Boolean).join("\n\n");
}

export function shouldCompactOnResume(input: {
    now: number;
    lastRequestAt?: number;
    idleMinutes: number;
    estimatedTokens: number;
    minContextTokens: number;
}): boolean {
    return typeof input.lastRequestAt === "number" && Number.isFinite(input.lastRequestAt)
        && input.now - input.lastRequestAt > input.idleMinutes * 60000
        && input.estimatedTokens >= input.minContextTokens;
}
