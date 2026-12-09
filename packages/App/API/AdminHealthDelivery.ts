import NotificationDeliveryLedger from "Common/Server/Utils/Telemetry/NotificationDeliveryLedger";
import NotificationDeliveryLedgerUtil, {
  NotificationDeliveryAnswer,
  NotificationDeliveryBundle,
  NotificationDeliveryFacts,
  NotificationDeliveryLedgerRead,
  NotificationDeliveryReasonSummary,
} from "Common/Types/NotificationDelivery/NotificationDeliveryLedger";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonInfo,
} from "Common/Types/NotificationDelivery/NotificationDeliveryReason";

/*
 * HOW EVERY PROJECT'S NOTIFICATIONS WENT, FOR ONEUPTIME HEALTH (#12948).
 *
 * Every message OneUptime sends is counted in Valkey as it is recorded
 * (NotificationDeliveryLedger), with or without an OpenTelemetry exporter:
 * by channel, whose settings sent it, whether it was an on-call page, how
 * it went and why it failed - a provider's code, never a phone number, an
 * address or a name. Read here for OneUptime Health > Delivery, the support
 * bundle and Admin Health, on every edition: "are pages going out?" is
 * every operator's question. What each code means, and its provider's
 * page, are said here (NotificationDeliveryReason), so the Admin Dashboard
 * loads none of the providers' catalogues.
 */

// The counts read, with what each reason means.
function toAnswer(
  read: NotificationDeliveryLedgerRead,
  now: Date,
): NotificationDeliveryAnswer {
  const answer: NotificationDeliveryAnswer =
    NotificationDeliveryLedgerUtil.summarize(read, now);

  return {
    ...answer,
    reasons: answer.reasons.map(
      (
        reason: NotificationDeliveryReasonSummary,
      ): NotificationDeliveryReasonSummary => {
        if (!reason.reason) {
          return reason;
        }

        const info: NotificationDeliveryReasonInfo =
          NotificationDeliveryReason.describe(reason.reason);

        return {
          ...reason,
          label: info.label,
          meaning: info.meaning,
          url: info.url,
        };
      },
    ),
  };
}

// What GET /admin/health/delivery answers: nothing is said of delivery when Valkey could not be read.
export async function getDeliveryAnswer(
  now: Date = new Date(),
): Promise<NotificationDeliveryAnswer> {
  const read: NotificationDeliveryLedgerRead | null =
    await NotificationDeliveryLedger.read(now);

  return read
    ? toAnswer(read, now)
    : NotificationDeliveryLedgerUtil.getUncheckedAnswer(now);
}

/*
 * What the support bundle keeps: the same answer, and each of the last 24
 * hours' counts by the hour, the oldest first.
 */
export async function getDeliveryBundle(
  now: Date = new Date(),
): Promise<NotificationDeliveryBundle> {
  const read: NotificationDeliveryLedgerRead | null =
    await NotificationDeliveryLedger.read(now);

  if (!read) {
    return {
      ...NotificationDeliveryLedgerUtil.getUncheckedAnswer(now),
      hours: [],
    };
  }

  return {
    ...toAnswer(read, now),
    hours: NotificationDeliveryLedgerUtil.getHourBuckets(read, now),
  };
}

/*
 * What Admin Health judges on-call pages by: the last hour's counts.
 * Throws when they could not be read, so the check is said not to have
 * run (#12759) rather than to have found nothing.
 */
export async function readDeliveryFacts(
  now: Date = new Date(),
): Promise<NotificationDeliveryFacts> {
  const facts: NotificationDeliveryFacts | null =
    await NotificationDeliveryLedger.readFacts(now);

  if (!facts) {
    throw new Error("Valkey did not answer with the notification counts.");
  }

  return facts;
}
