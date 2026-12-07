import { EmailDeliveryEvent } from "./EmailEventReader";
import {
  EMAIL_DELIVERY_NOT_TRACKED,
  EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT,
  MAX_EMAIL_STATUS_MESSAGE_LENGTH,
  clipText,
  toEmailStatusMessage,
} from "../../Utils/EmailStatusMessage";
import EmailLog from "Common/Models/DatabaseModels/EmailLog";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import EmailLogService from "Common/Server/Services/EmailLogService";
import logger from "Common/Server/Utils/Logger";
import ServerSendingOutcomes from "Common/Server/Utils/ServerSending/ServerSendingOutcomes";
import NotificationDeliveryMetrics, {
  NotificationDeliveryChannel,
  NotificationDeliveryProvider,
  NotificationDeliveryStatus,
  NotificationProviderConfig,
} from "Common/Server/Utils/Telemetry/NotificationDeliveryMetrics";
import Includes from "Common/Types/BaseDatabase/Includes";
import {
  EMAIL_EVENT_PROVIDER_NAMES,
  EmailEventKind,
  EmailEventProvider,
} from "Common/Types/Email/EmailEvents";
import MailStatus from "Common/Types/Mail/MailStatus";
import NotificationDeliveryReason, {
  NotificationDeliveryReasonSource,
} from "Common/Types/NotificationDelivery/NotificationDeliveryReason";
import { ServerDeliveryFailureKind } from "Common/Types/ServerSending/ServerDeliveryHealth";
import { ServerSendingChannel } from "Common/Types/ServerSending/ServerSendingStatus";
import crypto from "crypto";

/*
 * WHAT A MAIL SERVICE'S EVENT CHANGES (#12950).
 *
 * An event checked and read (EmailEventIntake) names an email of the
 * server's own mail service. Once - a mail service sends an event again
 * when it was not answered in time, and Amazon SNS now and then twice:
 *
 *   - the email's row in its project's Email Log, found by the id the mail
 *     service gave it (EmailLog.providerMessageId), moves on: Delivered from
 *     Success; Bounced, with what the recipient's mail server answered, or
 *     Marked as Spam, from Success or Delivered - its status message says
 *     what the mail service reported. Never back: a bounced email is not
 *     delivered again, and one marked as spam did arrive. The move is a
 *     compare-and-set: two events of one email at once - a delivery and a
 *     complaint in one post - move it one after the other;
 *   - it is counted, as an email of the server's own settings:
 *     notification.delivery.count and OneUptime Health > Delivery, a bounce
 *     with its SMTP reply code, and the bounce and complaint rates
 *     (EmailReputation), which Settings > Emails shows and OneUptime Health
 *     warns of;
 *   - a bounce keeps the address with the recipients the server's mail
 *     service refused (ServerSendingOutcomes, #9217), and a delivery takes
 *     it off.
 *
 * An email with no row - one of the server's own, of no project, or one
 * sent before the ids were kept - is counted, and its address kept, by
 * what the event says. Once is kept in Valkey, by a hash of the event: no
 * address and no id is a key. Without Valkey, an event sent again counts
 * again; its row still moves once.
 */

export enum EmailEventRecordOutcome {
  // It changed the email's row, or, with no row, was counted.
  Recorded = "recorded",
  // Its row says this already, or more: nothing changed.
  Unchanged = "unchanged",
  // Handled before: an event sent again.
  Repeated = "repeated",
}

// How long an event is remembered as handled: as long as a mail service sends one again.
export const EMAIL_EVENT_SEEN_SECONDS: number = 2 * 24 * 60 * 60;

const EMAIL_EVENT_SEEN_KEY_PREFIX: string = "email-event-seen:";

/*
 * How many times an event reads its row and tries to move it: two events of
 * one email at once - a delivery and a complaint in one post - move it one
 * after the other, the second from where the first left it.
 */
const MAX_MOVE_TRIES: number = 3;

// "550", where an answer is "550 5.1.1 ...": not the digits of an address or a host.
const SMTP_REPLY_CODE: RegExp = /(?:^|[^\d.])([245]\d{2})(?![\d.])/;

// What each event moves a row to, and from what.
const NEXT_STATUS: Readonly<
  Record<EmailEventKind, { to: MailStatus; from: ReadonlyArray<MailStatus> }>
> = {
  [EmailEventKind.Delivered]: {
    to: MailStatus.Delivered,
    from: [MailStatus.Success],
  },
  [EmailEventKind.HardBounce]: {
    to: MailStatus.Bounced,
    from: [MailStatus.Success, MailStatus.Delivered],
  },
  [EmailEventKind.Complaint]: {
    to: MailStatus.Complained,
    from: [MailStatus.Success, MailStatus.Delivered],
  },
};

export default class EmailEventRecorder {
  public static async record(
    event: EmailDeliveryEvent,
  ): Promise<EmailEventRecordOutcome> {
    const seenKey: string = EmailEventRecorder.getSeenKey(event);

    if (!(await EmailEventRecorder.claim(seenKey))) {
      return EmailEventRecordOutcome.Repeated;
    }

    try {
      return await EmailEventRecorder.recordOnce(event);
    } catch (err) {
      // Not handled after all: the mail service's next try is.
      await EmailEventRecorder.release(seenKey);
      throw err;
    }
  }

  /*
   * The status message of a bounced email's row: what the recipient's
   * mail server answered, as the mail service tells it.
   */
  public static getBounceMessage(event: EmailDeliveryEvent): string {
    const code: string = event.code || "";
    const detail: string = event.detail || "";

    // The code once: "550 5.1.1 ..." already says "5.1.1".
    const said: string =
      code && detail.includes(code)
        ? detail
        : [code, detail]
            .filter((part: string): boolean => {
              return Boolean(part);
            })
            .join(" ");

    const message: string = said
      ? `The recipient's mail server refused the email for good: ${said}`
      : "The recipient's mail server refused the email for good.";

    // As its column holds it: a longer one is refused, and the row would never move.
    return toEmailStatusMessage(message);
  }

  /*
   * What the row says once the event moved it. A bounce: what the
   * recipient's mail server answered. A delivery or a complaint: what the
   * row said of the send, less its note that delivery is not tracked - it
   * is now - then what the mail service reported, which is kept whole.
   */
  public static getStatusMessage(
    event: EmailDeliveryEvent,
    previous: string | null | undefined,
  ): string {
    if (event.kind === EmailEventKind.HardBounce) {
      return EmailEventRecorder.getBounceMessage(event);
    }

    const name: string = EMAIL_EVENT_PROVIDER_NAMES[event.provider];
    const reported: string =
      event.kind === EmailEventKind.Delivered
        ? `${name} reported that the recipient's mail server accepted the email.`
        : `${name} reported that the recipient marked the email as spam.`;

    let sent: string = (previous || "").trim();

    for (const note of [
      EMAIL_DELIVERY_NOT_TRACKED,
      EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT,
    ]) {
      if (sent.endsWith(note)) {
        sent = sent.slice(0, sent.length - note.length).trim();
        break;
      }
    }

    if (!sent) {
      return reported;
    }

    return `${clipText(sent, MAX_EMAIL_STATUS_MESSAGE_LENGTH - reported.length - 1)} ${reported}`;
  }

  // A bounce's SMTP reply code as OneUptime Health counts it ("smtp:550"), or null.
  public static getReason(event: EmailDeliveryEvent): string | null {
    for (const text of [event.code, event.detail]) {
      const match: RegExpMatchArray | null = (text || "").match(
        SMTP_REPLY_CODE,
      );

      if (match?.[1]) {
        return NotificationDeliveryReason.of(
          NotificationDeliveryReasonSource.Smtp,
          match[1],
        );
      }
    }

    return null;
  }

  // The key an event is remembered as handled by: a hash, never an address or an id.
  public static getSeenKey(event: EmailDeliveryEvent): string {
    const hash: string = crypto
      .createHash("sha256")
      .update(
        JSON.stringify([
          event.provider,
          event.kind,
          [...event.messageIds].sort(),
          (event.recipient || "").trim().toLowerCase(),
        ]),
      )
      .digest("hex");

    return `${EMAIL_EVENT_SEEN_KEY_PREFIX}${hash}`;
  }

  // The email's row, by any id the event names it by, or null.
  private static async findRow(
    event: EmailDeliveryEvent,
  ): Promise<EmailLog | null> {
    if (event.messageIds.length === 0) {
      return null;
    }

    return await EmailLogService.findOneBy({
      query: {
        providerMessageId: new Includes(event.messageIds),
      },
      select: {
        _id: true,
        status: true,
        statusMessage: true,
        projectId: true,
        toEmail: true,
        createdAt: true,
      },
      props: {
        isRoot: true,
      },
    });
  }

  private static async recordOnce(
    event: EmailDeliveryEvent,
  ): Promise<EmailEventRecordOutcome> {
    const next: { to: MailStatus; from: ReadonlyArray<MailStatus> } =
      NEXT_STATUS[event.kind];

    let row: EmailLog | null = await EmailEventRecorder.findRow(event);

    for (let tries: number = 1; row; tries++) {
      if (!row.id || !row.status || !next.from.includes(row.status)) {
        return EmailEventRecordOutcome.Unchanged;
      }

      // Only from the status read: what the row says is written with it.
      const isMoved: boolean =
        await EmailLogService.compareAndSetColumnsByIdWithoutHooks({
          id: row.id,
          data: {
            status: next.to,
            statusMessage: EmailEventRecorder.getStatusMessage(
              event,
              row.statusMessage,
            ),
          },
          expectedData: { status: row.status },
        });

      if (isMoved) {
        break;
      }

      // Another event moved it first: from where it left it, if it still may.
      if (tries >= MAX_MOVE_TRIES) {
        return EmailEventRecordOutcome.Unchanged;
      }

      row = await EmailEventRecorder.findRow(event);
    }

    EmailEventRecorder.count(event, row);

    const recipient: string | undefined =
      event.recipient || row?.toEmail?.toString() || undefined;

    if (event.kind === EmailEventKind.HardBounce) {
      await ServerSendingOutcomes.recordNotDelivered(
        ServerSendingChannel.Email,
        EmailEventRecorder.getBounceMessage(event),
        {
          kind: ServerDeliveryFailureKind.Recipient,
          recipient: recipient,
        },
      );
    }

    if (event.kind === EmailEventKind.Delivered) {
      await ServerSendingOutcomes.recordDelivered(ServerSendingChannel.Email, {
        recipient: recipient,
      });
    }

    return EmailEventRecordOutcome.Recorded;
  }

  /*
   * Counted as an email of the server's own settings: only theirs keep the
   * mail service's id (MailService), and only their mail service's events
   * are read. Not as an on-call page: the row does not say whether it was
   * one.
   */
  private static count(event: EmailDeliveryEvent, row: EmailLog | null): void {
    const projectId: string | undefined = row?.projectId?.toString();

    if (event.kind === EmailEventKind.Complaint) {
      NotificationDeliveryMetrics.recordComplaint({
        channel: NotificationDeliveryChannel.Email,
        providerConfig: NotificationProviderConfig.Global,
        isOnCallPage: false,
        projectId: projectId,
      });
      return;
    }

    const sentAt: Date | undefined = row?.createdAt;

    NotificationDeliveryMetrics.recordDelivery({
      channel: NotificationDeliveryChannel.Email,
      // Each named in the call: what the metrics docs list (NotificationDeliveryMetricsDocsFacts).
      provider: {
        [EmailEventProvider.AmazonSes]: NotificationDeliveryProvider.AmazonSES,
        [EmailEventProvider.SendGrid]: NotificationDeliveryProvider.SendGrid,
        [EmailEventProvider.Mailgun]: NotificationDeliveryProvider.Mailgun,
        [EmailEventProvider.Postmark]: NotificationDeliveryProvider.Postmark,
        [EmailEventProvider.Resend]: NotificationDeliveryProvider.Resend,
      }[event.provider],
      providerConfig: NotificationProviderConfig.Global,
      isOnCallPage: false,
      status:
        event.kind === EmailEventKind.Delivered
          ? NotificationDeliveryStatus.Delivered
          : NotificationDeliveryStatus.Undelivered,
      timeToStatusInMs:
        sentAt && event.at
          ? Math.max(0, event.at.getTime() - new Date(sentAt).getTime())
          : undefined,
      reason:
        event.kind === EmailEventKind.HardBounce
          ? EmailEventRecorder.getReason(event)
          : null,
      projectId: projectId,
    });
  }

  // Whether this event is the first of its kind: true without Valkey.
  private static async claim(key: string): Promise<boolean> {
    const client: ClientType | null = EmailEventRecorder.getClient();

    if (!client) {
      return true;
    }

    try {
      const claimed: string | null = await client.set(
        key,
        "1",
        "EX",
        EMAIL_EVENT_SEEN_SECONDS,
        "NX",
      );

      return claimed === "OK";
    } catch (err) {
      logger.warn(
        `Could not check whether a mail service's event was handled before: ${(err as Error)?.message || String(err)}`,
      );
      return true;
    }
  }

  private static async release(key: string): Promise<void> {
    const client: ClientType | null = EmailEventRecorder.getClient();

    if (!client) {
      return;
    }

    try {
      await client.del(key);
    } catch {
      // Remembered as handled until it expires: the event is lost, not counted twice.
    }
  }

  private static getClient(): ClientType | null {
    const client: ClientType | null = Redis.getClient();

    return client && Redis.isConnected() ? client : null;
  }
}
