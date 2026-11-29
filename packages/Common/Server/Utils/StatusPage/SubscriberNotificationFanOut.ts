import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageSubscriber from "../../../Models/DatabaseModels/StatusPageSubscriber";
import ObjectID from "../../../Types/ObjectID";
import ArrayUtil from "../../../Utils/Array";
import GlobalCache from "../../Infrastructure/GlobalCache";
import Redis from "../../Infrastructure/Redis";
import StatusPageSubscriberService from "../../Services/StatusPageSubscriberService";
import JobDeadline from "../JobDeadline";
import logger, { LogAttributes } from "../Logger";
import SubscriberNotificationDeliveryRecord, {
  StatusPageDeliverySkipReason,
} from "./SubscriberNotificationDeliveryRecord";
import SubscriberNotificationTiming, {
  SubscriberNotificationSendWindow,
} from "./SubscriberNotificationTiming";

const FAN_OUT_CURSOR_NAMESPACE: string = "subscriber-fanout-cursor";
const FAN_OUT_CURSOR_TTL_SECONDS: number = 24 * 60 * 60;
const DEFAULT_PAGINATED_BATCH_SIZE: number = 1000;

/*
 * Walks every subscriber of one status page for a subscriber send, and hands
 * each to the job's handler, which builds that subscriber's messages and
 * awaits them (SubscriberNotificationDeliveryRecord.deliver).
 *
 * - Every subscriber, not the first LIMIT_MAX: the page is read in batches of
 *   SubscriberNotificationTiming.SUBSCRIBERS_PER_READ, each after the last
 *   _id of the one before, until a batch comes back short. One read used to
 *   stop at LIMIT_MAX without a word, so the 10,001st subscriber of a page
 *   was never told.
 * - At most SEND_CONCURRENCY subscribers in flight. Handlers are started in
 *   the order the subscribers were read, so the email and SMS dedupe of a
 *   scoped send still gives an address to the first page that has it.
 * - Within the send window: once it closes, no further subscriber is
 *   started, the ones in flight finish, and the page is recorded as not
 *   reached in full (OutOfTime).
 * - Optional resumable cursor checkpoint (`cursorKey`) persisted in Valkey
 *   after each completed batch so retries resume past already-notified
 *   subscribers instead of restarting from subscriber #1 (#11749).
 * - A handler that throws does not stop the others: the page is recorded as
 *   failed part-way, and the send goes on.
 *
 * A page whose every subscriber was reached is recorded as finished; with no
 * failed message it counts as sent in full (didStatusPageSucceed). A read
 * that fails is thrown, for the job to handle as it handles any error on
 * that page.
 */
export default class SubscriberNotificationFanOut {
  public static getDefaultSendConcurrency(): number {
    const raw: string | undefined =
      process.env["SUBSCRIBER_NOTIFICATION_SEND_CONCURRENCY"];

    if (raw) {
      const parsed: number = parseInt(raw, 10);

      if (Number.isInteger(parsed) && parsed > 0) {
        return parsed;
      }
    }

    return SubscriberNotificationTiming.SEND_CONCURRENCY;
  }

  private static async loadCursor(
    cursorKey?: string,
  ): Promise<ObjectID | undefined> {
    if (!cursorKey || !Redis.isConnected()) {
      return undefined;
    }

    try {
      const stored: string | null = await GlobalCache.getString(
        FAN_OUT_CURSOR_NAMESPACE,
        cursorKey,
      );

      if (stored && stored.trim()) {
        return new ObjectID(stored.trim());
      }
    } catch (err) {
      logger.debug(
        `SubscriberNotificationFanOut: could not read cursor ${cursorKey}: ${err}`,
      );
    }

    return undefined;
  }

  private static async saveCursor(
    cursorKey: string | undefined,
    afterId: ObjectID,
  ): Promise<void> {
    if (!cursorKey || !Redis.isConnected()) {
      return;
    }

    try {
      await GlobalCache.setString(
        FAN_OUT_CURSOR_NAMESPACE,
        cursorKey,
        afterId.toString(),
        { expiresInSeconds: FAN_OUT_CURSOR_TTL_SECONDS },
      );
    } catch (err) {
      logger.debug(
        `SubscriberNotificationFanOut: could not persist cursor ${cursorKey}: ${err}`,
      );
    }
  }

  private static async clearCursor(cursorKey?: string): Promise<void> {
    if (!cursorKey || !Redis.isConnected()) {
      return;
    }

    try {
      await GlobalCache.deleteKey(FAN_OUT_CURSOR_NAMESPACE, cursorKey);
    } catch (err) {
      logger.debug(
        `SubscriberNotificationFanOut: could not clear cursor ${cursorKey}: ${err}`,
      );
    }
  }

  /*
   * Keyset-paginated, bounded-concurrency fan-out over every subscriber of a
   * status page for jobs that do not use SubscriberNotificationDeliveryRecord
   * (Announcement, ScheduledMaintenance, ScheduledMaintenancePublicNote,
   * ScheduledMaintenanceStateTimeline, StatusPage reports).
   *
   * Eliminates both the LIMIT_MAX (10,000) silent truncation and unbounded
   * fire-and-forget HTTP storms, while optionally checkpointing progress in
   * Valkey so retries resume past completed chunks (#11749).
   */
  public static async forEachSubscriberPaginated(data: {
    statusPageId: ObjectID;
    handler: (subscriber: StatusPageSubscriber) => Promise<void>;
    concurrency?: number | undefined;
    subscribersPerRead?: number | undefined;
    deadline?: JobDeadline | undefined;
    cursorKey?: string | undefined;
    logAttributes?: LogAttributes | undefined;
  }): Promise<{
    processedCount: number;
    stoppedAtDeadline: boolean;
  }> {
    const concurrency: number =
      data.concurrency ||
      SubscriberNotificationFanOut.getDefaultSendConcurrency();
    const subscribersPerRead: number =
      data.subscribersPerRead || DEFAULT_PAGINATED_BATCH_SIZE;

    let afterId: ObjectID | undefined =
      await SubscriberNotificationFanOut.loadCursor(data.cursorKey);
    const state: { processedCount: number; stoppedAtDeadline: boolean } = {
      processedCount: 0,
      stoppedAtDeadline: false,
    };

    for (;;) {
      if (data.deadline?.hasPassed()) {
        state.stoppedAtDeadline = true;
        break;
      }

      const subscribers: Array<StatusPageSubscriber> =
        await StatusPageSubscriberService.getSubscribersByStatusPage(
          data.statusPageId,
          {
            isRoot: true,
            ignoreHooks: true,
          },
          {
            afterId: afterId,
            limit: subscribersPerRead,
          },
        );

      logger.debug(
        `Read ${subscribers.length} subscriber(s) of status page ${data.statusPageId.toString()}${afterId ? ` after ${afterId.toString()}` : ""}.`,
        data.logAttributes,
      );

      if (subscribers.length === 0) {
        break;
      }

      await ArrayUtil.forEachWithConcurrency(
        subscribers,
        concurrency,
        async (subscriber: StatusPageSubscriber): Promise<void> => {
          if (state.stoppedAtDeadline || data.deadline?.hasPassed()) {
            state.stoppedAtDeadline = true;
            return;
          }

          try {
            await data.handler(subscriber);
            state.processedCount++;
          } catch (err) {
            logger.error(
              `Error notifying subscriber ${subscriber._id?.toString() || ""} of status page ${data.statusPageId.toString()}: ${err}`,
              data.logAttributes,
            );
          }
        },
      );

      const lastId: string | undefined =
        subscribers[subscribers.length - 1]?._id?.toString();

      if (state.stoppedAtDeadline) {
        break;
      }

      if (lastId) {
        afterId = new ObjectID(lastId);
        await SubscriberNotificationFanOut.saveCursor(data.cursorKey, afterId);
      }

      if (subscribers.length < subscribersPerRead || !lastId) {
        break;
      }
    }

    if (!state.stoppedAtDeadline) {
      await SubscriberNotificationFanOut.clearCursor(data.cursorKey);
    }

    return {
      processedCount: state.processedCount,
      stoppedAtDeadline: state.stoppedAtDeadline,
    };
  }

  public static async forEachSubscriber(data: {
    statusPage: StatusPage;
    record: SubscriberNotificationDeliveryRecord;
    sendWindow: SubscriberNotificationSendWindow;
    handler: (subscriber: StatusPageSubscriber) => Promise<void>;
    logAttributes?: LogAttributes | undefined;
    concurrency?: number | undefined;
    subscribersPerRead?: number | undefined;
    cursorKey?: string | undefined;
  }): Promise<void> {
    const statusPageId: ObjectID | null = data.statusPage.id;

    if (!statusPageId) {
      return;
    }

    const concurrency: number =
      data.concurrency ||
      SubscriberNotificationFanOut.getDefaultSendConcurrency();
    const subscribersPerRead: number =
      data.subscribersPerRead ||
      SubscriberNotificationTiming.SUBSCRIBERS_PER_READ;

    try {
      await SubscriberNotificationFanOut.walkSubscribers({
        ...data,
        statusPageId: statusPageId,
        concurrency: concurrency,
        subscribersPerRead: subscribersPerRead,
      });
    } finally {
      /*
       * Every handler of the page has finished. An email address or phone
       * number the page reserved and never sent to (its handler threw, or
       * the page stopped part-way) is freed for the pages after it.
       */
      data.record.releaseUndeliveredAddresses(data.statusPage);
    }
  }

  private static async walkSubscribers(data: {
    statusPage: StatusPage;
    statusPageId: ObjectID;
    record: SubscriberNotificationDeliveryRecord;
    sendWindow: SubscriberNotificationSendWindow;
    handler: (subscriber: StatusPageSubscriber) => Promise<void>;
    logAttributes?: LogAttributes | undefined;
    concurrency: number;
    subscribersPerRead: number;
    cursorKey?: string | undefined;
  }): Promise<void> {
    const {
      statusPageId,
      concurrency,
      subscribersPerRead,
    }: {
      statusPageId: ObjectID;
      concurrency: number;
      subscribersPerRead: number;
    } = data;

    let afterId: ObjectID | undefined =
      await SubscriberNotificationFanOut.loadCursor(data.cursorKey);
    // Set once the send window closes; read by every handler in flight.
    const progress: { ranOutOfTime: boolean } = { ranOutOfTime: false };

    for (;;) {
      if (!data.sendWindow.isOpen()) {
        progress.ranOutOfTime = true;
        break;
      }

      const subscribers: Array<StatusPageSubscriber> =
        await StatusPageSubscriberService.getSubscribersByStatusPage(
          statusPageId,
          {
            isRoot: true,
            ignoreHooks: true,
          },
          {
            afterId: afterId,
            limit: subscribersPerRead,
          },
        );

      logger.debug(
        `Read ${subscribers.length} subscriber(s) of status page ${statusPageId.toString()}${afterId ? ` after ${afterId.toString()}` : ""}.`,
        data.logAttributes,
      );

      await ArrayUtil.forEachWithConcurrency(
        subscribers,
        concurrency,
        async (subscriber: StatusPageSubscriber): Promise<void> => {
          if (progress.ranOutOfTime || !data.sendWindow.isOpen()) {
            progress.ranOutOfTime = true;
            return;
          }

          try {
            await data.handler(subscriber);
          } catch (err) {
            logger.error(
              `Error notifying subscriber ${subscriber._id?.toString() || ""} of status page ${statusPageId.toString()}: ${err}`,
              data.logAttributes,
            );

            data.record.skipStatusPage(
              data.statusPage,
              StatusPageDeliverySkipReason.Failed,
            );
          }
        },
      );

      if (progress.ranOutOfTime) {
        break;
      }

      const lastId: string | undefined =
        subscribers[subscribers.length - 1]?._id?.toString();

      if (lastId) {
        afterId = new ObjectID(lastId);
        await SubscriberNotificationFanOut.saveCursor(data.cursorKey, afterId);
      }

      if (subscribers.length < subscribersPerRead || !lastId) {
        break;
      }
    }

    if (progress.ranOutOfTime) {
      logger.debug(
        `The send ran out of time part-way through status page ${statusPageId.toString()}.`,
        data.logAttributes,
      );

      data.record.skipStatusPage(
        data.statusPage,
        StatusPageDeliverySkipReason.OutOfTime,
      );

      return;
    }

    await SubscriberNotificationFanOut.clearCursor(data.cursorKey);
    data.record.finishStatusPage(data.statusPage);
  }
}
