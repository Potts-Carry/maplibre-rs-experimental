import test from "node:test";
import assert from "node:assert/strict";
import {
    canonicalRangeKey,
    createPmtilesMetadataBroker,
    createWorkerPmtilesBrokerClient,
    hasNoStoreCacheControl,
} from "../src/pmtiles-broker.mjs";

const makeBytes = (text) => new TextEncoder().encode(text).buffer;

const makeResponse = (bytes, {status = 206, statusText = "Partial Content", etag = null, cacheControl = null} = {}) => {
    const hdrs = new Map();
    if (etag !== null) hdrs.set("etag", etag);
    if (cacheControl !== null) hdrs.set("cache-control", cacheControl);
    return {
        ok: status >= 200 && status < 300,
        status,
        statusText,
        headers: {
            get(name) {
                return hdrs.get(String(name).toLowerCase()) ?? null;
            },
        },
        async arrayBuffer() {
            return bytes.slice(0);
        },
    };
};

test("hasNoStoreCacheControl detects no-store directives case-insensitively", () => {
    assert.equal(hasNoStoreCacheControl(null), false);
    assert.equal(hasNoStoreCacheControl("public, max-age=3600"), false);
    assert.equal(hasNoStoreCacheControl("private, max-age=60"), false);
    assert.equal(hasNoStoreCacheControl("no-store"), true);
    assert.equal(hasNoStoreCacheControl("private, No-Store, max-age=0"), true);
});

test("canonicalRangeKey normalizes header case and order while isolating distinct credentials", () => {
    const k1 = canonicalRangeKey("https://ex.test/a.pmtiles", 0, 127, [["Authorization", "Bearer A"], ["X-Env", "1"]]);
    const k2 = canonicalRangeKey("https://ex.test/a.pmtiles", 0, 127, [["x-env", "1"], ["authorization", "Bearer A"]]);
    const k3 = canonicalRangeKey("https://ex.test/a.pmtiles", 0, 127, [["Authorization", "Bearer B"]]);
    assert.equal(k1, k2);
    assert.notEqual(k1, k3);
});

test("broker coalesces concurrent multi-worker header/root reads and serves warm workers from cache", async () => {
    let calls = 0;
    let releaseFirst = () => {};
    const firstGate = new Promise(resolve => {
        releaseFirst = resolve;
    });
    const observedRanges = [];

    const broker = createPmtilesMetadataBroker({
        fetchFn: async (url, init) => {
            calls++;
            const range = init.headers.get("Range");
            observedRanges.push(`${url}#${range}`);
            if (calls === 1) {
                await firstGate;
            }
            return makeResponse(makeBytes(`payload:${range}`), {etag: "\"rev-1\""});
        },
    });

    // Simulate 6 isolated ST tile workers + 1 render worker requesting header 0-126 concurrently.
    const scopes = Array.from({length: 7}, () => ({}));
    const clients = scopes.map(scope => {
        const client = createWorkerPmtilesBrokerClient(scope, (msg) => {
            broker.handleWorkerMessage(msg, (reply) => {
                client.handleMessage(reply);
            });
        });
        client.enable();
        return client;
    });

    const inflight = scopes.map(s => s.__maplibrePmtilesRange("https://tiles.test/nyc.pmtiles", 0, 127, []));
    assert.equal(calls, 1, "all 7 isolated workers coalesce into one in-flight fetch");
    releaseFirst();
    const results = await Promise.all(inflight);
    for (const res of results) {
        assert.equal(res.status, 206);
        assert.equal(res.etag, "\"rev-1\"");
        assert.equal(res.noStore, false);
        assert.equal(new TextDecoder().decode(res.buffer), "payload:bytes=0-126");
    }

    // Warm read from a respawned worker hits cache with zero network requests.
    const warmScope = {};
    const warmClient = createWorkerPmtilesBrokerClient(warmScope, (msg) => {
        broker.handleWorkerMessage(msg, (reply) => warmClient.handleMessage(reply));
    });
    warmClient.enable();
    const warmRes = await warmScope.__maplibrePmtilesRange("https://tiles.test/nyc.pmtiles", 0, 127, []);
    assert.equal(calls, 1, "warm/respawned worker reuses cached metadata without network I/O");
    assert.equal(new TextDecoder().decode(warmRes.buffer), "payload:bytes=0-126");
    assert.deepEqual(observedRanges, ["https://tiles.test/nyc.pmtiles#bytes=0-126"]);
});

test("an answer that failed carries how long the server asks to be left alone", async () => {
    const headers = {"retry-after": "120", date: "Sun, 06 Nov 1994 08:49:37 GMT"};
    const broker = createPmtilesMetadataBroker({
        fetchFn: async () => ({
            ok: false,
            status: 429,
            statusText: "Too Many Requests",
            headers: {get: name => headers[name] ?? null},
        }),
    });
    const scope = {};
    const client = createWorkerPmtilesBrokerClient(scope, (msg) => {
        broker.handleWorkerMessage(msg, (reply) => client.handleMessage(reply));
    });
    client.enable();
    const res = await scope.__maplibrePmtilesRange("https://tiles.test/busy.pmtiles", 0, 127, []);
    assert.equal(res.status, 429);
    assert.equal(res.retryAfter, "120");
    assert.equal(res.date, "Sun, 06 Nov 1994 08:49:37 GMT");
});

test("broker coalesces concurrent no-store burst without retaining response for subsequent reads", async () => {
    let calls = 0;
    let release = () => {};
    const gate = new Promise(resolve => {
        release = resolve;
    });

    const broker = createPmtilesMetadataBroker({
        fetchFn: async () => {
            calls++;
            if (calls === 1) await gate;
            return makeResponse(makeBytes(`burst-${calls}`), {cacheControl: "no-store"});
        },
    });

    const p1 = broker.requestRange({url: "https://tiles.test/dev.pmtiles", offset: 0, length: 127});
    const p2 = broker.requestRange({url: "https://tiles.test/dev.pmtiles", offset: 0, length: 127});
    assert.equal(calls, 1);
    release();
    const [r1, r2] = await Promise.all([p1, p2]);
    assert.equal(r1.noStore, true);
    assert.equal(r2.noStore, true);
    assert.equal(broker.stats().entries, 0, "no-store response must not be retained");

    const r3 = await broker.requestRange({url: "https://tiles.test/dev.pmtiles", offset: 0, length: 127});
    assert.equal(calls, 2, "subsequent read re-fetches from no-store origin");
    assert.equal(new TextDecoder().decode(r3.buffer), "burst-2");
});

test("broker isolates credentials, supports invalidation, retries after failure, and bounds LRU cache", async () => {
    let calls = 0;
    let failFirst = true;
    const broker = createPmtilesMetadataBroker({
        maxEntries: 2,
        fetchFn: async (url, init) => {
            calls++;
            if (failFirst) {
                failFirst = false;
                throw new Error("network down");
            }
            const auth = init.headers.get("Authorization") ?? "none";
            return makeResponse(makeBytes(`${url}|${auth}|${calls}`), {etag: `"e${calls}"`});
        },
    });

    await assert.rejects(
        () => broker.requestRange({url: "https://tiles.test/a.pmtiles", offset: 0, length: 127}),
        /network down/,
    );
    assert.equal(broker.stats().inFlight, 0, "failed fetch clears in-flight map");

    const a1 = await broker.requestRange({
        url: "https://tiles.test/a.pmtiles",
        offset: 0,
        length: 127,
        headers: [["Authorization", "Bearer A"]],
    });
    const a2 = await broker.requestRange({
        url: "https://tiles.test/a.pmtiles",
        offset: 0,
        length: 127,
        headers: [["Authorization", "Bearer B"]],
    });
    assert.match(new TextDecoder().decode(a1.buffer), /Bearer A/);
    assert.match(new TextDecoder().decode(a2.buffer), /Bearer B/);
    assert.equal(broker.stats().entries, 2);

    // Adding a 3rd entry evicts the LRU entry (Bearer A).
    await broker.requestRange({url: "https://tiles.test/c.pmtiles", offset: 0, length: 127});
    assert.equal(broker.stats().entries, 2);

    // Invalidation evicts cached entries for that URL.
    broker.invalidate("https://tiles.test/a.pmtiles");
    assert.equal(broker.stats().entries, 1);
    const before = calls;
    await broker.requestRange({
        url: "https://tiles.test/a.pmtiles",
        offset: 0,
        length: 127,
        headers: [["Authorization", "Bearer B"]],
    });
    assert.equal(calls, before + 1);
});

test("a server that stops sending fails the range, and the next request asks again", async (t) => {
    // The time limits of Node do not keep its event loop running.
    const alive = setInterval(() => {}, 1000);
    t.after(() => clearInterval(alive));
    const range = {url: "https://tiles.test/silent.pmtiles", offset: 0, length: 4};
    const half = () => new ReadableStream({
        start(body) {
            body.enqueue(new Uint8Array([1, 2]));
        },
    });
    let calls = 0;
    let aborted = 0;
    const broker = createPmtilesMetadataBroker({
        patienceMs: 50,
        fetchFn: (_url, init) => {
            calls += 1;
            init.signal.addEventListener("abort", () => {
                aborted += 1;
            });
            if (calls === 1) return new Promise(() => {});
            if (calls === 2) return Promise.resolve(new Response(half(), {status: 206}));
            return Promise.resolve(new Response(new Uint8Array([1, 2, 3, 4]), {status: 206}));
        },
    });
    await assert.rejects(broker.requestRange(range), /sent nothing for 50 ms/);
    await assert.rejects(broker.requestRange(range), /sent nothing for 50 ms/);
    assert.equal(broker.stats().inFlight, 0);
    const answer = await broker.requestRange(range);
    assert.deepEqual([...new Uint8Array(answer.buffer)], [1, 2, 3, 4]);
    assert.deepEqual([calls, aborted], [3, 2]);
});
