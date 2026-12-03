/*
 * A FLEET'S PUBLISHES, A JOB EACH 20 MS, ON A REAL VALKEY (#12280).
 *
 * A thousand devices of one project publish ten readings a second each -
 * ten thousand publishes a second - through the hooks startMqttServer
 * installs on the broker, into the real metrics queue (BullMQ) and body
 * store on Valkey. Each publish was its own job: ten thousand of them.
 * Now the project's publishes of a moment share one, so the queue holds
 * about one job each 20 ms (MQTT_BATCH_MAX_WAIT_MS), and every publish is
 * in one of them, exactly as its own job held it: every resourceMetrics
 * entry, none lost, none twice. Every publish is answered once its job is
 * queued.
 *
 * It needs Valkey: CI's test-setup.sh starts one and `npm test` exports its
 * settings from config.env. Locally, a disposable one:
 *
 *   docker run -d --rm -p 16279:6379 valkey/valkey:9.1-alpine
 *   VALKEY_HOST=localhost VALKEY_PORT=16279 \
 *     npx jest Tests/Telemetry/MqttBatchingValkey.test.ts
 *
 * The queue has a name of its own, removed afterwards, and so are the
 * bodies this suite stores.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  type QueueModule = {
    default: unknown;
    QueueName: Record<string, string>;
  };

  const actual: QueueModule = jest.requireActual(
    "Common/Server/Infrastructure/Queue",
  ) as QueueModule;

  const suffix: string = `${process.pid}-${Date.now()}`;

  for (const name of [
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
  ]) {
    actual.QueueName[name] = `MqttBatching${name}Test-${suffix}`;
  }

  return {
    __esModule: true,
    default: actual.default,
    QueueName: actual.QueueName,
  };
});

jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestShedding", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestShedding",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      getRefusal: (): null => {
        return null;
      },
    },
  };
});

// No project here has an ingestion budget (that reads Postgres).
jest.mock("Common/Server/Utils/Telemetry/TelemetryIngestionBudget", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Telemetry/TelemetryIngestionBudget",
  ) as Record<string, unknown>;

  return {
    __esModule: true,
    ...actual,
    default: {
      admit: async (): Promise<{ refusal: null; charge: null }> => {
        return { refusal: null, charge: null };
      },
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn(),
  };
});

jest.mock("Common/Server/Services/TelemetryIngestionKeyService", () => {
  return {
    __esModule: true,
    default: {
      getPolicyFromSecretKey: jest.fn(),
      getCurrentPolicyById: jest.fn(),
      markUsed: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/PayAsYouGoBillingService", () => {
  return {
    __esModule: true,
    default: { requirePayAsYouGo: jest.fn() },
  };
});

jest.mock("Common/Server/Services/IoTDeviceCredentialService", () => {
  return {
    __esModule: true,
    default: { getCredentialContext: jest.fn(), markConnected: jest.fn() },
  };
});

jest.mock("../../FeatureSet/Telemetry/Config", () => {
  return {
    __esModule: true,
    ...(jest.requireActual("../../FeatureSet/Telemetry/Config") as Record<
      string,
      unknown
    >),
    MQTT_INGEST_ENABLED: true,
    MQTT_INGEST_PORT: 1883,
    MQTT_WEBSOCKET_PATH: "/mqtt",
    MQTT_BATCH_MAX_WAIT_MS: 20,
    MQTT_BATCH_MAX_PENDING_MIB: 64,
  };
});

// The hooks the production code installs land on this bare object.
jest.mock("aedes", () => {
  const broker: Record<string, unknown> = { on: jest.fn() };
  return {
    __esModule: true,
    Aedes: {
      createBroker: async (): Promise<Record<string, unknown>> => {
        return broker;
      },
    },
    __broker: broker,
  };
});

jest.mock("net", () => {
  return {
    ...(jest.requireActual("net") as Record<string, unknown>),
    createServer: (): Record<string, unknown> => {
      return { on: jest.fn(), listen: jest.fn() };
    },
  };
});

import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import type { AuthenticateError, Client, PublishPacket } from "aedes";
import { performance } from "perf_hooks";
import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import Redis from "Common/Server/Infrastructure/Redis";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import IoTDeviceCredentialService from "Common/Server/Services/IoTDeviceCredentialService";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import { startMqttServer } from "../../FeatureSet/Telemetry/MqttServer";
import { BODY_STORE_COMPRESS_MIN_BYTES } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import MqttMetricsBatcher from "../../FeatureSet/Telemetry/Utils/MqttMetricsBatcher";
import {
  MqttPublishParseResult,
  buildOtlpMetricsBody,
  parseMqttPublish,
} from "../../FeatureSet/Telemetry/Utils/MqttTelemetryMapper";
import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import zlib from "zlib";

type BullQueue = ReturnType<typeof Queue.getQueue>;
type BullJob = Awaited<ReturnType<BullQueue["getJob"]>>;

type MockFn = jest.Mock;

interface TestBroker {
  authenticate: (
    client: Client,
    username: string | undefined,
    password: Buffer | undefined,
    done: (error: AuthenticateError | null, success: boolean | null) => void,
  ) => void;
  authorizePublish: (
    client: Client | null,
    packet: PublishPacket,
    callback: (error?: Error | null) => void,
  ) => void;
}

interface TestClient {
  id: string;
  closed: boolean;
  close: MockFn;
}

const PROJECT_ID: ObjectID = ObjectID.generate();
const DEVICES: number = 1_000;
const READINGS_EACH: number = 10;
const READ_AT_MS: number = 1_764_000_000_000;

let queue: BullQueue;
let broker: TestBroker;
const clients: Array<TestClient> = [];
const policiesById: Map<string, TelemetryIngestionKeyPolicy> = new Map();

jest.setTimeout(180_000);

function topicOf(device: number): string {
  return `oneuptime/plant-${device % 7}/sensor-${device}/telemetry`;
}

function payloadOf(index: number): string {
  return JSON.stringify({
    metrics: { temperature: 20 + (index % 100) / 10, pressure: 1000 + index },
    attributes: { line: `line-${index % 3}` },
    timestamp: READ_AT_MS + index,
  });
}

// The resourceMetrics entry the publish's own job held, as JSON.
function ownJobEntry(topic: string, payload: string): string {
  const parsed: MqttPublishParseResult = parseMqttPublish({
    topic: topic,
    payload: Buffer.from(payload, "utf8"),
    nowMs: READ_AT_MS,
  });

  return JSON.stringify(
    (
      buildOtlpMetricsBody(parsed.payload!)[
        "resourceMetrics"
      ] as Array<JSONObject>
    )[0],
  );
}

function publish(
  client: TestClient,
  topic: string,
  payload: string,
): Promise<Error | null | undefined> {
  return new Promise<Error | null | undefined>(
    (resolve: (error: Error | null | undefined) => void): void => {
      broker.authorizePublish(
        client as unknown as Client,
        {
          cmd: "publish",
          qos: 1,
          dup: false,
          retain: false,
          messageId: 1,
          topic: topic,
          payload: Buffer.from(payload, "utf8"),
        } as PublishPacket,
        resolve,
      );
    },
  );
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

beforeAll(async () => {
  await Redis.connect();
  queue = Queue.getQueue(QueueName.Telemetry);
  await queue.waitUntilReady();
  await queue.obliterate({ force: true });

  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  (
    PayAsYouGoBillingService.requirePayAsYouGo as unknown as MockFn
  ).mockResolvedValue(undefined);
  (
    IoTDeviceCredentialService.getCredentialContext as unknown as MockFn
  ).mockResolvedValue(null);
  (
    TelemetryIngestionKeyService.markUsed as unknown as MockFn
  ).mockResolvedValue(undefined);
  (
    TelemetryIngestionKeyService.getCurrentPolicyById as unknown as MockFn
  ).mockImplementation(
    async (data: {
      ingestionKeyId: ObjectID;
    }): Promise<TelemetryIngestionKeyPolicy | null> => {
      return policiesById.get(data.ingestionKeyId.toString()) || null;
    },
  );

  MqttMetricsBatcher.reset();
  await startMqttServer();
  broker = (jest.requireMock("aedes") as { __broker: TestBroker }).__broker;

  // A thousand gateways of one project, over ten keys of it.
  const policies: Array<TelemetryIngestionKeyPolicy> = Array.from(
    { length: 10 },
    (): TelemetryIngestionKeyPolicy => {
      const policy: TelemetryIngestionKeyPolicy = {
        ingestionKeyId: ObjectID.generate(),
        projectId: PROJECT_ID,
        keyType: TelemetryIngestionKeyType.Server,
        allowedOrigins: [],
        pinnedServiceName: null,
        isEnabled: true,
        expiresAt: null,
        requestsPerMinuteLimit: null,
        ingestionBudgets: null,
      } as TelemetryIngestionKeyPolicy;

      policiesById.set(policy.ingestionKeyId.toString(), policy);

      return policy;
    },
  );

  const hooks: TestBroker = broker;

  for (let device: number = 0; device < DEVICES; device++) {
    const client: TestClient = {
      id: `gateway-${device}`,
      closed: false,
      close: jest.fn(),
    };

    (
      TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn
    ).mockResolvedValueOnce(policies[device % policies.length]);

    const success: boolean | null = await new Promise<boolean | null>(
      (resolve: (success: boolean | null) => void): void => {
        hooks.authenticate(
          client as unknown as Client,
          undefined,
          Buffer.from(ObjectID.generate().toString(), "utf8"),
          (_error: AuthenticateError | null, isSuccess: boolean | null) => {
            resolve(isSuccess);
          },
        );
      },
    );

    expect(success).toBe(true);
    clients.push(client);
  }
});

afterAll(async () => {
  await MqttMetricsBatcher.flushAll();

  if (queue) {
    const jobs: Array<NonNullable<BullJob>> = (await queue.getJobs([
      "waiting",
    ])) as Array<NonNullable<BullJob>>;

    for (const job of jobs) {
      const bodyKey: string | undefined = (job.data as { bodyKey?: string })
        .bodyKey;

      if (bodyKey) {
        await TelemetryBodyStore.deleteBody(bodyKey);
      }
    }

    await queue.obliterate({ force: true });
    await queue.close();
  }

  jest.restoreAllMocks();
  await Redis.disconnect();
});

describe("ten thousand publishes a second, from a thousand devices of one project", () => {
  test("are a job each 20 ms, not one each, holding every publish exactly once", async () => {
    const answers: Array<Promise<Error | null | undefined>> = [];
    const expected: Array<string> = [];
    const total: number = DEVICES * READINGS_EACH;

    const startedAt: number = performance.now();

    // Ten a millisecond, each device every 100 ms, however late a timer is.
    let next: number = 0;

    while (next < total) {
      const due: number = Math.min(
        total,
        Math.floor((performance.now() - startedAt) * 10) + 10,
      );

      for (; next < due; next++) {
        const device: number = next % DEVICES;
        const payload: string = payloadOf(next);

        expected.push(ownJobEntry(topicOf(device), payload));
        answers.push(publish(clients[device]!, topicOf(device), payload));
      }

      await sleep(1);
    }

    const results: Array<Error | null | undefined> = await Promise.all(answers);
    const elapsedMs: number = performance.now() - startedAt;

    // Every publish acknowledged.
    expect(
      results.filter((result: Error | null | undefined) => {
        return result !== null;
      }),
    ).toEqual([]);

    const jobs: Array<NonNullable<BullJob>> = (await queue.getJobs([
      "waiting",
    ])) as Array<NonNullable<BullJob>>;

    // Every publish's entry, in exactly one job, as its own job held it.
    const entries: Array<string> = [];

    for (const job of jobs) {
      const data: {
        type: string;
        bodyKey: string;
        bodyFormat: string;
        bodyEncoding: string;
        productType: string;
      } = job.data as {
        type: string;
        bodyKey: string;
        bodyFormat: string;
        bodyEncoding: string;
        productType: string;
      };

      expect(data.type).toBe("metrics");
      expect(data.bodyFormat).toBe("json");
      expect(job.id!.startsWith(`metrics-${PROJECT_ID.toString()}-`)).toBe(
        true,
      );

      const stored: Buffer | null = await TelemetryBodyStore.readBody(
        data.bodyKey,
      );
      const body: Buffer =
        data.bodyEncoding === "zstd"
          ? zlib.zstdDecompressSync(stored! as unknown as Uint8Array)
          : stored!;

      // zstd-coded for the store once the batch's JSON is 64 KiB (#12285).
      expect(data.bodyEncoding).toBe(
        body.length >= BODY_STORE_COMPRESS_MIN_BYTES ? "zstd" : "none",
      );

      for (const entry of (
        JSON.parse(body.toString("utf8")) as {
          resourceMetrics: Array<JSONObject>;
        }
      ).resourceMetrics) {
        entries.push(JSON.stringify(entry));
      }
    }

    expect(entries.length).toBe(total);
    expect(entries.sort()).toEqual(expected.sort());

    const jobsPerSecond: number = jobs.length / (elapsedMs / 1000);

    process.stderr.write(
      `MQTT batching: ${total} publishes in ${Math.round(elapsedMs)} ms (${Math.round(
        total / (elapsedMs / 1000),
      )}/s) were ${jobs.length} jobs (${jobsPerSecond.toFixed(1)}/s, ${Math.round(
        total / jobs.length,
      )} publishes a job)\n`,
    );

    // About 50 a second at the 20 ms wait; never one a publish.
    expect(jobs.length).toBeLessThanOrEqual(total / 20);
    expect(jobsPerSecond).toBeLessThanOrEqual(100);
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);
  });
});
