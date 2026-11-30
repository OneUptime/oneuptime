import { EventEmitter } from "events";
import fs from "fs";
import path from "path";
import IngestRequestMetrics, {
  bodyBytesOf,
  ingestMetricsMiddleware,
} from "../../FeatureSet/Telemetry/Middleware/IngestRequestMetrics";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import Telemetry from "Common/Server/Utils/Telemetry";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";
import TelemetryUsageIngestTracker from "Common/Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import AnalyticsTableName from "Common/Types/AnalyticsDatabase/AnalyticsTableName";
import Redis from "Common/Server/Infrastructure/Redis";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler,
} from "Common/Server/Utils/Express";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

interface RecordedMetricCall {
  value: number;
  attributes?: Record<string, unknown> | undefined;
}

function makeFakeReq(overrides?: Partial<ExpressRequest>): ExpressRequest {
  return {
    headers: {},
    body: undefined,
    ...overrides,
  } as unknown as ExpressRequest;
}

function makeFakeRes(
  statusCode: number = 200,
  headersSent: boolean = true,
): ExpressResponse & EventEmitter {
  const emitter: EventEmitter = new EventEmitter();
  return Object.assign(emitter, {
    statusCode,
    headersSent,
  }) as unknown as ExpressResponse & EventEmitter;
}

describe("Telemetry Ingest Size & Pipeline Self-Observability", () => {
  let ingestBytesCalls: Array<RecordedMetricCall>;
  let payloadHistogramCalls: Array<RecordedMetricCall>;
  let requestCounterCalls: Array<RecordedMetricCall>;
  let requestDurationCalls: Array<RecordedMetricCall>;

  beforeEach(() => {
    ingestBytesCalls = [];
    payloadHistogramCalls = [];
    requestCounterCalls = [];
    requestDurationCalls = [];

    jest.spyOn(AppMetrics, "getIngestBytesCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        ingestBytesCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getIngestBytesCounter>);

    jest.spyOn(AppMetrics, "getIngestPayloadBytes").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        payloadHistogramCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getIngestPayloadBytes>);

    jest.spyOn(AppMetrics, "getIngestCounter").mockReturnValue({
      add: (value: number, attributes?: Record<string, unknown>): void => {
        requestCounterCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getIngestCounter>);

    jest.spyOn(AppMetrics, "getIngestDuration").mockReturnValue({
      record: (value: number, attributes?: Record<string, unknown>): void => {
        requestDurationCalls.push({ value, attributes });
      },
    } as unknown as ReturnType<typeof AppMetrics.getIngestDuration>);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("emits both telemetry.ingest.bytes and telemetry.ingest.request.payload.size for pre-parsed bodies", () => {
    const body: Buffer = Buffer.alloc(16_384, 0x61);
    const req: ExpressRequest = makeFakeReq({ body });
    const res: ExpressResponse & EventEmitter = makeFakeRes(200, true);
    const next: NextFunction = jest.fn();

    const middleware: RequestHandler = ingestMetricsMiddleware(
      "logs",
      TelemetryIngestSurface.OtelLogs,
    );
    middleware(req, res, next);
    expect(next).toHaveBeenCalledTimes(1);

    res.emit("finish");

    expect(ingestBytesCalls).toEqual([
      {
        value: 16_384,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": TelemetryIngestSurface.OtelLogs,
        },
      },
    ]);
    expect(payloadHistogramCalls).toEqual([
      {
        value: 16_384,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": TelemetryIngestSurface.OtelLogs,
        },
      },
    ]);
    expect(requestCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": TelemetryIngestSurface.OtelLogs,
          outcome: "accepted",
        },
      },
    ]);
    expect(requestDurationCalls).toHaveLength(1);
    expect(requestDurationCalls[0]!.value).toBeGreaterThanOrEqual(0);
  });

  test("records late payload size once when explicit recordPayloadSize is called after key verification", () => {
    const req: ExpressRequest = makeFakeReq({
      headers: { "content-length": "4096" },
    });
    const res: ExpressResponse & EventEmitter = makeFakeRes(200, true);
    const next: NextFunction = jest.fn();

    const middleware: RequestHandler = ingestMetricsMiddleware(
      "traces",
      TelemetryIngestSurface.OtelTraces,
    );
    middleware(req, res, next);

    // Not emitted before the body is read.
    expect(ingestBytesCalls).toHaveLength(0);

    // Explicit wire byte report (e.g. OtelRequestMiddleware.readBodyAfterKey).
    IngestRequestMetrics.recordPayloadSize(req, 4_096);
    // Second call must be ignored (no double counting).
    IngestRequestMetrics.recordPayloadSize(req, 9_999);

    res.emit("finish");
    res.emit("close");

    expect(ingestBytesCalls).toHaveLength(1);
    expect(ingestBytesCalls[0]!.value).toBe(4_096);
    expect(payloadHistogramCalls).toHaveLength(1);
    expect(payloadHistogramCalls[0]!.value).toBe(4_096);
    expect(requestCounterCalls).toHaveLength(1);
  });

  test("falls back to late req.body or Content-Length for accepted routes parsed downstream, but skips unparsed 401 rejections", () => {
    // 1. Accepted route whose body was parsed after auth (e.g., AppBodyParsers).
    const acceptedReq: ExpressRequest = makeFakeReq({
      headers: { "content-length": "2500" },
    });
    const acceptedRes: ExpressResponse & EventEmitter = makeFakeRes(200, true);
    const middleware: RequestHandler = ingestMetricsMiddleware(
      "session-replay",
      "session-replay",
    );
    middleware(acceptedReq, acceptedRes, jest.fn());
    acceptedRes.emit("finish");

    expect(ingestBytesCalls).toEqual([
      {
        value: 2_500,
        attributes: {
          "telemetry.signal": "session-replay",
          "telemetry.surface": "session-replay",
        },
      },
    ]);

    // 2. Rejected 401 route whose body was never read — must NOT emit wire bytes.
    ingestBytesCalls.length = 0;
    const rejectedReq: ExpressRequest = makeFakeReq({
      headers: { "content-length": "99999" },
    });
    const rejectedRes: ExpressResponse & EventEmitter = makeFakeRes(401, true);
    middleware(rejectedReq, rejectedRes, jest.fn());
    rejectedRes.emit("finish");

    expect(ingestBytesCalls).toHaveLength(0);
    expect(
      requestCounterCalls[requestCounterCalls.length - 1]!.attributes,
    ).toEqual({
      "telemetry.signal": "session-replay",
      "telemetry.surface": "session-replay",
      outcome: "rejected",
    });
  });

  test("counts client abort before headersSent as outcome=error", () => {
    const req: ExpressRequest = makeFakeReq();
    // Node default statusCode is 200 even when nothing was written!
    const res: ExpressResponse & EventEmitter = makeFakeRes(200, false);

    ingestMetricsMiddleware("metrics", TelemetryIngestSurface.OtelMetrics)(
      req,
      res,
      jest.fn(),
    );
    res.emit("close");

    expect(requestCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "telemetry.signal": "metrics",
          "telemetry.surface": TelemetryIngestSurface.OtelMetrics,
          outcome: "error",
        },
      },
    ]);
  });

  test("IngestRequestMetrics.recordProtocolIngest emits request count, duration, payload histogram, and byte counter for gRPC/MQTT/EventHubs", () => {
    IngestRequestMetrics.recordProtocolIngest({
      signal: "logs",
      surface: "otlp-grpc",
      outcome: "accepted",
      durationMs: 12.5,
      payloadBytes: 65_536,
    });

    expect(ingestBytesCalls).toEqual([
      {
        value: 65_536,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": "otlp-grpc",
        },
      },
    ]);
    expect(payloadHistogramCalls).toEqual([
      {
        value: 65_536,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": "otlp-grpc",
        },
      },
    ]);
    expect(requestCounterCalls).toEqual([
      {
        value: 1,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": "otlp-grpc",
          outcome: "accepted",
        },
      },
    ]);
    expect(requestDurationCalls).toEqual([
      {
        value: 12.5,
        attributes: {
          "telemetry.signal": "logs",
          "telemetry.surface": "otlp-grpc",
          outcome: "accepted",
        },
      },
    ]);
  });

  test("bodyBytesOf computes byte length for Buffer, string, JSON objects, and ignores empty objects", () => {
    expect(bodyBytesOf(Buffer.from("hello"))).toBe(5);
    expect(bodyBytesOf("café")).toBe(Buffer.byteLength("café"));
    expect(bodyBytesOf({ a: 1 })).toBe(Buffer.byteLength('{"a":1}'));
    expect(bodyBytesOf({})).toBe(0);
    expect(bodyBytesOf(undefined)).toBe(0);
  });

  test("Telemetry payload size histogram buckets cover realistic megabyte-scale telemetry batches", () => {
    const buckets: ReadonlyArray<number> =
      AppMetrics.INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES;
    expect(buckets.length).toBeGreaterThanOrEqual(8);
    expect(buckets[0]).toBeLessThanOrEqual(1_024);
    expect(buckets[buckets.length - 1]).toBeGreaterThanOrEqual(
      10 * 1024 * 1024,
    );
  });

  test("all HTTP telemetry ingest routes mount ingestMetricsMiddleware", () => {
    const telemetryApiDir: string = path.resolve(
      __dirname,
      "../../FeatureSet/Telemetry/API",
    );
    const routesToCheck: Array<string> = [
      "OTelIngest.ts",
      "SessionReplayIngest.ts",
      "ProductAnalyticsEventIngest.ts",
      "SecurityEventsIngest.ts",
      "ChangeEventsIngest.ts",
      "KubernetesCostIngest.ts",
      "OpenLineageIngest.ts",
      "DbtArtifactsIngest.ts",
      "SyncWebhooksIngest.ts",
      "SourceMapIngest.ts",
      "DsymIngest.ts",
      "IncomingRequestIngest/IncomingRequest.ts",
      "ProbeIngest/NetworkFlow.ts",
      "ProbeIngest/Syslog.ts",
      "ServerMonitorIngest/ServerMonitor.ts",
    ];

    for (const relPath of routesToCheck) {
      const source: string = fs.readFileSync(
        path.join(telemetryApiDir, relPath),
        "utf8",
      );
      expect(source).toContain("ingestMetricsMiddleware");
    }
  });

  test("OTLP ingest services do not dump full customer JSON payloads into error logs", () => {
    const servicesDir: string = path.resolve(
      __dirname,
      "../../FeatureSet/Telemetry/Services",
    );
    const serviceFiles: Array<string> = [
      "OtelLogsIngestService.ts",
      "OtelTracesIngestService.ts",
      "OtelMetricsIngestService.ts",
      "OtelProfilesIngestService.ts",
    ];

    for (const file of serviceFiles) {
      const source: string = fs.readFileSync(
        path.join(servicesDir, file),
        "utf8",
      );
      expect(source).not.toMatch(/logger\.error\([^)]*JSON\.stringify\(/);
    }
  });

  test("TelemetryUsageIngestTracker re-merges pending byte/row deltas if Redis is unavailable during flush", async () => {
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest.spyOn(Telemetry, "isMetricsEnabled").mockReturnValue(false);

    TelemetryUsageIngestTracker.reset();
    TelemetryUsageIngestTracker.recordRows({
      tableName: AnalyticsTableName.Log,
      rows: [
        {
          projectId: "proj-1",
          time: "2026-11-30T10:00:00.000Z",
          primaryEntityId: "svc-1",
          primaryEntityType: "Service",
          body: "hello world log body",
        },
      ],
    });

    expect(TelemetryUsageIngestTracker.getPendingBucketCount()).toBe(1);

    // Flush while Redis is disconnected must re-merge rather than discard deltas.
    await TelemetryUsageIngestTracker.flush();
    expect(TelemetryUsageIngestTracker.getPendingBucketCount()).toBe(1);

    TelemetryUsageIngestTracker.reset();
  });
});
