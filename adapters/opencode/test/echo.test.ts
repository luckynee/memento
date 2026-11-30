import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { echoTokenSet, isRecallEcho } from "../src/echo";

type Case = { name: string; item: string; recalled: string; echo: boolean };

const cases = JSON.parse(
    readFileSync(new URL("../../../crates/memento-core/tests/fixtures/recall-echo-cases.json", import.meta.url), "utf8"),
) as Case[];

describe("recall echo rule", () => {
    test("shared fixture cases match expected flags", () => {
        expect(cases.length).toBeGreaterThanOrEqual(6);
        for (const entry of cases) {
            expect({ name: entry.name, echo: isRecallEcho(entry.item, entry.recalled) }).toEqual({ name: entry.name, echo: entry.echo });
        }
    });

    test("tokenizer lowercases ASCII and splits on non-ASCII", () => {
        expect([...echoTokenSet("Alpha_1 beta-gamma caféx the a z")].sort()).toEqual(["alpha_1", "beta", "caf", "gamma"]);
    });
});
