import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import {
  QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
  QueueUnavailableException,
} from "Common/Server/Infrastructure/QueueUnavailable";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import { ExpressResponse } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import TelemetryIngestionBudget from "Common/Server/Utils/Telemetry/TelemetryIngestionBudget";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import { JSONObject } from "Common/Types/JSON";
import {
  COMPATIBLE_INGEST_URL_PREFIX,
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
import { CompatibleBodyError } from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleBodyDecoding";
import CompatibleIngestFailureMapper, {
  CompatibleIngestFailure,
  CompatibleQueueUnavailableError,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleIngestFailure";
import CompatibleTranslator from "../../../FeatureSet/Telemetry/Utils/Compatible/CompatibleTranslationPool";
import { LokiPushRequestType } from "../../../FeatureSet/Telemetry/Utils/Compatible/LokiPush";
import {
  WriteRequestV1,
  WriteRequestV2,
} from "../../../FeatureSet/Telemetry/Utils/Compatible/PrometheusRemoteWrite";
import {
  INGESTION_KEY,
  RouteResponse,
  RouteServer,
  send,
  serverPolicy,
  startRouteServer,
} from "./CompatibleIngestRouteHarness";
import {
  encodeAgentPayload,
  pythonAgentPayloadObject,
} from "./DatadogTraceFixtures";
import { snappyCompress } from "./SnappyTestCompressor";

/*
 * Every compatible ingest endpoint (Prometheus remote write, Loki, Splunk HEC,
 * Datadog, Sentry) must return HTTP 503 with Retry-After set to
 * QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS when the queue or translation pool
 * cannot take a batch (#13079), while keeping each protocol's native error
 * body and never setting Retry-After on non-retryable 4xx answers.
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

class SampleTranslatorError extends Error {
  public readonly statusCode?: number | undefined;

  public constructor(message: string, statusCode?: number | undefined) {
    super(message);
    this.name = "SampleTranslatorError";
    this.statusCode = statusCode;
  }
}

const EXPECTED_RETRY_AFTER: string = String(
  QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
);
const EXPECTED_QUEUE_MESSAGE: string =
  "Telemetry queue unavailable. Please retry.";

const PROMETHEUS_V1_BODY: Buffer = snappyCompress(
  Buffer.from(
    WriteRequestV1.encode(
      WriteRequestV1.fromObject({
        timeseries: [
          {
            labels: [{ name: "__name__", value: "up" }],
            samples: [{ value: 1, timestamp: 1700000000000 }],
          },
        ],
      }),
    ).finish(),
  ),
);

const PROMETHEUS_V2_BODY: Buffer = snappyCompress(
  Buffer.from(
    WriteRequestV2.encode(
      WriteRequestV2.fromObject({
        symbols: ["", "__name__", "up"],
        timeseries: [
          {
            labelsRefs: [1, 2],
            samples: [{ value: 1, timestamp: 1700000000000 }],
          },
        ],
      }),
    ).finish(),
  ),
);

const LOKI_JSON_BODY: string = JSON.stringify({
  streams: [
    {
      stream: { service: "checkout" },
      values: [["1700000000000000000", "order placed"]],
    },
  ],
});

const LOKI_PROTO_BODY: Buffer = snappyCompress(
  Buffer.from(
    LokiPushRequestType.encode(
      LokiPushRequestType.fromObject({
        streams: [
          {
            labels: '{service="checkout"}',
            entries: [
              {
                timestamp: { seconds: 1700000000, nanos: 0 },
                line: "order placed",
              },
            ],
          },
        ],
      }),
    ).finish(),
  ),
);

const DATADOG_LOGS_BODY: string = JSON.stringify([
  {
    message: "card declined",
    status: "error",
    service: "checkout",
    timestamp: 1700000000000,
  },
]);

const DATADOG_SERIES_V1_BODY: string = JSON.stringify({
  series: [
    {
      metric: "system.load.1",
      points: [[1700000000, 0.42]],
      type: "gauge",
    },
  ],
});

const DATADOG_TRACES_BODY: Buffer = encodeAgentPayload(
  pythonAgentPayloadObject(),
);

const SENTRY_EVENT: JSONObject = {
  event_id: "fc6d8c0c43fc4630ad850ee518f1b9d0",
  timestamp: 1700000000,
  platform: "javascript",
  level: "error",
  exception: {
    values: [
      {
        type: "Error",
        value: "boom",
      },
    ],
  },
};

const SENTRY_ENVELOPE_BODY: string = `${JSON.stringify({
  event_id: "fc6d8c0c43fc4630ad850ee518f1b9d0",
})}\n${JSON.stringify({ type: "event" })}\n${JSON.stringify(SENTRY_EVENT)}\n`;

interface EndpointCase {
  name: string;
  method?: string | undefined;
  path: string;
  headers: Record<string, string>;
  body: Buffer | string;
  queueMethod:
    | "addLogIngestJob"
    | "addMetricIngestJob"
    | "addTraceIngestJob"
    | "addProfileIngestJob";
  assertProtocolBody: (response: RouteResponse) => void;
}

const ENDPOINT_CASES: Array<EndpointCase> = [
  {
    name: "Prometheus remote write 1.0",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${PROMETHEUS_REMOTE_WRITE_PATH}`,
    headers: {
      authorization: `Bearer ${INGESTION_KEY}`,
      "content-type": "application/x-protobuf",
      "content-encoding": "snappy",
      "x-prometheus-remote-write-version": "0.1.0",
    },
    body: PROMETHEUS_V1_BODY,
    queueMethod: "addMetricIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.headers.get("content-type")).toContain("text/plain");
      expect(response.text).toBe(EXPECTED_QUEUE_MESSAGE);
    },
  },
  {
    name: "Prometheus remote write 2.0",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${PROMETHEUS_REMOTE_WRITE_PATH}`,
    headers: {
      authorization: `Bearer ${INGESTION_KEY}`,
      "content-type":
        "application/x-protobuf;proto=io.prometheus.write.v2.Request",
      "content-encoding": "snappy",
      "x-prometheus-remote-write-version": "2.0.0",
    },
    body: PROMETHEUS_V2_BODY,
    queueMethod: "addMetricIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.headers.get("content-type")).toContain("text/plain");
      expect(response.text).toBe(EXPECTED_QUEUE_MESSAGE);
    },
  },
  {
    name: "Loki JSON push",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${LOKI_PUSH_PATH}`,
    headers: {
      authorization: `Bearer ${INGESTION_KEY}`,
      "content-type": "application/json",
    },
    body: LOKI_JSON_BODY,
    queueMethod: "addLogIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.headers.get("content-type")).toContain("text/plain");
      expect(response.text).toBe(EXPECTED_QUEUE_MESSAGE);
    },
  },
  {
    name: "Loki protobuf push",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${LOKI_PUSH_PATH}`,
    headers: {
      authorization: `Bearer ${INGESTION_KEY}`,
      "content-type": "application/x-protobuf",
    },
    body: LOKI_PROTO_BODY,
    queueMethod: "addLogIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.headers.get("content-type")).toContain("text/plain");
      expect(response.text).toBe(EXPECTED_QUEUE_MESSAGE);
    },
  },
  {
    name: "Splunk HEC /event",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${SPLUNK_HEC_BASE_PATH}/event`,
    headers: {
      authorization: `Splunk ${INGESTION_KEY}`,
      "content-type": "application/json",
    },
    body: '{"event": "hello"}',
    queueMethod: "addLogIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ text: "Server is busy", code: 9 });
    },
  },
  {
    name: "Splunk HEC /raw",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${SPLUNK_HEC_BASE_PATH}/raw`,
    headers: {
      authorization: `Splunk ${INGESTION_KEY}`,
      "content-type": "text/plain",
    },
    body: "raw log line\n",
    queueMethod: "addLogIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ text: "Server is busy", code: 9 });
    },
  },
  {
    name: "Datadog logs",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}/api/v2/logs`,
    headers: {
      "dd-api-key": INGESTION_KEY,
      "content-type": "application/json",
    },
    body: DATADOG_LOGS_BODY,
    queueMethod: "addLogIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ errors: [EXPECTED_QUEUE_MESSAGE] });
    },
  },
  {
    name: "Datadog v1 series",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}/api/v1/series`,
    headers: {
      "dd-api-key": INGESTION_KEY,
      "content-type": "application/json",
    },
    body: DATADOG_SERIES_V1_BODY,
    queueMethod: "addMetricIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ errors: [EXPECTED_QUEUE_MESSAGE] });
    },
  },
  {
    name: "Datadog APM traces",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}/api/v0.2/traces`,
    headers: {
      "dd-api-key": INGESTION_KEY,
      "content-type": "application/x-protobuf",
    },
    body: DATADOG_TRACES_BODY,
    queueMethod: "addTraceIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ errors: [EXPECTED_QUEUE_MESSAGE] });
    },
  },
  {
    name: "Sentry envelope",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${SENTRY_BASE_PATH}/api/1/envelope/`,
    headers: {
      "x-sentry-auth": `Sentry sentry_key=${INGESTION_KEY}`,
    },
    body: SENTRY_ENVELOPE_BODY,
    queueMethod: "addTraceIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ detail: EXPECTED_QUEUE_MESSAGE });
    },
  },
  {
    name: "Sentry store",
    path: `${COMPATIBLE_INGEST_URL_PREFIX}${SENTRY_BASE_PATH}/api/1/store/`,
    headers: {
      "x-sentry-auth": `Sentry sentry_key=${INGESTION_KEY}`,
      "content-type": "application/json",
    },
    body: JSON.stringify(SENTRY_EVENT),
    queueMethod: "addTraceIngestJob",
    assertProtocolBody: (response: RouteResponse): void => {
      expect(response.json()).toEqual({ detail: EXPECTED_QUEUE_MESSAGE });
    },
  },
];

describe("CompatibleIngestFailureMapper", () => {
  test("maps CompatibleQueueUnavailableError to 503 with QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS", () => {
    const failure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(
        new CompatibleQueueUnavailableError(),
        [],
      );

    expect(failure).toEqual({
      statusCode: 503,
      message: EXPECTED_QUEUE_MESSAGE,
      retryAfterSeconds: QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
    });
  });

  test("preserves a custom retryAfterSeconds on CompatibleQueueUnavailableError", () => {
    const failure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(
        new CompatibleQueueUnavailableError(12),
        [],
      );

    expect(failure).toEqual({
      statusCode: 503,
      message: EXPECTED_QUEUE_MESSAGE,
      retryAfterSeconds: 12,
    });
  });

  test("maps QueueUnavailableException to 503 with QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS", () => {
    const error: QueueUnavailableException = new QueueUnavailableException();
    const failure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(error, []);

    expect(failure).toEqual({
      statusCode: 503,
      message: error.message,
      retryAfterSeconds: QUEUE_UNAVAILABLE_RETRY_AFTER_SECONDS,
    });
  });

  test("maps CompatibleBodyError and translator errors without retryAfterSeconds", () => {
    const bodyFailure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(
        new CompatibleBodyError(413, "too large"),
        [],
      );

    expect(bodyFailure).toEqual({ statusCode: 413, message: "too large" });
    expect(bodyFailure?.retryAfterSeconds).toBeUndefined();

    const translatorFailure: CompatibleIngestFailure | null =
      CompatibleIngestFailureMapper.fromError(
        new SampleTranslatorError("malformed payload"),
        [SampleTranslatorError as never],
      );

    expect(translatorFailure).toEqual({
      statusCode: 400,
      message: "malformed payload",
    });
    expect(translatorFailure?.retryAfterSeconds).toBeUndefined();

    expect(
      CompatibleIngestFailureMapper.fromError(new Error("unexpected"), []),
    ).toBeNull();
  });

  test("answerFailure sets Retry-After (ceiled) when positive, omits it otherwise, and skips if headersSent", () => {
    const mockRes: () => ExpressResponse = (): ExpressResponse => {
      return {
        headersSent: false,
        setHeader: jest.fn(),
      } as unknown as ExpressResponse;
    };

    const resWithDelay: ExpressResponse = mockRes();
    const sendWithDelay: jest.Mock = jest.fn();
    const failureWithDelay: CompatibleIngestFailure = {
      statusCode: 503,
      message: EXPECTED_QUEUE_MESSAGE,
      retryAfterSeconds: 4.2,
    };

    CompatibleIngestFailureMapper.answerFailure(
      resWithDelay,
      failureWithDelay,
      sendWithDelay,
    );

    expect(resWithDelay.setHeader).toHaveBeenCalledWith("Retry-After", "5");
    expect(sendWithDelay).toHaveBeenCalledWith(resWithDelay, failureWithDelay);

    for (const retryAfterSeconds of [undefined, 0, -3, Number.NaN]) {
      const resNoDelay: ExpressResponse = mockRes();
      const sendNoDelay: jest.Mock = jest.fn();
      const failureNoDelay: CompatibleIngestFailure = {
        statusCode: 400,
        message: "bad body",
        retryAfterSeconds: retryAfterSeconds,
      };

      CompatibleIngestFailureMapper.answerFailure(
        resNoDelay,
        failureNoDelay,
        sendNoDelay,
      );

      expect(resNoDelay.setHeader).not.toHaveBeenCalled();
      expect(sendNoDelay).toHaveBeenCalledWith(resNoDelay, failureNoDelay);
    }

    const resAlreadySent: ExpressResponse = {
      headersSent: true,
      setHeader: jest.fn(),
    } as unknown as ExpressResponse;
    const sendAlreadySent: jest.Mock = jest.fn();

    CompatibleIngestFailureMapper.answerFailure(
      resAlreadySent,
      failureWithDelay,
      sendAlreadySent,
    );

    expect(resAlreadySent.setHeader).not.toHaveBeenCalled();
    expect(sendAlreadySent).not.toHaveBeenCalled();
  });
});

describe("Compatible ingest HTTP endpoints: 503 with Retry-After on queue unavailability", () => {
  let server: RouteServer;
  const queue: Record<string, jest.Mock> =
    TelemetryQueueService as unknown as Record<string, jest.Mock>;

  beforeAll(async () => {
    server = await startRouteServer([
      PrometheusRemoteWriteAPI,
      LokiAPI,
      SplunkHecAPI,
      DatadogAPI,
      SentryAPI,
    ]);
  });

  afterAll(async () => {
    await server.close();
  });

  beforeEach(() => {
    jest.restoreAllMocks();
    jest.clearAllMocks();
    jest.spyOn(logger, "error").mockImplementation(() => {
      return undefined;
    });
    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as jest.Mock
    ).mockImplementation(async (token: string) => {
      return token === INGESTION_KEY ? serverPolicy() : null;
    });
    (TelemetryIngestionBudget.admit as jest.Mock).mockResolvedValue({
      refusal: null,
      charge: null,
    });
    for (const method of [
      "addLogIngestJob",
      "addMetricIngestJob",
      "addTraceIngestJob",
      "addProfileIngestJob",
    ]) {
      queue[method]!.mockResolvedValue(undefined);
    }
  });

  describe.each(ENDPOINT_CASES)("$name", (endpoint: EndpointCase) => {
    test("answers 503 with Retry-After and protocol-native body when QueueUnavailableException is thrown", async () => {
      queue[endpoint.queueMethod]!.mockRejectedValue(
        new QueueUnavailableException(),
      );

      const response: RouteResponse = await send(
        `${server.url}${endpoint.path}`,
        {
          ...(endpoint.method ? { method: endpoint.method } : {}),
          headers: endpoint.headers,
          body: endpoint.body,
        },
      );

      expect(response.status).toBe(503);
      expect(response.headers.get("retry-after")).toBe(EXPECTED_RETRY_AFTER);
      endpoint.assertProtocolBody(response);
    });

    test("answers 503 with Retry-After without leaking backend errors on generic queue failure", async () => {
      queue[endpoint.queueMethod]!.mockRejectedValue(
        new Error("private-valkey-connection-refused"),
      );

      const response: RouteResponse = await send(
        `${server.url}${endpoint.path}`,
        {
          ...(endpoint.method ? { method: endpoint.method } : {}),
          headers: endpoint.headers,
          body: endpoint.body,
        },
      );

      expect(response.status).toBe(503);
      expect(response.headers.get("retry-after")).toBe(EXPECTED_RETRY_AFTER);
      endpoint.assertProtocolBody(response);
      expect(response.text).not.toContain("private-valkey-connection-refused");
    });

    test("honors a custom retryAfterSeconds from ServiceUnavailableException", async () => {
      queue[endpoint.queueMethod]!.mockRejectedValue(
        new ServiceUnavailableException("queue overloaded", 11),
      );

      const response: RouteResponse = await send(
        `${server.url}${endpoint.path}`,
        {
          ...(endpoint.method ? { method: endpoint.method } : {}),
          headers: endpoint.headers,
          body: endpoint.body,
        },
      );

      expect(response.status).toBe(503);
      expect(response.headers.get("retry-after")).toBe("11");
      endpoint.assertProtocolBody(response);
    });

    test("answers 503 with Retry-After when the translation pool is overloaded", async () => {
      jest
        .spyOn(CompatibleTranslator, "translate")
        .mockRejectedValue(new CompatibleQueueUnavailableError());

      const response: RouteResponse = await send(
        `${server.url}${endpoint.path}`,
        {
          ...(endpoint.method ? { method: endpoint.method } : {}),
          headers: endpoint.headers,
          body: endpoint.body,
        },
      );

      expect(response.status).toBe(503);
      expect(response.headers.get("retry-after")).toBe(EXPECTED_RETRY_AFTER);
      endpoint.assertProtocolBody(response);
    });
  });

  test("non-retryable 4xx answers do not set Retry-After on any compatible endpoint", async () => {
    const cases: Array<{
      name: string;
      path: string;
      headers: Record<string, string>;
      body: Buffer | string;
      expectedStatus: number;
    }> = [
      {
        name: "Prometheus 415 unsupported proto",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${PROMETHEUS_REMOTE_WRITE_PATH}`,
        headers: {
          authorization: `Bearer ${INGESTION_KEY}`,
          "content-type": "application/x-protobuf;proto=unknown.Message",
          "content-encoding": "snappy",
        },
        body: PROMETHEUS_V1_BODY,
        expectedStatus: 415,
      },
      {
        name: "Prometheus 400 malformed body",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${PROMETHEUS_REMOTE_WRITE_PATH}`,
        headers: {
          authorization: `Bearer ${INGESTION_KEY}`,
          "content-type": "application/x-protobuf",
          "content-encoding": "snappy",
        },
        body: Buffer.from("not-valid-snappy"),
        expectedStatus: 400,
      },
      {
        name: "Loki 400 malformed JSON",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${LOKI_PUSH_PATH}`,
        headers: {
          authorization: `Bearer ${INGESTION_KEY}`,
          "content-type": "application/json",
        },
        body: "{not json",
        expectedStatus: 400,
      },
      {
        name: "Splunk HEC 400 invalid JSON",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${SPLUNK_HEC_BASE_PATH}/event`,
        headers: {
          authorization: `Splunk ${INGESTION_KEY}`,
          "content-type": "application/json",
        },
        body: "{not json",
        expectedStatus: 400,
      },
      {
        name: "Datadog 400 invalid JSON",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${DATADOG_BASE_PATH}/api/v2/logs`,
        headers: {
          "dd-api-key": INGESTION_KEY,
          "content-type": "application/json",
        },
        body: "{not json",
        expectedStatus: 400,
      },
      {
        name: "Sentry 400 malformed envelope",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${SENTRY_BASE_PATH}/api/1/envelope/`,
        headers: {
          "x-sentry-auth": `Sentry sentry_key=${INGESTION_KEY}`,
        },
        body: "not an envelope",
        expectedStatus: 400,
      },
      {
        name: "Loki 401 missing key",
        path: `${COMPATIBLE_INGEST_URL_PREFIX}${LOKI_PUSH_PATH}`,
        headers: {
          "content-type": "application/json",
        },
        body: LOKI_JSON_BODY,
        expectedStatus: 401,
      },
    ];

    for (const item of cases) {
      const response: RouteResponse = await send(`${server.url}${item.path}`, {
        headers: item.headers,
        body: item.body,
      });

      expect([item.name, response.status]).toEqual([
        item.name,
        item.expectedStatus,
      ]);
      expect([item.name, response.headers.get("retry-after")]).toEqual([
        item.name,
        null,
      ]);
    }
  });
});
