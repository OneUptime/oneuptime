import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";
import type { Aedes, AuthenticateError, Client, PublishPacket } from "aedes";
import {
  shutdownMqttServer,
  startMqttServer,
} from "../../FeatureSet/Telemetry/MqttServer";
import MetricsQueueService from "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService";
import MqttMetricsBatcher, {
  MQTT_METRICS_PATH,
  MqttBatchFull,
} from "../../FeatureSet/Telemetry/Utils/MqttMetricsBatcher";
import {
  MqttPublishParseResult,
  buildOtlpMetricsBody,
  parseMqttPublish,
} from "../../FeatureSet/Telemetry/Utils/MqttTelemetryMapper";
import TelemetryIngestionDisabled from "Common/Server/Middleware/TelemetryIngestionDisabled";
import { TelemetryRequest } from "Common/Server/Middleware/TelemetryIngest";
import IoTDeviceCredentialService from "Common/Server/Services/IoTDeviceCredentialService";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryIngestionKeyService from "Common/Server/Services/TelemetryIngestionKeyService";
import logger from "Common/Server/Utils/Logger";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import TelemetryIngestionKeyLastUsed from "Common/Server/Utils/Telemetry/TelemetryIngestionKeyLastUsed";
import TelemetryIngestRefusalRecorder from "Common/Server/Utils/Telemetry/TelemetryIngestRefusalRecorder";
import { TelemetryIngestShedError } from "Common/Server/Utils/Telemetry/TelemetryIngestShedding";
import { JSONObject } from "Common/Types/JSON";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import {
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
} from "Common/Types/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionKeyPolicy from "Common/Types/Telemetry/TelemetryIngestionKeyPolicy";
import TelemetryIngestionKeyType from "Common/Types/Telemetry/TelemetryIngestionKeyType";
import { TelemetryIngestRefusalReason } from "Common/Types/Telemetry/TelemetryIngestRefusal";
import TelemetryIngestSurface from "Common/Types/Telemetry/TelemetryIngestSurface";

/*
 * THE BROKER QUEUES A PROJECT'S PUBLISHES A BATCH AT A TIME (#12280).
 *
 * Through the authenticate and authorizePublish hooks startMqttServer
 * installs, as aedes calls them:
 *
 *   - a hundred devices' publishes of a moment are one metrics job, an
 *     OTLP/JSON export of every publish's resourceMetrics entry, in order,
 *     on the MQTT path, as each publish's own job was;
 *   - each publish is answered (its PUBACK) only once that job is queued;
 *     when it cannot be, every publish in it is refused - not acknowledged,
 *     so their devices send them again - and nothing is stamped;
 *   - a refusal while OneUptime catches up is counted against each
 *     publish's own key, as it was;
 *   - two projects' publishes are never one job, and a dropped publish
 *     (malformed, off its topics) is in none;
 *   - a server holding its most publishes refuses the next at once;
 *   - the broker's shutdown queues what waits before it closes.
 *
 * The key service, billing, the device credential service and the queue
 * are replaced at the module boundary; aedes is a bare object the hooks are
 * attached to, and no port is bound.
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

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/MetricsQueueService",
  () => {
    return { __esModule: true, default: { addMetricIngestJob: jest.fn() } };
  },
);

jest.mock("../../FeatureSet/Telemetry/Config", () => {
  return {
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

// startMqttServer starts a raw TCP listener: give it one that binds nothing.
jest.mock("net", () => {
  return {
    ...(jest.requireActual("net") as Record<string, unknown>),
    createServer: (): Record<string, unknown> => {
      return { on: jest.fn(), listen: jest.fn() };
    },
  };
});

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

const PROJECT_A: ObjectID = ObjectID.generate();
const PROJECT_B: ObjectID = ObjectID.generate();
const FLEET: string = "building-a";
const READ_AT_MS: number = 1_764_000_000_000;

let broker: TestBroker;
let stamp: jest.SpiedFunction<typeof TelemetryIngestionKeyLastUsed.stamp>;
let rejected: MockFn;
let releases: Array<() => void>;

const queueMock: () => MockFn = (): MockFn => {
  return MetricsQueueService.addMetricIngestJob as unknown as MockFn;
};

const resolverMock: () => MockFn = (): MockFn => {
  return TelemetryIngestionKeyService.getPolicyFromSecretKey as unknown as MockFn;
};

const currentPolicyMock: () => MockFn = (): MockFn => {
  return TelemetryIngestionKeyService.getCurrentPolicyById as unknown as MockFn;
};

const policiesById: Map<string, TelemetryIngestionKeyPolicy> = new Map();

function buildPolicy(projectId: ObjectID): TelemetryIngestionKeyPolicy {
  const policy: TelemetryIngestionKeyPolicy = {
    ingestionKeyId: ObjectID.generate(),
    projectId: projectId,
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
}

function newClient(id: string): TestClient {
  return { id, closed: false, close: jest.fn() };
}

// A client connected with a key of its own, of projectId.
async function connected(
  id: string,
  projectId: ObjectID = PROJECT_A,
): Promise<{ client: TestClient; policy: TelemetryIngestionKeyPolicy }> {
  const client: TestClient = newClient(id);
  const policy: TelemetryIngestionKeyPolicy = buildPolicy(projectId);

  resolverMock().mockResolvedValueOnce(policy);

  const success: boolean | null = await new Promise<boolean | null>(
    (resolve: (success: boolean | null) => void): void => {
      broker.authenticate(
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

  return { client, policy };
}

function topicOf(device: string): string {
  return `oneuptime/${FLEET}/${device}/telemetry`;
}

function payloadOf(value: number): string {
  return JSON.stringify({
    metrics: { temperature: value, humidity: value / 2 },
    attributes: { floor: String(value % 4) },
    timestamp: READ_AT_MS + value,
  });
}

// One publish through the hook; resolves with what aedes was answered.
function publish(
  client: TestClient,
  topic: string,
  payload: string,
): Promise<Error | null | undefined> {
  const packet: PublishPacket = {
    cmd: "publish",
    qos: 1,
    dup: false,
    retain: false,
    messageId: 1,
    topic: topic,
    payload: Buffer.from(payload, "utf8"),
  } as PublishPacket;

  return new Promise<Error | null | undefined>(
    (resolve: (error: Error | null | undefined) => void): void => {
      broker.authorizePublish(client as unknown as Client, packet, resolve);
    },
  );
}

// What the broker's own parse and map make of a publish, as its own job.
function ownJobEntry(topic: string, payload: string): JSONObject {
  const parsed: MqttPublishParseResult = parseMqttPublish({
    topic: topic,
    payload: Buffer.from(payload, "utf8"),
    nowMs: READ_AT_MS,
  });

  return (
    buildOtlpMetricsBody(parsed.payload!)[
      "resourceMetrics"
    ] as Array<JSONObject>
  )[0]!;
}

function queuedRequests(): Array<TelemetryRequest> {
  return queueMock().mock.calls.map((call: Array<unknown>) => {
    return call[0] as TelemetryRequest;
  });
}

function entriesOf(request: TelemetryRequest): Array<JSONObject> {
  return (
    JSON.parse((request.body as Buffer).toString("utf8")) as {
      resourceMetrics: Array<JSONObject>;
    }
  ).resourceMetrics;
}

const settle: () => Promise<void> = (): Promise<void> => {
  return new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, 0);
  });
};

function shedError(): TelemetryIngestShedError {
  return new TelemetryIngestShedError({
    kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
    scope: TelemetryIngestionBudgetScope.Project,
    signal: ProductType.Metrics,
    message:
      "OneUptime has not yet stored the metrics this project already sent. Retry in 30 seconds.",
    retryAfterSeconds: 30,
    resetsAt: new Date("2026-12-03T12:00:30Z"),
  });
}

beforeAll(async () => {
  await startMqttServer();
  broker = (jest.requireMock("aedes") as { __broker: TestBroker }).__broker;
  stamp = jest.spyOn(TelemetryIngestionKeyLastUsed, "stamp");
});

beforeEach(() => {
  jest.clearAllMocks();
  MqttMetricsBatcher.reset();
  releases = [];

  for (const level of ["error", "warn", "info", "debug"] as const) {
    jest.spyOn(logger, level).mockImplementation(() => {
      return undefined;
    });
  }

  jest.spyOn(TelemetryIngestionDisabled, "isDisabled").mockReturnValue(false);
  jest.spyOn(ProjectService, "isProjectBlocked").mockResolvedValue(false);
  jest
    .spyOn(TelemetryIngestRefusalRecorder, "record")
    .mockImplementation(() => {});

  rejected = jest.fn();
  jest.spyOn(AppMetrics, "getIngestRejectedCounter").mockReturnValue({
    add: rejected,
  } as unknown as ReturnType<typeof AppMetrics.getIngestRejectedCounter>);

  resolverMock().mockReset().mockResolvedValue(null);
  currentPolicyMock()
    .mockReset()
    .mockImplementation(
      async (data: {
        ingestionKeyId: ObjectID;
      }): Promise<TelemetryIngestionKeyPolicy | null> => {
        return policiesById.get(data.ingestionKeyId.toString()) || null;
      },
    );
  (TelemetryIngestionKeyService.markUsed as unknown as MockFn)
    .mockReset()
    .mockResolvedValue(undefined);
  queueMock().mockReset().mockResolvedValue(undefined);
  (IoTDeviceCredentialService.getCredentialContext as unknown as MockFn)
    .mockReset()
    .mockResolvedValue(null);
  (PayAsYouGoBillingService.requirePayAsYouGo as unknown as MockFn)
    .mockReset()
    .mockResolvedValue(undefined);
});

afterEach(async () => {
  for (const release of releases.splice(0)) {
    release();
  }

  await MqttMetricsBatcher.flushAll();
  MqttMetricsBatcher.reset();
});

afterAll(() => {
  jest.restoreAllMocks();
});

describe("a project's publishes of a moment", () => {
  test("a hundred devices' publishes are one metrics job: every publish's entry, in order", async () => {
    const devices: Array<{ client: TestClient; device: string }> = [];

    for (let index: number = 0; index < 100; index++) {
      devices.push({
        client: (await connected(`gateway-${index}`)).client,
        device: `sensor-${index}`,
      });
    }

    const answers: Array<Error | null | undefined> = await Promise.all(
      devices.map(
        (
          entry: { client: TestClient; device: string },
          index: number,
        ): Promise<Error | null | undefined> => {
          return publish(entry.client, topicOf(entry.device), payloadOf(index));
        },
      ),
    );

    expect(
      answers.every((answer: Error | null | undefined) => {
        return answer === null;
      }),
    ).toBe(true);

    expect(queueMock()).toHaveBeenCalledTimes(1);

    const request: TelemetryRequest = queuedRequests()[0]!;

    // An OTLP/JSON metrics export on the MQTT path, as each publish's job was.
    expect(request.projectId).toBe(PROJECT_A);
    expect(request.productType).toBe(ProductType.Metrics);
    expect((request as unknown as { path: string }).path).toBe(
      MQTT_METRICS_PATH,
    );
    expect(request.headers).toEqual({ "content-type": "application/json" });
    expect(Buffer.isBuffer(request.body)).toBe(true);

    expect(entriesOf(request)).toEqual(
      devices.map(
        (entry: { client: TestClient; device: string }, index: number) => {
          return ownJobEntry(topicOf(entry.device), payloadOf(index));
        },
      ),
    );

    // Each key stamped once its publish was queued.
    expect(stamp).toHaveBeenCalledTimes(100);
  });

  test("each publish is answered only once its job is queued", async () => {
    const { client } = await connected("gateway-1");

    queueMock().mockImplementation(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        releases.push(resolve);
      });
    });

    let answer: Error | null | undefined | "none" = "none";
    const publishing: Promise<void> = publish(
      client,
      topicOf("sensor-1"),
      payloadOf(1),
    ).then((error: Error | null | undefined) => {
      answer = error;
    });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 80);
    });
    expect(queueMock()).toHaveBeenCalledTimes(1);
    expect(answer).toBe("none");
    expect(stamp).not.toHaveBeenCalled();

    for (const release of releases.splice(0)) {
      release();
    }
    await publishing;
    expect(answer).toBeNull();
    expect(stamp).toHaveBeenCalledTimes(1);
  });

  test("two projects' publishes are two jobs, each of its own project", async () => {
    const a: TestClient = (await connected("gateway-a", PROJECT_A)).client;
    const b: TestClient = (await connected("gateway-b", PROJECT_B)).client;

    await Promise.all([
      publish(a, topicOf("sensor-1"), payloadOf(1)),
      publish(b, topicOf("sensor-1"), payloadOf(2)),
      publish(a, topicOf("sensor-2"), payloadOf(3)),
    ]);

    const byProject: Map<string, Array<JSONObject>> = new Map();

    for (const request of queuedRequests()) {
      byProject.set(request.projectId.toString(), entriesOf(request));
    }

    expect(queueMock()).toHaveBeenCalledTimes(2);
    expect(byProject.get(PROJECT_A.toString())).toEqual([
      ownJobEntry(topicOf("sensor-1"), payloadOf(1)),
      ownJobEntry(topicOf("sensor-2"), payloadOf(3)),
    ]);
    expect(byProject.get(PROJECT_B.toString())).toEqual([
      ownJobEntry(topicOf("sensor-1"), payloadOf(2)),
    ]);
  });

  test("a malformed publish among them is dropped and acknowledged, and is in no job", async () => {
    const { client } = await connected("gateway-1");

    const answers: Array<Error | null | undefined> = await Promise.all([
      publish(client, topicOf("sensor-1"), payloadOf(1)),
      publish(client, topicOf("sensor-2"), "{not json"),
      publish(client, "elsewhere/sensor-3", payloadOf(3)),
      publish(client, topicOf("sensor-4"), payloadOf(4)),
    ]);

    expect(answers).toEqual([null, null, null, null]);
    expect(queueMock()).toHaveBeenCalledTimes(1);
    expect(entriesOf(queuedRequests()[0]!)).toEqual([
      ownJobEntry(topicOf("sensor-1"), payloadOf(1)),
      ownJobEntry(topicOf("sensor-4"), payloadOf(4)),
    ]);
  });
});

describe("a job the queue does not take", () => {
  test("refuses every publish in it with the queue's error: none is acknowledged, none stamped", async () => {
    const one: TestClient = (await connected("gateway-1")).client;
    const two: TestClient = (await connected("gateway-2")).client;
    const failure: Error = new Error("Redis is down");

    queueMock().mockRejectedValue(failure);

    const answers: Array<Error | null | undefined> = await Promise.all([
      publish(one, topicOf("sensor-1"), payloadOf(1)),
      publish(two, topicOf("sensor-2"), payloadOf(2)),
    ]);

    expect(queueMock()).toHaveBeenCalledTimes(1);
    expect(answers).toEqual([failure, failure]);
    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();

    await settle();
    expect(stamp).not.toHaveBeenCalled();
  });

  test("refused while OneUptime catches up: counted against each publish's own key, as before", async () => {
    const one: { client: TestClient; policy: TelemetryIngestionKeyPolicy } =
      await connected("gateway-1");
    const two: { client: TestClient; policy: TelemetryIngestionKeyPolicy } =
      await connected("gateway-2");
    const refused: TelemetryIngestShedError = shedError();

    queueMock().mockRejectedValue(refused);

    const answers: Array<Error | null | undefined> = await Promise.all([
      publish(one.client, topicOf("sensor-1"), payloadOf(1)),
      publish(two.client, topicOf("sensor-2"), payloadOf(2)),
      publish(two.client, topicOf("sensor-3"), payloadOf(3)),
    ]);

    expect(queueMock()).toHaveBeenCalledTimes(1);
    expect(answers).toEqual([refused, refused, refused]);

    const counted: Array<string> = (
      TelemetryIngestRefusalRecorder.record as unknown as MockFn
    ).mock.calls.map((call: Array<unknown>) => {
      const record: {
        ingestionKeyId: ObjectID;
        reason: TelemetryIngestRefusalReason;
        surface: TelemetryIngestSurface;
      } = call[0] as {
        ingestionKeyId: ObjectID;
        reason: TelemetryIngestRefusalReason;
        surface: TelemetryIngestSurface;
      };

      expect(record.reason).toBe(TelemetryIngestRefusalReason.QueueBacklogged);
      expect(record.surface).toBe(TelemetryIngestSurface.OtelMetrics);

      return record.ingestionKeyId.toString();
    });

    expect(counted.sort()).toEqual(
      [
        one.policy.ingestionKeyId.toString(),
        two.policy.ingestionKeyId.toString(),
        two.policy.ingestionKeyId.toString(),
      ].sort(),
    );
    expect(
      rejected.mock.calls.filter((call: Array<unknown>) => {
        return (call[1] as { reason: string }).reason === "queue_shed";
      }),
    ).toHaveLength(3);
  });
});

describe("a server holding its most publishes", () => {
  test("refuses the next at once: not acknowledged, and counted as the queue busy", async () => {
    const { client } = await connected("gateway-1");

    queueMock().mockImplementation(async (): Promise<void> => {
      await new Promise<void>((resolve: () => void) => {
        releases.push(resolve);
      });
    });

    // Room for one publish, held by the queue.
    MqttMetricsBatcher.maxPendingBytes = 3_000;
    MqttMetricsBatcher.maxWaitMs = 0;

    const first: Promise<Error | null | undefined> = publish(
      client,
      topicOf("sensor-1"),
      payloadOf(1),
    );
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });

    const answer: Error | null | undefined = await publish(
      client,
      topicOf("sensor-2"),
      payloadOf(2),
    );

    expect(answer).toBeInstanceOf(MqttBatchFull);
    expect(rejected).toHaveBeenCalledWith(1, {
      "telemetry.signal": "metrics",
      "telemetry.surface": TelemetryIngestSurface.Mqtt,
      reason: "queue_busy",
    });
    expect(TelemetryIngestRefusalRecorder.record).not.toHaveBeenCalled();

    for (const release of releases.splice(0)) {
      release();
    }
    expect(await first).toBeNull();
    expect(queueMock()).toHaveBeenCalledTimes(1);
  });
});

describe("the broker's shutdown", () => {
  test("queues the publishes that wait, before it closes the broker, and they are acknowledged", async () => {
    const { client } = await connected("gateway-1");

    MqttMetricsBatcher.maxWaitMs = 60_000;
    MqttMetricsBatcher.quietMs = 60_000;

    const order: Array<string> = [];
    queueMock().mockImplementation(async (): Promise<void> => {
      order.push("queued");
    });

    const publishing: Promise<Array<Error | null | undefined>> = Promise.all([
      publish(client, topicOf("sensor-1"), payloadOf(1)),
      publish(client, topicOf("sensor-2"), payloadOf(2)),
    ]);

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 20);
    });
    expect(queueMock()).not.toHaveBeenCalled();

    const fakeBroker: { close: MockFn } = {
      close: jest.fn((callback: () => void) => {
        order.push("broker closed");
        callback();
      }),
    };

    await shutdownMqttServer({
      broker: fakeBroker as unknown as Aedes,
      tcpListener: null,
      wsListener: null,
    });

    expect(order).toEqual(["queued", "broker closed"]);
    expect(await publishing).toEqual([null, null]);
    expect(entriesOf(queuedRequests()[0]!)).toHaveLength(2);
  });
});
