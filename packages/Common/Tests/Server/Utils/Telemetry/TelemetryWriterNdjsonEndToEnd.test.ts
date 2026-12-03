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
import JsonEachRowBody, {
  JsonEachRowLines,
} from "../../../../Server/Utils/AnalyticsDatabase/JsonEachRowBody";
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
import { JSONObject } from "../../../../Types/JSON";
import { seededRandom } from "../../../Helpers/SeededRandom";

/*
 * ---------------------------------------------------------------------------
 * A WORKER'S ROWS REACH CLICKHOUSE AS THE SAME BYTES, NDJSON OR NOT (#12220).
 *
 * The whole way: workers' transports (TelemetryWriterClient) post their
 * groups; the writer reads each post - the JSON envelope, parsed, or NDJSON,
 * its first line alone - and submits it to its fan-in writer, which inserts
 * it through AnalyticsDatabaseService into ClickHouse: here, an HTTP server
 * that keeps every insert it is sent. The inserts ClickHouse gets for the
 * envelope and for NDJSON are the same requests, byte for byte - and on the
 * NDJSON way the writer parses no row, and writes none.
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
      lines: JsonEachRowLines,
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
  test("the envelope and NDJSON get ClickHouse the same insert, byte for byte", async () => {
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

  test("split posts, coalesced again on the writer, get ClickHouse every row as the same bytes", async () => {
    // Each worker's 40 rows past the cap: posted in halves, and quarters.
    process.env["TELEMETRY_WRITER_MAX_BODY_BYTES"] = "6000";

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
