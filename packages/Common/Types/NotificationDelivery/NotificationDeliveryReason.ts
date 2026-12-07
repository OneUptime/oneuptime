import {
  getTwilioErrorCodeMeaning,
  getTwilioErrorCodeUrl,
  isTwilioErrorCode,
} from "../CallAndSMS/TwilioErrorCode";
import Exception from "../Exception/Exception";
import NotificationDeliveryLedgerUtil from "./NotificationDeliveryLedger";
import { translationKey } from "../Translator";
import WhatsAppSendFailure, {
  readWhatsAppCode,
} from "../WhatsApp/WhatsAppSendFailure";

/*
 * WHY A NOTIFICATION FAILED, AS ONE CODE OF A BOUNDED SET (#12948).
 *
 * OneUptime Health > Delivery counts the messages every project sent by
 * why each one failed: Twilio's error code, the mail server's SMTP reply
 * code, the HTTP status a provider answered, Slack's, Expo's, Meta's or
 * Telegram's error, a network error's own code. Each is kept as
 * "<source>:<code>" - "twilio:20003", "smtp:535", "http:401" - in the
 * counts Valkey keeps (NotificationDeliveryLedger), so it is held to a
 * bounded set here: a source this file names, and a code as that source
 * writes one. Never a provider's words, which name the numbers and the
 * addresses they refused: no "@", no space, and never eight digits in a
 * row, which may be a phone number.
 *
 * What a code means, and the provider's page that explains it, are said
 * here too: the Delivery page's words, keys of the Admin Dashboard's
 * locales. A code with no words of OneUptime's is shown with its
 * provider's page alone. React-free and server-safe.
 */

// Who a code is from.
export enum NotificationDeliveryReasonSource {
  Twilio = "twilio",
  // Meta's WhatsApp Cloud API.
  Meta = "meta",
  // Telegram's Bot API, by the HTTP status it answered.
  Telegram = "telegram",
  // Expo's push service: a ticket's or a receipt's error.
  Expo = "expo",
  // A mail server's reply code.
  Smtp = "smtp",
  // The HTTP status any other provider answered.
  Http = "http",
  Slack = "slack",
  // The network's own code: the provider was never reached.
  Network = "net",
}

// What the Delivery page says of one code.
export interface NotificationDeliveryReasonInfo {
  // As it is kept: "twilio:20003".
  code: string;
  // A name and a code, drawn as written in every language: "Twilio 20003".
  label: string;
  // What it means, in one line: a key of the Admin Dashboard's locales.
  meaning: string | null;
  // The provider's page that explains it.
  url: string | null;
}

// The longest code kept, after its source.
const MAX_CODE_LENGTH: number = 48;

// What any code may hold: no "@", no space, no "|" the counts are split on.
const CODE_TEXT: RegExp = /^[A-Za-z0-9_.-]+$/;

// Eight digits in a row may be a phone number: never kept.
const LONG_DIGIT_RUN: RegExp = /\d{8,}/;

const HTTP_STATUS_TEXT: RegExp = /^[1-5]\d{2}$/;

const SMTP_REPLY_TEXT: RegExp = /^[2-5]\d{2}$/;

// "DeviceNotRegistered", as Expo writes its errors.
const EXPO_CODE_TEXT: RegExp = /^[A-Za-z]+$/;

// "channel_not_found", as Slack writes its errors.
const SLACK_CODE_TEXT: RegExp = /^[a-z0-9_]+$/;

// "ECONNREFUSED", "CERT_HAS_EXPIRED", "ERR_TLS_CERT_ALTNAME_INVALID".
const NETWORK_CODE_TEXT: RegExp = /^[A-Z][A-Z0-9_]+$/;

// How deep an error's causes are read: Node's fetch wraps the network's error.
const MAX_CAUSE_DEPTH: number = 3;

/*
 * A mail server's reply codes, in OneUptime's words: what the server said,
 * never why it might have. The troubleshooting part of the SMTP guide says
 * what to check.
 */
const SMTP_MEANINGS: Readonly<Record<string, string>> = {
  "421": translationKey(
    "The mail server is not taking mail right now and asked to be tried later.",
  ),
  "450": translationKey(
    "The mail server could not deliver to the mailbox for now, for example while it greylists the sender.",
  ),
  "451": translationKey(
    "The mail server failed while it took the email and asked to be tried later.",
  ),
  "452": translationKey(
    "The mail server has too little room, or was handed too many recipients, to take the email now.",
  ),
  "454": translationKey(
    "The mail server could not start TLS or check the sign-in for now.",
  ),
  "530": translationKey(
    "The mail server takes mail only after a sign-in, or only over TLS.",
  ),
  "534": translationKey(
    "The mail server refused the way OneUptime signs in: it asks for a stronger one, such as an app password or OAuth.",
  ),
  "535": translationKey(
    "The mail server did not accept the username or the password.",
  ),
  "550": translationKey(
    "The mail server refused the email: the mailbox does not exist, or the sender may not send from that address.",
  ),
  "552": translationKey(
    "The mail server refused the email for its size, or because the mailbox is full.",
  ),
  "553": translationKey(
    "The mail server refused an address of the email, most often the sender's.",
  ),
  "554": translationKey(
    "The mail server refused the email, most often as spam or for the sending server's reputation.",
  ),
};

// The HTTP statuses a provider answers most, in OneUptime's words.
const HTTP_MEANINGS: Readonly<Record<string, string>> = {
  "400": translationKey("The provider could not read what OneUptime sent."),
  "401": translationKey(
    "The provider did not accept the credentials: an API key, a token or a password.",
  ),
  "403": translationKey(
    "The provider refused it: the credentials may not do this, or the account is restricted.",
  ),
  "404": translationKey(
    "The address the message was sent to does not exist at the provider.",
  ),
  "408": translationKey("The provider took too long to read the request."),
  "413": translationKey("The message was too large for the provider."),
  "429": translationKey("The provider asked OneUptime to send fewer messages."),
  "500": translationKey("The provider failed on its side."),
  "502": translationKey("A gateway on the way to the provider failed."),
  "503": translationKey("The provider is not available right now."),
  "504": translationKey(
    "A gateway on the way to the provider got no answer in time.",
  ),
};

// The network's codes: the provider was never reached.
const NETWORK_MEANINGS: Readonly<Record<string, string>> = {
  ECONNREFUSED: translationKey(
    "Nothing answered at the provider's host and port: check the host, the port and any firewall between them.",
  ),
  ECONNRESET: translationKey(
    "The connection to the provider was closed halfway.",
  ),
  ETIMEDOUT: translationKey("The provider did not answer in time."),
  ENOTFOUND: translationKey("The provider's host name is not in DNS."),
  EAI_AGAIN: translationKey(
    "DNS did not answer for the provider's host name in time.",
  ),
  CERT_HAS_EXPIRED: translationKey(
    "The provider's TLS certificate has expired.",
  ),
  DEPTH_ZERO_SELF_SIGNED_CERT: translationKey(
    "The provider's TLS certificate is self-signed, so it is not trusted.",
  ),
  SELF_SIGNED_CERT_IN_CHAIN: translationKey(
    "The provider's TLS certificate is self-signed, so it is not trusted.",
  ),
  UNABLE_TO_VERIFY_LEAF_SIGNATURE: translationKey(
    "The provider's TLS certificate could not be verified.",
  ),
  ERR_TLS_CERT_ALTNAME_INVALID: translationKey(
    "The provider's TLS certificate is for another host name.",
  ),
};

// Slack's errors a message is refused with most.
const SLACK_NOT_CONNECTED_MEANING: string = translationKey(
  "The project's connection to Slack no longer works, so it has to be connected again.",
);

const SLACK_MEANINGS: Readonly<Record<string, string>> = {
  channel_not_found: translationKey(
    "The Slack channel was not found, or OneUptime's bot cannot see it.",
  ),
  not_in_channel: translationKey(
    "OneUptime's bot is not in the Slack channel.",
  ),
  is_archived: translationKey("The Slack channel is archived."),
  invalid_auth: SLACK_NOT_CONNECTED_MEANING,
  not_authed: SLACK_NOT_CONNECTED_MEANING,
  token_revoked: SLACK_NOT_CONNECTED_MEANING,
  token_expired: SLACK_NOT_CONNECTED_MEANING,
  account_inactive: SLACK_NOT_CONNECTED_MEANING,
  missing_scope: translationKey(
    "OneUptime's Slack app is missing a permission this message needs.",
  ),
  ratelimited: translationKey("Slack asked OneUptime to slow down."),
  user_not_found: translationKey("The person was not found in Slack."),
};

// Expo's errors for a push it could not send, or that never arrived.
const EXPO_MEANINGS: Readonly<Record<string, string>> = {
  DeviceNotRegistered: translationKey(
    "The app is gone from the phone, or signed out, so the push cannot reach it.",
  ),
  MessageTooBig: translationKey("The push was too large."),
  MessageRateExceeded: translationKey(
    "Too many pushes went to the phone at once.",
  ),
  InvalidCredentials: translationKey(
    "Apple or Google did not accept the app's push credentials.",
  ),
  MismatchSenderId: translationKey(
    "The push credentials belong to another app.",
  ),
};

// What Telegram's Bot API answered, by its HTTP status.
const TELEGRAM_MEANINGS: Readonly<Record<string, string>> = {
  "400": translationKey(
    "Telegram could not send to the chat, for example because it was not found.",
  ),
  "401": translationKey("Telegram did not accept the bot token."),
  "403": translationKey(
    "The person blocked the bot, or never started a chat with it.",
  ),
  "429": translationKey("Telegram asked the bot to send fewer messages."),
};

// Each provider's page of its errors, where it has one a code links to.
const SMTP_GUIDE_URL: string = "/docs/emails/smtp#troubleshooting";

const META_ERRORS_URL: string =
  "https://developers.facebook.com/docs/whatsapp/cloud-api/support/error-codes";

const TELEGRAM_ERRORS_URL: string =
  "https://core.telegram.org/bots/api#making-requests";

const EXPO_ERRORS_URL: string =
  "https://docs.expo.dev/push-notifications/sending-notifications/#individual-errors";

const SLACK_ERRORS_URL: string =
  "https://api.slack.com/methods/chat.postMessage#errors";

const HTTP_STATUS_URL: string =
  "https://developer.mozilla.org/docs/Web/HTTP/Status/";

const NETWORK_ERRORS_URL: string =
  "https://nodejs.org/api/errors.html#common-system-errors";

// A code as text: a whole number, or the trimmed text it was given as.
function readCodeText(code: unknown): string {
  if (typeof code === "number") {
    return Number.isInteger(code) && code >= 0 ? String(code) : "";
  }

  return typeof code === "string" ? code.trim() : "";
}

// An HTTP status, read from a number or from digits.
function readHttpStatus(value: unknown): number | null {
  const text: string = readCodeText(value);

  return HTTP_STATUS_TEXT.test(text) ? Number(text) : null;
}

// Whether a RestException's moreInfo is Twilio's page for its code.
function isTwilioMoreInfo(value: unknown): boolean {
  return typeof value === "string" && value.includes("twilio.com");
}

export default class NotificationDeliveryReason {
  /*
   * A code as it is kept - "<source>:<code>" - or null for a code that is
   * not one this source writes, or that may hold a person's details.
   */
  public static of(
    source: NotificationDeliveryReasonSource,
    code: unknown,
  ): string | null {
    const text: string = readCodeText(code);

    if (
      !text ||
      text.length > MAX_CODE_LENGTH ||
      !CODE_TEXT.test(text) ||
      LONG_DIGIT_RUN.test(text)
    ) {
      return null;
    }

    if (!NotificationDeliveryReason.isCodeOf(source, text)) {
      return null;
    }

    return `${source}:${text}`;
  }

  // A kept code's source and code, or null for what is not one.
  public static parse(
    reason: string | null | undefined,
  ): { source: NotificationDeliveryReasonSource; code: string } | null {
    const text: string = (reason || "").trim();
    const separator: number = text.indexOf(":");

    if (separator <= 0) {
      return null;
    }

    const source: string = text.substring(0, separator);
    const code: string = text.substring(separator + 1);

    if (
      !Object.values(NotificationDeliveryReasonSource).includes(
        source as NotificationDeliveryReasonSource,
      )
    ) {
      return null;
    }

    const kept: string | null = NotificationDeliveryReason.of(
      source as NotificationDeliveryReasonSource,
      code,
    );

    return kept === text
      ? { source: source as NotificationDeliveryReasonSource, code: code }
      : null;
  }

  // Whether a reason as read back from Valkey is one this file would keep.
  public static isKept(reason: string): boolean {
    return reason === "" || NotificationDeliveryReason.parse(reason) !== null;
  }

  /*
   * Why a send failed, read from what it threw: Slack's code on its
   * refusal, Expo's on a ticket it refused, a mail server's reply code,
   * Twilio's code on its
   * RestException, the HTTP status a provider answered, the network's own
   * code - or null when it says none. `source` names the provider when the
   * caller knows it: Twilio's RestException, or Telegram's HTTP status. Our
   * own Exceptions carry a code of their own kind (ExceptionCode), never
   * read as a provider's.
   */
  public static fromError(
    error: unknown,
    source?: NotificationDeliveryReasonSource | undefined,
  ): string | null {
    return NotificationDeliveryReason.readError(error, source, 0);
  }

  // What the Delivery page says of a kept code.
  public static describe(reason: string): NotificationDeliveryReasonInfo {
    const parsed: {
      source: NotificationDeliveryReasonSource;
      code: string;
    } | null = NotificationDeliveryReason.parse(reason);

    if (!parsed) {
      return { code: reason, label: reason, meaning: null, url: null };
    }

    return {
      code: reason,
      // "Twilio 20003", as the page and the findings name it.
      label: NotificationDeliveryLedgerUtil.getReasonLabel(reason),
      meaning: NotificationDeliveryReason.getMeaning(
        parsed.source,
        parsed.code,
      ),
      url: NotificationDeliveryReason.getUrl(parsed.source, parsed.code),
    };
  }

  private static isCodeOf(
    source: NotificationDeliveryReasonSource,
    text: string,
  ): boolean {
    switch (source) {
      case NotificationDeliveryReasonSource.Twilio:
        return isTwilioErrorCode(text);
      case NotificationDeliveryReasonSource.Meta:
        return readWhatsAppCode(text) === text;
      case NotificationDeliveryReasonSource.Telegram:
      case NotificationDeliveryReasonSource.Http:
        return HTTP_STATUS_TEXT.test(text);
      case NotificationDeliveryReasonSource.Smtp:
        return SMTP_REPLY_TEXT.test(text);
      case NotificationDeliveryReasonSource.Expo:
        return EXPO_CODE_TEXT.test(text);
      case NotificationDeliveryReasonSource.Slack:
        return SLACK_CODE_TEXT.test(text);
      case NotificationDeliveryReasonSource.Network:
        return NETWORK_CODE_TEXT.test(text);
      default:
        return false;
    }
  }

  private static getMeaning(
    source: NotificationDeliveryReasonSource,
    code: string,
  ): string | null {
    switch (source) {
      case NotificationDeliveryReasonSource.Twilio:
        return getTwilioErrorCodeMeaning(code);
      case NotificationDeliveryReasonSource.Meta:
        return WhatsAppSendFailure.getMeaning(code);
      case NotificationDeliveryReasonSource.Telegram:
        return TELEGRAM_MEANINGS[code] || null;
      case NotificationDeliveryReasonSource.Expo:
        return EXPO_MEANINGS[code] || null;
      case NotificationDeliveryReasonSource.Smtp:
        return SMTP_MEANINGS[code] || null;
      case NotificationDeliveryReasonSource.Http:
        return HTTP_MEANINGS[code] || null;
      case NotificationDeliveryReasonSource.Slack:
        return SLACK_MEANINGS[code] || null;
      case NotificationDeliveryReasonSource.Network:
        return NETWORK_MEANINGS[code] || null;
      default:
        return null;
    }
  }

  private static getUrl(
    source: NotificationDeliveryReasonSource,
    code: string,
  ): string | null {
    switch (source) {
      case NotificationDeliveryReasonSource.Twilio:
        return getTwilioErrorCodeUrl(code);
      case NotificationDeliveryReasonSource.Meta:
        return META_ERRORS_URL;
      case NotificationDeliveryReasonSource.Telegram:
        return TELEGRAM_ERRORS_URL;
      case NotificationDeliveryReasonSource.Expo:
        return EXPO_ERRORS_URL;
      case NotificationDeliveryReasonSource.Smtp:
        return SMTP_GUIDE_URL;
      case NotificationDeliveryReasonSource.Http:
        return `${HTTP_STATUS_URL}${code}`;
      case NotificationDeliveryReasonSource.Slack:
        return SLACK_ERRORS_URL;
      case NotificationDeliveryReasonSource.Network:
        return NETWORK_ERRORS_URL;
      default:
        return null;
    }
  }

  private static readError(
    error: unknown,
    source: NotificationDeliveryReasonSource | undefined,
    depth: number,
  ): string | null {
    if (!error || typeof error !== "object" || depth > MAX_CAUSE_DEPTH) {
      return null;
    }

    const fields: Record<string, unknown> = error as Record<string, unknown>;
    const isOwnException: boolean = error instanceof Exception;

    // Slack's own code, on the refusal it is thrown as (SlackRefusalException).
    const slack: string | null = NotificationDeliveryReason.of(
      NotificationDeliveryReasonSource.Slack,
      fields["slackCode"],
    );

    if (slack) {
      return slack;
    }

    // Expo's code for a ticket it refused (PushSendFailure's expoCode).
    const expo: string | null = NotificationDeliveryReason.of(
      NotificationDeliveryReasonSource.Expo,
      fields["expoCode"],
    );

    if (expo) {
      return expo;
    }

    // A mail server's reply code (nodemailer's responseCode).
    const smtp: string | null = NotificationDeliveryReason.of(
      NotificationDeliveryReasonSource.Smtp,
      typeof fields["responseCode"] === "number" ? fields["responseCode"] : "",
    );

    if (smtp) {
      return smtp;
    }

    /*
     * Twilio's RestException: an Error with Twilio's code, and its HTTP
     * status and the page for its code - or any error the caller knows
     * Twilio threw.
     */
    if (
      !isOwnException &&
      (source === NotificationDeliveryReasonSource.Twilio ||
        (typeof fields["status"] === "number" &&
          isTwilioMoreInfo(fields["moreInfo"])))
    ) {
      const twilio: string | null = NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Twilio,
        fields["code"],
      );

      if (twilio) {
        return twilio;
      }
    }

    // The HTTP status a provider answered: ours carry it as statusCode.
    const response: unknown = fields["response"];
    const status: number | null =
      readHttpStatus(fields["statusCode"]) ??
      (isOwnException ? null : readHttpStatus(fields["status"])) ??
      (response && typeof response === "object"
        ? readHttpStatus((response as Record<string, unknown>)["status"])
        : null);

    if (status !== null) {
      return NotificationDeliveryReason.of(
        source === NotificationDeliveryReasonSource.Telegram
          ? NotificationDeliveryReasonSource.Telegram
          : NotificationDeliveryReasonSource.Http,
        status,
      );
    }

    // The network's own code: ECONNREFUSED, ETIMEDOUT, CERT_HAS_EXPIRED.
    if (!isOwnException) {
      const network: string | null = NotificationDeliveryReason.of(
        NotificationDeliveryReasonSource.Network,
        fields["code"],
      );

      if (network) {
        return network;
      }
    }

    // Node's fetch throws "fetch failed", the network's error its cause.
    return NotificationDeliveryReason.readError(
      fields["cause"],
      source,
      depth + 1,
    );
  }
}
