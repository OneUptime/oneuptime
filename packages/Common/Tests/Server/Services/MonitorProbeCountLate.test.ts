import MonitorProbeService, {
  PROBES_PER_LATE_CHECK_READ,
} from "../../../Server/Services/MonitorProbeService";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import ObjectID from "../../../Types/ObjectID";
import {
  CapturedStatement,
  expectPlaceholdersMatchParameters,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * HOW FAR BEHIND EACH GLOBAL PROBE IS, FOR ONEUPTIME HEALTH > CAPACITY
 * (MonitorProbeService.countMonitorProbesLate).
 *
 * A probe's monitors are the monitor probes the claim would hand it - the
 * claim's own rule (getProbeableSql): enabled, the monitor neither paused
 * nor archived, the project served - so a paused monitor, which the claim
 * sets aside, never counts as late. Both counts come from one pass of the
 * probe's index range, a statement for many probes.
 */

const PROBE_A: string = "11111111-1111-4111-8111-111111111111";
const PROBE_B: string = "22222222-2222-4222-8222-222222222222";
const LATE_BEFORE: Date = new Date("2026-12-03T11:55:00.000Z");

const captureCounts: (
  answer: (statement: CapturedStatement) => Array<Record<string, unknown>>,
) => Array<CapturedStatement> = (
  answer: (statement: CapturedStatement) => Array<Record<string, unknown>>,
): Array<CapturedStatement> => {
  const statements: Array<CapturedStatement> = [];

  jest
    .spyOn(
      MonitorProbeService as unknown as { getRepository: () => unknown },
      "getRepository",
    )
    .mockReturnValue({
      manager: {
        query: async (
          sql: string,
          parameters?: Array<unknown>,
        ): Promise<Array<Record<string, unknown>>> => {
          const statement: CapturedStatement = {
            sql,
            parameters: parameters || [],
          };

          statements.push(statement);

          return answer(statement);
        },
      },
    } as never);

  return statements;
};

afterEach(() => {
  jest.restoreAllMocks();
});

describe("MonitorProbeService.countMonitorProbesLate", () => {
  test("counts a probe's monitors and the late ones in one pass, by the claim's rule", async () => {
    const statements: Array<CapturedStatement> = captureCounts(() => {
      return [
        { probeId: PROBE_A, monitors: 120, late: "15" },
        { probeId: PROBE_B, monitors: "0", late: 0 },
      ];
    });

    const counts: Map<string, { monitors: number; late: number }> =
      await MonitorProbeService.countMonitorProbesLate({
        probeIds: [new ObjectID(PROBE_A), new ObjectID(PROBE_B)],
        lateBefore: LATE_BEFORE,
      });

    expect(Object.fromEntries(counts)).toEqual({
      [PROBE_A]: { monitors: 120, late: 15 },
      [PROBE_B]: { monitors: 0, late: 0 },
    });

    expect(statements).toHaveLength(1);
    const statement: CapturedStatement = statements[0]!;
    const sql: string = normalizeSql(statement.sql);

    expectPlaceholdersMatchParameters(statement);
    expect(statement.parameters).toEqual([
      [PROBE_A, PROBE_B],
      LATE_BEFORE,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);
    // One pass: both counts of the same rows.
    expect(sql).toContain('COUNT(*)::int AS "monitors"');
    expect(sql).toContain(
      '(COUNT(*) FILTER (WHERE mp."nextPingAt" <= $2))::int AS "late"',
    );
    // The claim's rule: enabled, and a monitor and project the claim serves.
    expect(sql).toContain('mp."isEnabled" = true');
    expect(sql).toContain('m."disableActiveMonitoring" = false');
    expect(sql).toContain('m."isArchived" = false');
    expect(sql).toContain('p."isBlocked" = false');
    expect(sql).toContain('mp."deletedAt" IS NULL');
  });

  test("a probe the answer leaves out counts nothing, and an id that is no uuid is never sent", async () => {
    const statements: Array<CapturedStatement> = captureCounts(() => {
      return [];
    });

    const counts: Map<string, { monitors: number; late: number }> =
      await MonitorProbeService.countMonitorProbesLate({
        probeIds: [
          new ObjectID(PROBE_A),
          new ObjectID(PROBE_A),
          new ObjectID("not-a-uuid"),
        ],
        lateBefore: LATE_BEFORE,
      });

    expect(Object.fromEntries(counts)).toEqual({
      [PROBE_A]: { monitors: 0, late: 0 },
    });
    expect(statements[0]!.parameters[0]).toEqual([PROBE_A]);
  });

  test("reads many probes a statement at a time, and none without a statement", async () => {
    const probeIds: Array<ObjectID> = Array.from(
      { length: PROBES_PER_LATE_CHECK_READ + 1 },
      (_value: unknown, index: number) => {
        return new ObjectID(
          `33333333-3333-4333-8333-${String(index).padStart(12, "0")}`,
        );
      },
    );
    const statements: Array<CapturedStatement> = captureCounts(() => {
      return [];
    });

    await MonitorProbeService.countMonitorProbesLate({
      probeIds,
      lateBefore: LATE_BEFORE,
    });

    expect(
      statements.map((statement: CapturedStatement) => {
        return (statement.parameters[0] as Array<string>).length;
      }),
    ).toEqual([PROBES_PER_LATE_CHECK_READ, 1]);

    const none: Array<CapturedStatement> = captureCounts(() => {
      return [];
    });

    expect(
      (
        await MonitorProbeService.countMonitorProbesLate({
          probeIds: [],
          lateBefore: LATE_BEFORE,
        })
      ).size,
    ).toBe(0);
    expect(none).toHaveLength(0);
  });
});
