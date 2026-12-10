/*
 * The Queue infrastructure module pulls in BullMQ at import time; the
 * telemetry queue is replaced by the jobs it would have been handed.
 */
jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn() },
    QueueName: {
      Workflow: "Workflow",
      Worker: "Worker",
      Telemetry: "Telemetry",
      Runbook: "Runbook",
    },
  };
});

jest.mock("Common/Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService",
  () => {
    return {
      __esModule: true,
      default: { addMetricIngestJob: jest.fn() },
    };
  },
);

jest.mock("../../FeatureSet/Telemetry/Services/Queue/LogsQueueService", () => {
  return {
    __esModule: true,
    default: { addLogIngestJob: jest.fn() },
  };
});

import http from "http";
import zlib from "zlib";
import { AddressInfo } from "net";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import Service from "Common/Models/DatabaseModels/Service";
import Redis from "Common/Server/Infrastructure/Redis";
import CloudConnectionService from "Common/Server/Services/CloudConnectionService";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import CloudStreamActivity from "Common/Server/Utils/CloudConnection/CloudStreamActivity";
import CloudStreamAuthenticator from "Common/Server/Utils/CloudConnection/CloudStreamAuthentication";
import CloudStreamKeyedConnections from "Common/Server/Utils/CloudConnection/CloudStreamKeyedConnections";
import CloudStreamKeys from "Common/Server/Utils/CloudConnection/CloudStreamKeys";
import CloudStreamReadings, {
  REDIS_STREAM_READINGS_STORE,
  getStreamedReadingsPeriodKey,
} from "Common/Server/Utils/CloudConnection/CloudStreamReadings";
import {
  MemoryStreamReadingsStore,
  createMemoryStreamReadingsStore,
} from "Common/Tests/Helpers/MemoryStreamReadingsStore";
import {
  createExpressApp,
  ExpressApplication,
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  RequestHandler as ExpressRequestHandler,
} from "Common/Server/Utils/Express";
import { isCloudStreamPath } from "Common/Server/Utils/StartServer";
import LlmConnectionPullRunner from "Common/Server/Utils/LlmObservability/LlmConnectionPullRunner";
import logger from "Common/Server/Utils/Logger";
import TelemetryUtil from "Common/Server/Utils/Telemetry/Telemetry";
import TelemetryIngestShedding from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import TelemetryIngestionKeyRateLimiter, {
  TelemetryIngestionKeyLimitOutcome,
} from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyRateLimiter";
import { CloudProvider } from "Common/Types/Cloud/CloudPlatform";
import {
  CloudMonitoredResource,
  resolveCloudMonitoredResource,
} from "Common/Types/Cloud/CloudMonitoredResource";
import { STORED_CLOUD_RESOURCE_ID_ATTRIBUTE } from "Common/Types/Cloud/CloudLogGroups";
import {
  CLOUD_STREAM_MAX_REQUEST_BYTES,
  CloudStreamRefusalReason,
  CloudStreamSummary,
  buildCloudStreamKey,
} from "Common/Types/CloudConnection/CloudStream";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import AwsFirehoseAPI from "../../FeatureSet/Telemetry/API/AwsFirehose";
import LogsQueueService from "../../FeatureSet/Telemetry/Services/Queue/LogsQueueService";
import MetricsQueueService from "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService";
import {
  MAX_DATAPOINTS_PER_JOB,
  STREAM_QUEUE_UNAVAILABLE_MESSAGE,
  STREAM_THROTTLED_MESSAGE,
  STREAM_TOO_LARGE_MESSAGE,
} from "../../FeatureSet/Telemetry/Services/AwsFirehoseIngestService";
import { STREAMED_SERIES_MEMORY } from "../../FeatureSet/Telemetry/Utils/AwsFirehose/CloudWatchMetricStream";
import { expectQueuedAsPlainJson } from "./Helpers/QueuedPlainJson";
import {
  ACCOUNT_ID,
  CONTROL_MESSAGE_DOCUMENT,
  FirehoseReply,
  LOGS_FIREHOSE_ARN,
  METRICS_FIREHOSE_ARN,
  MINUTE_START_MS,
  REGION,
  cloudWatchLogsDocument,
  cloudWatchLogsRecord,
  firehoseEnvelope,
  jsonMetricRecord,
  jsonMetricUpdate,
  openTelemetryMetric,
  openTelemetryRecord,
  openTelemetryRequest,
  sendFirehoseDelivery,
} from "./Helpers/FakeFirehose";

/*
 * A FAKE FIREHOSE AGAINST THE REAL ENDPOINT, OVER A REAL SOCKET.
 *
 * The stream endpoint's router, mounted as the Telemetry feature set mounts
 * it, is sent what Amazon Data Firehose sends - its headers, its envelope,
 * gzip on the wire - around records in the shapes CloudWatch writes them:
 * metric streams in OpenTelemetry 1.0 and in JSON, CloudWatch Logs
 * subscription deliveries and their test message. Who a delivery is from
 * is decided by the real authenticator, over connections of two projects;
 * the telemetry queue is replaced by the jobs it is handed. Pinned:
 *
 *   - every answer is Firehose's: 200 with the request's id and a
 *     timestamp, exactly application/json, never compressed, under 1,000
 *     bytes - refusals too, each with its errorMessage;
 *   - what Firehose sends again (401, 403, 429, 400, 503) and what it does
 *     not (413), as its contract reads;
 *   - each delivery's records land as OTLP metrics and logs of the key's
 *     project only, under the connection's service and id, filed under
 *     their cloud resource and account - the key metrics as the gauges the
 *     connection's read writes, each resource's own aggregate once;
 *   - a delivery Firehose sends again after it was taken is not taken twice;
 *   - while OneUptime catches up on a project, its deliveries are told 429
 *     with when to come back, before they are read, and one holding
 *     records of a signal it is catching up on before any is queued;
 *   - limits: the body as sent - a length declared past it answered before
 *     the body comes, a body sent without one let go of as it grows past
 *     it - what it decompresses to, deliveries a minute.
 *
 * `jest` is the global one.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);
const CONNECTION_A: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const CONNECTION_B: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);

function keyOf(connectionId: ObjectID, pair: string): string {
  return buildCloudStreamKey({
    connectionId: connectionId.toString(),
    secret: pair.repeat(32),
  });
}

const KEY_A: string = keyOf(CONNECTION_A, "a1");
const KEY_B: string = keyOf(CONNECTION_B, "b2");

let server: http.Server;
let port: number;
let metricJobs: Array<{
  projectId: string;
  body: JSONObject;
  productType: string;
}>;
let logJobs: Array<{
  projectId: string;
  body: JSONObject;
  productType: string;
}>;
// Every job queued, metrics and logs, as it was handed to the queue (#12283).
let queuedJobs: Array<unknown>;
let summaries: Map<string, CloudStreamSummary>;
let rateDecision: TelemetryIngestionKeyLimitOutcome;
let queueFails: boolean;
let ledger: Map<string, string>;
let requestCounter: number = 0;

function connectionRow(data: {
  id: ObjectID;
  projectId: ObjectID;
  key: string;
  serviceName: string;
  isEnabled?: boolean;
}): CloudConnection {
  const connection: CloudConnection = new CloudConnection();
  connection.id = data.id;
  connection.projectId = data.projectId;
  connection.provider = CloudProvider.AWS;
  connection.isEnabled = data.isEnabled !== false;
  connection.serviceId = ObjectID.generate();
  const service: Service = new Service();
  service.name = data.serviceName;
  connection.service = service;
  connection.streamKeyHashes = {
    current: {
      hash: CloudStreamKeys.hash(data.key),
      createdAt: new Date().toISOString(),
    },
  };
  return connection;
}

let rows: Map<string, CloudConnection>;
// Reads of one connection, and of every connection that holds a stream key.
let connectionReads: number;
let keyedReads: number;

function nextRequestId(): string {
  requestCounter++;
  return `ed4acda5-034f-9f42-bba1-${String(requestCounter).padStart(12, "0")}`;
}

async function deliver(data: {
  path?: string;
  key?: string | undefined;
  records: Array<Buffer>;
  requestId?: string;
  sourceArn?: string;
  gzip?: boolean;
  chunked?: boolean;
  headers?: Record<string, string>;
}): Promise<FirehoseReply> {
  const requestId: string = data.requestId || nextRequestId();

  return await sendFirehoseDelivery({
    port,
    path: data.path || "/telemetry/aws-firehose/v1/metrics",
    accessKey: "key" in data ? data.key : KEY_A,
    requestId,
    sourceArn: data.sourceArn || METRICS_FIREHOSE_ARN,
    body: firehoseEnvelope({ requestId, records: data.records }),
    gzip: data.gzip,
    chunked: data.chunked,
    headers: data.headers,
  });
}

function expectFirehoseAnswer(
  reply: FirehoseReply,
  data: { status: number; requestId?: string; errorMessage?: string },
): void {
  expect(reply.status).toBe(data.status);
  // Exactly application/json, never compressed, with its length, under a kilobyte.
  expect(reply.headers["content-type"]).toBe("application/json");
  expect(reply.headers["content-encoding"]).toBeUndefined();
  expect(Number(reply.headers["content-length"])).toBe(
    Buffer.byteLength(reply.text, "utf8"),
  );
  expect(Buffer.byteLength(reply.text, "utf8")).toBeLessThan(1000);
  expect(typeof reply.body["requestId"]).toBe("string");
  expect(typeof reply.body["timestamp"]).toBe("number");

  if (data.requestId !== undefined) {
    expect(reply.body["requestId"]).toBe(data.requestId);
  }

  if (data.errorMessage !== undefined) {
    expect(reply.body["errorMessage"]).toBe(data.errorMessage);
  } else if (data.status === 200) {
    expect(reply.body["errorMessage"]).toBeUndefined();
  }
}

function resourceAttribute(
  resource: JSONObject,
  key: string,
): string | undefined {
  const attributes: Array<JSONObject> = (resource["resource"] as JSONObject)[
    "attributes"
  ] as Array<JSONObject>;
  const found: JSONObject | undefined = attributes.find(
    (attribute: JSONObject) => {
      return attribute["key"] === key;
    },
  );
  return found
    ? ((found["value"] as JSONObject)["stringValue"] as string)
    : undefined;
}

const EC2_CPU: JSONObject = openTelemetryMetric({
  namespace: "AWS/EC2",
  metricName: "CPUUtilization",
  dimensions: { InstanceId: "i-0abc123def" },
  count: 1,
  sum: 12.5,
  min: 12.5,
  max: 12.5,
});

const LAMBDA_EVENTS: Array<{ id: string; timestamp: number; message: string }> =
  [
    {
      id: "31953106606966983378809025079804211143289615424298221568",
      timestamp: MINUTE_START_MS + 1000,
      message:
        "START RequestId: 0b1d2c3e-1111-2222-3333-444455556666 Version: $LATEST\n",
    },
    {
      id: "31953106606966983378809025079804211143289615424298221569",
      timestamp: MINUTE_START_MS + 1200,
      message:
        "2026-11-04T09:59:01.200Z\t0b1d2c3e-1111-2222-3333-444455556666\tERROR\tPayment failed: card declined\n",
    },
    {
      id: "31953106606966983378809025079804211143289615424298221570",
      timestamp: MINUTE_START_MS + 1300,
      message:
        '{"timestamp":"2026-11-04T09:59:01.300Z","level":"WARN","message":"retrying"}',
    },
  ];

beforeAll(async () => {
  const app: ExpressApplication = createExpressApp();
  app.use(["/telemetry", "/"], AwsFirehoseAPI);

  server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    server.listen(0, "127.0.0.1", resolve);
  });
  port = (server.address() as AddressInfo).port;
});

afterAll(async () => {
  await new Promise<void>((resolve: () => void) => {
    server.close(() => {
      resolve();
    });
  });
});

beforeEach(() => {
  metricJobs = [];
  logJobs = [];
  queuedJobs = [];
  summaries = new Map();
  rateDecision = TelemetryIngestionKeyLimitOutcome.Allowed;
  queueFails = false;
  ledger = new Map();

  rows = new Map();
  connectionReads = 0;
  keyedReads = 0;
  rows.set(
    CONNECTION_A.toString(),
    connectionRow({
      id: CONNECTION_A,
      projectId: PROJECT_A,
      key: KEY_A,
      serviceName: "Production AWS",
    }),
  );
  rows.set(
    CONNECTION_B.toString(),
    connectionRow({
      id: CONNECTION_B,
      projectId: PROJECT_B,
      key: KEY_B,
      serviceName: "Staging AWS",
    }),
  );

  CloudStreamAuthenticator.forget(CONNECTION_A);
  CloudStreamAuthenticator.forget(CONNECTION_B);
  CloudStreamActivity.reset();
  // What earlier tests' deliveries carried never decides this one's.
  STREAMED_SERIES_MEMORY.clear();
  // What deliveries keep for the read, held here rather than in Redis.
  CloudStreamReadings.store = createMemoryStreamReadingsStore();

  jest
    .spyOn(CloudConnectionService, "findOneById")
    .mockImplementation((async (data: { id: ObjectID }) => {
      connectionReads++;
      return rows.get(data.id.toString()) || null;
    }) as never);
  // Every connection that holds a stream key: the rows with hashes.
  CloudStreamKeyedConnections.reset();
  jest
    .spyOn(CloudStreamKeyedConnections, "readIds")
    .mockImplementation(async (): Promise<Array<string>> => {
      keyedReads++;
      return Array.from(rows.values())
        .filter((connection: CloudConnection): boolean => {
          return Boolean(connection.streamKeyHashes);
        })
        .map((connection: CloudConnection): string => {
          return connection.id!.toString();
        });
    });
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest
    .spyOn(PayAsYouGoBillingService, "requirePayAsYouGo")
    .mockResolvedValue(undefined);
  jest
    .spyOn(LlmConnectionPullRunner, "isTelemetryAllowed")
    .mockResolvedValue(true);
  jest
    .spyOn(TelemetryIngestionKeyRateLimiter, "consume")
    .mockImplementation(async () => {
      return rateDecision === TelemetryIngestionKeyLimitOutcome.RateLimited
        ? {
            outcome: rateDecision,
            retryAfterSeconds: 17,
            isFirstRejectionInWindow: true,
          }
        : { outcome: rateDecision };
    });

  // A Redis that holds the ledger of deliveries taken.
  jest.spyOn(Redis, "isConnected").mockReturnValue(true);
  jest.spyOn(Redis, "getClient").mockReturnValue({
    get: async (key: string): Promise<string | null> => {
      return ledger.get(key) ?? null;
    },
    set: async (key: string, value: string): Promise<string> => {
      ledger.set(key, value);
      return "OK";
    },
  } as never);

  (MetricsQueueService.addMetricIngestJob as jest.Mock).mockImplementation(
    async (job: unknown): Promise<void> => {
      if (queueFails) {
        throw new Error("Redis is away");
      }

      const request: JSONObject = job as JSONObject;
      metricJobs.push({
        projectId: (request["projectId"] as ObjectID).toString(),
        body: request["body"] as JSONObject,
        productType: request["productType"] as string,
      });
      queuedJobs.push(job);
    },
  );
  (LogsQueueService.addLogIngestJob as jest.Mock).mockImplementation(
    async (job: unknown): Promise<void> => {
      if (queueFails) {
        throw new Error("Redis is away");
      }

      const request: JSONObject = job as JSONObject;
      logJobs.push({
        projectId: (request["projectId"] as ObjectID).toString(),
        body: request["body"] as JSONObject,
        productType: request["productType"] as string,
      });
      queuedJobs.push(job);
    },
  );

  CloudStreamActivity.readSummary = async (
    connectionId: ObjectID,
  ): Promise<CloudStreamSummary> => {
    return (
      summaries.get(connectionId.toString()) || {
        metricSources: [],
        logSources: [],
      }
    );
  };
  CloudStreamActivity.writeSummary = async (data: {
    connectionId: ObjectID;
    summary: CloudStreamSummary;
  }): Promise<void> => {
    summaries.set(data.connectionId.toString(), data.summary);
  };
});

afterEach(() => {
  jest.restoreAllMocks();
  (MetricsQueueService.addMetricIngestJob as jest.Mock).mockReset();
  (LogsQueueService.addLogIngestJob as jest.Mock).mockReset();
  CloudStreamReadings.store = REDIS_STREAM_READINGS_STORE;
});

async function settle(): Promise<void> {
  for (let index: number = 0; index < 5; index++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

describe("a metric stream in OpenTelemetry 1.0", () => {
  test("is taken: 200 with the request's id, and queued as the connection's metrics", async () => {
    const requestId: string = nextRequestId();
    const reply: FirehoseReply = await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);
    expect(metricJobs[0]!.projectId).toBe(PROJECT_A.toString());
    expect(metricJobs[0]!.productType).toBe(ProductType.Metrics);

    const resource: JSONObject = (
      metricJobs[0]!.body["resourceMetrics"] as Array<JSONObject>
    )[0]!;

    expect(resourceAttribute(resource, "service.name")).toBe("Production AWS");
    expect(resourceAttribute(resource, "oneuptime.cloud.connection.id")).toBe(
      CONNECTION_A.toString(),
    );
    expect(resourceAttribute(resource, "cloud.account.id")).toBe(ACCOUNT_ID);
    expect(resourceAttribute(resource, "cloud.region")).toBe(REGION);
    expect(resourceAttribute(resource, "aws.exporter.arn")).toContain(
      "metric-stream/OneUptime-6f1c3a2e",
    );

    const metric: JSONObject = (
      (resource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    )[0]!;
    const point: JSONObject = (
      (metric["gauge"] as JSONObject)["dataPoints"] as Array<JSONObject>
    )[0]!;

    // A key metric: the gauge the connection's read writes, at the minute's start.
    expect(metric["name"]).toBe("amazonaws.com/AWS/EC2/CPUUtilization");
    expect(metric["summary"]).toBeUndefined();
    expect(metric["unit"]).toBe("Percent");
    expect(point["asDouble"]).toBe(12.5);
    expect(point["timeUnixNano"]).toBe(`${MINUTE_START_MS}000000`);
  });

  test("is filed under the resource the connection's inventory lists, in its account", async () => {
    await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    const resource: JSONObject = (
      metricJobs[0]!.body["resourceMetrics"] as Array<JSONObject>
    )[0]!;
    const metric: JSONObject = (
      (resource["scopeMetrics"] as Array<JSONObject>)[0]![
        "metrics"
      ] as Array<JSONObject>
    )[0]!;
    const point: JSONObject = (
      (metric["gauge"] as JSONObject)["dataPoints"] as Array<JSONObject>
    )[0]!;

    // The row the ingest will store, and the resource its resolver files it under.
    const filed: CloudMonitoredResource | null = resolveCloudMonitoredResource({
      metricName: metric["name"],
      attributes: {
        ...TelemetryUtil.getAttributes({
          prefixKeysWithString: "resource",
          items: (resource["resource"] as JSONObject)[
            "attributes"
          ] as JSONArray,
        }),
        ...TelemetryUtil.getAttributes({
          prefixKeysWithString: "",
          items: point["attributes"] as JSONArray,
        }),
      },
    });

    expect(filed).toEqual(
      expect.objectContaining({
        provider: CloudProvider.AWS,
        resourceType: "AWS::EC2::Instance",
        accountId: ACCOUNT_ID,
        region: REGION,
        providerResourceId: `arn:aws:ec2:${REGION}:${ACCOUNT_ID}:instance/i-0abc123def`,
      }),
    );
  });

  test("records what arrived on the connection: the account, Region and namespaces", async () => {
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            EC2_CPU,
            openTelemetryMetric({
              namespace: "AWS/RDS",
              metricName: "FreeStorageSpace",
              dimensions: { DBInstanceIdentifier: "orders-db" },
              unit: "By",
              count: 1,
              sum: 1e9,
              min: 1e9,
              max: 1e9,
            }),
          ]),
        ]),
      ],
    });
    await settle();

    const summary: CloudStreamSummary = summaries.get(CONNECTION_A.toString())!;

    expect(summary.metricSources).toEqual([
      expect.objectContaining({
        accountId: ACCOUNT_ID,
        region: REGION,
        namespaces: expect.arrayContaining(["AWS/EC2", "AWS/RDS"]),
      }),
    ]);
    expect(summary.lastDeliveryAt).toBeDefined();
  });
});

// The first metric of the first job's first resource.
function firstQueuedMetric(): { resource: JSONObject; metric: JSONObject } {
  const resource: JSONObject = (
    metricJobs[0]!.body["resourceMetrics"] as Array<JSONObject>
  )[0]!;
  const metric: JSONObject = (
    (resource["scopeMetrics"] as Array<JSONObject>)[0]![
      "metrics"
    ] as Array<JSONObject>
  )[0]!;

  return { resource, metric };
}

// Every queued metric's datapoints, gauge or summary, by the metric's name.
function queuedPoints(): Map<string, Array<JSONObject>> {
  const points: Map<string, Array<JSONObject>> = new Map();

  for (const job of metricJobs) {
    for (const resource of job.body["resourceMetrics"] as Array<JSONObject>) {
      for (const scope of resource["scopeMetrics"] as Array<JSONObject>) {
        for (const metric of scope["metrics"] as Array<JSONObject>) {
          const series: JSONObject = (metric["gauge"] ||
            metric["summary"]) as JSONObject;
          points.set(metric["name"] as string, [
            ...(points.get(metric["name"] as string) || []),
            ...(series["dataPoints"] as Array<JSONObject>),
          ]);
        }
      }
    }
  }

  return points;
}

// A datapoint's dimensions, as the ingest stores them.
function dimensionsOf(point: JSONObject): Record<string, unknown> {
  const stored: Record<string, unknown> = TelemetryUtil.getAttributes({
    prefixKeysWithString: "",
    items: point["attributes"] as JSONArray,
  });
  const dimensions: Record<string, unknown> = {};

  for (const key of Object.keys(stored)) {
    if (key.startsWith("Dimensions.")) {
      dimensions[key.slice("Dimensions.".length)] = stored[key];
    }
  }

  return dimensions;
}

describe("a metric stream in JSON", () => {
  test("lands as the very series OpenTelemetry 1.0 writes", async () => {
    await deliver({
      records: [
        jsonMetricRecord([
          jsonMetricUpdate({
            namespace: "AWS/EC2",
            metricName: "CPUUtilization",
            dimensions: { InstanceId: "i-0abc123def" },
            value: { max: 12.5, min: 12.5, sum: 12.5, count: 1, p99: 12.5 },
          }),
        ]),
      ],
    });
    const fromJson: { resource: JSONObject; metric: JSONObject } =
      firstQueuedMetric();

    metricJobs = [];
    await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    const fromOpenTelemetry: { resource: JSONObject; metric: JSONObject } =
      firstQueuedMetric();

    const point: JSONObject = (
      (fromJson.metric["gauge"] as JSONObject)[
        "dataPoints"
      ] as Array<JSONObject>
    )[0]!;
    const stored: Record<string, unknown> = TelemetryUtil.getAttributes({
      prefixKeysWithString: "",
      items: point["attributes"] as JSONArray,
    });

    // One metric, one shape, one value, one time - whichever format it came in.
    expect(fromJson.metric).toEqual(fromOpenTelemetry.metric);
    expect(fromJson.metric["name"]).toBe(
      "amazonaws.com/AWS/EC2/CPUUtilization",
    );
    expect(point["asDouble"]).toBe(12.5);
    expect(point["timeUnixNano"]).toBe(`${MINUTE_START_MS}000000`);
    expect(stored).toEqual({
      Namespace: "AWS/EC2",
      MetricName: "CPUUtilization",
      "Dimensions.InstanceId": "i-0abc123def",
    });
    expect(resourceAttribute(fromJson.resource, "service.name")).toBe(
      "Production AWS",
    );
    expect(resourceAttribute(fromJson.resource, "cloud.account.id")).toBe(
      ACCOUNT_ID,
    );
  });

  test("a metric that is not a key one stays the stream's summary, its percentiles too", async () => {
    await deliver({
      records: [
        jsonMetricRecord([
          jsonMetricUpdate({
            namespace: "AWS/EC2",
            metricName: "MetadataNoToken",
            dimensions: { InstanceId: "i-0abc123def" },
            unit: "Count",
            value: { max: 80, min: 76, sum: 390, count: 5, p99: 79.5 },
          }),
        ]),
      ],
    });

    const { metric } = firstQueuedMetric();
    const point: JSONObject = (
      (metric["summary"] as JSONObject)["dataPoints"] as Array<JSONObject>
    )[0]!;

    expect(metric["gauge"]).toBeUndefined();
    expect(point["count"]).toBe(5);
    expect(point["sum"]).toBe(390);
    expect(point["quantileValues"]).toEqual([
      { quantile: 0, value: 76 },
      { quantile: 0.99, value: 79.5 },
      { quantile: 1, value: 80 },
    ]);
  });
});

describe("the key metrics, as the connection's read writes them", () => {
  test("each is a gauge of the statistic the read reads: Average, Sum, Maximum and Minimum", async () => {
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            // Average: the sum over the count.
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "CPUUtilization",
              dimensions: { InstanceId: "i-0abc123def" },
              count: 4,
              sum: 50,
              min: 2,
              max: 30,
            }),
            // Sum: the sum.
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "NetworkIn",
              dimensions: { InstanceId: "i-0abc123def" },
              unit: "By",
              count: 5,
              sum: 1000,
              min: 100,
              max: 400,
            }),
            // Maximum: the largest the minute saw.
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "StatusCheckFailed",
              dimensions: { InstanceId: "i-0abc123def" },
              unit: "1",
              count: 3,
              sum: 1,
              min: 0,
              max: 1,
            }),
            // Minimum: the smallest the minute saw.
            openTelemetryMetric({
              namespace: "AWS/Route53",
              metricName: "HealthCheckStatus",
              dimensions: {
                HealthCheckId: "3d2f6c1e-0000-4000-8000-000000000001",
              },
              unit: "None",
              count: 6,
              sum: 5,
              min: 0,
              max: 1,
            }),
          ]),
        ]),
      ],
    });

    const points: Map<string, Array<JSONObject>> = queuedPoints();

    expect(
      points
        .get("amazonaws.com/AWS/EC2/CPUUtilization")!
        .map((point: JSONObject) => {
          return point["asDouble"];
        }),
    ).toEqual([12.5]);
    expect(
      points
        .get("amazonaws.com/AWS/EC2/NetworkIn")!
        .map((point: JSONObject) => {
          return point["asDouble"];
        }),
    ).toEqual([1000]);
    expect(
      points
        .get("amazonaws.com/AWS/EC2/StatusCheckFailed")!
        .map((point: JSONObject) => {
          return point["asDouble"];
        }),
    ).toEqual([1]);
    expect(
      points
        .get("amazonaws.com/AWS/Route53/HealthCheckStatus")!
        .map((point: JSONObject) => {
          return point["asDouble"];
        }),
    ).toEqual([0]);
  });

  test("a resource's own aggregate is written once: its per-version and per-alias splits are left out", async () => {
    const invocations: (
      dimensions: Record<string, string>,
      sum: number,
    ) => JSONObject = (
      dimensions: Record<string, string>,
      sum: number,
    ): JSONObject => {
      return openTelemetryMetric({
        namespace: "AWS/Lambda",
        metricName: "Invocations",
        dimensions,
        unit: "1",
        count: 1,
        sum,
        min: sum,
        max: sum,
      });
    };

    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            invocations({ FunctionName: "checkout" }, 120),
            invocations(
              { FunctionName: "checkout", Resource: "checkout:live" },
              100,
            ),
            invocations(
              {
                FunctionName: "checkout",
                Resource: "checkout:live",
                ExecutedVersion: "7",
              },
              100,
            ),
          ]),
        ]),
      ],
    });

    const points: Array<JSONObject> = queuedPoints().get(
      "amazonaws.com/AWS/Lambda/Invocations",
    )!;

    // 120 invocations, not 320.
    expect(points).toHaveLength(1);
    expect(points[0]!["asDouble"]).toBe(120);
    expect(dimensionsOf(points[0]!)).toEqual({ FunctionName: "checkout" });
  });

  test("a split that comes in a later delivery than its resource's aggregate is left out too", async () => {
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            openTelemetryMetric({
              namespace: "AWS/ApplicationELB",
              metricName: "RequestCount",
              dimensions: { LoadBalancer: "app/checkout/50dc6c495c0c9188" },
              unit: "1",
              count: 1,
              sum: 900,
              min: 900,
              max: 900,
            }),
          ]),
        ]),
      ],
    });

    metricJobs = [];
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            openTelemetryMetric({
              namespace: "AWS/ApplicationELB",
              metricName: "RequestCount",
              dimensions: {
                LoadBalancer: "app/checkout/50dc6c495c0c9188",
                AvailabilityZone: "us-east-1a",
              },
              unit: "1",
              count: 1,
              sum: 450,
              min: 450,
              max: 450,
            }),
          ]),
        ]),
      ],
    });

    // Taken, and nothing of it queued: the load balancer's own count came before.
    expect(metricJobs).toHaveLength(0);
  });

  test("a resource with no series of its own keeps every series with the fewest dimensions: an ElastiCache cluster's nodes", async () => {
    const node: (nodeId: string, sum: number) => JSONObject = (
      nodeId: string,
      sum: number,
    ): JSONObject => {
      return openTelemetryMetric({
        namespace: "AWS/ElastiCache",
        metricName: "CPUUtilization",
        dimensions: { CacheClusterId: "sessions-001", CacheNodeId: nodeId },
        count: 1,
        sum,
        min: sum,
        max: sum,
      });
    };

    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([node("0001", 20), node("0002", 40)]),
        ]),
      ],
    });

    const points: Array<JSONObject> = queuedPoints().get(
      "amazonaws.com/AWS/ElastiCache/CPUUtilization",
    )!;

    expect(
      points
        .map((point: JSONObject) => {
          return point["asDouble"];
        })
        .sort(),
    ).toEqual([20, 40]);
  });
});

/*
 * A key metric added since streams began (AwsKeyMetric.streamedSince 2):
 * a stack that says no template was made before it, so the connection's
 * read writes it as if the account did not stream, and a stream of every
 * metric that brings it leaves it to the read - one series, of one shape.
 */
describe("a key metric the read writes, in a stream of every metric", () => {
  test("is left to the read: the delivery queues the rest and none of it", async () => {
    const reply: FirehoseReply = await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "CPUCreditBalance",
              dimensions: { InstanceId: "i-0abc123def" },
              unit: "1",
              count: 5,
              sum: 390,
              min: 76,
              max: 80,
            }),
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "CPUUtilization",
              dimensions: { InstanceId: "i-0abc123def" },
              count: 1,
              sum: 12.5,
              min: 12.5,
              max: 12.5,
            }),
          ]),
        ]),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });

    const points: Map<string, Array<JSONObject>> = queuedPoints();

    expect(points.has("amazonaws.com/AWS/EC2/CPUCreditBalance")).toBe(false);
    expect(points.get("amazonaws.com/AWS/EC2/CPUUtilization")).toHaveLength(1);
  });
});

/*
 * #9564: the template's metrics Firehose stream says, with every delivery,
 * the template its stack was made from (Firehose's common attributes). A
 * stack of template 2 carries every key metric read every five minutes:
 * the stream writes the newer ones too, in the read's shape, and the
 * connection keeps what the stack carries, which the reads leave to it.
 */
describe("a delivery from a stack of template 2", () => {
  const TEMPLATE_2: Record<string, string> = {
    "X-Amz-Firehose-Common-Attributes": JSON.stringify({
      commonAttributes: {
        "oneuptime-stream-template": "2",
        "oneuptime-stream-metrics": "key",
      },
    }),
  };

  test("has its newer key metrics written as the read's gauge, and its stack kept on the connection", async () => {
    const reply: FirehoseReply = await deliver({
      headers: TEMPLATE_2,
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            openTelemetryMetric({
              namespace: "AWS/EC2",
              metricName: "CPUCreditBalance",
              dimensions: { InstanceId: "i-0abc123def" },
              unit: "1",
              count: 5,
              sum: 390,
              min: 76,
              max: 80,
            }),
          ]),
        ]),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });

    const points: Map<string, Array<JSONObject>> = queuedPoints();
    const credits: Array<JSONObject> | undefined = points.get(
      "amazonaws.com/AWS/EC2/CPUCreditBalance",
    );

    expect(credits).toHaveLength(1);
    // The read's statistic, the Average: 390 over 5.
    expect(credits![0]!["asDouble"]).toBe(78);

    await settle();

    const summary: CloudStreamSummary | undefined = summaries.get(
      CONNECTION_A.toString(),
    );

    expect(summary?.metricSources[0]).toMatchObject({
      namespaces: ["AWS/EC2"],
      templateVersion: 2,
      everyMetric: false,
    });
  });

  test("a stack that says no template is kept as one of template 1", async () => {
    await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    await settle();

    expect(
      summaries.get(CONNECTION_A.toString())?.metricSources[0],
    ).toMatchObject({ templateVersion: 1, everyMetric: false });
  });
});

/*
 * #9690: a delivery keeps, for its connection's read, each minute of a
 * metric its resources' health and headlines read (CloudStreamReadings),
 * so the read judges them from the stream rather than read them again.
 */
describe("what a delivery keeps for its connection's read", () => {
  let store: MemoryStreamReadingsStore;

  beforeEach(() => {
    store = createMemoryStreamReadingsStore();
    CloudStreamReadings.store = store;
  });

  test("its instance's CPU, which the read takes as its five-minute reading, its account and Region fresh", async () => {
    const reply: FirehoseReply = await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 200 });

    // 09:59 is the last minute of 09:55 to 10:00, which has settled by 10:06.
    const loaded: Awaited<ReturnType<typeof CloudStreamReadings.load>> =
      await CloudStreamReadings.load({
        connectionId: CONNECTION_A.toString(),
        now: new Date(MINUTE_START_MS + 7 * 60 * 1000),
      });

    expect(Array.from(loaded.freshSources)).toEqual([
      `${ACCOUNT_ID}|${REGION}`.toLowerCase(),
    ]);
    expect(Array.from(loaded.readings.values())).toEqual([
      {
        provider: CloudProvider.AWS,
        resourceType: "AWS::EC2::Instance",
        readings: {
          "aws/ec2/cpuutilization": {
            value: 12.5,
            time: new Date(MINUTE_START_MS - 4 * 60 * 1000).toISOString(),
          },
        },
      },
    ]);
  });

  test("nothing of a delivery Firehose must send again; sent again and taken, its minute counted once", async () => {
    const requestId: string = nextRequestId();
    queueFails = true;

    await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(store.hashes.size).toBe(0);

    queueFails = false;

    for (let attempt: number = 0; attempt < 2; attempt++) {
      expectFirehoseAnswer(
        await deliver({
          requestId,
          records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
        }),
        { status: 200, requestId },
      );
    }

    const period: Record<string, string> | undefined = store.hashes.get(
      getStreamedReadingsPeriodKey(
        CONNECTION_A.toString(),
        MINUTE_START_MS - 4 * 60 * 1000,
      ),
    );

    expect(Object.values(period || {})).toEqual(["00001,1,12.5,12.5,12.5"]);
  });
});

describe("Every metric: a resource's chart without a group-by", () => {
  const FUNCTION: Record<string, string> = { FunctionName: "checkout" };
  const ALIAS: Record<string, string> = {
    FunctionName: "checkout",
    Resource: "checkout:live",
  };
  const VERSION: Record<string, string> = {
    FunctionName: "checkout",
    Resource: "checkout:live",
    ExecutedVersion: "7",
  };

  function lambda(
    metricName: string,
    dimensions: Record<string, string>,
    sum: number,
  ): JSONObject {
    return openTelemetryMetric({
      namespace: "AWS/Lambda",
      metricName,
      dimensions,
      unit: "1",
      count: 1,
      sum,
      min: sum,
      max: sum,
    });
  }

  // The filter the function's Metrics page charts it by (CloudMonitoredResourceScope).
  function functionFilter(): Record<string, string> {
    const resource: CloudMonitoredResource | null =
      resolveCloudMonitoredResource({
        metricName: "amazonaws.com/AWS/Lambda/Invocations",
        attributes: {
          Namespace: "AWS/Lambda",
          "Dimensions.FunctionName": "checkout",
          "resource.cloud.account.id": ACCOUNT_ID,
          "resource.cloud.region": REGION,
        },
      });

    expect(resource?.resourceType).toBe("AWS::Lambda::Function");

    return resource!.telemetryAttributes;
  }

  // What a chart of the resource sums with no group-by: every queued point its filter matches.
  function chartOf(
    filter: Record<string, string>,
    metricName: string,
  ): { total: number; series: number } {
    let total: number = 0;
    let series: number = 0;

    for (const job of metricJobs) {
      for (const resource of job.body["resourceMetrics"] as Array<JSONObject>) {
        const resourceAttributes: Record<string, unknown> =
          TelemetryUtil.getAttributes({
            prefixKeysWithString: "resource",
            items: (resource["resource"] as JSONObject)[
              "attributes"
            ] as JSONArray,
          });

        for (const scope of resource["scopeMetrics"] as Array<JSONObject>) {
          for (const metric of scope["metrics"] as Array<JSONObject>) {
            if (metric["name"] !== metricName) {
              continue;
            }

            const points: Array<JSONObject> = ((
              (metric["gauge"] || metric["summary"]) as JSONObject
            )["dataPoints"] || []) as Array<JSONObject>;

            for (const point of points) {
              const stored: Record<string, unknown> = {
                ...resourceAttributes,
                ...TelemetryUtil.getAttributes({
                  prefixKeysWithString: "",
                  items: point["attributes"] as JSONArray,
                }),
              };
              const isMatched: boolean = Object.entries(filter).every(
                ([key, value]: [string, string]): boolean => {
                  return stored[key] === value;
                },
              );

              if (isMatched) {
                total += (point["asDouble"] ?? point["sum"]) as number;
                series++;
              }
            }
          }
        }
      }
    }

    return { total, series };
  }

  test("is the resource's own series once - never its aggregate and its splits summed - for a key metric and for any other", async () => {
    const reply: FirehoseReply = await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            // A key metric: the read writes the function's own 120.
            lambda("Invocations", FUNCTION, 120),
            lambda("Invocations", ALIAS, 100),
            lambda("Invocations", VERSION, 100),
            // Not a key one (Every metric): CloudWatch says the function ran 8 at once.
            lambda("ProvisionedConcurrentExecutions", ALIAS, 6),
            lambda("ProvisionedConcurrentExecutions", FUNCTION, 8),
            lambda("ProvisionedConcurrentExecutions", VERSION, 6),
          ]),
        ]),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });

    const filter: Record<string, string> = functionFilter();

    expect(chartOf(filter, "amazonaws.com/AWS/Lambda/Invocations")).toEqual({
      total: 120,
      series: 1,
    });
    expect(
      chartOf(
        filter,
        "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
      ),
    ).toEqual({ total: 8, series: 1 });
  });

  test("a split that comes in a later delivery than its resource's aggregate is left out, for any metric", async () => {
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            lambda("ProvisionedConcurrentExecutions", FUNCTION, 8),
          ]),
        ]),
      ],
    });
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            lambda("ProvisionedConcurrentExecutions", ALIAS, 6),
            lambda("ProvisionedConcurrentExecutions", VERSION, 6),
          ]),
        ]),
      ],
    });

    expect(
      chartOf(
        functionFilter(),
        "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
      ),
    ).toEqual({ total: 8, series: 1 });
  });

  test("the account's own metrics, in its own namespaces too, are kept whole: no resource's chart reads them", async () => {
    await deliver({
      records: [
        openTelemetryRecord([
          openTelemetryRequest([
            openTelemetryMetric({
              namespace: "Checkout/Orders",
              metricName: "Placed",
              dimensions: { Stage: "prod" },
              unit: "1",
              count: 3,
              sum: 42,
              min: 10,
              max: 20,
            }),
            lambda("ProvisionedConcurrentExecutions", {}, 9),
          ]),
        ]),
      ],
    });

    const points: Map<string, Array<JSONObject>> = queuedPoints();

    expect(points.get("amazonaws.com/Checkout/Orders/Placed")).toHaveLength(1);
    expect(
      points.get("amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions"),
    ).toHaveLength(1);
    expect(
      chartOf(
        functionFilter(),
        "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
      ),
    ).toEqual({ total: 0, series: 0 });
  });
});

describe("CloudWatch Logs subscriptions", () => {
  test("land as the connection's logs, filed under the function they are the log of", async () => {
    const reply: FirehoseReply = await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [
        cloudWatchLogsRecord(
          cloudWatchLogsDocument({
            logGroup: "/aws/lambda/checkout",
            logStream: "2026/11/04/[$LATEST]0123456789abcdef0123456789abcdef",
            events: LAMBDA_EVENTS,
          }),
        ),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs).toHaveLength(0);
    expect(logJobs).toHaveLength(1);
    expect(logJobs[0]!.projectId).toBe(PROJECT_A.toString());
    expect(logJobs[0]!.productType).toBe(ProductType.Logs);

    const resource: JSONObject = (
      logJobs[0]!.body["resourceLogs"] as Array<JSONObject>
    )[0]!;
    const stored: Record<string, unknown> = TelemetryUtil.getAttributes({
      prefixKeysWithString: "resource",
      items: (resource["resource"] as JSONObject)["attributes"] as JSONArray,
    });

    expect(stored).toEqual({
      "resource.service.name": "Production AWS",
      "resource.cloud.provider": "aws",
      "resource.oneuptime.cloud.connection.id": CONNECTION_A.toString(),
      "resource.cloud.account.id": ACCOUNT_ID,
      // The stream's Region, which a subscription shares with its log group.
      "resource.cloud.region": REGION,
      "resource.aws.log.group.name": "/aws/lambda/checkout",
      [STORED_CLOUD_RESOURCE_ID_ATTRIBUTE]: `arn:aws:lambda:${REGION}:${ACCOUNT_ID}:function:checkout`,
      "resource.cloud.platform": "aws_lambda",
      "resource.faas.name": "checkout",
    });

    const records: Array<JSONObject> = (
      resource["scopeLogs"] as Array<JSONObject>
    )[0]!["logRecords"] as Array<JSONObject>;

    expect(records).toHaveLength(3);
    expect(
      records.map((record: JSONObject) => {
        return [
          record["severityText"],
          (record["body"] as JSONObject)["stringValue"],
        ];
      }),
    ).toEqual([
      ["", LAMBDA_EVENTS[0]!.message],
      ["ERROR", LAMBDA_EVENTS[1]!.message],
      ["WARN", LAMBDA_EVENTS[2]!.message],
    ]);
    expect(records[1]!["timeUnixNano"]).toBe(`${MINUTE_START_MS + 1200}000000`);
    expect(
      TelemetryUtil.getAttributes({
        prefixKeysWithString: "",
        items: records[1]!["attributes"] as JSONArray,
      }),
    ).toEqual({
      "aws.log.stream.name":
        "2026/11/04/[$LATEST]0123456789abcdef0123456789abcdef",
      "aws.log.event.id": LAMBDA_EVENTS[1]!.id,
    });
  });

  test("CloudWatch Logs' test message is taken and stored as nothing", async () => {
    const reply: FirehoseReply = await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [cloudWatchLogsRecord(CONTROL_MESSAGE_DOCUMENT)],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(logJobs).toHaveLength(0);

    await settle();

    // The delivery arrived: the person setting the stream up sees it did.
    expect(
      summaries.get(CONNECTION_A.toString())?.lastDeliveryAt,
    ).toBeDefined();
  });

  test("a group no rule reads lands unfiled, under its account and Region", async () => {
    await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [
        cloudWatchLogsRecord(
          cloudWatchLogsDocument({
            logGroup: "/my-team/payments",
            logStream: "web-1",
            events: [{ id: "1", timestamp: MINUTE_START_MS, message: "hello" }],
          }),
        ),
      ],
    });

    const resource: JSONObject = (
      logJobs[0]!.body["resourceLogs"] as Array<JSONObject>
    )[0]!;

    expect(resourceAttribute(resource, "cloud.account.id")).toBe(ACCOUNT_ID);
    expect(resourceAttribute(resource, "aws.log.group.name")).toBe(
      "/my-team/payments",
    );
    expect(resourceAttribute(resource, "cloud.resource_id")).toBeUndefined();
  });

  test("records Firehose decompressed itself are read the same", async () => {
    await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [
        cloudWatchLogsRecord(
          cloudWatchLogsDocument({
            logGroup: "/aws/rds/instance/orders-db/error",
            logStream: "orders-db",
            events: [
              {
                id: "1",
                timestamp: MINUTE_START_MS,
                message: "ERROR: deadlock detected",
              },
            ],
          }),
          { gzip: false },
        ),
      ],
    });

    const resource: JSONObject = (
      logJobs[0]!.body["resourceLogs"] as Array<JSONObject>
    )[0]!;

    expect(resourceAttribute(resource, "cloud.resource_id")).toBe(
      `arn:aws:rds:${REGION}:${ACCOUNT_ID}:db:orders-db`,
    );
  });

  test("records sent to the metrics endpoint still land as logs", async () => {
    const reply: FirehoseReply = await deliver({
      path: "/aws-firehose/v1/metrics",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [
        cloudWatchLogsRecord(
          cloudWatchLogsDocument({
            logGroup: "/aws/lambda/checkout",
            logStream: "s",
            events: [{ id: "1", timestamp: MINUTE_START_MS, message: "x" }],
          }),
        ),
        openTelemetryRecord([openTelemetryRequest([EC2_CPU])]),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(logJobs).toHaveLength(1);
    expect(metricJobs).toHaveLength(1);
  });
});

// A server of its own, with what runs before the stream router; closed after.
async function withServer(
  before: ExpressRequestHandler,
  run: (otherPort: number) => Promise<void>,
): Promise<void> {
  const app: ExpressApplication = createExpressApp();
  app.use(before);
  app.use(["/telemetry", "/"], AwsFirehoseAPI);

  const other: http.Server = http.createServer(app);
  await new Promise<void>((resolve: () => void) => {
    other.listen(0, "127.0.0.1", resolve);
  });

  try {
    await run((other.address() as AddressInfo).port);
  } finally {
    // A request the endpoint never answered must not hold the run open.
    other.closeAllConnections();
    await new Promise<void>((resolve: () => void) => {
      other.close(() => {
        resolve();
      });
    });
  }
}

describe("the body", () => {
  test("may come without gzip", async () => {
    const reply: FirehoseReply = await deliver({
      gzip: false,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs).toHaveLength(1);
  });

  test("every path the router answers - in any case, with or without a trailing slash - is one StartServer leaves to it raw", async () => {
    const seen: Array<{ path: string; isRaw: boolean }> = [];

    await withServer(
      (req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
        seen.push({ path: req.path, isRaw: isCloudStreamPath(req.path) });
        next();
      },
      async (otherPort: number): Promise<void> => {
        for (const path of [
          "/telemetry/aws-firehose/v1/metrics/",
          "/TELEMETRY/AWS-FIREHOSE/V1/LOGS",
          "/aws-firehose/v1/Metrics/",
          "/aws-firehose/v1/logs",
        ]) {
          const requestId: string = nextRequestId();
          const reply: FirehoseReply = await sendFirehoseDelivery({
            port: otherPort,
            path,
            accessKey: KEY_A,
            requestId,
            sourceArn: METRICS_FIREHOSE_ARN,
            body: firehoseEnvelope({
              requestId,
              records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
            }),
          });

          // The router answered it, so it is the endpoint...
          expectFirehoseAnswer(reply, { status: 200, requestId });
        }
      },
    );

    // ...and none of its paths was handed to a body parser first.
    expect(seen).toHaveLength(4);
    expect(
      seen.filter((entry: { path: string; isRaw: boolean }) => {
        return !entry.isRaw;
      }),
    ).toEqual([]);
  });

  test("a body something read before the endpoint is answered at once, as a failure Firehose sends again - never waited for", async () => {
    await withServer(
      (req: ExpressRequest, _res: ExpressResponse, next: NextFunction) => {
        // A body parser that read the stream to its end.
        req.on("data", () => {
          // Read and let go.
        });
        req.on("end", () => {
          next();
        });
      },
      async (otherPort: number): Promise<void> => {
        const requestId: string = nextRequestId();
        let timer: ReturnType<typeof setTimeout> | undefined = undefined;

        try {
          // An endpoint that waited for the body would never answer: fail at 5 seconds.
          const reply: FirehoseReply = await Promise.race([
            sendFirehoseDelivery({
              port: otherPort,
              path: "/telemetry/aws-firehose/v1/metrics",
              accessKey: KEY_A,
              requestId,
              sourceArn: METRICS_FIREHOSE_ARN,
              gzip: false,
              body: firehoseEnvelope({
                requestId,
                records: [
                  openTelemetryRecord([openTelemetryRequest([EC2_CPU])]),
                ],
              }),
            }),
            new Promise<FirehoseReply>(
              (_resolve: unknown, reject: (error: Error) => void) => {
                timer = setTimeout(() => {
                  reject(
                    new Error(
                      "No answer within 5 seconds: the endpoint waited for a body that was already read.",
                    ),
                  );
                }, 5_000);
              },
            ),
          ]);

          expectFirehoseAnswer(reply, {
            status: 500,
            requestId,
            errorMessage:
              "OneUptime could not take this delivery. Firehose sends it again.",
          });
        } finally {
          clearTimeout(timer);
        }
      },
    );

    expect(metricJobs).toHaveLength(0);
  });

  test("declared larger than OneUptime takes is 413 - which Firehose does not send again - before it is read", async () => {
    const requestId: string = nextRequestId();
    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      sourceArn: METRICS_FIREHOSE_ARN,
      gzip: false,
      body: Buffer.alloc(CLOUD_STREAM_MAX_REQUEST_BYTES + 1, 0x20),
    });

    expectFirehoseAnswer(reply, {
      status: 413,
      requestId,
      errorMessage: STREAM_TOO_LARGE_MESSAGE,
    });
    expect(metricJobs).toHaveLength(0);

    await settle();

    expect(summaries.get(CONNECTION_A.toString())?.lastRefusal?.reason).toBe(
      CloudStreamRefusalReason.TooLarge,
    );
  });

  test("declared larger than OneUptime takes is answered 413 before a byte of its body is sent", async () => {
    const requestId: string = nextRequestId();
    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      sourceArn: METRICS_FIREHOSE_ARN,
      gzip: false,
      body: Buffer.alloc(0),
      declaredLength: CLOUD_STREAM_MAX_REQUEST_BYTES + 1,
    });

    expectFirehoseAnswer(reply, {
      status: 413,
      requestId,
      errorMessage: STREAM_TOO_LARGE_MESSAGE,
    });
    expect(metricJobs).toHaveLength(0);
  });

  test("sent without a length, it is let go of once it grows past what OneUptime takes: 413", async () => {
    const requestId: string = nextRequestId();
    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      sourceArn: METRICS_FIREHOSE_ARN,
      gzip: false,
      chunked: true,
      body: Buffer.alloc(CLOUD_STREAM_MAX_REQUEST_BYTES + 64 * 1024, 0x20),
    });

    expectFirehoseAnswer(reply, {
      status: 413,
      requestId,
      errorMessage: STREAM_TOO_LARGE_MESSAGE,
    });
    expect(metricJobs).toHaveLength(0);
  });

  test("sent without a length and within what OneUptime takes, it is taken", async () => {
    const reply: FirehoseReply = await deliver({
      path: "/telemetry/aws-firehose/v1/metrics",
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
      chunked: true,
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs).toHaveLength(1);
  });

  test("that decompresses to more than OneUptime takes is 413 too: a gzip bomb is stopped", async () => {
    const requestId: string = nextRequestId();
    const bomb: Buffer = zlib.gzipSync(Buffer.alloc(40 * 1024 * 1024, 0x20));

    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      sourceArn: METRICS_FIREHOSE_ARN,
      gzip: false,
      headers: { "Content-Encoding": "gzip" },
      body: bomb,
    });

    expectFirehoseAnswer(reply, { status: 413, requestId });
    expect(metricJobs).toHaveLength(0);
  });

  test("a record whose gzip decompresses to more than a record may is 413", async () => {
    const reply: FirehoseReply = await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      records: [zlib.gzipSync(Buffer.alloc(9 * 1024 * 1024, 0x7b))],
    });

    expect(reply.status).toBe(413);
    expect(logJobs).toHaveLength(0);
  });

  test("that is not a Firehose delivery is 400, and why", async () => {
    const requestId: string = nextRequestId();
    const notJson: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      body: Buffer.from("hello", "utf8"),
    });

    expectFirehoseAnswer(notJson, { status: 400, requestId });
    expect(notJson.body["errorMessage"]).toContain("not JSON");

    const noRecords: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId: nextRequestId(),
      body: { requestId: "x", records: "nope" },
    });

    expect(noRecords.status).toBe(400);
    expect(metricJobs).toHaveLength(0);
  });

  test("in a coding Firehose never sends is 400", async () => {
    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId: nextRequestId(),
      gzip: false,
      headers: { "Content-Encoding": "br" },
      body: firehoseEnvelope({ requestId: "r", records: [] }),
    });

    expect(reply.status).toBe(400);
  });

  test("records that are none of CloudWatch's formats are left out, and the rest taken", async () => {
    const reply: FirehoseReply = await deliver({
      records: [
        Buffer.from("not a record", "utf8"),
        Buffer.from([0xff, 0xfe, 0x00, 0x01]),
        openTelemetryRecord([openTelemetryRequest([EC2_CPU])]),
      ],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs).toHaveLength(1);
  });

  test("the request id comes from the body when the header has none", async () => {
    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId: "",
      body: firehoseEnvelope({
        requestId: "body-request-id",
        records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
      }),
    });

    expectFirehoseAnswer(reply, { status: 200, requestId: "body-request-id" });
  });
});

describe("who a delivery is from", () => {
  test("a wrong key is 401 - which Firehose sends again until its retry time is up - and nothing is queued", async () => {
    const requestId: string = nextRequestId();
    const reply: FirehoseReply = await deliver({
      requestId,
      key: keyOf(CONNECTION_A, "ff"),
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 401, requestId });
    expect(reply.body["errorMessage"]).toContain(
      "not the connection's stream key",
    );
    expect(metricJobs).toHaveLength(0);

    await settle();

    // The key named connection A: its summary says why.
    expect(summaries.get(CONNECTION_A.toString())?.lastRefusal?.reason).toBe(
      CloudStreamRefusalReason.WrongKey,
    );
  });

  test("no key, or a key of no connection, is refused alike, and noted nowhere", async () => {
    const noKey: FirehoseReply = await deliver({
      key: undefined,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    const nobody: FirehoseReply = await deliver({
      key: keyOf(new ObjectID("99999999-9999-4999-8999-999999999999"), "c3"),
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(noKey.status).toBe(401);
    expect(nobody.status).toBe(401);
    expect(noKey.body["errorMessage"]).toBe(nobody.body["errorMessage"]);

    await settle();

    expect(summaries.size).toBe(0);
  });

  test("each project's key writes into that project only, whatever account its records name", async () => {
    await deliver({
      key: KEY_A,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    await deliver({
      key: KEY_B,
      records: [
        openTelemetryRecord([
          openTelemetryRequest([EC2_CPU], { accountId: "999999999999" }),
        ]),
      ],
    });

    expect(
      metricJobs.map((job: { projectId: string }) => {
        return job.projectId;
      }),
    ).toEqual([PROJECT_A.toString(), PROJECT_B.toString()]);

    const resourceB: JSONObject = (
      metricJobs[1]!.body["resourceMetrics"] as Array<JSONObject>
    )[0]!;

    expect(resourceAttribute(resourceB, "service.name")).toBe("Staging AWS");
    expect(resourceAttribute(resourceB, "oneuptime.cloud.connection.id")).toBe(
      CONNECTION_B.toString(),
    );
  });

  test("a service.name or a connection id a record carries is replaced by the key's", async () => {
    const forged: JSONObject = openTelemetryRequest([EC2_CPU]);
    const resource: JSONObject = (
      forged["resourceMetrics"] as Array<JSONObject>
    )[0]!;
    (
      (resource["resource"] as JSONObject)["attributes"] as Array<JSONObject>
    ).push(
      { key: "service.name", value: { stringValue: "someone else" } },
      {
        key: "oneuptime.cloud.connection.id",
        value: { stringValue: CONNECTION_B.toString() },
      },
    );

    await deliver({ key: KEY_A, records: [openTelemetryRecord([forged])] });

    const stamped: JSONObject = (
      metricJobs[0]!.body["resourceMetrics"] as Array<JSONObject>
    )[0]!;
    const keys: Array<string> = (
      (stamped["resource"] as JSONObject)["attributes"] as Array<JSONObject>
    ).map((attribute: JSONObject) => {
      return attribute["key"] as string;
    });

    expect(resourceAttribute(stamped, "service.name")).toBe("Production AWS");
    expect(resourceAttribute(stamped, "oneuptime.cloud.connection.id")).toBe(
      CONNECTION_A.toString(),
    );
    expect(
      keys.filter((key: string) => {
        return (
          key === "service.name" || key === "oneuptime.cloud.connection.id"
        );
      }),
    ).toHaveLength(2);
  });

  test("a connection that is turned off is 403", async () => {
    rows.set(
      CONNECTION_A.toString(),
      connectionRow({
        id: CONNECTION_A,
        projectId: PROJECT_A,
        key: KEY_A,
        serviceName: "Production AWS",
        isEnabled: false,
      }),
    );

    const reply: FirehoseReply = await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(reply.status).toBe(403);
    expect(metricJobs).toHaveLength(0);
  });
});

describe("refused deliveries cost nothing and say nothing", () => {
  // A connection nobody made, new on every call.
  let inventedSoFar: number = 0;

  function inventedKey(): string {
    inventedSoFar++;

    return keyOf(
      new ObjectID(
        `99999999-9999-4999-8999-${inventedSoFar.toString(16).padStart(12, "0")}`,
      ),
      "c3",
    );
  }

  test("a hundred deliveries naming connections nobody made: each refused alike, not one connection read, nothing noted", async () => {
    const replies: Array<FirehoseReply> = [];

    for (let index: number = 0; index < 100; index++) {
      replies.push(
        await deliver({
          key: inventedKey(),
          records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
        }),
      );
    }

    for (const reply of replies) {
      expectFirehoseAnswer(reply, { status: 401 });
      expect(reply.body["errorMessage"]).toBe(replies[0]!.body["errorMessage"]);
    }

    await settle();

    // One read of the connections that hold a key, and none of a connection.
    expect(keyedReads).toBe(1);
    expect(connectionReads).toBe(0);
    expect(summaries.size).toBe(0);
    expect(metricJobs).toHaveLength(0);

    // The streams of a real key are taken as before, into the key's project.
    const reply: FirehoseReply = await deliver({
      key: KEY_A,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs).toHaveLength(1);
    expect(metricJobs[0]!.projectId).toBe(PROJECT_A.toString());
  });

  test("a wrong key on a connection that streams nothing - never set up, or stopped - is refused, and noted nowhere", async () => {
    rows.get(CONNECTION_A.toString())!.streamKeyHashes =
      undefined as unknown as JSONObject;

    const reply: FirehoseReply = await deliver({
      key: keyOf(CONNECTION_A, "ff"),
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 401 });

    await settle();

    expect(summaries.size).toBe(0);
    expect(connectionReads).toBe(0);
  });

  test("a wrong key on a connection that holds a key is noted on it, so the person setting the stream up sees why", async () => {
    const reply: FirehoseReply = await deliver({
      key: keyOf(CONNECTION_A, "ff"),
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 401 });

    await settle();

    expect(summaries.get(CONNECTION_A.toString())?.lastRefusal?.reason).toBe(
      CloudStreamRefusalReason.WrongKey,
    );
    // The other project's connection hears nothing of it.
    expect(summaries.has(CONNECTION_B.toString())).toBe(false);
  });

  test("Stop streaming: the stacks' next delivery is refused at once, without a read, and noted nowhere", async () => {
    expectFirehoseAnswer(
      await deliver({
        key: KEY_A,
        records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
      }),
      { status: 200 },
    );
    expect(connectionReads).toBe(1);

    jest
      .spyOn(CloudConnectionService, "updateColumnsByIdWithoutHooks")
      .mockImplementation((async () => {
        rows.get(CONNECTION_A.toString())!.streamKeyHashes =
          undefined as unknown as JSONObject;
      }) as never);
    await CloudConnectionService.stopStreaming(CONNECTION_A);
    await settle();
    summaries.clear();

    const reply: FirehoseReply = await deliver({
      key: KEY_A,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, { status: 401 });

    await settle();

    expect(connectionReads).toBe(1);
    expect(summaries.size).toBe(0);
    expect(metricJobs).toHaveLength(1);
  });

  test("the project is the key's alone, among refused deliveries too: B's key keeps writing into B", async () => {
    for (let index: number = 0; index < 20; index++) {
      await deliver({
        key: inventedKey(),
        records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
      });
    }

    await deliver({
      key: KEY_B,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(
      metricJobs.map((job: { projectId: string }) => {
        return job.projectId;
      }),
    ).toEqual([PROJECT_B.toString()]);
  });
});

describe("what makes Firehose send a batch again", () => {
  test("a queue that cannot take the batch is 503; sent again, it is taken", async () => {
    const requestId: string = nextRequestId();
    queueFails = true;

    const first: FirehoseReply = await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(first, {
      status: 503,
      requestId,
      errorMessage: STREAM_QUEUE_UNAVAILABLE_MESSAGE,
    });
    expect(first.headers["retry-after"]).toBe("5");
    expect(metricJobs).toHaveLength(0);

    queueFails = false;

    const again: FirehoseReply = await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(again, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);
  });

  test("a batch sent again after it was taken is answered 200 and not queued twice", async () => {
    const requestId: string = nextRequestId();

    await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    const again: FirehoseReply = await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(again, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);

    // Another connection's batch of the same id is its own.
    await deliver({
      requestId,
      key: KEY_B,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(metricJobs).toHaveLength(2);
  });

  test("more deliveries a minute than a connection may make is 429, with when to come back", async () => {
    rateDecision = TelemetryIngestionKeyLimitOutcome.RateLimited;
    const requestId: string = nextRequestId();

    const reply: FirehoseReply = await deliver({
      requestId,
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expectFirehoseAnswer(reply, {
      status: 429,
      requestId,
      errorMessage: STREAM_THROTTLED_MESSAGE,
    });
    expect(reply.headers["retry-after"]).toBe("17");
    expect(metricJobs).toHaveLength(0);

    await settle();

    expect(summaries.get(CONNECTION_A.toString())?.lastRefusal?.reason).toBe(
      CloudStreamRefusalReason.Throttled,
    );
  });

  test("the rate is counted per connection, never per project or per caller", async () => {
    await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });

    expect(TelemetryIngestionKeyRateLimiter.consume).toHaveBeenCalledWith({
      ingestionKeyId: CONNECTION_A,
      limitPerMinute: 600,
    });
  });
});

describe("a big delivery", () => {
  test("is queued in jobs of at most 10,000 datapoints, whole resources each", async () => {
    const records: Array<Buffer> = [];

    for (let record: number = 0; record < 12; record++) {
      const metrics: Array<JSONObject> = [];

      for (let index: number = 0; index < 1000; index++) {
        metrics.push(
          openTelemetryMetric({
            namespace: "AWS/EC2",
            metricName: "CPUUtilization",
            dimensions: { InstanceId: `i-${record}-${index}` },
            count: 1,
            sum: index,
            min: index,
            max: index,
          }),
        );
      }

      records.push(openTelemetryRecord([openTelemetryRequest(metrics)]));
    }

    const reply: FirehoseReply = await deliver({ records });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(metricJobs.length).toBe(2);

    let total: number = 0;

    for (const job of metricJobs) {
      let points: number = 0;

      for (const resource of job.body["resourceMetrics"] as Array<JSONObject>) {
        for (const scope of resource["scopeMetrics"] as Array<JSONObject>) {
          points += (scope["metrics"] as Array<JSONObject>).length;
        }
      }

      expect(points).toBeLessThanOrEqual(MAX_DATAPOINTS_PER_JOB);
      total += points;
    }

    expect(total).toBe(12_000);
  });
});

describe("what a delivery queues (#12283)", () => {
  test("metric streams, in OpenTelemetry 1.0 and in JSON, and log subscriptions are OTLP JSON it built, stored without the binary replacer", async () => {
    await deliver({
      records: [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])],
    });
    await deliver({
      records: [
        jsonMetricRecord([
          // Not a key metric: the stream's summary, its percentiles too.
          jsonMetricUpdate({
            namespace: "AWS/EC2",
            metricName: "MetadataNoToken",
            dimensions: { InstanceId: "i-0abc123def" },
            unit: "Count",
            value: { max: 80, min: 76, sum: 390, count: 5, p99: 79.5 },
          }),
        ]),
      ],
    });
    await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: [
        cloudWatchLogsRecord(
          cloudWatchLogsDocument({
            logGroup: "/aws/lambda/checkout",
            logStream: "2026/11/04/[$LATEST]0123456789abcdef0123456789abcdef",
            events: LAMBDA_EVENTS,
          }),
        ),
      ],
    });

    expect(metricJobs).toHaveLength(2);
    expect(logJobs).toHaveLength(1);
    expect(queuedJobs).toHaveLength(3);

    for (const job of queuedJobs) {
      expectQueuedAsPlainJson(job);
    }
  });
});

describe("while OneUptime catches up on a project (#12291)", () => {
  // The signals refused for each project, as TelemetryIngestShedding decides them.
  let refused: Map<string, Set<string>>;

  const refusalOf: (signal: string) => TelemetryIngestionBudgetRefusal = (
    signal: string,
  ): TelemetryIngestionBudgetRefusal => {
    return {
      kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      scope: TelemetryIngestionBudgetScope.Project,
      signal: signal as TelemetryIngestionBudgetRefusal["signal"],
      message: `OneUptime has not yet stored the ${signal} this project already sent. Retry in 30 seconds.`,
      retryAfterSeconds: 30,
      resetsAt: new Date("2026-12-03T10:00:30Z"),
    };
  };

  const refuse: (projectId: ObjectID, signals: Array<string>) => void = (
    projectId: ObjectID,
    signals: Array<string>,
  ): void => {
    refused.set(projectId.toString(), new Set(signals));
  };

  // What was asked of TelemetryIngestShedding, in order.
  const asked: () => Array<{ projectId: string; signal: unknown }> = (): Array<{
    projectId: string;
    signal: unknown;
  }> => {
    return (TelemetryIngestShedding.getRefusal as jest.Mock).mock.calls.map(
      (call: Array<unknown>): { projectId: string; signal: unknown } => {
        const question: { projectId: ObjectID; signal: unknown } = call[0] as {
          projectId: ObjectID;
          signal: unknown;
        };
        return {
          projectId: question.projectId.toString(),
          signal: question.signal,
        };
      },
    );
  };

  const metricRecords: () => Array<Buffer> = (): Array<Buffer> => {
    return [openTelemetryRecord([openTelemetryRequest([EC2_CPU])])];
  };

  const logRecords: () => Array<Buffer> = (): Array<Buffer> => {
    return [
      cloudWatchLogsRecord(
        cloudWatchLogsDocument({
          logGroup: "/aws/lambda/checkout",
          logStream: "2026/11/04/[$LATEST]0123456789abcdef0123456789abcdef",
          events: LAMBDA_EVENTS,
        }),
      ),
    ];
  };

  beforeEach(() => {
    refused = new Map();

    jest
      .spyOn(TelemetryIngestShedding, "getRefusal")
      .mockImplementation(((question: {
        projectId: ObjectID;
        signal: string;
      }): TelemetryIngestionBudgetRefusal | null => {
        return refused.get(question.projectId.toString())?.has(question.signal)
          ? refusalOf(question.signal)
          : null;
      }) as never);
    jest.spyOn(logger, "warn").mockImplementation((): void => {});
  });

  test("a metric stream's delivery is told 429, with when to come back, before its body comes", async () => {
    refuse(PROJECT_A, [ProductType.Metrics]);
    const requestId: string = nextRequestId();

    const reply: FirehoseReply = await sendFirehoseDelivery({
      port,
      path: "/telemetry/aws-firehose/v1/metrics",
      accessKey: KEY_A,
      requestId,
      sourceArn: METRICS_FIREHOSE_ARN,
      body: firehoseEnvelope({ requestId, records: metricRecords() }),
      // The body is held back: answered without it, or not at all.
      declaredLength: 64 * 1024,
    });

    expectFirehoseAnswer(reply, {
      status: 429,
      requestId,
      errorMessage: refusalOf(ProductType.Metrics).message,
    });
    expect(reply.headers["retry-after"]).toBe("30");
    expect(metricJobs).toHaveLength(0);

    // Asked about the key's project, and the signal of the path it came to.
    expect(asked()).toEqual([
      { projectId: PROJECT_A.toString(), signal: ProductType.Metrics },
    ]);

    // Logged once where it is decided, not once a delivery.
    expect(logger.warn).not.toHaveBeenCalled();

    // OneUptime catching up is not the connection's doing: no refusal noted on it.
    await settle();
    expect(summaries.get(CONNECTION_A.toString())?.lastRefusal).toBeUndefined();
  });

  test("log subscriptions' deliveries are asked about logs; a metric stream's go on", async () => {
    refuse(PROJECT_A, [ProductType.Logs]);

    const logs: FirehoseReply = await deliver({
      path: "/telemetry/aws-firehose/v1/logs",
      sourceArn: LOGS_FIREHOSE_ARN,
      records: logRecords(),
    });

    expectFirehoseAnswer(logs, {
      status: 429,
      errorMessage: refusalOf(ProductType.Logs).message,
    });
    expect(logs.headers["retry-after"]).toBe("30");
    expect(logJobs).toHaveLength(0);

    const metrics: FirehoseReply = await deliver({ records: metricRecords() });

    expectFirehoseAnswer(metrics, { status: 200 });
    expect(metricJobs).toHaveLength(1);

    /*
     * The logs delivery, at the door; the metrics one at the door, then
     * for what it held, before it was queued.
     */
    expect(
      asked().map((question: { signal: unknown }): unknown => {
        return question.signal;
      }),
    ).toEqual([ProductType.Logs, ProductType.Metrics, ProductType.Metrics]);
  });

  test("another project's deliveries are taken meanwhile", async () => {
    refuse(PROJECT_A, [ProductType.Metrics, ProductType.Logs]);

    const reply: FirehoseReply = await deliver({
      key: KEY_B,
      records: metricRecords(),
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(
      metricJobs.map((job: { projectId: string }) => {
        return job.projectId;
      }),
    ).toEqual([PROJECT_B.toString()]);
  });

  test("a delivery holding records of a refused signal is refused whole, before any is queued; sent again once caught up, it is taken once", async () => {
    refuse(PROJECT_A, [ProductType.Logs]);
    const requestId: string = nextRequestId();
    // Records are read for what they are, whatever the path: a metric and a log.
    const records: Array<Buffer> = [...metricRecords(), ...logRecords()];

    const first: FirehoseReply = await deliver({ requestId, records });

    expectFirehoseAnswer(first, {
      status: 429,
      requestId,
      errorMessage: refusalOf(ProductType.Logs).message,
    });
    expect(first.headers["retry-after"]).toBe("30");
    expect(metricJobs).toHaveLength(0);
    expect(logJobs).toHaveLength(0);
    expect(logger.warn).not.toHaveBeenCalled();

    refused.clear();

    const again: FirehoseReply = await deliver({ requestId, records });

    expectFirehoseAnswer(again, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);
    expect(logJobs).toHaveLength(1);

    // Taken: sent once more, it is not queued again.
    const once: FirehoseReply = await deliver({ requestId, records });

    expectFirehoseAnswer(once, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);
    expect(logJobs).toHaveLength(1);
  });

  test("a delivery taken before and sent again while its project is refused is still answered 200, and not queued again", async () => {
    const requestId: string = nextRequestId();

    expectFirehoseAnswer(
      await deliver({ requestId, records: metricRecords() }),
      { status: 200, requestId },
    );
    expect(metricJobs).toHaveLength(1);

    refuse(PROJECT_A, [ProductType.Metrics]);

    const again: FirehoseReply = await deliver({
      requestId,
      records: metricRecords(),
    });

    expectFirehoseAnswer(again, { status: 200, requestId });
    expect(metricJobs).toHaveLength(1);
  });

  test("its jobs are marked as asked about, so the queue does not ask again", async () => {
    const reply: FirehoseReply = await deliver({
      records: [...metricRecords(), ...logRecords()],
    });

    expectFirehoseAnswer(reply, { status: 200 });
    expect(queuedJobs).toHaveLength(2);

    for (const job of queuedJobs) {
      expect((job as JSONObject)["telemetryIngestShedDecided"]).toBe(true);
    }
  });

  test("a queue that cannot take it is still 503 with QueueUnavailable Retry-After", async () => {
    queueFails = true;

    const reply: FirehoseReply = await deliver({ records: metricRecords() });

    expectFirehoseAnswer(reply, {
      status: 503,
      errorMessage: STREAM_QUEUE_UNAVAILABLE_MESSAGE,
    });
    expect(reply.headers["retry-after"]).toBe("5");
    expect(logger.warn).toHaveBeenCalled();
  });
});
