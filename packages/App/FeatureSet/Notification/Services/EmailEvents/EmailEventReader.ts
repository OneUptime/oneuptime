import MailProviderMessageId from "../MailProviders/MailProviderMessageId";
import {
  EmailEventKind,
  EmailEventProvider,
} from "Common/Types/Email/EmailEvents";
import { JSONObject } from "Common/Types/JSON";

/*
 * A MAIL SERVICE'S EVENTS, READ (#12950).
 *
 * Each mail service writes its events its own way. These read what an
 * event says of an email - delivered, bounced for good, marked as spam -
 * and leave out everything else it reports: a bounce it will try again
 * (a full inbox for now, greylisting), an email opened or clicked, one it
 * dropped before sending. Only the body's shape is read here; its
 * signature is checked before (EmailEventSignatures).
 *
 * An event names its email by the mail service's own id (MailProviderMessageId)
 * and, where it says it, the Message-ID it was sent with.
 */

export interface EmailDeliveryEvent {
  provider: EmailEventProvider;
  kind: EmailEventKind;
  // Every id the event names its email by.
  messageIds: Array<string>;
  // Who it was for, as the event says; null when it does not.
  recipient: string | null;
  // What the recipient's mail server answered, in the mail service's words.
  detail: string | null;
  // The SMTP status of that answer: "5.1.1", else "550"; null when it names none.
  code: string | null;
  // When it happened, as the event says.
  at: Date | null;
}

// The most events one request is read for: SendGrid posts them in batches.
export const MAX_EMAIL_EVENTS_PER_REQUEST: number = 1000;

// The longest detail read: an Email Log row keeps less, cut to its column (EmailEventRecorder).
const MAX_DETAIL_LENGTH: number = 1000;

// The longest address read: an address is at most 320 characters.
const MAX_RECIPIENT_LENGTH: number = 320;

// "5.1.1", "5.7.1": an enhanced status code (RFC 3463).
const ENHANCED_CODE: RegExp = /(?:^|[^\d.])([245]\.\d{1,3}\.\d{1,3})(?![\d.])/;

// "550": a reply code (RFC 5321).
const REPLY_CODE: RegExp = /(?:^|\D)([245]\d{2})(?!\d)/;

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown, maxLength?: number) => string | null = (
  value: unknown,
  maxLength: number = MAX_DETAIL_LENGTH,
): string | null => {
  if (typeof value === "number" && Number.isFinite(value)) {
    return String(value);
  }

  if (typeof value !== "string") {
    return null;
  }

  const text: string = value.trim();

  return text ? text.slice(0, maxLength) : null;
};

const readRecipient: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  const first: unknown = Array.isArray(value) ? value[0] : value;
  const text: string | null = readText(first, MAX_RECIPIENT_LENGTH + 1);

  return text && text.length <= MAX_RECIPIENT_LENGTH ? text : null;
};

// An ISO time, or seconds since the epoch, as SendGrid and Mailgun write it.
const readDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  let date: Date | null = null;

  if (typeof value === "number" && Number.isFinite(value)) {
    date = new Date(value * 1000);
  } else if (typeof value === "string" && value.trim()) {
    date = new Date(value.trim());
  }

  return date && !Number.isNaN(date.getTime()) ? date : null;
};

const toMessageIds: (values: Array<unknown>) => Array<string> = (
  values: Array<unknown>,
): Array<string> => {
  const ids: Array<string> = [];

  for (const value of values) {
    const id: string | null = MailProviderMessageId.normalize(value);

    if (id && !ids.includes(id)) {
      ids.push(id);
    }
  }

  return ids;
};

const toEvent: (data: {
  provider: EmailEventProvider;
  kind: EmailEventKind;
  messageIds: Array<unknown>;
  recipient: unknown;
  detail: unknown;
  code?: unknown;
  at: unknown;
}) => EmailDeliveryEvent | null = (data: {
  provider: EmailEventProvider;
  kind: EmailEventKind;
  messageIds: Array<unknown>;
  recipient: unknown;
  detail: unknown;
  code?: unknown;
  at: unknown;
}): EmailDeliveryEvent | null => {
  const messageIds: Array<string> = toMessageIds(data.messageIds);
  const recipient: string | null = readRecipient(data.recipient);

  // An event that names neither its email nor whom it was for says nothing usable.
  if (messageIds.length === 0 && !recipient) {
    return null;
  }

  const detail: string | null =
    data.kind === EmailEventKind.Delivered ? null : readText(data.detail);

  return {
    provider: data.provider,
    kind: data.kind,
    messageIds: messageIds,
    recipient: recipient,
    detail: detail,
    code:
      data.kind === EmailEventKind.Delivered
        ? null
        : EmailEventReader.readCode(data.code, detail),
    at: readDate(data.at),
  };
};

export default class EmailEventReader {
  /*
   * The SMTP status an answer names: its enhanced status code where it has
   * one that says something ("5.1.1"), else its reply code ("550"), else
   * an enhanced code that says only that it failed ("5.0.0"); null when it
   * names none.
   */
  public static readCode(...texts: Array<unknown>): string | null {
    const find: (pattern: RegExp) => Array<string> = (
      pattern: RegExp,
    ): Array<string> => {
      const found: Array<string> = [];

      for (const text of texts) {
        const value: string | null = readText(text);
        const match: RegExpMatchArray | null = value
          ? value.match(pattern)
          : null;

        if (match?.[1]) {
          found.push(match[1]);
        }
      }

      return found;
    };

    const enhanced: Array<string> = find(ENHANCED_CODE);
    const specific: string | undefined = enhanced.find(
      (code: string): boolean => {
        return !code.endsWith(".0.0");
      },
    );

    return specific || find(REPLY_CODE)[0] || enhanced[0] || null;
  }

  /*
   * SendGrid's Event Webhook: a JSON array of events.
   *
   *   [{ "event": "bounce", "type": "bounce", "email": "...",
   *      "status": "5.1.1", "reason": "550 5.1.1 ...", "timestamp": 1733300000,
   *      "sg_message_id": "<X-Message-Id>.filter...", "smtp-id": "<...>" }]
   *
   * A bounce of type "blocked" is one SendGrid may try again; "dropped"
   * was never sent.
   */
  public static readSendGrid(body: unknown): Array<EmailDeliveryEvent> {
    if (!Array.isArray(body)) {
      return [];
    }

    const events: Array<EmailDeliveryEvent> = [];

    for (const item of body.slice(0, MAX_EMAIL_EVENTS_PER_REQUEST)) {
      if (!isObject(item)) {
        continue;
      }

      const type: unknown = item["event"];
      let kind: EmailEventKind | null = null;

      if (type === "delivered") {
        kind = EmailEventKind.Delivered;
      } else if (type === "bounce" && item["type"] !== "blocked") {
        kind = EmailEventKind.HardBounce;
      } else if (type === "spamreport") {
        kind = EmailEventKind.Complaint;
      }

      if (!kind) {
        continue;
      }

      const sgMessageId: string | null = readText(item["sg_message_id"]);

      const event: EmailDeliveryEvent | null = toEvent({
        provider: EmailEventProvider.SendGrid,
        kind: kind,
        // The X-Message-Id SendGrid answered the send with comes first.
        messageIds: [sgMessageId?.split(".")[0], item["smtp-id"]],
        recipient: item["email"],
        detail: item["reason"],
        code: item["status"],
        at: item["timestamp"],
      });

      if (event) {
        events.push(event);
      }
    }

    return events;
  }

  /*
   * One of Mailgun's webhooks: { "signature": {...}, "event-data": {...} }.
   * A "failed" event of "permanent" severity bounced for good; a
   * "temporary" one Mailgun tries again.
   */
  public static readMailgun(body: unknown): Array<EmailDeliveryEvent> {
    const data: unknown = isObject(body) ? body["event-data"] : null;

    if (!isObject(data)) {
      return [];
    }

    const type: unknown = data["event"];
    let kind: EmailEventKind | null = null;

    if (type === "delivered") {
      kind = EmailEventKind.Delivered;
    } else if (type === "failed" && data["severity"] === "permanent") {
      kind = EmailEventKind.HardBounce;
    } else if (type === "complained") {
      kind = EmailEventKind.Complaint;
    }

    if (!kind) {
      return [];
    }

    const message: unknown = data["message"];
    const headers: unknown = isObject(message) ? message["headers"] : null;
    const status: unknown = data["delivery-status"];
    const statusOf: JSONObject = isObject(status) ? status : {};

    const event: EmailDeliveryEvent | null = toEvent({
      provider: EmailEventProvider.Mailgun,
      kind: kind,
      messageIds: [isObject(headers) ? headers["message-id"] : null],
      recipient: data["recipient"],
      detail:
        readText(statusOf["description"]) ||
        readText(statusOf["message"]) ||
        data["reason"],
      code: readText(statusOf["enhanced-code"]) || statusOf["code"],
      at: data["timestamp"],
    });

    return event ? [event] : [];
  }

  /*
   * One of Postmark's webhooks, by its RecordType: "Delivery", "Bounce" or
   * "SpamComplaint". Of its bounce types, a hard bounce and an address that
   * cannot be one bounced for good; the rest (a soft bounce, an
   * auto-responder, a challenge) are not the mailbox refusing the email.
   */
  public static readPostmark(body: unknown): Array<EmailDeliveryEvent> {
    if (!isObject(body)) {
      return [];
    }

    const recordType: unknown = body["RecordType"];
    let kind: EmailEventKind | null = null;

    if (recordType === "Delivery") {
      kind = EmailEventKind.Delivered;
    } else if (
      recordType === "Bounce" &&
      (body["Type"] === "HardBounce" || body["Type"] === "BadEmailAddress")
    ) {
      kind = EmailEventKind.HardBounce;
    } else if (recordType === "SpamComplaint") {
      kind = EmailEventKind.Complaint;
    }

    if (!kind) {
      return [];
    }

    const event: EmailDeliveryEvent | null = toEvent({
      provider: EmailEventProvider.Postmark,
      kind: kind,
      messageIds: [body["MessageID"]],
      recipient: body["Email"] || body["Recipient"],
      detail: readText(body["Details"]) || body["Description"],
      at: body["BouncedAt"] || body["DeliveredAt"],
    });

    return event ? [event] : [];
  }

  /*
   * One of Resend's webhooks: { "type": "email.bounced", "created_at",
   * "data": { "email_id", "to": [...], "bounce": { "type", "message" } } }.
   * A bounce Resend calls Transient is one it may yet deliver.
   */
  public static readResend(body: unknown): Array<EmailDeliveryEvent> {
    if (!isObject(body) || !isObject(body["data"])) {
      return [];
    }

    const data: JSONObject = body["data"] as JSONObject;
    const bounce: JSONObject = isObject(data["bounce"])
      ? (data["bounce"] as JSONObject)
      : {};
    const type: unknown = body["type"];
    let kind: EmailEventKind | null = null;

    if (type === "email.delivered") {
      kind = EmailEventKind.Delivered;
    } else if (type === "email.bounced" && bounce["type"] !== "Transient") {
      kind = EmailEventKind.HardBounce;
    } else if (type === "email.complained") {
      kind = EmailEventKind.Complaint;
    }

    if (!kind) {
      return [];
    }

    const event: EmailDeliveryEvent | null = toEvent({
      provider: EmailEventProvider.Resend,
      kind: kind,
      messageIds: [data["email_id"]],
      recipient: data["to"],
      detail: bounce["message"],
      at: body["created_at"],
    });

    return event ? [event] : [];
  }

  /*
   * An Amazon SES notification, as the SNS message holds it: a feedback
   * notification of the identity ("notificationType") or an event of a
   * configuration set ("eventType"). A bounce of bounceType "Permanent"
   * bounced for good; "Transient" ones SES tries again.
   */
  public static readAmazonSes(message: unknown): Array<EmailDeliveryEvent> {
    if (!isObject(message)) {
      return [];
    }

    const type: unknown = message["notificationType"] || message["eventType"];
    const mail: JSONObject = isObject(message["mail"])
      ? (message["mail"] as JSONObject)
      : {};
    const commonHeaders: JSONObject = isObject(mail["commonHeaders"])
      ? (mail["commonHeaders"] as JSONObject)
      : {};
    const messageIds: Array<unknown> = [
      mail["messageId"],
      commonHeaders["messageId"],
    ];

    if (type === "Delivery") {
      const delivery: JSONObject = isObject(message["delivery"])
        ? (message["delivery"] as JSONObject)
        : {};

      const event: EmailDeliveryEvent | null = toEvent({
        provider: EmailEventProvider.AmazonSes,
        kind: EmailEventKind.Delivered,
        messageIds: messageIds,
        recipient: delivery["recipients"] || mail["destination"],
        detail: null,
        at: delivery["timestamp"] || mail["timestamp"],
      });

      return event ? [event] : [];
    }

    if (type === "Bounce") {
      const bounce: JSONObject = isObject(message["bounce"])
        ? (message["bounce"] as JSONObject)
        : {};

      if (bounce["bounceType"] !== "Permanent") {
        return [];
      }

      const recipients: unknown = bounce["bouncedRecipients"];
      const first: JSONObject =
        Array.isArray(recipients) && isObject(recipients[0])
          ? (recipients[0] as JSONObject)
          : {};

      const event: EmailDeliveryEvent | null = toEvent({
        provider: EmailEventProvider.AmazonSes,
        kind: EmailEventKind.HardBounce,
        messageIds: messageIds,
        recipient: first["emailAddress"] || mail["destination"],
        detail: readText(first["diagnosticCode"]) || bounce["bounceSubType"],
        code: first["status"],
        at: bounce["timestamp"] || mail["timestamp"],
      });

      return event ? [event] : [];
    }

    if (type === "Complaint") {
      const complaint: JSONObject = isObject(message["complaint"])
        ? (message["complaint"] as JSONObject)
        : {};
      const recipients: unknown = complaint["complainedRecipients"];
      const first: JSONObject =
        Array.isArray(recipients) && isObject(recipients[0])
          ? (recipients[0] as JSONObject)
          : {};

      const event: EmailDeliveryEvent | null = toEvent({
        provider: EmailEventProvider.AmazonSes,
        kind: EmailEventKind.Complaint,
        messageIds: messageIds,
        recipient: first["emailAddress"] || mail["destination"],
        detail: complaint["complaintFeedbackType"],
        at: complaint["timestamp"] || mail["timestamp"],
      });

      return event ? [event] : [];
    }

    return [];
  }
}
