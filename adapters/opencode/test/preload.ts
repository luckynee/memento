import { afterAll } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const stateDirectory = mkdtempSync(join(tmpdir(), "memento-opencode-test-state-"));
process.env.XDG_STATE_HOME = stateDirectory;
afterAll(() => rmSync(stateDirectory, { recursive: true, force: true }));

const DEFAULT_DAEMON_ORIGIN = "http://127.0.0.1:7377";
const networkFetch = globalThis.fetch;
globalThis.fetch = Object.assign(
    async (input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
        const url = input instanceof Request ? input.url : String(input);
        if (new URL(url).origin === DEFAULT_DAEMON_ORIGIN) {
            throw Object.assign(new Error("tests must not reach the default daemon"), { code: "ECONNREFUSED" });
        }
        return networkFetch(input, init);
    },
    networkFetch,
);
