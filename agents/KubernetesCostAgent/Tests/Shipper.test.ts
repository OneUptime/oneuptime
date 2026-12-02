import { ONEUPTIME_PORT } from "./TestEnv";
import * as assert from "assert";
import * as http from "http";
import * as zlib from "zlib";
import { after, before, beforeEach, test } from "node:test";
import {
  Shipper,
  computeCostRetryDelayMs,
  isRetryableCostStatus,
  parseCostRetryAfterMs,
} from "../Shipper";
import {
  KubernetesCostAllocationIngestRow,
  KubernetesCostIngestPayload,
  ShipperStatus,
} from "../Types";

/*
 * Local HTTP stub playing OneUptime's /telemetry/kubernetes-cost/ingest
 * endpoint.
 * TestEnv pins SHIP_BATCH_SIZE=2 and EXPORT_MAX_RETRIES=2 so chunking and
 * retry exhaustion are testable with tiny inputs and sub-second backoffs.
 */

interface RecordedRequest {
  path: string;
  token: string;
  contentEncoding: string;
  payload: KubernetesCostIngestPayload;
}

interface ScriptedReply {
  status: number;
  retryAfter?: string | undefined;
}

let server: http.Server;
let recorded: Array<RecordedRequest> = [];
/*
 * Status codes (or { status, retryAfter } replies) to answer, consumed one per
 * request; when exhausted every request answers 200.
 */
let statusScript: Array<number | ScriptedReply> = [];

before(async (): Promise<void> => {
  server = http.createServer(
    (req: http.IncomingMessage, res: http.ServerResponse): void => {
      const chunks: Array<Buffer> = [];
      req.on("data", (chunk: Buffer): void => {
        chunks.push(chunk);
      });
      req.on("end", (): void => {
        const raw: Buffer = Buffer.concat(chunks);
        const contentEncoding: string = String(
          req.headers["content-encoding"] || "",
        ).toLowerCase();
        const bodyBuffer: Buffer =
          contentEncoding === "gzip" ? zlib.gunzipSync(raw) : raw;
        recorded.push({
          path: req.url || "",
          token: (req.headers["x-oneuptime-token"] as string) || "",
          contentEncoding,
          payload: JSON.parse(
            bodyBuffer.toString("utf8"),
          ) as KubernetesCostIngestPayload,
        });
        const nextReply: number | ScriptedReply | undefined =
          statusScript.shift();
        const status: number =
          typeof nextReply === "number" ? nextReply : nextReply?.status ?? 200;
        const retryAfter: string | undefined =
          typeof nextReply === "object" ? nextReply.retryAfter : undefined;
        res.writeHead(status, {
          "Content-Type": "application/json",
          ...(retryAfter ? { "Retry-After": retryAfter } : {}),
        });
        res.end(status === 200 ? "{}" : JSON.stringify({ error: "nope" }));
      });
    },
  );
  await new Promise<void>((resolve: () => void): void => {
    server.listen(ONEUPTIME_PORT, "127.0.0.1", resolve);
  });
});

after(async (): Promise<void> => {
  await new Promise<void>((resolve: () => void): void => {
    server.close((): void => {
      resolve();
    });
  });
});

beforeEach((): void => {
  recorded = [];
  statusScript = [];
});

function makeRows(count: number): Array<KubernetesCostAllocationIngestRow> {
  const rows: Array<KubernetesCostAllocationIngestRow> = [];
  for (let i: number = 0; i < count; i++) {
    rows.push({
      windowStart: "2026-07-24T10:00:00Z",
      windowEnd: "2026-07-24T11:00:00Z",
      namespace: `ns-${i}`,
      totalCost: i,
    });
  }
  return rows;
}

test("ships rows chunked at SHIP_BATCH_SIZE with cluster, currency and token", async (): Promise<void> => {
  const shipper: Shipper = new Shipper();
  await shipper.ship(makeRows(5));

  // 5 rows at batch size 2 → chunks of 2, 2, 1.
  assert.strictEqual(recorded.length, 3);
  assert.deepStrictEqual(
    recorded.map((request: RecordedRequest): number => {
      return request.payload.allocations.length;
    }),
    [2, 2, 1],
  );

  for (const request of recorded) {
    assert.strictEqual(request.path, "/telemetry/kubernetes-cost/ingest");
    assert.strictEqual(request.token, "test-ingestion-key");
    assert.strictEqual(request.payload.clusterName, "test-cluster");
    assert.strictEqual(request.payload.currency, "USD");
  }

  /*
   * Every chunk of one window carries the same shipment id and its own index,
   * which is what lets the server accept the whole window instead of dropping
   * everything after the first chunk.
   */
  const shipmentIds: Array<string | undefined> = recorded.map(
    (request: RecordedRequest): string | undefined => {
      return request.payload.shipmentId;
    },
  );
  assert.strictEqual(new Set(shipmentIds).size, 1);
  assert.ok(shipmentIds[0]);
  assert.deepStrictEqual(
    recorded.map((request: RecordedRequest): number | undefined => {
      return request.payload.shipmentChunk;
    }),
    [0, 1, 2],
  );

  // Chunks preserve row order end-to-end.
  const shippedNamespaces: Array<string> = recorded.flatMap(
    (request: RecordedRequest): Array<string> => {
      return request.payload.allocations.map(
        (row: KubernetesCostAllocationIngestRow): string => {
          return row.namespace || "";
        },
      );
    },
  );
  assert.deepStrictEqual(shippedNamespaces, [
    "ns-0",
    "ns-1",
    "ns-2",
    "ns-3",
    "ns-4",
  ]);

  const status: ShipperStatus = shipper.status();
  assert.ok(status.lastShipOkAtMs > 0);
  assert.strictEqual(status.lastShipError, null);
  assert.strictEqual(shipper.lastError(), null);
});

/*
 * #9633 / #9634: every chunk says which engine priced its rows and where
 * the engine's prices come from, so the server can stamp it on each row
 * and the pages can say it beside the figures.
 */
test("every chunk says which engine priced the rows, and how", async (): Promise<void> => {
  const shipper: Shipper = new Shipper();
  await shipper.ship(makeRows(3), {
    engine: "Kubecost",
    service: "kubecost/kubecost-cost-analyzer",
    bundledEngineUnused: true,
    pricingSource: "list-prices",
    pricingProvider: "AWS",
  });

  assert.strictEqual(recorded.length, 2);

  for (const request of recorded) {
    assert.deepStrictEqual(request.payload.costEngine, {
      engine: "Kubecost",
      service: "kubecost/kubecost-cost-analyzer",
      bundledEngineUnused: true,
      pricingSource: "list-prices",
      pricingProvider: "AWS",
    });
  }
});

test("a shipment with no engine to name sends none, as before", async (): Promise<void> => {
  const shipper: Shipper = new Shipper();
  await shipper.ship(makeRows(1));

  assert.strictEqual(recorded.length, 1);
  assert.ok(!("costEngine" in recorded[0]!.payload));
});

test("retries a transient 5xx and succeeds", async (): Promise<void> => {
  statusScript = [500]; // first request fails, retry succeeds
  const shipper: Shipper = new Shipper();
  await shipper.ship(makeRows(1));

  assert.strictEqual(recorded.length, 2);
  assert.strictEqual(shipper.lastError(), null);
});

test("throws after retries are exhausted", async (): Promise<void> => {
  // EXPORT_MAX_RETRIES=2 → 3 attempts total, all fail.
  statusScript = [500, 500, 500];
  const shipper: Shipper = new Shipper();

  await assert.rejects(shipper.ship(makeRows(1)), /HTTP 500/);
  assert.strictEqual(recorded.length, 3);
  assert.match(shipper.lastError() || "", /HTTP 500/);
});

test("does not retry a 401 (invalid ingestion key)", async (): Promise<void> => {
  statusScript = [401];
  const shipper: Shipper = new Shipper();

  await assert.rejects(shipper.ship(makeRows(1)), /ingestion token|401/i);
  assert.strictEqual(recorded.length, 1);
});

test("a failing later chunk aborts the ship so the window is retried whole", async (): Promise<void> => {
  // 6 rows → 3 chunks. Chunk 1 OK; chunk 2 fails through all 3 attempts.
  statusScript = [200, 500, 500, 500];
  const shipper: Shipper = new Shipper();

  await assert.rejects(shipper.ship(makeRows(6)), /HTTP 500/);
  // 1 success + 3 failed attempts; the third chunk is never sent.
  assert.strictEqual(recorded.length, 4);
});

/*
 * status() reports what the shipper did, and nothing more. It used to also
 * render a verdict — healthy() — which read "never shipped, never failed"
 * as healthy, i.e. as healthy forever on an agent whose poller could not
 * get it a single row. Health.ts owns that judgement now, because it is the
 * only place that can see the poller too.
 */

test("a brand new shipper reports never-shipped rather than a verdict", (): void => {
  const status: ShipperStatus = new Shipper().status();

  assert.strictEqual(status.lastShipOkAtMs, 0);
  assert.strictEqual(status.lastShipError, null);
});

test("status records the failure after retries are exhausted", async (): Promise<void> => {
  statusScript = [500, 500, 500];
  const shipper: Shipper = new Shipper();

  await assert.rejects(shipper.ship(makeRows(1)), /HTTP 500/);

  const status: ShipperStatus = shipper.status();
  assert.strictEqual(status.lastShipOkAtMs, 0);
  assert.match(status.lastShipError || "", /HTTP 500/);
});

test("a recovered ship clears the error and stamps the success", async (): Promise<void> => {
  statusScript = [500]; // First attempt fails, the retry lands.
  const shipper: Shipper = new Shipper();
  const before: number = Date.now();

  await shipper.ship(makeRows(1));

  const status: ShipperStatus = shipper.status();
  assert.ok(status.lastShipOkAtMs >= before);
  assert.strictEqual(status.lastShipError, null);
});

/*
 * #9969: a later reading of a window shipped before says it is one, on every
 * chunk, so the server brings what it holds in line with it rather than skip
 * a window it has.
 */
test("a correction says so on every chunk, under an identity of its own", async (): Promise<void> => {
  const shipper: Shipper = new Shipper();

  await shipper.ship(makeRows(3));
  const firstId: string | undefined = recorded[0]!.payload.shipmentId;
  // A first reading never says it is a correction.
  for (const request of recorded) {
    assert.strictEqual(request.payload.correction, undefined);
  }

  recorded = [];
  await shipper.ship(makeRows(3), undefined, { correction: true });

  assert.strictEqual(recorded.length, 2);
  for (const request of recorded) {
    assert.strictEqual(request.payload.correction, true);
    assert.ok(request.payload.shipmentId);
    assert.notStrictEqual(request.payload.shipmentId, firstId);
  }
  assert.strictEqual(
    new Set(
      recorded.map((request: RecordedRequest): string | undefined => {
        return request.payload.shipmentId;
      }),
    ).size,
    1,
  );
  assert.deepStrictEqual(
    recorded.map((request: RecordedRequest): number | undefined => {
      return request.payload.shipmentChunk;
    }),
    [0, 1],
  );
});

test("a correction OneUptime refuses fails the ship, so the poller sends it again", async (): Promise<void> => {
  statusScript = [500, 500, 500];
  const shipper: Shipper = new Shipper();

  await assert.rejects(
    shipper.ship(makeRows(1), undefined, { correction: true }),
    /HTTP 500/,
  );
});

test("ships gzip-compressed JSON with Content-Encoding: gzip", async (): Promise<void> => {
  const shipper: Shipper = new Shipper();
  await shipper.ship(makeRows(2));

  assert.strictEqual(recorded.length, 1);
  assert.strictEqual(recorded[0]!.contentEncoding, "gzip");
  assert.strictEqual(recorded[0]!.payload.allocations.length, 2);
});

test("does not retry permanent 4xx errors (400, 403, 413, 422)", async (): Promise<void> => {
  for (const status of [400, 403, 413, 422]) {
    recorded = [];
    statusScript = [status];
    const shipper: Shipper = new Shipper();

    await assert.rejects(
      shipper.ship(makeRows(1)),
      new RegExp(`HTTP ${status}`),
    );
    assert.strictEqual(
      recorded.length,
      1,
      `HTTP ${status} must not be retried`,
    );
  }
});

test("retries 429 with Retry-After and succeeds", async (): Promise<void> => {
  statusScript = [{ status: 429, retryAfter: "1" }];
  const shipper: Shipper = new Shipper();
  const startedAt: number = Date.now();

  await shipper.ship(makeRows(1));

  const elapsedMs: number = Date.now() - startedAt;
  assert.strictEqual(recorded.length, 2);
  assert.ok(elapsedMs >= 900, `expected Retry-After >= 1s, got ${elapsedMs}ms`);
});

test("retry status classification and jittered backoff helpers", (): void => {
  assert.strictEqual(isRetryableCostStatus(408), true);
  assert.strictEqual(isRetryableCostStatus(429), true);
  assert.strictEqual(isRetryableCostStatus(500), true);
  assert.strictEqual(isRetryableCostStatus(503), true);
  assert.strictEqual(isRetryableCostStatus(400), false);
  assert.strictEqual(isRetryableCostStatus(403), false);
  assert.strictEqual(isRetryableCostStatus(413), false);

  assert.strictEqual(parseCostRetryAfterMs("5"), 5_000);
  assert.strictEqual(parseCostRetryAfterMs("0"), 1_000);
  assert.strictEqual(parseCostRetryAfterMs("999999"), 300_000);
  assert.strictEqual(parseCostRetryAfterMs(undefined), null);

  const retryAfterDelay: number = computeCostRetryDelayMs(0, 4_000);
  assert.ok(retryAfterDelay >= 4_000 && retryAfterDelay <= 5_000);

  const expDelay: number = computeCostRetryDelayMs(2, null);
  assert.ok(expDelay >= 1_500 && expDelay <= 2_500);
});
