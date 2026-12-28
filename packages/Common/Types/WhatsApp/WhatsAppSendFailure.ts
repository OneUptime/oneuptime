import { ServerSendingFailureScope } from "../ServerSending/ServerSendingStatus";
import { ServerDeliveryFailureKind } from "../ServerSending/ServerDeliveryHealth";
import { translationKey } from "../Translator";

/*
 * WHOSE A REFUSAL OF META'S WHATSAPP CLOUD API IS (#12941, #12936).
 *
 * Every WhatsApp message goes out through the server's own WhatsApp
 * Business account (Settings > WhatsApp), and every failure of one used to
 * say the server's WhatsApp was failing - one recipient who does not use
 * WhatsApp included - and Admin Health told the admin to check the
 * credentials. Meta's error code says whose it is
 * (https://developers.facebook.com/docs/whatsapp/cloud-api/support/error-codes):
 *
 *   - Recipient  one number's: the message could not be delivered to it
 *                (131026), or the person has not written in 24 hours, so
 *                only a template reaches them (131047);
 *   - Throttled  Meta asking the account to slow down (130429), or to stop
 *                sending to one number so often (131056);
 *   - Server     the account's: an access token Meta does not accept (190),
 *                a locked account (131031), a payment problem (131042), and
 *                every code not listed, so a real outage is never hidden.
 *
 * React-free and server-safe.
 */

const WHATSAPP_RECIPIENT_CODES: ReadonlyArray<string> = ["131026", "131047"];

const WHATSAPP_THROTTLED_CODES: ReadonlyArray<string> = ["130429", "131056"];

/*
 * The account's, listed so a reader sees them named: every code not listed
 * above is the server's anyway.
 */
export const WHATSAPP_SERVER_CODES: ReadonlyArray<string> = [
  // An access token that is not valid, or has expired.
  "190",
  // "Business account locked".
  "131031",
  // "Business eligibility payment issue".
  "131042",
];

/*
 * Meta's codes for a message it took and then could not deliver because of
 * the account (#12936): one says WhatsApp fails, as every message of the
 * account fails - a token Meta does not accept (190), the account locked
 * (131031) or blocked for its policies (368), a payment problem (131042).
 */
const WHATSAPP_DELIVERY_ACCOUNT_CODES: ReadonlyArray<string> = [
  "190",
  "368",
  "131031",
  "131042",
];

/*
 * What a code means, in OneUptime's words: what a recipient's refusal is
 * kept with, and what a message Meta took and could not deliver says. Keys
 * of the Admin Dashboard's locales too: OneUptime Health > Delivery says
 * them beside each code (NotificationDeliveryReason, #12948).
 */
const WHATSAPP_CODE_MEANINGS: Readonly<Record<string, string>> = {
  "190": translationKey("Meta did not accept the WhatsApp access token."),
  "368": translationKey(
    "Meta has blocked the WhatsApp Business account for a while for going against its policies.",
  ),
  "131026": translationKey(
    "Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
  ),
  "131031": translationKey("Meta has locked the WhatsApp Business account."),
  "131042": translationKey(
    "Meta refused the message because of a payment problem with the WhatsApp Business account.",
  ),
  "131047": translationKey(
    "More than 24 hours have passed since this person last wrote, so only a template message reaches them.",
  ),
  "130429": translationKey("Meta asked the account to send fewer messages."),
  "131056": translationKey(
    "Meta asked the account to send this number fewer messages.",
  ),
};

// Meta's code as a webhook carries it: digits only.
const WHATSAPP_CODE_TEXT: RegExp = /^\d{1,7}$/;

// Meta's code as text, from the number its API answers or the text a webhook carries.
export function readWhatsAppCode(value: unknown): string | null {
  if (typeof value === "number" && Number.isInteger(value) && value > 0) {
    return String(value);
  }

  if (typeof value === "string" && WHATSAPP_CODE_TEXT.test(value.trim())) {
    return value.trim();
  }

  return null;
}

export default class WhatsAppSendFailure {
  // Whose a refusal with this code is: a code not listed is the server's.
  public static getScope(code: unknown): ServerSendingFailureScope {
    const read: string | null = readWhatsAppCode(code);

    if (read && WHATSAPP_RECIPIENT_CODES.includes(read)) {
      return ServerSendingFailureScope.Recipient;
    }

    if (read && WHATSAPP_THROTTLED_CODES.includes(read)) {
      return ServerSendingFailureScope.Throttled;
    }

    return ServerSendingFailureScope.Server;
  }

  /*
   * Whose it is that a message Meta took was then not delivered, by the
   * code its status reported (#12936): one number's (131026, 131047); the
   * account's, which one is enough to say (WHATSAPP_DELIVERY_ACCOUNT_CODES);
   * Meta asking the account to slow down, which five within the hour say;
   * or unclear - any other code, or none - which only a pattern across
   * recipients makes the server's.
   */
  public static getDeliveryKind(code: unknown): ServerDeliveryFailureKind {
    const read: string | null = readWhatsAppCode(code);

    if (!read) {
      return ServerDeliveryFailureKind.Unclear;
    }

    if (WHATSAPP_RECIPIENT_CODES.includes(read)) {
      return ServerDeliveryFailureKind.Recipient;
    }

    if (WHATSAPP_DELIVERY_ACCOUNT_CODES.includes(read)) {
      return ServerDeliveryFailureKind.Account;
    }

    if (WHATSAPP_THROTTLED_CODES.includes(read)) {
      return ServerDeliveryFailureKind.Sender;
    }

    return ServerDeliveryFailureKind.Unclear;
  }

  // What a code means in OneUptime's words, or null for one it has none for.
  public static getMeaning(code: unknown): string | null {
    const read: string | null = readWhatsAppCode(code);

    return read ? WHATSAPP_CODE_MEANINGS[read] || null : null;
  }

  /*
   * A refusal in OneUptime's words where it has them - "Meta error 131026:
   * Meta could not deliver ..." - else in Meta's, with its code.
   */
  public static describe(data: {
    code: unknown;
    message?: string | null | undefined;
  }): string {
    const code: string | null = readWhatsAppCode(data.code);
    const meaning: string | null = WhatsAppSendFailure.getMeaning(code);
    const words: string = (data.message || "").trim();

    if (!code) {
      return words || "Meta refused the WhatsApp message.";
    }

    if (meaning) {
      return `Meta error ${code}: ${meaning}`;
    }

    return words ? `${words} (Meta error ${code})` : `Meta error ${code}`;
  }
}
