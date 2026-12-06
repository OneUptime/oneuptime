import Redis, { ClientType } from "../../Infrastructure/Redis";
import logger from "../Logger";
import NotificationDeliveryLedgerUtil, {
  NOTIFICATION_DELIVERY_CHANNELS,
  NotificationDeliveryFacts,
  NotificationDeliveryLedgerChannel,
  NotificationDeliveryLedgerConfig,
  NotificationDeliveryLedgerHourCount,
  NotificationDeliveryLedgerKey,
  NotificationDeliveryLedgerMinuteCount,
  NotificationDeliveryLedgerOutcome,
  NotificationDeliveryLedgerProjectsRead,
  NotificationDeliveryLedgerRead,
} from "../../../Types/NotificationDelivery/NotificationDeliveryLedger";
import NotificationDeliveryReason from "../../../Types/NotificationDelivery/NotificationDeliveryReason";

/*
 * EVERY PROJECT'S NOTIFICATIONS, COUNTED IN VALKEY (#12948).
 *
 * NotificationDeliveryMetrics hands every message here as it records it -
 * sent, failed, deliberately not sent, and how its provider said it ended -
 * and OnCallPolicyStartFailures every on-call policy run that never
 * started. Each is counted whether or not OneUptime sends its own
 * telemetry anywhere, so OneUptime Health > Delivery and Admin Health say
 * how pages go on every install:
 *
 *   - one Valkey hash an hour, its fields "<minute>|<count's key>"
 *     (NotificationDeliveryLedgerUtil.toField): the last hour, by the
 *     minute, so a finding clears an hour after the failures stop;
 *   - one hash an hour, its fields the count's key alone: the day;
 *   - one sorted set a channel and settings, of the projects whose messages
 *     failed there, by when they last did: how many projects a failure
 *     affects. A project's id only, never its name.
 *
 * Every key is kept TTL_IN_SECONDS - two days - after its last count. No
 * count holds a phone number, an address, a project's or a person's name:
 * a count's key is a channel, whose settings, whether it was a page, how it
 * went and why, as a code (NotificationDeliveryReason).
 *
 * A count never fails or slows a send: nothing waits for it, and one that
 * cannot be written is dropped and said at debug only - Valkey's own
 * findings say when it is down.
 */

const MINUTES_KEY_PREFIX: string = "notification-delivery-minutes:";

const HOURS_KEY_PREFIX: string = "notification-delivery-hours:";

const FAILED_PROJECTS_KEY_PREFIX: string =
  "notification-delivery-failed-projects:";

// Two days: the last 24 hours are read, and their first hour's minutes.
const TTL_IN_SECONDS: number = 48 * 60 * 60;

const MINUTE_MS: number = 60 * 1000;

const HOUR_MS: number = 60 * MINUTE_MS;

const DAY_MS: number = 24 * HOUR_MS;

// A project's id as the counts take it: an ObjectID, never a name.
const PROJECT_ID_TEXT: RegExp = /^[A-Za-z0-9-]{8,64}$/;

const FAILED_OUTCOMES: ReadonlyArray<NotificationDeliveryLedgerOutcome> = [
  NotificationDeliveryLedgerOutcome.Failed,
  NotificationDeliveryLedgerOutcome.Undelivered,
];

// One message, or one on-call policy run, to count.
export interface NotificationDeliveryLedgerRecord
  extends NotificationDeliveryLedgerKey {
  /*
   * The project it was sent for: counted among the projects a failure
   * affects, and kept nowhere else.
   */
  projectId?: string | undefined;
  at?: Date | undefined;
}

const throwIfAnyCommandFailed: (
  results: Array<[Error | null, unknown]> | null,
) => Array<[Error | null, unknown]> = (
  results: Array<[Error | null, unknown]> | null,
): Array<[Error | null, unknown]> => {
  if (!results) {
    throw new Error("Valkey did not run the commands.");
  }

  for (const [error] of results) {
    if (error) {
      throw error;
    }
  }

  return results;
};

const toHash: (value: unknown) => Record<string, string> = (
  value: unknown,
): Record<string, string> => {
  return value && typeof value === "object"
    ? (value as Record<string, string>)
    : {};
};

export default class NotificationDeliveryLedger {
  public static getMinutesKey(hourStartMs: number): string {
    return `${MINUTES_KEY_PREFIX}${hourStartMs}`;
  }

  public static getHoursKey(hourStartMs: number): string {
    return `${HOURS_KEY_PREFIX}${hourStartMs}`;
  }

  public static getFailedProjectsKey(
    channel: NotificationDeliveryLedgerChannel,
    config: NotificationDeliveryLedgerConfig,
  ): string {
    return `${FAILED_PROJECTS_KEY_PREFIX}${channel}:${config}`;
  }

  /*
   * Counts one message, without waiting: a send is never failed or slowed
   * by its count. Never throws.
   */
  public static record(record: NotificationDeliveryLedgerRecord): void {
    try {
      NotificationDeliveryLedger.write(record).catch((): void => {
        // write says why at debug, and never rejects.
      });
    } catch {
      // Counting is best effort.
    }
  }

  // Counts one message. Never throws: one that cannot be written is dropped.
  public static async write(
    record: NotificationDeliveryLedgerRecord,
  ): Promise<void> {
    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return;
      }

      const atMs: number = (record.at || new Date()).getTime();
      const hourStartMs: number = Math.floor(atMs / HOUR_MS) * HOUR_MS;
      const minuteStartMs: number = Math.floor(atMs / MINUTE_MS) * MINUTE_MS;
      const field: string = NotificationDeliveryLedgerUtil.toField({
        channel: record.channel,
        config: record.config,
        isOnCallPage: record.isOnCallPage,
        outcome: record.outcome,
        // Why it failed, as a code it keeps: nothing said, for anything else.
        reason:
          FAILED_OUTCOMES.includes(record.outcome) &&
          NotificationDeliveryReason.isKept(record.reason)
            ? record.reason
            : "",
      });

      // A field this version could not read back is never written.
      if (!NotificationDeliveryLedgerUtil.parseField(field)) {
        return;
      }

      const minutesKey: string =
        NotificationDeliveryLedger.getMinutesKey(hourStartMs);
      const hoursKey: string =
        NotificationDeliveryLedger.getHoursKey(hourStartMs);
      const transaction: ReturnType<ClientType["multi"]> = client.multi();

      transaction.hincrby(minutesKey, `${minuteStartMs}|${field}`, 1);
      transaction.expire(minutesKey, TTL_IN_SECONDS);
      transaction.hincrby(hoursKey, field, 1);
      transaction.expire(hoursKey, TTL_IN_SECONDS);

      const projectId: string = (record.projectId || "").trim();

      if (
        projectId &&
        PROJECT_ID_TEXT.test(projectId) &&
        FAILED_OUTCOMES.includes(record.outcome)
      ) {
        const projectsKey: string =
          NotificationDeliveryLedger.getFailedProjectsKey(
            record.channel,
            record.config,
          );

        transaction.zadd(projectsKey, atMs, projectId);
        // Only the last day is read: older projects go as new ones come.
        transaction.zremrangebyscore(projectsKey, "-inf", atMs - DAY_MS);
        transaction.expire(projectsKey, TTL_IN_SECONDS);
      }

      throwIfAnyCommandFailed(await transaction.exec());
    } catch (err) {
      try {
        logger.debug(
          `Could not count a notification for OneUptime Health > Delivery: ${(err as Error)?.message || String(err)}`,
        );
      } catch {
        // Saying it is best effort too.
      }
    }
  }

  /*
   * Every count of the last 24 hours, read in one round trip: the minutes
   * of the last hour and of the hour the day starts in, each of the last
   * 24 hours, and how many projects' messages failed on each channel. Null
   * when Valkey cannot be read, so nothing is said of delivery.
   */
  public static async read(
    now: Date = new Date(),
  ): Promise<NotificationDeliveryLedgerRead | null> {
    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return null;
      }

      const nowMs: number = now.getTime();
      const minuteHours: Array<number> = Array.from(
        new Set(NotificationDeliveryLedgerUtil.getMinuteHours(nowMs)),
      );
      const dayHours: Array<number> =
        NotificationDeliveryLedgerUtil.getDayHours(nowMs);
      const projectKeys: Array<{
        channel: NotificationDeliveryLedgerChannel;
        config: NotificationDeliveryLedgerConfig;
      }> = [];

      for (const channel of NOTIFICATION_DELIVERY_CHANNELS) {
        for (const config of Object.values(NotificationDeliveryLedgerConfig)) {
          projectKeys.push({ channel: channel, config: config });
        }
      }

      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const hourMs of minuteHours) {
        pipeline.hgetall(NotificationDeliveryLedger.getMinutesKey(hourMs));
      }

      for (const hourMs of dayHours) {
        pipeline.hgetall(NotificationDeliveryLedger.getHoursKey(hourMs));
      }

      for (const key of projectKeys) {
        const projectsKey: string =
          NotificationDeliveryLedger.getFailedProjectsKey(
            key.channel,
            key.config,
          );

        pipeline.zcount(projectsKey, nowMs - HOUR_MS, "+inf");
        pipeline.zcount(projectsKey, nowMs - DAY_MS, "+inf");
      }

      const results: Array<[Error | null, unknown]> = throwIfAnyCommandFailed(
        await pipeline.exec(),
      );

      let index: number = 0;
      const minutes: Array<NotificationDeliveryLedgerMinuteCount> = [];

      for (let read: number = 0; read < minuteHours.length; read++) {
        minutes.push(
          ...NotificationDeliveryLedger.toMinuteCounts(
            toHash(results[index++]?.[1]),
          ),
        );
      }

      const hours: Array<NotificationDeliveryLedgerHourCount> = [];

      for (const hourMs of dayHours) {
        hours.push(
          ...NotificationDeliveryLedger.toHourCounts(
            toHash(results[index++]?.[1]),
            hourMs,
          ),
        );
      }

      const projects: Array<NotificationDeliveryLedgerProjectsRead> = [];

      for (const key of projectKeys) {
        projects.push({
          channel: key.channel,
          config: key.config,
          lastHour: NotificationDeliveryLedgerUtil.toCount(
            results[index++]?.[1],
          ),
          lastDay: NotificationDeliveryLedgerUtil.toCount(
            results[index++]?.[1],
          ),
        });
      }

      return { minutes: minutes, hours: hours, projects: projects };
    } catch (err) {
      logger.warn(
        `Could not read how notifications were delivered: ${(err as Error)?.message || String(err)}`,
      );
      return null;
    }
  }

  /*
   * What Admin Health judges on-call pages by: the last hour's counts -
   * and the server's own emails of the last 24 hours, bounced and marked
   * as spam (#12950) - read in one round trip. Null when Valkey cannot be
   * read.
   */
  public static async readFacts(
    now: Date = new Date(),
  ): Promise<NotificationDeliveryFacts | null> {
    try {
      const client: ClientType | null = Redis.getClient();

      if (!client || !Redis.isConnected()) {
        return null;
      }

      const nowMs: number = now.getTime();
      const minuteHours: Array<number> = Array.from(
        new Set(NotificationDeliveryLedgerUtil.getMinuteHours(nowMs)),
      );
      const dayHours: Array<number> =
        NotificationDeliveryLedgerUtil.getDayHours(nowMs);
      const pipeline: ReturnType<ClientType["pipeline"]> = client.pipeline();

      for (const hourMs of minuteHours) {
        pipeline.hgetall(NotificationDeliveryLedger.getMinutesKey(hourMs));
      }

      for (const hourMs of dayHours) {
        pipeline.hgetall(NotificationDeliveryLedger.getHoursKey(hourMs));
      }

      const results: Array<[Error | null, unknown]> = throwIfAnyCommandFailed(
        await pipeline.exec(),
      );

      let index: number = 0;
      const minutes: Array<NotificationDeliveryLedgerMinuteCount> = [];

      for (let read: number = 0; read < minuteHours.length; read++) {
        minutes.push(
          ...NotificationDeliveryLedger.toMinuteCounts(
            toHash(results[index++]?.[1]),
          ),
        );
      }

      const hours: Array<NotificationDeliveryLedgerHourCount> = [];

      for (const hourMs of dayHours) {
        hours.push(
          ...NotificationDeliveryLedger.toHourCounts(
            toHash(results[index++]?.[1]),
            hourMs,
          ),
        );
      }

      return {
        ...NotificationDeliveryLedgerUtil.getFacts(minutes, now),
        emailReputation: NotificationDeliveryLedgerUtil.getEmailReputation(
          { minutes: minutes, hours: hours },
          now,
        ),
      };
    } catch (err) {
      logger.warn(
        `Could not read how on-call pages were delivered: ${(err as Error)?.message || String(err)}`,
      );
      return null;
    }
  }

  /*
   * A minutes hash's counts: a field this version does not write is left
   * out, and so is one whose reason is not a code it keeps.
   */
  public static toMinuteCounts(
    hash: Record<string, string>,
  ): Array<NotificationDeliveryLedgerMinuteCount> {
    const counts: Array<NotificationDeliveryLedgerMinuteCount> = [];

    for (const [field, value] of Object.entries(hash)) {
      const separator: number = field.indexOf("|");
      const minuteMs: number = Number(field.substring(0, separator));
      const key: NotificationDeliveryLedgerKey | null =
        separator > 0
          ? NotificationDeliveryLedgerUtil.parseField(
              field.substring(separator + 1),
            )
          : null;
      const count: number = NotificationDeliveryLedgerUtil.toCount(value);

      if (
        !key ||
        !NotificationDeliveryReason.isKept(key.reason) ||
        !Number.isFinite(minuteMs) ||
        count === 0
      ) {
        continue;
      }

      counts.push({ ...key, count: count, minuteMs: minuteMs });
    }

    return counts;
  }

  // An hours hash's counts: a field this version does not write is left out.
  public static toHourCounts(
    hash: Record<string, string>,
    hourMs: number,
  ): Array<NotificationDeliveryLedgerHourCount> {
    const counts: Array<NotificationDeliveryLedgerHourCount> = [];

    for (const [field, value] of Object.entries(hash)) {
      const key: NotificationDeliveryLedgerKey | null =
        NotificationDeliveryLedgerUtil.parseField(field);
      const count: number = NotificationDeliveryLedgerUtil.toCount(value);

      if (
        !key ||
        !NotificationDeliveryReason.isKept(key.reason) ||
        count === 0
      ) {
        continue;
      }

      counts.push({ ...key, count: count, hourMs: hourMs });
    }

    return counts;
  }
}
