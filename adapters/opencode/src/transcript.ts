import type { IngestItem } from "./client";

export type { IngestItem } from "./client";

type RecordValue = Record<string, unknown>;

const MAX_SUBAGENT_REPORT_CHARS = 8000;
const BACKGROUND_RESULT_PATTERN = /^<background-result\b[^>]*>\s*([\s\S]*?)\s*<\/background-result>\s*$/;

function record(value: unknown): RecordValue | undefined {
    return value !== null && typeof value === "object" && !Array.isArray(value)
        ? value as RecordValue
        : undefined;
}

function timestamp(value: unknown): string | undefined {
    if (typeof value !== "number" || !Number.isFinite(value)) {
        return undefined;
    }
    const date = new Date(value);
    return Number.isNaN(date.getTime()) ? undefined : date.toISOString();
}

function renderContent(value: unknown): string {
    if (!Array.isArray(value)) {
        return "";
    }
    return value.flatMap((entry: unknown) => {
        const part = record(entry);
        if (part?.type === "text" && typeof part.text === "string") {
            return [part.text];
        }
        if (part?.type === "file" && typeof part.uri === "string") {
            return [`[file ${typeof part.name === "string" ? part.name : part.uri}]`];
        }
        return [];
    }).join("\n");
}

function shellBackgroundResult(text: string, description: unknown): { command: string; output: string } | undefined {
    const closingTagIndex = text.lastIndexOf("</background-result>");
    if (!text.startsWith('<background-result kind="shell"') || closingTagIndex < 0) {
        return undefined;
    }
    const prefix = '<background-result kind="shell"';
    const descriptionText = typeof description === "string" ? description : "";
    const descriptions = descriptionText.trim()
        ? [descriptionText, descriptionText.trim()]
        : [];
    for (const command of descriptions) {
        const suffix = `command="${command}">`;
        const headerEnd = text.indexOf(suffix, prefix.length);
        const descriptionStart = headerEnd < 0 ? -1 : text.lastIndexOf(' command="', headerEnd);
        if (descriptionStart >= prefix.length && headerEnd < closingTagIndex) {
            return {
                command: descriptionText.trim(),
                output: text.slice(headerEnd + suffix.length, closingTagIndex).trim(),
            };
        }
    }
    const fallback = text.match(/^<background-result kind="shell"[\s\S]*?command="([\s\S]*?)">\n/);
    if (!fallback || fallback.index === undefined) {
        return undefined;
    }
    return {
        command: fallback[1].replace(/&quot;|&amp;|&lt;|&gt;|&#39;/g, (entity) => ({
            "&quot;": '"',
            "&amp;": "&",
            "&lt;": "<",
            "&gt;": ">",
            "&#39;": "'",
        })[entity] ?? entity),
        output: text.slice(fallback.index + fallback[0].length, closingTagIndex).trim(),
    };
}

export function mapMessage(value: unknown): IngestItem[] {
    const message = record(value);
    if (!message || typeof message.id !== "string") {
        return [];
    }
    const messageTimestamp = timestamp(record(message.time)?.created);
    if (!messageTimestamp) {
        return [];
    }
    const metadata = record(message.metadata);
    if (message.type === "synthetic" && metadata?.source === "shell") {
        const text = typeof message.text === "string" ? message.text : "";
        const result = shellBackgroundResult(text, message.description);
        if (!result) {
            return [];
        }
        const { command, output } = result;
        if (!output && !command) {
            return [];
        }
        const state = typeof metadata.state === "string" ? metadata.state : "";
        const exit = metadata.exit;
        const ok = state === "completed" && (exit === undefined || exit === 0);
        return [{
            source_id: message.id,
            ts: messageTimestamp,
            role: "tool",
            text: "",
            kind_hint: null,
            tool: { name: "shell", input: { command }, output, ok },
        }];
    }
    if (message.type === "synthetic" && metadata?.source === "subagent") {
        const text = typeof message.text === "string" ? message.text : "";
        const report = text.match(BACKGROUND_RESULT_PATTERN)?.[1]?.trim() ?? "";
        if (!report) {
            return [];
        }
        const description = typeof message.description === "string" ? message.description.trim() : "";
        const state = typeof metadata.state === "string" ? metadata.state.trim() : "";
        const label = [description, state].filter(Boolean).join(", ");
        const prefix = `Subagent result${label ? ` (${label})` : ""}:\n`;
        const marker = `...[truncated ${report.length - MAX_SUBAGENT_REPORT_CHARS} chars]`;
        const available = Math.max(0, MAX_SUBAGENT_REPORT_CHARS - prefix.length - marker.length);
        const capped = report.length + prefix.length > MAX_SUBAGENT_REPORT_CHARS
            ? `${report.slice(0, available)}${marker}`
            : report;
        return [{
            source_id: message.id,
            ts: messageTimestamp,
            role: "assistant",
            text: `${prefix}${capped}`,
            kind_hint: null,
            tool: null,
        }];
    }
    if (message.type === "user") {
        if (typeof message.text !== "string" || !message.text.trim()) {
            return [];
        }
        return [{ source_id: message.id, ts: messageTimestamp, role: "user", text: message.text, kind_hint: null, tool: null }];
    }
    if (message.type !== "assistant" || !Array.isArray(message.content)) {
        return [];
    }
    const items: IngestItem[] = [];
    message.content.forEach((value: unknown, index: number) => {
        const part = record(value);
        if (part?.type === "text" && typeof part.text === "string" && part.text.trim()) {
            items.push({
                source_id: `${message.id}:text:${index}`,
                ts: messageTimestamp,
                role: "assistant",
                text: part.text,
                kind_hint: null,
                tool: null,
            });
        }
        if (part?.type === "reasoning" && typeof part.text === "string" && part.text.trim()) {
            items.push({
                source_id: `${message.id}:reasoning:${index}`,
                ts: messageTimestamp,
                role: "assistant",
                text: part.text.trim(),
                kind_hint: null,
                tool: null,
                reasoning: true,
            });
        }
        if (part?.type !== "tool" || typeof part.id !== "string" || typeof part.name !== "string") {
            return;
        }
        const state = record(part.state);
        if (!state || (state.status !== "completed" && state.status !== "error")) {
            return;
        }
        const content = renderContent(state.content);
        const error = record(state.error);
        const errorMessage = typeof error?.message === "string" ? error.message : "";
        const output = state.status === "error" ? [errorMessage, content].filter(Boolean).join("\n") : content;
        items.push({
            source_id: `${message.id}:tool:${part.id}`,
            ts: timestamp(record(part.time)?.created) ?? messageTimestamp,
            role: "tool",
            text: "",
            kind_hint: null,
            tool: { name: part.name, input: state.input, output, ok: state.status === "completed" },
        });
    });
    return items;
}

export function selectNewMessages(messages: unknown[], lastIngestedId?: string): { messages: unknown[]; nextCursor?: string } {
    const cursorIndex = lastIngestedId === undefined ? -1 : messages.findIndex((message) => record(message)?.id === lastIngestedId);
    let nextCursor: string | undefined;
    for (const message of messages) {
        const id = record(message)?.id;
        if (typeof id === "string") {
            nextCursor = id;
        }
    }
    const start = cursorIndex < 0 ? 0 : cursorIndex + (record(messages[cursorIndex])?.type === "assistant" ? 0 : 1);
    return { messages: start === 0 ? messages : messages.slice(start), nextCursor };
}
