import { spawn } from "node:child_process";
import { isAbsolute } from "node:path";
import { recordActivity, type ActivitySink } from "./activity-log";

export type IngestItem = {
    source_id: string;
    ts: string;
    role: "user" | "assistant" | "tool";
    text: string;
    kind_hint: string | null;
    tool: { name: string; input: unknown; output: string | null; ok: boolean } | null;
    injected?: boolean;
    recalled?: boolean;
    key?: string;
    reasoning?: boolean;
};

export const INGEST_ITEM_REQUIRED_KEYS = ["source_id", "ts", "role", "text", "kind_hint", "tool"] as const;
export const INGEST_ITEM_OPTIONAL_KEYS = ["injected", "recalled", "key", "reasoning"] as const;
export const INGEST_ITEM_TOOL_REQUIRED_KEYS = ["name", "input", "output", "ok"] as const;

export type RecallReference = {
    source_ids: string[];
    text: string;
};

export const RECALL_REFERENCE_REQUIRED_KEYS = ["source_ids", "text"] as const;
export const RECALL_REFERENCE_OPTIONAL_KEYS = [] as const;
export const INGEST_REQUEST_REQUIRED_KEYS = ["harness", "project", "session", "items"] as const;
export const INGEST_REQUEST_OPTIONAL_KEYS = ["recall"] as const;
export type IngestRequest = SessionIdentity & { items: IngestItem[]; recall?: RecallReference[] };
export type IngestWithRecall = IngestRequest;

export type KeyedNoteReport = {
    key: string;
    replaced: number;
    replaced_preview?: string;
    similar?: string[];
    possible_previous?: { key: string; preview: string };
};

export const KEYED_NOTE_REPORT_REQUIRED_KEYS = ["key", "replaced"] as const;
export const KEYED_NOTE_REPORT_OPTIONAL_KEYS = ["replaced_preview", "similar", "possible_previous"] as const;
export type IngestResponse = { segments: number; skipped: number; duplicates?: number; keys?: KeyedNoteReport[] };
export const INGEST_RESPONSE_REQUIRED_KEYS = ["segments", "skipped"] as const;
export const INGEST_RESPONSE_OPTIONAL_KEYS = ["duplicates", "keys"] as const;
export type SessionIdentity = {
    harness: string;
    project: string;
    session: string;
};
export const SESSION_IDENTITY_REQUIRED_KEYS = ["harness", "project", "session"] as const;

export type SessionRecord = SessionIdentity & {
    moved?: boolean;
    parent?: string | null;
    parent_harness?: string | null;
    parent_cutoff?: string | null;
    require_parent?: boolean | null;
    retention?: string;
    title?: string | null;
    created?: string | null;
    last_active_at?: string | null;
    deleted_at?: string | null;
    deleted_reason?: string | null;
    collected_at?: string | null;
};
export const SESSION_RECORD_OPTIONAL_KEYS = ["moved", "parent", "parent_harness", "parent_cutoff", "retention", "title", "created", "last_active_at", "deleted_at", "deleted_reason", "collected_at"] as const;
export const SESSION_RECORD_REQUIRED_KEYS = ["harness", "project", "session"] as const;
export type ProjectPrimerResponse = {
    primer: ProjectPrimer | null;
};

export const PROJECT_PRIMER_RESPONSE_REQUIRED_KEYS = ["primer"] as const;
export type ProjectPrimer = SessionIdentity & {
    last_active_at: string;
    text: string;
    segments: number;
};
export const PROJECT_PRIMER_REQUIRED_KEYS = ["harness", "project", "session", "last_active_at", "text", "segments"] as const;
export type LineageResponse = {
    lineage: { harness: string; session: string }[];
};

export const LINEAGE_RESPONSE_REQUIRED_KEYS = ["lineage"] as const;

export type ClaimResponse = {
    claimed: boolean;
    parent_harness?: string;
    parent?: string;
    digest?: string;
};
export type SessionKey = { harness: string; session: string };
export const SESSION_KEY_REQUIRED_KEYS = ["harness", "session"] as const;
export const SESSION_KEY_OPTIONAL_KEYS = [] as const;

export const CLAIM_RESPONSE_REQUIRED_KEYS = ["claimed"] as const;
export const CLAIM_RESPONSE_OPTIONAL_KEYS = ["parent_harness", "parent", "digest"] as const;

export type ClaimRequest = { project: string; harness: string; session: string };
export const CLAIM_REQUEST_REQUIRED_KEYS = ["project", "harness", "session"] as const;

export type ReleaseRequest = SessionIdentity & { reason?: string };
export type ReleaseResponse = { released: boolean; removed: SessionKey[] };
export type SweepRequest = { project?: string; dry_run: boolean };
export type SweepResponse = { stale: SessionKey[]; removed: SessionKey[] };
export type DigestResponse = { text: string; segments: number };
export const DIGEST_RESPONSE_REQUIRED_KEYS = ["text", "segments"] as const;
export type ForgetRequest = { harness: string; project?: string; session?: string; scope: "session" | "lineage" | "project"; dry_run?: boolean };
export type ForgetResponse = { deleted: number; would_delete: number; sessions: SessionKey[] };
export type StatsResponse = { by_kind: Record<string, number> };
export const STATS_RESPONSE_REQUIRED_KEYS = ["by_kind"] as const;
export const FORGET_REQUEST_REQUIRED_KEYS = ["harness", "scope"] as const;
export const FORGET_REQUEST_OPTIONAL_KEYS = ["project", "session", "dry_run"] as const;
export const FORGET_RESPONSE_REQUIRED_KEYS = ["deleted", "would_delete", "sessions"] as const;

export type SearchScope = "session" | "lineage" | "project" | "global";

export type SearchHit = {
    id: string;
    score: number;
    kind: string;
    text: string;
    harness?: string;
    session: string;
    ts: string;
    path?: string;
    key?: string;
    superseded?: boolean;
    explain?: HitExplanation;
};
export type HitExplanation = {
    fused_score: number;
    normalized_fused_score: number;
    question_factor: number;
    absence_factor: number;
    prose_command_factor: number;
    recency: number;
    identifier_bonus: number;
    final_score: number;
    recalled_demoted: boolean;
    keyed_group: boolean;
    narration_dropped: number;
    duplicates_removed: number;
};
export const SEARCH_HIT_REQUIRED_KEYS = ["id", "score", "kind", "text", "harness", "session", "ts"] as const;
export const SEARCH_HIT_OPTIONAL_KEYS = ["path", "key", "superseded", "explain"] as const;
export type SearchRequest = SessionIdentity & {
    query: string;
    scope?: SearchScope;
    k?: number;
    kinds?: string[];
    exclude_sources?: string[];
    explain?: boolean;
};
export type SearchResponse = { hits: SearchHit[] };
export type RecallRequest = SessionIdentity & {
    message: string;
    visible_since?: string;
    exclude_ids?: string[];
    fallback?: boolean;
};
export type RecallResponse = { recall: { text: string; ids: string[] } | null; confidence: number; fallback?: boolean };
export const RECALL_REQUEST_REQUIRED_KEYS = ["harness", "project", "session", "message"] as const;
export const RECALL_REQUEST_OPTIONAL_KEYS = ["visible_since", "exclude_ids", "fallback"] as const;
export const RECALL_RESPONSE_REQUIRED_KEYS = ["recall", "confidence"] as const;
export const RECALL_RESPONSE_OPTIONAL_KEYS = ["fallback"] as const;
export const SEARCH_REQUEST_REQUIRED_KEYS = ["harness", "project", "session", "query"] as const;
export const SEARCH_REQUEST_OPTIONAL_KEYS = ["scope", "k", "kinds", "exclude_sources", "explain"] as const;
export const SEARCH_RESPONSE_REQUIRED_KEYS = ["hits"] as const;
export const RELEASE_REQUEST_REQUIRED_KEYS = ["harness", "project", "session"] as const;
export const RELEASE_REQUEST_OPTIONAL_KEYS = ["reason"] as const;
export const SWEEP_REQUEST_REQUIRED_KEYS = ["dry_run"] as const;
export const SWEEP_REQUEST_OPTIONAL_KEYS = ["project", "dry_run"] as const;
export const SWEEP_RESPONSE_REQUIRED_KEYS = ["stale", "removed"] as const;
export const RELEASE_RESPONSE_REQUIRED_KEYS = ["released", "removed"] as const;

export class MementoError extends Error {
    startup?: Promise<boolean>;

    constructor(message: string, public code: string, public status?: number, public connectionFailure = false) {
        super(message);
        this.name = "MementoError";
    }
}

function isConnectionFailure(error: unknown): boolean {
    const codes = new Set(["ECONNREFUSED", "EHOSTUNREACH", "ENETUNREACH", "EADDRNOTAVAIL", "ECONNRESET"]);
    let current = error;
    for (let depth = 0; depth < 4 && current && typeof current === "object"; depth++) {
        if ("code" in current && typeof current.code === "string" && codes.has(current.code)) {
            return true;
        }
        current = "cause" in current ? current.cause : undefined;
    }
    return false;
}

export const INGEST_TIMEOUT_MS = 60000;

export class MementoClient {
    private readonly url: string;
    private readonly token?: string;
    private readonly timeoutMs: number;
    private readonly fetcher: typeof fetch;
    private readonly mementoBin?: string;
    private readonly activity?: ActivitySink;
    private readonly project?: string;
    private readonly startDaemon: (binary: string, url: string) => void;
    private readonly startupWaitMs: number;
    private readonly startupPollMs: number;
    private readonly startupCooldownMs: number;
    private startup?: Promise<boolean>;
    private startupRetryAt = 0;

    constructor(options: {
        url?: string;
        token?: string;
        timeoutMs?: number;
        fetch?: typeof fetch;
        autostart?: boolean;
        mementoBin?: string;
        activity?: ActivitySink;
        project?: string;
        startDaemon?: (binary: string, url: string) => void;
        startupWaitMs?: number;
        startupPollMs?: number;
        startupCooldownMs?: number;
    } = {}) {
        this.url = (options.url ?? "http://127.0.0.1:7377").replace(/\/+$/, "");
        this.token = options.token;
        this.timeoutMs = options.timeoutMs ?? 10000;
        this.fetcher = options.fetch ?? fetch;
        this.mementoBin = options.autostart && options.mementoBin && isAbsolute(options.mementoBin) ? options.mementoBin : undefined;
        this.activity = options.activity;
        this.project = options.project;
        this.startDaemon = options.startDaemon ?? ((binary, url) => {
            const child = spawn(binary, ["daemon", "ensure", "--url", url], { detached: true, stdio: "ignore" });
            child.on("error", () => {});
            child.unref();
        });
        this.startupWaitMs = options.startupWaitMs ?? 15000;
        this.startupPollMs = options.startupPollMs ?? 250;
        this.startupCooldownMs = options.startupCooldownMs ?? 60000;
    }

    private async requestOnce<T>(path: string, method: string, body?: unknown, signal?: AbortSignal, timeoutMs = this.timeoutMs): Promise<T> {
        const timeout = AbortSignal.timeout(timeoutMs);
        const combined = signal ? AbortSignal.any([timeout, signal]) : timeout;
        const headers: Record<string, string> = { "Content-Type": "application/json" };
        if (this.token) {
            headers.Authorization = `Bearer ${this.token}`;
        }
        try {
            const response = await this.fetcher(`${this.url}${path}`, {
                method,
                headers,
                body: body === undefined ? undefined : JSON.stringify(body),
                signal: combined,
            });
            if (!response.ok) {
                let error: unknown;
                try {
                    error = await response.json();
                } catch {
                    error = undefined;
                }
                const detail = error && typeof error === "object" && "error" in error
                    ? error.error
                    : undefined;
                if (detail && typeof detail === "object" && "code" in detail && "message" in detail
                    && typeof detail.code === "string" && typeof detail.message === "string") {
                    throw new MementoError(detail.message, detail.code, response.status);
                }
                throw new MementoError(`HTTP ${response.status}`, `http_${response.status}`, response.status);
            }
            return await response.json() as T;
        } catch (error) {
            if (error instanceof MementoError) {
                throw error;
            }
            const message = error instanceof Error ? error.message : String(error);
            if (combined.aborted) {
                throw new MementoError(message, "timeout");
            }
            throw new MementoError(message, "unavailable", undefined, isConnectionFailure(error));
        }
    }

    private ensureStarted(): Promise<boolean> {
        if (this.startup) {
            return this.startup;
        }
        if (!this.mementoBin || Date.now() < this.startupRetryAt) {
            return Promise.resolve(false);
        }
        const binary = this.mementoBin;
        recordActivity(this.activity, { level: "info", event: "autostart", project: this.project, detail: { outcome: "attempt" } });
        const startup = (async () => {
            try {
                this.startDaemon(binary, this.url);
                const deadline = Date.now() + this.startupWaitMs;
                while (Date.now() < deadline) {
                    try {
                        const health = await this.requestOnce<{ ok: boolean }>("/health", "GET", undefined, AbortSignal.timeout(Math.max(1, deadline - Date.now())));
                        if (health.ok) {
                            return true;
                        }
                    } catch {}
                    const remaining = deadline - Date.now();
                    if (remaining > 0) {
                        await new Promise<void>((resolve) => setTimeout(resolve, Math.min(this.startupPollMs, remaining)));
                    }
                }
            } catch {
                return false;
            }
            return false;
        })().then((success) => {
            if (!success) {
                this.startupRetryAt = Date.now() + this.startupCooldownMs;
            }
            recordActivity(this.activity, { level: success ? "info" : "warn", event: "autostart", project: this.project, detail: { outcome: success ? "ready" : "failed" } });
            return success;
        }).finally(() => {
            if (this.startup === startup) {
                this.startup = undefined;
            }
        });
        this.startup = startup;
        return startup;
    }

    private async request<T>(path: string, method: string, body?: unknown, signal?: AbortSignal, waitForStartup = true, timeoutMs?: number): Promise<T> {
        try {
            return await this.requestOnce<T>(path, method, body, signal, timeoutMs);
        } catch (error) {
            if (!(error instanceof MementoError) || !error.connectionFailure || signal?.aborted || !this.mementoBin) {
                throw error;
            }
            const startup = this.ensureStarted();
            if (!waitForStartup) {
                error.startup = startup;
                throw error;
            }
            const ready = signal
                ? await new Promise<boolean>((resolve) => {
                    const abort = () => {
                        signal.removeEventListener("abort", abort);
                        resolve(false);
                    };
                    signal.addEventListener("abort", abort, { once: true });
                    if (signal.aborted) {
                        abort();
                    }
                    void startup.then((result) => {
                        signal.removeEventListener("abort", abort);
                        resolve(result);
                    });
                })
                : await startup;
            if (!ready || signal?.aborted) {
                throw error;
            }
            return this.requestOnce<T>(path, method, body, signal, timeoutMs);
        }
    }

    health(): Promise<{ ok: boolean; qdrant: boolean }> {
        return this.request("/health", "GET");
    }

    putSession(payload: SessionRecord, waitForStartup = true): Promise<unknown> {
        return this.request("/v1/sessions", "PUT", payload, undefined, waitForStartup);
    }

    listSessions(harness: string | undefined, project: string, signal?: AbortSignal): Promise<{ sessions: SessionRecord[] }> {
        const query = new URLSearchParams();
        if (harness !== undefined) {
            query.set("harness", harness);
        }
        query.set("project", project);
        return this.request(`/v1/sessions?${query}`, "GET", undefined, signal);
    }

    stats(identity: SessionIdentity, signal?: AbortSignal): Promise<StatsResponse> {
        const query = new URLSearchParams(identity);
        return this.request(`/v1/stats?${query}`, "GET", undefined, signal);
    }

    projectPrimer(payload: SessionIdentity & { budget?: number; maxAgeHours?: number }, signal?: AbortSignal): Promise<ProjectPrimerResponse> {
        const query = new URLSearchParams({
            harness: payload.harness,
            project: payload.project,
            session: payload.session,
        });
        if (payload.budget !== undefined) {
            query.set("budget", String(payload.budget));
        }
        if (payload.maxAgeHours !== undefined) {
            query.set("max_age_hours", String(payload.maxAgeHours));
        }
        return this.request(`/v1/project-primer?${query}`, "GET", undefined, signal);
    }

    releaseSession(payload: ReleaseRequest): Promise<ReleaseResponse> {
        return this.request("/v1/sessions/release", "POST", payload);
    }

    claimContinuation(payload: ClaimRequest, waitForStartup = true): Promise<ClaimResponse> {
        return this.request("/v1/continuations/claim", "POST", payload, undefined, waitForStartup);
    }

    putContinuation(payload: { project: string; parent_harness: string; parent_session: string; target_harness?: string }): Promise<unknown> {
        return this.request("/v1/continuations", "PUT", payload);
    }

    lineage(harness: string, session: string): Promise<LineageResponse> {
        return this.request(`/v1/sessions/${encodeURIComponent(harness)}/${encodeURIComponent(session)}/lineage`, "GET");
    }

    ingest(payload: IngestRequest, waitForStartup = true): Promise<IngestResponse> {
        return this.request("/v1/ingest", "POST", payload, undefined, waitForStartup, Math.max(this.timeoutMs, INGEST_TIMEOUT_MS));
    }

    search(payload: SearchRequest, signal?: AbortSignal): Promise<SearchResponse> {
        return this.request("/v1/search", "POST", payload, signal);
    }

    recall(payload: RecallRequest, signal?: AbortSignal): Promise<RecallResponse> {
        return this.request("/v1/recall", "POST", payload, signal);
    }

    digest(payload: SessionIdentity & { budget?: number; profile?: "default" | "subagent" }, signal?: AbortSignal): Promise<DigestResponse> {
        const query = new URLSearchParams({
            harness: payload.harness,
            project: payload.project,
            session: payload.session,
        });
        if (payload.budget !== undefined) {
            query.set("budget", String(payload.budget));
        }
        if (payload.profile !== undefined) {
            query.set("profile", payload.profile);
        }
        return this.request(`/v1/digest?${query}`, "GET", undefined, signal);
    }
}
