import { EventEmitter } from "events";
import IngestRequestMetrics, {
  bodyBytesOf,
  bytesReadOf,
  ingestMetricsMiddleware,
} from "../../FeatureSet/Telemetry/Middleware/IngestRequestMetrics";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
  RequestHandler,
} from "Common/Server/Utils/Express";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

// JSON.stringify as jest.spyOn types it: its last overload.
type Stringify = (
  value: unknown,
  replacer?: Array<string | number> | null,
  space?: string | number,
) => string;

/*
 * THE PAYLOAD SIZE IS WHAT WAS READ, NOT THE PARSED BODY SERIALIZED AGAIN
 * (#12290).
 *
 * OneUptime's own ingest metrics (telemetry.ingest.request.payload.size and
 * telemetry.ingest.bytes) measured a body StartServer had parsed - a server
 * monitor's report, an incoming request's, a probe's batch - by
 * JSON.stringify of the parsed body when the middleware ran, and a body a
 * route read after its key - Fluent, syslog, security events and the rest -
 * the same way once the route had answered, over the body as the handler
 * left it: Fluent's { entries } of up to 50 MiB. A full serialization of
 * every such batch, on the event loop, for a number that was not even what
 * was sent.
 *
 * Now a body is measured as it was read: its Content-Length (the bytes
 * sent, before their coding is undone) or, sent without one, the bytes the
 * App's parsers read (OneUptimeRequest.bodyBytesRead), or the body itself
 * while it is still bytes or text. Nothing parsed is serialized again.
 */

interface Recorded {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

let bytesCounted: Array<Recorded>;
let sizesRecorded: Array<Recorded>;
let requestsCounted: Array<Recorded>;

function requestOf(data: {
  headers?: Record<string, string> | undefined;
  body?: unknown;
  bodyBytesRead?: number | undefined;
}): ExpressRequest {
  const req: Partial<OneUptimeRequest> = {
    headers: data.headers || {},
    body: data.body,
  };

  if (data.bodyBytesRead !== undefined) {
    req.bodyBytesRead = data.bodyBytesRead;
  }

  return req as unknown as ExpressRequest;
}

function responseOf(statusCode: number): ExpressResponse & EventEmitter {
  return Object.assign(new EventEmitter(), {
    statusCode,
    headersSent: true,
  }) as unknown as ExpressResponse & EventEmitter;
}

// A parsed batch of about `mib` MiB, as Fluent's route leaves it.
function parsedBatchOf(mib: number): JSONObject {
  const entries: Array<JSONObject> = [];
  const message: string = "x".repeat(1000);

  for (let i: number = 0; i < mib * 1024; i++) {
    entries.push({ message, level: "info", index: i });
  }

  return { entries };
}

const ATTRIBUTES: Record<string, string> = {
  "telemetry.signal": "logs",
  "telemetry.surface": TelemetryIngestSurface.Fluent,
};

beforeEach(() => {
  bytesCounted = [];
  sizesRecorded = [];
  requestsCounted = [];

  jest.spyOn(AppMetrics, "getIngestBytesCounter").mockReturnValue({
    add: (value: number, attributes?: Record<string, unknown>): void => {
      bytesCounted.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestBytesCounter>);
  jest.spyOn(AppMetrics, "getIngestPayloadBytes").mockReturnValue({
    record: (value: number, attributes?: Record<string, unknown>): void => {
      sizesRecorded.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestPayloadBytes>);
  jest.spyOn(AppMetrics, "getIngestCounter").mockReturnValue({
    add: (value: number, attributes?: Record<string, unknown>): void => {
      requestsCounted.push({ value, attributes });
    },
  } as unknown as ReturnType<typeof AppMetrics.getIngestCounter>);
  jest.spyOn(AppMetrics, "getIngestDuration").mockReturnValue({
    record: (): void => {},
  } as unknown as ReturnType<typeof AppMetrics.getIngestDuration>);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a parsed body is never serialized to be measured (#12290)", () => {
  test("bodyBytesOf measures bytes and text, and nothing parsed", () => {
    expect(bodyBytesOf(Buffer.from("hello"))).toBe(5);
    expect(bodyBytesOf(new Uint8Array(7))).toBe(7);
    expect(bodyBytesOf("café")).toBe(Buffer.byteLength("café"));
    expect(bodyBytesOf({ a: 1 })).toBe(0);
    expect(bodyBytesOf([1, 2, 3])).toBe(0);
    expect(bodyBytesOf({})).toBe(0);
    expect(bodyBytesOf(null)).toBe(0);
    expect(bodyBytesOf(undefined)).toBe(0);
    expect(bodyBytesOf(42)).toBe(0);
  });

  test("a 10 MiB parsed batch, measured when the middleware runs and when the route answers, is not serialized", () => {
    const batch: JSONObject = parsedBatchOf(10);
    const stringify: SpyInstance<Stringify> = jest.spyOn(JSON, "stringify");

    // Read by StartServer, before the route.
    const before: ExpressRequest = requestOf({
      headers: { "content-length": "10485760" },
      body: batch,
      bodyBytesRead: 10485760,
    });
    const beforeRes: ExpressResponse & EventEmitter = responseOf(200);
    ingestMetricsMiddleware("server-monitor", "server-monitor")(
      before,
      beforeRes,
      jest.fn(),
    );
    beforeRes.emit("finish");

    // Read after the key, then reshaped by the handler.
    const after: ExpressRequest = requestOf({ headers: {} });
    const afterRes: ExpressResponse & EventEmitter = responseOf(200);
    ingestMetricsMiddleware("logs", TelemetryIngestSurface.Fluent)(
      after,
      afterRes,
      jest.fn(),
    );
    (after as OneUptimeRequest).bodyBytesRead = 9_000_000;
    (after as { body?: unknown }).body = batch;
    afterRes.emit("finish");

    const serializedTheBatch: number = stringify.mock.calls.filter(
      (call: Parameters<typeof JSON.stringify>) => {
        return call[0] === batch;
      },
    ).length;
    stringify.mockRestore();

    expect(serializedTheBatch).toBe(0);
    expect(
      bytesCounted.map((recorded: Recorded): number => {
        return recorded.value;
      }),
    ).toEqual([10485760, 9_000_000]);
  });
});

describe("what a body is measured at (#12290)", () => {
  test.each([
    {
      how: "read, with a Content-Length: the Content-Length, the bytes sent",
      headers: { "content-length": "1234" },
      body: { parsed: true },
      bodyBytesRead: 4000,
      measured: 1234,
    },
    {
      how: "read gzip, with a Content-Length: the compressed Content-Length, not the inflated bytes",
      headers: { "content-length": "300", "content-encoding": "gzip" },
      body: Buffer.alloc(5000),
      bodyBytesRead: 300,
      measured: 300,
    },
    {
      how: "read chunked: the bytes the parser read",
      headers: {},
      body: { parsed: true },
      bodyBytesRead: 4321,
      measured: 4321,
    },
    {
      how: "read gzip chunked: the compressed bytes read, not the inflated ones held",
      headers: { "content-encoding": "gzip" },
      body: Buffer.alloc(5000),
      bodyBytesRead: 250,
      measured: 250,
    },
    {
      how: "bytes held, with no count: their length",
      headers: {},
      body: Buffer.alloc(777),
      bodyBytesRead: undefined,
      measured: 777,
    },
    {
      how: "text held, with no count: its UTF-8 bytes",
      headers: {},
      body: "ü line",
      bodyBytesRead: undefined,
      measured: Buffer.byteLength("ü line"),
    },
    {
      how: "unread: nothing, whatever its Content-Length says",
      headers: { "content-length": "99999" },
      body: undefined,
      bodyBytesRead: undefined,
      measured: 0,
    },
    {
      how: "parsed with no count: nothing yet (the route's answer decides)",
      headers: { "content-length": "99999" },
      body: { parsed: true },
      bodyBytesRead: undefined,
      measured: 0,
    },
    {
      how: "read and empty: nothing",
      headers: { "content-length": "0" },
      body: {},
      bodyBytesRead: 0,
      measured: 0,
    },
    {
      how: "a Content-Length that is no number: the bytes read",
      headers: { "content-length": "lots" },
      body: { parsed: true },
      bodyBytesRead: 64,
      measured: 64,
    },
  ])(
    "$how",
    ({
      headers,
      body,
      bodyBytesRead,
      measured,
    }: {
      headers: Record<string, string>;
      body: unknown;
      bodyBytesRead: number | undefined;
      measured: number;
    }) => {
      expect(bytesReadOf(requestOf({ headers, body, bodyBytesRead }))).toBe(
        measured,
      );
    },
  );

  test("a body StartServer read is recorded when the middleware runs, at what was read", () => {
    const req: ExpressRequest = requestOf({
      body: { report: "parsed" },
      bodyBytesRead: 2048,
    });
    const res: ExpressResponse & EventEmitter = responseOf(200);

    ingestMetricsMiddleware("server-monitor", "server-monitor")(
      req,
      res,
      jest.fn(),
    );

    // Before the route answers.
    expect(bytesCounted).toEqual([
      {
        value: 2048,
        attributes: {
          "telemetry.signal": "server-monitor",
          "telemetry.surface": "server-monitor",
        },
      },
    ]);

    // Once only: the answer records no size again.
    res.emit("finish");
    res.emit("close");
    expect(bytesCounted).toHaveLength(1);
    expect(sizesRecorded).toHaveLength(1);
    expect(requestsCounted).toHaveLength(1);
  });

  test("a body read after the key is recorded once the route answers, at what was read, whatever the handler made of it", () => {
    const req: ExpressRequest = requestOf({
      headers: { "content-length": "5120" },
    });
    const res: ExpressResponse & EventEmitter = responseOf(200);

    ingestMetricsMiddleware("logs", TelemetryIngestSurface.Fluent)(
      req,
      res,
      jest.fn(),
    );
    expect(bytesCounted).toHaveLength(0);

    // The route reads it, then reshapes it.
    (req as OneUptimeRequest).bodyBytesRead = 5120;
    (req as { body?: unknown }).body = { entries: [{ message: "a" }] };

    res.emit("finish");

    expect(bytesCounted).toEqual([{ value: 5120, attributes: ATTRIBUTES }]);
    expect(sizesRecorded).toEqual([{ value: 5120, attributes: ATTRIBUTES }]);
  });

  test("a body read after the key and then refused is still recorded: it was received", () => {
    const req: ExpressRequest = requestOf({});
    const res: ExpressResponse & EventEmitter = responseOf(400);

    ingestMetricsMiddleware("logs", TelemetryIngestSurface.Fluent)(
      req,
      res,
      jest.fn(),
    );
    (req as OneUptimeRequest).bodyBytesRead = 700;
    (req as { body?: unknown }).body = [];
    res.emit("finish");

    expect(bytesCounted).toEqual([{ value: 700, attributes: ATTRIBUTES }]);
    expect(requestsCounted[0]!.attributes).toEqual({
      ...ATTRIBUTES,
      outcome: "rejected",
    });
  });

  test("a body never read: accepted, its Content-Length, as before; refused, nothing, as before", () => {
    const accepted: ExpressRequest = requestOf({
      headers: { "content-length": "2500" },
    });
    const acceptedRes: ExpressResponse & EventEmitter = responseOf(202);
    ingestMetricsMiddleware("logs", TelemetryIngestSurface.Fluent)(
      accepted,
      acceptedRes,
      jest.fn(),
    );
    acceptedRes.emit("finish");

    const refused: ExpressRequest = requestOf({
      headers: { "content-length": "99999" },
    });
    const refusedRes: ExpressResponse & EventEmitter = responseOf(401);
    ingestMetricsMiddleware("logs", TelemetryIngestSurface.Fluent)(
      refused,
      refusedRes,
      jest.fn(),
    );
    refusedRes.emit("finish");

    expect(bytesCounted).toEqual([{ value: 2500, attributes: ATTRIBUTES }]);
  });

  test("an explicit recordPayloadSize still wins over the measure at the answer", () => {
    const req: ExpressRequest = requestOf({
      headers: { "content-length": "4096" },
    });
    const res: ExpressResponse & EventEmitter = responseOf(200);

    ingestMetricsMiddleware("traces", TelemetryIngestSurface.OtelTraces)(
      req,
      res,
      jest.fn(),
    );
    IngestRequestMetrics.recordPayloadSize(req, 4096);
    (req as OneUptimeRequest).bodyBytesRead = 9999;
    res.emit("finish");

    expect(
      bytesCounted.map((recorded: Recorded): number => {
        return recorded.value;
      }),
    ).toEqual([4096]);
  });

  test("the middleware is mounted as before: next is called once, whatever the body", () => {
    const next: NextFunction = jest.fn();
    const middleware: RequestHandler = ingestMetricsMiddleware(
      "logs",
      TelemetryIngestSurface.Fluent,
    );

    middleware(
      requestOf({ body: parsedBatchOf(1), bodyBytesRead: 100 }),
      responseOf(200),
      next,
    );

    expect(next).toHaveBeenCalledTimes(1);
  });
});
