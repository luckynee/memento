import { expect, test } from "bun:test";
import { loadJevConfig, jevConfigPath, mergeJevConfig } from "../src/jev-config";
import { resolveOptions } from "../src/options";

test("resolves XDG and home configuration paths", () => {
    expect(jevConfigPath("/custom", "/home/test")).toBe("/custom/memento/jev.json");
    expect(jevConfigPath("", "/home/test")).toBe("/home/test/.config/memento/jev.json");
});

test("loads defaults silently for a missing file and warns safely for invalid or unreadable files", async () => {
    const logs: string[] = [];
    const log = (message: string) => logs.push(message);
    const missing = Object.assign(new Error("private contents"), { code: "ENOENT" });
    expect(await loadJevConfig(log, "/test", async () => { throw missing; })).toEqual({});
    expect(logs).toEqual([]);
    for (const contents of ["private contents", "null", "[]", "\"private contents\""]) {
        expect(await loadJevConfig(log, "/test", async () => contents)).toEqual({});
    }
    expect(await loadJevConfig(log, "/test", async () => { throw new Error("private contents"); })).toEqual({});
    expect(logs).toEqual([
        "Jev config is invalid; using defaults",
        "Jev config is invalid; using defaults",
        "Jev config is invalid; using defaults",
        "Jev config is invalid; using defaults",
        "Jev config could not be read; using defaults",
    ]);
});

test("normalizes valid file fields and ignores invalid field types", async () => {
    const config = await loadJevConfig(() => { throw new Error("unexpected warning"); }, "/test", async () => JSON.stringify({
        enabled: false,
        cooldownMs: 0,
        primary: { url: " https://primary.test ", model: " model ", apiKeyEnv: "  ", apiKeyFile: 7 },
        fallback: { url: false, model: " fallback ", apiKeyEnv: " KEY ", apiKeyFile: " file " },
    }));
    expect(config).toEqual({
        enabled: false,
        cooldownMs: 0,
        primary: { url: "https://primary.test", model: "model", apiKeyEnv: undefined, apiKeyFile: undefined },
        fallback: { url: undefined, model: "fallback", apiKeyEnv: "KEY", apiKeyFile: "file" },
    });
    for (const cooldownMs of [-1, 1.5, Number.MAX_SAFE_INTEGER + 1, "100"]) {
        const invalid = await loadJevConfig(() => {}, "/test", async () => JSON.stringify({
            enabled: "false", cooldownMs, primary: [], fallback: null,
        }));
        expect(invalid).toEqual({ enabled: undefined, cooldownMs: undefined, primary: undefined, fallback: undefined });
    }
});

test("merges plugin settings by group and retains built-in model selection", () => {
    const file = {
        enabled: false,
        cooldownMs: 12,
        primary: { url: "https://file-primary", model: "file-model", apiKeyFile: "file-key" },
        fallback: { url: "https://file-fallback", model: "file-backup", apiKeyEnv: "FILE_KEY" },
    };
    const fromFile = mergeJevConfig({ jevModel: "provider/builtin", jevApiKeyEnv: "IGNORED" }, file);
    expect(fromFile).toMatchObject({
        jev: false,
        jevCooldownMs: 12,
        jevModel: { providerID: "provider", id: "builtin" },
        jevUrl: "https://file-primary",
        jevSystemOneModel: "file-model",
        jevApiKeyFile: "file-key",
        jevFallbackUrl: "https://file-fallback",
        jevFallbackModel: "file-backup",
        jevFallbackApiKeyEnv: "FILE_KEY",
        jevPrimaryFromFile: true,
        jevFallbackFromFile: true,
    });
    expect(fromFile.jevApiKeyEnv).toBeUndefined();
    const fromPlugin = mergeJevConfig({
        jev: true, jevCooldownMs: 0,
        jevUrl: " https://plugin-primary ", jevModel: " plugin-model ", jevApiKeyEnv: "PLUGIN_KEY",
        jevFallbackUrl: " https://plugin-fallback ", jevFallbackModel: " plugin-backup ", jevFallbackApiKeyFile: "plugin-key",
    }, file);
    expect(fromPlugin).toMatchObject({
        jev: true, jevCooldownMs: 0,
        jevUrl: "https://plugin-primary", jevSystemOneModel: " plugin-model ", jevApiKeyEnv: "PLUGIN_KEY",
        jevFallbackUrl: "https://plugin-fallback", jevFallbackModel: "plugin-backup", jevFallbackApiKeyFile: "plugin-key",
        jevPrimaryFromFile: false, jevFallbackFromFile: false,
    });
    expect(fromPlugin.jevApiKeyFile).toBeUndefined();
    expect(fromPlugin.jevFallbackApiKeyEnv).toBeUndefined();
    expect(mergeJevConfig({ jev: "invalid", jevCooldownMs: -1 }, file)).toMatchObject({ jev: false, jevCooldownMs: 12 });
    expect(mergeJevConfig({ jevUrl: "plugin" }, file).jevSystemOneModel).toBeUndefined();
    expect(mergeJevConfig({ jevFallbackUrl: "plugin" }, file).jevFallbackModel).toBeUndefined();
    expect(mergeJevConfig({ jevModel: "provider/builtin" }, {}).jevModel).toEqual({ providerID: "provider", id: "builtin" });
});

test("no file preserves resolved options including legacy invalid endpoint behavior", () => {
    for (const raw of [
        {},
        { jev: false, jevCooldownMs: 123, jevModel: "provider/model" },
        { jevUrl: "https://primary", jevFallbackUrl: "https://backup" },
        { jevUrl: "https://primary", jevModel: " model ", jevFallbackUrl: "https://backup", jevFallbackModel: " backup " },
    ]) {
        const { jevPrimaryFromFile, jevFallbackFromFile, ...merged } = mergeJevConfig(raw, {});
        expect(merged).toEqual(resolveOptions(raw));
        expect([jevPrimaryFromFile, jevFallbackFromFile]).toEqual([false, false]);
    }
});
