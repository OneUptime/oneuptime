import { QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS } from "Common/Server/Infrastructure/QueueUnavailable";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import Express, { ExpressApplication } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import { expressErrorHandler } from "Common/Server/Utils/StartServer";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import TelemetryIngestShedding from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import {
  BodyServer,
  MIB,
  READ_OR_TWO,
  SentRequest,
  sendOverHttp,
  startBodyServer,
} from "Common/Tests/Server/TestingUtils/RequestBodyOverHttp";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import {
  COMPATIBLE_INGEST_URL_PREFIX,
  DATADOG_BASE_PATH,
  LOKI_PUSH_PATH,
  PROMETHEUS_REMOTE_WRITE_PATH,
  SENTRY_BASE_PATH,
  SPLUNK_HEC_BASE_PATH,
} from "Common/Types/Telemetry/CompatibleIngest";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetSignal,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import {
  QUEUE_REFUSAL_SURFACE_FOR_SIGNAL,
  TelemetryIngestRefusalReason,
} from "Common/Types/Telemetry/TelemetryIngestRefusal";
import DatadogAPI from "../../../FeatureSet/Telemetry/API/Datadog";
import LokiAPI from "../../../FeatureSet/Telemetry/API/Loki";
import PrometheusRemoteWriteAPI from "../../../FeatureSet/Telemetry/API/PrometheusRemoteWrite";
import SentryAPI from "../../../FeatureSet/Telemetry/API/Sentry";
import SplunkHecAPI from "../../../FeatureSet/Telemetry/API/SplunkHec";
import TelemetryQueueService from "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import CompatibleIngestBody from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleIngestBody";
import { DatadogSketchPayload } from "../../../FeatureSet/Telemetry/Utils/Compatible/DatadogIntake";
import { WriteRequestV1 } from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import CompatibleTranslator, {
  CompatibleTranslationPool,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool";
import {
  INGESTION_KEY,
  QueuedJob,
  RouteResponse,
  basicAuth,
  recordJob,
  send,
  serverPolicy,
} from "./CompatibleIngestRouteHarness";
import {
  encodeAgentPayload,
  pythonAgentPayloadObject,
} from "./DatadogTraceFixtures";
import { Encodable, encodeMsgpack } from "./MsgpackTestEncoder";
import { snappyCompress } from "./SnappyTestCompressor";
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
import type { SpyInstance } from "jest-mock";
import zlib from "zlib";

/*
 * DATADOG, SPLUNK HEC, SENTRY, LOKI AND REMOTE WRITE WHILE ONEUPTIME CATCHES
 * UP (#12291), over HTTP, through StartServer's own middleware - as the App
 * mounts it - the real routers, key check, body reader, translators and
 * enqueue. Only the key lookup, whom TelemetryIngestShedding refuses, and
 * the queue are stubbed.
 *
 * Shedding exists to make overload cheap: a refused request should cost a
 * key check and an answer from memory. These endpoints learned of it only
 * at the enqueue, after the body was read, inflated, parsed and translated
 * - the most expensive part of ingest - and answered a 503 without a
 * Retry-After, with two error lines a request. Now:
 *
 *   - each Datadog route carries one signal, and is refused before its
 *     body is read when that signal is: 429 with a Retry-After, which the
 *     Agent's logs, metrics and traces senders all retry;
 *   - a HEC batch (logs and metric events) and a Sentry envelope (traces,
 *     logs and profiles) are refused before their body is read when every
 *     signal they may carry is - HEC with its own "Server is busy" (503,
 *     code 9) and a Retry-After;
 *   - a request read because one of its signals is still taken, but which
 *     holds one that is not, is refused whole before any of it is queued,
 *     with the same answer - and counted against its key, never logged as
 *     an error;
 *   - a remote write request is refused before its body is read with
 *     remote write's own 503 and a Retry-After, which Prometheus retries -
 *     not the guard's 429, which it drops unless queue_config's
 *     retry_on_http_429 is set (#12659).
 */

jest.setTimeout(120000);

const UNDASHED_KEY: string = INGESTION_KEY.replace(/-/g, "");

// What a client sends of a body that is refused before it is read.
const LARGE: number = 40 * MIB;

const RESETS_AT: Date = new Date("2026-12-03T22:00:30Z");

let server: BodyServer;
let pool: CompatibleTranslationPool;
let jobs: Array<QueuedJob>;
// Whether each job came marked as already asked about (telemetryIngestShedDecided).
let decidedAtQueue: Array<boolean | undefined>;
let shedSignals: Set<TelemetryIngestionBudgetSignal>;
let shedKind: TelemetryIngestionBudgetRefusalKind;
let queueError: Error | null;

let getRefusal: SpyInstance<typeof TelemetryIngestShedding.getRefusal>;
let readUndecoded: SpyInstance<typeof CompatibleIngestBody.readUndecoded>;
let translate: SpyInstance<typeof CompatibleTranslator.translate>;
let recordRefusal: SpyInstance<typeof TelemetryIngestRefusalRecorder.record>;

const url: (path: string) => string = (path: string): string => {
  return `http://127.0.0.1:${server.port}${path}`;
};

const datadog: (path: string) => string = (path: string): string => {
  return `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}${path}`;
};

const hec: (path: string) => string = (path: string): string => {
  return `${COMPATIBLE_INGEST_URL_PREFIX}${SPLUNK_HEC_BASE_PATH}${path}`;
};

const sentry: (path: string) => string = (path: string): string => {
  return `${COMPATIBLE_INGEST_URL_PREFIX}${SENTRY_BASE_PATH}${path}`;
};

const refusalOf: (
  signal: TelemetryIngestionBudgetSignal,
) => TelemetryIngestionBudgetRefusal = (
  signal: TelemetryIngestionBudgetSignal,
): TelemetryIngestionBudgetRefusal => {
  return {
    kind: shedKind,
    scope: TelemetryIngestionBudgetScope.Project,
    signal: signal,
    message: `OneUptime has not yet stored the ${String(signal).toLowerCase()} this project already sent: about 651,000 batches are waiting, and a project may have 10,000 waiting. Retry in 30 seconds.`,
    retryAfterSeconds: 30,
    resetsAt: RESETS_AT,
  };
};

// The answer TelemetryIngest and the endpoints give a refusal of `signal`.
const guardAnswerOf: (signal: TelemetryIngestionBudgetSignal) => JSONObject = (
  signal: TelemetryIngestionBudgetSignal,
): JSONObject => {
  const refusal: TelemetryIngestionBudgetRefusal = refusalOf(signal);

  return {
    error: refusal.kind,
    message: refusal.message,
    resetsAt: RESETS_AT.toISOString(),
    retryAfterSeconds: 30,
  };
};

const SERVER_BUSY: JSONObject = { text: "Server is busy", code: 9 };

const shed: (...signals: Array<TelemetryIngestionBudgetSignal>) => void = (
  ...signals: Array<TelemetryIngestionBudgetSignal>
): void => {
  shedSignals = new Set(signals);
};

const ALL_SIGNALS: Array<TelemetryIngestionBudgetSignal> = [
  ProductType.Logs,
  ProductType.Metrics,
  ProductType.Traces,
  ProductType.Profiles,
];

// The signals TelemetryIngestShedding was asked about, in order.
const asked: () => Array<unknown> = (): Array<unknown> => {
  return getRefusal.mock.calls.map((call: Array<unknown>): unknown => {
    return (call[0] as { signal: unknown }).signal;
  });
};

// The refusals counted against the key, each as the surface it was counted under.
const countedUnder: () => Array<unknown> = (): Array<unknown> => {
  return recordRefusal.mock.calls.map((call: Array<unknown>): unknown => {
    return (call[0] as { surface: unknown }).surface;
  });
};

const errorsLogged: () => number = (): number => {
  return (logger.error as unknown as jest.Mock).mock.calls.length;
};

const expectNothingReadOrQueued: () => void = (): void => {
  expect(readUndecoded).not.toHaveBeenCalled();
  expect(translate).not.toHaveBeenCalled();
  expect(jobs).toEqual([]);
};

const expectCountedOnce: (signal: TelemetryIngestionBudgetSignal) => void = (
  signal: TelemetryIngestionBudgetSignal,
): void => {
  expect(recordRefusal).toHaveBeenCalledTimes(1);
  expect(recordRefusal).toHaveBeenCalledWith({
    projectId: serverPolicy().projectId,
    ingestionKeyId: serverPolicy().ingestionKeyId,
    reason:
      shedKind === TelemetryIngestionBudgetRefusalKind.QueueFull
        ? TelemetryIngestRefusalReason.QueueFull
        : TelemetryIngestRefusalReason.QueueBacklogged,
    surface: QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[signal],
  });
};

// Datadog: what each route is sent by the Agent or a tracer, and how it is keyed.
const DATADOG_LOGS: string = JSON.stringify([
  {
    message: "card declined",
    status: "error",
    service: "checkout",
    hostname: "web-1",
    timestamp: 1700000000000,
  },
]);

const DATADOG_SERIES_V1: string = JSON.stringify({
  series: [
    {
      metric: "system.load.1",
      points: [[1700000000, 0.42]],
      type: "gauge",
      host: "web-1",
    },
  ],
});

const DATADOG_SERIES_V2: string = JSON.stringify({
  series: [
    {
      metric: "orders.placed",
      type: 1,
      points: [{ timestamp: 1700000000, value: 3 }],
      interval: 10,
    },
  ],
});

const DATADOG_CHECK_RUNS: string = JSON.stringify([
  {
    check: "datadog.agent.up",
    host_name: "web-1",
    timestamp: 1700000000,
    status: 0,
    tags: [],
  },
]);

const DATADOG_SKETCHES: Buffer = Buffer.from(
  DatadogSketchPayload.encode(
    DatadogSketchPayload.fromObject({
      sketches: [
        {
          metric: "request.latency",
          host: "web-1",
          tags: ["env:prod"],
          dogsketches: [
            { ts: 1700000000, cnt: 4, min: 1, max: 9, avg: 4, sum: 16 },
          ],
        },
      ],
    }),
  ).finish(),
);

// The Agent's APM payload, gzipped as it sends it.
const AGENT_TRACES: Buffer = zlib.gzipSync(
  encodeAgentPayload(pythonAgentPayloadObject()),
);

const V03_TRACES: string =
  '[[{"trace_id": 1, "span_id": 2, "name": "op", "resource": "/", "service": "svc", "start": 1700000000000000000, "duration": 5}]]';

const V05_TRACES: Buffer = encodeMsgpack([
  ["", "checkout", "flask.request", "GET /", "web"],
  [[[1, 2, 3, 99, 5, 0, 1700000000000000000, 1000, 0, {}, {}, 4]]],
]);

const GO_TRACE: Encodable = [
  [
    {
      service: "orders",
      name: "http.request",
      resource: "GET /orders",
      trace_id: BigInt("4611686018427387904"),
      span_id: 1,
      parent_id: 0,
      start: BigInt("1700000000123456789"),
      duration: 4000000,
      error: 0,
      meta: { "span.kind": "server" },
      metrics: {},
      type: "web",
    },
  ],
];

const AGENT_HEADERS: Record<string, string> = {
  "dd-api-key": UNDASHED_KEY,
  "content-type": "application/json",
};

const TRACER_HEADERS: Record<string, string> = {
  "content-type": "application/msgpack",
  "datadog-meta-lang": "go",
  authorization: basicAuth("oneuptime", UNDASHED_KEY),
};

interface DatadogRoute {
  method: "POST" | "PUT";
  path: string;
  signal: TelemetryIngestionBudgetSignal;
  headers: Record<string, string>;
  // A body the route takes, and what it answers taking it.
  body: Buffer | string;
  taken: number;
}

const DATADOG_ROUTES: Array<DatadogRoute> = [
  {
    method: "POST",
    path: datadog("/api/v2/logs"),
    signal: ProductType.Logs,
    headers: AGENT_HEADERS,
    body: DATADOG_LOGS,
    taken: 202,
  },
  {
    // The Agent's logs at the root, as logs_dd_url sends them.
    method: "POST",
    path: "/api/v2/logs",
    signal: ProductType.Logs,
    headers: AGENT_HEADERS,
    body: DATADOG_LOGS,
    taken: 202,
  },
  {
    method: "POST",
    path: datadog("/api/v1/series"),
    signal: ProductType.Metrics,
    headers: AGENT_HEADERS,
    body: DATADOG_SERIES_V1,
    taken: 202,
  },
  {
    method: "POST",
    path: datadog("/api/v2/series"),
    signal: ProductType.Metrics,
    headers: AGENT_HEADERS,
    body: DATADOG_SERIES_V2,
    taken: 202,
  },
  {
    method: "POST",
    path: datadog("/api/beta/sketches"),
    signal: ProductType.Metrics,
    headers: { ...AGENT_HEADERS, "content-type": "application/x-protobuf" },
    body: DATADOG_SKETCHES,
    taken: 202,
  },
  {
    method: "POST",
    path: datadog("/api/v1/check_run"),
    signal: ProductType.Metrics,
    headers: AGENT_HEADERS,
    body: DATADOG_CHECK_RUNS,
    taken: 202,
  },
  {
    method: "POST",
    path: datadog("/api/v0.2/traces"),
    signal: ProductType.Traces,
    headers: {
      ...AGENT_HEADERS,
      "content-type": "application/x-protobuf",
      "content-encoding": "gzip",
    },
    body: AGENT_TRACES,
    taken: 202,
  },
  ...(["v0.3", "v0.4", "v0.5"] as const).flatMap(
    (protocol: "v0.3" | "v0.4" | "v0.5"): Array<DatadogRoute> => {
      return (["PUT", "POST"] as const).map(
        (method: "PUT" | "POST"): DatadogRoute => {
          return {
            method: method,
            path: datadog(`/${protocol}/traces`),
            signal: ProductType.Traces,
            headers:
              protocol === "v0.3"
                ? { ...TRACER_HEADERS, "content-type": "application/json" }
                : TRACER_HEADERS,
            body:
              protocol === "v0.3"
                ? V03_TRACES
                : protocol === "v0.5"
                  ? V05_TRACES
                  : encodeMsgpack(GO_TRACE),
            taken: 200,
          };
        },
      );
    },
  ),
];

const describeRoute: (route: DatadogRoute) => string = (
  route: DatadogRoute,
): string => {
  return `${route.method} ${route.path}`;
};

// Splunk HEC: a log event and a metric event in one batch, as a forwarder sends them.
const HEC_LOG_EVENT: string =
  '{"time": 1700000000.123, "host": "web-1", "sourcetype": "app", "event": {"message": "payment failed", "level": "error"}, "fields": {"service": "checkout"}}';
const HEC_METRIC_EVENT: string =
  '{"time": 1700000001, "event": "metric", "host": "web-1", "fields": {"metric_name:cpu.usage": 42.5, "region": "eu"}}';
const HEC_BATCH: string = `${HEC_LOG_EVENT}\n${HEC_METRIC_EVENT}`;
const HEC_HEADERS: Record<string, string> = {
  authorization: `Splunk ${INGESTION_KEY}`,
};

// Sentry: a server SDK's envelope of an error and a log.
const EVENT_ID: string = "fc6d8c0c43fc4630ad850ee518f1b9d0";

const ERROR_EVENT: JSONObject = {
  event_id: EVENT_ID,
  timestamp: 1700000000.5,
  platform: "python",
  level: "error",
  release: "checkout@1.4.2",
  exception: {
    values: [
      {
        type: "ZeroDivisionError",
        value: "division by zero",
        stacktrace: {
          frames: [{ filename: "app.py", function: "pay", lineno: 42 }],
        },
      },
    ],
  },
};

const LOG_ITEM: JSONObject = {
  items: [
    {
      timestamp: 1700000000.1,
      level: "warn",
      body: "card retry",
      trace_id: "4bf92f3577b34da6a3ce929d0e0e4736",
    },
  ],
};

const envelope: (items: Array<[JSONObject, JSONObject]>) => string = (
  items: Array<[JSONObject, JSONObject]>,
): string => {
  const lines: Array<string> = [
    JSON.stringify({ event_id: EVENT_ID, sent_at: "2023-11-14T22:13:20Z" }),
  ];

  for (const [header, payload] of items) {
    lines.push(JSON.stringify(header), JSON.stringify(payload));
  }

  return `${lines.join("\n")}\n`;
};

const ERROR_AND_LOG: string = envelope([
  [{ type: "event" }, ERROR_EVENT],
  [{ type: "log", item_count: 1 }, LOG_ITEM],
]);

const SENTRY_HEADERS: Record<string, string> = {
  "content-type": "application/x-sentry-envelope",
  "x-sentry-auth": `Sentry sentry_version=7, sentry_client=sentry.python/2.18.0, sentry_key=${UNDASHED_KEY}`,
};

// Loki and remote write: a push of one line, and a write of one sample.
const LOKI_PUSH: string = JSON.stringify({
  streams: [
    {
      stream: { app: "checkout", env: "prod" },
      values: [["1700000000000000000", 'level=error msg="payment failed"']],
    },
  ],
});

const REMOTE_WRITE: Buffer = snappyCompress(
  Buffer.from(
    WriteRequestV1.encode(
      WriteRequestV1.fromObject({
        timeseries: [
          {
            labels: [
              { name: "__name__", value: "up" },
              { name: "instance", value: "a:9100" },
              { name: "job", value: "node" },
            ],
            samples: [{ value: 1, timestamp: 1700000000000 }],
          },
        ],
      }),
    ).finish(),
  ),
);

const REMOTE_WRITE_URL: string = `${COMPATIBLE_INGEST_URL_PREFIX}${PROMETHEUS_REMOTE_WRITE_PATH}`;

// As Prometheus sends remote write 1.0, keyed by its `authorization` setting.
const REMOTE_WRITE_HEADERS: Record<string, string> = {
  authorization: `Bearer ${INGESTION_KEY}`,
  "content-type": "application/x-protobuf",
  "content-encoding": "snappy",
  "x-prometheus-remote-write-version": "0.1.0",
};

// And 2.0 (protobuf_message: io.prometheus.write.v2.Request).
const REMOTE_WRITE_V2_HEADERS: Record<string, string> = {
  ...REMOTE_WRITE_HEADERS,
  "content-type": "application/x-protobuf;proto=io.prometheus.write.v2.Request",
  "x-prometheus-remote-write-version": "2.0.0",
};

const signalsOf: (list: Array<QueuedJob>) => Array<string> = (
  list: Array<QueuedJob>,
): Array<string> => {
  return list
    .map((job: QueuedJob): string => {
      return job.signal;
    })
    .sort();
};

beforeAll(async () => {
  pool = new CompatibleTranslationPool({ threads: 0 });
  CompatibleTranslator.usePool(pool);

  // The App's own express app: importing StartServer mounted its middleware.
  const app: ExpressApplication = Express.getExpressApp();

  for (const router of [
    DatadogAPI,
    SplunkHecAPI,
    SentryAPI,
    LokiAPI,
    PrometheusRemoteWriteAPI,
  ]) {
    app.use(["/telemetry", "/"], router);
  }

  app.use(expressErrorHandler);

  server = await startBodyServer(app);
});

afterAll(async () => {
  await server.close();
  await pool.close();
});

/*
 * The queue as the routes reach it: each job recorded under its signal, with
 * whether it came marked as already asked about - or the queue's own error.
 */
const queueAs: (
  signal: QueuedJob["signal"],
) => (req: TelemetryRequest) => Promise<void> = (
  signal: QueuedJob["signal"],
): ((req: TelemetryRequest) => Promise<void>) => {
  return async (req: TelemetryRequest): Promise<void> => {
    if (queueError) {
      throw queueError;
    }

    decidedAtQueue.push(req.telemetryIngestShedDecided);
    recordJob(jobs, signal, req);
  };
};

beforeEach(() => {
  jobs = [];
  decidedAtQueue = [];
  shedSignals = new Set();
  shedKind = TelemetryIngestionBudgetRefusalKind.QueueBacklogged;
  queueError = null;

  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }

  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest
    .spyOn(TelemetryIngestionKeyService, "getPolicyFromSecretKey")
    .mockImplementation((async (key: unknown) => {
      return key === INGESTION_KEY ? serverPolicy() : null;
    }) as never);
  jest
    .spyOn(TelemetryIngestionKeyService, "markUsed")
    .mockResolvedValue(undefined as never);
  // Remote write and Loki are checked against their budget at the door: none is set.
  jest
    .spyOn(TelemetryIngestionBudget, "admit")
    .mockResolvedValue({ refusal: null, charge: null } as never);

  recordRefusal = jest
    .spyOn(TelemetryIngestRefusalRecorder, "record")
    .mockImplementation((): void => {
      return undefined;
    });

  getRefusal = jest
    .spyOn(TelemetryIngestShedding, "getRefusal")
    .mockImplementation(
      (data: { signal: unknown }): TelemetryIngestionBudgetRefusal | null => {
        const signal: TelemetryIngestionBudgetSignal =
          data.signal as TelemetryIngestionBudgetSignal;

        return shedSignals.has(signal) ? refusalOf(signal) : null;
      },
    );

  readUndecoded = jest.spyOn(CompatibleIngestBody, "readUndecoded");
  translate = jest.spyOn(CompatibleTranslator, "translate");

  for (const [name, signal] of [
    ["addLogIngestJob", "logs"],
    ["addMetricIngestJob", "metrics"],
    ["addTraceIngestJob", "traces"],
    ["addProfileIngestJob", "profiles"],
  ] as const) {
    jest.spyOn(TelemetryQueueService, name).mockImplementation(queueAs(signal));
  }
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Datadog: each route carries one signal, refused before its body is read (#12291)", () => {
  test.each(DATADOG_ROUTES)(
    "$method $path: 429 with a Retry-After while its signal is refused",
    async (route: DatadogRoute) => {
      shed(route.signal);

      const response: RouteResponse = await send(url(route.path), {
        method: route.method,
        headers: route.headers,
        body: route.body,
      });

      expect(response.status).toBe(429);
      expect(response.headers.get("retry-after")).toBe("30");
      expect(response.json()).toEqual(guardAnswerOf(route.signal));

      // Asked about the route's signal alone, for the key's project.
      expect(asked()).toEqual([route.signal]);
      expect(
        String(
          (getRefusal.mock.calls[0]![0] as { projectId: unknown }).projectId,
        ),
      ).toBe(serverPolicy().projectId.toString());

      expectNothingReadOrQueued();
      expectCountedOnce(route.signal);
      expect(errorsLogged()).toBe(0);
    },
  );

  test.each(DATADOG_ROUTES)(
    "$method $path is taken while every other signal is refused",
    async (route: DatadogRoute) => {
      shed(
        ...ALL_SIGNALS.filter(
          (signal: TelemetryIngestionBudgetSignal): boolean => {
            return signal !== route.signal;
          },
        ),
      );

      const response: RouteResponse = await send(url(route.path), {
        method: route.method,
        headers: route.headers,
        body: route.body,
      });

      expect([describeRoute(route), response.status]).toEqual([
        describeRoute(route),
        route.taken,
      ]);
      expect(readUndecoded).toHaveBeenCalledTimes(1);
      expect(recordRefusal).not.toHaveBeenCalled();

      // What it carried is queued as its signal, marked as already asked about.
      for (const job of jobs) {
        expect(job.productType).toBe(route.signal);
      }

      expect(decidedAtQueue.every(Boolean)).toBe(true);
    },
  );

  test("the Agent's key check, its metadata and its APM stats carry no telemetry, and are answered as ever while everything is refused", async () => {
    shed(...ALL_SIGNALS);
    shedKind = TelemetryIngestionBudgetRefusalKind.QueueFull;

    const validate: RouteResponse = await send(
      url(datadog("/api/v1/validate")),
      { method: "GET", headers: { "dd-api-key": UNDASHED_KEY } },
    );

    expect(validate.status).toBe(200);
    expect(validate.json()).toEqual({ valid: true });

    for (const path of ["/intake", "/api/v1/metadata"]) {
      const metadata: RouteResponse = await send(url(datadog(path)), {
        headers: AGENT_HEADERS,
        body: JSON.stringify({ hostname: "web-1" }),
      });

      expect([path, metadata.status]).toEqual([path, 202]);
    }

    const stats: RouteResponse = await send(url(datadog("/api/v0.2/stats")), {
      headers: { ...AGENT_HEADERS, "content-type": "application/msgpack" },
      body: encodeMsgpack({}),
    });

    expect(stats.status).toBe(202);
    expect(getRefusal).not.toHaveBeenCalled();
    expect(recordRefusal).not.toHaveBeenCalled();
  });

  test("a queue nearly full for everyone is answered and counted the same way, under a reason of its own", async () => {
    shed(...ALL_SIGNALS);
    shedKind = TelemetryIngestionBudgetRefusalKind.QueueFull;

    const response: RouteResponse = await send(url(datadog("/api/v1/series")), {
      headers: AGENT_HEADERS,
      body: DATADOG_SERIES_V1,
    });

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(guardAnswerOf(ProductType.Metrics));
    expectNothingReadOrQueued();
    expectCountedOnce(ProductType.Metrics);
  });
});

describe("Splunk HEC: refused before its body is read when every signal it may carry is", () => {
  test("an /event batch while logs and metrics are both refused: HEC's Server is busy, with a Retry-After, its body never read", async () => {
    shed(ProductType.Logs, ProductType.Metrics);

    for (const path of ["/event", "", "/event/1.0"]) {
      const response: RouteResponse = await send(url(hec(path)), {
        headers: HEC_HEADERS,
        body: HEC_BATCH,
      });

      expect([path, response.status]).toEqual([path, 503]);
      expect(response.headers.get("retry-after")).toBe("30");
      expect(response.json()).toEqual(SERVER_BUSY);
    }

    expect(asked()).toEqual([
      ProductType.Logs,
      ProductType.Metrics,
      ProductType.Logs,
      ProductType.Metrics,
      ProductType.Logs,
      ProductType.Metrics,
    ]);
    expectNothingReadOrQueued();

    // Counted once a request, under the signal a HEC request is counted as.
    expect(countedUnder()).toEqual([
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Logs],
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Logs],
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Logs],
    ]);
    expect(errorsLogged()).toBe(0);
  });

  test("a /raw batch carries logs only: refused while logs are", async () => {
    shed(ProductType.Logs);

    const response: RouteResponse = await send(url(hec("/raw")), {
      headers: HEC_HEADERS,
      body: "GET / 200\nGET /pay 500\n",
    });

    expect(response.status).toBe(503);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(SERVER_BUSY);
    expect(asked()).toEqual([ProductType.Logs]);
    expectNothingReadOrQueued();
    expectCountedOnce(ProductType.Logs);
  });

  test("an /event batch while only its logs are refused is read - it may hold metrics only - and refused whole before any of it is queued", async () => {
    shed(ProductType.Logs);

    const response: RouteResponse = await send(url(hec("/event")), {
      headers: HEC_HEADERS,
      body: HEC_BATCH,
    });

    expect(response.status).toBe(503);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(SERVER_BUSY);

    // Read and translated, but neither its logs nor its metrics queued.
    expect(readUndecoded).toHaveBeenCalledTimes(1);
    expect(jobs).toEqual([]);
    expectCountedOnce(ProductType.Logs);
    expect(errorsLogged()).toBe(0);
  });

  test("a batch of metric events only is taken while logs are refused", async () => {
    shed(ProductType.Logs);

    const response: RouteResponse = await send(url(hec("/event")), {
      headers: HEC_HEADERS,
      body: HEC_METRIC_EVENT,
    });

    expect(response.status).toBe(200);
    expect(response.json()).toEqual({ text: "Success", code: 0 });
    expect(signalsOf(jobs)).toEqual(["metrics"]);
    expect(recordRefusal).not.toHaveBeenCalled();
  });

  test("a batch of both, while neither is refused, is queued whole, each job marked as already asked about", async () => {
    const response: RouteResponse = await send(url(hec("/event")), {
      headers: HEC_HEADERS,
      body: HEC_BATCH,
    });

    expect(response.status).toBe(200);
    expect(signalsOf(jobs)).toEqual(["logs", "metrics"]);
    expect(decidedAtQueue).toEqual([true, true]);
  });

  test("a queue that cannot take it for another reason is still HEC's Server is busy, with QueueUnavailable's Retry-After, and logged", async () => {
    queueError = new Error("down");

    const response: RouteResponse = await send(url(hec("/event")), {
      headers: HEC_HEADERS,
      body: HEC_LOG_EVENT,
    });

    expect(response.status).toBe(503);
    expect(response.headers.get("retry-after")).toBe(
      String(QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS),
    );
    expect(response.json()).toEqual(SERVER_BUSY);
    expect(errorsLogged()).toBeGreaterThan(0);
    expect(recordRefusal).not.toHaveBeenCalled();
  });
});

describe("Sentry: refused before its body is read when every signal it may carry is", () => {
  test("an envelope while traces, logs and profiles are all refused: 429 with a Retry-After, which the SDK pauses for", async () => {
    shed(ProductType.Traces, ProductType.Logs, ProductType.Profiles);

    const response: RouteResponse = await send(
      url(sentry("/api/1/envelope/")),
      { headers: SENTRY_HEADERS, body: ERROR_AND_LOG },
    );

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(guardAnswerOf(ProductType.Traces));
    expect(asked()).toEqual([
      ProductType.Traces,
      ProductType.Logs,
      ProductType.Profiles,
    ]);
    expectNothingReadOrQueued();
    // Counted under the signal an envelope is counted as.
    expectCountedOnce(ProductType.Traces);
    expect(errorsLogged()).toBe(0);
  });

  test("a store event becomes a span or a log: refused while both are", async () => {
    shed(ProductType.Traces, ProductType.Logs);

    const response: RouteResponse = await send(url(sentry("/api/1/store/")), {
      headers: { ...SENTRY_HEADERS, "content-type": "application/json" },
      body: JSON.stringify(ERROR_EVENT),
    });

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(asked()).toEqual([ProductType.Traces, ProductType.Logs]);
    expectNothingReadOrQueued();
  });

  test("an envelope of an error and a log while only logs are refused is queued for neither", async () => {
    shed(ProductType.Logs);

    const response: RouteResponse = await send(
      url(sentry("/api/1/envelope/")),
      { headers: SENTRY_HEADERS, body: ERROR_AND_LOG },
    );

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(guardAnswerOf(ProductType.Logs));
    expect(readUndecoded).toHaveBeenCalledTimes(1);
    expect(jobs).toEqual([]);
    expectCountedOnce(ProductType.Logs);
    expect(errorsLogged()).toBe(0);
  });

  test("the same envelope while only profiles are refused is queued for both of its signals", async () => {
    shed(ProductType.Profiles);

    const response: RouteResponse = await send(
      url(sentry("/api/1/envelope/")),
      { headers: SENTRY_HEADERS, body: ERROR_AND_LOG },
    );

    expect(response.status).toBe(200);
    expect(response.json()).toEqual({ id: EVENT_ID });
    expect(signalsOf(jobs)).toEqual(["logs", "traces"]);
    expect(decidedAtQueue).toEqual([true, true]);
    expect(recordRefusal).not.toHaveBeenCalled();
  });
});

describe("Loki and remote write, refused at the door already, refused alike at the enqueue", () => {
  test("Loki: a push refused once read - the refusal began meanwhile - is 429 with a Retry-After, queued for nothing, logged as no error", async () => {
    // The door finds the project taken; by the enqueue it is refused.
    getRefusal.mockImplementationOnce((): null => {
      return null;
    });
    shed(ProductType.Logs);

    const response: RouteResponse = await send(
      url(`${COMPATIBLE_INGEST_URL_PREFIX}${LOKI_PUSH_PATH}`),
      {
        headers: {
          authorization: `Bearer ${INGESTION_KEY}`,
          "content-type": "application/json",
        },
        body: LOKI_PUSH,
      },
    );

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.json()).toEqual(guardAnswerOf(ProductType.Logs));
    expect(jobs).toEqual([]);
    expectCountedOnce(ProductType.Logs);
    expect(errorsLogged()).toBe(0);
  });

  test("remote write: 503 with a Retry-After - Prometheus drops a 429 unless told to retry it - queued for nothing, logged as no error", async () => {
    getRefusal.mockImplementationOnce((): null => {
      return null;
    });
    shed(ProductType.Metrics);

    const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
      headers: REMOTE_WRITE_HEADERS,
      body: REMOTE_WRITE,
    });

    expect(response.status).toBe(503);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.text).toBe(refusalOf(ProductType.Metrics).message);
    expect(jobs).toEqual([]);
    expectCountedOnce(ProductType.Metrics);
    expect(errorsLogged()).toBe(0);
  });
});

describe("Prometheus remote write: refused before its body is read with the 503 Prometheus retries (#12659)", () => {
  test("a write while metrics are refused: 503 with a Retry-After and the refusal's words as text, its body never read - 1.0 and 2.0, at either path", async () => {
    shed(ProductType.Metrics);

    for (const path of [REMOTE_WRITE_URL, PROMETHEUS_REMOTE_WRITE_PATH]) {
      for (const headers of [REMOTE_WRITE_HEADERS, REMOTE_WRITE_V2_HEADERS]) {
        const response: RouteResponse = await send(url(path), {
          headers: headers,
          body: REMOTE_WRITE,
        });
        const sent: string = `${path} ${headers["content-type"]}`;

        expect([sent, response.status]).toEqual([sent, 503]);
        expect(response.headers.get("retry-after")).toBe("30");
        expect(response.headers.get("content-type")).toMatch(/^text\/plain/);
        expect(response.text).toBe(refusalOf(ProductType.Metrics).message);
        // Nothing was written, so nothing is said to be.
        expect(
          response.headers.get("x-prometheus-remote-write-samples-written"),
        ).toBeNull();
      }
    }

    // Asked about metrics alone, once a request, and counted once a request under them.
    expect(asked()).toEqual([
      ProductType.Metrics,
      ProductType.Metrics,
      ProductType.Metrics,
      ProductType.Metrics,
    ]);
    expect(countedUnder()).toEqual([
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Metrics],
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Metrics],
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Metrics],
      QUEUE_REFUSAL_SURFACE_FOR_SIGNAL[ProductType.Metrics],
    ]);
    expectNothingReadOrQueued();
    expect(errorsLogged()).toBe(0);
  });

  test("counted against the key as before: once, for its project and key, as a project far ahead of the workers", async () => {
    shed(ProductType.Metrics);

    const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
      headers: REMOTE_WRITE_HEADERS,
      body: REMOTE_WRITE,
    });

    expect(response.status).toBe(503);
    expectCountedOnce(ProductType.Metrics);
  });

  test("a queue nearly full for everyone is answered the same way, and counted under a reason of its own", async () => {
    shedKind = TelemetryIngestionBudgetRefusalKind.QueueFull;
    shed(ProductType.Metrics);

    const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
      headers: REMOTE_WRITE_HEADERS,
      body: REMOTE_WRITE,
    });

    expect(response.status).toBe(503);
    expect(response.headers.get("retry-after")).toBe("30");
    expect(response.text).toBe(refusalOf(ProductType.Metrics).message);
    expectNothingReadOrQueued();
    expectCountedOnce(ProductType.Metrics);
  });

  test("a write is taken while only logs, traces and profiles are refused", async () => {
    shed(ProductType.Logs, ProductType.Traces, ProductType.Profiles);

    const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
      headers: REMOTE_WRITE_HEADERS,
      body: REMOTE_WRITE,
    });

    expect(response.status).toBe(204);
    expect(signalsOf(jobs)).toEqual(["metrics"]);
    expect(decidedAtQueue).toEqual([true]);
    expect(new Set(asked())).toEqual(new Set([ProductType.Metrics]));
    expect(recordRefusal).not.toHaveBeenCalled();
  });

  test("the key is checked first: a write with no key, or an unknown one, is still a 401, the catching up never asked about", async () => {
    shed(...ALL_SIGNALS);

    for (const authorization of [undefined, "Bearer not-a-key"]) {
      const headers: Record<string, string> = { ...REMOTE_WRITE_HEADERS };

      if (authorization) {
        headers["authorization"] = authorization;
      } else {
        delete headers["authorization"];
      }

      const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
        headers: headers,
        body: REMOTE_WRITE,
      });

      expect([authorization, response.status]).toEqual([authorization, 401]);
    }

    expect(asked()).toEqual([]);
    expectNothingReadOrQueued();
  });

  test("the route's own answer is for catching up alone: a budget's rate refusal is still the guard's 429, which Prometheus may be told to retry", async () => {
    jest.spyOn(TelemetryIngestionBudget, "admit").mockResolvedValue({
      refusal: {
        kind: TelemetryIngestionBudgetRefusalKind.RateLimited,
        scope: TelemetryIngestionBudgetScope.Project,
        signal: ProductType.Metrics,
        message: "Over the project's metrics rate.",
        retryAfterSeconds: 2,
        resetsAt: RESETS_AT,
      },
      charge: null,
    } as never);

    const response: RouteResponse = await send(url(REMOTE_WRITE_URL), {
      headers: REMOTE_WRITE_HEADERS,
      body: REMOTE_WRITE,
    });

    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("2");
    expect(response.json()["message"]).toBe("Over the project's metrics rate.");
    expect(jobs).toEqual([]);
  });
});

// A route refused before its body is read, and what it is answered.
interface NeverReadCase {
  how: string;
  path: string;
  headers: Record<string, string>;
  signals: Array<TelemetryIngestionBudgetSignal>;
  status: number;
}

const NEVER_READ: Array<NeverReadCase> = [
  {
    how: "Datadog logs",
    path: datadog("/api/v2/logs"),
    headers: AGENT_HEADERS,
    signals: [ProductType.Logs],
    status: 429,
  },
  {
    how: "Datadog APM traces",
    path: datadog("/api/v0.2/traces"),
    headers: { ...AGENT_HEADERS, "content-type": "application/x-protobuf" },
    signals: [ProductType.Traces],
    status: 429,
  },
  {
    how: "a HEC batch",
    path: hec("/event"),
    headers: HEC_HEADERS,
    signals: [ProductType.Logs, ProductType.Metrics],
    status: 503,
  },
  {
    how: "a Sentry envelope",
    path: sentry("/api/1/envelope/"),
    headers: SENTRY_HEADERS,
    signals: [ProductType.Traces, ProductType.Logs, ProductType.Profiles],
    status: 429,
  },
  {
    how: "a remote write request",
    path: REMOTE_WRITE_URL,
    headers: REMOTE_WRITE_HEADERS,
    signals: [ProductType.Metrics],
    status: 503,
  },
];

describe("a refused request's body is never read off the connection", () => {
  test.each(NEVER_READ)(
    "$how of 40 MiB, with a Content-Length and chunked",
    async (data: NeverReadCase) => {
      shed(...data.signals);

      for (const chunked of [false, true]) {
        const sent: SentRequest = await sendOverHttp(server, {
          path: data.path,
          headers: data.headers,
          bytes: LARGE,
          fill: 0x20,
          chunked: chunked,
        });

        expect([chunked, sent.answer.status]).toEqual([chunked, data.status]);
        expect(await server.readInAll(sent.tag)).toBeLessThanOrEqual(
          READ_OR_TWO,
        );
      }

      expectNothingReadOrQueued();
    },
  );
});
