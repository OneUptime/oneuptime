import IngestSnapshotThrottle, {
  INGEST_SNAPSHOT_THROTTLE_ENV,
  SnapshotThrottleSelection,
} from "../../FeatureSet/Telemetry/Utils/IngestSnapshotThrottle";
import OtelMetricsIngestService from "../../FeatureSet/Telemetry/Services/OtelMetricsIngestService";
import Redis from "Common/Server/Infrastructure/Redis";
import VMwareResourceService, {
  ParsedVMwareResource,
  VMwareResourceLatestMetric,
} from "Common/Server/Services/VMwareResourceService";
import VMwareVCenterService from "Common/Server/Services/VMwareVCenterService";
import {
  VMwareResourceBufferEntry,
  VMwareVCenterSnapshotBufferEntry,
} from "Common/Server/Utils/Telemetry/VMwareSnapshotScan";
import { VMwareResourceKind } from "Common/Types/Monitor/MonitorStepVMwareMonitor";
import ObjectID from "Common/Types/ObjectID";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The snapshot throttle's round trips and windows (#12361).
 *
 *   - A batch's checks are one round trip to Valkey: the L1 answers first,
 *     and the rest are claimed in one pipeline. A failed write lets go of
 *     its claims in one more.
 *   - A namespace may take its own window. An entity this pod wrote stays
 *     in its L1 for the window; one another pod claimed, for half of it.
 *   - A window of a third of a stale threshold never lets an unchanged
 *     live row go unwritten for the threshold, whatever the collection
 *     interval, with one pod or two.
 *   - VMware's inventory rows take that window, 5 minutes by default; a
 *     power state change is upserted on the first collection that carries
 *     it, and the latest-metric mirror still takes every collection.
 *
 * Valkey is an in-memory fake that keeps time with the test's clock and
 * counts round trips: each command sent on its own, and each pipeline.
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: {
      addJob: jest.fn(),
    },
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
    default: {
      hash: jest.fn(),
      verify: jest.fn(),
      generateSalt: jest.fn(),
      needsUpgrade: jest.fn(),
      applyPepper: jest.fn(),
    },
  };
});

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const START_MS: number = 1_800_000_000_000;

let now: number = START_MS;

interface FakeKey {
  value: string;
  expiresAt: number;
}

type PipelineResult = Array<[Error | null, unknown]>;

interface FakePipeline {
  eval: (
    script: string,
    keyCount: number,
    key: string,
    value: string,
    seconds: string,
  ) => FakePipeline;
  del: (key: string) => FakePipeline;
  exec: () => Promise<PipelineResult>;
}

class FakeValkey {
  public status: string = "ready";
  public roundTrips: number = 0;
  public scripts: number = 0;
  public failNext: boolean = false;
  public readonly keys: Map<string, FakeKey> = new Map<string, FakeKey>();

  // A key is gone once its time has passed, as Valkey's keyIsExpired.
  public read(key: string): FakeKey | undefined {
    const held: FakeKey | undefined = this.keys.get(key);

    if (held && now > held.expiresAt) {
      this.keys.delete(key);
      return undefined;
    }

    return held;
  }

  private compareAndSet(key: string, value: string, seconds: string): number {
    this.scripts++;
    const held: FakeKey | undefined = this.read(key);

    if (held && held.value === value) {
      return 0;
    }

    this.keys.set(key, {
      value,
      expiresAt: now + Number(seconds) * SECOND,
    });
    return 1;
  }

  private send(): void {
    this.roundTrips++;

    if (this.failNext) {
      this.failNext = false;
      throw new Error("Valkey went away");
    }
  }

  public async eval(
    _script: string,
    _keyCount: number,
    key: string,
    value: string,
    seconds: string,
  ): Promise<number> {
    this.send();
    return this.compareAndSet(key, value, seconds);
  }

  public async del(key: string): Promise<number> {
    this.send();
    return this.keys.delete(key) ? 1 : 0;
  }

  public pipeline(): FakePipeline {
    const commands: Array<() => unknown> = [];
    const pipeline: FakePipeline = {
      eval: (
        _script: string,
        _keyCount: number,
        key: string,
        value: string,
        seconds: string,
      ): FakePipeline => {
        commands.push((): unknown => {
          return this.compareAndSet(key, value, seconds);
        });
        return pipeline;
      },
      del: (key: string): FakePipeline => {
        commands.push((): unknown => {
          return this.keys.delete(key) ? 1 : 0;
        });
        return pipeline;
      },
      exec: async (): Promise<PipelineResult> => {
        this.send();
        return commands.map((command: () => unknown): [null, unknown] => {
          return [null, command()];
        });
      },
    };
    return pipeline;
  }
}

let valkey: FakeValkey = new FakeValkey();

interface Thing {
  key: string;
  state: string;
}

function things(count: number, state: string = "on"): Array<Thing> {
  return Array.from(
    { length: count },
    (_value: unknown, index: number): Thing => {
      return { key: `thing-${index}`, state };
    },
  );
}

async function select(
  items: Array<Thing>,
  options: { namespace?: string; windowMs?: number } = {},
): Promise<SnapshotThrottleSelection<Thing>> {
  return IngestSnapshotThrottle.filterDueItems({
    namespace: options.namespace || "things",
    windowMs: options.windowMs,
    items,
    getEntityKey: (thing: Thing): string => {
      return thing.key;
    },
    getFingerprint: (thing: Thing): string => {
      return IngestSnapshotThrottle.computeFingerprint([thing.state]);
    },
  });
}

function dueKeys(selection: SnapshotThrottleSelection<Thing>): Array<string> {
  return selection.dueItems.map((thing: Thing): string => {
    return thing.key;
  });
}

/*
 * One process holds one L1, so a second pod is the same process with its
 * L1 emptied: what it knows is only what Valkey holds.
 */
function switchPods(): void {
  IngestSnapshotThrottle.reset();
}

let previousThrottle: string | undefined;
let previousStaleMinutes: string | undefined;

beforeEach(() => {
  previousThrottle = process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
  previousStaleMinutes = process.env["VMWARE_INVENTORY_STALE_MINUTES"];
  process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "60000";
  delete process.env["VMWARE_INVENTORY_STALE_MINUTES"];

  now = START_MS;
  valkey = new FakeValkey();
  IngestSnapshotThrottle.reset();

  jest.spyOn(Date, "now").mockImplementation((): number => {
    return now;
  });
  jest.spyOn(Redis, "isConnected").mockImplementation((): boolean => {
    return valkey.status === "ready";
  });
  jest
    .spyOn(Redis, "getClient")
    .mockImplementation((): ReturnType<typeof Redis.getClient> => {
      return valkey as unknown as ReturnType<typeof Redis.getClient>;
    });
});

afterEach(() => {
  if (previousThrottle === undefined) {
    delete process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
  } else {
    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = previousThrottle;
  }

  if (previousStaleMinutes === undefined) {
    delete process.env["VMWARE_INVENTORY_STALE_MINUTES"];
  } else {
    process.env["VMWARE_INVENTORY_STALE_MINUTES"] = previousStaleMinutes;
  }

  IngestSnapshotThrottle.reset();
  jest.restoreAllMocks();
});

describe("a batch's checks", () => {
  test("are one round trip for 500 entities, and none for the entities this pod has just written", async () => {
    const batch: Array<Thing> = things(500);

    const first: SnapshotThrottleSelection<Thing> = await select(batch);

    expect(first.dueItems).toHaveLength(500);
    expect(valkey.roundTrips).toBe(1);
    expect(valkey.scripts).toBe(500);

    first.commit();
    now += 10 * SECOND;
    const second: SnapshotThrottleSelection<Thing> = await select(batch);

    expect(second.dueItems).toHaveLength(0);
    expect(valkey.roundTrips).toBe(1);
  });

  test("are one round trip on a pod that did not write them, which then knows them without asking", async () => {
    const batch: Array<Thing> = things(500);
    (await select(batch)).commit();

    switchPods();
    now += 10 * SECOND;
    const seen: SnapshotThrottleSelection<Thing> = await select(batch);

    expect(seen.dueItems).toHaveLength(0);
    expect(valkey.roundTrips).toBe(2);

    now += 10 * SECOND;
    expect((await select(batch)).dueItems).toHaveLength(0);
    expect(valkey.roundTrips).toBe(2);
  });

  test("send only the entities the L1 does not know: one changed among 500 is one script, and due", async () => {
    const batch: Array<Thing> = things(500);
    (await select(batch)).commit();
    const scriptsBefore: number = valkey.scripts;

    batch[42] = { key: "thing-42", state: "off" };
    now += 10 * SECOND;
    const changed: SnapshotThrottleSelection<Thing> = await select(batch);

    expect(dueKeys(changed)).toEqual(["thing-42"]);
    expect(valkey.roundTrips).toBe(2);
    expect(valkey.scripts - scriptsBefore).toBe(1);
  });

  test("of one entity sent twice in a batch: the first is due and the second is not, as one by one", async () => {
    const batch: Array<Thing> = [
      { key: "thing-0", state: "on" },
      { key: "thing-0", state: "on" },
    ];

    expect((await select(batch)).dueItems).toHaveLength(1);
  });

  test("let go of a failed write's claims in one round trip, so the next batch writes every entity again", async () => {
    const batch: Array<Thing> = things(300);
    const failed: SnapshotThrottleSelection<Thing> = await select(batch);

    await failed.release();

    expect(valkey.roundTrips).toBe(2);
    expect(valkey.keys.size).toBe(0);
    expect((await select(batch)).dueItems).toHaveLength(300);
  });

  test("without Valkey, make no round trip: every entity the L1 does not know is due", async () => {
    valkey.status = "end";
    const batch: Array<Thing> = things(50);

    const first: SnapshotThrottleSelection<Thing> = await select(batch);
    expect(first.dueItems).toHaveLength(50);
    first.commit();

    expect((await select(batch)).dueItems).toHaveLength(0);
    expect(valkey.roundTrips).toBe(0);
  });

  test("when Valkey fails part way, every entity the L1 does not know is due", async () => {
    valkey.failNext = true;

    expect((await select(things(50))).dueItems).toHaveLength(50);
    expect(valkey.roundTrips).toBe(1);
  });

  test("of one entity are one script, as before", async () => {
    expect((await select(things(1))).dueItems).toHaveLength(1);
    expect(valkey.roundTrips).toBe(1);
    expect(valkey.scripts).toBe(1);
  });
});

describe("a namespace's own window", () => {
  test("keeps an unchanged entity unwritten for the window, not the global 60 seconds", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0);
    const thing: Array<Thing> = things(1);
    (await select(thing, { windowMs: 5 * MINUTE })).commit();

    for (const minutes of [1, 2, 4, 5]) {
      now = START_MS + minutes * MINUTE;
      expect((await select(thing, { windowMs: 5 * MINUTE })).dueItems).toEqual(
        [],
      );
    }
    // The L1 answered every one of them.
    expect(valkey.roundTrips).toBe(1);

    now = START_MS + 5 * MINUTE + SECOND;
    expect(
      (await select(thing, { windowMs: 5 * MINUTE })).dueItems,
    ).toHaveLength(1);
  });

  test("lets a changed entity through at once", async () => {
    (await select(things(1), { windowMs: 5 * MINUTE })).commit();

    now += 30 * SECOND;

    expect(
      (await select(things(1, "off"), { windowMs: 5 * MINUTE })).dueItems,
    ).toHaveLength(1);
  });

  test("claims in Valkey for the window and up to a quarter more", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0.999);
    (await select(things(1), { windowMs: 5 * MINUTE })).commit();

    const held: FakeKey | undefined = Array.from(valkey.keys.values())[0];

    expect(held?.expiresAt).toBe(START_MS + Math.ceil(300 * 1.24975) * SECOND);

    // Another pod finds it claimed until then.
    switchPods();
    now = START_MS + 6 * MINUTE;
    expect(
      (await select(things(1), { windowMs: 5 * MINUTE })).dueItems,
    ).toHaveLength(0);
  });

  test("leaves the other namespaces on the global window", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0);
    (await select(things(1), { namespace: "other" })).commit();

    now += 61 * SECOND;

    expect(
      (await select(things(1), { namespace: "other" })).dueItems,
    ).toHaveLength(1);
  });

  test("keeps an entity another pod claimed in this pod's L1 for half the window, so this pod writes it soon after the claim runs out", async () => {
    jest.spyOn(Math, "random").mockReturnValue(0.999);
    const window: number = 5 * MINUTE;
    (await select(things(1), { windowMs: window })).commit();
    const claimRunsOut: number = START_MS + Math.ceil(300 * 1.24975) * SECOND;

    switchPods();
    now = START_MS + 6 * MINUTE;
    expect((await select(things(1), { windowMs: window })).dueItems).toEqual(
      [],
    );
    const roundTrips: number = valkey.roundTrips;

    now = START_MS + 6 * MINUTE + window / 2;
    expect((await select(things(1), { windowMs: window })).dueItems).toEqual(
      [],
    );
    expect(valkey.roundTrips).toBe(roundTrips);

    now = START_MS + 6 * MINUTE + window / 2 + SECOND;
    expect(now).toBeGreaterThan(claimRunsOut);
    expect(
      (await select(things(1), { windowMs: window })).dueItems,
    ).toHaveLength(1);
  });

  test("is turned off with the throttle: INGEST_SNAPSHOT_THROTTLE_MS=0, or a test run that leaves it unset", () => {
    expect(IngestSnapshotThrottle.getWindowMs(5 * MINUTE)).toBe(5 * MINUTE);
    expect(IngestSnapshotThrottle.getWindowMs()).toBe(MINUTE);
    expect(IngestSnapshotThrottle.getWindowMs(0)).toBe(MINUTE);
    expect(IngestSnapshotThrottle.getWindowMs(-1)).toBe(MINUTE);
    expect(IngestSnapshotThrottle.getWindowMs(Number.NaN)).toBe(MINUTE);

    process.env[INGEST_SNAPSHOT_THROTTLE_ENV] = "0";
    expect(IngestSnapshotThrottle.getWindowMs(5 * MINUTE)).toBe(0);

    delete process.env[INGEST_SNAPSHOT_THROTTLE_ENV];
    expect(IngestSnapshotThrottle.getWindowMs(5 * MINUTE)).toBe(0);
  });

  test("for a stale threshold is a third of it", () => {
    expect(IngestSnapshotThrottle.getWindowForStaleThresholdMs(15)).toBe(
      5 * MINUTE,
    );
    expect(IngestSnapshotThrottle.getWindowForStaleThresholdMs(5)).toBe(
      100 * SECOND,
    );
    expect(IngestSnapshotThrottle.getWindowForStaleThresholdMs(0)).toBe(0);
    expect(
      IngestSnapshotThrottle.getWindowForStaleThresholdMs(Number.NaN),
    ).toBe(0);
  });
});

describe("a window of a third of the stale threshold", () => {
  /*
   * An unchanged entity, collected every `interval`. The first collection
   * lands on one pod, and with `allOnOtherPod` every later one on another:
   * the pod that never wrote it, which learns of the claim only from
   * Valkey. Returns the gaps between its writes.
   */
  async function writeGaps(data: {
    staleMinutes: number;
    intervalMs: number;
    random: number;
    allOnOtherPod: boolean;
  }): Promise<Array<number>> {
    IngestSnapshotThrottle.reset();
    valkey = new FakeValkey();
    jest.spyOn(Math, "random").mockReturnValue(data.random);
    const windowMs: number =
      IngestSnapshotThrottle.getWindowForStaleThresholdMs(data.staleMinutes);
    const writes: Array<number> = [];
    const end: number = START_MS + 4 * data.staleMinutes * MINUTE;

    for (let at: number = START_MS; at <= end; at += data.intervalMs) {
      now = at;
      const selection: SnapshotThrottleSelection<Thing> = await select(
        things(1),
        { windowMs },
      );

      if (selection.dueItems.length > 0) {
        selection.commit();
        writes.push(at);
      }

      if (data.allOnOtherPod && at === START_MS) {
        switchPods();
      }
    }

    return writes.slice(1).map((at: number, index: number): number => {
      return at - writes[index]!;
    });
  }

  test("never leaves an unchanged entity unwritten for the threshold, and never writes it twice within the window, at any collection interval, with one pod or two", async () => {
    let checked: number = 0;

    for (const staleMinutes of [5, 15]) {
      const threshold: number = staleMinutes * MINUTE;
      const windowMs: number =
        IngestSnapshotThrottle.getWindowForStaleThresholdMs(staleMinutes);

      for (
        let intervalMs: number = 10 * SECOND;
        intervalMs <= threshold * 0.6;
        intervalMs += 10 * SECOND
      ) {
        for (const random of [0, 0.5, 0.999]) {
          for (const allOnOtherPod of [false, true]) {
            const gaps: Array<number> = await writeGaps({
              staleMinutes,
              intervalMs,
              random,
              allOnOtherPod,
            });

            expect(gaps.length).toBeGreaterThan(0);
            for (const gap of gaps) {
              // At most 2.5 windows: five sixths of the threshold.
              expect(gap).toBeLessThanOrEqual((threshold * 5) / 6);
              expect(gap).toBeGreaterThanOrEqual(windowMs);
            }
            checked++;
          }
        }
      }
    }

    // 18 intervals for 5 minutes and 54 for 15, 3 jitters, 1 pod or 2.
    expect(checked).toBe((18 + 54) * 3 * 2);
  });

  test("would not hold if another pod's claim stayed in the L1 for the whole window: the gap reaches the threshold", async () => {
    /*
     * What claimSeenL1Ms prevents, worked through by hand: a 15-minute
     * threshold, a 5-minute window, a claim that lives 6 minutes 15
     * seconds, collections every 4 minutes 55 seconds, all on the other
     * pod after the first. Seen at 4:55 with an L1 of a whole window, the
     * entity is next asked about at 14:45, a gap of 98% of the threshold.
     * With half a window it is asked about, and written, at 9:50.
     */
    const gaps: Array<number> = await writeGaps({
      staleMinutes: 15,
      intervalMs: 4 * MINUTE + 55 * SECOND,
      random: 0.999,
      allOnOtherPod: true,
    });

    expect(gaps[0]).toBe(2 * (4 * MINUTE + 55 * SECOND));
  });
});

/* eslint-disable @typescript-eslint/no-explicit-any */
const metricsService: Record<string, any> =
  OtelMetricsIngestService as unknown as Record<string, any>;
/* eslint-enable @typescript-eslint/no-explicit-any */

const PROJECT_ID: ObjectID = ObjectID.generate();
const VCENTER_ID: string = ObjectID.generate().toString();

function vmwareEntry(data: {
  kind: VMwareResourceKind;
  externalId: string;
  poweredOn?: boolean;
  observedAt: Date;
}): VMwareResourceBufferEntry {
  const isVm: boolean = data.kind === VMwareResourceKind.VirtualMachine;
  return {
    kind: data.kind,
    externalId: data.externalId,
    name: `${data.kind}-${data.externalId}`,
    datacenterName: "dc-1",
    clusterName: "cluster-1",
    hostName: isVm ? "esxi-1" : null,
    resourcePoolName: null,
    resourcePoolPath: null,
    virtualAppName: null,
    vmInstanceUuid: null,
    isTemplate: isVm ? false : null,
    sawCpuMetric: data.poweredOn === true,
    sawNonCpuMetric: true,
    latestCpuPercent: data.poweredOn ? 20 + (now % 7) : null,
    latestCpuMhz: null,
    cpuCapacityMhz: null,
    cpuEffectiveMhz: null,
    latestMemoryBytes: null,
    maxMemoryBytes: null,
    memoryEffectiveBytes: null,
    latestMemoryPercent: null,
    diskUsedBytes: null,
    diskAvailableBytes: null,
    latestDiskPercent: null,
    cpuReadinessPercent: null,
    memoryBalloonedBytes: null,
    memorySwappedBytes: null,
    memorySwapOutBytesPerSecond: null,
    memorySwapInBytesPerSecond: null,
    hostCount: null,
    effectiveHostCount: null,
    poweredOnHostCount: null,
    vmCount: null,
    poweredOnVmCount: null,
    vmTemplateCount: null,
    datastoreCount: null,
    clusterCount: null,
    notRespondingHostCount: null,
    standbyHostCount: null,
    criticalHostCount: null,
    warningHostCount: null,
    criticalVmCount: null,
    criticalClusterCount: null,
    observedAt: data.observedAt,
  };
}

describe("VMware's inventory rows, collected every 2 minutes", () => {
  interface Upsert {
    at: number;
    resources: Array<ParsedVMwareResource>;
  }

  interface Mirror {
    at: number;
    metrics: Array<VMwareResourceLatestMetric>;
  }

  let upserts: Array<Upsert> = [];
  let mirrors: Array<Mirror> = [];
  let upsertFails: boolean = false;
  let mirrorFails: boolean = false;

  beforeEach(() => {
    upserts = [];
    mirrors = [];
    upsertFails = false;
    mirrorFails = false;

    jest
      .spyOn(VMwareResourceService, "bulkUpsert")
      .mockImplementation(
        async (data: {
          resources: Array<ParsedVMwareResource>;
        }): Promise<void> => {
          if (upsertFails) {
            throw new Error("postgres down");
          }
          upserts.push({ at: now, resources: data.resources });
        },
      );
    jest
      .spyOn(VMwareResourceService, "bulkUpdateLatestMetrics")
      .mockImplementation(
        async (data: {
          metrics: Array<VMwareResourceLatestMetric>;
        }): Promise<[]> => {
          if (mirrorFails) {
            throw new Error("postgres down");
          }
          mirrors.push({ at: now, metrics: data.metrics });
          return [];
        },
      );
    jest
      .spyOn(VMwareVCenterService, "updateLastSeen")
      .mockResolvedValue(undefined as never);
  });

  const VMS: Array<string> = ["vm-1", "vm-2", "vm-3"];

  async function collect(
    poweredOff: ReadonlySet<string> = new Set<string>(),
  ): Promise<void> {
    const observedAt: Date = new Date(now);
    const byKey: Map<string, VMwareResourceBufferEntry> = new Map<
      string,
      VMwareResourceBufferEntry
    >();

    for (const vm of VMS) {
      byKey.set(
        `VirtualMachine:${vm}`,
        vmwareEntry({
          kind: VMwareResourceKind.VirtualMachine,
          externalId: vm,
          poweredOn: !poweredOff.has(vm),
          observedAt,
        }),
      );
    }
    byKey.set(
      "Host:host-1",
      vmwareEntry({
        kind: VMwareResourceKind.Host,
        externalId: "host-1",
        observedAt,
      }),
    );

    const snapshot: VMwareVCenterSnapshotBufferEntry = {
      sawDatacenter: false,
      sawCluster: false,
      sawHost: true,
      sawVirtualMachine: true,
      sawDatastore: false,
      sawResourcePool: false,
    };

    await metricsService["flushVMwareSnapshotBuffers"]({
      projectId: PROJECT_ID,
      resourceBuffer: new Map([[VCENTER_ID, byKey]]),
      vcenterBuffer: new Map([[VCENTER_ID, snapshot]]),
    });
  }

  function upsertTimesOf(externalId: string): Array<number> {
    return upserts
      .filter((upsert: Upsert): boolean => {
        return upsert.resources.some((r: ParsedVMwareResource): boolean => {
          return r.externalId === externalId;
        });
      })
      .map((upsert: Upsert): number => {
        return upsert.at;
      });
  }

  test("are upserted at most once in 5 minutes while nothing changes, never leave the 15-minute cleanup a live row, and the mirror takes every collection", async () => {
    for (let minute: number = 0; minute <= 120; minute += 2) {
      now = START_MS + minute * MINUTE;
      await collect();
    }

    // 61 collections: every one mirrored every part.
    expect(mirrors).toHaveLength(61);
    for (const mirror of mirrors) {
      expect(mirror.metrics).toHaveLength(4);
    }

    for (const part of [...VMS, "host-1"]) {
      const times: Array<number> = upsertTimesOf(part);
      expect(times[0]).toBe(START_MS);
      expect(times.length).toBeLessThanOrEqual(Math.ceil(120 / 5) + 1);
      expect(times.length).toBeLessThan(61 / 2);

      for (let index: number = 1; index < times.length; index++) {
        const gap: number = times[index]! - times[index - 1]!;
        expect(gap).toBeGreaterThanOrEqual(5 * MINUTE);
        expect(gap).toBeLessThanOrEqual(12.5 * MINUTE);
      }
      // No live row ever older than the threshold when the cleanup looks.
      expect(START_MS + 120 * MINUTE - times[times.length - 1]!).toBeLessThan(
        15 * MINUTE,
      );
    }
  });

  test("a power state change is upserted on the first collection that carries it, and only that VM's row", async () => {
    now = START_MS;
    await collect();
    now = START_MS + 2 * MINUTE;
    await collect();
    expect(upserts).toHaveLength(1);

    now = START_MS + 4 * MINUTE;
    await collect(new Set<string>(["vm-2"]));

    expect(upserts).toHaveLength(2);
    expect(upserts[1]!.at).toBe(START_MS + 4 * MINUTE);
    expect(
      upserts[1]!.resources.map(
        (r: ParsedVMwareResource): Array<string | boolean | null> => {
          return [r.externalId, r.isPoweredOn];
        },
      ),
    ).toEqual([["vm-2", false]]);
    expect(mirrors[2]!.metrics).toHaveLength(4);
  });

  test("a failed upsert lets go of its claims, and the next collection upserts every part and mirrors them", async () => {
    now = START_MS;
    upsertFails = true;
    await collect();
    expect(mirrors).toHaveLength(0);

    now = START_MS + 2 * MINUTE;
    upsertFails = false;
    await collect();

    expect(upserts).toHaveLength(1);
    expect(upserts[0]!.at).toBe(START_MS + 2 * MINUTE);
    expect(upserts[0]!.resources).toHaveLength(4);
    expect(mirrors).toHaveLength(1);
  });

  test("a failed mirror is written by the next collection, and leaves the inventory rows on their window", async () => {
    now = START_MS;
    await collect();

    now = START_MS + 2 * MINUTE;
    mirrorFails = true;
    await collect();

    now = START_MS + 4 * MINUTE;
    mirrorFails = false;
    await collect();

    expect(upserts).toHaveLength(1);
    expect(
      mirrors.map((mirror: Mirror): number => {
        return mirror.at;
      }),
    ).toEqual([START_MS, START_MS + 4 * MINUTE]);
    expect(mirrors[1]!.metrics).toHaveLength(4);
  });

  test("follow VMWARE_INVENTORY_STALE_MINUTES: a 6-minute threshold upserts at least every 4 minutes", async () => {
    process.env["VMWARE_INVENTORY_STALE_MINUTES"] = "6";

    for (let minute: number = 0; minute <= 60; minute += 2) {
      now = START_MS + minute * MINUTE;
      await collect();
    }

    const times: Array<number> = upsertTimesOf("vm-1");
    for (let index: number = 1; index < times.length; index++) {
      expect(times[index]! - times[index - 1]!).toBeLessThanOrEqual(4 * MINUTE);
    }
  });

  test("with the throttle off (a test run that sets nothing), every collection upserts, as before", async () => {
    delete process.env[INGEST_SNAPSHOT_THROTTLE_ENV];

    for (let minute: number = 0; minute <= 10; minute += 2) {
      now = START_MS + minute * MINUTE;
      await collect();
    }

    expect(upserts).toHaveLength(6);
    expect(mirrors).toHaveLength(6);
  });
});
