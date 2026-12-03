import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import SortNulls from "../../../Types/BaseDatabase/SortNulls";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "../../Infrastructure/Queue";
import DatabaseService from "../../Services/DatabaseService";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";
import Select from "../../Types/Database/Select";
import Sort from "../../Types/Database/Sort";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import Telemetry from "../Telemetry";
import AppMetrics from "../Telemetry/AppMetrics";
import { Repository } from "typeorm";

/*
 * CLAIMING THE CONNECTIONS WHOSE READ IS DUE, AND QUEUEING THEIR READS.
 *
 * The connections OneUptime reads on a schedule - cloud accounts
 * (CloudConnectionScheduler), AI providers (LlmConnectionScheduler),
 * network controllers (NetworkControllerScheduler) and device managers
 * (DeviceManagementScheduler) - are each claimed and queued by a Workers
 * cron every minute, through this.
 *
 * Due is enabled, not deleted, and next read in the past or never set (a
 * new connection, or one whose settings just changed or that was turned
 * back on). A tick takes them in batches, most overdue first, and those
 * never set before any other:
 *
 *   1. reads up to a batch of due connections, with the columns their
 *      interval and their job are worked out from;
 *   2. claims them in one statement: each one's next read moves on by its
 *      own interval, locked FOR NO KEY UPDATE SKIP LOCKED and checked
 *      again for being due, so a claim never waits for a row another
 *      writer holds and two ticks never claim one connection;
 *   3. queues the read of each one it claimed, in one Redis round trip;
 *      the queue keeps at most one read per connection waiting or running
 *      (deduplication). The read sets the real next read when it ends.
 *
 * and goes on until no due connection is left, its deadline passes, or
 * the Worker queue holds DUE_CONNECTION_READS_MAX_WORKER_BACKLOG jobs
 * waiting: the workers are behind, and what is still due waits in the
 * database, in its order, for the next minute. That bound is what keeps a
 * backlog of reads - after an outage, say - from standing in front of
 * every other job the Worker queue runs; below it, a tick claims as many
 * as are due.
 *
 * Until #12343 each scheduler claimed at most 100 connections a minute, one
 * statement and one queue add at a time, the rest left for the next minute
 * whatever the workers could take: past 500 connections read every five
 * minutes, every read came late. And it took the overdue ones first with
 * Postgres's NULLS LAST, so while a backlog lasted a new connection was
 * never read at all.
 */

// The most due connections read, and claimed in one statement, at a time.
export const DUE_CONNECTION_READS_BATCH_SIZE: number = 500;

/*
 * Claims stop while the Worker queue has this many jobs waiting (waiting,
 * prioritized and delayed, as Queue.getQueueBacklogSize counts them): the
 * workers are behind already, and a read queued now would only wait behind
 * the others - and in front of every other job of the queue. Far above what
 * a healthy queue holds (the workers' autoscaler adds a replica for every
 * 25 waiting), so it does not hold back the reads of a queue that keeps up.
 */
export const DUE_CONNECTION_READS_MAX_WORKER_BACKLOG: number = 1000;

// The minutes between two reads of a connection whose interval reads as none.
export const DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES: number = 15;

// A table name the claim statements may name: an unquoted identifier's letters.
const TABLE_NAME: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

/*
 * The schedulers' kinds of connection, as the metric of what each tick
 * left due names them.
 */
export enum DueConnectionReadKind {
  Cloud = "cloud",
  Llm = "llm",
  NetworkController = "network_controller",
  DeviceManagement = "device_management",
}

// Why a tick stopped claiming.
export enum DueConnectionReadsStop {
  // No due connection is left.
  Done = "done",
  // The Worker queue is behind (DUE_CONNECTION_READS_MAX_WORKER_BACKLOG).
  Backlog = "backlog",
  // The tick's deadline passed.
  Deadline = "deadline",
  // Another claim took every connection of a batch.
  Contended = "contended",
  // The database or the queue failed; said in the log.
  Error = "error",
}

export interface DueConnectionReadsOptions<TModel extends BaseModel> {
  kind: DueConnectionReadKind;
  // What the connections are called in a log line: "Cloud connections".
  label: string;
  service: DatabaseService<TModel>;
  /*
   * The columns its interval and its job are worked out from - never its
   * credentials: the job reads those itself. Its id and its next read are
   * read besides.
   */
  select: Select<TModel>;
  // The minutes between two reads of the connection.
  intervalInMinutesOf: (connection: TModel) => number;
  // The queue job that reads the connection; its payload is the id only.
  jobOf: (connectionId: ObjectID, now: Date) => QueueBulkJobInput;
  now: Date;
  deadline?: JobDeadline | undefined;
}

export interface DueConnectionReadsTick<TModel extends BaseModel> {
  /*
   * The due connections this tick took on, as they were read before it
   * claimed them (their next read as it was): those it claimed, queued or
   * not, and those it could not claim for a database failure. Never one
   * another claim took.
   */
  due: Array<TModel>;
  // How many it claimed: their next read moved on.
  claimed: number;
  // How many of those it queued.
  queued: number;
  stoppedBecause: DueConnectionReadsStop;
  // The read of the due connections failed with this: the caller throws it.
  error?: unknown;
}

// One due connection, and the next read its claim gives it.
export interface PlannedConnectionClaim<TModel extends BaseModel> {
  connection: TModel;
  id: ObjectID;
  claimedUntil: Date;
}

export default class DueConnectionReads {
  /*
   * The statement that claims what a batch planned. Parameters: $1 the
   * connections' ids, $2 the next read each one's claim gives it (in the
   * same order), $3 now. Locks the rows it claims FOR NO KEY UPDATE - not
   * FOR UPDATE, so the foreign key checks of the rows a running read
   * writes, which name the connection, do not wait for it - and skips a
   * row another writer holds rather than waiting for it. A row is claimed
   * only while it is still due: one another claim or a read just moved on
   * is left alone, as is one deleted or turned off since it was read. The
   * UPDATE sits in a CTE so the statement answers with the rows it wrote
   * (TypeORM answers a bare UPDATE ... RETURNING with [rows, count]).
   */
  public static getClaimStatement(tableName: string): string {
    const table: string = DueConnectionReads.quoteTable(tableName);

    return `WITH "planned" AS (
  SELECT "planned"."id", "planned"."claimedUntil"
  FROM unnest($1::uuid[], $2::timestamptz[]) AS "planned"("id", "claimedUntil")
),
"due" AS (
  SELECT c."_id" AS "_id", "planned"."claimedUntil" AS "claimedUntil"
  FROM ${table} AS c
  INNER JOIN "planned" ON "planned"."id" = c."_id"
  WHERE c."deletedAt" IS NULL
    AND c."isEnabled" = true
    AND (c."nextPullAt" IS NULL OR c."nextPullAt" <= $3::timestamptz)
  FOR NO KEY UPDATE OF c SKIP LOCKED
),
"claimed" AS (
  UPDATE ${table} AS c
  SET "nextPullAt" = "due"."claimedUntil"
  FROM "due"
  WHERE c."_id" = "due"."_id"
  RETURNING c."_id" AS "_id"
)
SELECT "_id" FROM "claimed"`;
  }

  /*
   * The statement that hands back claims whose reads could not be queued:
   * each connection's next read goes back to what it was, so the next tick
   * claims it again - unless something moved it on since (a read that ran
   * meanwhile). Parameters: $1 the ids, $2 the next read the claim gave
   * each, $3 the next read each had before (NULL for one never set).
   */
  public static getReleaseStatement(tableName: string): string {
    const table: string = DueConnectionReads.quoteTable(tableName);

    return `WITH "released" AS (
  UPDATE ${table} AS c
  SET "nextPullAt" = "claim"."previous"
  FROM unnest($1::uuid[], $2::timestamptz[], $3::timestamptz[])
    AS "claim"("id", "claimedUntil", "previous")
  WHERE c."_id" = "claim"."id"
    AND c."nextPullAt" = "claim"."claimedUntil"
  RETURNING c."_id" AS "_id"
)
SELECT "_id" FROM "released"`;
  }

  /*
   * The next read a claim gives a connection: one interval on from now. An
   * interval that reads as no number is the fallback, and none is under a
   * minute - a claim that left a connection due would be claimed again by
   * the same tick.
   */
  public static claimedUntil(data: {
    now: Date;
    intervalInMinutes: number;
  }): Date {
    const minutes: number = Number.isFinite(data.intervalInMinutes)
      ? Math.max(1, data.intervalInMinutes)
      : DUE_CONNECTION_READS_FALLBACK_INTERVAL_IN_MINUTES;

    return new Date(data.now.getTime() + minutes * 60 * 1000);
  }

  public static async claimAndQueue<TModel extends BaseModel>(
    options: DueConnectionReadsOptions<TModel>,
  ): Promise<DueConnectionReadsTick<TModel>> {
    const tick: DueConnectionReadsTick<TModel> = {
      due: [],
      claimed: 0,
      queued: 0,
      stoppedBecause: DueConnectionReadsStop.Done,
    };

    // The Worker queue's backlog could not be read: one batch, then stop.
    let isBacklogUnknown: boolean = false;

    while (true) {
      if (options.deadline?.hasPassed()) {
        tick.stoppedBecause = DueConnectionReadsStop.Deadline;
        break;
      }

      if (isBacklogUnknown) {
        tick.stoppedBecause = DueConnectionReadsStop.Backlog;
        break;
      }

      const room: number | null =
        await DueConnectionReads.getRoomInWorkerQueue();

      if (room === null) {
        isBacklogUnknown = true;
      } else if (room <= 0) {
        tick.stoppedBecause = DueConnectionReadsStop.Backlog;
        break;
      }

      const limit: number =
        room === null
          ? DUE_CONNECTION_READS_BATCH_SIZE
          : Math.min(DUE_CONNECTION_READS_BATCH_SIZE, room);

      let due: Array<TModel>;

      try {
        due = await DueConnectionReads.readDue(options, limit);
      } catch (error) {
        logger.error(
          `${options.label}: the ones due for a read could not be read: ${DueConnectionReads.describe(error)}`,
        );
        tick.stoppedBecause = DueConnectionReadsStop.Error;
        tick.error = error;
        break;
      }

      const planned: Array<PlannedConnectionClaim<TModel>> = [];

      for (const connection of due) {
        if (!connection.id) {
          continue;
        }

        planned.push({
          connection,
          id: connection.id,
          claimedUntil: DueConnectionReads.claimedUntil({
            now: options.now,
            intervalInMinutes: options.intervalInMinutesOf(connection),
          }),
        });
      }

      let claimedIds: Set<string> = new Set<string>();

      if (planned.length > 0) {
        try {
          claimedIds = await DueConnectionReads.claim({
            service: options.service,
            planned,
            now: options.now,
          });
        } catch (error) {
          // Still due: the next tick claims them, and the readings say so.
          logger.error(
            `${options.label}: ${planned.length} due for a read could not be claimed; they are claimed next minute: ${DueConnectionReads.describe(error)}`,
          );
          tick.due.push(
            ...planned.map((claim: PlannedConnectionClaim<TModel>): TModel => {
              return claim.connection;
            }),
          );
          tick.stoppedBecause = DueConnectionReadsStop.Error;
          break;
        }
      }

      const claimed: Array<PlannedConnectionClaim<TModel>> = planned.filter(
        (claim: PlannedConnectionClaim<TModel>): boolean => {
          return claimedIds.has(claim.id.toString().toLowerCase());
        },
      );

      tick.claimed += claimed.length;
      tick.due.push(
        ...claimed.map((claim: PlannedConnectionClaim<TModel>): TModel => {
          return claim.connection;
        }),
      );

      if (claimed.length > 0) {
        try {
          await Queue.addJobs(
            QueueName.Worker,
            claimed.map(
              (claim: PlannedConnectionClaim<TModel>): QueueBulkJobInput => {
                return options.jobOf(claim.id, options.now);
              },
            ),
          );
          tick.queued += claimed.length;
        } catch (error) {
          logger.error(
            `${options.label}: ${claimed.length} claimed for a read could not be queued; they are claimed again next minute: ${DueConnectionReads.describe(error)}`,
          );
          await DueConnectionReads.release({
            service: options.service,
            claims: claimed,
          }).catch((releaseError: unknown): void => {
            // They wait for the next read their claim gave them.
            logger.error(
              `${options.label}: ${claimed.length} claimed for a read that could not be queued could not be handed back; they are read when their claim runs out: ${DueConnectionReads.describe(releaseError)}`,
            );
          });
          tick.stoppedBecause = DueConnectionReadsStop.Error;
          break;
        }
      }

      if (due.length < limit) {
        tick.stoppedBecause = DueConnectionReadsStop.Done;
        break;
      }

      if (claimed.length === 0) {
        tick.stoppedBecause = DueConnectionReadsStop.Contended;
        break;
      }
    }

    await DueConnectionReads.recordLeftDue(options, tick);

    return tick;
  }

  /*
   * Up to `limit` due connections, most overdue first and those never set
   * before any other (NULLS FIRST: Postgres puts NULL last in an ascending
   * order), then by id, so two reads of one state come in one order.
   */
  private static async readDue<TModel extends BaseModel>(
    options: DueConnectionReadsOptions<TModel>,
    limit: number,
  ): Promise<Array<TModel>> {
    return await options.service.findBy({
      query: DueConnectionReads.getDueQuery<TModel>(options.now),
      select: {
        ...options.select,
        _id: true,
        nextPullAt: true,
      } as Select<TModel>,
      // A field's order may say where NULL goes; Sort's type has no room for it.
      sort: {
        nextPullAt: { direction: SortOrder.Ascending, nulls: SortNulls.First },
        _id: SortOrder.Ascending,
      } as unknown as Sort<TModel>,
      skip: 0,
      limit,
      props: { isRoot: true },
    });
  }

  private static getDueQuery<TModel extends BaseModel>(
    now: Date,
  ): Query<TModel> {
    return {
      isEnabled: true,
      nextPullAt: QueryHelper.lessThanEqualToOrNull(now),
    } as unknown as Query<TModel>;
  }

  // The ids of the planned claims the statement made.
  public static async claim<TModel extends BaseModel>(data: {
    service: DatabaseService<TModel>;
    planned: Array<PlannedConnectionClaim<TModel>>;
    now: Date;
  }): Promise<Set<string>> {
    const repository: Repository<TModel> = data.service.getRepository();

    const rows: unknown = await repository.manager.query(
      DueConnectionReads.getClaimStatement(repository.metadata.tableName),
      [
        data.planned.map((claim: PlannedConnectionClaim<TModel>): string => {
          return claim.id.toString();
        }),
        data.planned.map((claim: PlannedConnectionClaim<TModel>): string => {
          return claim.claimedUntil.toISOString();
        }),
        data.now.toISOString(),
      ],
    );

    return DueConnectionReads.readIds(rows);
  }

  // The ids of the claims handed back.
  public static async release<TModel extends BaseModel>(data: {
    service: DatabaseService<TModel>;
    claims: Array<PlannedConnectionClaim<TModel>>;
  }): Promise<Set<string>> {
    const repository: Repository<TModel> = data.service.getRepository();

    const rows: unknown = await repository.manager.query(
      DueConnectionReads.getReleaseStatement(repository.metadata.tableName),
      [
        data.claims.map((claim: PlannedConnectionClaim<TModel>): string => {
          return claim.id.toString();
        }),
        data.claims.map((claim: PlannedConnectionClaim<TModel>): string => {
          return claim.claimedUntil.toISOString();
        }),
        data.claims.map(
          (claim: PlannedConnectionClaim<TModel>): string | null => {
            const previous: unknown = (
              claim.connection as unknown as { nextPullAt?: unknown }
            ).nextPullAt;

            return previous instanceof Date ? previous.toISOString() : null;
          },
        ),
      ],
    );

    return DueConnectionReads.readIds(rows);
  }

  /*
   * How many more jobs the Worker queue takes before claims stop, or null
   * when its backlog could not be read.
   */
  private static async getRoomInWorkerQueue(): Promise<number | null> {
    let backlog: number;

    try {
      backlog = await Queue.getQueueBacklogSize(QueueName.Worker);
    } catch (error) {
      logger.warn(
        `The Worker queue's backlog could not be read; one batch of due connection reads is claimed this minute: ${DueConnectionReads.describe(error)}`,
      );
      return null;
    }

    if (typeof backlog !== "number" || !Number.isFinite(backlog)) {
      return null;
    }

    return DUE_CONNECTION_READS_MAX_WORKER_BACKLOG - backlog;
  }

  /*
   * What a tick that stopped early left due: logged, with how many, and
   * recorded on the metric of how far behind each kind's reads are - 0 for
   * a tick that left none due. A tick that stopped on a failure said so
   * already, and records nothing.
   */
  private static async recordLeftDue<TModel extends BaseModel>(
    options: DueConnectionReadsOptions<TModel>,
    tick: DueConnectionReadsTick<TModel>,
  ): Promise<void> {
    if (tick.stoppedBecause === DueConnectionReadsStop.Error) {
      return;
    }

    let leftDue: number | null = 0;

    if (
      tick.stoppedBecause === DueConnectionReadsStop.Backlog ||
      tick.stoppedBecause === DueConnectionReadsStop.Deadline
    ) {
      try {
        leftDue = (
          await options.service.countBy({
            query: DueConnectionReads.getDueQuery<TModel>(options.now),
            props: { isRoot: true },
          })
        ).toNumber();
      } catch {
        // Said without the number below.
        leftDue = null;
      }

      const why: string =
        tick.stoppedBecause === DueConnectionReadsStop.Backlog
          ? `the Worker queue has ${DUE_CONNECTION_READS_MAX_WORKER_BACKLOG} or more jobs waiting, or its backlog could not be read`
          : "this minute's claims ran out of time";

      logger.warn(
        `${options.label}: ${
          leftDue === null ? "those" : leftDue
        } due for a read wait for the next minute: ${why}. ${tick.queued} were queued this minute.`,
      );
    }

    if (leftDue === null) {
      return;
    }

    try {
      if (!Telemetry.isMetricsEnabled()) {
        return;
      }

      AppMetrics.getConnectionReadsLeftDue().record(leftDue, {
        "connection.kind": options.kind,
        reason: tick.stoppedBecause,
      });
    } catch {
      // Metrics never stop the reads.
    }
  }

  private static readIds(rows: unknown): Set<string> {
    const ids: Set<string> = new Set<string>();

    if (!Array.isArray(rows)) {
      return ids;
    }

    for (const row of rows) {
      const id: unknown =
        row && typeof row === "object"
          ? (row as { _id?: unknown })._id
          : undefined;

      if (typeof id === "string" && id) {
        ids.add(id.toLowerCase());
      }
    }

    return ids;
  }

  // A table name from a model's metadata, quoted; refused if it is not one.
  private static quoteTable(tableName: string): string {
    if (!TABLE_NAME.test(tableName)) {
      throw new Error(`Not a table name: ${tableName}`);
    }

    return `"${tableName}"`;
  }

  private static describe(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
  }
}
