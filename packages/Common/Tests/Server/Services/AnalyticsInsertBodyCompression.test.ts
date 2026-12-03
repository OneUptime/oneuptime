import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { ClickHouseClient, createClient } from "@clickhouse/client";
import { Mock } from "jest-mock";
import http from "http";
import { AddressInfo } from "net";
import { Readable } from "stream";
import timers from "timers";
import zlib from "zlib";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import {
  ClickHouseClientConfigOptions,
  dataSourceOptions,
} from "../../../Server/Infrastructure/ClickhouseConfig";
import AnalyticsDatabaseService from "../../../Server/Services/AnalyticsDatabaseService";
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import { JsonCompactEachRowLines } from "../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import MutableMetric from "../../../Models/AnalyticsModels/MutableMetric";

/*
 * ---------------------------------------------------------------------------
 * A TELEMETRY INSERT'S BODY IS COMPRESSED WITH ZSTD, OR NOT AT ALL (#12228).
 *
 * @clickhouse/client gzips every request body at level 6 when request
 * compression is on. Insert bodies now go through the ingest pool's insert
 * body client instead, compressed as CLICKHOUSE_INSERT_COMPRESSION says:
 * zstd at level 1 unless it says gzip (level 1) or none. Wherever
 * CLICKHOUSE_COMPRESSION_REQUEST is false, as the compose files have it,
 * they go as they are. A server on 127.0.0.1 stands in for ClickHouse and
 * keeps every request: its headers, its URL and its body, as sent and as
 * inflated.
 * ---------------------------------------------------------------------------
 */

interface ReceivedRequest {
  path: string;
  params: Record<string, string>;
  encoding: string | undefined;
  raw: Buffer;
  body: string;
}

const received: Array<ReceivedRequest> = [];

function inflate(raw: Buffer, encoding: string | undefined): Buffer {
  if (encoding === "zstd") {
    return zlib.zstdDecompressSync(raw);
  }
  if (encoding === "gzip") {
    return zlib.gunzipSync(raw);
  }
  return raw;
}

const server: http.Server = http.createServer(
  (request: http.IncomingMessage, response: http.ServerResponse) => {
    const chunks: Array<Buffer> = [];

    request.on("data", (chunk: Buffer) => {
      chunks.push(chunk);
    });

    request.on("end", () => {
      const raw: Buffer = Buffer.concat(chunks);
      const encoding: string | undefined = request.headers[
        "content-encoding"
      ] as string | undefined;
      const url: URL = new URL(request.url || "/", "http://localhost");
      const params: Record<string, string> = {};

      url.searchParams.forEach((value: string, key: string) => {
        params[key] = value;
      });

      let body: string;
      try {
        body = inflate(raw, encoding).toString("utf-8");
      } catch (err) {
        // As ClickHouse answers a body it cannot inflate.
        response.statusCode = 400;
        response.end(`Code: 354. DB::Exception: ${(err as Error).message}\n`);
        return;
      }

      received.push({ path: url.pathname, params, encoding, raw, body });

      if (url.pathname === "/ping") {
        response.end("Ok.\n");
        return;
      }

      response.end("");
    });
  },
);

let options: ClickHouseClientConfigOptions;
let clickhouse: ClickhouseDatabase;
let service: AnalyticsDatabaseService<MutableMetric>;

const nodeSetTimeout: typeof globalThis.setTimeout =
  timers.setTimeout as typeof globalThis.setTimeout;

/*
 * Common's jest environment is jsdom, whose setTimeout returns a bare number
 * with no unref(); the client unrefs its socket timers. Lend it Node's for
 * the suite, as AnalyticsExecuteReleasesConnection.test.ts does.
 */
const jsdomSetTimeout: typeof globalThis.setTimeout = globalThis.setTimeout;
const jsdomClearTimeout: typeof globalThis.clearTimeout =
  globalThis.clearTimeout;

const ENV_KEYS: Array<string> = [
  "CLICKHOUSE_INSERT_COMPRESSION",
  "CLICKHOUSE_COMPRESSION_REQUEST",
  "CLICKHOUSE_INSERT_JSON_COMPACT",
];
const savedEnv: Record<string, string | undefined> = {};

const TABLE: string = new MutableMetric().tableName;

const ROWS: Array<Record<string, unknown>> = Array.from(
  { length: 50 },
  (_value: unknown, i: number) => {
    return {
      projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
      primaryEntityId: "0e8f0b4c-2f5e-4c9a-9a52-8b6b2d3f1c22",
      primaryEntityType: "Monitor",
      name: "monitor.response.time",
      metricPointId: `point-${i}`,
      time: "2026-12-03 10:00:00",
      timeUnixNano: "1796292000000000000",
      attributes: { host: "web-1", region: "eu" },
      attributeKeys: ["host", "region"],
      value: i,
      version: 1,
      retentionDate: "2027-01-02",
    };
  },
);

// The inserts the server got: their statement, encoding and inflated body.
function inserts(): Array<ReceivedRequest> {
  return received.filter((request: ReceivedRequest) => {
    return (request.params["query"] || "").startsWith("INSERT INTO ");
  });
}

// Every URL parameter but the per-request id.
function withoutQueryId(
  params: Record<string, string>,
): Record<string, string> {
  const copy: Record<string, string> = { ...params };
  delete copy["query_id"];
  return copy;
}

function setEnv(env: Record<string, string>): void {
  for (const key of ENV_KEYS) {
    delete process.env[key];
  }
  Object.assign(process.env, env);
}

async function insertWith(
  env: Record<string, string>,
): Promise<ReceivedRequest> {
  setEnv(env);

  received.length = 0;
  await service.insertJsonRows(ROWS as never, {
    dedupToken: `token-${JSON.stringify(env)}`,
  });

  expect(inserts()).toHaveLength(1);
  return inserts()[0]!;
}

async function readAll(stream: Readable): Promise<Buffer> {
  const chunks: Array<Buffer> = [];
  for await (const chunk of stream) {
    chunks.push(Buffer.from(chunk as Buffer));
  }
  return Buffer.concat(chunks);
}

beforeAll(async () => {
  globalThis.setTimeout = nodeSetTimeout;
  globalThis.clearTimeout =
    timers.clearTimeout as typeof globalThis.clearTimeout;

  for (const key of ENV_KEYS) {
    savedEnv[key] = process.env[key];
  }

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  // The ingest pool's own settings, request compression on as ClickhouseConfig has it by default.
  options = {
    ...dataSourceOptions,
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    username: "default",
    password: "",
    database: "oneuptime",
    max_open_connections: 2,
    compression: { request: true, response: true },
  };

  clickhouse = new ClickhouseDatabase(options, { poolRole: "ingest" });
  await clickhouse.connect(options);

  service = new AnalyticsDatabaseService<MutableMetric>({
    modelType: MutableMetric,
    database: clickhouse,
    ingestDatabase: clickhouse,
  });
});

beforeEach(() => {
  received.length = 0;
});

afterEach(() => {
  for (const key of ENV_KEYS) {
    if (savedEnv[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = savedEnv[key];
    }
  }
  jest.restoreAllMocks();
});

afterAll(async () => {
  await clickhouse.disconnect();
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
  globalThis.setTimeout = jsdomSetTimeout;
  globalThis.clearTimeout = jsdomClearTimeout;
});

describe("a telemetry insert's body", () => {
  test("goes as zstd by default: the same insert, once inflated", async () => {
    const asIs: ReceivedRequest = await insertWith({
      CLICKHOUSE_INSERT_COMPRESSION: "none",
    });
    const zstd: ReceivedRequest = await insertWith({});

    expect(asIs.encoding).toBeUndefined();
    expect(asIs.raw.toString("utf-8")).toBe(asIs.body);
    expect(zstd.encoding).toBe("zstd");
    // A zstd frame, smaller than the body, that inflates to it.
    expect(zstd.raw.subarray(0, 4)).toEqual(
      Buffer.from([0x28, 0xb5, 0x2f, 0xfd]),
    );
    expect(zstd.raw.byteLength).toBeLessThan(asIs.raw.byteLength / 4);
    expect(zstd.body).toBe(asIs.body);
    // The names line, then a line for each row.
    expect(zstd.body.split("\n").filter(Boolean)).toHaveLength(ROWS.length + 1);
    // The same statement and settings, but for the dedup token each insert carries.
    expect(zstd.params["query"]).toBe(
      `INSERT INTO ${TABLE} FORMAT JSONCompactEachRowWithNames`,
    );
    expect(withoutQueryId(zstd.params)).toEqual({
      ...withoutQueryId(asIs.params),
      insert_deduplication_token: zstd.params["insert_deduplication_token"]!,
    });
  });

  test("goes as gzip at level 1 when CLICKHOUSE_INSERT_COMPRESSION says gzip", async () => {
    const asIs: ReceivedRequest = await insertWith({
      CLICKHOUSE_INSERT_COMPRESSION: "none",
    });
    const gzip: ReceivedRequest = await insertWith({
      CLICKHOUSE_INSERT_COMPRESSION: "gzip",
    });

    expect(gzip.encoding).toBe("gzip");
    // zlib's "fastest" mark: level 1, where the client's own gzip is level 6.
    expect(gzip.raw[8]).toBe(4);
    expect(gzip.body).toBe(asIs.body);
  });

  test("goes as it is wherever request compression is off, as the compose files have it", async () => {
    const off: ReceivedRequest = await insertWith({
      CLICKHOUSE_COMPRESSION_REQUEST: "false",
    });
    const offEvenForZstd: ReceivedRequest = await insertWith({
      CLICKHOUSE_COMPRESSION_REQUEST: "false",
      CLICKHOUSE_INSERT_COMPRESSION: "zstd",
    });

    for (const request of [off, offEvenForZstd]) {
      expect(request.encoding).toBeUndefined();
      expect(request.raw.toString("utf-8")).toBe(request.body);
      expect(request.body.startsWith('["')).toBe(true);
    }
  });

  test("goes the same way for rows a worker posted as lines, JSONEachRow and compact", async () => {
    setEnv({});

    const lines: JsonEachRowLines = {
      chunks: JsonEachRowBody.encode(ROWS as never),
      rowCount: ROWS.length,
    } as JsonEachRowLines;
    const compact: JsonCompactEachRowLines | null =
      service.encodeJsonCompactLines(ROWS as never);
    expect(compact).not.toBeNull();

    await service.insertJsonEachRowLines(lines, { dedupToken: "lines" });
    await service.insertJsonCompactLines(compact!, { dedupToken: "compact" });

    const [eachRow, names] = inserts();
    expect(eachRow!.encoding).toBe("zstd");
    expect(eachRow!.params["query"]).toBe(
      `INSERT INTO ${TABLE} FORMAT JSONEachRow`,
    );
    expect(eachRow!.body).toBe(Buffer.concat(lines.chunks).toString("utf-8"));
    expect(names!.encoding).toBe("zstd");
    expect(names!.body).toBe(
      Buffer.concat([compact!.names, ...compact!.chunks]).toString("utf-8"),
    );
  });

  test("leaves every other request on the ingest pool as it was: a statement in the body, gzipped by the client", async () => {
    const result: { stream: unknown } = await clickhouse
      .getDataSource()!
      .exec({ query: "SELECT 1" });
    await JsonEachRowBody.drain(result.stream as never);

    const [request] = received;
    expect(request!.encoding).toBe("gzip");
    expect(request!.body).toBe("SELECT 1");
  });

  test("goes through the client a test wires in, as that client sends it, when the client is not its pool's own", async () => {
    setEnv({});

    const client: ClickHouseClient = createClient(options);
    const wired: AnalyticsDatabaseService<MutableMetric> =
      new AnalyticsDatabaseService<MutableMetric>({
        modelType: MutableMetric,
        database: clickhouse,
        ingestDatabase: {
          getDataSource: (): ClickHouseClient => {
            return client;
          },
          getDatasourceOptions: (): ClickHouseClientConfigOptions => {
            return options;
          },
        } as unknown as ClickhouseDatabase,
      });

    try {
      await wired.insertJsonRows(ROWS as never, { dedupToken: "wired" });

      // The client's own request compression: gzip at its default level.
      expect(inserts()[0]!.encoding).toBe("gzip");
      expect(inserts()[0]!.raw[8]).toBe(0);
    } finally {
      await client.close();
    }
  });

  test("goes through the stand-in a test gives a pool that is not connected, as it is, and never reaches a server", async () => {
    setEnv({});

    const exec: Mock<(params: { values: Readable }) => Promise<unknown>> =
      jest.fn(async (_params: { values: Readable }): Promise<unknown> => {
        return { stream: Readable.from([]), query_id: "stand-in" };
      });
    const standIn: ClickHouseClient = { exec } as unknown as ClickHouseClient;
    const pool: ClickhouseDatabase = new ClickhouseDatabase(options, {
      poolRole: "ingest",
    });
    jest.spyOn(pool, "getDataSource").mockReturnValue(standIn);

    const stubbed: AnalyticsDatabaseService<MutableMetric> =
      new AnalyticsDatabaseService<MutableMetric>({
        modelType: MutableMetric,
        database: pool,
        ingestDatabase: pool,
      });

    await stubbed.insertJsonRows(ROWS as never, { dedupToken: "stand-in" });

    expect(exec).toHaveBeenCalledTimes(1);
    const sent: string = (
      await readAll(exec.mock.calls[0]![0].values)
    ).toString("utf-8");
    expect(sent.startsWith('["')).toBe(true);
    expect(sent.split("\n").filter(Boolean)).toHaveLength(ROWS.length + 1);
    expect(received).toHaveLength(0);
  });
});

describe("the ingest pool's insert body clients", () => {
  test("one for each encoding, kept for the pool's life, none of them the pool's own while it compresses requests", async () => {
    const own: ClickHouseClient = clickhouse.getDataSource()!;
    const zstd: ClickHouseClient = clickhouse.getInsertBodyClient(own, "zstd")!;

    expect(zstd).toBeTruthy();
    expect(clickhouse.getInsertBodyClient(own, "zstd")).toBe(zstd);
    expect(clickhouse.getInsertBodyClient(own, "gzip")).not.toBe(zstd);
    expect(zstd).not.toBe(own);
    // The pool's own client gzips what it sends: a body as it is needs a client that leaves it so.
    expect(clickhouse.getInsertBodyClient(own, null)).not.toBe(own);
    expect(clickhouse.getInsertBodyClient(own, null)).not.toBe(zstd);

    const exec: ReturnType<typeof jest.spyOn> = jest.spyOn(zstd, "exec");
    await insertWith({});

    expect(exec).toHaveBeenCalledTimes(1);
  });

  test("a pool whose own client sends bodies as they are sends a body as it is through that client", async () => {
    const plainOptions: ClickHouseClientConfigOptions = {
      ...options,
      compression: { request: false, response: true },
    };
    const plain: ClickhouseDatabase = new ClickhouseDatabase(plainOptions, {
      poolRole: "ingest",
    });
    await plain.connect(plainOptions);

    try {
      const own: ClickHouseClient = plain.getDataSource()!;

      expect(plain.getInsertBodyClient(own, null)).toBe(own);
      expect(plain.getInsertBodyClient(own, "zstd")).not.toBe(own);
    } finally {
      await plain.disconnect();
    }
  });

  test("none for a client that is not the pool's own, or for a pool that is not connected", async () => {
    const other: ClickHouseClient = createClient(options);

    try {
      expect(clickhouse.getInsertBodyClient(other, "zstd")).toBeNull();
      expect(clickhouse.getInsertBodyClient(other, null)).toBeNull();

      // A pool a test hands a stand-in through getDataSource, never connected.
      const notConnected: ClickhouseDatabase = new ClickhouseDatabase(options, {
        poolRole: "ingest",
      });
      jest.spyOn(notConnected, "getDataSource").mockReturnValue(other);

      expect(notConnected.getInsertBodyClient(other, "zstd")).toBeNull();
    } finally {
      await other.close();
    }
  });

  test("are closed with the pool, and made again after it connects again", async () => {
    const separate: ClickhouseDatabase = new ClickhouseDatabase(options, {
      poolRole: "ingest",
    });
    await separate.connect(options);

    const first: ClickHouseClient = separate.getInsertBodyClient(
      separate.getDataSource()!,
      "zstd",
    )!;
    const closed: ReturnType<typeof jest.spyOn> = jest.spyOn(first, "close");

    await separate.disconnect();

    expect(closed).toHaveBeenCalledTimes(1);
    expect(separate.getInsertBodyClient(first, "zstd")).toBeNull();

    await separate.connect(options);

    try {
      const second: ClickHouseClient = separate.getInsertBodyClient(
        separate.getDataSource()!,
        "zstd",
      )!;

      expect(second).toBeTruthy();
      expect(second).not.toBe(first);
    } finally {
      await separate.disconnect();
    }
  });
});
