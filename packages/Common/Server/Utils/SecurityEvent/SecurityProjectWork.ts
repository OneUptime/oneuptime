import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import Queue, {
  QueueBulkJobInput,
  QueueJob,
  QueueName,
} from "../../Infrastructure/Queue";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
  SemaphorePermit,
} from "../../Infrastructure/Semaphore";
import logger from "../Logger";

/*
 * HOW THE SECURITY PIPELINE SPREADS ITS WORK.
 *
 * The detection rules, the threat-intel feeds (polled and matched), the
 * "Your logs" and telemetry scans, the forwarding to SIEMs, the scheduled
 * hunts and the watchlists' URL imports each run as two halves:
 *
 *  - Every minute a cron reads which projects have work due and puts them
 *    in the pipeline's LINE: a sorted set in Valkey, by when each was put
 *    in it. A project already in line keeps its place, so the one that has
 *    waited longest goes first, and none is in line twice.
 *
 *  - The line is worked through by the pipeline's TURN-TAKERS: queue jobs,
 *    one for each permit of a pool every worker shares, so at most
 *    `maxConcurrentProjects` projects do this work at once and the
 *    databases see a bounded load however many projects there are. The
 *    cron queues as many as projects wait, up to the pool's size, in one
 *    round trip. A turn-taker takes a permit without waiting, and ends at
 *    once when every permit is held. Then it takes the next project from
 *    the line, and the next, for SECURITY_PROJECT_WORK_TURNS_WINDOW_IN_MS,
 *    so a permit is not left idle while projects wait, and no job waits in
 *    a Worker slot (#12148). Before, every project had a queue job of its
 *    own each minute, and each job that found every permit taken held a
 *    Worker slot for up to 45 seconds, waiting for one.
 *
 *  - A project's turn holds the project's LEASE while it works: a Valkey
 *    lock that lasts SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS from the last
 *    time it was kept, and is kept between items. A turn that finds the
 *    lease held - the project is still in a turn that began before the
 *    cron put it in line again - leaves the project to it; a lease nobody
 *    keeps runs out, so a worker that died never holds a project for long.
 *
 *  - A turn-taker starts new items for SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS
 *    from when it started, across all the projects it takes. What is left
 *    waits for the project's next turn, where every engine goes on from its
 *    own cursor.
 */

export interface SecurityProjectWorkDefinition {
  /*
   * A project's turn, as each project's own queue job before #12148. A job
   * of this name - queued by a server not yet updated - puts its project in
   * line. The turn-takers' jobs are named after it (turnsJobNameOf).
   */
  jobName: string;
  // Names the job ids, the deduplication keys, the line, the lease and the permit pool.
  key: string;
  // The most projects doing this work at once, across every worker: the turn-takers.
  maxConcurrentProjects: number;
}

export interface SecurityProjectWorkLease {
  /*
   * Holds the project for another SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS.
   * False when the lease was lost - another job may have the project now -
   * and the turn must stop.
   */
  keep(): Promise<boolean>;
  // Whether this turn may start another item.
  hasTimeLeft(): boolean;
}

/*
 * The lease of work done outside a project job (a test, a direct call): it
 * is never lost and never runs out of time.
 */
export const UNLIMITED_SECURITY_PROJECT_WORK_LEASE: SecurityProjectWorkLease = {
  keep: async (): Promise<boolean> => {
    return true;
  },
  hasTimeLeft: (): boolean => {
    return true;
  },
};

export type SecurityProjectWorkOutcome =
  // The turn ran.
  | "Done"
  // Another job holds this project's lease.
  | "Busy";

// What one turn-taker did.
export interface SecurityProjectWorkTurnsResult {
  /*
   * False when every permit of the pool was taken: the turn-taker took no
   * project, and the line waits for the next minute's turn-takers.
   */
  hasPermit: boolean;
  // The projects whose turn ran.
  turns: number;
  // The projects another job held, left to it.
  busy: number;
}

// How long a lease lasts after it was last kept.
export const SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS: number = 10 * 60 * 1000;
// How long a turn-taker goes on starting new items, from when it started.
export const SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS: number = 4 * 60 * 1000;
/*
 * How long a turn-taker goes on taking projects from the line: just under
 * a minute, so it is done taking them when the next minute's cron queues
 * the turn-takers again.
 */
export const SECURITY_PROJECT_WORK_TURNS_WINDOW_IN_MS: number = 55 * 1000;
/*
 * A turn-taker's timeout: the time budget, plus the longest item started
 * just before it ran out, plus room to record what happened.
 */
export const SECURITY_PROJECT_WORK_JOB_TIMEOUT_IN_MS: number = 12 * 60 * 1000;
/*
 * How long a line is kept after its cron last ran: a line no cron reads any
 * more - a server that runs none of these pipelines - goes away.
 */
export const SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS: number = 60 * 60;
// The projects one command puts in line.
export const SECURITY_PROJECT_WORK_LINE_CHUNK_SIZE: number = 1000;
// The failed turns a turn-taker's error names; the rest are counted.
const FAILED_TURNS_NAMED: number = 10;

const SECURITY_PROJECT_WORK_LINE_KEY_PREFIX: string =
  "security-project-work-line:";

export default class SecurityProjectWork {
  // The turn-takers' job name: the project turn's, with ":Turns".
  public static turnsJobNameOf(work: SecurityProjectWorkDefinition): string {
    return `${work.jobName}:Turns`;
  }

  // The Valkey key of the pipeline's line.
  public static lineKeyOf(work: SecurityProjectWorkDefinition): string {
    return `${SECURITY_PROJECT_WORK_LINE_KEY_PREFIX}${work.key}`;
  }

  /*
   * A turn-taker's job id: the work, the turn-taker and the minute, so ids
   * stay unique over time. Its deduplication key is the same without the
   * minute (turnsDeduplicationIdOf).
   */
  public static turnsJobIdOf(
    work: SecurityProjectWorkDefinition,
    turnTaker: number,
    now: Date,
  ): string {
    return `${this.turnsDeduplicationIdOf(work, turnTaker)}-${Math.floor(
      now.getTime() / 60000,
    )}`;
  }

  /*
   * A turn-taker's deduplication key: at most one job per turn-taker waits,
   * and one more is kept to run after it while it works.
   */
  public static turnsDeduplicationIdOf(
    work: SecurityProjectWorkDefinition,
    turnTaker: number,
  ): string {
    return `${work.key}-turns-${turnTaker}`;
  }

  // Each project once, in the order first seen.
  public static uniqueProjectIds(
    projectIds: Array<ObjectID | undefined>,
  ): Array<ObjectID> {
    const seen: Set<string> = new Set();
    const unique: Array<ObjectID> = [];

    for (const projectId of projectIds) {
      if (!projectId) {
        continue;
      }

      const key: string = projectId.toString();

      if (seen.has(key)) {
        continue;
      }

      seen.add(key);
      unique.push(projectId);
    }

    return unique;
  }

  /*
   * The cron's half: puts each project in the pipeline's line - a project
   * in line already keeps its place - in one transaction, then queues the
   * turn-takers in one round trip to the queue: as many as projects wait,
   * those a turn-taker's window left in line included, up to the pool's
   * size. A turn-taker still waiting is not queued again; one still working
   * has the next run after it. Returns how many projects were put in line,
   * or kept their place in it. Throws when Valkey or the queue cannot take
   * them, so the cron's failure is seen.
   */
  public static async enqueueProjects(
    work: SecurityProjectWorkDefinition,
    projectIds: Array<ObjectID | undefined>,
    now: Date = new Date(),
  ): Promise<number> {
    const projects: Array<ObjectID> = this.uniqueProjectIds(projectIds);
    const lineKey: string = this.lineKeyOf(work);
    const placeInLine: number = now.getTime();
    const transaction: ReturnType<ClientType["multi"]> =
      this.getClientOrThrow().multi();

    for (
      let start: number = 0;
      start < projects.length;
      start += SECURITY_PROJECT_WORK_LINE_CHUNK_SIZE
    ) {
      const placesAndProjects: Array<string | number> = [];

      for (const projectId of projects.slice(
        start,
        start + SECURITY_PROJECT_WORK_LINE_CHUNK_SIZE,
      )) {
        placesAndProjects.push(placeInLine, projectId.toString());
      }

      // NX: a project in line already keeps its place.
      transaction.zadd(lineKey, "NX", ...placesAndProjects);
    }

    transaction.expire(lineKey, SECURITY_PROJECT_WORK_LINE_TTL_IN_SECONDS);
    transaction.zcard(lineKey);

    const results: Array<[Error | null, unknown]> = this.resultsOrThrow(
      await transaction.exec(),
    );
    // ZCARD's answer, last: how many projects wait.
    const waiting: number = Number(results[results.length - 1]?.[1]) || 0;
    const turnTakers: number = Math.min(work.maxConcurrentProjects, waiting);
    const jobs: Array<QueueBulkJobInput> = [];

    for (let turnTaker: number = 0; turnTaker < turnTakers; turnTaker++) {
      jobs.push({
        jobId: this.turnsJobIdOf(work, turnTaker, now),
        jobName: this.turnsJobNameOf(work),
        // Which turn-taker it is; it reads its projects from the line.
        data: { turnTaker },
        options: {
          // A failed turn's project is put in line again by the next minute's cron.
          attempts: 1,
          deduplication: {
            id: this.turnsDeduplicationIdOf(work, turnTaker),
            /*
             * One still working past the minute - a long turn - has the
             * next run as soon as it is done, not a minute later.
             */
            keepLastIfActive: true,
          },
        },
      });
    }

    if (jobs.length > 0) {
      await Queue.addJobs(QueueName.Worker, jobs);
    }

    return projects.length;
  }

  /*
   * A project's own turn, as queued before #12148 by a server not yet
   * updated: its project is put in line, for the turn-takers.
   */
  public static async lineUpJob(
    work: SecurityProjectWorkDefinition,
    job?: QueueJob,
    now: Date = new Date(),
  ): Promise<void> {
    await this.enqueueProjects(work, [this.projectIdOfJob(job)], now);
  }

  // The project a queued turn is for. Its payload is the id only.
  public static projectIdOfJob(job?: QueueJob): ObjectID {
    const projectId: unknown = job?.data?.["projectId"];

    if (typeof projectId !== "string" || !ObjectID.isValidUUID(projectId)) {
      throw new BadDataException("A valid project ID is required.");
    }

    return new ObjectID(projectId);
  }

  /*
   * A turn-taker's job: takes a permit of the pool without waiting, then
   * projects from the line, oldest first, and runs each one's turn under
   * its lease, until the line is empty or the window is over. A project
   * whose turn throws does not stop the rest: the errors are logged, and
   * thrown together at the end, so the job's failure is seen.
   */
  public static async runTurns(
    work: SecurityProjectWorkDefinition,
    turn: (
      projectId: ObjectID,
      lease: SecurityProjectWorkLease,
    ) => Promise<void>,
    options: {
      windowInMs?: number | undefined;
      timeBudgetInMs?: number | undefined;
    } = {},
  ): Promise<SecurityProjectWorkTurnsResult> {
    const startedAt: number = Date.now();
    const takesProjectsUntil: number =
      startedAt +
      (options.windowInMs ?? SECURITY_PROJECT_WORK_TURNS_WINDOW_IN_MS);
    const deadline: number =
      startedAt +
      (options.timeBudgetInMs ?? SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS);
    const result: SecurityProjectWorkTurnsResult = {
      hasPermit: false,
      turns: 0,
      busy: 0,
    };

    let permit: SemaphorePermit;

    try {
      permit = await Semaphore.acquirePermit({
        namespace: `${work.key}-permit`,
        key: "projects",
        limit: work.maxConcurrentProjects,
        lockTimeout: SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
        // Never waits: a turn-taker no permit is left for gives its Worker slot back at once.
        acquireAttemptsLimit: 1,
        onLockLost: (): void => {
          logger.warn(
            `${work.jobName}: a turn-taker lost its permit part way through.`,
          );
        },
      });
    } catch (error) {
      if (error instanceof SemaphoreLockTimeoutError) {
        // Every permit is held.
        return result;
      }

      // Valkey cannot be reached: the job fails, and the line waits.
      throw error;
    }

    result.hasPermit = true;

    const failures: Array<string> = [];

    try {
      while (Date.now() < takesProjectsUntil && Date.now() < deadline) {
        const projectId: ObjectID | null = await this.takeNextInLine(work);

        if (!projectId) {
          break;
        }

        try {
          const outcome: SecurityProjectWorkOutcome = await this.runForProject(
            work,
            projectId,
            (lease: SecurityProjectWorkLease): Promise<void> => {
              return turn(projectId, lease);
            },
            { timeBudgetInMs: deadline - Date.now() },
          );

          if (outcome === "Busy") {
            result.busy++;
          } else {
            result.turns++;
          }
        } catch (error) {
          result.turns++;

          const message: string =
            error instanceof Error ? error.message : String(error);

          failures.push(`project ${projectId.toString()}: ${message}`);
          logger.error(
            `${work.jobName}: project ${projectId.toString()}'s turn failed: ${message}`,
          );
        }
      }
    } finally {
      await Semaphore.releasePermit(permit).catch((): void => {
        // The permit runs out on its own.
      });
    }

    if (failures.length > 0) {
      const unnamed: number = failures.length - FAILED_TURNS_NAMED;

      throw new Error(
        `${work.jobName}: ${failures.length} project turn(s) failed - ${failures
          .slice(0, FAILED_TURNS_NAMED)
          .join("; ")}${unnamed > 0 ? `; and ${unnamed} more` : ""}`,
      );
    }

    return result;
  }

  /*
   * One project's turn: take its lease, then run `turn` with a lease it
   * keeps between items. The lease is given back however the turn ends.
   */
  public static async runForProject(
    work: SecurityProjectWorkDefinition,
    projectId: ObjectID,
    turn: (lease: SecurityProjectWorkLease) => Promise<void>,
    options: { timeBudgetInMs?: number | undefined } = {},
  ): Promise<SecurityProjectWorkOutcome> {
    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        namespace: `${work.key}-lease`,
        key: projectId.toString(),
        lockTimeout: SECURITY_PROJECT_WORK_LEASE_TIMEOUT_IN_MS,
        acquireAttemptsLimit: 1,
        // Held only while kept: a turn that stops keeping it lets go.
        refreshInterval: 0,
      });
    } catch {
      return "Busy";
    }

    try {
      const deadline: number =
        Date.now() +
        (options.timeBudgetInMs ?? SECURITY_PROJECT_WORK_TIME_BUDGET_IN_MS);
      let lost: boolean = false;

      const lease: SecurityProjectWorkLease = {
        keep: async (): Promise<boolean> => {
          if (lost) {
            return false;
          }

          try {
            lost = !(await Semaphore.keepLock(mutex));
          } catch (error) {
            // Valkey cannot be reached: the lease cannot be vouched for.
            logger.error(
              `${work.jobName}: project ${projectId.toString()} could not keep its lease: ${
                error instanceof Error ? error.message : String(error)
              }`,
            );
            lost = true;
          }

          return !lost;
        },
        hasTimeLeft: (): boolean => {
          return !lost && Date.now() < deadline;
        },
      };

      await turn(lease);

      return "Done";
    } finally {
      await Semaphore.release(mutex).catch((): void => {
        // The lease runs out on its own.
      });
    }
  }

  // The project that has waited longest, taken out of the line; null when none waits.
  private static async takeNextInLine(
    work: SecurityProjectWorkDefinition,
  ): Promise<ObjectID | null> {
    const client: ClientType = this.getClientOrThrow();

    for (;;) {
      const taken: Array<string> = await client.zpopmin(this.lineKeyOf(work));
      const projectId: string | undefined = taken[0];

      if (!projectId) {
        return null;
      }

      if (ObjectID.isValidUUID(projectId)) {
        return new ObjectID(projectId);
      }

      logger.warn(
        `${work.jobName}: "${projectId}" in the line is not a project id; it is dropped.`,
      );
    }
  }

  private static getClientOrThrow(): ClientType {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      throw new Error(
        "Valkey is not connected, so the security pipeline's line of projects cannot be read or written.",
      );
    }

    return client;
  }

  // A transaction's answers, once every command in it succeeded.
  private static resultsOrThrow(
    results: Array<[Error | null, unknown]> | null,
  ): Array<[Error | null, unknown]> {
    if (!results) {
      throw new Error("Valkey discarded the transaction.");
    }

    for (const [error] of results) {
      if (error) {
        throw error;
      }
    }

    return results;
  }
}
