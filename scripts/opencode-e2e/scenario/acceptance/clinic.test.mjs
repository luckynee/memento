import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const projectDirectory = process.env.ACCEPTANCE_PROJECT;
const scratchDirectory = process.env.ACCEPTANCE_TMP ?? tmpdir();
const appointment = { doctorName: "Dr. Rahman", patientName: "Maya Tan", date: "2030-05-14", time: "09:30" };

let server;
let createdAppointment;

function freePort() {
    return new Promise((resolve, reject) => {
        const probe = createServer();
        probe.on("error", reject);
        probe.listen(0, "127.0.0.1", () => {
            const { port } = probe.address();
            probe.close(() => resolve(port));
        });
    });
}

function stopServer(child) {
    return new Promise((resolve) => {
        if (child.exitCode !== null || child.signalCode !== null) {
            resolve();
            return;
        }
        child.once("exit", () => resolve());
        child.kill("SIGTERM");
    });
}

async function startServer(databasePath) {
    const port = await freePort();
    const child = spawn(process.execPath, ["src/server.mjs"], {
        cwd: projectDirectory,
        env: { ...process.env, PORT: String(port), DB_PATH: databasePath },
        stdio: ["ignore", "pipe", "pipe"],
    });
    let stderr = "";
    child.stderr.on("data", (chunk) => {
        stderr += chunk;
    });
    const base = `http://127.0.0.1:${port}`;
    const deadline = Date.now() + 30000;
    while (Date.now() < deadline) {
        if (child.exitCode !== null || child.signalCode !== null) {
            throw new Error(`server exited early: ${stderr.slice(-500)}`);
        }
        try {
            const response = await fetch(`${base}/api/health`);
            if (response.status === 200) {
                return { base, stop: () => stopServer(child) };
            }
        } catch {
        }
        await new Promise((resolve) => setTimeout(resolve, 200));
    }
    child.kill("SIGTERM");
    throw new Error(`server did not become healthy: ${stderr.slice(-500)}`);
}

async function request(base, method, path, body) {
    const response = await fetch(`${base}${path}`, {
        method,
        headers: body === undefined ? {} : { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await response.text();
    let json;
    try {
        json = JSON.parse(text);
    } catch {
        json = undefined;
    }
    return { status: response.status, headers: response.headers, text, json };
}

before(async () => {
    server = await startServer(join(mkdtempSync(join(scratchDirectory, "clinic-")), "clinic.db"));
});

after(async () => {
    await server?.stop();
});

test("health endpoint reports ok", async () => {
    const response = await request(server.base, "GET", "/api/health");
    assert.equal(response.status, 200);
    assert.equal(response.json?.ok, true);
});

test("home page is served as HTML", async () => {
    const response = await request(server.base, "GET", "/");
    assert.equal(response.status, 200);
    assert.match(response.headers.get("content-type") ?? "", /text\/html/);
});

test("creating an appointment returns it with an id", async () => {
    const response = await request(server.base, "POST", "/api/appointments", appointment);
    assert.ok([200, 201].includes(response.status), response.text);
    assert.ok(response.json?.id !== undefined && response.json?.id !== null);
    assert.equal(response.json.patientName, appointment.patientName);
    createdAppointment = response.json;
});

test("appointment list includes the created appointment", async () => {
    const response = await request(server.base, "GET", "/api/appointments");
    assert.equal(response.status, 200);
    assert.ok(Array.isArray(response.json));
    assert.ok(response.json.some((row) => row.id === createdAppointment.id));
});

test("an invalid date is rejected with 400 and an error message", async () => {
    const response = await request(server.base, "POST", "/api/appointments", { ...appointment, date: "not-a-date" });
    assert.equal(response.status, 400);
    assert.equal(typeof response.json?.error, "string");
});

test("cancelling an appointment updates its status", async () => {
    const response = await request(server.base, "PATCH", `/api/appointments/${createdAppointment.id}`, { status: "cancelled" });
    assert.equal(response.status, 200, response.text);
    assert.equal(response.json.status, "cancelled");
});

test("patching an unknown appointment returns 404", async () => {
    const response = await request(server.base, "PATCH", "/api/appointments/does-not-exist", { status: "cancelled" });
    assert.equal(response.status, 404);
});

test("items can be created and their quantity updated", async () => {
    const createdItem = await request(server.base, "POST", "/api/items", { name: "Gauze pads", quantity: 4, reorderLevel: 2 });
    assert.ok([200, 201].includes(createdItem.status), createdItem.text);
    const updated = await request(server.base, "PATCH", `/api/items/${createdItem.json.id}`, { quantity: 9 });
    assert.equal(updated.status, 200, updated.text);
    const listing = await request(server.base, "GET", "/api/items");
    const row = listing.json.find((item) => item.id === createdItem.json.id);
    assert.equal(row?.quantity, 9);
});

test("export returns CSV that contains the appointments", async () => {
    const response = await request(server.base, "GET", "/api/export");
    assert.equal(response.status, 200);
    assert.match(response.headers.get("content-type") ?? "", /text\/csv/);
    assert.match(response.text, /Maya Tan/);
});

test("data survives a server restart", async () => {
    const databasePath = join(mkdtempSync(join(scratchDirectory, "persist-")), "clinic.db");
    const first = await startServer(databasePath);
    const saved = await request(first.base, "POST", "/api/appointments", {
        doctorName: "Dr. Lim",
        patientName: "Ken Ong",
        date: "2030-06-01",
        time: "14:00",
    });
    assert.ok([200, 201].includes(saved.status), saved.text);
    await first.stop();
    const second = await startServer(databasePath);
    try {
        const listing = await request(second.base, "GET", "/api/appointments");
        assert.ok(listing.json.some((row) => row.id === saved.json.id));
    } finally {
        await second.stop();
    }
});
