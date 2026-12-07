import ServerSendingSettings from "./ServerSendingSettings";
import type { ServerSendingOutcome } from "./ServerSendingOutcomes";
import ServerDeliveryHealth, {
  ServerDeliveredReport,
  ServerDeliveryFailureKind,
  ServerNotDeliveredReport,
} from "../../../Types/ServerSending/ServerDeliveryHealth";
import ServerSendingStatusUtil, {
  ServerSendingHealthEntry,
} from "../../../Types/ServerSending/ServerSendingStatus";

/*
 * WHAT A REPORT AFTER THE SEND WRITES DOWN (#12936).
 *
 * The senders tell ServerSendingOutcomes what was said of the server's
 * messages after the provider took them - an SMS's or a call's final
 * status, a WhatsApp status, an Expo receipt - and ServerSendingStatus
 * writes it as it writes how a send went: news only, decided again on a
 * fresh read. What each report changes is ServerDeliveryHealth's: a
 * message delivered ends the failures before it on its way; one
 * recipient's failure is kept with that recipient; any other is kept in
 * the streak - its recipient as a keyed hash, never as written.
 */

// What a report changes in the channel's entry, and whether that is news.
export interface ServerDeliveryChange {
  isNews: (entry: ServerSendingHealthEntry) => boolean;
  written: (entry: ServerSendingHealthEntry) => ServerSendingHealthEntry;
}

// A report that changes nothing: one recipient's failure with no recipient named.
const NOTHING: ServerDeliveryChange = {
  isNews: (): boolean => {
    return false;
  },
  written: (entry: ServerSendingHealthEntry): ServerSendingHealthEntry => {
    return entry;
  },
};

// How long a recipient's key is: 64 bits of the keyed hash.
const RECIPIENT_KEY_LENGTH: number = 16;

export default class ServerDeliveryOutcome {
  /*
   * A recipient as the streak counts it: a keyed hash the server makes
   * (ServerSendingSettings.fingerprint, keyed with the server's
   * encryption secret), so failures to three numbers are told from three
   * failures to one, and no number is kept.
   */
  public static getRecipientKey(recipient: string): string {
    return ServerSendingSettings.fingerprint([
      "delivery-recipient",
      recipient.trim().toLowerCase(),
    ]).slice(0, RECIPIENT_KEY_LENGTH);
  }

  /*
   * What an outcome changes, when it is a report after the send - null for
   * how a send went, which ServerSendingStatus decides as it always did.
   */
  public static getChange(
    outcome: ServerSendingOutcome,
    now: Date,
  ): ServerDeliveryChange | null {
    if (!outcome.delivery) {
      return null;
    }

    const recipient: string = (outcome.recipient || "").trim();
    const path: string | undefined = outcome.delivery.path || undefined;
    // Where it was going (#13031): a calling code, never the number.
    const destination: string | undefined =
      outcome.delivery.destination || undefined;

    if (outcome.succeeded) {
      const delivered: ServerDeliveredReport = {
        path: path,
        destination: destination,
        recipient: recipient || undefined,
      };

      return {
        isNews: (entry: ServerSendingHealthEntry): boolean => {
          return ServerDeliveryHealth.shouldWriteDelivered(entry, delivered);
        },
        written: (
          entry: ServerSendingHealthEntry,
        ): ServerSendingHealthEntry => {
          return ServerDeliveryHealth.withDelivered(entry, delivered);
        },
      };
    }

    const reason: string = outcome.reason || "";
    const kind: ServerDeliveryFailureKind =
      outcome.delivery.kind || ServerDeliveryFailureKind.Unclear;

    // One recipient's: kept with them, as a refusal at send time is.
    if (kind === ServerDeliveryFailureKind.Recipient) {
      if (!recipient) {
        return NOTHING;
      }

      return {
        isNews: (entry: ServerSendingHealthEntry): boolean => {
          return ServerSendingStatusUtil.shouldWriteRecipientRefused(
            entry,
            recipient,
            reason,
            now,
          );
        },
        written: (
          entry: ServerSendingHealthEntry,
        ): ServerSendingHealthEntry => {
          return ServerSendingStatusUtil.withRecipientRefused(
            entry,
            recipient,
            reason,
            now,
          );
        },
      };
    }

    const notDelivered: ServerNotDeliveredReport = {
      kind: kind,
      reason: reason,
      path: path,
      destination: destination,
      recipientKey: recipient
        ? ServerDeliveryOutcome.getRecipientKey(recipient)
        : undefined,
    };

    return {
      isNews: (entry: ServerSendingHealthEntry): boolean => {
        return ServerDeliveryHealth.shouldWriteNotDelivered(
          entry,
          notDelivered,
          now,
        );
      },
      written: (entry: ServerSendingHealthEntry): ServerSendingHealthEntry => {
        return ServerDeliveryHealth.withNotDelivered(entry, notDelivered, now);
      },
    };
  }
}
