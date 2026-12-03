import {
  ClaimedMonitorProbe,
  Service as MonitorProbeServiceType,
} from "../../../Server/Services/MonitorProbeService";
import ClaimedMonitor, {
  PROBE_MONITOR_STEPS_VERSION,
} from "../../../Server/Utils/Probe/ClaimedMonitor";
import ProbeMonitorStepsPace from "../../../Server/Utils/Probe/ProbeMonitorStepsPace";
import logger from "../../../Server/Utils/Logger";
import URL from "../../../Types/API/URL";
import { JSONObject } from "../../../Types/JSON";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import {
  CapturedStatement,
  captureClaimQueries,
  normalizeSql,
} from "../TestingUtils/PastDueMonitoringClaimSql";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * THE CLAIM READS EACH MONITOR'S STEPS AS A PROBE IS HANDED THEM (#12302).
 *
 * After its statement, a claim reads the claimed monitors' steps in one
 * lock-free statement (#11746). It used to read each one's whole steps,
 * every check. Now it reads the steps a monitor keeps as a probe is handed
 * them (Monitor.probeMonitorSteps) where they are ready - made this
 * release's way - and the whole steps only where they are not: then it makes
 * them (ClaimedMonitor.deriveProbeMonitorSteps), hands those out and keeps
 * them (keepProbeMonitorSteps).
 *
 * Here the statements are captured at the service's EntityManager, as the
 * other claim tests do, and answered by hand: what each kind of monitor is
 * handed, which statements run, and what they say.
 * ProbeMonitorStepsPostgres.test.ts runs them on Postgres.
 */

const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const MONITOR_PROBE_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const MONITOR_ID: string = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const PROJECT_ID: string = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

const READY: string = `(m."probeMonitorSteps" IS NOT NULL AND m."probeMonitorStepsVersion" = $2)`;

// A Website monitor's whole steps, as the database holds them.
function wholeSteps(): JSONObject {
  const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
    defaultMonitorStatusId: ObjectID.generate(),
    monitorType: MonitorType.Website,
    monitorName: "Checkout",
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
  steps.data!.monitorStepsInstanceArray[0]!.data!.monitorDestination =
    URL.fromString("https://example.com/health");

  return JSON.parse(
    JSON.stringify(MonitorSteps.getDatabaseTransformer().to(steps)),
  ) as JSONObject;
}

function probeStepsOf(whole: JSONObject): JSONObject {
  return ClaimedMonitor.deriveProbeMonitorSteps({
    monitorSteps: whole,
    monitorType: MonitorType.Website,
  })!;
}

// The claim's statement: the one row it claimed, its schedule written.
const CLAIMED_ROW: Record<string, unknown> = {
  _id: MONITOR_PROBE_ID,
  dueAt: new Date(),
  monitoringInterval: "* * * * *",
  scheduled: true,
  monitorId: MONITOR_ID,
  monitorProjectId: PROJECT_ID,
  monitorType: MonitorType.Website,
  steppedOver: false,
};

function isStepsRead(statement: CapturedStatement): boolean {
  return normalizeSql(statement.sql).includes('AS "rowVersion"');
}

function isKeep(statement: CapturedStatement): boolean {
  return normalizeSql(statement.sql).includes('UPDATE "Monitor" AS m');
}

async function claimWith(data: {
  // What the read of the steps answers for the monitor.
  stepsRow: Record<string, unknown>;
  // What keeping them does.
  keep?: () => Array<unknown>;
}): Promise<{
  statements: Array<CapturedStatement>;
  claimed: Array<ClaimedMonitorProbe>;
}> {
  const service: MonitorProbeServiceType = new MonitorProbeServiceType();
  const statements: Array<CapturedStatement> = captureClaimQueries(
    service,
    // A row of its own: the claim writes the steps it reads onto it.
    [{ ...CLAIMED_ROW }],
    (
      statement: CapturedStatement,
    ): Array<Record<string, unknown>> | undefined => {
      if (isStepsRead(statement)) {
        return [{ monitorId: MONITOR_ID, ...data.stepsRow }];
      }

      if (isKeep(statement)) {
        return (data.keep ? data.keep() : [[], 1]) as never;
      }

      return undefined;
    },
  );

  const claimed: Array<ClaimedMonitorProbe> =
    await service.claimMonitorProbesForProbing({
      probeId: PROBE_ID,
      limit: 10,
    });

  return { statements, claimed };
}

// What the read answers for a monitor whose probe steps are not ready.
function notReady(
  whole: JSONObject,
  rowVersion: string = "7",
): Record<string, unknown> {
  return {
    probeMonitorSteps: null,
    monitorSteps: whole,
    monitorType: MonitorType.Website,
    rowVersion: rowVersion,
    probeMonitorStepsVersion: null,
  };
}

function stepsHandedOut(claimed: Array<ClaimedMonitorProbe>): JSONObject {
  expect(claimed).toHaveLength(1);

  return claimed[0]!.monitor.monitorSteps!.toJSON();
}

function firstStepOf(claimed: Array<ClaimedMonitorProbe>): MonitorStep {
  return claimed[0]!.monitor.monitorSteps!.data!.monitorStepsInstanceArray[0]!;
}

describe("the claim reads each monitor's steps as a probe is handed them", () => {
  let error: SpyInstance<typeof logger.error>;

  beforeEach(() => {
    for (const level of ["debug", "info", "warn"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }

    error = jest.spyOn(logger, "error").mockImplementation((() => {
      return undefined;
    }) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the read takes a monitor's whole steps, its type and its row's version only where its probe steps are not ready", async () => {
    const { statements } = await claimWith({
      stepsRow: { probeMonitorSteps: probeStepsOf(wholeSteps()) },
    });

    const read: CapturedStatement = statements.find(isStepsRead)!;
    const sql: string = normalizeSql(read.sql);

    expect(sql).toContain(
      `CASE WHEN ${READY} THEN m."probeMonitorSteps" END AS "probeMonitorSteps"`,
    );

    for (const column of [
      'm."monitorSteps" END AS "monitorSteps"',
      'm."monitorType" END AS "monitorType"',
      'm.xmin::text END AS "rowVersion"',
      'm."probeMonitorStepsVersion" END AS "probeMonitorStepsVersion"',
    ]) {
      expect(sql).toContain(`CASE WHEN ${READY} THEN NULL ELSE ${column}`);
    }

    // Its whole steps are named nowhere else.
    expect(sql.split('m."monitorSteps"')).toHaveLength(2);
    expect(read.parameters).toEqual([
      [MONITOR_ID],
      PROBE_MONITOR_STEPS_VERSION,
    ]);
  });

  test("a monitor whose probe steps are ready is handed them, and nothing is written", async () => {
    const whole: JSONObject = wholeSteps();
    const ready: JSONObject = probeStepsOf(whole);

    const { statements, claimed } = await claimWith({
      stepsRow: { probeMonitorSteps: ready },
    });

    expect(statements.filter(isKeep)).toHaveLength(0);
    expect(stepsHandedOut(claimed)).toEqual(
      MonitorSteps.fromJSON(ready).toJSON(),
    );
    // Without its criteria, and with the flag a Website probe reads.
    expect(
      firstStepOf(claimed).data!.monitorCriteria.data!
        .monitorCriteriaInstanceArray,
    ).toHaveLength(0);
    expect(firstStepOf(claimed).data!.useHeadRequest).toBe(true);
  });

  test("a monitor whose probe steps are not ready is handed them made from its steps, kept on the version of the row read", async () => {
    const whole: JSONObject = wholeSteps();

    const { statements, claimed } = await claimWith({
      stepsRow: {
        probeMonitorSteps: null,
        monitorSteps: whole,
        monitorType: MonitorType.Website,
        rowVersion: "48213",
        probeMonitorStepsVersion: null,
      },
    });

    expect(stepsHandedOut(claimed)).toEqual(
      MonitorSteps.fromJSON(probeStepsOf(whole)).toJSON(),
    );

    const keeps: Array<CapturedStatement> = statements.filter(isKeep);
    expect(keeps).toHaveLength(1);
    expect(keeps[0]!.parameters).toEqual([
      [MONITOR_ID],
      ["48213"],
      [JSON.stringify(probeStepsOf(whole))],
      PROBE_MONITOR_STEPS_VERSION,
    ]);
  });

  test("probe steps an older release made are made again and kept over them", async () => {
    const { statements } = await claimWith({
      stepsRow: {
        probeMonitorSteps: null,
        monitorSteps: wholeSteps(),
        monitorType: MonitorType.Website,
        rowVersion: "7",
        probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION - 1,
      },
    });

    expect(statements.filter(isKeep)).toHaveLength(1);
  });

  test("probe steps a newer release made are left to it: the monitor is handed its whole steps, as before, and nothing is written", async () => {
    const whole: JSONObject = wholeSteps();

    const { statements, claimed } = await claimWith({
      stepsRow: {
        probeMonitorSteps: null,
        monitorSteps: whole,
        monitorType: MonitorType.Website,
        rowVersion: "7",
        probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION + 1,
      },
    });

    expect(statements.filter(isKeep)).toHaveLength(0);
    expect(stepsHandedOut(claimed)).toEqual(
      MonitorSteps.fromJSON(whole).toJSON(),
    );
  });

  test("steps that cannot be made into probe steps are handed out whole, as before, and nothing is written", async () => {
    for (const monitorSteps of [null, { not: "monitor steps" }]) {
      const { statements, claimed } = await claimWith({
        stepsRow: {
          probeMonitorSteps: null,
          monitorSteps: monitorSteps,
          monitorType: MonitorType.Website,
          rowVersion: "7",
          probeMonitorStepsVersion: null,
        },
      });

      expect(statements.filter(isKeep)).toHaveLength(0);
      expect(claimed).toHaveLength(1);

      if (monitorSteps === null) {
        expect(claimed[0]!.monitor.monitorSteps).toBeNull();
      } else {
        // Read as the column reads steps that are not steps: new steps.
        expect(claimed[0]!.monitor.monitorSteps).toBeInstanceOf(MonitorSteps);
      }
    }
  });

  test("past this process's pace, a monitor whose probe steps are not ready is handed its whole steps, as before: they are neither made nor kept until a later claim", async () => {
    const whole: JSONObject = wholeSteps();
    const take: SpyInstance<ProbeMonitorStepsPace["take"]> = jest
      .spyOn(ProbeMonitorStepsPace.prototype, "take")
      .mockReturnValue(0);
    const derive: SpyInstance<typeof ClaimedMonitor.deriveProbeMonitorSteps> =
      jest.spyOn(ClaimedMonitor, "deriveProbeMonitorSteps");

    const { statements, claimed } = await claimWith({
      stepsRow: notReady(whole),
    });

    expect(take).toHaveBeenCalledTimes(1);
    expect(take).toHaveBeenCalledWith(1);
    expect(derive).not.toHaveBeenCalled();
    expect(statements.filter(isKeep)).toHaveLength(0);
    expect(stepsHandedOut(claimed)).toEqual(
      MonitorSteps.fromJSON(whole).toJSON(),
    );
  });

  test("a claim asks the pace once, for the monitors whose probe steps it would make, and makes and keeps as many as it is given room for; the rest are handed their whole steps", async () => {
    const whole: JSONObject = wholeSteps();
    const monitors: Array<{
      monitorId: string;
      stepsRow: Record<string, unknown>;
    }> = [
      {
        monitorId: "c0000000-0000-4000-8000-000000000001",
        stepsRow: { probeMonitorSteps: probeStepsOf(whole) },
      },
      {
        monitorId: "c0000000-0000-4000-8000-000000000002",
        stepsRow: {
          ...notReady(whole),
          probeMonitorStepsVersion: PROBE_MONITOR_STEPS_VERSION + 1,
        },
      },
      {
        monitorId: "c0000000-0000-4000-8000-000000000003",
        stepsRow: notReady(whole, "31"),
      },
      {
        monitorId: "c0000000-0000-4000-8000-000000000004",
        stepsRow: notReady(whole, "32"),
      },
    ];
    const take: SpyInstance<ProbeMonitorStepsPace["take"]> = jest
      .spyOn(ProbeMonitorStepsPace.prototype, "take")
      .mockReturnValue(1);

    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const statements: Array<CapturedStatement> = captureClaimQueries(
      service,
      monitors.map(
        (
          monitor: { monitorId: string },
          index: number,
        ): Record<string, unknown> => {
          return {
            ...CLAIMED_ROW,
            _id: `a0000000-0000-4000-8000-00000000000${index + 1}`,
            monitorId: monitor.monitorId,
          };
        },
      ),
      (
        statement: CapturedStatement,
      ): Array<Record<string, unknown>> | undefined => {
        if (isStepsRead(statement)) {
          return monitors.map(
            (monitor: {
              monitorId: string;
              stepsRow: Record<string, unknown>;
            }): Record<string, unknown> => {
              return { monitorId: monitor.monitorId, ...monitor.stepsRow };
            },
          );
        }

        if (isKeep(statement)) {
          return [[], 1] as never;
        }

        return undefined;
      },
    );

    const claimed: Array<ClaimedMonitorProbe> =
      await service.claimMonitorProbesForProbing({
        probeId: PROBE_ID,
        limit: 10,
      });

    // The two not ready, made by no newer release: the ready one and the newer release's are not counted.
    expect(take).toHaveBeenCalledTimes(1);
    expect(take).toHaveBeenCalledWith(2);

    const handedOut: Map<string, JSONObject> = new Map(
      claimed.map((claim: ClaimedMonitorProbe): [string, JSONObject] => {
        return [claim.monitor._id!, claim.monitor.monitorSteps!.toJSON()];
      }),
    );
    const probeSteps: JSONObject = MonitorSteps.fromJSON(
      probeStepsOf(whole),
    ).toJSON();
    const wholeAsRead: JSONObject = MonitorSteps.fromJSON(whole).toJSON();

    expect(handedOut.get(monitors[0]!.monitorId)).toEqual(probeSteps);
    expect(handedOut.get(monitors[1]!.monitorId)).toEqual(wholeAsRead);
    expect(handedOut.get(monitors[2]!.monitorId)).toEqual(probeSteps);
    expect(handedOut.get(monitors[3]!.monitorId)).toEqual(wholeAsRead);

    // Only the one it had room for is kept.
    const keeps: Array<CapturedStatement> = statements.filter(isKeep);
    expect(keeps).toHaveLength(1);
    expect(keeps[0]!.parameters).toEqual([
      [monitors[2]!.monitorId],
      ["31"],
      [JSON.stringify(probeStepsOf(whole))],
      PROBE_MONITOR_STEPS_VERSION,
    ]);
  });

  test("a keep that fails never fails the claim: the probe is handed its monitors, and the failure is logged", async () => {
    const whole: JSONObject = wholeSteps();

    const { claimed } = await claimWith({
      stepsRow: {
        probeMonitorSteps: null,
        monitorSteps: whole,
        monitorType: MonitorType.Website,
        rowVersion: "7",
        probeMonitorStepsVersion: null,
      },
      keep: (): Array<unknown> => {
        throw new Error("could not serialize access");
      },
    });

    expect(stepsHandedOut(claimed)).toEqual(
      MonitorSteps.fromJSON(probeStepsOf(whole)).toJSON(),
    );
    expect(
      error.mock.calls.some((call: Array<unknown>): boolean => {
        return String(call[0]).includes("could not keep the probe steps");
      }),
    ).toBe(true);
  });

  test("the keep writes only the probe steps and their version, only on the version of the row read, and never waits for a row another holds", async () => {
    const { statements } = await claimWith({
      stepsRow: {
        probeMonitorSteps: null,
        monitorSteps: wholeSteps(),
        monitorType: MonitorType.Website,
        rowVersion: "7",
        probeMonitorStepsVersion: null,
      },
    });

    const sql: string = normalizeSql(statements.find(isKeep)!.sql);

    expect(sql).toContain('WHERE m.xmin::text = c."rowVersion"');
    expect(sql).toContain('m."probeMonitorStepsVersion" < $4');
    expect(sql).toContain("FOR NO KEY UPDATE OF m SKIP LOCKED");

    const set: string = sql.slice(
      sql.indexOf(" SET "),
      sql.lastIndexOf(" FROM "),
    );
    expect(set).toBe(
      ' SET "probeMonitorSteps" = l."probeMonitorSteps"::jsonb, "probeMonitorStepsVersion" = $4',
    );
  });

  test("keeping nothing runs no statement", async () => {
    const service: MonitorProbeServiceType = new MonitorProbeServiceType();
    const statements: Array<CapturedStatement> = captureClaimQueries(service);

    await expect(service.keepProbeMonitorSteps([])).resolves.toBe(0);
    expect(statements).toHaveLength(0);
  });
});
