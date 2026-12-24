import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createSessionOwnership } from "../src/session-ownership";

test("clear prevents pending ownership lookups from populating the cache", async () => {
    let calls = 0;
    let resolveSession: ((value: { projectID: string }) => void) | undefined;
    const ownsSession = createSessionOwnership({
        getSession: async () => {
            calls++;
            return new Promise((resolve) => { resolveSession = resolve; });
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    const pending = ownsSession("session");
    await Promise.resolve();
    ownsSession.clear();
    resolveSession?.({ projectID: "project" });
    expect(await pending).toBe(true);
    const second = ownsSession("session");
    await Promise.resolve();
    resolveSession?.({ projectID: "project" });
    expect(await second).toBe(true);
    expect(calls).toBe(2);
});

test("caches owned and foreign sessions and bounds the cache", async () => {
    const calls = new Map<string, number>();
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) {
            calls.set(sessionID, (calls.get(sessionID) ?? 0) + 1);
            return { projectID: sessionID === "foreign" ? "other" : "project" };
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    expect(await ownsSession("owned")).toBe(true);
    expect(await ownsSession("owned")).toBe(true);
    expect(await ownsSession("foreign")).toBe(false);
    expect(await ownsSession("foreign")).toBe(false);
    expect(calls.get("owned")).toBe(1);
    expect(calls.get("foreign")).toBe(1);
    for (let index = 0; index < 64; index++) {
        await ownsSession(`session-${index}`);
    }
    expect(await ownsSession("owned")).toBe(true);
    expect(calls.get("owned")).toBe(2);
});

test("fails closed without caching lookup failures", async () => {
    let calls = 0;
    const errors: unknown[] = [];
    const ownsSession = createSessionOwnership({
        async getSession() {
            if (++calls === 1) {
                throw new Error("unavailable");
            }
            return { projectID: "project" };
        },
        projectID: "project",
        directory: "/project",
        log(message, error) { errors.push([message, error]); },
    });
    expect(await ownsSession("session")).toBe(false);
    expect(errors).toHaveLength(1);
    expect(await ownsSession("session")).toBe(true);
    expect(await ownsSession("session")).toBe(true);
    expect(calls).toBe(2);
});

test("shares concurrent lookups for a session", async () => {
    let calls = 0;
    const ownsSession = createSessionOwnership({
        async getSession() {
            calls++;
            await Promise.resolve();
            return { projectID: "project" };
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    expect(await Promise.all([ownsSession("session"), ownsSession("session")])).toEqual([true, true]);
    expect(calls).toBe(1);
});

test("forget clears cached and pending ownership without restoring stale results", async () => {
    let calls = 0;
    let resolveFirst!: (value: { projectID: string }) => void;
    const firstLookup = new Promise<{ projectID: string }>((resolve) => { resolveFirst = resolve; });
    const ownsSession = createSessionOwnership({
        async getSession() {
            calls++;
            return calls === 1 ? firstLookup : { projectID: "other" };
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    const first = ownsSession("session");
    await Promise.resolve();
    ownsSession.forget("session");
    expect(await ownsSession("session")).toBe(false);
    resolveFirst({ projectID: "project" });
    expect(await first).toBe(true);
    expect(await ownsSession("session")).toBe(false);
    expect(calls).toBe(2);
    ownsSession.forget("session");
    expect(await ownsSession("session")).toBe(false);
    expect(calls).toBe(3);
});

test("resolves owned subagent ancestors and rejects cycles and foreign ancestors", async () => {
    const calls: string[] = [];
    const parents: Record<string, string> = { child: "middle", middle: "root", cycle: "cycle", foreignChild: "foreign" };
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) {
            calls.push(sessionID);
            return { projectID: sessionID === "foreign" ? "other" : "project", parentID: parents[sessionID] };
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    expect(await ownsSession("child")).toBe(false);
    expect(await ownsSession.root("child")).toBe("root");
    expect(await ownsSession.root("child")).toBe("root");
    expect(calls.filter((id) => ["child", "middle", "root"].includes(id))).toEqual(["child", "middle", "root"]);
    expect(await ownsSession.root("cycle")).toBeUndefined();
    expect(await ownsSession.root("foreignChild")).toBeUndefined();
});

test("bounds ancestor traversal", async () => {
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) {
            return { projectID: "project", parentID: String(Number(sessionID) + 1) };
        },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    expect(await ownsSession.root("0")).toBeUndefined();
});

test("global ownership requires the same normalized directory", async () => {
    const sessions: Record<string, { projectID: string; location?: { directory?: string } }> = {
        same: { projectID: "global", location: { directory: "/project/" } },
        other: { projectID: "global", location: { directory: "/other" } },
        missingLocation: { projectID: "global" },
        missingDirectory: { projectID: "global", location: {} },
        emptyDirectory: { projectID: "global", location: { directory: "" } },
        multipleSlashes: { projectID: "global", location: { directory: "/project//" } },
        otherProject: { projectID: "other", location: { directory: "/project" } },
    };
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) { return sessions[sessionID]; },
        projectID: "global",
        directory: "/project",
        log() {},
    });
    expect(await ownsSession("same")).toBe(true);
    expect(await ownsSession("multipleSlashes")).toBe(true);
    for (const sessionID of ["other", "missingLocation", "missingDirectory", "emptyDirectory"]) {
        expect(await ownsSession(sessionID)).toBe(false);
    }
    expect(await ownsSession("otherProject")).toBe(true);
    expect(ownsSession.isOwned({ projectID: "global", location: { directory: "/project" } })).toBe(true);
});

test("global ownership resolves symlink aliases on both sides", async () => {
    const temporaryDirectory = mkdtempSync(join(tmpdir(), "memento-ownership-"));
    try {
        const directory = join(temporaryDirectory, "project");
        const alias = join(temporaryDirectory, "alias");
        mkdirSync(directory);
        symlinkSync(directory, alias, "dir");
        const ownsAlias = createSessionOwnership({
            async getSession() { return { projectID: "global", location: { directory: alias } }; },
            projectID: "global",
            directory,
            log() {},
        });
        const ownsDirectory = createSessionOwnership({
            async getSession() { return { projectID: "global", location: { directory } }; },
            projectID: "global",
            directory: alias,
            log() {},
        });
        expect(await ownsAlias("alias")).toBe(true);
        expect(await ownsDirectory("directory")).toBe(true);
    } finally {
        rmSync(temporaryDirectory, { recursive: true, force: true });
    }
});

test("global ownership normalizes trailing backslashes and missing directories", async () => {
    const temporaryDirectory = mkdtempSync(join(tmpdir(), "memento-ownership-"));
    try {
        const missingDirectory = join(temporaryDirectory, "missing");
        const ownsSession = createSessionOwnership({
            async getSession() { return { projectID: "global", location: { directory: `${missingDirectory}\\` } }; },
            projectID: "global",
            directory: `${missingDirectory}//`,
            log() {},
        });
        expect(await ownsSession("missing")).toBe(true);
    } finally {
        rmSync(temporaryDirectory, { recursive: true, force: true });
    }
});

test("non-global ownership matches the session directory and preserves missing-location behavior", async () => {
    const sessions: Record<string, { projectID: string; location?: { directory?: string } }> = {
        same: { projectID: "project", location: { directory: "/project/" } },
        other: { projectID: "project", location: { directory: "/other" } },
        subfolder: { projectID: "project", location: { directory: "/project/sub" } },
        missingLocation: { projectID: "project" },
        missingDirectory: { projectID: "project", location: {} },
        emptyDirectory: { projectID: "project", location: { directory: "" } },
        otherProject: { projectID: "other", location: { directory: "/project" } },
    };
    const root = createSessionOwnership({
        async getSession(sessionID) { return sessions[sessionID]; },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    const subfolder = createSessionOwnership({
        async getSession(sessionID) { return sessions[sessionID]; },
        projectID: "project",
        directory: "/project/sub",
        log() {},
    });
    for (const sessionID of ["same", "missingLocation", "missingDirectory", "emptyDirectory", "otherProject"]) {
        expect(await root(sessionID)).toBe(true);
    }
    for (const sessionID of ["other", "subfolder"]) {
        expect(await root(sessionID)).toBe(false);
    }
    expect(await subfolder("subfolder")).toBe(true);
    expect(await subfolder("same")).toBe(false);
});

test("project drift is reported once while missing-directory ownership still requires the project ID", async () => {
    const reports: string[][] = [];
    const sessions: Record<string, { projectID: string; location?: { directory?: string } }> = {
        drifted: { projectID: "old-project", location: { directory: "/project" } },
        missingLocation: { projectID: "old-project" },
    };
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) { return sessions[sessionID]; },
        projectID: "project",
        directory: "/project",
        log() {},
        onProjectDrift(sessionID, projectID) { reports.push([sessionID, projectID]); },
    });
    expect(await ownsSession("drifted")).toBe(true);
    ownsSession.forget("drifted");
    expect(await ownsSession("drifted")).toBe(true);
    expect(await ownsSession("missingLocation")).toBe(false);
    expect(reports).toEqual([["drifted", "old-project"]]);
});

test("non-global ownership resolves symlink aliases", async () => {
    const temporaryDirectory = mkdtempSync(join(tmpdir(), "memento-ownership-"));
    try {
        const directory = join(temporaryDirectory, "project");
        const alias = join(temporaryDirectory, "alias");
        mkdirSync(directory);
        symlinkSync(directory, alias, "dir");
        const ownsSession = createSessionOwnership({
            async getSession() { return { projectID: "project", location: { directory: alias } }; },
            projectID: "project",
            directory,
            log() {},
        });
        expect(await ownsSession("alias")).toBe(true);
    } finally {
        rmSync(temporaryDirectory, { recursive: true, force: true });
    }
});

test("child root resolution requires matching directories for every ancestor", async () => {
    const sessions: Record<string, { projectID: string; parentID?: string; location: { directory: string } }> = {
        root: { projectID: "old-project", location: { directory: "/project" } },
        child: { projectID: "project", parentID: "root", location: { directory: "/project" } },
        foreignChild: { projectID: "project", parentID: "root", location: { directory: "/other" } },
        foreignRoot: { projectID: "project", location: { directory: "/other" } },
        crossDirectoryChild: { projectID: "project", parentID: "foreignRoot", location: { directory: "/project" } },
    };
    const ownsSession = createSessionOwnership({
        async getSession(sessionID) { return sessions[sessionID]; },
        projectID: "project",
        directory: "/project",
        log() {},
    });
    expect(await ownsSession("child")).toBe(false);
    expect(await ownsSession.root("child")).toBe("root");
    expect(await ownsSession.root("foreignChild")).toBeUndefined();
    expect(await ownsSession.root("crossDirectoryChild")).toBeUndefined();
});
