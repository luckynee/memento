import { realpathSync } from "node:fs";
import { parse, resolve } from "node:path";

type SessionInfo = { projectID: string; parentID?: string; agent?: string; location?: { directory?: string } };

export function normalizeDirectory(directory: string): string {
    let normalized: string;
    try {
        normalized = realpathSync.native(directory);
    } catch {
        normalized = resolve(directory);
    }
    const root = parse(normalized).root;
    while (normalized.length > root.length && /[/\\]$/.test(normalized)) {
        normalized = normalized.slice(0, -1);
    }
    return normalized;
}

export function createSessionOwnership(deps: {
    getSession(sessionID: string): Promise<SessionInfo>;
    projectID: string;
    directory: string;
    log(message: string, error?: unknown): void;
    onProjectDrift?(sessionID: string, sessionProjectID: string): void;
}) {
    type SessionOwnership = { owned: boolean; parentID?: string; agent?: string };
    const sessions = new Map<string, SessionOwnership>();
    const pending = new Map<string, Promise<SessionOwnership | undefined>>();
    const reportedProjectDrift = new Set<string>();

    const isOwned = (session: SessionInfo): boolean => {
        const directory = session.location?.directory;
        if (typeof directory !== "string" || directory.length === 0) {
            return session.projectID === deps.projectID && deps.projectID !== "global";
        }
        return normalizeDirectory(directory) === normalizeDirectory(deps.directory);
    };

    const lookupSession = async (sessionID: string): Promise<SessionOwnership | undefined> => {
        const cached = sessions.get(sessionID);
        if (cached !== undefined) {
            sessions.delete(sessionID);
            sessions.set(sessionID, cached);
            return cached;
        }
        const existing = pending.get(sessionID);
        if (existing) {
            return existing;
        }
        const lookup = Promise.resolve().then(async () => {
            try {
                const session = await deps.getSession(sessionID);
                if (typeof session.projectID !== "string" || !session.projectID) {
                    throw new Error("Session project ID is missing");
                }
                if (session.parentID !== undefined && (typeof session.parentID !== "string" || !session.parentID)) {
                    throw new Error("Session parent ID is invalid");
                }
                const ownership = {
                    owned: isOwned(session),
                    parentID: session.parentID,
                    ...(typeof session.agent === "string" ? { agent: session.agent } : {}),
                };
                if (
                    ownership.owned
                    && typeof session.location?.directory === "string"
                    && session.location.directory.length > 0
                    && session.projectID !== deps.projectID
                    && !reportedProjectDrift.has(sessionID)
                ) {
                    reportedProjectDrift.add(sessionID);
                    if (reportedProjectDrift.size > 256) {
                        const oldestSession = reportedProjectDrift.values().next().value;
                        if (oldestSession !== undefined) {
                            reportedProjectDrift.delete(oldestSession);
                        }
                    }
                    deps.onProjectDrift?.(sessionID, session.projectID);
                }
                if (pending.get(sessionID) === lookup) {
                    sessions.delete(sessionID);
                    sessions.set(sessionID, ownership);
                    if (sessions.size > 64) {
                        const oldestSession = sessions.keys().next().value;
                        if (oldestSession !== undefined) {
                            sessions.delete(oldestSession);
                        }
                    }
                }
                return ownership;
            } catch (error) {
                deps.log(`Failed to determine project for session ${sessionID}`, error);
                return undefined;
            }
        });
        pending.set(sessionID, lookup);
        try {
            return await lookup;
        } finally {
            if (pending.get(sessionID) === lookup) {
                pending.delete(sessionID);
            }
        }
    };

    const ownsSession = async (sessionID: string): Promise<boolean> => {
        const ownership = await lookupSession(sessionID);
        return ownership?.owned === true && ownership.parentID === undefined;
    };

    ownsSession.lookup = lookupSession;
    ownsSession.isOwned = isOwned;
    ownsSession.root = async (sessionID: string): Promise<string | undefined> => {
        const visited = new Set<string>();
        let current = sessionID;
        while (visited.size < 64 && !visited.has(current)) {
            visited.add(current);
            const ownership = await lookupSession(current);
            if (!ownership?.owned) {
                return undefined;
            }
            if (ownership.parentID === undefined) {
                return current;
            }
            current = ownership.parentID;
        }
        return undefined;
    };
    ownsSession.forget = (sessionID: string): void => {
        sessions.delete(sessionID);
        pending.delete(sessionID);
    };
    ownsSession.clear = (): void => {
        sessions.clear();
        pending.clear();
        reportedProjectDrift.clear();
    };

    return ownsSession;
}
