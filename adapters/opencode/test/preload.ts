import { afterAll } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const stateDirectory = mkdtempSync(join(tmpdir(), "memento-opencode-test-state-"));
process.env.XDG_STATE_HOME = stateDirectory;
afterAll(() => rmSync(stateDirectory, { recursive: true, force: true }));
