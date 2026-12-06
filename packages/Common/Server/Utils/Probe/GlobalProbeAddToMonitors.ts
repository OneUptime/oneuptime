import MonitorProbeService, {
  Service as MonitorProbeServiceClass,
} from "../../Services/MonitorProbeService";
import MonitorService from "../../Services/MonitorService";
import ProbeService from "../../Services/ProbeService";
import logger from "../Logger";
import MonitorTieOnProbeChange from "../NetworkDevice/MonitorTieOnProbeChange";
import GlobalProbeMonitorMove, {
  GlobalProbeMoveQueryRunner,
} from "./GlobalProbeMonitorMove";
import Probe from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import RecordActorType from "../../../Types/Database/RecordActor";
import BadDataException from "../../../Types/Exception/BadDataException";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import {
  GlobalProbeAddToMonitorsPreview,
  GlobalProbeAddToMonitorsResult,
} from "../../../Types/Probe/GlobalProbeAddToMonitors";

/*
 * ADD A GLOBAL PROBE TO THE MONITORS THAT ARE THERE ALREADY (OneUptime issue
 * #12954; Types/Probe/GlobalProbeAddToMonitors says which monitors, and
 * why).
 *
 * A monitor probe row is written for every monitor the probe goes on, as a
 * probe added to a monitor always was (MonitorProbeService.onBeforeCreate):
 * switched on, due now, in the monitor's project, created by a server admin
 * (RecordActor), the one who asked when the request names them. The rows
 * are written by statements rather than one create each, so an install
 * with tens of thousands of monitors is done in seconds and its database is
 * never asked thousands of times at once: ADD_BATCH_SIZE monitors a
 * statement, each in a transaction of its own, until a statement finds
 * fewer.
 *
 * Adding again adds nothing: a monitor with a row of the probe is passed
 * over. Each statement runs under the lock Move Monitors runs under
 * (GlobalProbeMonitorMove.inOneTransaction), so two adds at once, or an add
 * and a move to the same probe, never give a monitor two rows of it: the
 * one that waits reads what the other wrote.
 *
 * Then, without the request waiting for them (followUp), as after a move:
 *   - the probe is told its monitors are due
 *     (MonitorProbeService.markProbesPending, #12311);
 *   - the probe flags of every monitor on it are worked out again
 *     (MonitorService.refreshProbeStatus): a monitor that had no probe, or
 *     only disconnected ones, is checked again, and its owners hear;
 *   - the network device each monitor checks is worked out again
 *     (MonitorTieOnProbeChange, #9904), as for any probe added to a monitor.
 */

/*
 * The monitors the probe goes on - $1 the probe, $2 the monitor types
 * probes check: every one not deleted and not made for a network device,
 * of a project not deleted that adds global probes to new monitors, with no
 * row of the probe yet.
 */
const MONITORS_WITHOUT_THE_PROBE: string = `
    FROM "Monitor" m
    INNER JOIN "Project" p ON p."_id" = m."projectId"
    WHERE m."deletedAt" IS NULL
      AND m."monitorType" = ANY($2::text[])
      AND m."autoProvisionedNetworkDeviceId" IS NULL
      AND p."deletedAt" IS NULL
      AND p."doNotAddGlobalProbesByDefaultOnNewMonitors" = false
      AND NOT EXISTS (
        SELECT 1
        FROM "MonitorProbe" mp
        WHERE mp."monitorId" = m."_id"
          AND mp."probeId" = $1::uuid
          AND mp."deletedAt" IS NULL
      )`;

// $1 the probe, $2 the monitor types probes check.
export const COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT: string = `
  SELECT COUNT(*)::int AS "monitorCount"
  ${MONITORS_WITHOUT_THE_PROBE}
`;

/*
 * $1 the probe, $2 the monitor types probes check, $3 at most how many
 * monitors, $4 now, $5 the master admin who asked (or null), $6
 * RecordActorType.MasterAdmin.
 */
export const ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT: string = `
  WITH "monitors" AS (
    SELECT m."_id" AS "monitorId", m."projectId" AS "projectId"
    ${MONITORS_WITHOUT_THE_PROBE}
    ORDER BY m."_id" ASC
    LIMIT $3
  )
  INSERT INTO "MonitorProbe"
    ("projectId", "probeId", "monitorId", "isEnabled", "lastPingAt",
      "nextPingAt", "createdByUserId", "createdByActorType", "version")
  SELECT "projectId", $1::uuid, "monitorId", true, $4::timestamptz,
    $4::timestamptz, $5::uuid, $6::varchar, 1
  FROM "monitors"
  RETURNING "monitorId"::text AS "monitorId"
`;

// Monitors one statement adds the probe to, at most.
export const ADD_BATCH_SIZE: number = 500;

// The monitor types probes check, as the Monitor table stores them.
export const getProbedMonitorTypes: () => Array<string> = (): Array<string> => {
  return Object.values(MonitorType).filter((type: MonitorType): boolean => {
    return MonitorTypeHelper.isProbableMonitor(type);
  });
};

export default class GlobalProbeAddToMonitors {
  /*
   * How many monitors the global probe would be added to now. Throws
   * BadDataException for a probe that is not a global probe.
   */
  public static async count(data: {
    probeId: ObjectID;
    // For tests: the statement's runner, MonitorProbeService's by default.
    runQuery?: GlobalProbeMoveQueryRunner | undefined;
  }): Promise<GlobalProbeAddToMonitorsPreview> {
    await GlobalProbeAddToMonitors.findGlobalProbe(data.probeId);

    const runQuery: GlobalProbeMoveQueryRunner =
      data.runQuery ||
      (async (sql: string, parameters: Array<unknown>): Promise<unknown> => {
        return await MonitorProbeService.getRepository().manager.query(
          sql,
          parameters,
        );
      });

    const answer: unknown = await runQuery(
      COUNT_MONITORS_FOR_GLOBAL_PROBE_STATEMENT,
      [data.probeId.toString(), getProbedMonitorTypes()],
    );

    return {
      monitorCount: GlobalProbeAddToMonitors.readCount(answer),
    };
  }

  /*
   * Adds the global probe to every monitor it is not on yet (the type's
   * header says which), and says to how many. Throws BadDataException for a
   * probe that is not a global probe: nothing is written then. A statement
   * that fails stops the rest, and what the ones before it added stays.
   */
  public static async add(data: {
    probeId: ObjectID;
    // The master admin who asked, for the rows and the server's log.
    addedByUserId?: ObjectID | undefined;
    // For tests: the statement's runner, one transaction each by default.
    runQuery?: GlobalProbeMoveQueryRunner | undefined;
    // For tests: monitors a statement adds the probe to, at most.
    batchSize?: number | undefined;
  }): Promise<GlobalProbeAddToMonitorsResult> {
    const probe: Probe = await GlobalProbeAddToMonitors.findGlobalProbe(
      data.probeId,
    );

    const runQuery: GlobalProbeMoveQueryRunner =
      data.runQuery ||
      GlobalProbeMonitorMove.inOneTransaction(
        MonitorProbeService.getRepository().manager,
      );

    const batchSize: number = Math.max(
      1,
      Math.floor(data.batchSize || ADD_BATCH_SIZE),
    );
    const monitorTypes: Array<string> = getProbedMonitorTypes();
    const addedMonitorIds: Array<ObjectID> = [];

    try {
      for (;;) {
        const added: Array<ObjectID> = GlobalProbeAddToMonitors.readMonitorIds(
          await runQuery(ADD_GLOBAL_PROBE_TO_MONITORS_STATEMENT, [
            data.probeId.toString(),
            monitorTypes,
            batchSize,
            OneUptimeDate.getCurrentDate(),
            data.addedByUserId?.toString() || null,
            RecordActorType.MasterAdmin,
          ]),
        );

        addedMonitorIds.push(...added);

        if (added.length < batchSize) {
          break;
        }
      }
    } finally {
      logger.info(
        `Add to Existing Monitors: global probe ${probe.name || ""} (${data.probeId.toString()}) added to ${addedMonitorIds.length} monitor(s). Asked by master admin ${data.addedByUserId?.toString() || "unknown"}.`,
      );

      if (addedMonitorIds.length > 0) {
        void GlobalProbeAddToMonitors.followUp({
          probeId: data.probeId,
          addedMonitorIds: addedMonitorIds,
        });
      }
    }

    return {
      addedMonitorCount: addedMonitorIds.length,
    };
  }

  /*
   * What follows, once the rows are saved: the probe is told its monitors
   * are due, the flags of its monitors are worked out again (and their
   * owners told of a monitor checked again), and the network device each
   * monitor checks. Never throws: the rows are saved already.
   */
  public static async followUp(data: {
    probeId: ObjectID;
    addedMonitorIds: Array<ObjectID>;
  }): Promise<void> {
    MonitorProbeServiceClass.markProbesPending([data.probeId]);

    try {
      await MonitorService.refreshProbeStatus(data.probeId);
    } catch (err) {
      logger.error(
        `Add to Existing Monitors: could not work out again the probe status of the monitors of global probe ${data.probeId.toString()}:`,
      );
      logger.error(err);
    }

    try {
      await MonitorTieOnProbeChange.followProbesOf(data.addedMonitorIds);
    } catch (err) {
      logger.error(
        `Add to Existing Monitors: could not work out again the network devices of the monitors global probe ${data.probeId.toString()} was added to:`,
      );
      logger.error(err);
    }
  }

  // The monitors a statement added the probe to; none for an answer it cannot read.
  public static readMonitorIds(answer: unknown): Array<ObjectID> {
    const monitorIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const row of Array.isArray(answer) ? answer : []) {
      const id: unknown = (row as Record<string, unknown> | null)?.[
        "monitorId"
      ];
      const text: string = typeof id === "string" ? id.toLowerCase() : "";

      if (!ObjectID.isValidUUID(text) || seen.has(text)) {
        continue;
      }

      seen.add(text);
      monitorIds.push(new ObjectID(text));
    }

    return monitorIds;
  }

  // The count's one row, read; 0 for an answer it cannot read.
  public static readCount(answer: unknown): number {
    const row: Record<string, unknown> | undefined = Array.isArray(answer)
      ? (answer[0] as Record<string, unknown> | undefined)
      : undefined;

    const count: number = Number(row?.["monitorCount"]);

    return Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
  }

  private static async findGlobalProbe(probeId: ObjectID): Promise<Probe> {
    const probe: Probe | null = await ProbeService.findOneById({
      id: probeId,
      select: {
        _id: true,
        name: true,
        isGlobalProbe: true,
        projectId: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!probe || probe.isGlobalProbe !== true || probe.projectId) {
      throw new BadDataException(
        "Only a global probe can be added to the monitors of every project.",
      );
    }

    return probe;
  }
}
