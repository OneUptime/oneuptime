/*
 * A store whose keys a queued job reads keeps them where the job is: on the
 * queue Valkey while that is split off from the cache Valkey
 * (VALKEY_QUEUE_HOST), so a restart of the cache Valkey cannot leave a job
 * that survived it with nothing to read - a telemetry batch dropped, an
 * incoming request never evaluated. A body stored on the cache Valkey before
 * the split is still read and deleted there, until the queue hand-over
 * (QueueHandover) moves it. With the queues on the cache Valkey, every store
 * works as it always has.
 *
 * Two stand-in clients, one a Valkey, behind a stand-in Redis module that
 * answers as Redis does for either set-up.
 */

type Call = [string, ...Array<unknown>];

interface FakeClient {
  name: string;
  calls: Array<Call>;
  values: Map<string, Buffer>;
  failReads: boolean;
  set: jest.Mock;
  getBuffer: jest.Mock;
  del: jest.Mock;
  expire: jest.Mock;
  eval: jest.Mock;
  hmget: jest.Mock;
  llen: jest.Mock;
  lindex: jest.Mock;
  exists: jest.Mock;
  zrange: jest.Mock;
  pipeline: jest.Mock;
}

function mockMakeClient(name: string): FakeClient {
  const client: FakeClient = {
    name: name,
    calls: [],
    values: new Map<string, Buffer>(),
    failReads: false,
  } as unknown as FakeClient;

  const record: (command: string, result: unknown) => jest.Mock = (
    command: string,
    result: unknown,
  ): jest.Mock => {
    return jest.fn(async (...args: Array<unknown>) => {
      client.calls.push([command, ...args]);
      return typeof result === "function"
        ? (result as (...args: Array<unknown>) => unknown)(...args)
        : result;
    });
  };

  client.set = record("set", (key: unknown, value: unknown) => {
    client.values.set(String(key), value as Buffer);
    return "OK";
  });
  client.getBuffer = record("getBuffer", (key: unknown) => {
    if (client.failReads) {
      throw new Error("Connection is closed.");
    }

    return client.values.get(String(key)) || null;
  });
  client.del = record("del", 1);
  client.expire = record("expire", 1);
  client.eval = record("eval", 1);
  client.hmget = record("hmget", [null, null]);
  client.llen = record("llen", 0);
  client.lindex = record("lindex", null);
  client.exists = record("exists", 0);
  client.zrange = record("zrange", []);
  client.pipeline = jest.fn(() => {
    client.calls.push(["pipeline"]);
    const pipeline: { eval: jest.Mock; exec: jest.Mock } = {
      eval: jest.fn(() => {
        return pipeline;
      }),
      exec: jest.fn(async () => {
        return [[null, 1]];
      }),
    };
    return pipeline;
  });

  return client;
}

const mockState: {
  separate: boolean;
  cacheConnected: boolean;
  queueConnected: boolean;
  cache: FakeClient | null;
  queue: FakeClient | null;
} = {
  separate: true,
  cacheConnected: true,
  queueConnected: true,
  cache: null,
  queue: null,
};

// What Redis answers: getJobDataClient and the rest, for either set-up.
jest.mock("Common/Server/Infrastructure/Redis", () => {
  return {
    __esModule: true,
    default: {
      getClient: (): unknown => {
        return mockState.cache;
      },
      isConnected: (): boolean => {
        return mockState.cacheConnected;
      },
      isQueueValkeySeparate: (): boolean => {
        return mockState.separate;
      },
      getJobDataClient: (): unknown => {
        return mockState.separate ? mockState.queue : mockState.cache;
      },
      isJobDataConnected: (): boolean => {
        return mockState.separate
          ? mockState.queueConnected
          : mockState.cacheConnected;
      },
      getJobDataLeftoverClient: (): unknown => {
        return mockState.separate && mockState.cacheConnected
          ? mockState.cache
          : null;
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
  };
});

import TelemetryBodyStore from "../../FeatureSet/Telemetry/Utils/TelemetryBodyStore";
import SessionReplayChunkStore from "../../FeatureSet/Telemetry/Utils/SessionReplayChunkStore";
import IncomingRequestPendingStore from "../../FeatureSet/Telemetry/Utils/IncomingRequestPendingStore";
import IncomingRequestLatestPayloadStore from "../../FeatureSet/Telemetry/Utils/IncomingRequestLatestPayloadStore";
import SnmpTrapPendingStore from "../../FeatureSet/Telemetry/Utils/SnmpTrapPendingStore";
import NetworkDevicePollLatestStore from "../../FeatureSet/Telemetry/Utils/NetworkDevicePollLatestStore";
import { IncomingRequestIngestJobData } from "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import { QUEUE_JOB_DATA_KEY_PREFIXES } from "../../Utils/QueueJobDataKeyPrefixes";
import MonitorStatusChangeFollowUp from "Common/Server/Utils/Monitor/MonitorStatusChangeFollowUp";
import ObjectID from "Common/Types/ObjectID";
import { beforeEach, describe, expect, test } from "@jest/globals";

const PROBE_ID: string = "11111111-1111-4111-8111-111111111111";
const DEVICE_ID: string = "22222222-2222-4222-8222-222222222222";

function cache(): FakeClient {
  return mockState.cache!;
}

function queue(): FakeClient {
  return mockState.queue!;
}

function commands(client: FakeClient): Array<string> {
  return client.calls.map((call: Call) => {
    return call[0];
  });
}

function incomingRequest(): IncomingRequestIngestJobData {
  return {
    secretKey: "secret",
    requestHeaders: {},
    requestBody: { status: "firing" },
    requestMethod: "POST",
  } as unknown as IncomingRequestIngestJobData;
}

beforeEach(() => {
  mockState.separate = true;
  mockState.cacheConnected = true;
  mockState.queueConnected = true;
  mockState.cache = mockMakeClient("cache");
  mockState.queue = mockMakeClient("queue");
  TelemetryBodyStore.redisReadyWaitMs = 300;
});

describe("with the queue Valkey split off: the telemetry body store", () => {
  test("stores a body on the queue Valkey, never on the cache Valkey", async () => {
    const key: string = await TelemetryBodyStore.storeBody(Buffer.from("otlp"));

    expect(key.startsWith("telemetry:body:")).toBe(true);
    expect(queue().values.get(key)?.toString()).toBe("otlp");
    expect(commands(cache())).toEqual([]);
  });

  test("reads a body from the queue Valkey, and does not look further when it is there", async () => {
    queue().values.set("telemetry:body:a", Buffer.from("otlp"));

    const body: Buffer | null =
      await TelemetryBodyStore.readBody("telemetry:body:a");

    expect(body?.toString()).toBe("otlp");
    expect(commands(cache())).toEqual([]);
  });

  test("reads a body stored before the split from the cache Valkey", async () => {
    cache().values.set("telemetry:body:before", Buffer.from("older"));

    const body: Buffer | null = await TelemetryBodyStore.readBody(
      "telemetry:body:before",
    );

    expect(body?.toString()).toBe("older");
    expect(commands(queue())).toEqual(["getBuffer"]);
    expect(commands(cache())).toEqual(["getBuffer"]);
  });

  test("a body on neither is gone: null, and its job fails as it always has", async () => {
    await expect(
      TelemetryBodyStore.readBody("telemetry:body:gone"),
    ).resolves.toBeNull();
  });

  test("a read of the cache Valkey that fails fails the attempt, so the job is tried again", async () => {
    cache().failReads = true;

    await expect(
      TelemetryBodyStore.readBody("telemetry:body:before"),
    ).rejects.toThrow("Connection is closed.");
  });

  test("deletes a body on both, wherever it was read from", async () => {
    await TelemetryBodyStore.deleteBody("telemetry:body:a");

    expect(queue().del).toHaveBeenCalledWith("telemetry:body:a");
    expect(cache().del).toHaveBeenCalledWith("telemetry:body:a");
  });

  test("gives a body its full TTL again on both", () => {
    TelemetryBodyStore.refreshTtl("telemetry:body:a");

    expect(queue().expire).toHaveBeenCalledWith(
      "telemetry:body:a",
      expect.any(Number),
    );
    expect(cache().expire).toHaveBeenCalledWith(
      "telemetry:body:a",
      expect.any(Number),
    );
  });

  test("waits for the queue Valkey's client, not the cache's, before a read", async () => {
    mockState.queueConnected = false;

    await expect(TelemetryBodyStore.waitForRedis(300)).resolves.toBeNull();
    await expect(
      TelemetryBodyStore.readBody("telemetry:body:a"),
    ).rejects.toThrow("Redis not connected; cannot read telemetry body");
    expect(commands(cache())).toEqual([]);

    mockState.queueConnected = true;

    await expect(TelemetryBodyStore.waitForRedis(300)).resolves.toBe(queue());
  });

  test("refuses to store a body while the queue Valkey is away, rather than put it on the cache Valkey", async () => {
    mockState.queueConnected = false;

    await expect(
      TelemetryBodyStore.storeBody(Buffer.from("otlp")),
    ).rejects.toThrow("Redis not connected; cannot store telemetry body");
    expect(commands(cache())).toEqual([]);
  });

  test("deletes on the cache Valkey still while the queue Valkey is away", async () => {
    mockState.queueConnected = false;

    await TelemetryBodyStore.deleteBody("telemetry:body:a");

    expect(queue().del).not.toHaveBeenCalled();
    expect(cache().del).toHaveBeenCalledWith("telemetry:body:a");
  });
});

describe("with the queue Valkey split off: the session replay chunk store", () => {
  test("stages a chunk on the queue Valkey", async () => {
    const key: string = await SessionReplayChunkStore.storeBody(
      Buffer.from("chunk"),
    );

    expect(key.startsWith("replay:chunk:")).toBe(true);
    expect(queue().values.get(key)?.toString()).toBe("chunk");
    expect(commands(cache())).toEqual([]);
  });

  test("reads a chunk staged before the split from the cache Valkey", async () => {
    cache().values.set("replay:chunk:before", Buffer.from("older"));

    const body: Buffer | null = await SessionReplayChunkStore.readBody(
      "replay:chunk:before",
    );

    expect(body?.toString()).toBe("older");
  });

  test("deletes a chunk on both", async () => {
    await SessionReplayChunkStore.deleteBody("replay:chunk:a");

    expect(queue().del).toHaveBeenCalledWith("replay:chunk:a");
    expect(cache().del).toHaveBeenCalledWith("replay:chunk:a");
  });
});

describe("with the queue Valkey split off: the stores a monitor's job works through", () => {
  test("an incoming request waits on the queue Valkey", async () => {
    await IncomingRequestPendingStore.push({
      secretKey: "secret",
      requestId: ObjectID.generate().toString(),
      payload: incomingRequest(),
    });
    await IncomingRequestPendingStore.hasPending(
      IncomingRequestPendingStore.getSecretKeyHash("secret"),
    );

    expect(commands(queue())).toEqual(["eval", "llen"]);
    expect(commands(cache())).toEqual([]);
  });

  test("an earlier release's newest-request slot is read on the queue Valkey", async () => {
    await IncomingRequestLatestPayloadStore.store({
      secretKey: "secret",
      payloadId: "payload-1",
      payload: incomingRequest(),
    });
    await IncomingRequestLatestPayloadStore.getLatest("secret");

    expect(commands(queue())).toEqual(["eval", "hmget"]);
    expect(commands(cache())).toEqual([]);
  });

  test("an SNMP trap waits on the queue Valkey, one at a time or in a probe's batch", async () => {
    await SnmpTrapPendingStore.push({
      probeId: PROBE_ID,
      sourceIpAddress: "10.0.0.1",
      payload: {} as never,
    });
    await SnmpTrapPendingStore.pushMany([
      {
        probeId: PROBE_ID,
        sourceIpAddress: "10.0.0.1",
        payloads: [{} as never, {} as never],
      },
    ]);
    await SnmpTrapPendingStore.peekOldest(PROBE_ID, "10.0.0.1");

    expect(commands(queue())).toEqual(["eval", "pipeline", "lindex"]);
    expect(commands(cache())).toEqual([]);
  });

  test("a network device's newest poll waits on the queue Valkey, one at a time or in a batch", async () => {
    await NetworkDevicePollLatestStore.store({
      probeId: PROBE_ID,
      networkDeviceId: DEVICE_ID,
      pollId: "poll-1",
      payload: {} as never,
    });
    await NetworkDevicePollLatestStore.storeMany([
      {
        probeId: PROBE_ID,
        networkDeviceId: DEVICE_ID,
        pollId: "poll-2",
        payload: {} as never,
      },
    ]);
    await NetworkDevicePollLatestStore.getLatest(PROBE_ID, DEVICE_ID);

    expect(commands(queue())).toEqual(["eval", "pipeline", "hmget"]);
    expect(commands(cache())).toEqual([]);
  });

  test("a monitor's status changes wait for their follow-up job on the queue Valkey", async () => {
    const monitorId: ObjectID = ObjectID.generate();

    await MonitorStatusChangeFollowUp.hasWaiting(monitorId);
    await MonitorStatusChangeFollowUp.getFirstInLine(monitorId);

    expect(commands(queue())).toEqual(["exists", "zrange"]);
    expect(commands(cache())).toEqual([]);
  });

  test("a request is refused while the queue Valkey is away, rather than kept on the cache Valkey", async () => {
    mockState.queueConnected = false;

    await expect(
      IncomingRequestPendingStore.push({
        secretKey: "secret",
        requestId: "request-1",
        payload: incomingRequest(),
      }),
    ).rejects.toThrow("Redis is not connected");
    await expect(
      SnmpTrapPendingStore.push({
        probeId: PROBE_ID,
        sourceIpAddress: "10.0.0.1",
        payload: {} as never,
      }),
    ).rejects.toThrow("Redis is not connected");
    await expect(
      SnmpTrapPendingStore.pushMany([
        {
          probeId: PROBE_ID,
          sourceIpAddress: "10.0.0.1",
          payloads: [{} as never],
        },
      ]),
    ).rejects.toThrow("Redis is not connected");
    expect(commands(cache())).toEqual([]);
  });
});

describe("with the queues on the cache Valkey, as before", () => {
  beforeEach(() => {
    mockState.separate = false;
  });

  test("every store uses the one Valkey", async () => {
    const key: string = await TelemetryBodyStore.storeBody(Buffer.from("otlp"));
    await TelemetryBodyStore.readBody(key);
    await SessionReplayChunkStore.storeBody(Buffer.from("chunk"));
    await IncomingRequestPendingStore.hasPending("hash");
    await IncomingRequestLatestPayloadStore.getLatest("secret");
    await SnmpTrapPendingStore.hasPending(PROBE_ID, "10.0.0.1");
    await NetworkDevicePollLatestStore.getLatest(PROBE_ID, DEVICE_ID);
    await MonitorStatusChangeFollowUp.hasWaiting(ObjectID.generate());

    expect(commands(cache())).toEqual([
      "set",
      "getBuffer",
      "set",
      "llen",
      "hmget",
      "llen",
      "hmget",
      "exists",
    ]);
    expect(commands(queue())).toEqual([]);
  });

  test("a body that is gone is looked for once, and deleted once", async () => {
    await expect(
      TelemetryBodyStore.readBody("telemetry:body:gone"),
    ).resolves.toBeNull();
    await TelemetryBodyStore.deleteBody("telemetry:body:gone");
    TelemetryBodyStore.refreshTtl("telemetry:body:gone");

    expect(commands(cache())).toEqual(["getBuffer", "del", "expire"]);
  });
});

describe("the keys the queue hand-over moves", () => {
  test("are every job-bound store's, the small ones first", () => {
    expect(QUEUE_JOB_DATA_KEY_PREFIXES).toEqual([
      "incoming-request:pending:",
      "incoming-request:pending-requests:",
      "incoming-request:latest-payload:",
      "snmp-trap:pending:",
      "network-device-poll:latest:",
      "monitor-status-follow-up:line:",
      "replay:chunk:",
      "telemetry:body:",
    ]);
  });

  test("hold every key those stores write", async () => {
    const hash: string = IncomingRequestPendingStore.getSecretKeyHash("secret");
    const keys: Array<string> = [
      await TelemetryBodyStore.storeBody(Buffer.from("otlp")),
      await SessionReplayChunkStore.storeBody(Buffer.from("chunk")),
      IncomingRequestPendingStore.getListKey(hash),
      IncomingRequestPendingStore.getRequestsKey(hash),
      IncomingRequestLatestPayloadStore.getKey("secret"),
      SnmpTrapPendingStore.getKey(PROBE_ID, "10.0.0.1"),
      NetworkDevicePollLatestStore.getKey(PROBE_ID, DEVICE_ID),
      MonitorStatusChangeFollowUp.getLineKey(ObjectID.generate()),
    ];

    for (const key of keys) {
      expect(
        QUEUE_JOB_DATA_KEY_PREFIXES.some((prefix: string) => {
          return key.startsWith(prefix);
        }),
      ).toBe(true);
    }
  });
});
