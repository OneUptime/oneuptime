import OwnerNotificationJobs, {
  DispatchedOwnerNotificationJob,
  OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
  OwnerNotificationRows,
} from "./OwnerNotificationJobs";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import PostgresAppInstance, {
  DatabaseSource,
} from "Common/Server/Infrastructure/PostgresDatabase";
import Queue, {
  QueueBulkJobInput,
  QueueName,
} from "Common/Server/Infrastructure/Queue";
import DatabaseService from "Common/Server/Services/DatabaseService";
import OwnerNotificationDeliveryService from "Common/Server/Services/OwnerNotificationDeliveryService";
import QueryUtil from "Common/Server/Types/Database/QueryUtil";
import logger from "Common/Server/Utils/Logger";
import OwnerNotificationDeliveries from "Common/Server/Utils/Notification/OwnerNotificationDeliveries";
import { OwnerNotificationKind } from "Common/Types/Notification/OwnerNotificationDelivery";

/*
 * HOW THE DISPATCHER FINDS THE OWNER NOTIFICATION JOBS THAT HAVE WORK, AND
 * RUNS THEM (#12153; the jobs: OwnerNotificationJobs).
 *
 * Every minute, one statement:
 *
 *   - for each table a job reads to find what to tell, whether a row of it
 *     is there - EXISTS of the job's own query, written by TypeORM as the
 *     job's read is (not the deleted rows), so it can use whatever index
 *     the job's own read uses;
 *   - and the kinds of notification a stopped run left part way, or with
 *     its feed item unwritten (OwnerNotificationDeliveryService
 *     .getKindsLeftPartWaySql): each run resumes those of its own kinds.
 *
 * Each job with a row there, or a kind left, is queued on the queue its
 * schedule used, as its schedule queued it: under its own name, so a worker
 * runs it as a scheduled run - one run of a job at a time (CronLock), its
 * time limit, its deadline. A job still waiting or running from an earlier
 * minute is not queued again (the queue's deduplication): as a run of its
 * schedule that found the last one going was skipped, so nothing piles up
 * behind a slow run. It is queued ahead of the jobs already waiting: the
 * dispatcher's own run waited its turn in the queue, as the job's schedule
 * did, and the job does not wait a second time. A job waits while every
 * product of its rows is off (isOff), as it would have read nothing then.
 *
 * Nothing the dispatcher could not look at is passed over: a job whose rows
 * cannot be written as SQL runs anyway, and if the statement fails, every
 * job runs, as their schedules ran them.
 */

// What the statement answers, row by row.
interface ProbeRow {
  // A table with a row there: the job it is of (OwnerNotificationProbe.sourceJobs).
  source: number | null;
  // A kind of notification left part way.
  kind: string | null;
}

// The one statement, and the job each table of it is read for.
export interface OwnerNotificationProbe {
  sql: string;
  parameters: Array<unknown>;
  // The job each `source` of the answer stands for, by number.
  sourceJobs: Array<DispatchedOwnerNotificationJob>;
  // The jobs whose rows could not be written as SQL: run as if they had work.
  unprobed: Array<DispatchedOwnerNotificationJob>;
}

// The SQL of a part, numbering its own parameters from $1.
interface StatementPart {
  sql: string;
  parameters: Array<unknown>;
}

type ModelQueryBuilder = ReturnType<
  DatabaseService<BaseModel>["getQueryBuilder"]
>;

const POSITIONAL_PARAMETER: RegExp = /\$(\d+)/g;

// The alias each table is read under.
const ROW_ALIAS: string = "pending";

export default class OwnerNotificationDispatch {
  /*
   * One minute's look (see the top of this file): the jobs with work, each
   * queued, and handed back.
   */
  public static async dispatch(data: {
    now: Date;
    jobs?: Array<DispatchedOwnerNotificationJob> | undefined;
  }): Promise<Array<DispatchedOwnerNotificationJob>> {
    const jobs: Array<DispatchedOwnerNotificationJob> =
      data.jobs || OwnerNotificationJobs.getJobs();

    if (jobs.length === 0) {
      return [];
    }

    const withWork: Array<DispatchedOwnerNotificationJob> =
      await this.findJobsWithWork({ now: data.now, jobs: jobs });

    const toRun: Array<DispatchedOwnerNotificationJob> =
      await this.leaveOutJobsThatWait(withWork);

    await this.queueRuns({ jobs: toRun, now: data.now });

    if (toRun.length > 0) {
      logger.debug(
        `${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: queued ${toRun
          .map((job: DispatchedOwnerNotificationJob): string => {
            return job.jobName;
          })
          .join(", ")}.`,
        { service: "workers" },
      );
    }

    return toRun;
  }

  /*
   * The jobs with something to tell at `now`, in the order given: one
   * statement for all of them. Every job, when the statement fails; none,
   * without a database to look in, where none of them could read either.
   */
  public static async findJobsWithWork(data: {
    now: Date;
    jobs: Array<DispatchedOwnerNotificationJob>;
  }): Promise<Array<DispatchedOwnerNotificationJob>> {
    const dataSource: DatabaseSource | null = PostgresAppInstance.isConnected()
      ? PostgresAppInstance.getDataSource()
      : null;

    if (!dataSource) {
      logger.warn(
        `${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME}: the database is not connected; looking again next minute.`,
        { service: "workers" },
      );
      return [];
    }

    const probe: OwnerNotificationProbe = this.getProbe(data);

    let answer: Array<ProbeRow> = [];

    try {
      answer = await dataSource.query(probe.sql, probe.parameters);
    } catch (error) {
      logger.error(
        `${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME} could not look for the owner notification jobs' work, so it runs every one of them this minute.`,
        { service: "workers" },
      );
      logger.error(error, { service: "workers" });
      return data.jobs;
    }

    const withWork: Set<DispatchedOwnerNotificationJob> =
      new Set<DispatchedOwnerNotificationJob>(probe.unprobed);
    const kindsLeft: Set<string> = new Set<string>();

    for (const row of answer) {
      if (row.source !== null && row.source !== undefined) {
        const job: DispatchedOwnerNotificationJob | undefined =
          probe.sourceJobs[Number(row.source)];

        if (job) {
          withWork.add(job);
        }
      }

      if (row.kind) {
        kindsLeft.add(row.kind);
      }
    }

    return data.jobs.filter((job: DispatchedOwnerNotificationJob): boolean => {
      return (
        withWork.has(job) ||
        job.work.kinds.some((kind: OwnerNotificationKind): boolean => {
          return kindsLeft.has(kind);
        })
      );
    });
  }

  /*
   * The statement (see the top of this file): its parameters are the time
   * before which a notification left part way is resumed, then each part's
   * own, renumbered after those before it.
   */
  public static getProbe(data: {
    now: Date;
    jobs: Array<DispatchedOwnerNotificationJob>;
  }): OwnerNotificationProbe {
    const parameters: Array<unknown> = [
      OwnerNotificationDeliveries.getLeftAloneSince(data.now),
    ];

    const parts: Array<string> = [
      `SELECT NULL::integer AS "source", "leftPartWay"."kind"::text AS "kind" FROM (${OwnerNotificationDeliveryService.getKindsLeftPartWaySql(
        "$1::timestamptz",
      )}) AS "leftPartWay"`,
    ];

    const sourceJobs: Array<DispatchedOwnerNotificationJob> = [];
    const unprobed: Array<DispatchedOwnerNotificationJob> = [];

    for (const job of data.jobs) {
      let jobParts: Array<StatementPart> = [];

      try {
        jobParts = job.work
          .rows(data.now)
          .map((rows: OwnerNotificationRows): StatementPart => {
            return this.getExistsPart(rows);
          });
      } catch (error) {
        logger.error(
          `${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME} could not write what ${job.jobName} reads as SQL, so it runs ${job.jobName} this minute.`,
          { service: "workers" },
        );
        logger.error(error, { service: "workers" });
        unprobed.push(job);
        continue;
      }

      for (const part of jobParts) {
        const source: number = sourceJobs.length;
        const offset: number = parameters.length;

        sourceJobs.push(job);
        parts.push(
          `SELECT ${source}::integer AS "source", NULL::text AS "kind" WHERE EXISTS (${part.sql.replace(
            POSITIONAL_PARAMETER,
            (_match: string, position: string): string => {
              return `$${Number(position) + offset}`;
            },
          )})`,
        );
        parameters.push(...part.parameters);
      }
    }

    return {
      sql: parts.join("\nUNION ALL\n"),
      parameters: parameters,
      sourceJobs: sourceJobs,
      unprobed: unprobed,
    };
  }

  /*
   * A SELECT of the rows a job reads, as its read (DatabaseService.findBy)
   * writes them: the query serialized the same way, and the deleted rows
   * left out.
   */
  private static getExistsPart(rows: OwnerNotificationRows): StatementPart {
    const queryBuilder: ModelQueryBuilder = rows.service
      .getQueryBuilder(ROW_ALIAS)
      .select("1")
      .setFindOptions({
        where: QueryUtil.serializeQuery(rows.service.modelType, {
          ...rows.query,
        }) as never,
      });

    const [sql, parameters]: [string, Array<unknown>] =
      queryBuilder.getQueryAndParameters();

    return { sql: sql, parameters: parameters };
  }

  /*
   * The jobs that would read and send nothing now - every product of their
   * rows switched off on the server (isOff) - left out. One whose answer
   * cannot be had runs: it asks again itself.
   */
  private static async leaveOutJobsThatWait(
    jobs: Array<DispatchedOwnerNotificationJob>,
  ): Promise<Array<DispatchedOwnerNotificationJob>> {
    const toRun: Array<DispatchedOwnerNotificationJob> = [];

    for (const job of jobs) {
      if (job.work.isOff) {
        let isOff: boolean = false;

        try {
          isOff = await job.work.isOff();
        } catch (error) {
          logger.error(
            `${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME} could not tell whether ${job.jobName} waits for a product switched off, so it runs it.`,
            { service: "workers" },
          );
          logger.error(error, { service: "workers" });
        }

        if (isOff) {
          continue;
        }
      }

      toRun.push(job);
    }

    return toRun;
  }

  /*
   * Queues a run of each job on its queue, under its name, ahead of the jobs
   * waiting there (see the top of this file). A job still waiting or running
   * is not queued again: its deduplication id is its name.
   */
  public static async queueRuns(data: {
    jobs: Array<DispatchedOwnerNotificationJob>;
    now: Date;
  }): Promise<void> {
    const minute: number = Math.floor(data.now.getTime() / (60 * 1000));
    const runsByQueue: Map<QueueName, Array<QueueBulkJobInput>> = new Map<
      QueueName,
      Array<QueueBulkJobInput>
    >();

    for (const job of data.jobs) {
      const runs: Array<QueueBulkJobInput> =
        runsByQueue.get(job.queueName) || [];

      runs.push({
        jobId: `${this.getRunKey(job.jobName)}-${minute}`,
        jobName: job.jobName,
        data: {},
        options: {
          deduplication: {
            id: this.getRunKey(job.jobName),
          },
          lifo: true,
        },
      });

      runsByQueue.set(job.queueName, runs);
    }

    for (const [queueName, runs] of runsByQueue) {
      await Queue.addJobs(queueName, runs);
    }
  }

  // What a job's queued runs are known by: one waiting or running at a time.
  public static getRunKey(jobName: string): string {
    return `owner-notification-run-${jobName}`;
  }
}
