import { JSONObject } from "Common/Types/JSON";
import HttpMailApi from "./HttpMailApi";

/*
 * THE ID A MAIL SERVICE GAVE AN EMAIL IT TOOK (#12950).
 *
 * Every mail service names an email in its events by an id of its own:
 * Amazon SES's MessageId, SendGrid's X-Message-Id, Postmark's MessageID,
 * Resend's id, and Mailgun the email's Message-ID. Each says it when it
 * takes the email, and the Email Log keeps it (EmailLog.providerMessageId),
 * so an event can find the email it is of (EmailEventRecorder).
 *
 * An SMTP server says it in its answer to the email, when it says one:
 * Amazon SES's "250 Ok <id>", SendGrid's and Postmark's "250 Ok: queued as
 * <id>". Else the email is known by the Message-ID it was sent with, which
 * Mailgun's events name it by.
 */

// The longest id kept: every service's fits many times over.
export const MAX_PROVIDER_MESSAGE_ID_LENGTH: number = 250;

// "250 Ok: queued as 4Bk7d3QxRZ6q", "250 2.0.0 Ok: queued as <id>".
const QUEUED_AS: RegExp = /queued as\s+<?([^\s<>]+)>?/i;

// Amazon SES's "250 Ok 0100018c...-000000".
const SES_OK: RegExp = /^250 Ok ([0-9a-f]{16}-[0-9a-f-]{20,})$/i;

// A space anywhere: no service's id has one.
const WHITESPACE: RegExp = /\s/;

// What one says of itself, as an SMTP send answers it (nodemailer's info).
export interface SmtpSendAnswer {
  response?: unknown;
  messageId?: unknown;
}

export default class MailProviderMessageId {
  /*
   * An id as it is kept: without the angle brackets a Message-ID is
   * written in, and null for anything that cannot be one - empty, too
   * long, or with a space in it.
   */
  public static normalize(value: unknown): string | null {
    if (typeof value !== "string") {
      return null;
    }

    let id: string = value.trim();

    if (id.startsWith("<") && id.endsWith(">")) {
      id = id.slice(1, -1).trim();
    }

    if (
      !id ||
      id.length > MAX_PROVIDER_MESSAGE_ID_LENGTH ||
      WHITESPACE.test(id)
    ) {
      return null;
    }

    return id;
  }

  // The id in a provider's JSON answer, under `field`: Resend's "id", Postmark's "MessageID".
  public static fromJsonAnswer(bodyText: string, field: string): string | null {
    const body: unknown = HttpMailApi.readJson(bodyText);

    if (!body || typeof body !== "object" || Array.isArray(body)) {
      return null;
    }

    return MailProviderMessageId.normalize((body as JSONObject)[field]);
  }

  // The id an SMTP server's answer names the email by, else its Message-ID.
  public static fromSmtpAnswer(answer: SmtpSendAnswer | null): string | null {
    const response: string =
      typeof answer?.response === "string" ? answer.response.trim() : "";

    const queued: RegExpMatchArray | null =
      response.match(QUEUED_AS) || response.match(SES_OK);

    return (
      MailProviderMessageId.normalize(queued?.[1]) ||
      MailProviderMessageId.normalize(answer?.messageId)
    );
  }
}
