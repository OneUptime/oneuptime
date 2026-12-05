import Redis, { ClientType } from "../../../../Server/Infrastructure/Redis";
import logger from "../../../../Server/Utils/Logger";
import SnmpTrapReceiverReplicaReports, {
  MAX_SNMP_TRAP_RECEIVER_REPLICAS,
  SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS,
  SNMP_TRAP_RECEIVER_REPLICA_REPORTS_EXPIRE_SECONDS,
  getReplicaReportsKey,
  readReplicaReport,
  writeReplicaReport,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverReplicaReports";
import ObjectID from "../../../../Types/ObjectID";
import SnmpTrapReceiverUtil, {
  SnmpTrapReceiverReport,
  SnmpTrapRefusal,
  SnmpTrapRefusalReason,
} from "../../../../Types/Probe/SnmpTrapReceiver";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * Each replica of a probe reports its own trap receiver every thirty
 * seconds, and sees only the traps that reach it. Its latest report is kept
 * in Valkey beside its probe's other replicas', and the probe's report is
 * theirs together - so the probe's page no longer shows one replica's
 * refusals, then another's.
 */

const PROBE_ID: ObjectID = new ObjectID("11050000-0000-4000-8000-00000000aaaa");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "11050000-0000-4000-8000-00000000bbbb",
);
const NOW: Date = new Date("2026-11-24T12:00:00.000Z");

function at(secondsAfterNow: number): Date {
  return new Date(NOW.getTime() + secondsAfterNow * 1000);
}

function refusal(data: Partial<SnmpTrapRefusal> = {}): SnmpTrapRefusal {
  return {
    sourceAddress: "10.20.0.5",
    reason: SnmpTrapRefusalReason.UnknownUser,
    userName: "san-monitor",
    count: 1,
    firstSeenAt: "2026-11-24T10:00:00.000Z",
    lastSeenAt: "2026-11-24T11:00:00.000Z",
    ...data,
  };
}

function report(
  data: Partial<SnmpTrapReceiverReport> = {},
): SnmpTrapReceiverReport {
  return {
    isEnabled: true,
    port: 162,
    engineId: "8000B98380A1B2C3D4E5F60718293A4B",
    userCount: 2,
    refusals: [],
    ...data,
  };
}

// Valkey's hashes, as the store uses them.
class FakeValkey {
  public readonly hashes: Map<string, Map<string, string>> = new Map();
  public readonly expirations: Map<string, number> = new Map();
  public readonly calls: Array<string> = [];
  public failing: string | null = null;

  public async hset(
    key: string,
    field: string,
    value: string,
  ): Promise<number> {
    this.call("hset");
    const hash: Map<string, string> = this.hashes.get(key) || new Map();
    hash.set(field, value);
    this.hashes.set(key, hash);
    return 1;
  }

  public async expire(key: string, seconds: number): Promise<number> {
    this.call("expire");
    this.expirations.set(key, seconds);
    return 1;
  }

  public async hgetall(key: string): Promise<Record<string, string>> {
    this.call("hgetall");
    return Object.fromEntries(this.hashes.get(key) || new Map());
  }

  public async hdel(key: string, ...fields: Array<string>): Promise<number> {
    this.call("hdel");
    let deleted: number = 0;

    for (const field of fields) {
      if (this.hashes.get(key)?.delete(field)) {
        deleted++;
      }
    }

    return deleted;
  }

  // A replica's report as some other App process kept it.
  public keep(data: {
    probeId?: ObjectID;
    instanceId: string;
    report: SnmpTrapReceiverReport;
    at: Date;
  }): void {
    const key: string = getReplicaReportsKey(data.probeId || PROBE_ID);
    const hash: Map<string, string> = this.hashes.get(key) || new Map();
    hash.set(
      data.instanceId,
      writeReplicaReport({
        reportedAtMs: data.at.getTime(),
        report: data.report,
      }),
    );
    this.hashes.set(key, hash);
  }

  public fields(probeId: ObjectID = PROBE_ID): Array<string> {
    return Array.from(
      this.hashes.get(getReplicaReportsKey(probeId))?.keys() || [],
    ).sort();
  }

  private call(name: string): void {
    this.calls.push(name);

    if (this.failing === name) {
      throw new Error(`${name} failed`);
    }
  }
}

let valkey: FakeValkey;
let isConnected: boolean;
let warn: ReturnType<typeof jest.spyOn>;

function combine(data: {
  instanceId: string | null;
  report: SnmpTrapReceiverReport;
  probeId?: ObjectID;
  now?: Date;
}): Promise<SnmpTrapReceiverReport> {
  return SnmpTrapReceiverReplicaReports.combine({
    probeId: data.probeId || PROBE_ID,
    instanceId: data.instanceId,
    report: data.report,
    now: data.now || NOW,
  });
}

beforeEach(() => {
  valkey = new FakeValkey();
  isConnected = true;

  jest.spyOn(Redis, "isConnected").mockImplementation(() => {
    return isConnected;
  });
  jest.spyOn(Redis, "getClient").mockImplementation(() => {
    return valkey as unknown as ClientType;
  });
  warn = jest.spyOn(logger, "warn").mockImplementation(() => {
    return undefined as never;
  });
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a probe that says which replica it is", () => {
  test("its first replica's report is the probe's, kept under the probe by replica", async () => {
    const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

    await expect(
      combine({ instanceId: "replica-a", report: own }),
    ).resolves.toEqual(own);

    expect(valkey.fields()).toEqual(["replica-a"]);
    expect(
      readReplicaReport(
        valkey.hashes.get(getReplicaReportsKey(PROBE_ID))!.get("replica-a"),
      ),
    ).toEqual({ reportedAtMs: NOW.getTime(), report: own });
  });

  test("the probe's replicas' reports are kept a while after the last of them, then go", async () => {
    await combine({ instanceId: "replica-a", report: report() });

    expect(valkey.expirations.get(getReplicaReportsKey(PROBE_ID))).toBe(
      SNMP_TRAP_RECEIVER_REPLICA_REPORTS_EXPIRE_SECONDS,
    );
  });

  test("two replicas: each one's report is the probe's together, whichever reported last", async () => {
    const fromA: SnmpTrapReceiverReport = report({
      lastReceivedAt: "2026-11-24T11:58:00.000Z",
      refusals: [refusal({ count: 3 })],
    });
    const fromB: SnmpTrapReceiverReport = report({
      lastReceivedAt: "2026-11-24T11:59:00.000Z",
      refusals: [
        refusal({ count: 2, lastSeenAt: "2026-11-24T11:30:00.000Z" }),
        refusal({
          sourceAddress: "10.20.0.9",
          reason: SnmpTrapRefusalReason.WrongDigest,
        }),
      ],
    });

    await combine({ instanceId: "replica-a", report: fromA, now: at(0) });
    const afterB: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-b",
      report: fromB,
      now: at(1),
    });
    const afterA: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: fromA,
      now: at(30),
    });

    const together: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      fromB,
      fromA,
    ]);

    expect(afterB).toEqual(together);
    expect(afterA.refusals).toEqual(together.refusals);
    expect(afterA.lastReceivedAt).toBe("2026-11-24T11:59:00.000Z");
    expect(SnmpTrapReceiverUtil.countRefused(afterA.refusals)).toBe(6);
  });

  test("a replica's own earlier report is replaced by its new one, never added to it", async () => {
    await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 5 })] }),
      now: at(0),
    });
    const next: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 7 })] }),
      now: at(30),
    });

    expect(SnmpTrapReceiverUtil.countRefused(next.refusals)).toBe(7);
    expect(valkey.fields()).toEqual(["replica-a"]);
  });

  test("a replica that stopped reporting drops out, and its report is let go of", async () => {
    valkey.keep({
      instanceId: "replaced-pod",
      report: report({
        refusals: [refusal({ count: 40 })],
        listenError: "EADDRINUSE",
      }),
      at: new Date(NOW.getTime() - SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS - 1),
    });

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 1 })] }),
    });

    expect(SnmpTrapReceiverUtil.countRefused(probeReport.refusals)).toBe(1);
    expect(probeReport.listenError).toBeUndefined();
    expect(valkey.fields()).toEqual(["replica-a"]);
  });

  test(`a replica's report counts for ${SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS / 1000} seconds after it was made, to the millisecond`, async () => {
    valkey.keep({
      instanceId: "replica-b",
      report: report({ refusals: [refusal({ count: 4 })] }),
      at: new Date(NOW.getTime() - SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS),
    });

    const fresh: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 1 })] }),
    });

    expect(SnmpTrapReceiverUtil.countRefused(fresh.refusals)).toBe(5);

    const stale: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 1 })] }),
      now: new Date(NOW.getTime() + 1),
    });

    expect(SnmpTrapReceiverUtil.countRefused(stale.refusals)).toBe(1);
    expect(valkey.fields()).toEqual(["replica-a"]);
  });

  test("a report from a clock far ahead is no fresher for it: it drops out too", async () => {
    valkey.keep({
      instanceId: "skewed",
      report: report({ refusals: [refusal({ count: 9 })] }),
      at: new Date(NOW.getTime() + SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS + 1),
    });
    valkey.keep({
      instanceId: "a-little-ahead",
      report: report({ refusals: [refusal({ count: 2 })] }),
      at: at(5),
    });

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 1 })] }),
    });

    expect(SnmpTrapReceiverUtil.countRefused(probeReport.refusals)).toBe(3);
    expect(valkey.fields()).toEqual(["a-little-ahead", "replica-a"]);
  });

  test("what is not a replica's report is left out and let go of", async () => {
    const key: string = getReplicaReportsKey(PROBE_ID);
    valkey.hashes.set(
      key,
      new Map([
        ["not-json", "{"],
        ["no-time", JSON.stringify({ report: report() })],
        ["no-report", JSON.stringify({ at: NOW.getTime() })],
        [
          "not-a-report",
          JSON.stringify({ at: NOW.getTime(), report: { port: 162 } }),
        ],
        ["a-list", JSON.stringify([NOW.getTime()])],
      ]),
    );

    const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

    await expect(
      combine({ instanceId: "replica-a", report: own }),
    ).resolves.toEqual(own);
    expect(valkey.fields()).toEqual(["replica-a"]);
  });

  test("another replica's report is read by the rules a probe's is: nothing it should not hold", async () => {
    valkey.hashes.set(
      getReplicaReportsKey(PROBE_ID),
      new Map([
        [
          "replica-b",
          JSON.stringify({
            at: NOW.getTime(),
            report: {
              isEnabled: true,
              port: 162,
              unknownKey: "dropped",
              refusals: [
                {
                  ...refusal({ count: 2 }),
                  deviceIds: ["11406000-0000-4000-8000-000000000001"],
                },
                {
                  sourceAddress: "not an address",
                  reason: "unknownUser",
                  count: 1,
                },
              ],
            },
          }),
        ],
      ]),
    );

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report(),
    });

    expect(probeReport.refusals).toEqual([refusal({ count: 2 })]);
    expect(probeReport.refusals[0]!.deviceIds).toBeUndefined();
    expect(JSON.stringify(probeReport)).not.toContain("unknownKey");
  });

  test("each probe's replicas are kept apart: no probe's report holds another's", async () => {
    valkey.keep({
      probeId: OTHER_PROBE_ID,
      instanceId: "replica-b",
      report: report({
        refusals: [refusal({ sourceAddress: "192.0.2.7", count: 50 })],
      }),
      at: NOW,
    });

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: report({ refusals: [refusal({ count: 1 })] }),
    });

    expect(probeReport.refusals).toEqual([refusal({ count: 1 })]);
    expect(valkey.fields(OTHER_PROBE_ID)).toEqual(["replica-b"]);
    expect(getReplicaReportsKey(PROBE_ID)).not.toBe(
      getReplicaReportsKey(OTHER_PROBE_ID),
    );
  });

  test(`at most ${MAX_SNMP_TRAP_RECEIVER_REPLICAS} replicas are merged: this one and the others that reported most recently`, async () => {
    for (
      let index: number = 0;
      index < MAX_SNMP_TRAP_RECEIVER_REPLICAS + 5;
      index++
    ) {
      valkey.keep({
        instanceId: `replica-${index}`,
        report: report({
          refusals: [
            refusal({
              sourceAddress: `10.9.0.${index}`,
              // The replicas that reported longest ago saw the latest refusals.
              lastSeenAt: new Date(
                Date.UTC(2026, 10, 24, 10, 0) + index * 60 * 1000,
              ).toISOString(),
            }),
          ],
        }),
        // replica-0 reported most recently, replica-104 longest ago.
        at: new Date(NOW.getTime() - index * 100),
      });
    }

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-own",
      report: report({
        refusals: [
          refusal({
            sourceAddress: "10.8.0.1",
            lastSeenAt: "2026-11-24T09:00:00.000Z",
          }),
        ],
      }),
    });

    const sources: Set<string> = new Set(
      probeReport.refusals.map((each: SnmpTrapRefusal): string => {
        return each.sourceAddress;
      }),
    );

    /*
     * This replica and replica-0 to replica-98 are merged; of their
     * refusals the 50 latest are kept: replica-98's down to replica-49's.
     * Without the cap, replica-104's to replica-55's would be.
     */
    expect(SnmpTrapReceiverUtil.countRefused(probeReport.refusals)).toBe(50);
    expect(sources.has("10.9.0.98")).toBe(true);
    expect(sources.has("10.9.0.49")).toBe(true);
    expect(sources.has("10.9.0.48")).toBe(false);
    expect(sources.has("10.9.0.99")).toBe(false);
    expect(sources.has("10.9.0.104")).toBe(false);
  });

  test("a replica whose receiver is off is kept too, and adds nothing to the probe's", async () => {
    valkey.keep({
      instanceId: "replica-b",
      report: report({ refusals: [refusal({ count: 4 })] }),
      at: at(-10),
    });

    const probeReport: SnmpTrapReceiverReport = await combine({
      instanceId: "replica-a",
      report: { isEnabled: false, refusals: [] },
    });

    expect(probeReport.isEnabled).toBe(true);
    expect(SnmpTrapReceiverUtil.countRefused(probeReport.refusals)).toBe(4);
    expect(valkey.fields()).toEqual(["replica-a", "replica-b"]);
  });

  test("every replica's receiver off: the probe's is off", async () => {
    valkey.keep({
      instanceId: "replica-b",
      report: { isEnabled: false, refusals: [] },
      at: at(-10),
    });

    await expect(
      combine({
        instanceId: "replica-a",
        report: { isEnabled: false, refusals: [] },
      }),
    ).resolves.toEqual({ isEnabled: false, refusals: [] });
  });
});

describe("the replica's own report, as before", () => {
  test("from a probe that says no replica: nothing kept in Valkey", async () => {
    const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

    await expect(combine({ instanceId: null, report: own })).resolves.toBe(own);
    expect(valkey.calls).toEqual([]);
  });

  test("when there is no Valkey to keep it in", async () => {
    jest.spyOn(Redis, "getClient").mockImplementation(() => {
      return null;
    });
    const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

    await expect(
      combine({ instanceId: "replica-a", report: own }),
    ).resolves.toBe(own);
  });

  test("while Valkey is not connected", async () => {
    isConnected = false;
    const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

    await expect(
      combine({ instanceId: "replica-a", report: own }),
    ).resolves.toBe(own);
    expect(valkey.calls).toEqual([]);
  });

  test.each(["hset", "expire", "hgetall", "hdel"])(
    "when Valkey fails it (%s): said, and the report still kept",
    async (failing: string) => {
      valkey.keep({
        instanceId: "gone",
        report: report(),
        at: new Date(NOW.getTime() - SNMP_TRAP_RECEIVER_REPLICA_FRESH_MS - 1),
      });
      valkey.failing = failing;
      const own: SnmpTrapReceiverReport = report({ refusals: [refusal()] });

      await expect(
        combine({ instanceId: "replica-a", report: own }),
      ).resolves.toBe(own);
      expect(warn).toHaveBeenCalledTimes(1);
      expect(String(warn.mock.calls[0]![0])).toContain(PROBE_ID.toString());
      expect(String(warn.mock.calls[0]![0])).toContain(`${failing} failed`);
    },
  );
});

describe("a replica's report as it is kept", () => {
  test("reads back as it was written", () => {
    const kept: { reportedAtMs: number; report: SnmpTrapReceiverReport } = {
      reportedAtMs: NOW.getTime(),
      report: report({
        refusals: [refusal()],
        lastReceivedAt: "2026-11-24T11:59:00.000Z",
      }),
    };

    expect(readReplicaReport(writeReplicaReport(kept))).toEqual(kept);
  });

  test("nothing, or what is not one, reads as none", () => {
    expect(readReplicaReport(null)).toBeNull();
    expect(readReplicaReport(undefined)).toBeNull();
    expect(readReplicaReport("")).toBeNull();
    expect(readReplicaReport("null")).toBeNull();
    expect(readReplicaReport("42")).toBeNull();
    expect(
      readReplicaReport(JSON.stringify({ at: "yesterday", report: report() })),
    ).toBeNull();
    expect(
      readReplicaReport(JSON.stringify({ at: Number.NaN, report: report() })),
    ).toBeNull();
  });
});
