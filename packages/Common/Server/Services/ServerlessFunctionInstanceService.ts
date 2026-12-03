import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/ServerlessFunctionInstance";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import LIMIT_MAX from "../../Types/Database/LimitMax";
import QueryHelper from "../Types/Database/QueryHelper";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import logger from "../Utils/Logger";
import { readAffectedRowCount } from "../Utils/Database/HostInventorySweep";
import RecordActorType from "../../Types/Database/RecordActor";

// A function whose instances last seen before `olderThan` are stale.
export interface ServerlessFunctionStaleCutoff {
  serverlessFunctionId: ObjectID;
  olderThan: Date;
}

/*
 * A re-sighting of an instance within this many minutes of the last one
 * recorded writes nothing (recordInstance). Below the ingest maintenance
 * fence's 5 minutes, so every sighting the fence lets through moves
 * lastSeenAt on; it only holds back the ones a fence that lets more through
 * would add (Redis unavailable, say). And far inside the stale threshold
 * (getStaleThresholdMinutes, at least 10), so it never ages a live instance
 * out.
 */
export const INSTANCE_RESIGHTING_WINDOW_MINUTES: number = 4;

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /**
   * Records a serverless function instance (faas.instance) that telemetry
   * has just named, in one statement (#12387): its row at its first
   * sighting, its lastSeenAt moved on at a later one.
   *
   * Ingest calls this for every warm environment of every function, behind
   * a 5-minute maintenance fence for each, and a FaaS platform mints a new
   * environment at every cold start. It used to read the row, then update
   * it through the full update pipeline (or create it through the full
   * create pipeline): a read, and a transaction of several statements, to
   * move one timestamp. None of what that pipeline does applies here: the
   * table sends no realtime events, runs no workflows and keeps no audit
   * log (AuditLogCoverage: Reported), and this service has no hooks. The
   * row is stamped as the ORM stamped it: created by OneUptime itself
   * (RecordActorType.System) at version 1, and its version and updatedAt
   * moved on with each lastSeenAt.
   *
   * A re-sighting within INSTANCE_RESIGHTING_WINDOW_MINUTES of the last one
   * recorded writes nothing. The name is clamped to its column, as every
   * value harvested from telemetry is (truncateStringColumnsToMaxLength):
   * the create refused a longer one, so such an instance was never listed.
   * Two ingest workers that see a new instance at once make one row, where
   * the second create used to fail on the unique index.
   *
   * Best-effort, as it was: a failure is logged and never fails ingest.
   */
  @CaptureSpan()
  public async recordInstance(data: {
    projectId: ObjectID;
    serverlessFunctionId: ObjectID;
    instanceName: string;
  }): Promise<void> {
    try {
      const instanceName: string = String(
        this.truncateStringColumnsToMaxLength({
          instanceName: data.instanceName,
        })["instanceName"],
      );

      await this.getRepository().manager.query(
        `INSERT INTO "ServerlessFunctionInstance" AS i
            ("projectId", "serverlessFunctionId", "instanceName", "lastSeenAt",
              "version", "createdByActorType")
          VALUES ($1, $2, $3, $4, 1, $5)
          ON CONFLICT ("projectId", "serverlessFunctionId", "instanceName")
          DO UPDATE SET "lastSeenAt" = EXCLUDED."lastSeenAt",
            "updatedAt" = now(),
            "version" = i."version" + 1
          WHERE i."lastSeenAt" < EXCLUDED."lastSeenAt" - make_interval(mins => $6::int)`,
        [
          data.projectId.toString(),
          data.serverlessFunctionId.toString(),
          instanceName,
          OneUptimeDate.getCurrentDate(),
          RecordActorType.System,
          INSTANCE_RESIGHTING_WINDOW_MINUTES,
        ],
      );
    } catch (err) {
      /*
       * Inventory is best-effort — a transient error, or a function deleted
       * while ingest still had its id, must never fail ingest.
       */
      logger.warn(
        `ServerlessFunctionInstanceService.recordInstance failed: ${
          err instanceof Error ? err.message : String(err)
        }`,
      );
    }
  }

  /**
   * Hard-delete every instance of one serverless function whose
   * lastSeenAt is older than olderThan. Returns the number of rows
   * removed.
   *
   * faas.instance identifies a warm execution environment, and FaaS
   * platforms recycle those constantly — every cold start mints a new
   * one and nothing ever reports the old one as retired; it simply
   * stops sending. Without this sweep the Instances tab counts every
   * environment that ever ran the function. Called only by the
   * Serverless:CleanupStaleResources worker, which anchors olderThan
   * to the parent function's own lastSeenAt (see the job header for
   * why wall-clock now is the wrong anchor).
   */
  @CaptureSpan()
  public async deleteStaleForFunction(data: {
    serverlessFunctionId: ObjectID;
    olderThan: Date;
  }): Promise<number> {
    return await this.deleteBy({
      query: {
        serverlessFunctionId: data.serverlessFunctionId,
        lastSeenAt: QueryHelper.lessThan(data.olderThan),
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: { isRoot: true },
    });
  }

  /**
   * The stale instances of a page of functions, each against its own
   * cutoff, in one statement (#12362). The worker called
   * deleteStaleForFunction for each connected function every five
   * minutes: a read of the rows through the ORM, then their DELETE, 50,000
   * of each for 50,000 functions. Nothing the ORM's delete does applies to
   * this table: it sends no realtime events, runs no workflows, keeps no
   * audit log, and has no files or custom fields. The functions and their
   * cutoffs go as two arrays, read through the index on
   * serverlessFunctionId. Returns how many instances went.
   */
  @CaptureSpan()
  public async deleteStaleForFunctions(
    functions: Array<ServerlessFunctionStaleCutoff>,
  ): Promise<number> {
    if (functions.length === 0) {
      return 0;
    }

    return readAffectedRowCount(
      await this.getRepository().manager.query(
        `DELETE FROM "ServerlessFunctionInstance" AS i
         USING unnest($1::uuid[], $2::timestamptz[]) AS f("serverlessFunctionId", "olderThan")
         WHERE i."serverlessFunctionId" = f."serverlessFunctionId"
           AND i."lastSeenAt" < f."olderThan"`,
        [
          functions.map((f: ServerlessFunctionStaleCutoff): string => {
            return f.serverlessFunctionId.toString();
          }),
          functions.map((f: ServerlessFunctionStaleCutoff): Date => {
            return f.olderThan;
          }),
        ],
      ),
    );
  }

  /**
   * Helper for the cleanup worker: ingest-cadence aware cutoff.
   * 3x the 5-minute OTel ingest maintenance fence by default. Tune via
   * SERVERLESS_INSTANCE_STALE_MINUTES (min 10).
   */
  public getStaleThresholdDate(nowOverride?: Date): Date {
    const minutes: number = this.getStaleThresholdMinutes();
    return OneUptimeDate.addRemoveMinutes(
      nowOverride || OneUptimeDate.getCurrentDate(),
      -minutes,
    );
  }

  /*
   * Threshold must stay well above the 5-minute OTel ingest maintenance
   * fence (MAINTENANCE_FENCE_TTL_SECONDS in OtelIngestBaseService).
   * recordInstance sits behind that fence per (function, instance), so
   * a live instance's lastSeenAt is legitimately up to ~5 minutes stale
   * during continuous telemetry; a threshold at or below the fence
   * would prune live instances between refreshes. 15 minutes gives 3x
   * headroom and matches ServerlessFunctionService.markDisconnectedFunctions.
   * The floor is 10 minutes, not the fence's nominal 5: the fence key is
   * armed with jitter (300-375 s) behind a 30-second negative memo, so a
   * live row's lastSeenAt can legitimately be close to 7 minutes old. A
   * floor at the nominal TTL would let an override prune live rows.
   * Anything unparseable falls back to the default.
   */
  public getStaleThresholdMinutes(): number {
    const raw: string | undefined =
      process.env["SERVERLESS_INSTANCE_STALE_MINUTES"];
    if (raw) {
      const parsed: number = parseInt(raw, 10);
      if (!isNaN(parsed) && parsed >= 10) {
        return parsed;
      }
    }
    return 15;
  }
}

export default new Service();
