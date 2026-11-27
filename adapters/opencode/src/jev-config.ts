import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import { resolveOptions } from "./options";

type JevEndpoint = {
    url?: string;
    model?: string;
    apiKeyEnv?: string;
    apiKeyFile?: string;
};

export type JevConfig = {
    enabled?: boolean;
    cooldownMs?: number;
    primary?: JevEndpoint;
    fallback?: JevEndpoint;
};

function record(value: unknown): Record<string, unknown> | undefined {
    return value !== null && typeof value === "object" && !Array.isArray(value)
        ? value as Record<string, unknown> : undefined;
}

function stringValue(value: unknown): string | undefined {
    return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function cooldownValue(value: unknown): number | undefined {
    return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
}

function endpointValue(value: unknown): JevEndpoint | undefined {
    const input = record(value);
    return input ? {
        url: stringValue(input.url),
        model: stringValue(input.model),
        apiKeyEnv: stringValue(input.apiKeyEnv),
        apiKeyFile: stringValue(input.apiKeyFile),
    } : undefined;
}

export function jevConfigPath(xdgConfigHome = process.env.XDG_CONFIG_HOME, home = homedir()): string {
    return join(xdgConfigHome || join(home, ".config"), "memento", "jev.json");
}

export async function loadJevConfig(
    log: (message: string) => void,
    path = jevConfigPath(),
    reader: (path: string) => Promise<string> = (file) => readFile(file, "utf8"),
): Promise<JevConfig> {
    let contents: string;
    try {
        contents = await reader(path);
    } catch (error) {
        if (!(error && typeof error === "object" && "code" in error && error.code === "ENOENT")) {
            log("Jev config could not be read; using defaults");
        }
        return {};
    }
    let input: Record<string, unknown> | undefined;
    try {
        input = record(JSON.parse(contents));
    } catch {
        input = undefined;
    }
    if (!input) {
        log("Jev config is invalid; using defaults");
        return {};
    }
    return {
        enabled: typeof input.enabled === "boolean" ? input.enabled : undefined,
        cooldownMs: cooldownValue(input.cooldownMs),
        primary: endpointValue(input.primary),
        fallback: endpointValue(input.fallback),
    };
}

export function mergeJevConfig(raw: Record<string, unknown>, file: JevConfig) {
    const options = resolveOptions(raw);
    const filePrimary = !options.jevUrl && file.primary?.url ? file.primary : undefined;
    const fileFallback = !options.jevFallbackUrl && file.fallback?.url ? file.fallback : undefined;
    return {
        ...options,
        jev: typeof raw.jev === "boolean" ? raw.jev : file.enabled ?? options.jev,
        jevCooldownMs: cooldownValue(raw.jevCooldownMs) ?? file.cooldownMs ?? options.jevCooldownMs,
        jevUrl: filePrimary?.url ?? options.jevUrl,
        jevSystemOneModel: filePrimary ? filePrimary.model : options.jevSystemOneModel,
        jevApiKeyEnv: filePrimary ? filePrimary.apiKeyEnv : options.jevApiKeyEnv,
        jevApiKeyFile: filePrimary ? filePrimary.apiKeyFile : options.jevApiKeyFile,
        jevFallbackUrl: fileFallback?.url ?? options.jevFallbackUrl,
        jevFallbackModel: fileFallback ? fileFallback.model : options.jevFallbackModel,
        jevFallbackApiKeyEnv: fileFallback ? fileFallback.apiKeyEnv : options.jevFallbackApiKeyEnv,
        jevFallbackApiKeyFile: fileFallback ? fileFallback.apiKeyFile : options.jevFallbackApiKeyFile,
        jevPrimaryFromFile: Boolean(filePrimary),
        jevFallbackFromFile: Boolean(fileFallback),
    };
}
