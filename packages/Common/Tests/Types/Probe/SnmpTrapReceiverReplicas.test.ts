import SnmpTrapReceiverUtil, {
  MAX_PROBE_INSTANCE_ID_LENGTH,
  MAX_REPORTED_SNMP_TRAP_REFUSALS,
  SnmpTrapReceiverReport,
  SnmpTrapRefusal,
  SnmpTrapRefusalReason,
} from "../../../Types/Probe/SnmpTrapReceiver";
import { describe, expect, test } from "@jest/globals";

/*
 * A probe with several replicas runs a trap receiver in each, and each
 * reports only the traps that reached it. The probe's report is theirs
 * together (mergeReports), and each replica says which it is
 * (sanitizeInstanceId): the probe's page shows what all of them saw, not
 * whichever reported last.
 */

function refusal(data: Partial<SnmpTrapRefusal> = {}): SnmpTrapRefusal {
  return {
    sourceAddress: "10.20.0.5",
    reason: SnmpTrapRefusalReason.UnknownUser,
    userName: "san-monitor",
    count: 12,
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
    userCount: 3,
    lastReceivedAt: "2026-11-24T11:05:00.000Z",
    refusals: [refusal()],
    ...data,
  };
}

describe("mergeReports: a probe's replicas' reports, as the probe's one", () => {
  test("one replica's report is the probe's, as it was", () => {
    const only: SnmpTrapReceiverReport = report({
      listenError: "EADDRINUSE",
      refusals: [
        refusal({ lastSeenAt: "2026-11-24T11:30:00.000Z" }),
        refusal({
          sourceAddress: "10.20.0.6",
          lastSeenAt: "2026-11-24T11:10:00.000Z",
        }),
      ],
    });

    expect(SnmpTrapReceiverUtil.mergeReports([only])).toEqual(only);
  });

  test("no report at all is a receiver that is off", () => {
    expect(SnmpTrapReceiverUtil.mergeReports([])).toEqual({
      isEnabled: false,
      refusals: [],
    });
  });

  test("every replica's receiver off: the probe's is off, and says nothing else", () => {
    expect(
      SnmpTrapReceiverUtil.mergeReports([
        { isEnabled: false, refusals: [] },
        { isEnabled: false, refusals: [] },
      ]),
    ).toEqual({ isEnabled: false, refusals: [] });
  });

  test("a replica whose receiver is off adds nothing to those that are on", () => {
    const on: SnmpTrapReceiverReport = report();

    expect(
      SnmpTrapReceiverUtil.mergeReports([
        { isEnabled: false, refusals: [] },
        on,
      ]),
    ).toEqual(on);
    expect(
      SnmpTrapReceiverUtil.mergeReports([
        on,
        { isEnabled: false, refusals: [] },
      ]),
    ).toEqual(on);
  });

  test("the same address, reason and user on two replicas: their counts added, from the first either saw to the last", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({
        refusals: [
          refusal({
            count: 12,
            firstSeenAt: "2026-11-24T10:00:00.000Z",
            lastSeenAt: "2026-11-24T11:00:00.000Z",
          }),
        ],
      }),
      report({
        refusals: [
          refusal({
            count: 5,
            firstSeenAt: "2026-11-24T09:30:00.000Z",
            lastSeenAt: "2026-11-24T10:45:00.000Z",
          }),
        ],
      }),
      report({
        refusals: [
          refusal({
            count: 1,
            firstSeenAt: "2026-11-24T10:50:00.000Z",
            lastSeenAt: "2026-11-24T11:20:00.000Z",
          }),
        ],
      }),
    ]);

    expect(merged.refusals).toEqual([
      refusal({
        count: 18,
        firstSeenAt: "2026-11-24T09:30:00.000Z",
        lastSeenAt: "2026-11-24T11:20:00.000Z",
      }),
    ]);
    expect(SnmpTrapReceiverUtil.countRefused(merged.refusals)).toBe(18);
  });

  test("another address, reason or user is another refusal", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ refusals: [refusal()] }),
      report({
        refusals: [
          refusal({ sourceAddress: "10.20.0.6" }),
          refusal({ reason: SnmpTrapRefusalReason.WrongDigest }),
          refusal({ userName: "core-switch" }),
        ],
      }),
    ]);

    expect(merged.refusals).toHaveLength(4);
    expect(SnmpTrapReceiverUtil.countRefused(merged.refusals)).toBe(48);
  });

  test("a user name differing only in case is another user: SNMPv3 user names are exact", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ refusals: [refusal({ userName: "SAN-monitor" })] }),
      report({ refusals: [refusal({ userName: "san-monitor" })] }),
    ]);

    expect(merged.refusals).toHaveLength(2);
  });

  test("the refusals the most recent first, whichever replica saw them", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({
        refusals: [
          refusal({
            sourceAddress: "10.0.0.1",
            lastSeenAt: "2026-11-24T11:00:00.000Z",
          }),
          refusal({
            sourceAddress: "10.0.0.3",
            lastSeenAt: "2026-11-24T09:00:00.000Z",
          }),
        ],
      }),
      report({
        refusals: [
          refusal({
            sourceAddress: "10.0.0.2",
            lastSeenAt: "2026-11-24T12:00:00.000Z",
          }),
          refusal({
            sourceAddress: "10.0.0.4",
            lastSeenAt: "2026-11-24T10:00:00.000Z",
          }),
        ],
      }),
    ]);

    expect(
      merged.refusals.map((each: SnmpTrapRefusal): string => {
        return each.sourceAddress;
      }),
    ).toEqual(["10.0.0.2", "10.0.0.1", "10.0.0.4", "10.0.0.3"]);
  });

  test(`at most ${MAX_REPORTED_SNMP_TRAP_REFUSALS} refusals, the most recent kept`, () => {
    const replicaRefusals: (offset: number) => Array<SnmpTrapRefusal> = (
      offset: number,
    ): Array<SnmpTrapRefusal> => {
      return Array.from({ length: 30 }, (_: unknown, index: number) => {
        const minute: number = offset + index * 2;

        return refusal({
          sourceAddress: `10.1.${offset}.${index}`,
          lastSeenAt: new Date(
            Date.UTC(2026, 10, 24, 10, minute),
          ).toISOString(),
        });
      });
    };

    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ refusals: replicaRefusals(0) }),
      report({ refusals: replicaRefusals(1) }),
    ]);

    expect(merged.refusals).toHaveLength(MAX_REPORTED_SNMP_TRAP_REFUSALS);

    // Sixty refusals one minute apart: the ten oldest (minutes 0 to 9) are left out.
    const minutes: Array<number> = merged.refusals.map(
      (each: SnmpTrapRefusal): number => {
        return new Date(each.lastSeenAt).getUTCMinutes();
      },
    );

    expect(Math.min(...minutes)).toBe(10);
    expect(Math.max(...minutes)).toBe(59);
  });

  test("when the probe last took a trap is the latest any replica did", () => {
    expect(
      SnmpTrapReceiverUtil.mergeReports([
        report({ lastReceivedAt: "2026-11-24T11:05:00.000Z" }),
        report({ lastReceivedAt: "2026-11-24T11:09:00.000Z" }),
        report({ lastReceivedAt: undefined }),
      ]).lastReceivedAt,
    ).toBe("2026-11-24T11:09:00.000Z");
  });

  test("no replica took a trap yet: the probe's report says none", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ lastReceivedAt: undefined }),
      report({ lastReceivedAt: undefined }),
    ]);

    expect(merged.lastReceivedAt).toBeUndefined();
    expect("lastReceivedAt" in merged).toBe(false);
  });

  test("its port, engine ID and user count are the most recent report's", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ port: 1162, engineId: "80001F8880AABBCCDD", userCount: 7 }),
      report({ port: 162, userCount: 3 }),
    ]);

    expect(merged.port).toBe(1162);
    expect(merged.engineId).toBe("80001F8880AABBCCDD");
    expect(merged.userCount).toBe(7);
  });

  test("what the most recent report does not say is taken from the next that does", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ port: undefined, engineId: undefined, userCount: undefined }),
      report({ port: 1162, engineId: "80001F8880AABBCCDD", userCount: 0 }),
    ]);

    expect(merged.port).toBe(1162);
    expect(merged.engineId).toBe("80001F8880AABBCCDD");
    expect(merged.userCount).toBe(0);
  });

  test("one replica that cannot listen is enough to say so: it loses every trap sent to it", () => {
    expect(
      SnmpTrapReceiverUtil.mergeReports([
        report(),
        report({ listenError: "EADDRINUSE" }),
        report(),
      ]).listenError,
    ).toBe("EADDRINUSE");
    expect(
      SnmpTrapReceiverUtil.mergeReports([
        report({ listenError: "EACCES" }),
        report({ listenError: "EADDRINUSE" }),
      ]).listenError,
    ).toBe("EACCES");
    expect("listenError" in SnmpTrapReceiverUtil.mergeReports([report()])).toBe(
      false,
    );
  });

  test("the devices a refusal came from are never carried: OneUptime finds them as it keeps the report", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({
        refusals: [
          refusal({ deviceIds: ["11406000-0000-4000-8000-000000000001"] }),
        ],
      }),
      report(),
    ]);

    expect(merged.refusals).toHaveLength(1);
    expect(merged.refusals[0]!.deviceIds).toBeUndefined();
  });

  test("the reports merged are left as they were", () => {
    const first: SnmpTrapReceiverReport = report();
    const second: SnmpTrapReceiverReport = report({
      refusals: [refusal({ count: 5 })],
    });
    const before: string = JSON.stringify([first, second]);

    SnmpTrapReceiverUtil.mergeReports([first, second]);

    expect(JSON.stringify([first, second])).toBe(before);
  });

  test("the refusals add up the same in any order", () => {
    const a: SnmpTrapReceiverReport = report({
      refusals: [
        refusal({
          userName: "a",
          count: 3,
          lastSeenAt: "2026-11-24T11:30:00.000Z",
        }),
        refusal({ count: 2 }),
      ],
    });
    const b: SnmpTrapReceiverReport = report({
      refusals: [refusal({ count: 4 })],
    });
    const c: SnmpTrapReceiverReport = report({
      refusals: [
        refusal({
          userName: "a",
          count: 8,
          lastSeenAt: "2026-11-24T11:40:00.000Z",
        }),
      ],
    });

    const one: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      a,
      b,
      c,
    ]);
    const other: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      c,
      a,
      b,
    ]);

    expect(one.refusals).toEqual(other.refusals);
    expect(SnmpTrapReceiverUtil.countRefused(one.refusals)).toBe(17);
  });

  test("a merged report reads back as itself: it is what a probe could have sent", () => {
    const merged: SnmpTrapReceiverReport = SnmpTrapReceiverUtil.mergeReports([
      report({ listenError: "EACCES" }),
      report({
        refusals: [refusal({ sourceAddress: "2001:db8::1" })],
        lastReceivedAt: "2026-11-24T11:30:00.000Z",
      }),
    ]);

    expect(
      SnmpTrapReceiverUtil.sanitizeReport(JSON.parse(JSON.stringify(merged))),
    ).toEqual(merged);
  });
});

describe("sanitizeInstanceId: which replica of a probe sent a report", () => {
  test("an ID a probe makes is kept", () => {
    expect(
      SnmpTrapReceiverUtil.sanitizeInstanceId(
        "6f1c2a64-5d1e-4f0a-9a43-1f1d3c2b5e77",
      ),
    ).toBe("6f1c2a64-5d1e-4f0a-9a43-1f1d3c2b5e77");
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId("probe-7f9c_b.2")).toBe(
      "probe-7f9c_b.2",
    );
  });

  test("space around it is no part of it", () => {
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId("  replica-a \n")).toBe(
      "replica-a",
    );
  });

  test("no ID - a probe older than replicas' reports kept apart - is none", () => {
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId(undefined)).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId(null)).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId("")).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId("   ")).toBeNull();
  });

  test("what is not a string is none", () => {
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId(42)).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId(true)).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId({ id: "a" })).toBeNull();
    expect(SnmpTrapReceiverUtil.sanitizeInstanceId(["a"])).toBeNull();
  });

  test(`at most ${MAX_PROBE_INSTANCE_ID_LENGTH} characters`, () => {
    expect(
      SnmpTrapReceiverUtil.sanitizeInstanceId(
        "a".repeat(MAX_PROBE_INSTANCE_ID_LENGTH),
      ),
    ).toBe("a".repeat(MAX_PROBE_INSTANCE_ID_LENGTH));
    expect(
      SnmpTrapReceiverUtil.sanitizeInstanceId(
        "a".repeat(MAX_PROBE_INSTANCE_ID_LENGTH + 1),
      ),
    ).toBeNull();
  });

  test("only letters, digits, dots, dashes and underscores: it names a field in Valkey", () => {
    for (const value of [
      "replica a",
      "replica/a",
      "replica:a",
      "replica\na",
      "réplica",
      "replica*",
      "{replica}",
    ]) {
      expect(SnmpTrapReceiverUtil.sanitizeInstanceId(value)).toBeNull();
    }
  });
});
