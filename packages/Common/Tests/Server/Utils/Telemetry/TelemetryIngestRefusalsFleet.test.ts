import {
  TELEMETRY_INGEST_REFUSALS_INDEX_KEY,
  TELEMETRY_INGEST_REFUSALS_KEY_PREFIX,
  TELEMETRY_INGEST_REFUSALS_TTL_MS,
  TelemetryIngestRefusalsClient,
  TelemetryIngestRefusalsFleet,
  TelemetryIngestRefusalsWrite,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestRefusalsFleet";
import {
  getTelemetryIngestSheddingSignalSlug,
  STALE_AFTER_MS,
  TelemetryIngestSheddingSignal,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestShedding";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import {
  isTelemetryIngestRefusalSignal,
  TelemetryIngestRefusalSignal,
  TelemetryIngestRefusalsSnapshot,
} from "../../../../Types/Telemetry/TelemetryIngestRefusals";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHERE EACH PROCESS THAT TAKES TELEMETRY SAYS WHAT IT REFUSES (#12764):
 * its snapshot under its own key, which Valkey drops a minute after it was
 * last written, and its name in one set. A process that refuses nothing
 * writes nothing, and takes back what it wrote once it stops refusing.
 */

const FLOODING: string = "863451e2-ca8c-4511-9e8b-322596eea195";

// An in-memory Valkey with the commands the fleet sends, and a clock its expiries run on.
class FakeValkey implements TelemetryIngestRefusalsClient {
  public nowMs: number = 0;
  public failing: boolean = false;
  public commands: Array<string> = [];
  public values: Map<string, { value: string; expiresAtMs: number }> =
    new Map();
  public sets: Map<string, Set<string>> = new Map();

  public async set(
    key: string,
    value: string,
    mode: "PX",
    milliseconds: number,
  ): Promise<unknown> {
    this.check(`set ${key} ${mode} ${milliseconds}`);
    this.values.set(key, {
      value: value,
      expiresAtMs: this.nowMs + milliseconds,
    });
    return "OK";
  }

  public async del(...keys: Array<string>): Promise<unknown> {
    this.check(`del ${keys.join(" ")}`);
    for (const key of keys) {
      this.values.delete(key);
    }
    return keys.length;
  }

  public async sadd(key: string, ...members: Array<string>): Promise<unknown> {
    this.check(`sadd ${key}`);
    const set: Set<string> = this.sets.get(key) || new Set();
    members.forEach((member: string): void => {
      set.add(member);
    });
    this.sets.set(key, set);
    return members.length;
  }

  public async srem(key: string, ...members: Array<string>): Promise<unknown> {
    this.check(`srem ${key} ${members.join(" ")}`);
    members.forEach((member: string): void => {
      this.sets.get(key)?.delete(member);
    });
    return members.length;
  }

  public async smembers(key: string): Promise<Array<string>> {
    this.check(`smembers ${key}`);
    return Array.from(this.sets.get(key) || []);
  }

  public async mget(...keys: Array<string>): Promise<Array<string | null>> {
    this.check(`mget ${keys.length}`);
    return keys.map((key: string): string | null => {
      const entry: { value: string; expiresAtMs: number } | undefined =
        this.values.get(key);

      return entry && entry.expiresAtMs > this.nowMs ? entry.value : null;
    });
  }

  public async expire(key: string, seconds: number): Promise<unknown> {
    this.check(`expire ${key} ${seconds}`);
    return 1;
  }

  private check(command: string): void {
    if (this.failing) {
      throw new Error("Connection is closed.");
    }

    this.commands.push(command);
  }
}

function refusing(
  overrides: Partial<TelemetryIngestRefusalsWrite> = {},
): TelemetryIngestRefusalsWrite {
  return {
    readAt: Date.parse("2026-12-04T10:00:00Z"),
    projectQueueLimit: 10_000,
    valkeyMemoryLimitPercent: 85,
    isRefusingAll: false,
    usedMemoryInBytes: 100,
    maxMemoryInBytes: 1000,
    isQueueValkeySeparate: false,
    projects: [
      {
        projectId: FLOODING,
        signal: TelemetryIngestRefusalSignal.Metrics,
        estimatedQueuedBatches: 650_000,
      },
    ],
    ...overrides,
  };
}

const NOTHING: Partial<TelemetryIngestRefusalsWrite> = {
  isRefusingAll: false,
  projects: [],
};

let valkey: FakeValkey;

function fleet(name: string): TelemetryIngestRefusalsFleet {
  return new TelemetryIngestRefusalsFleet((): FakeValkey => {
    return valkey;
  }, name);
}

beforeEach(() => {
  valkey = new FakeValkey();
});

describe("what a process writes", () => {
  test("a process that refuses nothing writes nothing", async () => {
    await fleet("ingest-1:7").publish(refusing(NOTHING));

    expect(valkey.commands).toEqual([]);
  });

  test("a process that refuses writes its snapshot for a minute, under its own name", async () => {
    await fleet("ingest-1:7").publish(refusing());

    expect(valkey.commands).toEqual([
      `set ${TELEMETRY_INGEST_REFUSALS_KEY_PREFIX}ingest-1:7 PX ${TELEMETRY_INGEST_REFUSALS_TTL_MS}`,
      `sadd ${TELEMETRY_INGEST_REFUSALS_INDEX_KEY}`,
      `expire ${TELEMETRY_INGEST_REFUSALS_INDEX_KEY} 600`,
    ]);
    expect(
      JSON.parse(
        valkey.values.get(`${TELEMETRY_INGEST_REFUSALS_KEY_PREFIX}ingest-1:7`)!
          .value,
      ),
    ).toEqual({ ...refusing(), process: "ingest-1:7" });
  });

  test("once it refuses nothing it takes back what it wrote, and then writes nothing more", async () => {
    const pod: TelemetryIngestRefusalsFleet = fleet("ingest-1:7");

    await pod.publish(refusing());
    await pod.publish(refusing(NOTHING));

    expect(await pod.readSnapshots()).toEqual([]);
    expect(valkey.sets.get(TELEMETRY_INGEST_REFUSALS_INDEX_KEY)?.size).toBe(0);

    valkey.commands = [];
    await pod.publish(refusing(NOTHING));
    expect(valkey.commands).toEqual([]);
  });

  test("a write that fails never throws, and what it failed to take back it takes back at its next read", async () => {
    const pod: TelemetryIngestRefusalsFleet = fleet("ingest-1:7");

    await pod.publish(refusing());

    valkey.failing = true;
    await expect(pod.publish(refusing(NOTHING))).resolves.toBeUndefined();

    valkey.failing = false;
    await pod.publish(refusing(NOTHING));
    expect(await pod.readSnapshots()).toEqual([]);
  });

  test("without a connected Valkey nothing is written, and nothing thrown", async () => {
    const pod: TelemetryIngestRefusalsFleet = new TelemetryIngestRefusalsFleet(
      (): null => {
        return null;
      },
      "ingest-1:7",
    );

    await expect(pod.publish(refusing())).resolves.toBeUndefined();
    await expect(pod.readSnapshots()).rejects.toThrow(
      "Valkey is not connected.",
    );
  });
});

describe("what OneUptime Health reads", () => {
  test("every refusing process's snapshot", async () => {
    await fleet("ingest-1:7").publish(refusing());
    await fleet("ingest-2:7").publish(refusing({ isRefusingAll: true }));

    const snapshots: Array<TelemetryIngestRefusalsSnapshot> =
      await fleet("app-1:1").readSnapshots();

    expect(
      snapshots
        .map((snapshot: TelemetryIngestRefusalsSnapshot): string => {
          return `${snapshot.process} ${snapshot.isRefusingAll}`;
        })
        .sort(),
    ).toEqual(["ingest-1:7 false", "ingest-2:7 true"]);
  });

  test("a snapshot not written again for a minute is gone, and its process taken out of the set", async () => {
    await fleet("ingest-1:7").publish(refusing());
    valkey.nowMs = TELEMETRY_INGEST_REFUSALS_TTL_MS - 1;
    expect(await fleet("app-1:1").readSnapshots()).toHaveLength(1);

    valkey.nowMs = TELEMETRY_INGEST_REFUSALS_TTL_MS;
    expect(await fleet("app-1:1").readSnapshots()).toEqual([]);
    expect(valkey.sets.get(TELEMETRY_INGEST_REFUSALS_INDEX_KEY)?.size).toBe(0);
  });

  test("a value of another shape is not a refusal", async () => {
    await valkey.sadd(TELEMETRY_INGEST_REFUSALS_INDEX_KEY, "old:1");
    await valkey.set(
      `${TELEMETRY_INGEST_REFUSALS_KEY_PREFIX}old:1`,
      "{not json",
      "PX",
      60_000,
    );

    expect(await fleet("app-1:1").readSnapshots()).toEqual([]);
  });

  test("Valkey that cannot be read throws, so Health says it could not check", async () => {
    valkey.failing = true;

    await expect(fleet("app-1:1").readSnapshots()).rejects.toThrow(
      "Connection is closed.",
    );
  });
});

describe("held together with TelemetryIngestShedding", () => {
  test("a snapshot counts exactly as long as a process decides by one read", () => {
    expect(TELEMETRY_INGEST_REFUSALS_TTL_MS).toBe(STALE_AFTER_MS);
  });

  test.each<[TelemetryIngestSheddingSignal]>([
    [ProductType.Logs],
    [ProductType.Traces],
    [ProductType.Metrics],
    [ProductType.Profiles],
    [ProductType.SecurityEvents],
    [ProductType.SessionReplay],
    ["product-analytics-events"],
    ["kubernetes-cost"],
  ])(
    "the slug of %s is a signal a refusal names",
    (signal: TelemetryIngestSheddingSignal) => {
      expect(
        isTelemetryIngestRefusalSignal(
          getTelemetryIngestSheddingSignalSlug(signal),
        ),
      ).toBe(true);
    },
  );
});
