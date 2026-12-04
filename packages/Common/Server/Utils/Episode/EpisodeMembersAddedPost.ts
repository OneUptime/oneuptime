import Queue, { QueueName } from "../../Infrastructure/Queue";
import Redis, { ClientType } from "../../Infrastructure/Redis";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import logger, { LogAttributes } from "../Logger";
import RecordCreatedFollowUp, {
  CreatedRecordType,
} from "../RecordCreatedFollowUp/RecordCreatedFollowUp";

/*
 * ONE "ADDED" MESSAGE PER EPISODE PER WINDOW (#12325).
 *
 * A grouping rule adding alerts (incidents) to an episode wrote an "added"
 * entry for each, and posted each to Slack and Microsoft Teams: in a storm
 * a channel got one message per record - a thousand for a storm of a
 * thousand, against Slack's limit of about one message a second per
 * channel.
 *
 * Now each record a rule adds to an episode waits in the episode's line, in
 * Valkey, and the episode's job writes ONE entry naming every record
 * waiting - and posts it once - WINDOW_MS after the first of them was
 * added. The job runs on the queue a new record's follow-up runs on
 * (RecordCreatedFollowUp, #12323), numbered with its project's jobs:
 *
 *   - while the job waits, a record added joins it (BullMQ deduplication by
 *     episode). One added while it runs waits for the episode's next job,
 *     which BullMQ starts WINDOW_MS after this one ends (keepLastIfActive):
 *     an episode's channels get at most one such message per window;
 *   - the entry is filed when the first of them was added (postedAt), so
 *     the feed reads in order - "added", then the severity it raised;
 *   - durable: the line and the job are written before the add returns. A
 *     record leaves the line only after its entry was written and posted,
 *     so a worker that stops part-way leaves them for BullMQ's retry, which
 *     may then post them twice; none is lost to a stop. An entry that
 *     cannot be written is logged, as one written where they were added is.
 *
 * A record added by a person, the API or a workflow is posted as it is
 * added, as before. Without Valkey, if the queue refuses the job, or with
 * RECORD_CREATED_FOLLOW_UP_IN_QUEUE=false, each is posted as it is added,
 * as before.
 */

export const EPISODE_MEMBERS_ADDED_POST_JOB: string = "EpisodeMembersAddedPost";

// One sorted set per episode: the ids of the records waiting, scored by when each was added.
const LINE_KEY_PREFIX: string = "episode-members-added-post:line:";

// The records of one episode's entry, as its job read them.
export interface WaitingMembers {
  recordIds: Array<ObjectID>;
  // When the first of them was added: what the entry is filed at.
  firstAddedAt: Date;
}

// Writes and posts the episode's one entry for the records waiting.
export type PostWaitingMembers = (waiting: WaitingMembers) => Promise<void>;

export interface WaitingMembersPosted {
  posted: number;
  isMoreWaiting: boolean;
}

export default class EpisodeMembersAddedPost {
  /*
   * How long after the first record waiting the episode's job runs: the
   * records it gathers into one message, and the most an "added" message is
   * late by.
   */
  public static WINDOW_MS: number = 10_000;

  /*
   * The most one entry names. A storm is far fewer a window; any more wait
   * for the episode's next job.
   */
  public static MAX_PER_ENTRY: number = 1000;

  /*
   * Every add re-arms it, and an empty line is gone (Valkey deletes an
   * empty sorted set), so it only has to outlive the time an episode's job
   * can wait behind others. A day is far beyond that, and a line whose job
   * never runs still ages out.
   */
  public static LINE_TTL_SECONDS: number = OneUptimeDate.getSecondsInDays(1);

  // BullMQ runs an episode's job this many times before it fails for good.
  public static JOB_ATTEMPTS: number = 3;

  // The first retry's wait; each next one waits twice as long.
  public static JOB_BACKOFF_MS: number = 5000;

  /*
   * After a job's last attempt failed, how much later the episode's next
   * job is queued, for the records still waiting.
   */
  public static RETRY_LATER_MS: number = 60_000;

  /*
   * A record's score in the line: when it was added, in thousandths of a
   * millisecond. The records one server adds within the same millisecond -
   * those an episode opens with, or a storm's adds one after another - are
   * numbered within it, so the entry names them in the order they were
   * added. Far below 2^53, so Valkey keeps every score exactly.
   */
  public static readonly SCORES_PER_MS: number = 1000;

  // The millisecond of this server's last add, and how many it added in it.
  private static lastAddedAtMs: number = 0;
  private static addsInLastMs: number = 0;

  public static getLineKey(
    memberType: CreatedRecordType,
    episodeId: ObjectID | string,
  ): string {
    return `${LINE_KEY_PREFIX}${memberType}:${episodeId.toString().toLowerCase()}`;
  }

  // One job at a time per episode.
  public static getDeduplicationId(
    memberType: CreatedRecordType,
    episodeId: ObjectID | string,
  ): string {
    return `episode-members-added-post-${memberType.toLowerCase()}-${episodeId.toString().toLowerCase()}`;
  }

  /*
   * Puts the records a rule added in their episode's line and queues the
   * episode's job, which writes and posts their "added" entry. Returns
   * false when the entry is to be written and posted where they were added
   * instead: the follow-up queue is turned off, Valkey is not connected, or
   * it or the queue could not take them - and then none of them is left in
   * the line. Never throws.
   */
  public static async queue(data: {
    memberType: CreatedRecordType;
    projectId: ObjectID;
    episodeId: ObjectID;
    recordIds: Array<ObjectID>;
  }): Promise<boolean> {
    if (data.recordIds.length === 0) {
      return true;
    }

    if (!RecordCreatedFollowUp.isEnabled()) {
      return false;
    }

    const client: ClientType | null = this.getConnectedClient();

    if (!client) {
      return false;
    }

    const logAttributes: LogAttributes = this.logAttributesOf(data);
    const lineKey: string = this.getLineKey(data.memberType, data.episodeId);
    const members: Array<string> = data.recordIds.map(
      (recordId: ObjectID): string => {
        return recordId.toString().toLowerCase();
      },
    );
    const addedAtMs: number = OneUptimeDate.getCurrentDate().getTime();

    try {
      const transaction: ReturnType<ClientType["multi"]> = client.multi();

      for (const member of members) {
        // A record already waiting keeps its place.
        transaction.zadd(lineKey, "NX", this.getScore(addedAtMs), member);
      }

      this.throwIfAnyCommandFailed(
        await transaction.expire(lineKey, this.LINE_TTL_SECONDS).exec(),
      );
    } catch (err) {
      logger.warn(
        `Could not put ${members.length} ${data.memberType.toLowerCase()}(s) in episode ${data.episodeId.toString()}'s "added" line; their entry is posted now instead: ${err}`,
        logAttributes,
      );
      return false;
    }

    try {
      await this.queueJob({
        memberType: data.memberType,
        projectId: data.projectId,
        episodeId: data.episodeId,
      });
    } catch (err) {
      logger.warn(
        `Could not queue episode ${data.episodeId.toString()}'s "added" job; its entry is posted now instead: ${err}`,
        logAttributes,
      );

      /*
       * Posted now, so out of the line: should the removal fail too, the
       * episode's next job names them a second time, which is better than
       * not at all.
       */
      try {
        await client.zrem(lineKey, ...members);
      } catch (removeError) {
        logger.warn(
          `Could not take ${members.length} ${data.memberType.toLowerCase()}(s) out of episode ${data.episodeId.toString()}'s "added" line: ${removeError}`,
          logAttributes,
        );
      }

      return false;
    }

    return true;
  }

  /*
   * Queues the episode's job, WINDOW_MS from now (or delayInMs). While one
   * waits, it is that one; while one runs, BullMQ keeps this one and starts
   * it once that one ends, WINDOW_MS later (keepLastIfActive): either way
   * every record in the line is named, and the episode's channels get at
   * most one message a window. Numbered with its project's other follow-up
   * jobs (RecordCreatedFollowUp.getPriority), so a project in a storm does
   * not hold up the others.
   */
  public static async queueJob(data: {
    memberType: CreatedRecordType;
    projectId: ObjectID;
    episodeId: ObjectID;
    delayInMs?: number | undefined;
  }): Promise<void> {
    const episodeIdKey: string =
      data.memberType === CreatedRecordType.Incident
        ? "incidentEpisodeId"
        : "alertEpisodeId";

    await Queue.addJob(
      QueueName.RecordCreatedFollowUp,
      `${this.getDeduplicationId(data.memberType, data.episodeId)}-${ObjectID.generate().toString()}`,
      EPISODE_MEMBERS_ADDED_POST_JOB,
      {
        memberType: data.memberType,
        episodeId: data.episodeId.toString(),
        projectId: data.projectId.toString(),
        // Named for the job's telemetry (TelemetryContext), as other jobs name them.
        [episodeIdKey]: data.episodeId.toString(),
      },
      {
        // The id ends in a fresh UUID: no duplicate to look for.
        skipExistenceCheck: true,
        attempts: this.JOB_ATTEMPTS,
        backoffDelayInMs: this.JOB_BACKOFF_MS,
        removeWhenDone: true,
        deduplication: {
          id: this.getDeduplicationId(data.memberType, data.episodeId),
          keepLastIfActive: true,
        },
        priority: await RecordCreatedFollowUp.getPriority(data.projectId),
        delayInMs: data.delayInMs ?? this.WINDOW_MS,
      },
    );
  }

  /*
   * The episode's job: the records waiting in its line, earliest first and
   * at most MAX_PER_ENTRY, handed to `post` - which writes and posts their
   * one entry - and then taken out of the line. Any still waiting, added
   * while it ran or beyond the most one entry names, get the episode's next
   * job. Throws when Valkey cannot be read, or when `post` throws, with the
   * records left in the line: BullMQ's retry names them then.
   */
  public static async postWaiting(data: {
    memberType: CreatedRecordType;
    projectId: ObjectID;
    episodeId: ObjectID;
    post: PostWaitingMembers;
  }): Promise<WaitingMembersPosted> {
    const client: ClientType = this.getClientOrThrow();
    const lineKey: string = this.getLineKey(data.memberType, data.episodeId);

    // [member, score, member, score, ...]
    const read: Array<string> = await client.zrange(
      lineKey,
      0,
      this.MAX_PER_ENTRY - 1,
      "WITHSCORES",
    );

    const members: Array<string> = [];
    let firstScore: number = Number.POSITIVE_INFINITY;

    for (let index: number = 0; index + 1 < read.length; index += 2) {
      const member: string = read[index]!;
      const score: number = Number(read[index + 1]);

      members.push(member);

      if (Number.isFinite(score)) {
        firstScore = Math.min(firstScore, score);
      }
    }

    if (members.length === 0) {
      return { posted: 0, isMoreWaiting: false };
    }

    const recordIds: Array<ObjectID> = [];

    for (const member of members) {
      if (ObjectID.isValidUUID(member)) {
        recordIds.push(new ObjectID(member));
        continue;
      }

      logger.error(
        `Episode ${data.episodeId.toString()}'s "added" line held "${member}", which is no ${data.memberType.toLowerCase()} id; it was taken out of the line without being named.`,
        this.logAttributesOf(data),
      );
    }

    if (recordIds.length > 0) {
      await data.post({
        recordIds: recordIds,
        firstAddedAt: Number.isFinite(firstScore)
          ? new Date(Math.floor(firstScore / this.SCORES_PER_MS))
          : OneUptimeDate.getCurrentDate(),
      });
    }

    await client.zrem(lineKey, ...members);

    const isMoreWaiting: boolean = (await client.exists(lineKey)) > 0;

    if (isMoreWaiting) {
      /*
       * This job is running, so BullMQ keeps the next one and starts it
       * WINDOW_MS after this one ends.
       */
      await this.queueJob({
        memberType: data.memberType,
        projectId: data.projectId,
        episodeId: data.episodeId,
      });
    }

    return { posted: recordIds.length, isMoreWaiting: isMoreWaiting };
  }

  /*
   * The score of a record added at `addedAtMs`: that millisecond, then its
   * place among this server's adds in it. Past SCORES_PER_MS adds in one
   * millisecond, the rest share the last place, and Valkey orders them by
   * id.
   */
  private static getScore(addedAtMs: number): number {
    if (addedAtMs === this.lastAddedAtMs) {
      this.addsInLastMs = Math.min(
        this.addsInLastMs + 1,
        this.SCORES_PER_MS - 1,
      );
    } else {
      this.lastAddedAtMs = addedAtMs;
      this.addsInLastMs = 0;
    }

    return addedAtMs * this.SCORES_PER_MS + this.addsInLastMs;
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

  private static logAttributesOf(data: {
    memberType: CreatedRecordType;
    projectId?: ObjectID | undefined;
    episodeId: ObjectID;
  }): LogAttributes {
    return {
      projectId: data.projectId?.toString(),
      [data.memberType === CreatedRecordType.Incident
        ? "incidentEpisodeId"
        : "alertEpisodeId"]: data.episodeId.toString(),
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
        "Valkey is not connected, so an episode's records waiting to be named cannot be read.",
      );
    }

    return client;
  }
}
