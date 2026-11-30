const RESUME_MARKER_TTL_MS = 60000;

export function createCompactionTrigger(now: () => number) {
    const markers = new Map<string, { markedAt: number }>();

    return {
        mark(sessionID: string) {
            const marker = { markedAt: now() };
            markers.set(sessionID, marker);
            return () => {
                if (markers.get(sessionID) === marker) {
                    markers.delete(sessionID);
                }
            };
        },
        consume(sessionID: string): boolean {
            const marker = markers.get(sessionID);
            markers.delete(sessionID);
            return marker !== undefined && now() - marker.markedAt <= RESUME_MARKER_TTL_MS;
        },
        clear(sessionID: string) {
            markers.delete(sessionID);
        },
    };
}

export type CompactionTrigger = ReturnType<typeof createCompactionTrigger>;
