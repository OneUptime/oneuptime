import zlib from "zlib";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import {
  COMPATIBLE_INGEST_URL_PREFIX,
  COMPATIBLE_JSON_MAX_VALUES,
  DATADOG_BASE_PATH,
  LOKI_PUSH_PATH,
  PROMETHEUS_REMOTE_WRITE_PATH,
  SENTRY_BASE_PATH,
  SPLUNK_HEC_BASE_PATH,
} from "Common/Types/Telemetry/CompatibleIngest";
import DatadogAPI from "../../../FeatureSet/Telemetry/API/Datadog";
import LokiAPI from "../../../FeatureSet/Telemetry/API/Loki";
import PrometheusRemoteWriteAPI from "../../../FeatureSet/Telemetry/API/PrometheusRemoteWrite";
import SentryAPI from "../../../FeatureSet/Telemetry/API/Sentry";
import SplunkHecAPI from "../../../FeatureSet/Telemetry/API/SplunkHec";
import TelemetryQueueService from "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import CompatibleTranslation from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslation";
import CompatibleTranslator, {
  CompatibleTranslationPool,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool";
import {
  DatadogMetricPayload,
  DatadogSketchPayload,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/DatadogIntake";
import { LokiPushRequestType } from "../../../FeatureSet/Telemetry/Utils/Compatible/LokiPush";
import {
  WriteRequestV1,
  WriteRequestV2,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import {
  INGESTION_KEY,
  QueuedJob,
  RouteResponse,
  RouteServer,
  basicAuth,
  recordJob,
  send,
  serverPolicy,
  startRouteServer,
} from "./CompatibleIngestRouteHarness";
import {
  encodeAgentPayload,
  pythonAgentPayloadObject,
} from "./DatadogTraceFixtures";
import { encodeMsgpack } from "./MsgpackTestEncoder";
import { snappyCompress } from "./SnappyTestCompressor";

/*
 * Every compatible endpoint's routes, translated in threads (#12278) and on
 * the request thread as they were before, over real HTTP against the real
 * routers: each request is sent both ways, and must be answered the same -
 * status, body and the headers a client reads - and queue the same jobs:
 * the same OTLP JSON, coding, product type, budget charge and size counted.
 * Requests that are taken, partly refused (remote write's partial writes,
 * HEC's refusals) and refused outright (each translator's own errors, the
 * body decoder's, the size limits) alike. Only the key lookup, the budget
 * gate and the queue are mocked; the threads are real, and run the
 * TypeScript the App runs.
 */

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      markUsed: jest.fn(async () => {
        return undefined;
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestionBudget", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestionBudget",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: { admit: jest.fn() },
  };
});

jest.mock(
  "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addLogIngestJob: jest.fn(),
        addMetricIngestJob: jest.fn(),
        addTraceIngestJob: jest.fn(),
        addProfileIngestJob: jest.fn(),
      },
    };
  },
);

const UNDASHED_KEY: string = INGESTION_KEY.replace(/-/g, "");
const PENDING_CHARGE: JSONObject = { isPending: true, isExact: false };
const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";
const EVENT_ID: string = "fc6d8c0c43fc4630ad850ee518f1b9d0";

// The headers a client of any of these endpoints reads.
const ANSWER_HEADERS: ReadonlyArray<string> = [
  "content-type",
  "accept",
  "accept-encoding",
  "retry-after",
  "x-prometheus-remote-write-samples-written",
  "x-prometheus-remote-write-histograms-written",
  "x-prometheus-remote-write-exemplars-written",
];

interface RouteCase {
  name: string;
  // What the endpoint answers it, and how many jobs it queues.
  status: number;
  jobs: number;
  method?: "POST" | "PUT";
  path: string;
  headers: Record<string, string>;
  body: Buffer | string;
}

interface Outcome {
  status: number;
  headers: Record<string, string | null>;
  text: string;
  jobs: Array<JSONObject>;
}

let server: RouteServer;
let jobs: Array<QueuedJob> = [];

const inline: CompatibleTranslationPool = new CompatibleTranslationPool({
  threads: 0,
});
const threaded: CompatibleTranslationPool = new CompatibleTranslationPool({
  threads: 2,
});

const queue: Record<string, jest.Mock> =
  TelemetryQueueService as unknown as Record<string, jest.Mock>;

// A queue mock's add*IngestJob: records the job it would have made.
const recordAs: (
  signal: QueuedJob["signal"],
) => (req: unknown) => Promise<void> = (
  signal: QueuedJob["signal"],
): ((req: unknown) => Promise<void>) => {
  return async (req: unknown): Promise<void> => {
    recordJob(jobs, signal, req as TelemetryRequest);
  };
};

beforeAll(async () => {
  server = await startRouteServer([
    PrometheusRemoteWriteAPI,
    LokiAPI,
    DatadogAPI,
    SplunkHecAPI,
    SentryAPI,
  ]);
});

afterAll(async () => {
  await server.close();
  await threaded.close();
});

beforeEach(() => {
  jobs = [];

  (
    TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
  ).mockImplementation(async (key: unknown) => {
    return key === INGESTION_KEY ? serverPolicy() : null;
  });

  (TelemetryIngestionBudget.admit as jest.Mock).mockResolvedValue({
    charge: PENDING_CHARGE,
  } as never);

  queue["addLogIngestJob"]!.mockReset().mockImplementation(recordAs("logs"));
  queue["addMetricIngestJob"]!.mockReset().mockImplementation(
    recordAs("metrics"),
  );
  queue["addTraceIngestJob"]!.mockReset().mockImplementation(
    recordAs("traces"),
  );
  queue["addProfileIngestJob"]!.mockReset().mockImplementation(
    recordAs("profiles"),
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * A time a translation stamped as "now" (a Datadog log's observed time, a
 * HEC event that names none): the two runs are moments apart, so it is
 * compared as being now, not by its digits.
 */
const NOW_WINDOW_NANOS: bigint = BigInt(60 * 60) * BigInt(1_000_000_000);
const UNIX_NANOS: RegExp = /^\d{16,20}$/;

const isNow: (value: string) => boolean = (value: string): boolean => {
  if (!UNIX_NANOS.test(value)) {
    return false;
  }

  const nowNanos: bigint = BigInt(Date.now()) * BigInt(1_000_000);
  const delta: bigint = BigInt(value) - nowNanos;

  return delta < NOW_WINDOW_NANOS && delta > -NOW_WINDOW_NANOS;
};

const normalized: (value: JSONValue) => JSONValue = (
  value: JSONValue,
): JSONValue => {
  if (Array.isArray(value)) {
    return value.map((item: JSONValue) => {
      return normalized(item);
    });
  }

  if (value && typeof value === "object") {
    const result: JSONObject = {};

    for (const [key, item] of Object.entries(value as JSONObject)) {
      result[key] =
        key.endsWith("UnixNano") && typeof item === "string" && isNow(item)
          ? "<now>"
          : normalized(item as JSONValue);
    }

    return result;
  }

  return value;
};

const run: (routeCase: RouteCase) => Promise<Outcome> = async (
  routeCase: RouteCase,
): Promise<Outcome> => {
  jobs = [];

  const response: RouteResponse = await send(`${server.url}${routeCase.path}`, {
    method: routeCase.method || "POST",
    headers: routeCase.headers,
    body: routeCase.body,
  });

  const headers: Record<string, string | null> = {};

  for (const name of ANSWER_HEADERS) {
    headers[name] = response.headers.get(name);
  }

  return {
    status: response.status,
    headers: headers,
    text: response.text,
    jobs: jobs.map((job: QueuedJob): JSONObject => {
      return {
        signal: job.signal,
        productType: job.productType,
        contentType: job.contentType ?? null,
        contentEncoding: job.contentEncoding ?? null,
        budgetCharge: job.budgetCharge as JSONValue,
        ingestBytes: job.ingestBytes ?? null,
        projectId: job.projectId,
        body: normalized(job.body),
      };
    }),
  };
};

/*
 * The request sent with each pool: what the endpoint answered and queued
 * on the request thread, and in a thread - which must be the same - and
 * that the threaded run never translated on the request thread.
 */
const both: (routeCase: RouteCase) => Promise<{
  inlineOutcome: Outcome;
  threadedOutcome: Outcome;
}> = async (
  routeCase: RouteCase,
): Promise<{ inlineOutcome: Outcome; threadedOutcome: Outcome }> => {
  CompatibleTranslator.usePool(inline);
  const inlineOutcome: Outcome = await run(routeCase);

  const onRequestThread: jest.SpiedFunction<
    typeof CompatibleTranslation.translate
  > = jest.spyOn(CompatibleTranslation, "translate");

  CompatibleTranslator.usePool(threaded);
  const threadedOutcome: Outcome = await run(routeCase);

  CompatibleTranslator.usePool(inline);

  expect(onRequestThread).not.toHaveBeenCalled();
  onRequestThread.mockRestore();

  return { inlineOutcome, threadedOutcome };
};

const v1: (request: JSONObject) => Buffer = (request: JSONObject): Buffer => {
  return Buffer.from(
    WriteRequestV1.encode(WriteRequestV1.fromObject(request)).finish(),
  );
};

const v2: (request: JSONObject) => Buffer = (request: JSONObject): Buffer => {
  return Buffer.from(
    WriteRequestV2.encode(WriteRequestV2.fromObject(request)).finish(),
  );
};

const PROMETHEUS_V1_HEADERS: Record<string, string> = {
  authorization: `Bearer ${INGESTION_KEY}`,
  "content-type": "application/x-protobuf",
  "content-encoding": "snappy",
  "x-prometheus-remote-write-version": "0.1.0",
};

const PROMETHEUS_V2_HEADERS: Record<string, string> = {
  ...PROMETHEUS_V1_HEADERS,
  "content-type": "application/x-protobuf;proto=io.prometheus.write.v2.Request",
  "x-prometheus-remote-write-version": "2.0.0",
};

const UP: JSONObject = {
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
};

// 2,000 samples over 200 series, as a Prometheus server sends by default.
const PROMETHEUS_DEFAULT_BATCH: JSONObject = {
  timeseries: Array.from({ length: 200 }, (_: unknown, series: number) => {
    return {
      labels: [
        { name: "__name__", value: "node_cpu_seconds_total" },
        { name: "cpu", value: String(series % 16) },
        { name: "instance", value: `node-${series}:9100` },
        { name: "job", value: "node" },
        { name: "mode", value: series % 2 ? "user" : "system" },
      ],
      samples: Array.from({ length: 10 }, (__: unknown, sample: number) => {
        return {
          value: series * 10 + sample,
          timestamp: 1700000000000 + sample * 15000,
        };
      }),
    };
  }),
};

const prometheusCases: Array<RouteCase> = [
  {
    name: "1.0, snappy",
    status: 204,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    body: snappyCompress(v1(UP)),
  },
  {
    name: "1.0, 2,000 samples",
    status: 204,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    body: snappyCompress(v1(PROMETHEUS_DEFAULT_BATCH)),
  },
  {
    name: "2.0, with an exemplar and a staleness marker: the written counts",
    status: 204,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V2_HEADERS,
    body: snappyCompress(
      v2({
        symbols: [
          "",
          "__name__",
          "http_requests_total",
          "job",
          "checkout",
          "trace_id",
          TRACE_ID,
        ],
        timeseries: [
          {
            labelsRefs: [1, 2, 3, 4],
            samples: [
              { value: 1, timestamp: 1700000000000 },
              { value: Number.NaN, timestamp: 1700000015000 },
            ],
            metadata: { type: 1 },
          },
          {
            labelsRefs: [1, 2, 3, 4],
            exemplars: [
              { labelsRefs: [5, 6], value: 1, timestamp: 1700000000000 },
            ],
            metadata: { type: 1 },
          },
        ],
      }),
    ),
  },
  {
    name: "1.0 partial write: a 400 that says what was refused, the rest queued",
    status: 400,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    body: snappyCompress(
      v1({
        timeseries: [
          ...(UP["timeseries"] as Array<JSONObject>),
          {
            labels: [{ name: "job", value: "node" }],
            samples: [{ value: 3, timestamp: 1700000000000 }],
          },
        ],
      }),
    ),
  },
  {
    name: "2.0 partial write: the 400 carries the written counts",
    status: 400,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V2_HEADERS,
    body: snappyCompress(
      v2({
        symbols: ["", "__name__", "up", "job", "node"],
        timeseries: [
          {
            labelsRefs: [1, 2, 3, 4],
            samples: [{ value: 1, timestamp: 1700000000000 }],
          },
          {
            labelsRefs: [3, 4],
            samples: [{ value: 1, timestamp: 1700000000000 }],
          },
        ],
      }),
    ),
  },
  {
    name: "nothing valid at all: a 400, nothing queued",
    status: 400,
    jobs: 0,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    body: snappyCompress(
      v1({
        timeseries: [
          {
            labels: [{ name: "job", value: "node" }],
            samples: [{ value: 3, timestamp: 1700000000000 }],
          },
        ],
      }),
    ),
  },
  {
    name: "snappy with no Content-Encoding",
    status: 204,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: { ...PROMETHEUS_V1_HEADERS, "content-encoding": "" },
    body: snappyCompress(v1(UP)),
  },
  {
    name: "a protobuf sent as it is, with no Content-Encoding",
    status: 204,
    jobs: 1,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: { ...PROMETHEUS_V1_HEADERS, "content-encoding": "" },
    body: v1(UP),
  },
  {
    name: "a body that is not snappy: a 400",
    status: 400,
    jobs: 0,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    // Five bytes declared, and a literal of five that holds one.
    body: Buffer.from([0x05, 0x10, 0x61]),
  },
  {
    name: "snappy that is not a WriteRequest: a 400",
    status: 400,
    jobs: 0,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    body: snappyCompress(Buffer.from([0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f])),
  },
  {
    name: "a snappy bomb: a 413",
    status: 413,
    jobs: 0,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: PROMETHEUS_V1_HEADERS,
    // A few bytes that declare 4 GiB.
    body: Buffer.from([0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0x61]),
  },
  {
    name: "a coding it cannot undo: a 415",
    status: 415,
    jobs: 0,
    path: PROMETHEUS_REMOTE_WRITE_PATH,
    headers: { ...PROMETHEUS_V1_HEADERS, "content-encoding": "compress" },
    body: snappyCompress(v1(UP)),
  },
];

const lokiProtobuf: (request: JSONObject) => Buffer = (
  request: JSONObject,
): Buffer => {
  return Buffer.from(
    LokiPushRequestType.encode(
      LokiPushRequestType.fromObject(request),
    ).finish(),
  );
};

const LOKI_PUSH: JSONObject = {
  streams: [
    {
      labels: '{job="varlogs", host="web-1"}',
      entries: [
        {
          timestamp: { seconds: 1700000000, nanos: 5 },
          line: 'level=error msg="payment failed"',
        },
        { timestamp: { seconds: 1700000001 }, line: "level=info msg=ok" },
      ],
    },
  ],
};

const LOKI_JSON_PUSH: string = JSON.stringify({
  streams: [
    {
      stream: { app: "checkout", env: "prod" },
      values: [
        ["1700000000000000000", 'level=error msg="payment failed"'],
        ["1700000000000000001", "level=info msg=ok", { trace_id: TRACE_ID }],
      ],
    },
  ],
});

const LOKI_HEADERS: Record<string, string> = {
  authorization: `Bearer ${INGESTION_KEY}`,
  "content-type": "application/x-protobuf",
};

const LOKI_JSON_HEADERS: Record<string, string> = {
  authorization: `Bearer ${INGESTION_KEY}`,
  "content-type": "application/json",
};

const lokiCases: Array<RouteCase> = [
  {
    name: "Promtail: snappy protobuf, no Content-Encoding",
    status: 204,
    jobs: 1,
    path: LOKI_PUSH_PATH,
    headers: LOKI_HEADERS,
    body: snappyCompress(lokiProtobuf(LOKI_PUSH)),
  },
  {
    name: "Alloy: Content-Encoding: snappy",
    status: 204,
    jobs: 1,
    path: LOKI_PUSH_PATH,
    headers: { ...LOKI_HEADERS, "content-encoding": "snappy" },
    body: snappyCompress(lokiProtobuf(LOKI_PUSH)),
  },
  {
    name: "gzip over snappy protobuf",
    status: 204,
    jobs: 1,
    path: LOKI_PUSH_PATH,
    headers: { ...LOKI_HEADERS, "content-encoding": "gzip" },
    body: zlib.gzipSync(snappyCompress(lokiProtobuf(LOKI_PUSH))),
  },
  {
    name: "JSON",
    status: 204,
    jobs: 1,
    path: LOKI_PUSH_PATH,
    headers: LOKI_JSON_HEADERS,
    body: LOKI_JSON_PUSH,
  },
  {
    name: "gzip JSON",
    status: 204,
    jobs: 1,
    path: LOKI_PUSH_PATH,
    headers: { ...LOKI_JSON_HEADERS, "content-encoding": "gzip" },
    body: zlib.gzipSync(Buffer.from(LOKI_JSON_PUSH)),
  },
  {
    name: "a protobuf push not snappy-compressed: a 400",
    status: 400,
    jobs: 0,
    path: LOKI_PUSH_PATH,
    headers: LOKI_HEADERS,
    body: lokiProtobuf(LOKI_PUSH),
  },
  {
    name: "JSON whose stream holds nothing it reads: a 204, nothing queued",
    status: 204,
    jobs: 0,
    path: LOKI_PUSH_PATH,
    headers: LOKI_JSON_HEADERS,
    body: '{"streams": [{"stream": {"app": 1}, "values": "nope"}]}',
  },
  {
    name: "not JSON at all: a 400",
    status: 400,
    jobs: 0,
    path: LOKI_PUSH_PATH,
    headers: LOKI_JSON_HEADERS,
    body: "{not json",
  },
];

const datadog: (path: string) => string = (path: string): string => {
  return `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}${path}`;
};

const DATADOG_JSON_HEADERS: Record<string, string> = {
  "dd-api-key": INGESTION_KEY,
  "content-type": "application/json",
};

const DATADOG_TRACER_HEADERS: Record<string, string> = {
  "content-type": "application/msgpack",
  "datadog-meta-lang": "go",
  "datadog-meta-lang-version": "1.22.5",
  "datadog-meta-tracer-version": "v1.70.1",
  "datadog-container-id": "abc123",
  authorization: basicAuth("oneuptime", UNDASHED_KEY),
};

const GO_TRACE: Parameters<typeof encodeMsgpack>[0] = [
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

const DATADOG_LOGS: string = JSON.stringify([
  {
    message: "payment failed",
    status: "error",
    service: "checkout",
    hostname: "web-1",
    ddtags: "env:prod,version:1.2",
    timestamp: 1700000000000,
  },
  { message: "no time of its own", status: "info" },
]);

const DATADOG_SERIES_V1: string = JSON.stringify({
  series: [
    {
      metric: "system.load.1",
      points: [[1700000000, 0.42]],
      type: "gauge",
      host: "web-1",
      tags: ["env:prod"],
    },
  ],
});

const datadogCases: Array<RouteCase> = [
  {
    name: "the Agent's traces: a gzip AgentPayload",
    status: 202,
    jobs: 1,
    path: datadog("/api/v0.2/traces"),
    headers: {
      "content-type": "application/x-protobuf",
      "content-encoding": "gzip",
      "dd-api-key": UNDASHED_KEY,
    },
    body: zlib.gzipSync(encodeAgentPayload(pythonAgentPayloadObject())),
  },
  {
    name: "the Agent's traces: a zstd AgentPayload",
    status: 202,
    jobs: 1,
    path: datadog("/api/v0.2/traces"),
    headers: {
      "content-type": "application/x-protobuf",
      "content-encoding": "zstd",
      "dd-api-key": UNDASHED_KEY,
    },
    body: zlib.zstdCompressSync(encodeAgentPayload(pythonAgentPayloadObject())),
  },
  {
    name: "the Agent's traces: a body that is not an AgentPayload, a 400",
    status: 400,
    jobs: 0,
    path: datadog("/api/v0.2/traces"),
    headers: {
      "content-type": "application/x-protobuf",
      "dd-api-key": UNDASHED_KEY,
    },
    body: Buffer.from([0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]),
  },
  {
    name: "the Agent's traces: corrupt gzip, a 400",
    status: 400,
    jobs: 0,
    path: datadog("/api/v0.2/traces"),
    headers: {
      "content-type": "application/x-protobuf",
      "content-encoding": "gzip",
      "dd-api-key": UNDASHED_KEY,
    },
    body: Buffer.from("not gzip at all"),
  },
  {
    name: "a tracer's v0.4, PUT, with its headers",
    status: 200,
    jobs: 1,
    method: "PUT",
    path: datadog("/v0.4/traces"),
    headers: DATADOG_TRACER_HEADERS,
    body: encodeMsgpack(GO_TRACE),
  },
  {
    name: "a tracer's v0.4, empty: nothing queued",
    status: 200,
    jobs: 0,
    method: "PUT",
    path: datadog("/v0.4/traces"),
    headers: DATADOG_TRACER_HEADERS,
    body: encodeMsgpack([]),
  },
  {
    name: "a tracer's v0.5 dictionary payload",
    status: 200,
    jobs: 1,
    method: "PUT",
    path: datadog("/v0.5/traces"),
    headers: DATADOG_TRACER_HEADERS,
    body: encodeMsgpack([
      ["", "checkout", "flask.request", "GET /", "web"],
      [[[1, 2, 3, 99, 5, 0, 1700000000000000000, 1000, 0, {}, {}, 4]]],
    ]),
  },
  {
    name: "a tracer's v0.3 JSON",
    status: 200,
    jobs: 1,
    method: "PUT",
    path: datadog("/v0.3/traces"),
    headers: { ...DATADOG_TRACER_HEADERS, "content-type": "application/json" },
    body: '[[{"trace_id": 1, "span_id": 2, "name": "op", "resource": "/", "service": "svc", "start": 1700000000000000000, "duration": 5}]]',
  },
  {
    name: "a tracer's v0.4 that is not MessagePack: a 400",
    status: 400,
    jobs: 0,
    method: "PUT",
    path: datadog("/v0.4/traces"),
    headers: DATADOG_TRACER_HEADERS,
    body: Buffer.from([0xc1, 0xc1, 0xc1]),
  },
  {
    name: "logs, gzip, with the query's tags",
    status: 202,
    jobs: 1,
    path: `${datadog("/api/v2/logs")}?ddsource=nginx&service=web&ddtags=team:core&hostname=web-2`,
    headers: { ...DATADOG_JSON_HEADERS, "content-encoding": "gzip" },
    body: zlib.gzipSync(Buffer.from(DATADOG_LOGS)),
  },
  {
    name: "logs at the root, as logs_dd_url sends them",
    status: 202,
    jobs: 1,
    path: "/api/v2/logs",
    headers: DATADOG_JSON_HEADERS,
    body: DATADOG_LOGS,
  },
  {
    name: "logs that are not JSON: a 400",
    status: 400,
    jobs: 0,
    path: datadog("/api/v2/logs"),
    headers: DATADOG_JSON_HEADERS,
    body: "[{]",
  },
  {
    name: "v1 series, deflated",
    status: 202,
    jobs: 1,
    path: datadog("/api/v1/series"),
    headers: { ...DATADOG_JSON_HEADERS, "content-encoding": "deflate" },
    body: zlib.deflateSync(Buffer.from(DATADOG_SERIES_V1)),
  },
  {
    name: "v1 series that are not JSON: a 400",
    status: 400,
    jobs: 0,
    path: datadog("/api/v1/series"),
    headers: DATADOG_JSON_HEADERS,
    body: "{series",
  },
  {
    name: "v2 series as the Agent's protobuf, zstd",
    status: 202,
    jobs: 1,
    path: datadog("/api/v2/series"),
    headers: {
      ...DATADOG_JSON_HEADERS,
      "content-type": "application/x-protobuf",
      "content-encoding": "zstd",
    },
    body: zlib.zstdCompressSync(
      Buffer.from(
        DatadogMetricPayload.encode(
          DatadogMetricPayload.fromObject({
            series: [
              {
                resources: [{ type: "host", name: "web-1" }],
                metric: "datadog.agent.running",
                tags: ["version:7.60.0"],
                points: [{ value: 1, timestamp: 1700000000 }],
                type: 3,
              },
            ],
          }),
        ).finish(),
      ),
    ),
  },
  {
    name: "v2 series as JSON",
    status: 202,
    jobs: 1,
    path: datadog("/api/v2/series"),
    headers: DATADOG_JSON_HEADERS,
    body: JSON.stringify({
      series: [
        {
          metric: "orders.placed",
          type: 1,
          points: [{ timestamp: 1700000000, value: 3 }],
          interval: 10,
        },
      ],
    }),
  },
  {
    name: "v2 series that are not a MetricPayload: a 400",
    status: 400,
    jobs: 0,
    path: datadog("/api/v2/series"),
    headers: {
      ...DATADOG_JSON_HEADERS,
      "content-type": "application/x-protobuf",
    },
    body: Buffer.from([0x0a, 0xff, 0xff, 0xff, 0xff, 0x0f]),
  },
  {
    name: "sketches",
    status: 202,
    jobs: 1,
    path: datadog("/api/beta/sketches"),
    headers: {
      ...DATADOG_JSON_HEADERS,
      "content-type": "application/x-protobuf",
    },
    body: Buffer.from(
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
    ),
  },
  {
    name: "service checks",
    status: 202,
    jobs: 1,
    path: datadog("/api/v1/check_run"),
    headers: DATADOG_JSON_HEADERS,
    body: JSON.stringify([
      {
        check: "datadog.agent.up",
        host_name: "web-1",
        timestamp: 1700000000,
        status: 0,
        tags: [],
      },
    ]),
  },
];

const HEC_HEADERS: Record<string, string> = {
  authorization: `Splunk ${INGESTION_KEY}`,
};

const HEC_BATCH: string =
  '{"time": 1700000000.123, "host": "web-1", "sourcetype": "app", "event": {"message": "payment failed", "level": "error"}, "fields": {"service": "checkout"}}' +
  "\n" +
  '{"time": 1700000001, "event": "metric", "host": "web-1", "fields": {"metric_name:cpu.usage": 42.5, "region": "eu"}}';

// One JSON value past the limit: a body HEC refuses before parsing it.
const HEC_TOO_MANY_VALUES: string = `{"event": [${new Array(
  COMPATIBLE_JSON_MAX_VALUES,
)
  .fill("0")
  .join(",")}]}`;

const hecCases: Array<RouteCase> = [
  {
    name: "a log and a metric event",
    status: 200,
    jobs: 2,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: HEC_BATCH,
  },
  {
    name: "gzip, with the defaults the query names",
    status: 200,
    jobs: 2,
    path: `${SPLUNK_HEC_BASE_PATH}/event?host=web-9&source=app.log&sourcetype=json&index=main`,
    headers: { ...HEC_HEADERS, "content-encoding": "gzip" },
    body: zlib.gzipSync(Buffer.from(HEC_BATCH)),
  },
  {
    name: "an event with no time of its own",
    status: 200,
    jobs: 1,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: '{"event": "hello"}',
  },
  {
    name: "an event that is not JSON: HEC's code 6",
    status: 400,
    jobs: 0,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: '{"event": "one"}{"event": "two"}{"event": ',
  },
  {
    name: "an event with no event field: HEC's code 12",
    status: 400,
    jobs: 0,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: '{"event": "fine"}{"time": 1}',
  },
  {
    name: "no events at all",
    status: 400,
    jobs: 0,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: "",
  },
  {
    name: "more JSON values than may be read: a 413",
    status: 413,
    jobs: 0,
    path: `${SPLUNK_HEC_BASE_PATH}/event`,
    headers: HEC_HEADERS,
    body: HEC_TOO_MANY_VALUES,
  },
  {
    name: "raw lines, with the channel's defaults",
    status: 200,
    jobs: 1,
    path: `${SPLUNK_HEC_BASE_PATH}/raw?sourcetype=syslog&host=web-3`,
    headers: HEC_HEADERS,
    body: "first line\nsecond line\n",
  },
  {
    name: "a raw body of no line: HEC's No data",
    status: 400,
    jobs: 0,
    path: `${SPLUNK_HEC_BASE_PATH}/raw`,
    headers: HEC_HEADERS,
    body: "\n\n",
  },
];

const sentryUrl: (endpoint: "envelope" | "store") => string = (
  endpoint: "envelope" | "store",
): string => {
  return `${COMPATIBLE_INGEST_URL_PREFIX}${SENTRY_BASE_PATH}/api/1/${endpoint}/`;
};

const SENTRY_HEADERS: Record<string, string> = {
  "x-sentry-auth": `Sentry sentry_version=7, sentry_client=sentry.python/2.18.0, sentry_key=${UNDASHED_KEY}`,
};

const ERROR_EVENT: JSONObject = {
  event_id: EVENT_ID,
  timestamp: 1700000000.5,
  platform: "python",
  level: "error",
  release: "checkout@1.4.2",
  environment: "production",
  server_name: "web-1",
  exception: {
    values: [
      {
        type: "ZeroDivisionError",
        value: "division by zero",
        stacktrace: {
          frames: [{ filename: "app.py", function: "pay", lineno: 42 }],
        },
        mechanism: { type: "generic", handled: false },
      },
    ],
  },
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

const TRANSACTION_AND_LOGS: string = envelope([
  [
    { type: "transaction" },
    {
      type: "transaction",
      event_id: EVENT_ID,
      transaction: "POST /pay",
      start_timestamp: 1700000000,
      timestamp: 1700000000.25,
      contexts: {
        trace: {
          trace_id: TRACE_ID,
          span_id: "00f067aa0ba902b7",
          op: "http.server",
          status: "ok",
        },
      },
      spans: [
        {
          span_id: "b7ad6b7169203331",
          parent_span_id: "00f067aa0ba902b7",
          trace_id: TRACE_ID,
          op: "db.query",
          description: "SELECT * FROM orders",
          start_timestamp: 1700000000.01,
          timestamp: 1700000000.2,
        },
      ],
    },
  ],
  [
    { type: "log", item_count: 1 },
    {
      items: [
        {
          timestamp: 1700000000.1,
          trace_id: TRACE_ID,
          level: "warn",
          body: "card declined",
          attributes: { "payment.id": { value: "p-1", type: "string" } },
        },
      ],
    },
  ],
]);

const sentryCases: Array<RouteCase> = [
  {
    name: "an envelope of an error: Sentry's {id}",
    status: 200,
    jobs: 1,
    path: sentryUrl("envelope"),
    headers: SENTRY_HEADERS,
    body: envelope([[{ type: "event" }, ERROR_EVENT]]),
  },
  {
    name: "an envelope of a transaction and logs: two jobs, each at its items' bytes",
    status: 200,
    jobs: 2,
    path: sentryUrl("envelope"),
    headers: SENTRY_HEADERS,
    body: TRANSACTION_AND_LOGS,
  },
  {
    name: "a gzip envelope",
    status: 200,
    jobs: 2,
    path: sentryUrl("envelope"),
    headers: { ...SENTRY_HEADERS, "content-encoding": "gzip" },
    body: zlib.gzipSync(Buffer.from(TRANSACTION_AND_LOGS)),
  },
  {
    name: "a br envelope",
    status: 200,
    jobs: 1,
    path: sentryUrl("envelope"),
    headers: { ...SENTRY_HEADERS, "content-encoding": "br" },
    body: zlib.brotliCompressSync(
      Buffer.from(envelope([[{ type: "event" }, ERROR_EVENT]])),
    ),
  },
  {
    name: "an envelope of nothing kept (a session): Sentry's 200 all the same",
    status: 200,
    jobs: 0,
    path: sentryUrl("envelope"),
    headers: SENTRY_HEADERS,
    body: envelope([
      [{ type: "session" }, { sid: "s-1", status: "ok", errors: 0 }],
    ]),
  },
  {
    name: "a body that is not an envelope: Sentry's 400",
    status: 400,
    jobs: 0,
    path: sentryUrl("envelope"),
    headers: SENTRY_HEADERS,
    body: "this is not an envelope",
  },
  {
    name: "a store event",
    status: 200,
    jobs: 1,
    path: sentryUrl("store"),
    headers: SENTRY_HEADERS,
    body: JSON.stringify(ERROR_EVENT),
  },
  {
    name: "a store event that is not JSON: a 400",
    status: 400,
    jobs: 0,
    path: sentryUrl("store"),
    headers: SENTRY_HEADERS,
    body: "{event",
  },
  {
    name: "a store event that is a JSON array: a 400",
    status: 400,
    jobs: 0,
    path: sentryUrl("store"),
    headers: SENTRY_HEADERS,
    body: "[1, 2]",
  },
];

describe.each<[string, Array<RouteCase>]>([
  ["Prometheus remote write", prometheusCases],
  ["Loki", lokiCases],
  ["Datadog", datadogCases],
  ["Splunk HEC", hecCases],
  ["Sentry", sentryCases],
])("%s, translated in a thread", (_: string, cases: Array<RouteCase>) => {
  test.each(
    cases.map((routeCase: RouteCase): [string, RouteCase] => {
      return [routeCase.name, routeCase];
    }),
  )(
    "%s: answered and queued as on the request thread",
    async (_name: string, routeCase: RouteCase) => {
      const { inlineOutcome, threadedOutcome } = await both(routeCase);

      expect({
        status: inlineOutcome.status,
        jobs: inlineOutcome.jobs.length,
      }).toEqual({ status: routeCase.status, jobs: routeCase.jobs });
      expect(threadedOutcome).toEqual(inlineOutcome);
    },
  );
});

describe("what the cases above hold the threads to", () => {
  /*
   * The cases are only as good as what they reach: answers of every kind,
   * and jobs of every signal, so a thread that lost a header, a refusal
   * or a signal could not pass them by answering as little as the request
   * thread.
   */
  test("taken, partly refused and refused requests, and jobs of every coding and signal", async () => {
    CompatibleTranslator.usePool(inline);

    const statuses: Set<number> = new Set<number>();
    const signals: Set<string> = new Set<string>();
    const codings: Set<string | null> = new Set<string | null>();

    for (const routeCase of [
      ...prometheusCases,
      ...lokiCases,
      ...datadogCases,
      ...hecCases,
      ...sentryCases,
    ]) {
      const outcome: Outcome = await run(routeCase);
      statuses.add(outcome.status);

      for (const job of outcome.jobs) {
        signals.add(job["signal"] as string);
        codings.add(job["contentEncoding"] as string | null);
      }
    }

    expect([...statuses].sort()).toEqual([200, 202, 204, 400, 413, 415]);
    expect([...signals].sort()).toEqual(["logs", "metrics", "traces"]);
    expect([...codings]).toEqual(["zstd"]);
  });

  test("the threaded pool ran threads, and closes them", async () => {
    CompatibleTranslator.usePool(threaded);

    await run(lokiCases[0]!);

    expect(threaded.isInline).toBe(false);
    expect(threaded.threadCount).toBeGreaterThan(0);

    CompatibleTranslator.usePool(inline);
  });
});
