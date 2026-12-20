import { describe, expect, test } from "bun:test";
import { mapMessage, selectNewMessages } from "../src/transcript";

describe("transcript mapping", () => {
    test("maps user and assistant text, skips empty reasoning and unfinished tools", () => {
        expect(mapMessage({ id: "u", type: "user", time: { created: 0 }, text: " hello " })).toEqual([
            { source_id: "u", ts: "1970-01-01T00:00:00.000Z", role: "user", text: " hello ", kind_hint: null, tool: null },
        ]);
        expect(mapMessage({
            id: "a", type: "assistant", time: { created: 1000 }, content: [
                { type: "reasoning", text: "" },
                { type: "text", text: "answer" },
                { type: "text", text: " " },
                { type: "tool", id: "x", name: "read", state: { status: "streaming", input: "" } },
                { type: "tool", id: "y", name: "read", state: { status: "running", input: {} } },
            ],
        })).toEqual([
            { source_id: "a:text:1", ts: "1970-01-01T00:00:01.000Z", role: "assistant", text: "answer", kind_hint: null, tool: null },
        ]);
        expect(mapMessage({ id: "u", type: "user", time: { created: 0 }, text: " " })).toEqual([]);
        expect(mapMessage({ id: "other", type: "system", time: { created: 0 } })).toEqual([]);
        expect(mapMessage({ id: "synthetic", type: "synthetic", time: { created: 0 }, text: "generated" })).toEqual([]);
        expect(mapMessage({ id: "bad", type: "user", time: { created: NaN }, text: "x" })).toEqual([]);
    });

    test("maps non-empty reasoning in content order without marking text items", () => {
        expect(mapMessage({
            id: "mixed",
            type: "assistant",
            time: { created: 1000 },
            content: [
                { type: "text", text: "answer" },
                { type: "reasoning", text: "  considered the options  " },
                { type: "tool", id: "read-1", name: "read", state: { status: "completed", input: {}, content: [] } },
            ],
        })).toEqual([
            {
                source_id: "mixed:text:0",
                ts: "1970-01-01T00:00:01.000Z",
                role: "assistant",
                text: "answer",
                kind_hint: null,
                tool: null,
            },
            {
                source_id: "mixed:reasoning:1",
                ts: "1970-01-01T00:00:01.000Z",
                role: "assistant",
                text: "considered the options",
                kind_hint: null,
                tool: null,
                reasoning: true,
            },
            {
                source_id: "mixed:tool:read-1",
                ts: "1970-01-01T00:00:01.000Z",
                role: "tool",
                text: "",
                kind_hint: null,
                tool: { name: "read", input: {}, output: "", ok: true },
            },
        ]);
    });

    test("skips reasoning without non-whitespace string text", () => {
        const items = mapMessage({
            id: "reasoning",
            type: "assistant",
            time: { created: 1000 },
            content: [
                { type: "reasoning", text: "" },
                { type: "reasoning", text: " \n\t " },
                { type: "reasoning", text: 42 },
                { type: "reasoning" },
            ],
        });
        expect(items).toEqual([]);
    });

    test("maps only wrapped subagent reports and caps their text", () => {
        expect(mapMessage({
            id: "result",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "subagent", state: "completed" },
            description: "Research build tech stack",
            text: '<background-result kind="subagent" sessionID="child" state="completed" description="Research build tech stack">\nFindings\n</background-result>',
        })).toEqual([{
            source_id: "result",
            ts: "1970-01-01T00:00:01.000Z",
            role: "assistant",
            text: "Subagent result (Research build tech stack, completed):\nFindings",
            kind_hint: null,
            tool: null,
        }]);
        expect(mapMessage({
            id: "empty",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "subagent", state: "completed" },
            text: '<background-result kind="subagent">\n \n</background-result>',
        })).toEqual([]);
        expect(mapMessage({
            id: "other",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed" },
            text: '<background-result kind="subagent">\nIgnored\n</background-result>',
        })).toEqual([]);
        const capped = mapMessage({
            id: "large",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "subagent", state: "completed" },
            text: `<background-result kind="subagent">${"x".repeat(9000)}</background-result>`,
        })[0].text;
        expect(capped.length).toBeLessThanOrEqual(8000);
        expect(capped).toContain("...[truncated ");
        expect(capped.startsWith("Subagent result (completed):\n")).toBe(true);
    });

    test("maps completed shell background results as shell tools", () => {
        expect(mapMessage({
            id: "shell-result",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed", exit: 0 },
            description: "S=/tmp/x; $S/run-bench.sh base 18466",
            text: '<background-result kind="shell" id="job" state="completed" command="S=/tmp/x; $S/run-bench.sh base 18466">\nbase v6b dev exit=0\nbase v6b holdout exit=0\n\n</background-result>',
        })).toEqual([{
            source_id: "shell-result",
            ts: "1970-01-01T00:00:01.000Z",
            role: "tool",
            text: "",
            kind_hint: null,
            tool: {
                name: "shell",
                input: { command: "S=/tmp/x; $S/run-bench.sh base 18466" },
                output: "base v6b dev exit=0\nbase v6b holdout exit=0",
                ok: true,
            },
        }]);
    });

    test("maps failed shell background results and falls back to the command attribute", () => {
        expect(mapMessage({
            id: "failed-shell",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed", exit: 2 },
            text: '<background-result kind="shell" command="echo &quot;hello&quot; &amp;&amp; echo &lt;done&gt; &#39;ok&#39;">\nfailed\n</background-result>',
        })).toEqual([{
            source_id: "failed-shell",
            ts: "1970-01-01T00:00:01.000Z",
            role: "tool",
            text: "",
            kind_hint: null,
            tool: {
                name: "shell",
                input: { command: 'echo "hello" && echo <done> \'ok\'' },
                output: "failed",
                ok: false,
            },
        }]);
    });

    test("keeps raw shell commands with redirects, quotes, and heredocs separate from output", () => {
        const command = 'git diff --stat -- a.rs; cat > "$d/x.log" 2>&1 <<\'EOF\'\nfirst "quoted" line\nsecond > line\nEOF';
        const output = "test result: ok. 12 passed";
        const text = `<background-result kind="shell" id="job" state="completed" command="${command}">\n${output}\n</background-result>`;

        expect(mapMessage({
            id: "raw-command",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed", exit: 0 },
            description: command,
            text,
        })[0].tool).toEqual({
            name: "shell",
            input: { command },
            output,
            ok: true,
        });
    });

    test("falls back to the full raw shell command when description is missing", () => {
        const command = 'cargo test > "$d/x.log" 2>&1 <<\'EOF\'\nfirst "quoted" line\nsecond > line\nEOF';
        const output = "test result: ok. 8 passed";
        const text = `<background-result kind="shell" id="job" state="completed" command="${command}">\n${output}\n</background-result>`;

        expect(mapMessage({
            id: "raw-command-fallback",
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed", exit: 0 },
            text,
        })[0].tool).toEqual({
            name: "shell",
            input: { command },
            output,
            ok: true,
        });
    });

    test("skips malformed shell results and other synthetic sources", () => {
        const base = {
            type: "synthetic",
            time: { created: 1000 },
            metadata: { source: "shell", state: "completed", exit: 0 },
        };
        expect(mapMessage({ ...base, id: "malformed", description: "echo x", text: "not wrapped" })).toEqual([]);
        expect(mapMessage({
            ...base,
            id: "empty",
            text: '<background-result kind="shell"></background-result>',
        })).toEqual([]);
        expect(mapMessage({
            ...base,
            id: "automation",
            metadata: { source: "automation", state: "completed" },
            text: '<background-result kind="shell" command="echo x">x</background-result>',
        })).toEqual([]);
    });

    test("maps completed and failed tools including files and timestamps", () => {
        const items = mapMessage({
            id: "a", type: "assistant", time: { created: 1000 }, content: [
                { type: "tool", id: "c", name: "edit", time: { created: 2000 }, state: {
                    status: "completed", input: { path: "a" }, content: [
                        { type: "text", text: "done" },
                        { type: "file", uri: "file:a", name: "a" },
                        { type: "file", uri: "file:b" },
                    ],
                } },
                { type: "tool", id: "e", name: "shell", state: {
                    status: "error", input: {}, error: { message: "failed" }, content: [{ type: "text", text: "details" }],
                } },
            ],
        });
        expect(items).toEqual([
            { source_id: "a:tool:c", ts: "1970-01-01T00:00:02.000Z", role: "tool", text: "", kind_hint: null, tool: { name: "edit", input: { path: "a" }, output: "done\n[file a]\n[file file:b]", ok: true } },
            { source_id: "a:tool:e", ts: "1970-01-01T00:00:01.000Z", role: "tool", text: "", kind_hint: null, tool: { name: "shell", input: {}, output: "failed\ndetails", ok: false } },
        ]);
    });

    test("selects after a cursor or backfills missing cursors", () => {
        const messages = [{ id: "a" }, { id: "b" }, { type: "unknown" }];
        expect(selectNewMessages(messages, "a")).toEqual({ messages: messages.slice(1), nextCursor: "b" });
        expect(selectNewMessages(messages)).toEqual({ messages, nextCursor: "b" });
        expect(selectNewMessages(messages, "gone")).toEqual({ messages, nextCursor: "b" });
        expect(selectNewMessages([])).toEqual({ messages: [], nextCursor: undefined });
        const growing = [{ id: "a", type: "user" }, { id: "b", type: "assistant" }, { id: "c", type: "user" }];
        expect(selectNewMessages(growing, "a").messages).toEqual(growing.slice(1));
        expect(selectNewMessages(growing, "b").messages).toEqual(growing.slice(1));
    });
});
