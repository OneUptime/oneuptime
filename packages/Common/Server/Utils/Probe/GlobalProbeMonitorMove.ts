import MonitorProbeService, {
  Service as MonitorProbeServiceClass,
} from "../../Services/MonitorProbeService";
import MonitorService from "../../Services/MonitorService";
import ProbeService from "../../Services/ProbeService";
import QueryHelper from "../../Types/Database/QueryHelper";
import logger from "../Logger";
import MonitorTieOnProbeChange from "../NetworkDevice/MonitorTieOnProbeChange";
import Probe from "../../../Models/DatabaseModels/Probe";
import OneUptimeDate from "../../../Types/Date";
import RecordActorType from "../../../Types/Database/RecordActor";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import { GlobalProbeMonitorMoveResult } from "../../../Types/Probe/GlobalProbeMonitorMove";
import { EntityManager } from "typeorm";

/*
 * MOVE MONITORS OF A GLOBAL PROBE TO ANOTHER (OneUptime issue #12952;
 * Types/Probe/GlobalProbeMonitorMove says why it is a master admin's step
 * and never the server's own).
 *
 * One statement, so one transaction: every monitor probe row of the probe
 * moved from - one per monitor - names the probe moved to, except for a
 * monitor that already has a row of that probe, which keeps both. Each row
 * moved is reset as a row whose probe changes always was
 * (MonitorProbeService.onUpdateSuccess): the old probe's last check and its
 * times cleared, and due now. Its switch (isEnabled), its project and its
 * monitor are kept, and it says it was last changed by a server admin
 * (RecordActor), the one who asked when the request names them.
 *
 * Moving again moves nothing more: the rows left on the probe moved from
 * are of monitors that run on both. One move runs at a time
 * (MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY, in the move's own transaction), so
 * a move started while another runs reads what that one wrote: two probes
 * moved to one at the same time never give a monitor that ran on both two
 * rows of it. Within a move, the UPDATE checks again what it locked, and
 * passes over a row that no longer names the probe moved from.
 *
 * Then, without the request waiting for them (followUp):
 *   - the probe moved to is told its monitors are due
 *     (MonitorProbeService.markProbesPending, #12311);
 *   - the probe flags of every monitor on it are worked out again
 *     (MonitorService.refreshProbeStatus): a monitor that had only the dead
 *     probe was "all probes disconnected", and its owners hear, in one
 *     message per project, that it is checked again;
 *   - the network device each moved monitor checks is worked out again
 *     (MonitorTieOnProbeChange, #9904), as for any probe added to a monitor.
 */

/*
 * $1 the probe moved from, $2 the probe moved to, $3 now, $4 the master
 * admin who asked (or null), $5 RecordActorType.MasterAdmin. Every
 * sub-statement reads the rows as they were before the UPDATE, so
 * "alreadyOnTarget" counts the monitors the move passed over.
 */
export const MOVE_GLOBAL_PROBE_MONITORS_STATEMENT: string = `
  WITH "candidates" AS (
    SELECT DISTINCT ON (mp."monitorId") mp."_id"
    FROM "MonitorProbe" mp
    WHERE mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
      AND mp."monitorId" IS NOT NULL
      AND NOT EXISTS (
        SELECT 1
        FROM "MonitorProbe" target_row
        WHERE target_row."monitorId" = mp."monitorId"
          AND target_row."probeId" = $2::uuid
          AND target_row."deletedAt" IS NULL
      )
    ORDER BY mp."monitorId", mp."createdAt" ASC, mp."_id" ASC
  ),
  "moved" AS (
    UPDATE "MonitorProbe" AS mp
    SET "probeId" = $2::uuid,
      "lastMonitoringLog" = '{}'::jsonb,
      "lastCheckTimes" = '{}'::jsonb,
      "lastPingAt" = $3::timestamptz,
      "nextPingAt" = $3::timestamptz,
      "updatedAt" = now(),
      "version" = mp."version" + 1,
      "lastModifiedAt" = $3::timestamptz,
      "lastModifiedByActorType" = $5::varchar,
      "lastModifiedByActorId" = NULL,
      "lastModifiedByUserId" = $4::uuid
    FROM "candidates"
    WHERE mp."_id" = "candidates"."_id"
      AND mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
    RETURNING mp."monitorId"::text AS "monitorId"
  ),
  "alreadyOnTarget" AS (
    SELECT COUNT(DISTINCT mp."monitorId")::int AS "count"
    FROM "MonitorProbe" mp
    WHERE mp."probeId" = $1::uuid
      AND mp."deletedAt" IS NULL
      AND mp."monitorId" IS NOT NULL
      AND EXISTS (
        SELECT 1
        FROM "MonitorProbe" target_row
        WHERE target_row."monitorId" = mp."monitorId"
          AND target_row."probeId" = $2::uuid
          AND target_row."deletedAt" IS NULL
      )
  )
  SELECT
    COALESCE((SELECT array_agg("monitorId") FROM "moved"), ARRAY[]::text[]) AS "movedMonitorIds",
    (SELECT "count" FROM "alreadyOnTarget") AS "alreadyOnTargetCount"
`;

// Taken before the move, in its transaction: one move at a time.
export const MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY: string =
  "global-probe-monitor-move";

const LOCK_STATEMENT: string =
  "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";

// Runs one statement and hands back what Postgres answered.
export type GlobalProbeMoveQueryRunner = (
  sql: string,
  parameters: Array<unknown>,
) => Promise<unknown>;

// What the statement answered, read.
export interface GlobalProbeMoveAnswer {
  movedMonitorIds: Array<ObjectID>;
  alreadyOnTargetMonitorCount: number;
}

export default class GlobalProbeMonitorMove {
  /*
   * Moves every monitor of `fromProbeId` to `toProbeId`, both global
   * probes, and says how many moved and how many already ran on both.
   * Throws BadDataException for a probe that is not a global probe, or the
   * same probe twice: nothing is written then.
   */
  public static async move(data: {
    fromProbeId: ObjectID;
    toProbeId: ObjectID;
    // The master admin who asked, for the server's log.
    movedByUserId?: ObjectID | undefined;
    // For tests: the statement's runner, MonitorProbeService's by default.
    runQuery?: GlobalProbeMoveQueryRunner | undefined;
  }): Promise<GlobalProbeMonitorMoveResult> {
    if (data.fromProbeId.toString() === data.toProbeId.toString()) {
      throw new BadDataException(
        "Pick another global probe to move the monitors to.",
      );
    }

    const probes: Array<Probe> = await ProbeService.findBy({
      query: {
        _id: QueryHelper.any([data.fromProbeId, data.toProbeId]),
      },
      select: {
        _id: true,
        name: true,
        isGlobalProbe: true,
        projectId: true,
      },
      skip: 0,
      limit: 2,
      props: {
        isRoot: true,
      },
    });

    const fromProbe: Probe = GlobalProbeMonitorMove.findGlobalProbe(
      probes,
      data.fromProbeId,
      "The probe to move monitors from is not a global probe.",
    );
    const toProbe: Probe = GlobalProbeMonitorMove.findGlobalProbe(
      probes,
      data.toProbeId,
      "The probe to move monitors to is not a global probe.",
    );

    const runQuery: GlobalProbeMoveQueryRunner =
      data.runQuery ||
      GlobalProbeMonitorMove.inOneTransaction(
        MonitorProbeService.getRepository().manager,
      );

    const answer: GlobalProbeMoveAnswer = GlobalProbeMonitorMove.readAnswer(
      await runQuery(MOVE_GLOBAL_PROBE_MONITORS_STATEMENT, [
        data.fromProbeId.toString(),
        data.toProbeId.toString(),
        OneUptimeDate.getCurrentDate(),
        data.movedByUserId?.toString() || null,
        RecordActorType.MasterAdmin,
      ]),
    );

    logger.info(
      `Move Monitors: ${answer.movedMonitorIds.length} monitor(s) of global probe ${fromProbe.name || ""} (${data.fromProbeId.toString()}) moved to global probe ${toProbe.name || ""} (${data.toProbeId.toString()}); ${answer.alreadyOnTargetMonitorCount} already ran on both and were left as they were. Asked by master admin ${data.movedByUserId?.toString() || "unknown"}.`,
    );

    if (answer.movedMonitorIds.length > 0) {
      void GlobalProbeMonitorMove.followUp({
        toProbeId: data.toProbeId,
        movedMonitorIds: answer.movedMonitorIds,
      });
    }

    return {
      movedMonitorCount: answer.movedMonitorIds.length,
      alreadyOnTargetMonitorCount: answer.alreadyOnTargetMonitorCount,
    };
  }

  /*
   * Runs the move's statement in a transaction of its own, once it holds
   * the move's lock (MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY). The statement
   * reads the rows only then, so it sees what a move before it wrote.
   */
  public static inOneTransaction(
    manager: EntityManager,
  ): GlobalProbeMoveQueryRunner {
    return async (
      sql: string,
      parameters: Array<unknown>,
    ): Promise<unknown> => {
      return await manager.transaction(
        async (transaction: EntityManager): Promise<unknown> => {
          await transaction.query(LOCK_STATEMENT, [
            MOVE_GLOBAL_PROBE_MONITORS_LOCK_KEY,
          ]);

          return await transaction.query(sql, parameters);
        },
      );
    };
  }

  /*
   * What follows a move, once it is saved: the probe moved to is told its
   * monitors are due, the flags of its monitors are worked out again (and
   * their owners told they are checked again), and the network device each
   * moved monitor checks. Never throws: the move is saved already.
   */
  public static async followUp(data: {
    toProbeId: ObjectID;
    movedMonitorIds: Array<ObjectID>;
  }): Promise<void> {
    MonitorProbeServiceClass.markProbesPending([data.toProbeId]);

    try {
      await MonitorService.refreshProbeStatus(data.toProbeId);
    } catch (err) {
      logger.error(
        `Move Monitors: could not work out again the probe status of the monitors of global probe ${data.toProbeId.toString()}:`,
      );
      logger.error(err);
    }

    try {
      await MonitorTieOnProbeChange.followProbesOf(data.movedMonitorIds);
    } catch (err) {
      logger.error(
        `Move Monitors: could not work out again the network devices of the monitors moved to global probe ${data.toProbeId.toString()}:`,
      );
      logger.error(err);
    }
  }

  // The statement's one row, read; nothing moved for an answer it cannot read.
  public static readAnswer(answer: unknown): GlobalProbeMoveAnswer {
    const row: Record<string, unknown> | undefined = Array.isArray(answer)
      ? (answer[0] as Record<string, unknown> | undefined)
      : undefined;

    const ids: unknown = row?.["movedMonitorIds"];
    const movedMonitorIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const id of Array.isArray(ids) ? ids : []) {
      const text: string = typeof id === "string" ? id.toLowerCase() : "";

      if (!ObjectID.isValidUUID(text) || seen.has(text)) {
        continue;
      }

      seen.add(text);
      movedMonitorIds.push(new ObjectID(text));
    }

    const count: number = Number(row?.["alreadyOnTargetCount"]);

    return {
      movedMonitorIds: movedMonitorIds,
      alreadyOnTargetMonitorCount:
        Number.isFinite(count) && count > 0 ? Math.floor(count) : 0,
    };
  }

  private static findGlobalProbe(
    probes: Array<Probe>,
    probeId: ObjectID,
    notGlobalMessage: string,
  ): Probe {
    const probe: Probe | undefined = probes.find((candidate: Probe) => {
      return candidate.id?.toString() === probeId.toString();
    });

    if (!probe || probe.isGlobalProbe !== true || probe.projectId) {
      throw new BadDataException(notGlobalMessage);
    }

    return probe;
  }
}
