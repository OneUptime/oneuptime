import { CronDispatcher } from "./Cron";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import { QueueName } from "Common/Server/Infrastructure/Queue";
import DatabaseService from "Common/Server/Services/DatabaseService";
import Query from "Common/Server/Types/Database/Query";
import logger from "Common/Server/Utils/Logger";
import { OwnerNotificationKind } from "Common/Types/Notification/OwnerNotificationDelivery";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

/*
 * THE OWNER NOTIFICATION JOBS RUN WHEN THEY HAVE SOMETHING TO TELL (#12153).
 *
 * Each of the 65 owner notification jobs - the owners added, the records
 * created, the notes posted, the state changes, the reminders, the alerts
 * and incidents added to episodes, the members added, of every kind of
 * record - had a schedule of its own, every minute: 93,600 runs a day on
 * every install, each a queue job, a lock taken and released, and two to
 * four queries, nearly all of which found nothing to tell.
 *
 * Now one job, OwnerNotifications:Dispatch, runs every minute in their
 * place. It looks for the work of all of them in one statement - for each
 * job, whether any row it reads to find what to tell is there, and whether
 * a stopped run left any of its notifications part way - and queues only
 * the jobs that have some (OwnerNotificationDispatch). A job runs as it
 * did: the same reads, the same lock, the same time limit, each record
 * taken by one run alone. So a new owner, note or state change is told
 * within the minute, as before, and an idle install runs one job a minute,
 * with one query, instead of 65.
 *
 * What a job reads to find what to tell is said where the job registers
 * (whenThereIsWork): the rows of each table it reads - the same query, by
 * the same service - and the kinds of notification it resumes.
 * OwnerNotificationJobsWork.test.ts runs every job with nothing to tell and
 * checks it reads exactly those rows and kinds: a row a job reads that the
 * dispatcher does not look for would never be told.
 */

export const OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME: string =
  "OwnerNotifications:Dispatch";

// The rows of one table a job reads to find what it has to tell.
export interface OwnerNotificationRows {
  service: DatabaseService<BaseModel>;
  // As the job reads them: the same query, through the same service.
  query: Query<BaseModel>;
}

// Rows of a table, the query checked against the service's own model.
export function rowsOf<TModel extends BaseModel>(
  service: DatabaseService<TModel>,
  query: Query<TModel>,
): OwnerNotificationRows {
  return {
    service: service as unknown as DatabaseService<BaseModel>,
    query: query as unknown as Query<BaseModel>,
  };
}

// Rows of a table, read by each of `queries`.
export function rowsOfEach<TModel extends BaseModel>(
  service: DatabaseService<TModel>,
  queries: Array<Query<TModel>>,
): Array<OwnerNotificationRows> {
  return queries.map((query: Query<TModel>): OwnerNotificationRows => {
    return rowsOf(service, query);
  });
}

// What a job reads to find what it has to tell: when a row of it is there, the job has work.
export interface OwnerNotificationWork {
  // The kinds of notification it resumes (OwnerNotificationDeliveries.resume).
  kinds: Array<OwnerNotificationKind>;
  // The rows it reads to find what to tell, run at `now`.
  rows: (now: Date) => Array<OwnerNotificationRows>;
  /*
   * Whether it waits, reading and sending nothing: while every product of
   * its rows is switched off on the server (isOwnerWorkOff). The job asks
   * too; the dispatcher asks only of a job that has work.
   */
  isOff?: (() => Promise<boolean>) | undefined;
}

// A job the dispatcher runs.
export interface DispatchedOwnerNotificationJob {
  jobName: string;
  // The queue it runs on, as its schedule did.
  queueName: QueueName;
  work: OwnerNotificationWork;
}

export default class OwnerNotificationJobs {
  private static jobs: Map<string, DispatchedOwnerNotificationJob> = new Map<
    string,
    DispatchedOwnerNotificationJob
  >();

  /*
   * The dispatcher of a job, for RunCron's dispatchedBy: the job runs in a
   * minute only when `work` finds something for it to tell.
   */
  public static whenThereIsWork(work: OwnerNotificationWork): CronDispatcher {
    return {
      jobName: OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
      add: (job: {
        jobName: string;
        queueName: QueueName;
        schedule: string;
      }): void => {
        /*
         * The dispatcher looks every minute: a job meant to run less often
         * is run as often as that, never less, and so tells nobody later.
         */
        if (job.schedule !== EVERY_MINUTE) {
          logger.warn(
            `${job.jobName}: its schedule is "${job.schedule}", and ${OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME} looks for its work every minute.`,
            { service: "workers" },
          );
        }

        OwnerNotificationJobs.jobs.set(job.jobName, {
          jobName: job.jobName,
          queueName: job.queueName,
          work: work,
        });
      },
    };
  }

  // Every job the dispatcher runs, in the order they registered.
  public static getJobs(): Array<DispatchedOwnerNotificationJob> {
    return Array.from(this.jobs.values());
  }
}
