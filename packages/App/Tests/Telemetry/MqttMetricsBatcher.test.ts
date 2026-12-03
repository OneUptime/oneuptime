import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import MqttMetricsBatcher, {
  MQTT_BATCH_MAX_BYTES,
  MQTT_BATCH_MAX_PUBLISHES,
  MQTT_PUBLISH_OVERHEAD_BYTES,
  MqttBatchFull,
} from "../../FeatureSet/Telemetry/Utils/MqttMetricsBatcher";
import {
  MqttIngestPayload,
  buildOtlpMetricsBody,
  buildOtlpResourceMetrics,
} from "../../FeatureSet/Telemetry/Utils/MqttTelemetryMapper";

/*
 * MQTT PUBLISHES, QUEUED A BATCH AT A TIME (#12280).
 *
 * A project's publishes of a moment become one metrics job whose body is
 * every publish's resourceMetrics entry, in order, in one OTLP/JSON
 * envelope - byte for byte what serializing them together makes. Every
 * publish is answered only once its job is queued, or refused with it; a
 * batch is queued once quiet, once its first publish has waited its
 * longest, or at once when it is full; two projects never share a job;
 * what waits in a process never grows past its bound; and a shutdown
 * queues what waits.
 */

const PROJECT_A: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const PROJECT_B: ObjectID = new ObjectID(
  "55555555-5555-4555-8555-555555555555",
);

interface QueuedJob {
  projectId: string;
  body: string;
  publishes: number;
}

let queued: Array<QueuedJob>;
let releases: Array<() => void>;
let failure: Error | null;
let holds: boolean;

function releaseAll(): void {
  for (const release of releases.splice(0)) {
    release();
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

// A device's reading, as the broker parses it.
function reading(device: string, value: number): MqttIngestPayload {
  return {
    fleetName: "building-a",
    deviceId: device,
    timestampMs: 1_764_000_000_000 + value,
    points: [
      { name: "temperature", value: value, attributes: { floor: "2" } },
      { name: "humidity", value: value / 3, attributes: {} },
    ],
  };
}

function entryJson(payload: MqttIngestPayload): string {
  return JSON.stringify(buildOtlpResourceMetrics(payload));
}

function add(
  projectId: ObjectID,
  payload: MqttIngestPayload,
  packetBytes: number = 64,
): Promise<void> {
  return MqttMetricsBatcher.add({
    projectId: projectId,
    resourceMetricsJson: entryJson(payload),
    packetBytes: packetBytes,
  });
}

// What a job's body holds, parsed.
function entriesOf(job: QueuedJob): Array<JSONObject> {
  return (JSON.parse(job.body) as { resourceMetrics: Array<JSONObject> })
    .resourceMetrics;
}

beforeEach(() => {
  MqttMetricsBatcher.reset();
  queued = [];
  releases = [];
  failure = null;
  holds = false;
  MqttMetricsBatcher.queue = async (data: {
    projectId: ObjectID;
    body: Buffer;
    publishes: number;
  }): Promise<void> => {
    if (holds) {
      await new Promise<void>((resolve: () => void) => {
        releases.push(resolve);
      });
    }

    if (failure) {
      throw failure;
    }

    queued.push({
      projectId: data.projectId.toString(),
      body: data.body.toString("utf8"),
      publishes: data.publishes,
    });
  };
});

afterEach(async () => {
  holds = false;
  releaseAll();
  await MqttMetricsBatcher.flushAll();
  MqttMetricsBatcher.reset();
});

describe("a project's publishes of a moment", () => {
  test("are one job: every publish's entry, in order, in one envelope", async () => {
    const readings: Array<MqttIngestPayload> = [
      reading("sensor-1", 21),
      reading("sensor-2", 22.5),
      reading("sensor-3", 23),
    ];

    await Promise.all(
      readings.map((payload: MqttIngestPayload) => {
        return add(PROJECT_A, payload);
      }),
    );

    expect(queued).toHaveLength(1);
    expect(queued[0]!.projectId).toBe(PROJECT_A.toString());
    expect(queued[0]!.publishes).toBe(3);

    // Byte for byte what serializing them together makes...
    expect(queued[0]!.body).toBe(
      JSON.stringify({
        resourceMetrics: readings.map((payload: MqttIngestPayload) => {
          return buildOtlpResourceMetrics(payload);
        }),
      }),
    );

    // ...each one the entry its own job's body held before.
    expect(entriesOf(queued[0]!)).toEqual(
      readings.map((payload: MqttIngestPayload) => {
        return (
          buildOtlpMetricsBody(payload)["resourceMetrics"] as Array<JSONObject>
        )[0];
      }),
    );
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);
  });

  test("a lone publish's job is the body its own job held before", async () => {
    const payload: MqttIngestPayload = reading("sensor-1", 21);

    await add(PROJECT_A, payload);

    expect(queued).toHaveLength(1);
    expect(queued[0]!.body).toBe(JSON.stringify(buildOtlpMetricsBody(payload)));
  });

  test("keep text no envelope of its own could hold apart: quotes, separators, other scripts", async () => {
    const payload: MqttIngestPayload = {
      fleetName: 'fleet "north", 日本',
      deviceId: "dev\u2028ice,]}",
      timestampMs: 1_764_000_000_000,
      points: [
        {
          name: "temp",
          value: -0.000001,
          attributes: { note: '{"resourceMetrics":[', emoji: "🚀" },
        },
      ],
    };

    await Promise.all([
      add(PROJECT_A, payload),
      add(PROJECT_A, reading("sensor-2", 1)),
    ]);

    expect(queued).toHaveLength(1);
    expect(entriesOf(queued[0]!)).toEqual([
      buildOtlpResourceMetrics(payload),
      buildOtlpResourceMetrics(reading("sensor-2", 1)),
    ]);
  });

  test("are queued at once when a batch holds its most publishes, without the wait", async () => {
    MqttMetricsBatcher.maxWaitMs = 60_000;
    MqttMetricsBatcher.quietMs = 60_000;

    await Promise.all(
      Array.from(
        { length: MQTT_BATCH_MAX_PUBLISHES },
        (_value: unknown, index: number) => {
          return add(PROJECT_A, reading(`sensor-${index}`, index));
        },
      ),
    );

    expect(queued).toHaveLength(1);
    expect(queued[0]!.publishes).toBe(MQTT_BATCH_MAX_PUBLISHES);
    expect(entriesOf(queued[0]!)).toHaveLength(MQTT_BATCH_MAX_PUBLISHES);
  });

  test("a publish that would take a batch past its size starts the next one", async () => {
    MqttMetricsBatcher.maxWaitMs = 200;
    MqttMetricsBatcher.quietMs = 200;

    // Three of a little under half the size each: two fit, the third does not.
    const big: (index: number) => MqttIngestPayload = (
      index: number,
    ): MqttIngestPayload => {
      return {
        fleetName: "building-a",
        deviceId: `sensor-${index}`,
        timestampMs: 1_764_000_000_000,
        points: [
          {
            name: "blob",
            value: index,
            attributes: { padding: "x".repeat(MQTT_BATCH_MAX_BYTES * 0.45) },
          },
        ],
      };
    };

    await Promise.all([
      add(PROJECT_A, big(1)),
      add(PROJECT_A, big(2)),
      add(PROJECT_A, big(3)),
    ]);

    expect(
      queued.map((job: QueuedJob) => {
        return job.publishes;
      }),
    ).toEqual([2, 1]);

    for (const job of queued) {
      expect(Buffer.byteLength(job.body, "utf8")).toBeLessThanOrEqual(
        MQTT_BATCH_MAX_BYTES,
      );
    }

    expect(
      queued.flatMap((job: QueuedJob) => {
        return entriesOf(job);
      }),
    ).toEqual([big(1), big(2), big(3)].map(buildOtlpResourceMetrics));
  });

  test("a publish larger than a batch on its own is still queued, alone", async () => {
    const huge: MqttIngestPayload = {
      fleetName: "building-a",
      deviceId: "sensor-huge",
      timestampMs: 1_764_000_000_000,
      points: [
        {
          name: "blob",
          value: 1,
          attributes: { padding: "y".repeat(MQTT_BATCH_MAX_BYTES + 10) },
        },
      ],
    };

    await Promise.all([
      add(PROJECT_A, reading("sensor-1", 1)),
      add(PROJECT_A, huge),
      add(PROJECT_A, reading("sensor-2", 2)),
    ]);

    expect(
      queued.map((job: QueuedJob) => {
        return job.publishes;
      }),
    ).toEqual([1, 1, 1]);
    expect(entriesOf(queued[1]!)).toEqual([buildOtlpResourceMetrics(huge)]);
  });

  test("two projects' publishes are two jobs", async () => {
    await Promise.all([
      add(PROJECT_A, reading("a", 1)),
      add(PROJECT_B, reading("b", 2)),
      add(PROJECT_A, reading("a2", 3)),
    ]);

    expect(
      queued
        .map((job: QueuedJob) => {
          return `${job.projectId}:${job.publishes}`;
        })
        .sort(),
    ).toEqual(
      [`${PROJECT_A.toString()}:2`, `${PROJECT_B.toString()}:1`].sort(),
    );
  });
});

describe("when a batch is queued", () => {
  test("a lone publish waits only until its batch is quiet, not its longest", async () => {
    MqttMetricsBatcher.maxWaitMs = 10_000;
    MqttMetricsBatcher.quietMs = 2;

    const startedAt: number = Date.now();
    await add(PROJECT_A, reading("sensor-1", 1));

    expect(Date.now() - startedAt).toBeLessThan(1_000);
    expect(queued).toHaveLength(1);
  });

  test("publishes that keep coming share a batch until its first has waited its longest", async () => {
    MqttMetricsBatcher.maxWaitMs = 120;
    MqttMetricsBatcher.quietMs = 40;

    const adds: Array<Promise<void>> = [];

    // One every 10 ms, never quiet for 40: 200 ms of them.
    for (let index: number = 0; index < 20; index++) {
      adds.push(add(PROJECT_A, reading(`sensor-${index}`, index)));
      await sleep(10);
    }

    await Promise.all(adds);

    // Held to 120 ms each: a few batches, not twenty, and not one.
    expect(queued.length).toBeGreaterThanOrEqual(2);
    expect(queued.length).toBeLessThanOrEqual(4);
    expect(
      queued.reduce((sum: number, job: QueuedJob) => {
        return sum + job.publishes;
      }, 0),
    ).toBe(20);
    // In order, across batches.
    expect(
      queued.flatMap((job: QueuedJob) => {
        return entriesOf(job);
      }),
    ).toEqual(
      Array.from({ length: 20 }, (_value: unknown, index: number) => {
        return buildOtlpResourceMetrics(reading(`sensor-${index}`, index));
      }),
    );
  });

  test("a publish that waits for its PUBACK before the next is answered a few ms after it comes, not after the longest wait", async () => {
    MqttMetricsBatcher.maxWaitMs = 1_000;
    MqttMetricsBatcher.quietMs = 2;

    const startedAt: number = Date.now();

    for (let index: number = 0; index < 20; index++) {
      await add(PROJECT_A, reading(`sensor-${index}`, index));
    }

    // Twenty in a row at the longest wait would be 20 seconds.
    expect(Date.now() - startedAt).toBeLessThan(2_000);
    expect(queued).toHaveLength(20);
  });

  test("with no wait at all, at the next turn of the event loop", async () => {
    MqttMetricsBatcher.maxWaitMs = 0;

    await Promise.all([
      add(PROJECT_A, reading("sensor-1", 1)),
      add(PROJECT_A, reading("sensor-2", 2)),
    ]);
    await add(PROJECT_A, reading("sensor-3", 3));

    expect(
      queued.map((job: QueuedJob) => {
        return job.publishes;
      }),
    ).toEqual([2, 1]);
  });
});

describe("each publish", () => {
  test("is answered only once its job is queued", async () => {
    holds = true;
    let isAnswered: boolean = false;

    const adding: Promise<void> = add(PROJECT_A, reading("sensor-1", 1)).then(
      () => {
        isAnswered = true;
      },
    );

    await sleep(60);
    expect(isAnswered).toBe(false);
    expect(MqttMetricsBatcher.getPendingBytes()).toBeGreaterThan(0);

    holds = false;
    releaseAll();
    await adding;
    expect(isAnswered).toBe(true);
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);
  });

  test("is refused with its job, with the queue's own error, when the queue cannot take it", async () => {
    const refused: Error = new Error("Redis is away");
    failure = refused;

    const results: Array<PromiseSettledResult<void>> = await Promise.allSettled(
      [add(PROJECT_A, reading("1", 1)), add(PROJECT_A, reading("2", 2))],
    );

    expect(results).toEqual([
      { status: "rejected", reason: refused },
      { status: "rejected", reason: refused },
    ]);
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);

    // The next batch is not held to the last one's failure.
    failure = null;
    await add(PROJECT_A, reading("3", 3));
    expect(queued).toHaveLength(1);
  });

  test("a failure that is not an Error is still a refusal", async () => {
    MqttMetricsBatcher.queue = (): Promise<void> => {
      return Promise.reject("nope");
    };

    await expect(add(PROJECT_A, reading("1", 1))).rejects.toThrow("nope");
  });

  test("is refused at once while this server's publishes waiting to be queued are at their bound", async () => {
    holds = true;
    MqttMetricsBatcher.maxWaitMs = 0;

    const entryBytes: number = Buffer.byteLength(
      entryJson(reading("sensor-1", 1)),
      "utf8",
    );
    const oneHolds: number = entryBytes + 64 + MQTT_PUBLISH_OVERHEAD_BYTES;

    // Room for three.
    MqttMetricsBatcher.maxPendingBytes = oneHolds * 3 + 10;

    const taken: Array<Promise<void>> = [
      add(PROJECT_A, reading("sensor-1", 1)),
      add(PROJECT_B, reading("sensor-1", 1)),
      add(PROJECT_A, reading("sensor-1", 1)),
    ];

    await expect(add(PROJECT_B, reading("sensor-1", 1))).rejects.toBeInstanceOf(
      MqttBatchFull,
    );
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(oneHolds * 3);

    // Once queued, there is room again.
    await sleep(10);
    holds = false;
    releaseAll();
    await Promise.all(taken);
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);

    await add(PROJECT_B, reading("sensor-1", 1));
    expect(
      queued.reduce((sum: number, job: QueuedJob) => {
        return sum + job.publishes;
      }, 0),
    ).toBe(4);
  });

  test("counts its packet, held until it is answered, against the bound", async () => {
    holds = true;

    const adding: Promise<void> = add(
      PROJECT_A,
      reading("sensor-1", 1),
      100_000,
    );

    expect(MqttMetricsBatcher.getPendingBytes()).toBe(
      Buffer.byteLength(entryJson(reading("sensor-1", 1)), "utf8") +
        100_000 +
        MQTT_PUBLISH_OVERHEAD_BYTES,
    );

    await sleep(30);
    holds = false;
    releaseAll();
    await adding;
  });

  test("larger than the bound on its own is still taken when nothing waits", async () => {
    MqttMetricsBatcher.maxPendingBytes = 10;

    await add(PROJECT_A, reading("sensor-1", 1));

    expect(queued).toHaveLength(1);
  });
});

describe("at shutdown", () => {
  test("every open batch is queued at once, and every batch being queued is waited for", async () => {
    MqttMetricsBatcher.maxWaitMs = 60_000;
    MqttMetricsBatcher.quietMs = 60_000;

    const answered: Array<string> = [];
    const adds: Array<Promise<void>> = [
      add(PROJECT_A, reading("a", 1)).then(() => {
        answered.push("a");
      }),
      add(PROJECT_B, reading("b", 2)).then(() => {
        answered.push("b");
      }),
    ];

    expect(MqttMetricsBatcher.getWaitingPublishes(PROJECT_A)).toBe(1);

    await MqttMetricsBatcher.flushAll();

    expect(queued).toHaveLength(2);
    await Promise.all(adds);
    expect(answered.sort()).toEqual(["a", "b"]);
    expect(MqttMetricsBatcher.getWaitingPublishes(PROJECT_A)).toBe(0);
    expect(MqttMetricsBatcher.getPendingBytes()).toBe(0);
  });

  test("waits for a batch already being queued", async () => {
    holds = true;
    MqttMetricsBatcher.maxWaitMs = 0;

    const adding: Promise<void> = add(PROJECT_A, reading("a", 1));
    await sleep(20);

    let isFlushed: boolean = false;
    const flushing: Promise<void> = MqttMetricsBatcher.flushAll().then(() => {
      isFlushed = true;
    });

    await sleep(20);
    expect(isFlushed).toBe(false);

    holds = false;
    releaseAll();
    await flushing;
    await adding;
    expect(queued).toHaveLength(1);
  });

  test("with nothing waiting, returns at once", async () => {
    await MqttMetricsBatcher.flushAll();
    expect(queued).toHaveLength(0);
  });
});
