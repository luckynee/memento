import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import {
    CLAIM_REQUEST_REQUIRED_KEYS,
    CLAIM_RESPONSE_OPTIONAL_KEYS,
    CLAIM_RESPONSE_REQUIRED_KEYS,
    DIGEST_RESPONSE_REQUIRED_KEYS,
    FORGET_REQUEST_OPTIONAL_KEYS,
    FORGET_REQUEST_REQUIRED_KEYS,
    FORGET_RESPONSE_REQUIRED_KEYS,
    INGEST_ITEM_OPTIONAL_KEYS,
    INGEST_ITEM_REQUIRED_KEYS,
    INGEST_ITEM_TOOL_REQUIRED_KEYS,
    INGEST_REQUEST_REQUIRED_KEYS,
    INGEST_REQUEST_OPTIONAL_KEYS,
    INGEST_RESPONSE_OPTIONAL_KEYS,
    INGEST_RESPONSE_REQUIRED_KEYS,
    KEYED_NOTE_REPORT_OPTIONAL_KEYS,
    KEYED_NOTE_REPORT_REQUIRED_KEYS,
    LINEAGE_RESPONSE_REQUIRED_KEYS,
    PROJECT_PRIMER_REQUIRED_KEYS,
    PROJECT_PRIMER_RESPONSE_REQUIRED_KEYS,
    RELEASE_REQUEST_OPTIONAL_KEYS,
    RELEASE_REQUEST_REQUIRED_KEYS,
    RELEASE_RESPONSE_REQUIRED_KEYS,
    SEARCH_HIT_OPTIONAL_KEYS,
    SEARCH_HIT_REQUIRED_KEYS,
    SEARCH_RESPONSE_REQUIRED_KEYS,
    SESSION_KEY_REQUIRED_KEYS,
    SESSION_KEY_OPTIONAL_KEYS,
    SEARCH_REQUEST_REQUIRED_KEYS,
    SEARCH_REQUEST_OPTIONAL_KEYS,
    RECALL_REFERENCE_REQUIRED_KEYS,
    RECALL_REFERENCE_OPTIONAL_KEYS,
    SESSION_RECORD_OPTIONAL_KEYS,
    SESSION_RECORD_REQUIRED_KEYS,
    SWEEP_REQUEST_OPTIONAL_KEYS,
    SWEEP_REQUEST_REQUIRED_KEYS,
    SWEEP_RESPONSE_REQUIRED_KEYS,
    type ClaimRequest,
    type ClaimResponse,
    type DigestResponse,
    type ForgetRequest,
    type ForgetResponse,
    type IngestResponse,
    type IngestItem,
    type IngestRequest,
    type IngestWithRecall,
    type KeyedNoteReport,
    type LineageResponse,
    type ProjectPrimerResponse,
    type ProjectPrimer,
    type RecallReference,
    type SearchHit,
    type SessionRecord,
    type SearchRequest,
    type ReleaseRequest,
    type ReleaseResponse,
    type SweepRequest,
    type SweepResponse,
} from "../src/client";

type ProtocolFixture = {
    name: string;
    typed: unknown;
    required: readonly string[];
    optional?: readonly string[];
    nested?: { source: object; declared: object; required: readonly string[]; optional?: readonly string[]; name: string }[];
};

const defaultFixtureDirectory = resolve(import.meta.dir, "../../../crates/memento-core/tests/fixtures/protocol");
const fixtureDirectory = process.env.MEMENTO_PROTOCOL_FIXTURE_DIR ?? defaultFixtureDirectory;

function loadFixture<T>(name: string): T {
    return JSON.parse(readFileSync(join(fixtureDirectory, name), "utf8")) as T;
}

function keys(value: object): string[] {
    return Object.keys(value).sort();
}

function verifyKeys(name: string, typed: object, required: readonly string[], optional: readonly string[] = []): void {
    const rust = loadFixture<Record<string, unknown>>(name);
    const rustKeys = new Set(keys(rust));
    const declaredKeys = new Set([...required, ...optional]);
    expect([...rustKeys].filter((key) => !declaredKeys.has(key)), `${name} has Rust keys not declared by TypeScript`).toEqual([]);
    expect(required.filter((key) => !rustKeys.has(key)), `${name} is missing required TypeScript keys`).toEqual([]);
    expect(keys(typed)).toEqual(keys(rust));
}

function typed<T>(value: T): T {
    return value;
}

function createFixtures(): ProtocolFixture[] {
    return [
    {
        name: "ingest-request.json",
        typed: typed<IngestRequest>(loadFixture<IngestRequest>("ingest-request.json")),
        required: INGEST_REQUEST_REQUIRED_KEYS,
        optional: INGEST_REQUEST_OPTIONAL_KEYS,
        nested: [
            { name: "ingest item", source: loadFixture<IngestRequest>("ingest-request.json").items[0], declared: typed<IngestItem>(loadFixture<IngestRequest>("ingest-request.json").items[0]), required: INGEST_ITEM_REQUIRED_KEYS, optional: INGEST_ITEM_OPTIONAL_KEYS },
            { name: "tool call", source: loadFixture<IngestRequest>("ingest-request.json").items[0].tool!, declared: typed<NonNullable<IngestItem["tool"]>>(loadFixture<IngestRequest>("ingest-request.json").items[0].tool!), required: INGEST_ITEM_TOOL_REQUIRED_KEYS },
        ],
    },
    {
        name: "ingest-request-optional-absent.json",
        typed: typed<IngestRequest>(loadFixture<IngestRequest>("ingest-request-optional-absent.json")),
        required: INGEST_REQUEST_REQUIRED_KEYS,
        optional: INGEST_REQUEST_OPTIONAL_KEYS,
        nested: [
            { name: "ingest item", source: loadFixture<IngestRequest>("ingest-request-optional-absent.json").items[0], declared: typed<IngestItem>(loadFixture<IngestRequest>("ingest-request-optional-absent.json").items[0]), required: INGEST_ITEM_REQUIRED_KEYS, optional: INGEST_ITEM_OPTIONAL_KEYS },
        ],
    },
    {
        name: "ingest-with-recall.json",
        typed: typed<IngestWithRecall>(loadFixture<IngestWithRecall>("ingest-with-recall.json")),
        required: INGEST_REQUEST_REQUIRED_KEYS,
        optional: INGEST_REQUEST_OPTIONAL_KEYS,
        nested: [
            { name: "recall reference", source: loadFixture<IngestRequest & { recall: RecallReference[] }>("ingest-with-recall.json").recall[0], declared: typed<RecallReference>(loadFixture<IngestRequest & { recall: RecallReference[] }>("ingest-with-recall.json").recall[0]), required: RECALL_REFERENCE_REQUIRED_KEYS, optional: RECALL_REFERENCE_OPTIONAL_KEYS },
        ],
    },
    {
        name: "ingest-response.json",
        typed: typed<IngestResponse>(loadFixture<IngestResponse>("ingest-response.json")),
        required: INGEST_RESPONSE_REQUIRED_KEYS,
        optional: INGEST_RESPONSE_OPTIONAL_KEYS,
        nested: [
            { name: "keyed note", source: loadFixture<{ keys: KeyedNoteReport[] }>("ingest-response.json").keys[0], declared: typed<KeyedNoteReport>(loadFixture<{ keys: KeyedNoteReport[] }>("ingest-response.json").keys[0]), required: KEYED_NOTE_REPORT_REQUIRED_KEYS, optional: KEYED_NOTE_REPORT_OPTIONAL_KEYS },
        ],
    },
    {
        name: "session-record.json",
        typed: typed<SessionRecord>(loadFixture<SessionRecord>("session-record.json")),
        required: SESSION_RECORD_REQUIRED_KEYS,
        optional: SESSION_RECORD_OPTIONAL_KEYS,
        nested: [
            { name: "session record", source: loadFixture<SessionRecord>("session-record.json"), declared: typed<SessionRecord>(loadFixture<SessionRecord>("session-record.json")), required: SESSION_RECORD_REQUIRED_KEYS, optional: SESSION_RECORD_OPTIONAL_KEYS },
        ],
    },
    {
        name: "session-record-optional-absent.json",
        typed: typed<SessionRecord>(loadFixture<SessionRecord>("session-record-optional-absent.json")),
        required: SESSION_RECORD_REQUIRED_KEYS,
        optional: SESSION_RECORD_OPTIONAL_KEYS,
        nested: [
            { name: "session record", source: loadFixture<SessionRecord>("session-record-optional-absent.json"), declared: typed<SessionRecord>(loadFixture<SessionRecord>("session-record-optional-absent.json")), required: SESSION_RECORD_REQUIRED_KEYS, optional: SESSION_RECORD_OPTIONAL_KEYS },
        ],
    },
    {
        name: "release-request.json",
        typed: typed<ReleaseRequest>(loadFixture<ReleaseRequest>("release-request.json")),
        required: RELEASE_REQUEST_REQUIRED_KEYS,
        optional: RELEASE_REQUEST_OPTIONAL_KEYS,
    },
    {
        name: "sweep-request.json",
        typed: typed<SweepRequest>(loadFixture<SweepRequest>("sweep-request.json")),
        required: SWEEP_REQUEST_REQUIRED_KEYS,
        optional: SWEEP_REQUEST_OPTIONAL_KEYS,
    },
    {
        name: "sweep-response.json",
        typed: typed<SweepResponse>(loadFixture<SweepResponse>("sweep-response.json")),
        required: SWEEP_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "session key", source: loadFixture<{ stale: { harness: string; session: string }[] }>("sweep-response.json").stale[0], declared: typed<{ harness: string; session: string }>(loadFixture<{ stale: { harness: string; session: string }[] }>("sweep-response.json").stale[0]), required: SESSION_KEY_REQUIRED_KEYS, optional: SESSION_KEY_OPTIONAL_KEYS },
        ],
    },
    {
        name: "release-response.json",
        typed: typed<ReleaseResponse>(loadFixture<ReleaseResponse>("release-response.json")),
        required: RELEASE_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "session key", source: loadFixture<{ released: boolean; removed: { harness: string; session: string }[] }>("release-response.json").removed[0], declared: typed<{ harness: string; session: string }>(loadFixture<{ released: boolean; removed: { harness: string; session: string }[] }>("release-response.json").removed[0]), required: SESSION_KEY_REQUIRED_KEYS, optional: SESSION_KEY_OPTIONAL_KEYS },
        ],
    },
    {
        name: "claim-request.json",
        typed: typed<ClaimRequest>(loadFixture<ClaimRequest>("claim-request.json")),
        required: CLAIM_REQUEST_REQUIRED_KEYS,
    },
    {
        name: "claim-response.json",
        typed: typed<ClaimResponse>(loadFixture<ClaimResponse>("claim-response.json")),
        required: CLAIM_RESPONSE_REQUIRED_KEYS,
        optional: CLAIM_RESPONSE_OPTIONAL_KEYS,
    },
    {
        name: "claim-response-optional-absent.json",
        typed: typed<ClaimResponse>(loadFixture<ClaimResponse>("claim-response-optional-absent.json")),
        required: CLAIM_RESPONSE_REQUIRED_KEYS,
        optional: CLAIM_RESPONSE_OPTIONAL_KEYS,
    },
    {
        name: "search-request.json",
        typed: typed<SearchRequest>(loadFixture<SearchRequest>("search-request.json")),
        required: SEARCH_REQUEST_REQUIRED_KEYS,
        optional: SEARCH_REQUEST_OPTIONAL_KEYS,
    },
    {
        name: "search-response.json",
        typed: typed<{ hits: SearchHit[] }>(loadFixture<{ hits: SearchHit[] }>("search-response.json")),
        required: SEARCH_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "search hit", source: loadFixture<{ hits: SearchHit[] }>("search-response.json").hits[0], declared: typed<SearchHit>(loadFixture<{ hits: SearchHit[] }>("search-response.json").hits[0]), required: SEARCH_HIT_REQUIRED_KEYS, optional: SEARCH_HIT_OPTIONAL_KEYS },
        ],
    },
    {
        name: "digest-response.json",
        typed: typed<DigestResponse>(loadFixture<DigestResponse>("digest-response.json")),
        required: DIGEST_RESPONSE_REQUIRED_KEYS,
    },
    {
        name: "project-primer.json",
        typed: typed<ProjectPrimerResponse>(loadFixture<ProjectPrimerResponse>("project-primer.json")),
        required: PROJECT_PRIMER_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "project primer", source: loadFixture<ProjectPrimerResponse>("project-primer.json").primer!, declared: typed<ProjectPrimer>(loadFixture<ProjectPrimerResponse>("project-primer.json").primer!), required: PROJECT_PRIMER_REQUIRED_KEYS },
        ],
    },
    {
        name: "lineage-response.json",
        typed: typed<LineageResponse>(loadFixture<LineageResponse>("lineage-response.json")),
        required: LINEAGE_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "lineage key", source: loadFixture<LineageResponse>("lineage-response.json").lineage[0], declared: typed<LineageResponse["lineage"][number]>(loadFixture<LineageResponse>("lineage-response.json").lineage[0]), required: SESSION_KEY_REQUIRED_KEYS, optional: SESSION_KEY_OPTIONAL_KEYS },
        ],
    },
    {
        name: "forget-request.json",
        typed: typed<ForgetRequest>(loadFixture<ForgetRequest>("forget-request.json")),
        required: FORGET_REQUEST_REQUIRED_KEYS,
        optional: FORGET_REQUEST_OPTIONAL_KEYS,
    },
    {
        name: "forget-response.json",
        typed: typed<ForgetResponse>(loadFixture<ForgetResponse>("forget-response.json")),
        required: FORGET_RESPONSE_REQUIRED_KEYS,
        nested: [
            { name: "session key", source: loadFixture<{ sessions: { harness: string; session: string }[] }>("forget-response.json").sessions[0], declared: typed<{ harness: string; session: string }>(loadFixture<{ sessions: { harness: string; session: string }[] }>("forget-response.json").sessions[0]), required: SESSION_KEY_REQUIRED_KEYS, optional: SESSION_KEY_OPTIONAL_KEYS },
        ],
    },
    ];
}

test("Rust protocol fixtures conform to OpenCode client wire types", () => {
    const fixtures = createFixtures();
    expect(fixtures).toHaveLength(20);
    for (const fixture of fixtures) {
        verifyKeys(fixture.name, fixture.typed as object, fixture.required, fixture.optional);
        for (const nested of fixture.nested ?? []) {
            const sourceKeys = new Set(keys(nested.source));
            const declaredKeys = new Set([...nested.required, ...(nested.optional ?? [])]);
            expect([...sourceKeys].filter((key) => !declaredKeys.has(key)), `${fixture.name} ${nested.name} nested key undeclared`).toEqual([]);
            expect(nested.required.filter((key) => !sourceKeys.has(key)), `${fixture.name} ${nested.name} nested required key missing`).toEqual([]);
            expect(keys(nested.source), `${fixture.name} ${nested.name} differs from TS`).toEqual(keys(nested.declared));
        }
    }
});

test("OpenCode protocol types cover nested request and response fields", () => {
    const rustItem = loadFixture<IngestRequest>("ingest-request.json").items[0];
    const item = typed<IngestItem>(rustItem);
    expect(keys(item)).toEqual(keys(rustItem));
    const rustTool = rustItem.tool!;
    const tool = typed<NonNullable<IngestItem["tool"]>>(rustTool);
    expect(keys(tool)).toEqual(keys(rustTool));
    const rustNote = loadFixture<{ keys: KeyedNoteReport[] }>("ingest-response.json").keys[0];
    const note = typed<KeyedNoteReport>(rustNote);
    expect(keys(note)).toEqual(keys(rustNote));
    const primer = typed<ProjectPrimerResponse>(loadFixture<ProjectPrimerResponse>("project-primer.json"));
    expect(primer.primer).not.toBeNull();
    const lineage = typed<LineageResponse>(loadFixture<LineageResponse>("lineage-response.json"));
    expect(keys(typed<LineageResponse["lineage"][number]>(lineage.lineage[0]))).toEqual(keys(lineage.lineage[0]));
    const hit = loadFixture<{ hits: SearchHit[] }>("search-response.json").hits[0];
    expect(keys(typed<SearchHit>(hit))).toEqual(keys(hit));
});
