/*
 * Pre-parse 429 shedding and leak-free admission accounting for
 * /telemetry-writer/insert (#11739).
 *
 * Mounts the real API/TelemetryWriter router over HTTP with no global body
 * parser before it (matching StartServer), real ClusterKeyAuthorization, and
 * real RequestBodyAfterAuthentication.readJson, verifying:
 *   1. Saturated request-count cap returns 429 BEFORE body reading / JSON.parse.
 *   2. Saturated in-flight byte budget returns 429 BEFORE body reading / JSON.parse.
 *   3. Malformed JSON (400), invalid gzip (400), handler errors (500), and
 *      prematurely aborted client TCP streams never leak slots or byte budget.
 *   4. Unauthenticated requests are still refused 400 before touching the gate.
 */
import {
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  createExpressApp,
} from "Common/Server/Utils/Express";
import { InflightGate } from "Common/Server/Utils/Telemetry/TelemetryWriterServer";
import {
  restoreClusterKey,
  setClusterKey,
} from "Common/Tests/Server/TestingUtils/ShippedClusterKeys";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import http from "http";
import { AddressInfo } from "net";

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

jest.mock("Common/Server/Services/Index", () => {
  return { __esModule: true, AnalyticsServices: [] };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryFanInWriter", () => {
  return { __esModule: true, default: { submit: jest.fn() } };
});

const mockRecordShed: ReturnType<typeof jest.fn> = jest.fn(
  async (): Promise<void> => {},
);
jest.mock("Common/Server/Utils/Telemetry/TelemetryWriterShedMetrics", () => {
  return {
    __esModule: true,
    getRecentShedCount: jest.fn(async (): Promise<number> => {
      return 0;
    }),
    recordShed: (): unknown => {
      return mockRecordShed();
    },
  };
});

type InsertHandlerMock = (body: unknown) => Promise<{
  statusCode: number;
  body: JSONObject;
}>;

let activeInsertMock: InsertHandlerMock = async () => {
  return { statusCode: 200, body: { rowsAccepted: 1 } };
};

jest.mock("Common/Server/Utils/Telemetry/TelemetryWriterServer", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryWriterServer",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    createTableTargetResolver: (): unknown => {
      return (): null => {
        return null;
      };
    },
    handleWriterInsert: (body: unknown): unknown => {
      return activeInsertMock(body);
    },
  };
});

type AnyModule = any; // eslint-disable-line @typescript-eslint/no-explicit-any

const CLUSTER_KEY: string = "pre-parse-shed-test-cluster-key-9e4f1a2c";

interface RunningServer {
  server: http.Server;
  port: number;
  keyHeaders: Dictionary<string>;
  bodyReader: AnyModule;
  gate: InflightGate;
}

interface HttpAnswer {
  status: number;
  body: JSONObject;
}

async function startWriterServer(env: {
  maxRequests: number;
  maxBytes: number;
}): Promise<RunningServer> {
  const savedMaxReq: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];
  const savedMaxBytes: string | undefined =
    process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];

  process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = String(
    env.maxRequests,
  );
  process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = String(env.maxBytes);

  let writerMod: AnyModule;
  let keyHeaders: Dictionary<string> = {};
  let bodyReader: AnyModule;

  try {
    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      keyHeaders =
        require("Common/Server/Middleware/ClusterKeyAuthorization").default.getClusterKeyHeaders();
      bodyReader =
        require("Common/Server/Middleware/RequestBodyAfterAuthentication").default;
      writerMod = require("../../FeatureSet/Telemetry/API/TelemetryWriter");
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    });
  } finally {
    if (savedMaxReq === undefined) {
      delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"];
    } else {
      process.env["TELEMETRY_WRITER_MAX_INFLIGHT_REQUESTS"] = savedMaxReq;
    }
    if (savedMaxBytes === undefined) {
      delete process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"];
    } else {
      process.env["TELEMETRY_WRITER_MAX_INFLIGHT_BYTES"] = savedMaxBytes;
    }
  }

  const app: ExpressApplication = createExpressApp();
  app.use("/", writerMod.default);
  app.use(
    (
      err: Record<string, unknown>,
      _req: ExpressRequest,
      res: ExpressResponse,
      _next: NextFunction,
    ): void => {
      res.status(Number(err["status"]) || 500).json({
        type: err["type"],
        message: err["message"],
      });
    },
  );

  const server: http.Server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });

  return {
    server,
    port: (server.address() as AddressInfo).port,
    keyHeaders,
    bodyReader,
    gate: writerMod.getTelemetryWriterInflightGate() as InflightGate,
  };
}

function stopServer(server: http.Server): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
}

function postRaw(data: {
  port: number;
  body: Buffer;
  headers?: Dictionary<string>;
}): Promise<HttpAnswer> {
  return new Promise<HttpAnswer>(
    (resolve: (answer: HttpAnswer) => void, reject: (err: Error) => void) => {
      const request: http.ClientRequest = http.request(
        {
          host: "127.0.0.1",
          port: data.port,
          path: "/telemetry-writer/insert",
          method: "POST",
          headers: {
            "content-type": "application/json",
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

      request.on("error", (err: NodeJS.ErrnoException) => {
        if (err.code !== "EPIPE" && err.code !== "ECONNRESET") {
          reject(err);
        }
      });
      request.end(data.body);
    },
  );
}

function makePayload(paddingBytes: number): Buffer {
  return Buffer.from(
    JSON.stringify({
      tableName: "LogTable",
      dedupToken: "worker-tok",
      rows: [{ body: "x".repeat(paddingBytes) }],
    }),
  );
}

function waitMs(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

describe("API/TelemetryWriter pre-parse 429 shedding and byte budget (#11739)", () => {
  let running: RunningServer | null = null;

  beforeEach(() => {
    setClusterKey(CLUSTER_KEY);
    mockRecordShed.mockClear();
    activeInsertMock = async () => {
      return { statusCode: 200, body: { rowsAccepted: 1 } };
    };
  });

  afterEach(async () => {
    jest.restoreAllMocks();
    if (running) {
      await stopServer(running.server);
      running = null;
    }
    restoreClusterKey();
  });

  test("sheds with 429 BEFORE reading or JSON.parsing body when inflight request cap is saturated", async () => {
    running = await startWriterServer({ maxRequests: 1, maxBytes: 50_000_000 });

    let releaseFirst: (() => void) | null = null;
    let firstEnteredHandler: () => void = () => {};
    const firstEntered: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        firstEnteredHandler = resolve;
      },
    );

    activeInsertMock = async () => {
      firstEnteredHandler();
      await new Promise<void>((resolve: () => void) => {
        releaseFirst = resolve;
      });
      return { statusCode: 200, body: { rowsAccepted: 1 } };
    };

    const bodyReadSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      running.bodyReader,
      "isRead",
    );
    const jsonParseSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      JSON,
      "parse",
    );

    const firstReq: Promise<HttpAnswer> = postRaw({
      port: running.port,
      body: makePayload(100),
      headers: running.keyHeaders,
    });

    await firstEntered;
    expect(running.gate.inflight).toBe(1);

    // Clear spies now that request 1 is parked inside handleWriterInsert.
    bodyReadSpy.mockClear();
    jsonParseSpy.mockClear();

    const shedPayload: Buffer = makePayload(200_000);
    const shedAnswer: HttpAnswer = await postRaw({
      port: running.port,
      body: shedPayload,
      headers: running.keyHeaders,
    });

    expect(shedAnswer.status).toBe(429);
    expect(mockRecordShed).toHaveBeenCalledTimes(1);
    // Body reader never ran and the 200 KB payload was never JSON.parsed.
    expect(bodyReadSpy).not.toHaveBeenCalled();
    const bigParses: Array<Array<unknown>> = jsonParseSpy.mock.calls.filter(
      (call: Array<unknown>) => {
        return typeof call[0] === "string" && call[0].length >= 100_000;
      },
    );
    expect(bigParses).toHaveLength(0);

    // Release request 1 -> gate drains to 0 and a subsequent request succeeds.
    releaseFirst!();
    const firstAnswer: HttpAnswer = await firstReq;
    expect(firstAnswer.status).toBe(200);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);

    activeInsertMock = async () => {
      return { statusCode: 200, body: { rowsAccepted: 1 } };
    };
    const afterRecovery: HttpAnswer = await postRaw({
      port: running.port,
      body: makePayload(100),
      headers: running.keyHeaders,
    });
    expect(afterRecovery.status).toBe(200);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);
  });

  test("sheds with 429 BEFORE reading or JSON.parsing body when inflight byte budget is saturated", async () => {
    running = await startWriterServer({ maxRequests: 10, maxBytes: 10_000 });

    let releaseFirst: (() => void) | null = null;
    let firstEnteredHandler: () => void = () => {};
    const firstEntered: Promise<void> = new Promise<void>(
      (resolve: () => void) => {
        firstEnteredHandler = resolve;
      },
    );

    activeInsertMock = async () => {
      firstEnteredHandler();
      await new Promise<void>((resolve: () => void) => {
        releaseFirst = resolve;
      });
      return { statusCode: 200, body: { rowsAccepted: 1 } };
    };

    const bodyReadSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      running.bodyReader,
      "isRead",
    );

    // ~7 KB payload -> occupies 7 KB of the 10 KB budget.
    const firstReq: Promise<HttpAnswer> = postRaw({
      port: running.port,
      body: makePayload(7000),
      headers: running.keyHeaders,
    });

    await firstEntered;
    expect(running.gate.inflight).toBe(1);
    expect(running.gate.inflightBytes).toBeGreaterThan(7000);

    bodyReadSpy.mockClear();

    // ~5 KB payload would push total to ~12 KB > 10 KB -> 429 before body read!
    const shedAnswer: HttpAnswer = await postRaw({
      port: running.port,
      body: makePayload(5000),
      headers: running.keyHeaders,
    });

    expect(shedAnswer.status).toBe(429);
    expect(bodyReadSpy).not.toHaveBeenCalled();
    expect(mockRecordShed).toHaveBeenCalledTimes(1);

    releaseFirst!();
    expect((await firstReq).status).toBe(200);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);
  });

  test("never leaks gate slots or byte budget on malformed JSON, bad gzip, handler throw, or aborted TCP stream", async () => {
    running = await startWriterServer({ maxRequests: 1, maxBytes: 50_000 });

    // 1. Malformed JSON (400 from RequestBodyAfterAuthentication.readJson)
    const badJson: HttpAnswer = await postRaw({
      port: running.port,
      body: Buffer.from("{not-valid-json"),
      headers: running.keyHeaders,
    });
    expect(badJson.status).toBe(400);
    await waitMs(20);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);

    // 2. Corrupt gzip body (400 from GzipRequestBodyMiddleware)
    const badGzip: HttpAnswer = await postRaw({
      port: running.port,
      body: Buffer.from("not-really-gzipped-bytes"),
      headers: { ...running.keyHeaders, "content-encoding": "gzip" },
    });
    expect(badGzip.status).toBe(400);
    await waitMs(20);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);

    // 3. Unexpected throw from handleWriterInsert (500)
    activeInsertMock = async () => {
      throw new Error("boom");
    };
    const serverErr: HttpAnswer = await postRaw({
      port: running.port,
      body: makePayload(500),
      headers: running.keyHeaders,
    });
    expect(serverErr.status).toBe(500);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);

    // 4. Client declares a 20 KB body, sends 10 bytes, then abruptly destroys the socket!
    await new Promise<void>((resolve: () => void) => {
      const req: http.ClientRequest = http.request({
        host: "127.0.0.1",
        port: running!.port,
        path: "/telemetry-writer/insert",
        method: "POST",
        headers: {
          "content-type": "application/json",
          ...running!.keyHeaders,
          "content-length": "20000",
        },
      });
      req.on("error", () => {
        // expected when we destroy the socket
      });
      req.write('{"partial":');
      setTimeout(() => {
        req.destroy();
        resolve();
      }, 30);
    });

    // Give the server socket close event a brief window to fire.
    for (let attempt: number = 0; attempt < 20; attempt++) {
      if (running.gate.inflight === 0 && running.gate.inflightBytes === 0) {
        break;
      }
      await waitMs(20);
    }
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);

    // Confirm the single slot is completely healthy afterwards.
    activeInsertMock = async () => {
      return { statusCode: 200, body: { rowsAccepted: 1 } };
    };
    const healthy: HttpAnswer = await postRaw({
      port: running.port,
      body: makePayload(200),
      headers: running.keyHeaders,
    });
    expect(healthy.status).toBe(200);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);
  });

  test("unauthenticated requests are refused 400 before touching the inflight gate or shed metrics", async () => {
    running = await startWriterServer({ maxRequests: 1, maxBytes: 1000 });
    // Artificially saturate the gate to prove auth runs first.
    expect(running.gate.tryAcquire(1000)).toBe(true);

    const noKey: HttpAnswer = await postRaw({
      port: running.port,
      body: makePayload(500),
    });
    expect(noKey.status).toBe(400);
    expect(mockRecordShed).not.toHaveBeenCalled();

    running.gate.release(1000);
    expect(running.gate.inflight).toBe(0);
    expect(running.gate.inflightBytes).toBe(0);
  });
});
