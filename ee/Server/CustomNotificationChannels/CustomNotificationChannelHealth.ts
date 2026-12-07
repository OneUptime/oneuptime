import CustomNotificationChannelService from "Common/Server/Services/CustomNotificationChannelService";
import logger from "Common/Server/Utils/Logger";
import CustomChannelHealthUtil, {
  CustomChannelHealthEntry,
  CustomChannelOutcome,
} from "Common/Types/CustomNotificationChannel/CustomChannelHealth";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";

/*
 * HOW A CUSTOM CHANNEL'S PAGES WENT, WRITTEN ON THE CHANNEL (#12943).
 *
 * The sender (CustomChannelSender) hands each page's outcome here, with
 * the channel's entry as it read it to send the page: no read of its own.
 * Written only when it is news (CustomChannelHealthUtil.isNews, the
 * server's channels' rules), so a channel that pages a thousand people an
 * hour is written a handful of times; written without hooks, a version or
 * updatedAt, so it never reads as the channel being changed.
 *
 * Never throws: the page's own outcome - its on-call log row, its answer
 * to a test - is recorded whatever happens here.
 */
export default class CustomNotificationChannelHealth {
  public static async record(data: {
    channelId: ObjectID;
    // The channel's deliveryHealth column, as it was read to send the page.
    deliveryHealth: unknown;
    outcome: CustomChannelOutcome;
    now?: Date | undefined;
  }): Promise<void> {
    try {
      const now: Date = data.now || OneUptimeDate.getCurrentDate();

      const entry: CustomChannelHealthEntry = CustomChannelHealthUtil.readEntry(
        data.deliveryHealth,
      );

      if (!CustomChannelHealthUtil.isNews(entry, data.outcome, now)) {
        return;
      }

      const next: CustomChannelHealthEntry =
        CustomChannelHealthUtil.withOutcome(entry, data.outcome, now);

      /*
       * The one JSON column, as a record: checked against the model's
       * partial, its JSON type nests too deep for the compiler.
       */
      const columns: Record<string, unknown> = {
        deliveryHealth: CustomChannelHealthUtil.toJSON(next),
      };

      await CustomNotificationChannelService.updateColumnsByIdWithoutHooks({
        id: data.channelId,
        data: columns as never,
        skipUpdateDateColumn: true,
      });
    } catch (err) {
      logger.warn(
        `Custom channel ${data.channelId.toString()}: could not write down how its page went.`,
      );
      logger.warn(err);
    }
  }
}
