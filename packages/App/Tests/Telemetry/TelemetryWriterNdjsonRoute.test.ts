/*
 * A WORKER'S ROWS AS NDJSON, OVER HTTP (#12220, #12225).
 *
 * /telemetry-writer/insert takes a worker's rows two ways: the JSON envelope
 * every worker posted before, parsed into objects and written again for
 * ClickHouse; and NDJSON - a first line naming the table, the token and the
 * rows' count, then the rows as the JSONEachRow lines ClickHouse takes -
 * whose lines the writer reads the framing of and passes on unparsed. Here
 * the real router is mounted as the App mounts it, behind the real cluster
 * key check and body readers, over the real fan-in writer, into a table
 * that keeps the bytes it is handed:
 *
 *   - NDJSON, plain or gzip-compressed, reaches the table as the bytes the
 *     worker wrote, with no row parsed; a body that is not what its first
 *     line says is refused with 400 and nothing inserted;
 *   - the envelope is taken as ever;
 *   - mid-upgrade, a new worker's NDJSON to an older writer is refused, and
 *     the worker posts the same rows as the envelope, which that writer
 *     takes; an older worker's envelope to a new writer is taken.
 */
import {
  ExpressApplication,
  ExpressJson,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler,
  createExpressApp,
} from "Common/Server/Utils/Express";
import {
  restoreClusterKey,
  setClusterKey,
} from "Common/Tests/Server/TestingUtils/ShippedClusterKeys";
import { JSONObject } from "Common/Types/JSON";
import Dictionary from "Common/Types/Dictionary";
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
import http from "http";
import { AddressInfo } from "net";
import zlib from "zlib";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

// Valkey away: wrong cluster keys are compared, not counted.
jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return null;
      },
      isConnected: (): boolean => {
        return false;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryWriterShedMetrics", () => {
  return {
    __esModule: true,
    getRecentShedCount: jest.fn(),
    recordShed: jest.fn(),
  };
});

// What reached the table: each insert's body, as ClickHouse would get it.
interface MockInsert {
  kind: "rows" | "lines" | "compact";
  body: Buffer;
  rowCount: number;
}

const mockInserts: Array<MockInsert> = [];

// The writer's one table, keeping what it is handed.
jest.mock("Common/Server/Services/Index", () => {
  const { default: JsonEachRowBody } = jest.requireActual(
    "Common/Server/Utils/AnalyticsDatabase/JsonEachRowBody",
  ) as { default: { encode: (rows: Array<unknown>) => Array<Buffer> } };

  return {
    __esModule: true,
    AnalyticsServices: [
      {
        model: { tableName: "LogItemV3" },
        insertJsonRows: async (rows: Array<unknown>): Promise<void> => {
          mockInserts.push({
            kind: "rows",
            body: Buffer.concat(JsonEachRowBody.encode(rows)),
            rowCount: rows.length,
          });
        },
        insertJsonEachRowLines: async (lines: {
          chunks: Array<Buffer>;
          rowCount: number;
        }): Promise<void> => {
          mockInserts.push({
            kind: "lines",
            body: Buffer.concat(lines.chunks),
            rowCount: lines.rowCount,
          });
        },
        // Rows with their columns named once, under their names line (#12225).
        insertJsonCompactLines: async (lines: {
          names: Buffer;
          chunks: Array<Buffer>;
          rowCount: number;
        }): Promise<void> => {
          mockInserts.push({
            kind: "compact",
            body: Buffer.concat([lines.names, ...lines.chunks]),
            rowCount: lines.rowCount,
          });
        },
      },
    ],
  };
});

/*
 * This process is a worker too here (TELEMETRY_WRITER_URL set, for its
 * transport), and the writer would refuse to serve as one that forwards.
 */
jest.mock("Common/Server/Utils/Telemetry/TelemetryWriterClient", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryWriterClient",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    isTelemetryWriterForwardingEnabled: (): boolean => {
      return false;
    },
  };
});

type AnyModule = any; // eslint-disable-line @typescript-eslint/no-explicit-any

const CLUSTER_KEY: string = "an operator's (cluster) key: 5d2b8e1f07c4a9e3b6";

interface Listening {
  server: http.Server;
  url: string;
}

async function listen(app: ExpressApplication): Promise<Listening> {
  const server: http.Server = http.createServer(app);

  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    server,
    url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`,
  };
}

async function close(listening: Listening): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    listening.server.close(() => {
      resolve();
    });
  });
}

// As expressErrorHandler answers a body that could not be read.
function errorAnswer(
  err: Record<string, unknown>,
  _req: ExpressRequest,
  res: ExpressResponse,
  _next: NextFunction,
): void {
  res.status(Number(err["status"]) || 500).json({
    type: err["type"],
    message: err["message"],
  });
}

// What an older writer took: the rows of each envelope, and every request's type.
const olderWriterInserted: Array<Array<JSONObject>> = [];
const olderWriterContentTypes: Array<string> = [];

/*
 * What a writer of the release before compact rows (#12220) took: the
 * JSONEachRow lines of each NDJSON post, and every request's first line.
 */
const ndjsonWriterLines: Array<Buffer> = [];
const ndjsonWriterFirstLines: Array<string> = [];

let newWriter: Listening;
let olderWriters: Array<{ label: string; listening: Listening }> = [];
let ndjsonWriter: Listening;
let keyHeaders: Dictionary<string> = {};
let client: AnyModule;
let server: AnyModule;
let JsonEachRowBody: AnyModule;
let JsonCompactEachRowBody: AnyModule;
let jsonParse: ReturnType<typeof jest.spyOn>;

const savedEnv: Record<string, string | undefined> = {};
const ENV_KEYS: Array<string> = [
  "TELEMETRY_WRITER_URL",
  "TELEMETRY_WRITER_NDJSON",
  "TELEMETRY_WRITER_COMPRESS",
  "TELEMETRY_WRITER_MAX_BODY_BYTES",
  "TELEMETRY_WRITER_WAIT_FOR_ASYNC_INSERT",
  "CLICKHOUSE_INSERT_JSON_COMPACT",
];

beforeAll(async () => {
  for (const key of ENV_KEYS) {
    savedEnv[key] = process.env[key];
    delete process.env[key];
  }

  setClusterKey(CLUSTER_KEY);

  let writerRouter: AnyModule;
  let clusterKeyAuthorization: AnyModule;
  let bodyReader: AnyModule;
  let bodyLimit: AnyModule;

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    clusterKeyAuthorization =
      require("Common/Server/Middleware/ClusterKeyAuthorization").default;
    bodyReader =
      require("Common/Server/Middleware/RequestBodyAfterAuthentication").default;
    bodyLimit = require("Common/Server/Utils/RequestBodyLimit");
    client = require("Common/Server/Utils/Telemetry/TelemetryWriterClient");
    server = require("Common/Server/Utils/Telemetry/TelemetryWriterServer");
    JsonEachRowBody =
      require("Common/Server/Utils/AnalyticsDatabase/JsonEachRowBody").default;
    JsonCompactEachRowBody =
      require("Common/Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody").default;
    writerRouter =
      require("../../FeatureSet/Telemetry/API/TelemetryWriter").default;
    // The real fan-in writer the route submits to, flushing at once.
    require("Common/Server/Utils/Telemetry/TelemetryFanInWriter").default.configure(
      {
        maxBatchRows: 10_000_000,
        maxWaitMs: 1,
        maxPendingRows: 100_000_000,
        maxPendingBytes: undefined,
        maxBatchBytes: undefined,
        retryMaxAttempts: 1,
      },
    );
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  keyHeaders = clusterKeyAuthorization.getClusterKeyHeaders();

  // This writer: the route as the App mounts it, with no body parser before it.
  const app: ExpressApplication = createExpressApp();
  app.use("/", writerRouter);
  app.use(errorAnswer);
  newWriter = await listen(app);

  /*
   * Writers older than NDJSON: the route as it was - the cluster key, the
   * body read as JSON, handleWriterInsert - and before #10222, behind
   * express.json(), which reads only a JSON body.
   */
  const olderDeps: AnyModule = {
    resolveTarget: (tableName: string): unknown => {
      return { model: { tableName } };
    },
    forwardingEnabled: false,
    waitForAsyncInsert: true,
    submit: async (
      _target: unknown,
      rows: Array<JSONObject>,
    ): Promise<{ flushed: Promise<void> }> => {
      olderWriterInserted.push(rows);
      return { flushed: Promise.resolve() };
    },
    submitLines: (): never => {
      throw new Error("a writer older than NDJSON submits no lines");
    },
  };
  const olderRoute: (bodyParser: RequestHandler) => ExpressApplication = (
    bodyParser: RequestHandler,
  ): ExpressApplication => {
    const olderApp: ExpressApplication = createExpressApp();
    olderApp.post(
      "/telemetry-writer/insert",
      (req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
        olderWriterContentTypes.push(String(req.headers["content-type"]));
        next();
      },
      clusterKeyAuthorization.isAuthorizedServiceMiddleware,
      bodyParser,
      async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
        const outcome: { statusCode: number; body: JSONObject } =
          await server.handleWriterInsert(req.body, olderDeps);
        res.status(outcome.statusCode).json(outcome.body);
      },
    );
    olderApp.use(errorAnswer);
    return olderApp;
  };

  olderWriters = [
    {
      label: "the release before NDJSON",
      listening: await listen(
        olderRoute(bodyReader.readJson(bodyLimit.REPORT_REQUEST_BODY_LIMIT)),
      ),
    },
    {
      label: "a writer reading its body with express.json()",
      listening: await listen(
        olderRoute(ExpressJson({ limit: "50mb" }) as RequestHandler),
      ),
    },
  ];

  /*
   * A writer of the release before compact rows (#12220): NDJSON read as
   * bytes, its first line parsed by a parser that knows no format - this
   * one's, with the format taken out of the first line, as that one never
   * read it - and its lines submitted as they came.
   */
  const ndjsonDeps: AnyModule = {
    ...olderDeps,
    submitLines: async (
      _target: unknown,
      lines: { chunks: Array<Buffer> },
    ): Promise<{ flushed: Promise<void> }> => {
      ndjsonWriterLines.push(Buffer.concat(lines.chunks));
      return { flushed: Promise.resolve() };
    },
  };
  const ndjsonApp: ExpressApplication = createExpressApp();
  ndjsonApp.post(
    "/telemetry-writer/insert",
    clusterKeyAuthorization.isAuthorizedServiceMiddleware,
    bodyReader.readBytes(bodyLimit.REPORT_REQUEST_BODY_LIMIT),
    async (req: ExpressRequest, res: ExpressResponse): Promise<void> => {
      const body: Buffer = req.body as Buffer;
      const headerEnd: number = body.indexOf(0x0a);
      const firstLine: string = body.toString("utf8", 0, headerEnd);
      const header: JSONObject = JSON.parse(firstLine) as JSONObject;

      ndjsonWriterFirstLines.push(firstLine);
      delete header["format"];

      const outcome: { statusCode: number; body: JSONObject } =
        await server.handleParsedWriterInsert(
          server.parseWriterNdjsonInsertRequest(
            Buffer.concat([
              Buffer.from(JSON.stringify(header)),
              body.subarray(headerEnd),
            ]),
          ),
          ndjsonDeps,
        );
      res.status(outcome.statusCode).json(outcome.body);
    },
  );
  ndjsonApp.use(errorAnswer);
  ndjsonWriter = await listen(ndjsonApp);
});

afterAll(async () => {
  await close(newWriter);
  await close(ndjsonWriter);
  for (const older of olderWriters) {
    await close(older.listening);
  }

  restoreClusterKey();

  for (const key of ENV_KEYS) {
    if (savedEnv[key] === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = savedEnv[key];
    }
  }
});

beforeEach(() => {
  mockInserts.length = 0;
  olderWriterInserted.length = 0;
  olderWriterContentTypes.length = 0;
  ndjsonWriterLines.length = 0;
  ndjsonWriterFirstLines.length = 0;
  for (const key of ENV_KEYS) {
    delete process.env[key];
  }
  jsonParse = jest.spyOn(JSON, "parse");
});

afterEach(() => {
  jsonParse?.mockRestore();
});

// JSON.parse calls on text of `chars` or more: a body parsed, not a first line.
function parsesOfAtLeast(chars: number): number {
  return jsonParse.mock.calls.filter((call: Array<unknown>): boolean => {
    return typeof call[0] === "string" && call[0].length >= chars;
  }).length;
}

interface Answer {
  status: number;
  body: JSONObject;
}

function post(data: {
  url?: string;
  body: Buffer;
  headers?: Dictionary<string>;
}): Promise<Answer> {
  const target: URL = new URL(
    "/telemetry-writer/insert",
    data.url || newWriter.url,
  );

  return new Promise<Answer>(
    (resolve: (answer: Answer) => void, reject: (err: Error) => void) => {
      const request: http.ClientRequest = http.request(
        {
          host: target.hostname,
          port: target.port,
          path: target.pathname,
          method: "POST",
          headers: {
            ...keyHeaders,
            "content-type": "application/x-ndjson",
            ...(data.headers || {}),
            "content-length": String(data.body.length),
          },
        },
        (response: http.IncomingMessage) => {
          const chunks: Array<Buffer> = [];

          response.on("data", (chunk: Buffer) => {
            chunks.push(chunk);
          });
          response.on("end", () => {
            const text: string = Buffer.concat(chunks).toString("utf8");

            resolve({
              status: response.statusCode || 0,
              body: text ? (JSON.parse(text) as JSONObject) : {},
            });
          });
        },
      );

      request.on("error", reject);
      request.end(data.body);
    },
  );
}

// A worker's rows, as ingest builds them for LogItemV3.
function logRows(count: number, offset: number = 0): Array<JSONObject> {
  return Array.from({ length: count }, (_value: unknown, index: number) => {
    const i: number = offset + index;
    return {
      _id: `row-${i}`,
      projectId: "6c7f1e2a-3b4d-4e5f-8a9b-0c1d2e3f4a5b",
      time: "2026-12-03 10:11:12.345678901",
      body:
        i % 3 === 0
          ? `GET /health 200 naïve 日本語 🚀 "quoted" \\ ${i}`
          : `GET /health 200 ${i}`,
      severityNumber: 9,
      attributes: {
        "http.status_code": 200,
        10: "ten",
        2: "two",
        line: "a\nb",
      },
      lone: i % 7 === 0 ? "\ud800" : "",
    };
  });
}

function ndjson(
  rows: Array<JSONObject>,
  header?: Partial<{ tableName: string; dedupToken: string; rowCount: number }>,
): Buffer {
  return Buffer.concat([
    client.encodeWriterNdjsonHeader({
      tableName: header?.tableName ?? "LogItemV3",
      dedupToken: header?.dedupToken ?? "worker-1:LogItemV3:0",
      rowCount: header?.rowCount ?? rows.length,
      clickhouseSettings: undefined,
    }),
    ...JsonEachRowBody.encode(rows),
  ]);
}

function encoded(rows: Array<JSONObject>): Buffer {
  return Buffer.concat(JsonEachRowBody.encode(rows));
}

const TARGET: AnyModule = {
  model: { tableName: "LogItemV3" },
  insertJsonRows: async (): Promise<void> => {
    throw new Error("the worker's transport never inserts directly");
  },
};

describe("an NDJSON post to /telemetry-writer/insert (#12220)", () => {
  test("its rows reach the table as the bytes the worker wrote, and none is parsed", async () => {
    const rows: Array<JSONObject> = logRows(20_000);
    const body: Buffer = ndjson(rows);

    expect(body.byteLength).toBeGreaterThan(2_000_000);

    const answer: Answer = await post({ body });

    expect(answer).toEqual({ status: 200, body: { rowsAccepted: 20_000 } });
    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("lines");
    expect(mockInserts[0]!.rowCount).toBe(20_000);
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
    // The first line, and the answer: nothing of the rows.
    expect(parsesOfAtLeast(1000)).toBe(0);
  }, 60000);

  test("gzip-compressed, the same", async () => {
    const rows: Array<JSONObject> = logRows(2000);

    const answer: Answer = await post({
      body: zlib.gzipSync(ndjson(rows)),
      headers: { "content-encoding": "gzip" },
    });

    expect(answer).toEqual({ status: 200, body: { rowsAccepted: 2000 } });
    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
    expect(parsesOfAtLeast(1000)).toBe(0);
  });

  // Each body built once the modules are loaded (beforeAll).
  test.each([
    [
      "a count its lines are not",
      (): Buffer => {
        return ndjson(logRows(3), { rowCount: 4 });
      },
      "The body holds 3 rows; its header counts 4.",
    ],
    [
      "a last row with no line feed",
      (): Buffer => {
        return ndjson(logRows(3)).subarray(0, -1);
      },
      "Row 3 does not end in a line feed.",
    ],
    [
      "a line that is not a JSON object",
      (): Buffer => {
        return Buffer.concat([
          ndjson(logRows(1), { rowCount: 2 }),
          Buffer.from("[1,2]\n"),
        ]);
      },
      "Row 2 is not a JSON object on a line of its own.",
    ],
    [
      "no first line",
      (): Buffer => {
        return Buffer.from(JSON.stringify(logRows(1)[0]));
      },
      "An NDJSON insert opens with a line of JSON naming its tableName, dedupToken and rowCount.",
    ],
    [
      "a first line that is not JSON",
      (): Buffer => {
        return Buffer.from('LogItemV3 3\n{"a":1}\n');
      },
      "The first line of an NDJSON insert must be a JSON object.",
    ],
    [
      "nothing",
      (): Buffer => {
        return Buffer.alloc(0);
      },
      "An NDJSON insert opens with a line of JSON naming its tableName, dedupToken and rowCount.",
    ],
  ])(
    "refused with 400, nothing inserted: %s",
    async (_what: string, body: () => Buffer, message: string) => {
      const answer: Answer = await post({ body: body() });

      expect(answer).toEqual({ status: 400, body: { message } });
      expect(mockInserts).toEqual([]);
    },
  );

  test("the JSON envelope is taken as ever", async () => {
    const rows: Array<JSONObject> = logRows(500);

    const answer: Answer = await post({
      body: Buffer.from(
        JSON.stringify({
          tableName: "LogItemV3",
          rows,
          dedupToken: "worker-2:LogItemV3:0",
        }),
      ),
      headers: { "content-type": "application/json" },
    });

    expect(answer).toEqual({ status: 200, body: { rowsAccepted: 500 } });
    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("rows");
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
  });
});

describe("workers and writers of either version, mid-upgrade (#12220)", () => {
  test("a new worker's rows reach a new writer as NDJSON, the bytes it wrote", async () => {
    process.env["TELEMETRY_WRITER_URL"] = newWriter.url;
    const rows: Array<JSONObject> = logRows(3000);

    await client.createTelemetryWriterTransport()(TARGET, rows, {
      dedupToken: "worker-3:LogItemV3:0",
      clickhouseSettings: undefined,
    });

    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("lines");
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
  });

  test("an older worker's envelope reaches a new writer, as it always did", async () => {
    process.env["TELEMETRY_WRITER_URL"] = newWriter.url;
    process.env["TELEMETRY_WRITER_NDJSON"] = "false";
    const rows: Array<JSONObject> = logRows(3000);

    await client.createTelemetryWriterTransport()(TARGET, rows, {
      dedupToken: "worker-4:LogItemV3:0",
      clickhouseSettings: undefined,
    });

    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("rows");
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
  });

  test("a new worker's NDJSON to an older writer is refused, and the same rows are posted as the envelope, which it takes", async () => {
    for (const older of olderWriters) {
      olderWriterInserted.length = 0;
      olderWriterContentTypes.length = 0;
      process.env["TELEMETRY_WRITER_URL"] = older.listening.url;

      // One transport: a worker's, for every group it posts.
      const transport: AnyModule = client.createTelemetryWriterTransport();
      const first: Array<JSONObject> = logRows(2000);
      const second: Array<JSONObject> = logRows(10, 2000);

      await transport(TARGET, first, {
        dedupToken: "worker-5:LogItemV3:0",
        clickhouseSettings: undefined,
      });
      await transport(TARGET, second, {
        dedupToken: "worker-5:LogItemV3:1",
        clickhouseSettings: undefined,
      });

      // Refused once; the rows again as the envelope; the next group straight so.
      expect([older.label, olderWriterContentTypes]).toEqual([
        older.label,
        ["application/x-ndjson", "application/json", "application/json"],
      ]);
      expect(olderWriterInserted).toHaveLength(2);
      expect(encoded(olderWriterInserted[0]!).equals(encoded(first))).toBe(
        true,
      );
      expect(encoded(olderWriterInserted[1]!).equals(encoded(second))).toBe(
        true,
      );
    }
  });
});

/*
 * ROWS WITH THEIR COLUMNS NAMED ONCE, OVER HTTP (#12225).
 *
 * A worker whose table writes its rows so posts a first line naming the
 * format, a line naming the columns, then each row's values. This writer
 * inserts them as they came, under the names line. A writer of the release
 * before reads the names line as a row that is no JSON object and refuses
 * the post: the worker posts the same rows as JSONEachRow lines, which that
 * writer takes. A writer older still refuses those too, and gets the
 * envelope.
 */
describe("rows with their columns named once, from workers to writers of every version (#12225)", () => {
  const NAMES: Array<string> = [
    "_id",
    "projectId",
    "time",
    "body",
    "severityNumber",
    "attributes",
    "lone",
    "traceId",
  ];

  // LogItemV3 as the service writes it for a worker: under its model's names.
  const COMPACT_TARGET: AnyModule = {
    model: { tableName: "LogItemV3" },
    insertJsonRows: async (): Promise<void> => {
      throw new Error("the worker's transport never inserts directly");
    },
    encodeJsonCompactLines: (rows: Array<JSONObject>): unknown => {
      return JsonCompactEachRowBody.encodeUnderNames(rows, NAMES, () => {
        return true;
      });
    },
  };

  function compactBody(rows: Array<JSONObject>): Buffer {
    const lines: { names: Buffer; chunks: Array<Buffer> } =
      JsonCompactEachRowBody.encodeUnderNames(rows, NAMES, () => {
        return true;
      });
    return Buffer.concat([lines.names, ...lines.chunks]);
  }

  test("a new worker's rows reach a new writer and the table as the bytes it wrote, under its names line", async () => {
    process.env["TELEMETRY_WRITER_URL"] = newWriter.url;
    const rows: Array<JSONObject> = logRows(20_000);

    await client.createTelemetryWriterTransport()(COMPACT_TARGET, rows, {
      dedupToken: "worker-6:LogItemV3:0",
      clickhouseSettings: undefined,
    });

    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("compact");
    expect(mockInserts[0]!.rowCount).toBe(20_000);
    expect(mockInserts[0]!.body.equals(compactBody(rows))).toBe(true);
    // The first line, the names line, the answer: nothing of the rows.
    expect(parsesOfAtLeast(1000)).toBe(0);
    // Fewer bytes than its JSONEachRow lines: each key written once.
    expect(mockInserts[0]!.body.byteLength).toBeLessThan(
      encoded(rows).byteLength * 0.85,
    );
  }, 60000);

  test("a compact post that is not what its first line says is refused with 400, and nothing inserted", async () => {
    const header: string = JSON.stringify({
      tableName: "LogItemV3",
      dedupToken: "worker-7:LogItemV3:0",
      rowCount: 2,
      format: "JSONCompactEachRowWithNames",
    });

    for (const [body, message] of [
      [
        `${header}\n["a","a"]\n[1]\n[2]\n`,
        "The line naming the columns must be a JSON array of distinct, non-empty strings.",
      ],
      [
        `${header}\n["a"]\n[1]\n{"a":2}\n`,
        "Row 2 is not a JSON array on a line of its own.",
      ],
      [
        `${header}\n["a"]\n[1]\n`,
        "The body holds 1 rows; its header counts 2.",
      ],
    ] as Array<[string, string]>) {
      const answer: Answer = await post({ body: Buffer.from(body) });

      expect(answer).toEqual({ status: 400, body: { message } });
    }

    expect(mockInserts).toEqual([]);
  });

  test("to a writer of the release before, the rows are refused at the names line, and posted again as JSONEachRow lines, which it takes", async () => {
    process.env["TELEMETRY_WRITER_URL"] = ndjsonWriter.url;

    // One transport: a worker's, for every group it posts.
    const transport: AnyModule = client.createTelemetryWriterTransport();
    const first: Array<JSONObject> = logRows(2000);
    const second: Array<JSONObject> = logRows(10, 2000);

    await transport(COMPACT_TARGET, first, {
      dedupToken: "worker-8:LogItemV3:0",
      clickhouseSettings: undefined,
    });
    await transport(COMPACT_TARGET, second, {
      dedupToken: "worker-8:LogItemV3:1",
      clickhouseSettings: undefined,
    });

    // Refused once; the rows again as lines; the next group straight so.
    expect(
      ndjsonWriterFirstLines.map((line: string) => {
        return line.includes('"format":"JSONCompactEachRowWithNames"');
      }),
    ).toEqual([true, false, false]);
    expect(ndjsonWriterLines).toHaveLength(2);
    expect(ndjsonWriterLines[0]!.equals(encoded(first))).toBe(true);
    expect(ndjsonWriterLines[1]!.equals(encoded(second))).toBe(true);
  });

  test("to a writer older than NDJSON, the rows are refused twice, and land as the envelope", async () => {
    for (const older of olderWriters) {
      olderWriterInserted.length = 0;
      olderWriterContentTypes.length = 0;
      process.env["TELEMETRY_WRITER_URL"] = older.listening.url;

      const transport: AnyModule = client.createTelemetryWriterTransport();
      const first: Array<JSONObject> = logRows(500);
      const second: Array<JSONObject> = logRows(10, 500);

      await transport(COMPACT_TARGET, first, {
        dedupToken: "worker-9:LogItemV3:0",
        clickhouseSettings: undefined,
      });
      await transport(COMPACT_TARGET, second, {
        dedupToken: "worker-9:LogItemV3:1",
        clickhouseSettings: undefined,
      });

      expect([older.label, olderWriterContentTypes]).toEqual([
        older.label,
        [
          "application/x-ndjson",
          "application/x-ndjson",
          "application/json",
          "application/json",
        ],
      ]);
      expect(olderWriterInserted).toHaveLength(2);
      expect(encoded(olderWriterInserted[0]!).equals(encoded(first))).toBe(
        true,
      );
      expect(encoded(olderWriterInserted[1]!).equals(encoded(second))).toBe(
        true,
      );
    }
  });

  test("a writer with CLICKHOUSE_INSERT_JSON_COMPACT=false refuses the compact rows, and takes them as JSONEachRow lines", async () => {
    process.env["TELEMETRY_WRITER_URL"] = newWriter.url;
    // Read by the writer's route, here in the worker's process too.
    process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";
    const rows: Array<JSONObject> = logRows(300);

    await client.createTelemetryWriterTransport()(COMPACT_TARGET, rows, {
      dedupToken: "worker-10:LogItemV3:0",
      clickhouseSettings: undefined,
    });

    expect(mockInserts).toHaveLength(1);
    expect(mockInserts[0]!.kind).toBe("lines");
    expect(mockInserts[0]!.body.equals(encoded(rows))).toBe(true);
  });
});
