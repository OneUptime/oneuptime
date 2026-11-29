process.env.ONEUPTIME_URL = "http://127.0.0.1:1";
process.env.ONEUPTIME_API_KEY = "test-key";
process.env.CLUSTER_NAME = "test-cluster";
process.env.LOG_LEVEL = "error";

const assert = require("node:assert/strict");
const http = require("node:http");
const zlib = require("node:zlib");
const test = require("node:test");
const {
  default: OTLPBatcher,
  computeExportRetryDelayMs,
  parseRetryAfterMs,
} = require("../build/dist/OTLPBatcher");
const { LogStream, MAX_LINE_BYTES } = require("../build/dist/LogStream");

function makeEntry(body, overrides = {}) {
  return {
    timestampNanos: "1700000000000000000",
    body,
    stream: "stdout",
    namespace: "payments",
    podName: "api-123",
    podUID: "pod-uid",
    containerName: "api",
    nodeName: "worker-1",
    serviceName: "api",
    labels: { app: "api" },
    ...overrides,
  };
}

function startStubServer(handler) {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      const chunks = [];
      req.on("data", (c) => {
        chunks.push(c);
      });
      req.on("end", () => {
        handler(req, res, Buffer.concat(chunks));
      });
    });
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({
        url: `http://127.0.0.1:${addr.port}/otlp/v1/logs`,
        close: () => {
          return new Promise((done) => {
            server.close(() => {
              done();
            });
          });
        },
      });
    });
  });
}

test("OTLPBatcher gzips OTLP payloads and sends Content-Encoding: gzip", async () => {
  const received = [];
  const stub = await startStubServer((req, res, rawBody) => {
    received.push({
      encoding: req.headers["content-encoding"],
      token: req.headers["x-oneuptime-token"],
      json: JSON.parse(zlib.gunzipSync(rawBody).toString("utf8")),
    });
    res.writeHead(200, { "Content-Type": "application/json" });
    res.end("{}");
  });

  try {
    const batcher = new OTLPBatcher({
      endpointUrl: stub.url,
      batchMaxRecords: 10,
      batchMaxMs: 60_000,
    });
    batcher.enqueue(makeEntry("ERROR database timeout"));
    await batcher.flush();

    assert.equal(received.length, 1);
    assert.equal(received[0].encoding, "gzip");
    assert.equal(received[0].token, "test-key");
    const records = received[0].json.resourceLogs[0].scopeLogs[0].logRecords;
    assert.equal(records.length, 1);
    assert.equal(records[0].severityText, "ERROR");
    assert.equal(records[0].severityNumber, 17);
  } finally {
    await stub.close();
  }
});

test("OTLPBatcher reuses cached severity on LogEntry without re-parsing", async () => {
  const received = [];
  const stub = await startStubServer((req, res, rawBody) => {
    received.push(JSON.parse(zlib.gunzipSync(rawBody).toString("utf8")));
    res.writeHead(200);
    res.end("{}");
  });

  try {
    const batcher = new OTLPBatcher({
      endpointUrl: stub.url,
      batchMaxRecords: 10,
      batchMaxMs: 60_000,
    });
    const entry = makeEntry("plain line that would otherwise be INFO", {
      severity: { text: "WARN", number: 13, parsed: true },
    });
    batcher.enqueue(entry);
    await batcher.flush();

    const record = received[0].resourceLogs[0].scopeLogs[0].logRecords[0];
    assert.equal(record.severityText, "WARN");
    assert.equal(record.severityNumber, 13);
  } finally {
    await stub.close();
  }
});

test("OTLPBatcher bounds queued batches and drops oldest under backpressure", async () => {
  const deliveredBodies = [];
  let releaseFirst;
  let requestCount = 0;

  const stub = await startStubServer((req, res, rawBody) => {
    requestCount++;
    const payload = JSON.parse(zlib.gunzipSync(rawBody).toString("utf8"));
    const body = payload.resourceLogs[0].scopeLogs[0].logRecords[0].body.stringValue;
    deliveredBodies.push(body);
    if (requestCount === 1) {
      releaseFirst = () => {
        res.writeHead(200);
        res.end("{}");
      };
      return;
    }
    res.writeHead(200);
    res.end("{}");
  });

  try {
    const batcher = new OTLPBatcher({
      endpointUrl: stub.url,
      maxQueuedBatches: 2,
      maxQueuedBytes: 1024 * 1024,
      batchMaxRecords: 10,
      batchMaxMs: 60_000,
    });

    // Batch 1 starts in flight immediately.
    batcher.enqueue(makeEntry("batch-1"));
    const drainPromise = batcher.flush();
    // Wait until batch-1 hits the server.
    while (!releaseFirst) {
      await new Promise((r) => {
        setTimeout(r, 5);
      });
    }

    // Queue 4 more batches while batch-1 is blocked; maxQueuedBatches=2 drops batch-2 and batch-3.
    for (const label of ["batch-2", "batch-3", "batch-4", "batch-5"]) {
      batcher.enqueue(makeEntry(label));
      void batcher.flush();
    }

    assert.equal(batcher.getQueueDepth(), 2);
    assert.deepEqual(batcher.getDroppedCounts(), { batches: 2, records: 2 });

    releaseFirst();
    await drainPromise;
    // Wait for any chained drain pass.
    await batcher.flush();

    assert.deepEqual(deliveredBodies, ["batch-1", "batch-4", "batch-5"]);
  } finally {
    await stub.close();
  }
});

test("OTLPBatcher retries 429 honoring Retry-After and drops permanent 400", async () => {
  let attempts = 0;
  const stub = await startStubServer((req, res) => {
    attempts++;
    if (attempts === 1) {
      res.writeHead(429, { "Retry-After": "1" });
      res.end("slow down");
      return;
    }
    res.writeHead(200);
    res.end("{}");
  });

  try {
    const batcher = new OTLPBatcher({
      endpointUrl: stub.url,
      maxRetries: 2,
      batchMaxRecords: 10,
      batchMaxMs: 60_000,
    });
    const startedAt = Date.now();
    batcher.enqueue(makeEntry("hello"));
    await batcher.flush();

    assert.equal(attempts, 2);
    assert.ok(Date.now() - startedAt >= 900);
  } finally {
    await stub.close();
  }

  let permanentAttempts = 0;
  const stub400 = await startStubServer((req, res) => {
    permanentAttempts++;
    res.writeHead(400);
    res.end("bad payload");
  });
  try {
    const batcher = new OTLPBatcher({
      endpointUrl: stub400.url,
      maxRetries: 2,
      batchMaxRecords: 10,
      batchMaxMs: 60_000,
    });
    batcher.enqueue(makeEntry("bad"));
    await batcher.flush();
    assert.equal(permanentAttempts, 1);
  } finally {
    await stub400.close();
  }
});

test("parseRetryAfterMs and computeExportRetryDelayMs clamp and jitter delays", () => {
  assert.equal(parseRetryAfterMs("3"), 3_000);
  assert.equal(parseRetryAfterMs("0"), 1_000);
  assert.equal(parseRetryAfterMs("999999"), 300_000);
  assert.equal(parseRetryAfterMs(undefined), null);

  const d1 = computeExportRetryDelayMs(0, 4_000);
  assert.ok(d1 >= 4_000 && d1 <= 5_000);
  const d2 = computeExportRetryDelayMs(2, null);
  assert.ok(d2 >= 1_500 && d2 <= 2_500);
});

test("LogStream caps unterminated carry buffer at MAX_LINE_BYTES and resumes at next newline", async () => {
  const enqueued = [];
  let capturedWritable = null;
  const controller = new AbortController();
  const logClient = {
    log: async (_ns, _pod, _container, writable) => {
      capturedWritable = writable;
      return controller;
    },
  };
  const context = {
    namespace: "payments",
    podName: "api-123",
    podUID: "pod-uid",
    containerName: "api",
    nodeName: "worker-1",
    labels: { app: "api" },
    serviceName: "api",
  };

  const stream = new LogStream(
    {},
    context,
    {
      enqueue: (entry) => {
        enqueued.push(entry);
      },
    },
    logClient,
  );

  stream.start();
  await new Promise((r) => {
    setImmediate(r);
  });

  // Stream 2x MAX_LINE_BYTES with no newline, then a newline and a normal line.
  const hugePrefix = "2026-04-22T10:12:33.000000000Z " + "a".repeat(MAX_LINE_BYTES + 1000);
  capturedWritable.write(hugePrefix);
  capturedWritable.write("b".repeat(MAX_LINE_BYTES));
  capturedWritable.write("\n2026-04-22T10:12:34.000000000Z recovered-line\n");
  stream.stop();

  assert.equal(enqueued.length, 2);
  assert.ok(enqueued[0].body.length <= MAX_LINE_BYTES);
  assert.equal(enqueued[1].body, "recovered-line");
});
