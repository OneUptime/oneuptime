import Queue, { QueueName } from "../../Infrastructure/Queue";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import MonitorStatusChangeFollowUp from "../Monitor/MonitorStatusChangeFollowUp";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "./RecordCreatedFollowUp";

/*
 * WHAT AN INCIDENT'S OR ALERT'S STATE CHANGE POSTS, POSTED AFTER THE
 * MONITOR'S EVALUATION, NOT DURING IT (#12321).
 *
 * A probe, telemetry or incoming-request result is evaluated holding the
 * monitor's evaluation lock (MonitorEvaluationLock). When the evaluation
 * resolves an incident or an alert (MonitorIncident.resolveOpenIncident,
 * MonitorAlert.resolveOpenAlert), its state change used to post there too:
 * the "Changed Incident State to Resolved" feed entry, which the project's
 * rules post to Slack, Microsoft Teams and Mattermost - third-party HTTP, a
 * few hundred ms a channel when all is well, minutes when a workspace is
 * slow or rate limits. While Slack was slow, the monitor's next result
 * could not get the lock, and the ingest job's worker slot waited with it.
 * A monitor's own status changes were moved out the same way first
 * (MonitorStatusChangeFollowUp); this does the same for the records an
 * evaluation changes.
 *
 * Now a state change made while a result is evaluated (runInEvaluation),
 * whose feed entry is posted to the workspace, waits in its record's line,
 * in Valkey, with what it posts, worked out as it was made
 * (StateChangePost): its feed entry and, for the record's last state, the
 * message its channels get before they are archived. The record's
 * follow-up job posts it, on the queue a new record's follow-up runs on
 * (RecordCreatedFollowUp, #12323), numbered with its project's jobs so a
 * storm in one project does not hold up another's:
 *
 *   - in order, earliest state change first, so the last message a channel
 *     hears about a record is its current state, and its channels are
 *     archived only once the resolve was posted in them;
 *   - one job at a time per record: BullMQ deduplication by record with
 *     keepLastIfActive, so one runs and one waits;
 *   - each entry filed when its state changed (the post's postedAt).
 *
 * Durable: the line and the job are written before the evaluation returns,
 * so before the result's ingest job is acknowledged. A state change leaves
 * the line only once it was posted, so a worker that stops part-way leaves
 * the rest - and the one it was on - for the job BullMQ runs again. The one
 * it was on may then be posted twice; none is lost.
 *
 * A state change made anywhere else - by a person, a workflow, an on-call
 * page answered - posts where it is made, as before, unless its record has
 * state changes waiting in the line: then it joins the line behind them, so
 * the record's messages still go out in order.
 *
 * Without Valkey or the queue, a state change posts where it is made, as
 * before. None is lost for want of a line.
 */

export const RECORD_STATE_CHANGE_FOLLOW_UP_JOB: string =
  "RecordStateChangeFollowUp";

// One sorted set per record: what each state change posts, scored by when it starts.
const LINE_KEY_PREFIX: string = "record-state-change-follow-up:line:";

export interface QueuedStateChange {
  recordType: CreatedRecordType;
  recordId: ObjectID;
  projectId: ObjectID;
  stateChangeId: ObjectID;
  // When the state change starts: its place in the line.
  startsAt?: Date | undefined;
  /*
   * Whether its feed entry is posted to Slack, Microsoft Teams and
   * Mattermost: what is slow to do where it is made. One that is not - a
   * record's first state - is filed where it is made, unless its record's
   * line has some waiting.
   */
  postsToWorkspace: boolean;
  // What it posts, as JSON (StateChangePost).
  post: JSONObject;
}

// A state change waiting in its record's line.
export interface WaitingStateChange {
  // The line's member, as Valkey holds it: what takes it out again.
  member: string;
  stateChangeId: string | null;
  projectId: ObjectID | null;
  // What it posts; null when it cannot be read back.
  post: JSONObject | null;
}

export interface WaitingStateChangesPosted {
  posted: number;
  // Waiting, but not saying what to post: taken out of the line.
  unreadable: number;
  // Whose post failed on the job's last attempt: taken out of the line.
  leftOut: number;
  isMoreWaiting: boolean;
}

// What posts a waiting state change: its record's state timeline service.
export type PostWaitingStateChange = (data: {
  projectId: ObjectID;
  post: JSONObject;
}) => Promise<void>;

export default class RecordStateChangeFollowUp {
  /*
   * Every add re-arms it, and an empty line is gone (Valkey deletes an
   * empty sorted set), so it only has to outlive the time a record's job
   * can wait behind others. A day is far beyond that, and a line whose job
   * never runs still ages out.
   */
  public static LINE_TTL_SECONDS: number = OneUptimeDate.getSecondsInDays(1);

  // BullMQ runs a follow-up job this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 5000;

  /*
   * After a job's last attempt failed, how much later the record's next job
   * is queued, for the state changes still waiting.
   */
  public static RETRY_LATER_MS: number = 60_000;

  /*
   * A job posts at most this many, and starts no new one after it has run
   * this long: whatever is still waiting gets the record's next job, behind
   * the jobs already waiting.
   */
  public static MAX_POSTED_PER_JOB: number = 50;
  public static RUN_FOR_AT_MOST_MS: number = 2 * 60 * 1000;

  public static getLineKey(
    recordType: CreatedRecordType,
    recordId: ObjectID | string,
  ): string {
    return `${LINE_KEY_PREFIX}${recordType}:${recordId.toString()}`;
  }

  // One follow-up job at a time per record.
  public static getDeduplicationId(
    recordType: CreatedRecordType,
    recordId: ObjectID | string,
  ): string {
    return `record-state-change-follow-up-${recordType.toLowerCase()}-${recordId.toString()}`;
  }

  /*
   * Puts a state change in its record's line and queues the record's
   * follow-up job, when it is made while a result is evaluated and posts to
   * the workspace, or its record has state changes waiting already. Returns
   * false when it is to be posted where it was made: made elsewhere with
   * none waiting, or Valkey or the queue could not take it - and then
   * nothing of it is left in the line. Never throws.
   */
  public static async queue(stateChange: QueuedStateChange): Promise<boolean> {
    /*
     * The follow-up queue turned off (RECORD_CREATED_FOLLOW_UP_IN_QUEUE):
     * every state change is posted where it is made, as before.
     */
    if (!RecordCreatedFollowUp.isEnabled()) {
      return false;
    }

    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      return false;
    }

    const logAttributes: LogAttributes = this.logAttributesOf(stateChange);
    const lineKey: string = this.getLineKey(
      stateChange.recordType,
      stateChange.recordId,
    );
    const stateChangeId: string = stateChange.stateChangeId.toString();
    let member: string;

    try {
      member = JSON.stringify({
        stateChangeId: stateChangeId,
        projectId: stateChange.projectId.toString(),
        post: stateChange.post,
      });
    } catch (err) {
      logger.warn(
        `Could not write down what state change ${stateChangeId} posts; it is posted now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    try {
      if (
        !(
          MonitorStatusChangeFollowUp.isInEvaluation() &&
          stateChange.postsToWorkspace
        ) &&
        (await client.exists(lineKey)) === 0
      ) {
        return false;
      }

      await client
        .multi()
        .zadd(lineKey, this.getPlaceInLine(stateChange.startsAt), member)
        .expire(lineKey, this.LINE_TTL_SECONDS)
        .exec()
        .then(this.throwIfAnyCommandFailed);
    } catch (err) {
      logger.warn(
        `Could not put state change ${stateChangeId} in its ${stateChange.recordType.toLowerCase()}'s follow-up line; it is posted now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    try {
      await this.queueJob({
        recordType: stateChange.recordType,
        recordId: stateChange.recordId,
        projectId: stateChange.projectId,
      });
    } catch (err) {
      logger.warn(
        `Could not queue the follow-up job of ${stateChange.recordType.toLowerCase()} ${stateChange.recordId.toString()}; state change ${stateChangeId} is posted now instead: ${err}`,
        logAttributes,
      );

      /*
       * Posted now, so out of the line: should the removal fail too, the
       * record's next job posts it a second time, which is better than not
       * at all.
       */
      try {
        await client.zrem(lineKey, member);
      } catch (removeError) {
        logger.warn(
          `Could not take state change ${stateChangeId} out of its ${stateChange.recordType.toLowerCase()}'s follow-up line: ${removeError}`,
          logAttributes,
        );
      }

      return false;
    }

    return true;
  }

  /*
   * Queues the record's follow-up job. While one runs, BullMQ keeps this one
   * to run after it (keepLastIfActive); while one waits, it is that one:
   * either way, every state change in the line is posted. Numbered with its
   * project's other follow-up jobs (RecordCreatedFollowUp.getPriority), so a
   * project in a storm does not hold up the others.
   */
  public static async queueJob(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    projectId?: ObjectID | undefined;
    delayInMs?: number | undefined;
  }): Promise<void> {
    await Queue.addJob(
      QueueName.RecordCreatedFollowUp,
      `${this.getDeduplicationId(data.recordType, data.recordId)}-${ObjectID.generate().toString()}`,
      RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
      {
        recordType: data.recordType,
        recordId: data.recordId.toString(),
        ...(data.projectId ? { projectId: data.projectId.toString() } : {}),
        // Named for the job's telemetry (TelemetryContext), as other jobs name them.
        ...(data.recordType === CreatedRecordType.Incident
          ? { incidentId: data.recordId.toString() }
          : { alertId: data.recordId.toString() }),
      },
      {
        // The id ends in a fresh UUID: no duplicate to look for.
        skipExistenceCheck: true,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
        removeWhenDone: true,
        deduplication: {
          id: this.getDeduplicationId(data.recordType, data.recordId),
          keepLastIfActive: true,
        },
        priority: data.projectId
          ? await RecordCreatedFollowUp.getPriority(data.projectId)
          : 1,
        ...(data.delayInMs && data.delayInMs > 0
          ? { delayInMs: data.delayInMs }
          : {}),
      },
    );
  }

  /*
   * The record's follow-up job: posts the state changes waiting in its
   * line, earliest first, one at a time, each taken out of the line once
   * posted. One whose post fails stays first in line and the job throws,
   * for BullMQ to try it again; on the job's last attempt it is left out,
   * with an error logged, so one state change can never hold up its
   * record's line, and the rest wait for the record's next job, queued a
   * while later. Stops after MAX_POSTED_PER_JOB, or once it has run for
   * RUN_FOR_AT_MOST_MS: whatever is still waiting gets the record's next
   * job. Throws when Valkey cannot be read: the job's retry, or the
   * record's next state change, posts them then.
   */
  public static async postWaiting(data: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    isFinalAttempt: boolean;
    post: PostWaitingStateChange;
  }): Promise<WaitingStateChangesPosted> {
    const result: WaitingStateChangesPosted = {
      posted: 0,
      unreadable: 0,
      leftOut: 0,
      isMoreWaiting: false,
    };

    const stopAt: number = Date.now() + this.RUN_FOR_AT_MOST_MS;
    const logAttributes: LogAttributes = this.logAttributesOf(data);
    const recordName: string = `${data.recordType} ${data.recordId.toString()}`;

    while (
      result.posted + result.unreadable + result.leftOut <
        this.MAX_POSTED_PER_JOB &&
      Date.now() < stopAt
    ) {
      const [waiting]: Array<WaitingStateChange> = await this.getFirstInLine(
        data.recordType,
        data.recordId,
        1,
      );

      if (!waiting) {
        return result;
      }

      if (!waiting.post || !waiting.projectId) {
        result.unreadable++;

        logger.error(
          `${recordName}: state change ${waiting.stateChangeId || "(unknown)"} waiting in its follow-up line does not say what to post; it was taken out of the line without being posted.`,
          logAttributes,
        );

        await this.remove(data.recordType, data.recordId, waiting.member);
        continue;
      }

      try {
        await data.post({ projectId: waiting.projectId, post: waiting.post });
      } catch (err) {
        if (!data.isFinalAttempt) {
          throw err;
        }

        result.leftOut++;

        logger.error(
          `${recordName}: state change ${waiting.stateChangeId || "(unknown)"} was left out of its feed, Slack, Microsoft Teams and Mattermost after its post failed ${this.JOB_ATTEMPTS} times: ${err}`,
          logAttributes,
        );

        await this.remove(data.recordType, data.recordId, waiting.member);

        /*
         * Whatever failed may fail the next one too: the rest wait for the
         * record's next job, a while later, with attempts of its own.
         */
        result.isMoreWaiting = await this.hasWaiting(
          data.recordType,
          data.recordId,
        );

        if (result.isMoreWaiting) {
          await this.queueJob({
            recordType: data.recordType,
            recordId: data.recordId,
            projectId: waiting.projectId,
            delayInMs: this.RETRY_LATER_MS,
          });
        }

        return result;
      }

      result.posted++;
      await this.remove(data.recordType, data.recordId, waiting.member);
    }

    result.isMoreWaiting = await this.hasWaiting(
      data.recordType,
      data.recordId,
    );

    if (result.isMoreWaiting) {
      /*
       * This job is running, so BullMQ keeps the next one to run after it,
       * behind the jobs already waiting.
       */
      await this.queueJob({
        recordType: data.recordType,
        recordId: data.recordId,
      });
    }

    return result;
  }

  /*
   * The state changes first in the record's line, earliest first: at most
   * `count`. Throws when Valkey cannot be read.
   */
  public static async getFirstInLine(
    recordType: CreatedRecordType,
    recordId: ObjectID,
    count: number = 1,
  ): Promise<Array<WaitingStateChange>> {
    const members: Array<string> = await this.getClientOrThrow().zrange(
      this.getLineKey(recordType, recordId),
      0,
      Math.max(1, count) - 1,
    );

    return members.map((member: string): WaitingStateChange => {
      return this.readMember(member);
    });
  }

  // Takes a state change out of the line once it was posted.
  public static async remove(
    recordType: CreatedRecordType,
    recordId: ObjectID,
    member: string,
  ): Promise<void> {
    await this.getClientOrThrow().zrem(
      this.getLineKey(recordType, recordId),
      member,
    );
  }

  public static async hasWaiting(
    recordType: CreatedRecordType,
    recordId: ObjectID,
  ): Promise<boolean> {
    return (
      (await this.getClientOrThrow().exists(
        this.getLineKey(recordType, recordId),
      )) > 0
    );
  }

  /*
   * Of `recordIds`, those with state changes waiting in their line, by
   * their ids in lower case: one round trip to Valkey for them all. A state
   * change made for one of them joins its line (queue); one made for any
   * other posts where it is made. None when the follow-up queue is turned
   * off or Valkey cannot be reached or read: queue then posts every change
   * where it is made, too. Never throws.
   */
  public static async findRecordsWithWaiting(
    recordType: CreatedRecordType,
    recordIds: Array<ObjectID>,
  ): Promise<Set<string>> {
    const withWaiting: Set<string> = new Set<string>();

    if (recordIds.length === 0 || !RecordCreatedFollowUp.isEnabled()) {
      return withWaiting;
    }

    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      return withWaiting;
    }

    try {
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const recordId of recordIds) {
        pipeline.exists(this.getLineKey(recordType, recordId));
      }

      const results: Array<[Error | null, unknown]> | null =
        await pipeline.exec();

      this.throwIfAnyCommandFailed(results);

      for (const [index, [, count]] of (results || []).entries()) {
        const recordId: ObjectID | undefined = recordIds[index];

        if (recordId && Number(count) > 0) {
          withWaiting.add(recordId.toString().toLowerCase());
        }
      }
    } catch (err) {
      logger.warn(
        `Could not read which of ${recordIds.length} ${recordType.toLowerCase()}s have state changes waiting to be posted; their state changes are posted where they are made: ${err}`,
      );
      withWaiting.clear();
    }

    return withWaiting;
  }

  // A line's member read back: what it posts, or null when it cannot be read.
  private static readMember(member: string): WaitingStateChange {
    try {
      const read: JSONObject = JSON.parse(member) as JSONObject;
      const post: unknown = read["post"];
      const projectId: unknown = read["projectId"];

      return {
        member: member,
        stateChangeId:
          typeof read["stateChangeId"] === "string"
            ? read["stateChangeId"]
            : null,
        projectId:
          typeof projectId === "string" && projectId
            ? new ObjectID(projectId)
            : null,
        post:
          post && typeof post === "object" && !Array.isArray(post)
            ? (post as JSONObject)
            : null,
      };
    } catch {
      return {
        member: member,
        stateChangeId: null,
        projectId: null,
        post: null,
      };
    }
  }

  /*
   * When the state change starts, in ms: the line is in that order. One
   * without a start goes last.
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

  private static logAttributesOf(record: {
    recordType: CreatedRecordType;
    recordId: ObjectID;
    projectId?: ObjectID | undefined;
  }): LogAttributes {
    return {
      projectId: record.projectId?.toString(),
      [record.recordType === CreatedRecordType.Incident
        ? "incidentId"
        : "alertId"]: record.recordId.toString(),
    };
  }

  private static getConnectedClient(): ClientType | null {
    const client: ClientType | null = Redis.getClient();

    if (!client || !Redis.isConnected()) {
      return null;
    }

    return client;
  }

  private static getClientOrThrow(): ClientType {
    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      throw new Error(
        "Valkey is not connected, so a record's state changes waiting to be posted cannot be read.",
      );
    }

    return client;
  }
}
