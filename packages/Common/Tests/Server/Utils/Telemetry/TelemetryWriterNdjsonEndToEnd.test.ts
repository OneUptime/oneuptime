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
import http from "http";
import { AddressInfo } from "net";
import timers from "timers";
import zlib from "zlib";
import ClickhouseDatabase from "../../../../Server/Infrastructure/ClickhouseDatabase";
import { dataSourceOptions } from "../../../../Server/Infrastructure/ClickhouseConfig";
import AnalyticsDatabaseService from "../../../../Server/Services/AnalyticsDatabaseService";
import JsonEachRowBody from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
import { InsertLines } from "../../../../Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import {
  FanInInsertTarget,
  FanInInsertTransport,
  FanInSubmitResult,
  TelemetryFanInWriter,
} from "../../../../Server/Utils/Telemetry/TelemetryFanInWriter";
import {
  TELEMETRY_WRITER_NDJSON_CONTENT_TYPE,
  WriterPostResult,
  WriterSendArgs,
  createTelemetryWriterTransport,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterClient";
import {
  WriterInsertDeps,
  WriterInsertOutcome,
  WriterSubmitOptions,
  createTableTargetResolver,
  handleParsedWriterInsert,
  handleWriterInsert,
  parseWriterNdjsonInsertRequest,
} from "../../../../Server/Utils/Telemetry/TelemetryWriterServer";
import MutableMetric from "../../../../Models/AnalyticsModels/MutableMetric";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import { seededRandom } from "../../../Helpers/SeededRandom";

/*
 * ---------------------------------------------------------------------------
 * A WORKER'S ROWS REACH CLICKHOUSE AS THE SAME ROWS, NDJSON OR NOT (#12220).
 *
 * The whole way: workers' transports (TelemetryWriterClient) post their
 * groups; the writer reads each post - the JSON envelope, parsed, or NDJSON,
 * its first line alone - and submits it to its fan-in writer, which inserts
 * it through AnalyticsDatabaseService into ClickHouse: here, an HTTP server
 * that keeps every insert it is sent. On the NDJSON way the writer parses no
 * row, and writes none: the lines go on as the workers wrote them, as
 * JSONEachRow. The envelope's rows, parsed, are written again with their
 * columns named once (JSONCompactEachRowWithNames, #12225), and hold the
 * same values. With CLICKHOUSE_INSERT_JSON_COMPACT=false they are written as
 * JSONEachRow, and the inserts ClickHouse gets for the envelope and for
 * NDJSON are the same requests, byte for byte.
 * ---------------------------------------------------------------------------
 */

interface ReceivedInsert {
  params: Record<string, string>;
  body: Buffer;
}

const inserts: Array<ReceivedInsert> = [];

const server: http.Server = http.createServer(
  (request: http.IncomingMessage, response: http.ServerResponse) => {
    const chunks: Array<Buffer> = [];

    request.on("data", (chunk: Buffer) => {
      chunks.push(chunk);
    });

    request.on("end", () => {
      const raw: Buffer = Buffer.concat(chunks);
      const body: Buffer =
        request.headers["content-encoding"] === "gzip"
          ? zlib.gunzipSync(raw)
          : raw;
      const url: URL = new URL(request.url || "/", "http://localhost");
      const params: Record<string, string> = {};

      url.searchParams.forEach((value: string, key: string) => {
        params[key] = value;
      });

      if (url.pathname !== "/ping") {
        delete params["query_id"];
        inserts.push({ params, body });
      }

      response.end("");
    });
  },
);

const nodeSetTimeout: typeof globalThis.setTimeout =
  timers.setTimeout as typeof globalThis.setTimeout;
const jsdomSetTimeout: typeof globalThis.setTimeout = globalThis.setTimeout;
const jsdomClearTimeout: typeof globalThis.clearTimeout =
  globalThis.clearTimeout;

let client: ClickHouseClient;
let service: AnalyticsDatabaseService<MutableMetric>;

const savedEnv: Record<string, string | undefined> = {};
const ENV_KEYS: Array<string> = [
  "TELEMETRY_WRITER_URL",
  "TELEMETRY_WRITER_NDJSON",
  "TELEMETRY_WRITER_MAX_BODY_BYTES",
  "TELEMETRY_WRITER_COMPRESS",
  "CLICKHOUSE_INSERT_JSON_COMPACT",
];

beforeAll(async () => {
  // jsdom's timers have no unref(), which the client's sockets use.
  globalThis.setTimeout = nodeSetTimeout;
  globalThis.clearTimeout =
    timers.clearTimeout as typeof globalThis.clearTimeout;

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  client = createClient({
    ...dataSourceOptions,
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
    username: "default",
    password: "",
    database: "oneuptime",
    max_open_connections: 2,
  });

  const database: ClickhouseDatabase = {
    getDataSource: (): ClickHouseClient => {
      return client;
    },
    getDatasourceOptions: (): { database: string } => {
      return { database: "oneuptime" };
    },
  } as unknown as ClickhouseDatabase;

  service = new AnalyticsDatabaseService<MutableMetric>({
    modelType: MutableMetric,
    database: database,
    ingestDatabase: database,
  });
});

afterAll(async () => {
  await client.close();
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
  globalThis.setTimeout = jsdomSetTimeout;
  globalThis.clearTimeout = jsdomClearTimeout;
});

beforeEach(() => {
  inserts.length = 0;
  for (const key of ENV_KEYS) {
    savedEnv[key] = process.env[key];
  }
  process.env["TELEMETRY_WRITER_URL"] = "http://telemetry-writer:3002";
  delete process.env["TELEMETRY_WRITER_NDJSON"];
  delete process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"];
  delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];
});

afterEach(() => {
  jest.restoreAllMocks();
  for (const key of ENV_KEYS) {
    if (savedEnv[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = savedEnv[key];
    }
  }
});

type Posted = { contentType: string; body: Buffer };

/*
 * The telemetry-writer tier, as its route serves a post: NDJSON's first line
 * read and its lines passed on, or the envelope parsed - into a fan-in
 * writer of its own, inserting through the real service.
 */
function makeWriterTier(
  maxBatchRows: number,
  maxWaitMs: number = 60_000,
): {
  send: (args: WriterSendArgs) => Promise<WriterPostResult>;
  posted: Array<Posted>;
} {
  const writer: TelemetryFanInWriter = new TelemetryFanInWriter({
    maxBatchRows,
    maxWaitMs,
    maxConcurrentInserts: 4,
    maxPendingRows: 100_000,
    retryMaxAttempts: 1,
    retryBaseDelayMs: 1,
    retryMaxDelayMs: 1,
    isShuttingDown: (): boolean => {
      return false;
    },
  });
  const deps: WriterInsertDeps = {
    resolveTarget: createTableTargetResolver([
      service as unknown as FanInInsertTarget,
    ]),
    forwardingEnabled: false,
    waitForAsyncInsert: true,
    submit: (
      target: FanInInsertTarget,
      rows: Array<JSONObject>,
      options: WriterSubmitOptions,
    ): Promise<FanInSubmitResult> => {
      return writer.submit(target, rows, options);
    },
    submitLines: (
      target: FanInInsertTarget,
      lines: InsertLines,
      options: WriterSubmitOptions,
    ): Promise<FanInSubmitResult> => {
      return writer.submitLines(target, lines, options);
    },
  };
  const posted: Array<Posted> = [];

  const send: (args: WriterSendArgs) => Promise<WriterPostResult> = async (
    args: WriterSendArgs,
  ): Promise<WriterPostResult> => {
    posted.push({ contentType: args.contentType, body: args.body });

    const outcome: WriterInsertOutcome =
      args.contentType === TELEMETRY_WRITER_NDJSON_CONTENT_TYPE
        ? await handleParsedWriterInsert(
            parseWriterNdjsonInsertRequest(args.body),
            deps,
          )
        : await handleWriterInsert(
            JSON.parse(args.body.toString("utf8")),
            deps,
          );

    return {
      statusCode: outcome.statusCode,
      errorMessage: outcome.body["message"] as string | undefined,
    };
  };

  return { send, posted };
}

const TARGET: FanInInsertTarget = {
  model: { tableName: "MutableMetricItem" },
  insertJsonRows: async (): Promise<void> => {
    throw new Error("the worker's transport never inserts directly");
  },
};

function workerRows(worker: number, count: number): Array<JSONObject> {
  const random: () => number = seededRandom(12220 + worker);
  const texts: Array<string> = [
    "plain",
    "naïve café",
    "日本語のログ",
    "🚀 launch",
    'quotes " and \\ backslashes',
    "line\nbreak\ttab\u0000nul",
    "\ud800 lone high surrogate",
    `${String.fromCharCode(0x2028)} separators ${String.fromCharCode(0x2029)}`,
  ];
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    const attributes: JSONObject = {
      "service.name": texts[Math.floor(random() * texts.length)]!,
      10: "ten",
      2: "two",
      ratio: random(),
      zero: -0,
      list: [true, null, Math.floor(random() * 1e12), "x"],
    };

    if (i % 5 === 0) {
      Object.defineProperty(attributes, "__proto__", {
        value: "a sender's own key",
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }

    rows.push({
      worker,
      seq: i,
      projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
      time: new Date(Date.UTC(2026, 11, 3, 10, 0, i)),
      body: texts[Math.floor(random() * texts.length)]!.repeat(
        1 + Math.floor(random() * 40),
      ),
      attributes,
      nothing: undefined,
      custom: {
        toJSON: (): JSONObject => {
          return { written: "by toJSON", seq: i };
        },
      },
    } as unknown as JSONObject);
  }

  return rows;
}

// Five workers post a group each, all at once.
async function postFromWorkers(
  send: (args: WriterSendArgs) => Promise<WriterPostResult>,
  options?: {
    afterPosting?: () => void;
  },
): Promise<void> {
  const groups: Array<Promise<void>> = [];

  for (let worker: number = 0; worker < 5; worker++) {
    const transport: FanInInsertTransport = createTelemetryWriterTransport(
      undefined,
      { send },
    );
    groups.push(
      transport(TARGET, workerRows(worker, 40), {
        dedupToken: `worker-${worker}:MutableMetricItem:0`,
        clickhouseSettings: undefined,
      }),
    );
  }

  options?.afterPosting?.();
  await Promise.all(groups);
}

describe("a worker's rows, posted to the telemetry writer, reach ClickHouse as the same bytes (#12220)", () => {
  test("with CLICKHOUSE_INSERT_JSON_COMPACT=false, the envelope and NDJSON get ClickHouse the same insert, byte for byte", async () => {
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";
    process.env["TELEMETRY_WRITER_NDJSON"] = "false";
    const envelope: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postFromWorkers(envelope.send);
    const before: Array<ReceivedInsert> = inserts.splice(0);

    delete process.env["TELEMETRY_WRITER_NDJSON"];
    const ndjson: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postFromWorkers(ndjson.send);
    const after: Array<ReceivedInsert> = inserts.splice(0);

    expect(
      envelope.posted.map((post: Posted) => {
        return post.contentType;
      }),
    ).toEqual(new Array(5).fill("application/json"));
    expect(
      ndjson.posted.map((post: Posted) => {
        return post.contentType;
      }),
    ).toEqual(new Array(5).fill("application/x-ndjson"));

    // One insert of all 200 rows each way: the same statement, settings, bytes.
    expect(before).toHaveLength(1);
    expect(after).toHaveLength(1);
    expect(after[0]!.params).toEqual(before[0]!.params);
    expect(after[0]!.params["query"]).toBe(
      "INSERT INTO MutableMetricItem FORMAT JSONEachRow",
    );
    expect(after[0]!.body.equals(before[0]!.body)).toBe(true);

    const allRows: Array<JSONObject> = [];
    for (let worker: number = 0; worker < 5; worker++) {
      allRows.push(...workerRows(worker, 40));
    }
    expect(
      after[0]!.body.equals(Buffer.concat(JsonEachRowBody.encode(allRows))),
    ).toBe(true);
  });

  test("with CLICKHOUSE_INSERT_JSON_COMPACT=false, split posts, coalesced again on the writer, get ClickHouse every row as the same bytes", async () => {
    // Each worker's 40 rows past the cap: posted in halves, and quarters.
    process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "6000";
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";

    process.env["TELEMETRY_WRITER_NDJSON"] = "false";
    const envelope: ReturnType<typeof makeWriterTier> = makeWriterTier(10, 20);
    await postFromWorkers(envelope.send);
    const before: Array<ReceivedInsert> = inserts.splice(0);

    delete process.env["TELEMETRY_WRITER_NDJSON"];
    const ndjson: ReturnType<typeof makeWriterTier> = makeWriterTier(10, 20);
    await postFromWorkers(ndjson.send);
    const after: Array<ReceivedInsert> = inserts.splice(0);

    expect(ndjson.posted.length).toBeGreaterThan(5);
    expect(
      ndjson.posted.every((post: Posted) => {
        return post.body.byteLength <= 6000;
      }),
    ).toBe(true);

    // Every row's line reached ClickHouse, the same bytes each way.
    const linesOf: (received: Array<ReceivedInsert>) => Array<string> = (
      received: Array<ReceivedInsert>,
    ): Array<string> => {
      return received
        .flatMap((insert: ReceivedInsert) => {
          return insert.body.toString("utf-8").split("\n").slice(0, -1);
        })
        .sort();
    };

    expect(linesOf(after)).toHaveLength(200);
    expect(linesOf(after)).toEqual(linesOf(before));
    expect(
      Buffer.concat(
        after.map((insert: ReceivedInsert) => {
          return insert.body;
        }),
      ).byteLength,
    ).toBe(
      Buffer.concat(
        before.map((insert: ReceivedInsert) => {
          return insert.body;
        }),
      ).byteLength,
    );
  });

  test("the envelope's rows go with their columns named once, NDJSON's lines as the workers wrote them: the same values, row for row (#12225)", async () => {
    process.env["TELEMETRY_WRITER_NDJSON"] = "false";
    const envelope: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postFromWorkers(envelope.send);
    const before: Array<ReceivedInsert> = inserts.splice(0);

    delete process.env["TELEMETRY_WRITER_NDJSON"];
    const ndjson: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postFromWorkers(ndjson.send);
    const after: Array<ReceivedInsert> = inserts.splice(0);

    expect(before).toHaveLength(1);
    expect(after).toHaveLength(1);

    // The same settings, and the two that say how to read the compact body.
    const { query: compactQuery, ...compactSettings } = before[0]!.params;
    const { query: linesQuery, ...linesSettings } = after[0]!.params;

    expect(compactQuery).toBe(
      "INSERT INTO MutableMetricItem FORMAT JSONCompactEachRowWithNames",
    );
    expect(linesQuery).toBe("INSERT INTO MutableMetricItem FORMAT JSONEachRow");
    expect(compactSettings).toEqual({
      ...linesSettings,
      input_format_with_names_use_header: "1",
      input_format_null_as_default: "1",
    });

    // Each body read the way ClickHouse reads its format.
    const linesOf: (insert: ReceivedInsert) => Array<string> = (
      insert: ReceivedInsert,
    ): Array<string> => {
      return insert.body.toString("utf-8").split("\n").slice(0, -1);
    };
    const [header, ...compactLines]: Array<string> = linesOf(before[0]!);
    const columns: Array<string> = JSON.parse(header!) as Array<string>;
    const compactRows: Array<JSONObject> = compactLines.map(
      (line: string): JSONObject => {
        const values: Array<JSONValue> = JSON.parse(line) as Array<JSONValue>;
        expect(values).toHaveLength(columns.length);
        return Object.fromEntries(
          columns.map((column: string, index: number) => {
            return [column, values[index]];
          }),
        ) as JSONObject;
      },
    );
    const eachRowRows: Array<JSONObject> = linesOf(after[0]!).map(
      (line: string): JSONObject => {
        return JSON.parse(line) as JSONObject;
      },
    );

    expect(compactRows).toHaveLength(200);
    expect(compactRows).toEqual(eachRowRows);
    expect(before[0]!.body.byteLength).toBeLessThan(after[0]!.body.byteLength);
  });

  test("on the NDJSON way the writer parses each post's first line alone, and writes no row", async () => {
    const ndjson: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    let parsedChars: number = 0;
    let rowsWritten: number = 0;

    await postFromWorkers(ndjson.send, {
      // The workers have written their posts; what follows is the writer's.
      afterPosting: (): void => {
        const parse: typeof JSON.parse = JSON.parse;
        const stringify: typeof JSON.stringify = JSON.stringify;

        jest
          .spyOn(JSON, "parse")
          .mockImplementation(
            (text: string, reviver?: Parameters<typeof JSON.parse>[1]) => {
              parsedChars += text.length;
              return parse(text, reviver);
            },
          );
        jest.spyOn(JSON, "stringify").mockImplementation(((
          value: unknown,
          ...rest: Array<never>
        ) => {
          if (
            value &&
            typeof value === "object" &&
            "worker" in (value as JSONObject)
          ) {
            rowsWritten++;
          }
          return stringify(value, ...rest);
        }) as typeof JSON.stringify);
      },
    });

    expect(inserts).toHaveLength(1);
    expect(rowsWritten).toBe(0);
    // Five first lines of under 120 characters, of 50 KB and more posted.
    expect(parsedChars).toBeLessThan(5 * 120);
    expect(
      ndjson.posted.reduce((total: number, post: Posted) => {
        return total + post.body.byteLength;
      }, 0),
    ).toBeGreaterThan(50_000);
  });
});

/*
 * ---------------------------------------------------------------------------
 * AND WITH THEIR COLUMNS NAMED ONCE, THE WHOLE WAY (#12225).
 *
 * A worker whose transport's target is the service posts its rows under a
 * names line of every column of the model (encodeJsonCompactLines). The
 * writer merges the posts of every worker under that one line, and the
 * service inserts them as they came: JSONCompactEachRowWithNames, with the
 * settings that say how to read it. Each row holds the values its
 * JSONEachRow line held, and a null in each column it did not write, which
 * ClickHouse stores as a column left out (InsertBodyClickhouse).
 * ---------------------------------------------------------------------------
 */

// A worker's MutableMetricItem rows: some of the model's columns, as ingest writes them.
function metricRows(worker: number, count: number): Array<JSONObject> {
  const random: () => number = seededRandom(12225 + worker);
  const rows: Array<JSONObject> = [];

  for (let i: number = 0; i < count; i++) {
    rows.push({
      projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
      primaryEntityId: "0b6a3a2e-21d8-4f0e-9c1b-6a3cbb0c7d11",
      primaryEntityType: "Monitor",
      name: ["cpu.utilization", "naïve.café", "日本語.metric"][i % 3]!,
      metricPointId: `point-${worker}-${String(i).padStart(2, "0")}`,
      // Some writers leave out what others write.
      ...(i % 3 === 0 ? { metricPointType: "Gauge" } : {}),
      time: "2026-12-03 10:11:12.345678901",
      timeUnixNano: "1796292672345678901",
      attributes: { host: `web-${worker}`, 10: "ten", line: 'a\n"b"' },
      attributeKeys: ["10", "host", "line"],
      value: random() * 100,
      version: i,
      ...(i % 4 === 0 ? { isDeleted: false } : {}),
      retentionDate: "2027-01-02",
    });
  }

  return rows;
}

async function postMetricsFromWorkers(
  send: (args: WriterSendArgs) => Promise<WriterPostResult>,
  target: FanInInsertTarget,
): Promise<void> {
  const groups: Array<Promise<void>> = [];

  for (let worker: number = 0; worker < 5; worker++) {
    groups.push(
      createTelemetryWriterTransport(undefined, { send })(
        target,
        metricRows(worker, 40),
        {
          dedupToken: `worker-${worker}:MutableMetricItem:0`,
          clickhouseSettings: undefined,
        },
      ),
    );
  }

  await Promise.all(groups);
}

const MODEL_COLUMNS: Array<string> = new MutableMetric().tableColumns.map(
  (column: { key: string }): string => {
    return column.key;
  },
);

// Each insert's body read the way ClickHouse reads its format: the rows, by metricPointId.
function rowsInserted(received: Array<ReceivedInsert>): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const insert of received) {
    const lines: Array<string> = insert.body
      .toString("utf-8")
      .split("\n")
      .slice(0, -1);

    if (
      insert.params["query"]!.endsWith("FORMAT JSONCompactEachRowWithNames")
    ) {
      const [header, ...compactLines] = lines;
      const columns: Array<string> = JSON.parse(header!) as Array<string>;

      for (const line of compactLines) {
        const values: Array<JSONValue> = JSON.parse(line) as Array<JSONValue>;
        expect(values).toHaveLength(columns.length);
        rows.push(
          Object.fromEntries(
            columns.map((column: string, index: number) => {
              return [column, values[index]];
            }),
          ) as JSONObject,
        );
      }
    } else {
      // A JSONEachRow line: each model column it left out, as a null.
      for (const line of lines) {
        const row: JSONObject = JSON.parse(line) as JSONObject;
        rows.push(
          Object.fromEntries(
            MODEL_COLUMNS.map((column: string) => {
              return [column, row[column] ?? null];
            }),
          ) as JSONObject,
        );
      }
    }
  }

  return rows.sort((a: JSONObject, b: JSONObject) => {
    return String(a["metricPointId"]).localeCompare(String(b["metricPointId"]));
  });
}

function bytesOf(received: Array<{ body: Buffer }>): number {
  return received.reduce((total: number, insert: { body: Buffer }) => {
    return total + insert.body.byteLength;
  }, 0);
}

describe("a worker's rows reach ClickHouse with their columns named once, through the telemetry writer (#12225)", () => {
  test("five workers' posts are one insert under the model's names: the values JSONEachRow lines carried, a null where a row wrote none", async () => {
    // Before: the same rows, posted as JSONEachRow lines.
    const lines: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postMetricsFromWorkers(lines.send, TARGET);
    const before: Array<ReceivedInsert> = inserts.splice(0);

    const compact: ReturnType<typeof makeWriterTier> = makeWriterTier(200);
    await postMetricsFromWorkers(
      compact.send,
      service as unknown as FanInInsertTarget,
    );
    const after: Array<ReceivedInsert> = inserts.splice(0);

    // Each worker posted its rows with their columns named once.
    expect(compact.posted).toHaveLength(5);
    for (const post of compact.posted) {
      expect(post.contentType).toBe("application/x-ndjson");
      expect(post.body.toString("utf8").split("\n")[0]).toContain(
        '"format":"JSONCompactEachRowWithNames"',
      );
    }
    expect(bytesOf(compact.posted)).toBeLessThan(bytesOf(lines.posted));

    expect(before).toHaveLength(1);
    expect(after).toHaveLength(1);

    const { query: compactQuery, ...compactSettings } = after[0]!.params;
    const { query: linesQuery, ...linesSettings } = before[0]!.params;

    expect(linesQuery).toBe("INSERT INTO MutableMetricItem FORMAT JSONEachRow");
    expect(compactQuery).toBe(
      "INSERT INTO MutableMetricItem FORMAT JSONCompactEachRowWithNames",
    );
    expect(compactSettings).toEqual({
      ...linesSettings,
      input_format_with_names_use_header: "1",
      input_format_null_as_default: "1",
    });

    // The model's names, every column, in its order: the line every worker's batch is under.
    const header: string = after[0]!.body.toString("utf-8").split("\n")[0]!;
    expect(JSON.parse(header)).toEqual(MODEL_COLUMNS);

    expect(rowsInserted(after)).toHaveLength(200);
    expect(rowsInserted(after)).toEqual(rowsInserted(before));
    expect(after[0]!.body.byteLength).toBeLessThan(before[0]!.body.byteLength);
  });

  test("split posts, merged again on the writer, reach ClickHouse every row once, under the model's names line", async () => {
    // Each worker's 40 rows past the cap: posted in parts, one after another.
    process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "6000";

    const lines: ReturnType<typeof makeWriterTier> = makeWriterTier(10, 20);
    await postMetricsFromWorkers(lines.send, TARGET);
    const before: Array<ReceivedInsert> = inserts.splice(0);

    const compact: ReturnType<typeof makeWriterTier> = makeWriterTier(10, 20);
    await postMetricsFromWorkers(
      compact.send,
      service as unknown as FanInInsertTarget,
    );
    const after: Array<ReceivedInsert> = inserts.splice(0);

    expect(compact.posted.length).toBeGreaterThan(5);
    for (const post of compact.posted) {
      expect(post.body.byteLength).toBeLessThanOrEqual(6000);
      expect(post.body.toString("utf8").split("\n")[0]).toContain(
        '"format":"JSONCompactEachRowWithNames"',
      );
    }

    for (const insert of after) {
      expect(insert.params["query"]).toBe(
        "INSERT INTO MutableMetricItem FORMAT JSONCompactEachRowWithNames",
      );
      expect(JSON.parse(insert.body.toString("utf-8").split("\n")[0]!)).toEqual(
        MODEL_COLUMNS,
      );
    }

    expect(rowsInserted(after)).toHaveLength(200);
    expect(rowsInserted(after)).toEqual(rowsInserted(before));
    expect(bytesOf(after)).toBeLessThan(bytesOf(before));
  });

  test("with CLICKHOUSE_INSERT_JSON_COMPACT=false the worker posts JSONEachRow lines, as before", async () => {
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";
    const tier: ReturnType<typeof makeWriterTier> = makeWriterTier(200);

    await postMetricsFromWorkers(
      tier.send,
      service as unknown as FanInInsertTarget,
    );

    for (const post of tier.posted) {
      expect(post.body.toString("utf8").split("\n")[0]).not.toContain(
        '"format"',
      );
    }
    expect(inserts).toHaveLength(1);
    expect(inserts[0]!.params["query"]).toBe(
      "INSERT INTO MutableMetricItem FORMAT JSONEachRow",
    );
  });
});
