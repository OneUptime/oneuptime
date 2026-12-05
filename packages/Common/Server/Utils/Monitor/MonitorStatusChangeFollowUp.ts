import { AsyncLocalStorage } from "async_hooks";
import Queue, { QueueName } from "../../Infrastructure/Queue";
import { ClientType } from "../../Infrastructure/Redis";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";

/*
 * WHAT FOLLOWS A MONITOR'S STATUS CHANGE, RUN AFTER ITS EVALUATION, NOT
 * DURING IT (#12321).
 *
 * Two things follow a status change (MonitorStatusTimelineService.create):
 *
 *   - the bridge: the network devices bound to the monitor take its new
 *     status, and their sites' rollups are marked due
 *     (NetworkSiteService.onMonitorStatusChanged), for the project's rollup
 *     job, which can open alerts (NetworkSiteRollupQueue);
 *   - the feed entry, "Changed Monitor State to Offline", which the
 *     project's rules post to Slack, Microsoft Teams and Mattermost: third-
 *     party HTTP, a few hundred ms a channel when all is well, minutes when
 *     a workspace is slow or rate limits.
 *
 * A probe, telemetry or incoming-request result is evaluated holding the
 * monitor's evaluation lock (MonitorEvaluationLock), and both used to run
 * there. While Slack was slow, the monitor's next result could not get the
 * lock, and the ingest job's worker slot waited with it: in a storm of
 * monitors going down, ingest moved at the speed of Slack.
 *
 * Now a status change made while a result is evaluated (runInEvaluation)
 * waits in its monitor's line, in Valkey, and the monitor's follow-up job
 * on the Worker queue follows it up:
 *
 *   - in order, earliest status change first, so the last message a
 *     channel hears about a monitor is its current status;
 *   - one job at a time per monitor: BullMQ deduplication by monitor with
 *     keepLastIfActive, so one runs and one waits;
 *   - the bridge only for a status change that is still the monitor's
 *     current status when its turn comes: a later one moves the devices
 *     itself, and the latest wins;
 *   - the feed entry for every status change, filed when it was made.
 *
 * Durable: the line and the job are written before the evaluation returns,
 * so before the result's ingest job is acknowledged. A status change leaves
 * the line only once it was followed up, so a worker that stops part-way
 * leaves the rest - and the one it was on - for the job BullMQ runs again.
 * The one it was on may then be posted twice; none is lost.
 *
 * A status change made anywhere else - by a person, an incident, a
 * maintenance event - is followed up where it is made, as before, unless
 * its monitor has status changes waiting in the line: then it joins the
 * line behind them, so the monitor's messages still go out in order.
 *
 * Without Valkey or the queue, a status change is followed up where it is
 * made, as before. None is lost for want of a line.
 *
 * The line lives with the follow-up job: on the queue Valkey when that is
 * separate (JobDataRedis), so a restart of the cache Valkey cannot leave a
 * job with an empty line. The queue hand-over (QueueHandover) moves the
 * lines kept on the cache Valkey before the split.
 */

export const MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB: string =
  "MonitorStatusTimeline:FollowUpStatusChanges";

// One sorted set per monitor: status change ids, scored by when each starts.
const LINE_KEY_PREFIX: string = "monitor-status-follow-up:line:";

const evaluation: AsyncLocalStorage<true> = new AsyncLocalStorage<true>();

export interface QueuedStatusChange {
  statusChangeId: ObjectID;
  monitorId: ObjectID;
  projectId?: ObjectID | undefined;
  // When the status change starts: its place in the line.
  startsAt?: Date | undefined;
}

export default class MonitorStatusChangeFollowUp {
  /*
   * Every add re-arms it, and an empty line is gone (Valkey deletes an
   * empty sorted set), so it only has to outlive the time a monitor's job
   * can wait in a Worker backlog. A day is far beyond that, and a line
   * whose job never runs still ages out.
   */
  public static LINE_TTL_SECONDS: number = OneUptimeDate.getSecondsInDays(1);

  // What the queue hand-over (QueueHandover) moves to the queue Valkey.
  public static readonly KEY_PREFIXES: ReadonlyArray<string> = [
    LINE_KEY_PREFIX,
  ];

  // BullMQ runs a follow-up job this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 5000;

  /*
   * After a job's last attempt failed, how much later the monitor's next
   * job is queued, for the status changes still waiting.
   */
  public static RETRY_LATER_MS: number = 60_000;

  /*
   * Runs a monitor's evaluation. A status change made in it - or in
   * anything it starts, awaited or not - waits in its monitor's line for
   * the follow-up job instead of being followed up while the evaluation
   * holds the monitor's lock.
   */
  public static runInEvaluation<T>(work: () => Promise<T>): Promise<T> {
    return evaluation.run(true, work);
  }

  public static isInEvaluation(): boolean {
    return evaluation.getStore() === true;
  }

  public static getLineKey(monitorId: ObjectID | string): string {
    return `${LINE_KEY_PREFIX}${monitorId.toString()}`;
  }

  // One follow-up job at a time per monitor.
  public static getDeduplicationId(monitorId: ObjectID | string): string {
    return `monitor-status-follow-up-${monitorId.toString()}`;
  }

  /*
   * Puts a status change in its monitor's line and queues the monitor's
   * follow-up job, when it is made while a result is evaluated, or its
   * monitor has status changes waiting already. Returns false when it is to
   * be followed up where it was made: made elsewhere with none waiting, or
   * Valkey or the queue could not take it - and then nothing of it is left
   * in the line. Never throws.
   */
  public static async queue(
    statusChange: QueuedStatusChange,
  ): Promise<boolean> {
    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      return false;
    }

    const logAttributes: LogAttributes = {
      projectId: statusChange.projectId?.toString(),
      monitorId: statusChange.monitorId.toString(),
    };

    const lineKey: string = this.getLineKey(statusChange.monitorId);
    const member: string = statusChange.statusChangeId.toString();

    try {
      if (!this.isInEvaluation() && (await client.exists(lineKey)) === 0) {
        return false;
      }

      await client
        .multi()
        .zadd(lineKey, this.getPlaceInLine(statusChange.startsAt), member)
        .expire(lineKey, this.LINE_TTL_SECONDS)
        .exec()
        .then(this.throwIfAnyCommandFailed);
    } catch (err) {
      logger.warn(
        `Could not put status change ${member} of monitor ${statusChange.monitorId.toString()} in its follow-up line; it is followed up now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    try {
      await this.queueJob({
        monitorId: statusChange.monitorId,
        projectId: statusChange.projectId,
      });
    } catch (err) {
      logger.warn(
        `Could not queue the follow-up job of monitor ${statusChange.monitorId.toString()}; status change ${member} is followed up now instead: ${err}`,
        logAttributes,
      );

      /*
       * Followed up now, so out of the line: should the removal fail too,
       * the monitor's next job follows it up a second time, which is
       * better than not at all.
       */
      try {
        await client.zrem(lineKey, member);
      } catch (removeError) {
        logger.warn(
          `Could not take status change ${member} out of monitor ${statusChange.monitorId.toString()}'s follow-up line: ${removeError}`,
          logAttributes,
        );
      }

      return false;
    }

    return true;
  }

  /*
   * Queues the monitor's follow-up job. While one runs, BullMQ keeps this
   * one to run after it (keepLastIfActive); while one waits, it is that
   * one: either way, every status change in the line is followed up.
   */
  public static async queueJob(data: {
    monitorId: ObjectID;
    projectId?: ObjectID | undefined;
    delayInMs?: number | undefined;
  }): Promise<void> {
    await Queue.addJob(
      QueueName.Worker,
      `monitor-status-follow-up-${data.monitorId.toString()}-${ObjectID.generate().toString()}`,
      MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
      {
        monitorId: data.monitorId.toString(),
        ...(data.projectId ? { projectId: data.projectId.toString() } : {}),
      },
      {
        // The id ends in a fresh UUID: no duplicate to look for.
        skipExistenceCheck: true,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
        removeWhenDone: true,
        deduplication: {
          id: this.getDeduplicationId(data.monitorId),
          keepLastIfActive: true,
        },
        ...(data.delayInMs && data.delayInMs > 0
          ? { delayInMs: data.delayInMs }
          : {}),
      },
    );
  }

  /*
   * The status changes first in the monitor's line, earliest first: at
   * most `count`. Throws when Valkey cannot be read.
   */
  public static async getFirstInLine(
    monitorId: ObjectID,
    count: number = 1,
  ): Promise<Array<ObjectID>> {
    const ids: Array<string> = await this.getClientOrThrow().zrange(
      this.getLineKey(monitorId),
      0,
      Math.max(1, count) - 1,
    );

    return ids.map((id: string): ObjectID => {
      return new ObjectID(id);
    });
  }

  // Takes a status change out of the line once it was followed up.
  public static async remove(
    monitorId: ObjectID,
    statusChangeId: ObjectID,
  ): Promise<void> {
    await this.getClientOrThrow().zrem(
      this.getLineKey(monitorId),
      statusChangeId.toString(),
    );
  }

  public static async hasWaiting(monitorId: ObjectID): Promise<boolean> {
    return (
      (await this.getClientOrThrow().exists(this.getLineKey(monitorId))) > 0
    );
  }

  /*
   * When the status change starts, in ms: the line is in that order. Two
   * status changes of one monitor never start at the same moment (each
   * starts as it is written, one at a time under the monitor's status
   * lock); one without a start goes last.
   */
  private static getPlaceInLine(startsAt: Date | undefined): number {
    const startsAtMs: number = startsAt ? new Date(startsAt).getTime() : NaN;

    return Number.isFinite(startsAtMs) ? startsAtMs : Date.now();
  }

  // A MULTI's reply: each command's error, or null, and its result.
  private static throwIfAnyCommandFailed(
    results: Array<[Error | null, unknown]> | null,
  ): void {
    if (!results) {
      throw new Error("Valkey discarded the transaction.");
    }

    for (const [error] of results) {
      if (error) {
        throw error;
      }
    }
  }

  private static getConnectedClient(): ClientType | null {
    return JobDataRedis.getConnectedClient();
  }

  private static getClientOrThrow(): ClientType {
    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      throw new Error(
        "Valkey is not connected, so a monitor's status changes waiting to be followed up cannot be read.",
      );
    }

    return client;
  }
}
