import MonitorProbeService, {
  ClaimedMonitorProbe,
  MAX_MONITOR_PROBES_PER_CLAIM,
  MonitorsDueAfterClaim,
  Service as MonitorProbeServiceType,
} from "../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../Server/Services/MonitorService";
import MonitorTieOnProbeChange from "../../../Server/Utils/NetworkDevice/MonitorTieOnProbeChange";
import { NEXT_DUE_ROWS_READ } from "../../../Server/Utils/Probe/ClaimNextDue";
import ProbePendingWorkHints from "../../../Server/Utils/Probe/ProbePendingWorkHints";
import logger from "../../../Server/Utils/Logger";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorProbe from "../../../Models/DatabaseModels/MonitorProbe";
import { SubscriptionStatusUtil } from "../../../Types/Billing/SubscriptionStatus";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import {
  CapturedStatement,
  captureClaimQueries,
  expectPlaceholdersMatchParameters,
  getBoundStatusList,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHEN A PROBE'S NEXT MONITOR COMES DUE, AND WHAT MAKES ONE DUE SOONER
 * (OneUptime issue #12311).
 *
 * Every worker of every probe asked for monitors at its moment of every
 * minute - 10 asks a minute for a custom probe, ~830 claim statements a
 * second for 5,000 probes - and almost all of them claimed nothing. A claim
 * that hands out every monitor that was due now says when the probe's next
 * one comes due, and the probe asks then. What this rests on:
 *
 *   - "handed out every monitor that was due" is exactly a claim short of
 *     its limit, and - held to a synthetic limit - short of that too: a
 *     full batch, or one with as many synthetic monitors as the probe had
 *     room for, says nothing, and the probe asks on;
 *   - the next due time is read by the claim's OWN rule, from where the
 *     claim stopped, so a monitor nothing may probe (paused, of a blocked
 *     project) never wakes the probe, and one it may is never missed;
 *   - a read that fails says nothing, and never fails the answer: the claim
 *     has moved the monitors it handed out already;
 *   - whatever makes a monitor due sooner than the probe was told - a probe
 *     added to a monitor, one moved to another probe, switched back on, a
 *     paused monitor resumed, an interval changed - marks the probe pending,
 *     so it asks within seconds, not at its fallback ask.
 *
 * ProbeClaimNextDuePostgres and MonitorProbeClaimPostgres run the reads.
 */

const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const OTHER_PROBE_ID: ObjectID = new ObjectID(
  "44444444-4444-4444-8444-444444444444",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);
const ROW_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const POLL_STARTED_AT: Date = new Date("2026-12-03T10:00:00.000Z");

// The text between two markers of a normalized statement.
function between(sql: string, start: string, end: string): string {
  const from: number = sql.indexOf(start);

  expect(from).toBeGreaterThan(-1);

  const to: number = sql.indexOf(end, from + start.length);

  expect(to).toBeGreaterThan(from);

  return sql.slice(from + start.length, to);
}

// A predicate with its parameter numbers taken out, to compare two copies.
function unnumbered(predicate: string): string {
  return predicate.replace(/\$\d+/g, "$n").trim();
}

// `count` monitors claimed, the first `synthetic` of them synthetic.
function claimedOf(
  count: number,
  synthetic: number = 0,
): Array<ClaimedMonitorProbe> {
  const claimed: Array<ClaimedMonitorProbe> = [];

  for (let index: number = 0; index < count; index++) {
    const monitor: Monitor = new Monitor(ObjectID.generate());
    monitor.monitorType =
      index < synthetic ? MonitorType.SyntheticMonitor : MonitorType.Website;
    claimed.push({ monitorProbeId: ObjectID.generate(), monitor: monitor });
  }

  return claimed;
}

function silenceLogs(): void {
  for (const level of ["debug", "info", "warn", "error"] as const) {
    jest.spyOn(logger, level).mockImplementation((() => {
      return undefined;
    }) as never);
  }
}

describe("whether a claim handed out every monitor that was due", () => {
  test("fewer than the batch it was asked for: everything due was handed out", () => {
    for (const count of [0, 1, 9]) {
      expect(
        MonitorProbeServiceType.handedOutEverythingDue({
          claimed: claimedOf(count),
          limit: 10,
          syntheticLimit: undefined,
        }),
      ).toBe(true);
    }
  });

  test("a full batch may have left more due", () => {
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(10),
        limit: 10,
        syntheticLimit: undefined,
      }),
    ).toBe(false);
  });

  test("against the claim's own limit: a probe asking for more than a claim hands out is handed a full batch at the cap", () => {
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(MAX_MONITOR_PROBES_PER_CLAIM),
        limit: MAX_MONITOR_PROBES_PER_CLAIM * 4,
        syntheticLimit: undefined,
      }),
    ).toBe(false);
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(MAX_MONITOR_PROBES_PER_CLAIM - 1),
        limit: MAX_MONITOR_PROBES_PER_CLAIM * 4,
        syntheticLimit: undefined,
      }),
    ).toBe(true);
  });

  test("a limit that is no count claims one: one claimed is a full batch, none is not", () => {
    for (const limit of [0, -3, "lots", undefined, Number.NaN]) {
      expect(
        MonitorProbeServiceType.handedOutEverythingDue({
          claimed: claimedOf(1),
          limit,
          syntheticLimit: undefined,
        }),
      ).toBe(false);
      expect(
        MonitorProbeServiceType.handedOutEverythingDue({
          claimed: claimedOf(0),
          limit,
          syntheticLimit: undefined,
        }),
      ).toBe(true);
    }
  });

  test("held to a synthetic limit: as many synthetic monitors as that may have left more due, fewer did not", () => {
    // Room for 2 synthetic monitors in a batch of 10.
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(4, 2),
        limit: 10,
        syntheticLimit: 2,
      }),
    ).toBe(false);
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(4, 1),
        limit: 10,
        syntheticLimit: 2,
      }),
    ).toBe(true);
    expect(
      MonitorProbeServiceType.handedOutEverythingDue({
        claimed: claimedOf(0),
        limit: 10,
        syntheticLimit: 2,
      }),
    ).toBe(true);
  });

  test("no room for a synthetic monitor at all: the claim cannot tell whether one waits", () => {
    for (const count of [0, 3]) {
      expect(
        MonitorProbeServiceType.handedOutEverythingDue({
          claimed: claimedOf(count),
          limit: 10,
          syntheticLimit: 0,
        }),
      ).toBe(false);
    }
  });

  test("synthetic room as large as the batch is no limit: only the count says", () => {
    for (const syntheticLimit of [10, 50, "lots", null]) {
      expect(
        MonitorProbeServiceType.handedOutEverythingDue({
          claimed: claimedOf(9, 9),
          limit: 10,
          syntheticLimit,
        }),
      ).toBe(true);
    }
  });
});

describe("reading when the probe's next monitor comes due", () => {
  beforeEach(() => {
    silenceLogs();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  async function readNextDue(
    rows: Array<Record<string, unknown>>,
  ): Promise<{ nextDueAt: Date | null; statement: CapturedStatement }> {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const statements: Array<CapturedStatement> = captureClaimQueries(
      service,
      rows,
    );

    const nextDueAt: Date | null = await service.getNextProbeDueAt({
      probeId: PROBE_ID,
      after: POLL_STARTED_AT,
    });

    expect(statements).toHaveLength(1);

    return { nextDueAt, statement: statements[0]! };
  }

  test("one read-only statement over the probe's enabled rows due after the poll started, in the order of the claim's index", async () => {
    const { statement } = await readNextDue([]);
    const sql: string = normalizeSql(statement.sql);

    expect(sql).toContain('mp."probeId" = $1 AND mp."isEnabled" = true');
    expect(sql).toContain('AND mp."nextPingAt" > $2');
    expect(sql).toContain('ORDER BY mp."nextPingAt" ASC LIMIT $3');
    expect(sql).toContain('INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"');
    expect(sql).toContain('INNER JOIN "Project" p ON mp."projectId" = p."_id"');
    expect(sql).not.toMatch(/\bUPDATE\b|\bFOR (NO KEY )?UPDATE\b|\bDELETE\b/);

    expect(statement.parameters[0]).toBe(PROBE_ID.toString());
    expect(statement.parameters[1]).toBe(POLL_STARTED_AT);
    expect(statement.parameters[2]).toBe(NEXT_DUE_ROWS_READ);
    expect(statement.parameters[3]).toEqual(
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    );
    expectPlaceholdersMatchParameters(statement);

    for (const column of [
      "paymentProviderSubscriptionStatus",
      "paymentProviderMeteredSubscriptionStatus",
    ] as const) {
      expect(getBoundStatusList(statement, column)).toEqual(
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      );
    }
  });

  test("judges each row by the very rule the claim hands monitors out by", async () => {
    const { statement } = await readNextDue([]);

    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const claimStatements: Array<CapturedStatement> = captureClaimQueries(
      service,
      [],
    );
    await service.claimMonitorProbesForProbing({ probeId: PROBE_ID, limit: 1 });

    const claimRule: string = between(
      normalizeSql(claimStatements[0]!.sql),
      'AND mp."nextPingAt" <= $2 AND ',
      " ORDER BY",
    );
    const nextDueRule: string = between(
      normalizeSql(statement.sql),
      'AS "dueAt", (',
      ') IS TRUE AS "isClaimable"',
    );

    expect(unnumbered(nextDueRule)).toBe(unnumbered(claimRule));
    // Every pause flag and the project's standing: the rule is not empty.
    for (const part of [
      'm."disableActiveMonitoring" = false',
      'm."isArchived" = false',
      'p."isBlocked" = false',
      'mp."deletedAt" IS NULL',
    ]) {
      expect(nextDueRule).toContain(part);
    }
  });

  test("answers the due time read, or none", async () => {
    const dueAt: Date = new Date("2026-12-03T10:05:00.000Z");

    expect((await readNextDue([{ nextDueAt: dueAt }])).nextDueAt).toEqual(
      dueAt,
    );
    jest.restoreAllMocks();
    silenceLogs();
    expect(
      (await readNextDue([{ nextDueAt: dueAt.toISOString() }])).nextDueAt,
    ).toEqual(dueAt);
    jest.restoreAllMocks();
    silenceLogs();
    expect((await readNextDue([{ nextDueAt: null }])).nextDueAt).toBeNull();
    jest.restoreAllMocks();
    silenceLogs();
    expect((await readNextDue([])).nextDueAt).toBeNull();
  });
});

describe("what the answer to a claim says of the monitors it left", () => {
  beforeEach(() => {
    silenceLogs();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a claim that handed out everything due reads when the next monitor comes due, from when the poll started", async () => {
    const dueAt: Date = new Date("2026-12-03T10:10:00.000Z");
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const read: jest.SpyInstance = jest
      .spyOn(service, "getNextProbeDueAt")
      .mockResolvedValue(dueAt);

    const answer: MonitorsDueAfterClaim =
      await service.getMonitorsDueAfterClaim({
        probeId: PROBE_ID,
        pollStartedAt: POLL_STARTED_AT,
        claimed: claimedOf(3),
        limit: 10,
        syntheticLimit: undefined,
      });

    expect(answer).toEqual({ handedOutEverythingDue: true, nextDueAt: dueAt });
    expect(read).toHaveBeenCalledWith({
      probeId: PROBE_ID,
      after: POLL_STARTED_AT,
    });
  });

  test("none due: says so", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    jest.spyOn(service, "getNextProbeDueAt").mockResolvedValue(null);

    expect(
      await service.getMonitorsDueAfterClaim({
        probeId: PROBE_ID,
        pollStartedAt: POLL_STARTED_AT,
        claimed: [],
        limit: 10,
        syntheticLimit: undefined,
      }),
    ).toEqual({ handedOutEverythingDue: true, nextDueAt: null });
  });

  test("a full batch, or as many synthetic monitors as the probe had room for, reads nothing and says nothing", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const statements: Array<CapturedStatement> = captureClaimQueries(
      service,
      [],
    );

    expect(
      await service.getMonitorsDueAfterClaim({
        probeId: PROBE_ID,
        pollStartedAt: POLL_STARTED_AT,
        claimed: claimedOf(10),
        limit: 10,
        syntheticLimit: undefined,
      }),
    ).toEqual({ handedOutEverythingDue: false, nextDueAt: undefined });

    expect(
      await service.getMonitorsDueAfterClaim({
        probeId: PROBE_ID,
        pollStartedAt: POLL_STARTED_AT,
        claimed: claimedOf(5, 2),
        limit: 10,
        syntheticLimit: 2,
      }),
    ).toEqual({ handedOutEverythingDue: false, nextDueAt: undefined });

    expect(statements).toHaveLength(0);
  });

  test("a read that fails says nothing and never throws: the claim has moved its monitors already", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    jest
      .spyOn(service, "getNextProbeDueAt")
      .mockRejectedValue(new Error("canceling statement due to timeout"));

    expect(
      await service.getMonitorsDueAfterClaim({
        probeId: PROBE_ID,
        pollStartedAt: POLL_STARTED_AT,
        claimed: claimedOf(2),
        limit: 10,
        syntheticLimit: undefined,
      }),
    ).toEqual({ handedOutEverythingDue: true, nextDueAt: undefined });
  });
});

describe("what makes a monitor due sooner marks its probe pending (#12311)", () => {
  let markSpy: jest.SpyInstance;

  beforeEach(() => {
    silenceLogs();
    markSpy = jest
      .spyOn(ProbePendingWorkHints, "markPendingWithoutWaiting")
      .mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  function markedProbes(): Array<string> {
    return markSpy.mock.calls.map((call: Array<unknown>): string => {
      expect(call[1]).toBe(ProbePendingWorkFeature.Monitors);
      return String(call[0]);
    });
  }

  test("each probe once, whatever it is handed: ids, their text, nothing that is no id", () => {
    MonitorProbeServiceType.markProbesPending([
      PROBE_ID,
      PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
      undefined,
      null,
      "not-an-id",
      42,
    ]);

    expect(markedProbes()).toEqual([
      PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
    ]);
  });

  test("making monitors due now marks the probes of the rows it moved that are switched on", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const statements: Array<CapturedStatement> = captureClaimQueries(service, [
      { probeId: PROBE_ID.toString() },
      { probeId: OTHER_PROBE_ID.toString() },
    ]);

    await service.makeDueNowForMonitors({ monitorIds: [MONITOR_ID] });

    expect(statements).toHaveLength(1);
    const sql: string = normalizeSql(statements[0]!.sql);
    expect(sql).toContain('RETURNING "probeId", "isEnabled"');
    expect(sql).toContain('SELECT DISTINCT "probeId"::text AS "probeId"');
    expect(sql).toContain('AND "isEnabled" = true');
    // Still a move of every row it names, with LEAST.
    expect(sql).toContain(
      'SET "nextPingAt" = LEAST(COALESCE("nextPingAt", $2::timestamptz), $2::timestamptz)',
    );
    expectPlaceholdersMatchParameters(statements[0]!);

    expect(markedProbes()).toEqual([
      PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
    ]);
  });

  test("a monitor probe switched back on marks its probe", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    captureClaimQueries(service, [{ probeId: PROBE_ID.toString() }]);

    await service.makeDueNowForMonitorProbes({ monitorProbeIds: [ROW_ID] });

    expect(markedProbes()).toEqual([PROBE_ID.toString()]);
  });

  test("rows it moved none of, or none switched on: nothing is marked", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    captureClaimQueries(service, []);

    await service.makeDueNowForMonitors({ monitorIds: [MONITOR_ID] });
    await service.makeDueNowForMonitors({ monitorIds: [] });

    expect(markSpy).not.toHaveBeenCalled();
  });

  test("a probe added to a monitor is due now, and its probe is marked once it is saved", async () => {
    jest
      .spyOn(MonitorService, "refreshMonitorProbeStatus")
      .mockResolvedValue(undefined);
    jest
      .spyOn(MonitorTieOnProbeChange, "followProbesOf")
      .mockResolvedValue(undefined as never);

    const created: MonitorProbe = new MonitorProbe();
    created.probeId = PROBE_ID;
    created.monitorId = MONITOR_ID;

    await (
      MonitorProbeService as unknown as {
        onCreateSuccess: (onCreate: unknown, item: unknown) => Promise<unknown>;
      }
    ).onCreateSuccess(
      {
        createBy: { data: created, props: { isRoot: true } },
        carryForward: null,
      },
      created,
    );

    expect(markSpy).toHaveBeenCalledWith(
      PROBE_ID,
      ProbePendingWorkFeature.Monitors,
    );
  });

  test("a monitor probe moved to another probe is due now on it, and that probe is marked", async () => {
    const update: jest.SpyInstance = jest
      .spyOn(MonitorProbeService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(MonitorService, "refreshMonitorProbeStatus")
      .mockResolvedValue(undefined);
    jest
      .spyOn(MonitorTieOnProbeChange, "followProbesOf")
      .mockResolvedValue(undefined as never);

    await (
      MonitorProbeService as unknown as {
        onUpdateSuccess: (
          onUpdate: unknown,
          ids: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onUpdateSuccess(
      {
        updateBy: {
          data: { probeId: OTHER_PROBE_ID },
          props: { isRoot: true },
        },
        carryForward: {
          probeChangedRowIds: [ROW_ID],
          probeChangedMonitorIds: [MONITOR_ID],
          probeChangedTo: OTHER_PROBE_ID,
        },
      },
      [ROW_ID],
    );

    expect(update).toHaveBeenCalledTimes(1);
    expect(
      (update.mock.calls[0]![0] as { data: { nextPingAt?: Date } }).data
        .nextPingAt,
    ).toBeInstanceOf(Date);
    expect(markedProbes()).toEqual([OTHER_PROBE_ID.toString()]);
  });

  test("an update that moved no row to another probe marks none for it", async () => {
    jest
      .spyOn(MonitorProbeService, "updateOneById")
      .mockResolvedValue(undefined as never);
    jest
      .spyOn(MonitorService, "refreshMonitorProbeStatus")
      .mockResolvedValue(undefined);
    jest
      .spyOn(MonitorTieOnProbeChange, "followProbesOf")
      .mockResolvedValue(undefined as never);

    await (
      MonitorProbeService as unknown as {
        onUpdateSuccess: (
          onUpdate: unknown,
          ids: Array<ObjectID>,
        ) => Promise<unknown>;
      }
    ).onUpdateSuccess(
      {
        updateBy: {
          data: { probeId: OTHER_PROBE_ID },
          props: { isRoot: true },
        },
        carryForward: {
          probeChangedRowIds: [ROW_ID],
          probeChangedMonitorIds: [MONITOR_ID],
          probeChangedTo: OTHER_PROBE_ID,
        },
      },
      // The write matched no row after all.
      [],
    );

    expect(markSpy).not.toHaveBeenCalled();
  });

  test("a monitor's interval changed: each of its probes is marked once, the new interval's next run may come sooner", async () => {
    const rows: Array<MonitorProbe> = [PROBE_ID, OTHER_PROBE_ID, PROBE_ID].map(
      (probeId: ObjectID): MonitorProbe => {
        const row: MonitorProbe = new MonitorProbe(ObjectID.generate());
        row.probeId = probeId;
        row.monitor = new Monitor();
        row.monitor.monitoringInterval = "* * * * *";
        return row;
      },
    );

    jest.spyOn(MonitorProbeService, "findBy").mockResolvedValue(rows);
    const update: jest.SpyInstance = jest
      .spyOn(MonitorProbeService, "updateOneById")
      .mockResolvedValue(undefined as never);

    await MonitorProbeService.updateNextPingAtForMonitor({
      monitorId: MONITOR_ID,
    });

    expect(update).toHaveBeenCalledTimes(3);
    expect(markedProbes()).toEqual([
      PROBE_ID.toString(),
      OTHER_PROBE_ID.toString(),
    ]);
  });
});
