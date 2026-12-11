import Queue, { QueueJob, QueueName } from "../../Infrastructure/Queue";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import { CreatedFollowUpProgress } from "./CreatedFollowUpSteps";
import { QUEUE_JOB_READY_AT_KEY } from "../../../Types/Queue/QueueJobReadyAt";

/*
 * WHAT A NEW INCIDENT OR ALERT SETS OFF, RUN AS A DURABLE, BOUNDED QUEUE JOB
 * (#12323).
 *
 * A record's create starts a long run of steps (its service's
 * onCreateSuccess): its rules and owners, paging its on-call, grouping, then
 * its Slack and Microsoft Teams channels, its "Created" message, its SLA,
 * reminders, the AI investigation and remediation. These used to run in the
 * process that created the record, all of them, unbounded and unawaited.
 * This caused two problems:
 *
 *   - In a storm, a thousand monitors going down at once, thousands of
 *     these runs went on together in whichever servers made the records.
 *     Most of their time went to Slack and Microsoft Teams. They held the
 *     database connections that ingest needed, so ingest starved.
 *   - When that server stopped, by a deploy or by running out of memory,
 *     every run still going was lost. Pages, owner rules, SLAs and grouping
 *     never happened for those records, and nothing noticed.
 *
 * Now the create queues one job for the record, before it returns. The job
 * is in Valkey, keyed by the record (RecordCreatedFollowUp queue). The run
 * is split in two:
 *
 *   - FIRST STEPS, here, in the process that made the record: its rules,
 *     owners and labels, paging, grouping, and the waits for the owners
 *     its notification rules match on. These are quick, they talk to no
 *     chat tool, and a page must never queue behind anybody's Slack
 *     (#12324), so they run at once, as before.
 *   - THE REST, in the job: channels, "Created", the messages held behind
 *     it, video calls, the SLA, reminders, AI and remediation. Each worker
 *     process runs RECORD_CREATED_FOLLOW_UP_CONCURRENCY jobs at a time. A
 *     project with many new records waits behind a project with few
 *     (getPriority), so one project's storm does not hold up the channels
 *     of every other.
 *
 * The job is added delayed, by its lease (LEASE_MS), and this process keeps
 * putting the delay back while its first steps run (the handle's
 * heartbeat). Once they are done, it hands the rest over: it marks the job
 * Rest and promotes it, and a worker runs it at once. If this process
 * stops first, the heartbeat stops with it. The lease then runs out and a
 * worker takes the job over from the start: it runs the first steps again,
 * then the rest (the service's takeOverCreated*). Every first step can be
 * run again. Owners and labels already in are not added twice, and grouping
 * leaves a record that has an episode alone. The record's on-call policies
 * are claimed before any is paged, so a second run pages only those that
 * have not run (OnCallPoliciesStart). A record created just before its
 * server stopped is therefore still paged, given its owners and its SLA,
 * and grouped, about a lease later.
 *
 * A first step that fails here - the paging step, whose feed entries a
 * failed write now fails (#13540, #13554, #13595) - was only logged: the
 * job, handed the rest, never ran it again, and on a server that kept
 * running it was lost. Now it is left to the job (leaveToJob): the
 * hand-over names it, with what the job needs to run it, and the job runs
 * it again before the rest, as its take-over runs it, and again on its own
 * backoff until it is done. Only that step: what only this server can do
 * is still done here (#13595).
 *
 * Without Valkey, or when the job cannot be added in time, the job is not
 * used: every step runs here, as it always did, and an add that lands late
 * is taken back. Setting RECORD_CREATED_FOLLOW_UP_IN_QUEUE to false does
 * the same for every record.
 *
 * A new incident or alert episode goes the same way (#12531): its first
 * steps are its privacy, first state, owners, rules and pages; the rest is
 * its channels and its "Episode Created" message.
 */

export const RECORD_CREATED_FOLLOW_UP_JOB: string = "RecordCreatedFollowUp";

export enum CreatedRecordType {
  Incident = "Incident",
  Alert = "Alert",
  IncidentEpisode = "IncidentEpisode",
  AlertEpisode = "AlertEpisode",
}

/*
 * The field a log line, a job's telemetry (TelemetryContext) and a held
 * message (WorkspaceCreatedMessageFirst) name a record of each type by.
 */
export type CreatedRecordKey =
  | "incidentId"
  | "alertId"
  | "incidentEpisodeId"
  | "alertEpisodeId";

const RECORD_KEY_OF_TYPE: Readonly<
  Record<CreatedRecordType, CreatedRecordKey>
> = {
  [CreatedRecordType.Incident]: "incidentId",
  [CreatedRecordType.Alert]: "alertId",
  [CreatedRecordType.IncidentEpisode]: "incidentEpisodeId",
  [CreatedRecordType.AlertEpisode]: "alertEpisodeId",
};

export enum RecordCreatedFollowUpStage {
  // The server that made the record runs its first steps.
  FirstSteps = "FirstSteps",
  // They are done: the job runs the rest.
  Rest = "Rest",
}

// What the job holds: the record, and what its steps need (`context`).
export interface RecordCreatedFollowUpJobData extends JSONObject {
  recordType: CreatedRecordType;
  recordId: string;
  projectId: string;
  stage: RecordCreatedFollowUpStage;
  /*
   * What the create knew and the record does not keep: how far along it
   * started, when its feed starts, who made it. Written and read by the
   * record's service.
   */
  context: JSONObject;
  /*
   * Once the rest is handed over: when, in milliseconds since the epoch
   * (QUEUE_JOB_READY_AT_KEY). The job waits for a worker from then, which
   * neither the time it was added nor its delay says, so OneUptime Health
   * reads how long it has waited from this (#13072).
   */
  readyAt?: number | undefined;
  /*
   * The first steps that failed where the record was made, left to the job
   * (RecordCreatedFollowUpHandle.leaveToJob, #13595): by step name, what
   * the job needs to run each again. Written with the hand-over; the job
   * runs each before the rest (CreatedFollowUpSteps.runLeft).
   */
  firstStepsLeft?: JSONObject | undefined;
}

export enum HandOverResult {
  // There is no job: the rest runs here, as it always did.
  RunHere = "RunHere",
  // The job runs the rest.
  Job = "Job",
  /*
   * The job started on its own, because the lease ran out first. It runs
   * every step itself, so nothing more runs here.
   */
  TakenOver = "TakenOver",
}

/*
 * The in-process side of one record's job: adds it, keeps its lease while
 * the first steps run, and hands the rest over to it.
 *
 * The job is added beside the first steps, never ahead of them: a Valkey
 * that is slow to answer holds up no page. The hand-over waits for it, for
 * ADD_WAITED_FOR_AT_MOST_MS from the start at most.
 */
export class RecordCreatedFollowUpHandle {
  private heartbeat: ReturnType<typeof setInterval> | null = null;
  private handedOver: Promise<HandOverResult> | null = null;
  // The job once it is added; null when there is none to hand over to.
  private readonly queued: Promise<QueueJob | null>;
  // The first steps done here, as the job is told (saveFirstStepsProgress).
  private readonly firstStepsDone: Set<string> = new Set<string>();
  private readonly firstStepsValues: JSONObject = {};
  // The first steps that failed here, left to the job (leaveToJob).
  private readonly firstStepsLeft: JSONObject = {};

  public constructor(
    adding: Promise<QueueJob> | null,
    private readonly logAttributes: LogAttributes,
  ) {
    this.queued = adding ? this.waitForJob(adding) : Promise.resolve(null);
  }

  // For a create whose steps all run here.
  public static runHere(): RecordCreatedFollowUpHandle {
    return new RecordCreatedFollowUpHandle(null, {});
  }

  // Whether the record's steps can be handed to a job. Never throws.
  public async isQueued(): Promise<boolean> {
    return (await this.queued) !== null;
  }

  /*
   * Tells the job which first steps are done here (CreatedFollowUpSteps), so
   * a job that takes over from them skips those (#12533). What each part of
   * the first steps says is kept together, so one does not undo another's.
   * Not waited for, as no first step waits on Valkey. Without a job there is
   * nothing to tell, and once the rest is handed over the job keeps its own.
   * A job that could not be told does the step again.
   */
  public saveFirstStepsProgress(
    progress: CreatedFollowUpProgress,
  ): Promise<void> {
    if (this.handedOver) {
      return Promise.resolve();
    }

    for (const name of progress.done) {
      this.firstStepsDone.add(name);
    }

    Object.assign(this.firstStepsValues, progress.values);

    const told: CreatedFollowUpProgress = {
      done: Array.from(this.firstStepsDone),
      values: { ...this.firstStepsValues },
    };

    this.queued
      .then(async (job: QueueJob | null): Promise<void> => {
        if (!job || this.handedOver) {
          return;
        }

        await job.updateProgress(told);
      })
      .catch((err: unknown): void => {
        logger.debug(
          `Could not tell a new record's follow-up job which of its first steps are done. A job that takes over from them does those again: ${err}`,
          this.logAttributes,
        );
      });

    return Promise.resolve();
  }

  /*
   * Leaves a first step that failed here to the job (#13595), with what the
   * job needs to run it again (`values`): the hand-over names it, and the
   * job runs it before the rest, as its take-over runs it - again from it,
   * on the job's own backoff, until it is done. The step must not be told
   * done (saveFirstStepsProgress), so a job that takes over instead - the
   * hand-over failed, or came too late - runs it too. Waits on nothing.
   * Without a job, or once the rest is handed over, there is nobody to
   * leave it to: the hand-over says so.
   */
  public leaveToJob(name: string, values: JSONObject = {}): void {
    if (this.handedOver) {
      logger.warn(
        `A first step of a new record failed after the rest of its steps were handed over, and is not run again: ${name}.`,
        this.logAttributes,
      );
      return;
    }

    this.firstStepsLeft[name] = values;
  }

  /*
   * Hands the rest of the steps over to the job, once the first steps are
   * done or have stopped short, with the first steps that failed here
   * (leaveToJob). Never throws, and answers the same however often it is
   * asked. When Valkey fails part-way through, the job keeps its delay, so
   * it runs the steps once its lease runs out - every one not done, those
   * left to it among them.
   */
  public handOver(): Promise<HandOverResult> {
    if (!this.handedOver) {
      this.handedOver = this.handOverOnce();
    }

    return this.handedOver;
  }

  /*
   * The job, once it is added within ADD_WAITED_FOR_AT_MOST_MS: its lease is
   * kept from then on. Null when it could not be added in time, and every
   * step runs here; a job that lands later is taken back. Never throws.
   */
  private async waitForJob(
    adding: Promise<QueueJob>,
  ): Promise<QueueJob | null> {
    let timer: ReturnType<typeof setTimeout> | undefined = undefined;

    const timedOut: Promise<null> = new Promise<null>(
      (resolve: (value: null) => void): void => {
        timer = setTimeout((): void => {
          resolve(null);
        }, RecordCreatedFollowUp.ADD_WAITED_FOR_AT_MOST_MS);
        (timer as { unref?: () => void }).unref?.();
      },
    );

    let job: QueueJob | null = null;

    try {
      job = await Promise.race([adding, timedOut]);
    } catch (err) {
      logger.warn(
        `Could not queue a new record's follow-up job, so all of its steps run here: ${err}`,
        this.logAttributes,
      );

      return null;
    } finally {
      clearTimeout(timer);
    }

    if (!job) {
      logger.warn(
        `A new record's follow-up job was not queued within ${RecordCreatedFollowUp.ADD_WAITED_FOR_AT_MOST_MS}\u00A0ms, so all of its steps run here.`,
        this.logAttributes,
      );

      // One that lands after all is taken back: its steps run here.
      adding.then(
        async (late: QueueJob): Promise<void> => {
          try {
            await late.remove();
          } catch (err) {
            logger.warn(
              `Could not take back a new record's follow-up job that was queued late. It may run the record's steps a second time: ${err}`,
              this.logAttributes,
            );
          }
        },
        (): void => {
          // Never added: nothing to take back.
        },
      );

      return null;
    }

    // Not if the steps were handed over while it was being added.
    if (!this.handedOver) {
      this.startHeartbeat(job);
    }

    return job;
  }

  private startHeartbeat(job: QueueJob): void {
    if (this.heartbeat) {
      return;
    }

    const startedAt: number = Date.now();

    this.heartbeat = setInterval((): void => {
      /*
       * First steps still not done after this long are stuck. The job is left
       * to take over, and a hand-over that comes later is refused.
       */
      if (
        Date.now() - startedAt >
        RecordCreatedFollowUp.FIRST_STEPS_KEPT_AT_MOST_MS
      ) {
        this.stopHeartbeat();
        logger.warn(
          `The first steps of a new record ran for over ${RecordCreatedFollowUp.FIRST_STEPS_KEPT_AT_MOST_MS}\u00A0ms. Its follow-up job takes over from them once its lease runs out.`,
          this.logAttributes,
        );
        return;
      }

      job
        .changeDelay(RecordCreatedFollowUp.LEASE_MS)
        .catch((err: unknown): void => {
          logger.debug(
            `Could not keep the lease of a new record's follow-up job: ${err}`,
            this.logAttributes,
          );
        });
    }, RecordCreatedFollowUp.HEARTBEAT_MS);

    // The lease never keeps a stopping process alive.
    this.heartbeat.unref?.();
  }

  private stopHeartbeat(): void {
    if (this.heartbeat) {
      clearInterval(this.heartbeat);
      this.heartbeat = null;
    }
  }

  private async handOverOnce(): Promise<HandOverResult> {
    const job: QueueJob | null = await this.queued;

    this.stopHeartbeat();

    const firstStepsLeft: JSONObject = { ...this.firstStepsLeft };
    const leftNames: Array<string> = Object.keys(firstStepsLeft);

    if (!job) {
      if (leftNames.length > 0) {
        logger.warn(
          `A new record's first steps that failed where it was made are not run again: it has no follow-up job to leave them to (${leftNames.join(", ")}).`,
          this.logAttributes,
        );
      }

      return HandOverResult.RunHere;
    }

    try {
      await job.updateData({
        ...(job.data as JSONObject),
        stage: RecordCreatedFollowUpStage.Rest,
        [QUEUE_JOB_READY_AT_KEY]: Date.now(),
        // Run again by the job, before the rest (#13595).
        ...(leftNames.length > 0 ? { firstStepsLeft: firstStepsLeft } : {}),
      });
      await job.promote();

      return HandOverResult.Job;
    } catch (err) {
      /*
       * Promote refuses a job that is no longer delayed: its lease ran out
       * and it started on its own. Anything else means Valkey failed, and
       * the job, still delayed, runs once its lease runs out.
       */
      let state: string = "unknown";

      try {
        state = await job.getState();
      } catch {
        // Valkey is down: the job runs when it is back and the lease is out.
      }

      if (state === "delayed" || state === "unknown") {
        logger.warn(
          `Could not hand the rest of a new record's steps to its follow-up job, which runs them once its lease runs out: ${err}`,
          this.logAttributes,
        );

        return HandOverResult.Job;
      }

      logger.warn(
        `A new record's follow-up job took over before its first steps were handed over (the job is ${state}). It runs every step, so nothing more runs here.`,
        this.logAttributes,
      );

      return HandOverResult.TakenOver;
    }
  }
}

export default class RecordCreatedFollowUp {
  /*
   * How long the job waits for a server that made a record and went quiet.
   * After that it takes over that record's steps. Kept up every
   * HEARTBEAT_MS while the first steps run.
   */
  public static LEASE_MS: number = 45_000;

  public static HEARTBEAT_MS: number = 15_000;

  /*
   * First steps that run for longer than this are given up on, and the job
   * takes over from them.
   */
  public static FIRST_STEPS_KEPT_AT_MOST_MS: number = 10 * 60 * 1000;

  // How long the create waits for the job to be added before it runs every step here.
  public static ADD_WAITED_FOR_AT_MOST_MS: number = 3_000;

  /*
   * A job that fails is run again this many times in all, the first retry
   * JOB_BACKOFF_MS later and each next one twice as late: about eight
   * minutes of a database that cannot be reached. Steps done are not
   * done again (CreatedFollowUpSteps).
   */
  public static JOB_ATTEMPTS: number = 6;

  public static JOB_BACKOFF_MS: number = 15_000;

  /*
   * Fairness: a project's jobs are numbered while it keeps making records,
   * and a lower number runs first (getPriority). The count restarts once
   * the project has made none for this long.
   */
  public static PROJECT_COUNT_KEPT_FOR_MS: number = 10 * 60 * 1000;

  // BullMQ's lowest priority.
  public static LOWEST_PRIORITY: number = 2_097_152;

  public static isEnabled(): boolean {
    return (
      (process.env["RECORD_CREATED_FOLLOW_UP_IN_QUEUE"] || "")
        .trim()
        .toLowerCase() !== "false"
    );
  }

  public static getJobId(
    recordType: CreatedRecordType,
    recordId: ObjectID | string,
  ): string {
    return `record-created-follow-up-${recordType.toLowerCase()}-${recordId.toString()}`;
  }

  // Whether `value` names a type of record whose create a job follows up.
  public static isRecordType(value: unknown): value is CreatedRecordType {
    return Object.prototype.hasOwnProperty.call(
      RECORD_KEY_OF_TYPE,
      value as string,
    );
  }

  // The field a record of the type is named by (CreatedRecordKey).
  public static getRecordKey(recordType: CreatedRecordType): CreatedRecordKey {
    return RECORD_KEY_OF_TYPE[recordType];
  }

  /*
   * Queues a new record's follow-up job, before its create returns, and
   * keeps its lease once it is in. Returns at once: the job is added beside
   * the record's first steps, which wait for nothing (see the handle). The
   * handle answers RunHere when there is no job: Valkey is not connected,
   * the job could not be added in time, or RECORD_CREATED_FOLLOW_UP_IN_QUEUE
   * is false. Never throws.
   */
  public static begin(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    projectId: ObjectID;
    context: JSONObject;
  }): RecordCreatedFollowUpHandle {
    if (!this.isEnabled() || !Redis.getClient() || !Redis.isConnected()) {
      return RecordCreatedFollowUpHandle.runHere();
    }

    return new RecordCreatedFollowUpHandle(this.addJob(data), {
      projectId: data.projectId.toString(),
      [this.getRecordKey(data.recordType)]: data.recordId.toString(),
    });
  }

  /*
   * A project's place in the line: the count of the records it made while
   * it kept making them, so a quiet project's job runs before a stormy
   * one's backlog, and a project's own jobs keep their order. 1 when Valkey
   * cannot be counted on: no fairness, but no job is held back for it.
   */
  public static async getPriority(projectId: ObjectID): Promise<number> {
    const client: ClientType | null = Redis.getClient();

    if (!client) {
      return 1;
    }

    const key: string = `record-created-follow-up:project-count:${projectId.toString()}`;

    try {
      const results: Array<[Error | null, unknown]> | null = await client
        .multi()
        .incr(key)
        .pexpire(key, this.PROJECT_COUNT_KEPT_FOR_MS)
        .exec();

      const count: number = Number(results?.[0]?.[1]);

      if (results?.[0]?.[0] || !Number.isFinite(count) || count < 1) {
        return 1;
      }

      return Math.min(Math.floor(count), this.LOWEST_PRIORITY);
    } catch {
      return 1;
    }
  }

  private static async addJob(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    projectId: ObjectID;
    context: JSONObject;
  }): Promise<QueueJob> {
    const jobData: RecordCreatedFollowUpJobData = {
      recordType: data.recordType,
      recordId: data.recordId.toString(),
      projectId: data.projectId.toString(),
      stage: RecordCreatedFollowUpStage.FirstSteps,
      context: data.context,
      // Named for the job's telemetry (TelemetryContext), as other jobs name them.
      [this.getRecordKey(data.recordType)]: data.recordId.toString(),
    };

    return await Queue.addJob(
      QueueName.RecordCreatedFollowUp,
      this.getJobId(data.recordType, data.recordId),
      RECORD_CREATED_FOLLOW_UP_JOB,
      jobData,
      {
        // The id names a record just made: no older job to look for.
        skipExistenceCheck: true,
        delayInMs: this.LEASE_MS,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
        priority: await this.getPriority(data.projectId),
      },
    );
  }
}
