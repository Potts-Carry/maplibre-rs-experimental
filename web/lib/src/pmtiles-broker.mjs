// Cross-worker PMTiles metadata range broker for single-threaded browser builds.
// Safe to import from main-thread modules, dedicated workers, and Node unit tests.

/**
 * Returns true when a `Cache-Control` header forbids storing the response (`no-store`).
 * @param {string | null | undefined} cacheControl
 * @returns {boolean}
 */
export function hasNoStoreCacheControl(cacheControl) {
    if (typeof cacheControl !== "string" || cacheControl.length === 0) {
        return false;
    }
    for (const part of cacheControl.split(",")) {
        const token = part.trim().split("=")[0].trim().toLowerCase();
        if (token === "no-store") {
            return true;
        }
    }
    return false;
}

/**
 * Builds a canonical cache/coalescing key incorporating URL, byte range, and request headers.
 * @param {string} url
 * @param {number} offset
 * @param {number} length
 * @param {Array<[string, string]>} [headers=[]]
 * @returns {string}
 */
export function canonicalRangeKey(url, offset, length, headers = []) {
    let key = `${url}#${offset}-${length}`;
    if (Array.isArray(headers) && headers.length > 0) {
        const normalized = headers
            .map(([name, value]) => [String(name).toLowerCase(), String(value)])
            .sort((a, b) => (a[0] === b[0] ? (a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0) : (a[0] < b[0] ? -1 : 1)));
        for (const [name, value] of normalized) {
            key += `|${name}:${value}`;
        }
    }
    return key;
}

/** How long a server may send nothing before a request to it fails, in milliseconds. */
const PATIENCE_MS = 30_000;

/**
 * What `answer` comes to, unless it takes longer than `patienceMs`: then `request` is aborted
 * and the returned promise rejects.
 * @template T
 * @param {Promise<T>} answer
 * @param {number} patienceMs
 * @param {AbortController} request
 * @returns {Promise<T>}
 */
function unlessSilent(answer, patienceMs, request) {
    return new Promise((resolve, reject) => {
        const timer = AbortSignal.timeout(patienceMs);
        const late = () => {
            reject(new Error(`the server sent nothing for ${patienceMs} ms`));
            request.abort();
        };
        timer.addEventListener("abort", late, {once: true});
        answer.then(resolve, reject).finally(() => timer.removeEventListener("abort", late));
    });
}

/**
 * The body of `response`, whose server may pause for `patienceMs` between any two pieces.
 * @param {Response} response
 * @param {number} patienceMs
 * @param {AbortController} request
 * @returns {Promise<ArrayBuffer>}
 */
async function readBody(response, patienceMs, request) {
    const reader = response.body?.getReader?.();
    if (!reader) {
        return unlessSilent(response.arrayBuffer(), patienceMs, request);
    }
    /** @type {Uint8Array[]} */
    const pieces = [];
    let length = 0;
    for (;;) {
        const {done, value} = await unlessSilent(reader.read(), patienceMs, request);
        if (done) break;
        pieces.push(value);
        length += value.byteLength;
    }
    const body = new Uint8Array(length);
    let at = 0;
    for (const piece of pieces) {
        body.set(piece, at);
        at += piece.byteLength;
    }
    return body.buffer;
}

/**
 * @typedef {Object} BrokerRangeResult
 * @property {number} status
 * @property {string} statusText
 * @property {string | null} etag
 * @property {boolean} noStore
 * @property {string | null} [retryAfter] The `Retry-After` header of an answer that failed.
 * @property {string | null} [date] The server's time at that answer.
 * @property {ArrayBuffer} buffer
 */

/**
 * Creates a bounded, credential-isolated, in-flight coalescing metadata range broker shared
 * across isolated single-threaded workers (render worker + tile worker pool).
 *
 * @param {{
 *   fetchFn?: typeof fetch,
 *   maxEntries?: number,
 *   maxBytes?: number,
 *   patienceMs?: number,
 * }} [options]
 */
export function createPmtilesMetadataBroker(options = {}) {
    const fetchFn = options.fetchFn ?? globalThis.fetch?.bind(globalThis);
    const maxEntries = Math.max(1, Number(options.maxEntries ?? 64));
    const maxBytes = Math.max(1024, Number(options.maxBytes ?? 2 * 1024 * 1024));
    const patienceMs = Number(options.patienceMs ?? PATIENCE_MS);

    /** @type {Map<string, { url: string, status: number, statusText: string, etag: string | null, bytes: ArrayBuffer }>} */
    const cache = new Map();
    /** @type {Map<string, Promise<BrokerRangeResult>>} */
    const inFlight = new Map();
    let totalBytes = 0;

    const evictIfNeeded = (incomingBytes) => {
        while (
            cache.size > 0
            && (cache.size >= maxEntries || totalBytes + incomingBytes > maxBytes)
        ) {
            const oldestKey = cache.keys().next().value;
            const oldest = cache.get(oldestKey);
            cache.delete(oldestKey);
            if (oldest) {
                totalBytes = Math.max(0, totalBytes - oldest.bytes.byteLength);
            }
        }
    };

    /**
     * @param {{ url: string, offset: number, length: number, headers?: Array<[string, string]> }} req
     * @returns {Promise<BrokerRangeResult>}
     */
    const requestRange = (req) => {
        const url = String(req.url);
        const offset = Number(req.offset);
        const length = Number(req.length);
        const headers = Array.isArray(req.headers) ? req.headers : [];
        const key = canonicalRangeKey(url, offset, length, headers);

        const cached = cache.get(key);
        if (cached) {
            cache.delete(key);
            cache.set(key, cached);
            return Promise.resolve({
                status: cached.status,
                statusText: cached.statusText,
                etag: cached.etag,
                noStore: false,
                buffer: cached.bytes.slice(0),
            });
        }

        const existing = inFlight.get(key);
        if (existing) {
            return existing.then(res => ({
                ...res,
                buffer: res.buffer.slice(0),
            }));
        }

        if (typeof fetchFn !== "function") {
            return Promise.reject(new Error("fetch is unavailable in PMTiles metadata broker"));
        }

        const reqHeaders = new Headers();
        for (const [name, value] of headers) {
            reqHeaders.set(name, value);
        }
        const end = offset + Math.max(0, length - 1);
        reqHeaders.set("Range", `bytes=${offset}-${end}`);

        const promise = (async () => {
            try {
                const request = new AbortController();
                const response = await unlessSilent(
                    fetchFn(url, {method: "GET", headers: reqHeaders, signal: request.signal}),
                    patienceMs,
                    request,
                );
                const status = response.status;
                const statusText = response.statusText ?? "";
                const etag = response.headers?.get?.("etag") ?? null;
                const cacheControl = response.headers?.get?.("cache-control") ?? null;
                const noStore = hasNoStoreCacheControl(cacheControl);
                const buffer = response.ok
                    ? await readBody(response, patienceMs, request)
                    : new ArrayBuffer(0);
                if (response.ok && !noStore && buffer.byteLength <= maxBytes) {
                    const existingCached = cache.get(key);
                    if (existingCached) {
                        cache.delete(key);
                        totalBytes = Math.max(0, totalBytes - existingCached.bytes.byteLength);
                    }
                    evictIfNeeded(buffer.byteLength);
                    cache.set(key, {
                        url,
                        status,
                        statusText,
                        etag,
                        bytes: buffer.slice(0),
                    });
                    totalBytes += buffer.byteLength;
                }
                const retryAfter = response.ok ? null : response.headers?.get?.("retry-after") ?? null;
                const date = retryAfter === null ? null : response.headers?.get?.("date") ?? null;
                return {status, statusText, etag, noStore, retryAfter, date, buffer};
            } finally {
                if (inFlight.get(key) === promise) {
                    inFlight.delete(key);
                }
            }
        })();

        inFlight.set(key, promise);
        return promise.then(res => ({
            ...res,
            buffer: res.buffer.slice(0),
        }));
    };

    /** @param {string} url */
    const invalidate = (url) => {
        for (const [key, entry] of cache) {
            if (entry.url === url) {
                cache.delete(key);
                totalBytes = Math.max(0, totalBytes - entry.bytes.byteLength);
            }
        }
    };

    const clear = () => {
        cache.clear();
        totalBytes = 0;
    };

    /**
     * Handles a worker broker message (`pmtiles_range_req` or `pmtiles_invalidate`).
     * Returns `true` when the message was handled.
     *
     * @param {any} msg
     * @param {(payload: any, transfer?: Transferable[]) => void} reply
     * @returns {boolean}
     */
    const handleWorkerMessage = (msg, reply) => {
        if (!msg || typeof msg !== "object") return false;
        if (msg.type === "pmtiles_invalidate") {
            if (typeof msg.url === "string") {
                invalidate(msg.url);
            }
            return true;
        }
        if (msg.type !== "pmtiles_range_req") {
            return false;
        }
        const reqId = msg.reqId;
        requestRange(msg).then(
            res => {
                const transfer = res.buffer instanceof ArrayBuffer ? [res.buffer] : undefined;
                reply(
                    {
                        type: "pmtiles_range_res",
                        reqId,
                        ok: true,
                        status: res.status,
                        statusText: res.statusText,
                        etag: res.etag,
                        noStore: res.noStore,
                        retryAfter: res.retryAfter ?? null,
                        date: res.date ?? null,
                        buffer: res.buffer,
                    },
                    transfer,
                );
            },
            err => {
                reply({
                    type: "pmtiles_range_res",
                    reqId,
                    ok: false,
                    error: err instanceof Error ? err.message : String(err),
                });
            },
        );
        return true;
    };

    return {
        requestRange,
        invalidate,
        clear,
        handleWorkerMessage,
        stats() {
            return {
                entries: cache.size,
                bytes: totalBytes,
                inFlight: inFlight.size,
            };
        },
    };
}

/**
 * Installs worker-side PMTiles broker hooks onto `scope` once enabled by the host.
 * @param {any} scope
 * @param {(msg: unknown) => void} postToHost
 */
export function createWorkerPmtilesBrokerClient(scope, postToHost) {
    let nextReqId = 1;
    let enabled = false;
    /** @type {Map<number, { resolve: (val: any) => void, reject: (err: any) => void }>} */
    const pending = new Map();

    const enable = () => {
        if (enabled) return;
        enabled = true;
        scope.__maplibrePmtilesRange = (url, offset, length, headers) => {
            const reqId = nextReqId++;
            return new Promise((resolve, reject) => {
                pending.set(reqId, {resolve, reject});
                postToHost({
                    type: "pmtiles_range_req",
                    reqId,
                    url,
                    offset,
                    length,
                    headers: Array.isArray(headers) ? headers : [],
                });
            });
        };
        scope.__maplibrePmtilesInvalidate = (url) => {
            postToHost({type: "pmtiles_invalidate", url});
        };
    };

    const handleMessage = (msg) => {
        if (!msg || msg.type !== "pmtiles_range_res") {
            return false;
        }
        const entry = pending.get(msg.reqId);
        if (!entry) {
            return true;
        }
        pending.delete(msg.reqId);
        if (msg.ok) {
            entry.resolve({
                status: msg.status,
                statusText: msg.statusText,
                etag: msg.etag ?? null,
                noStore: Boolean(msg.noStore),
                retryAfter: msg.retryAfter ?? null,
                date: msg.date ?? null,
                buffer: msg.buffer,
            });
        } else {
            entry.reject(new Error(msg.error ?? "PMTiles range broker failed"));
        }
        return true;
    };

    const reset = () => {
        enabled = false;
        delete scope.__maplibrePmtilesRange;
        delete scope.__maplibrePmtilesInvalidate;
        for (const entry of pending.values()) {
            entry.reject(new Error("PMTiles range broker closed"));
        }
        pending.clear();
    };

    return {
        enable,
        handleMessage,
        reset,
        get pendingSize() {
            return pending.size;
        },
    };
}
