import StandardWebhookSignature, {
  StandardWebhookFailure,
  StandardWebhookVerification,
} from "Common/Server/Utils/Webhook/StandardWebhookSignature";
import { JSONObject } from "Common/Types/JSON";
import crypto from "crypto";

/*
 * WHETHER A MAIL SERVICE'S EVENT IS ITS OWN (#12950).
 *
 * The event endpoints take no sign-in: what the mail service signs each
 * event with is what tells it from anyone else's post, and an event
 * that is not signed with what Settings > Emails saved is refused. Each
 * mail service signs its own way:
 *
 *   SendGrid  ECDSA (P-256, SHA-256) over the
 *             X-Twilio-Email-Event-Webhook-Timestamp header followed by the
 *             body as it was sent, checked with the Event Webhook's
 *             verification key (a public key: base64, or PEM);
 *   Mailgun   HMAC-SHA256 of the event's signature.timestamp followed by
 *             its signature.token, keyed with the HTTP webhook signing key,
 *             as hex;
 *   Postmark  basic auth: the username and password put in the webhook's
 *             URL;
 *   Resend    Svix (StandardWebhookSignature), with the endpoint's signing
 *             secret ("whsec_...");
 *   Amazon SES  Amazon SNS's own signature, and a topic of those saved
 *             (AmazonSnsSignature).
 *
 * Never throws: a malformed header or key is an event refused.
 */

export type EmailEventVerification =
  | { verified: true }
  | { verified: false; message: string };

// The SendGrid headers, as Node reads them.
export const SENDGRID_SIGNATURE_HEADER: string =
  "x-twilio-email-event-webhook-signature";
export const SENDGRID_TIMESTAMP_HEADER: string =
  "x-twilio-email-event-webhook-timestamp";

const HEX_DIGEST: RegExp = /^[a-f0-9]{64}$/i;
const BASE64: RegExp = /^[A-Za-z0-9+/]+={0,2}$/;

// The longest signature, key or header read: every real one fits many times over.
const MAX_SIGNED_TEXT_LENGTH: number = 4096;

const refused: (message: string) => EmailEventVerification = (
  message: string,
): EmailEventVerification => {
  return { verified: false, message: message };
};

const isSameSecret: (presented: string, saved: string) => boolean = (
  presented: string,
  saved: string,
): boolean => {
  // Digests of both, so neither their lengths nor their text can be timed.
  const digest: (text: string) => Buffer = (text: string): Buffer => {
    return crypto.createHash("sha256").update(text, "utf8").digest();
  };

  return crypto.timingSafeEqual(
    digest(presented) as Uint8Array,
    digest(saved) as Uint8Array,
  );
};

export default class EmailEventSignatures {
  /*
   * SendGrid's verification key, as its Mail Settings show it (base64 of
   * the key's DER) or as PEM. Null for text that is not a public key.
   */
  public static readSendGridKey(text: string): crypto.KeyObject | null {
    const trimmed: string = text.trim();

    if (!trimmed || trimmed.length > MAX_SIGNED_TEXT_LENGTH) {
      return null;
    }

    try {
      if (trimmed.includes("BEGIN PUBLIC KEY")) {
        return crypto.createPublicKey(trimmed);
      }

      const base64: string = trimmed.replace(/\s+/g, "");

      if (!BASE64.test(base64)) {
        return null;
      }

      return crypto.createPublicKey({
        key: Buffer.from(base64, "base64"),
        format: "der",
        type: "spki",
      });
    } catch {
      return null;
    }
  }

  public static verifySendGrid(data: {
    verificationKey: string;
    signature: string | null;
    timestamp: string | null;
    rawBody: string;
  }): EmailEventVerification {
    if (!data.signature || !data.timestamp) {
      return refused(
        "The event is not signed: SendGrid's signature headers are missing. Turn on Signed Event Webhook Requests in SendGrid's Mail Settings.",
      );
    }

    const key: crypto.KeyObject | null = EmailEventSignatures.readSendGridKey(
      data.verificationKey,
    );

    if (!key) {
      return refused(
        "The SendGrid verification key saved under Settings > Emails is not a public key. Copy it again from SendGrid's Mail Settings.",
      );
    }

    const signature: string = data.signature.trim();

    if (signature.length > MAX_SIGNED_TEXT_LENGTH || !BASE64.test(signature)) {
      return refused("The event's SendGrid signature is not one.");
    }

    try {
      const isValid: boolean = crypto.verify(
        "sha256",
        Buffer.from(`${data.timestamp.trim()}${data.rawBody}`, "utf8"),
        key,
        Buffer.from(signature, "base64"),
      );

      return isValid
        ? { verified: true }
        : refused(
            "The event's signature does not match the SendGrid verification key saved under Settings > Emails.",
          );
    } catch {
      return refused("The event's SendGrid signature could not be checked.");
    }
  }

  /*
   * Mailgun signs every event in its body: { "signature": { "timestamp",
   * "token", "signature" } }.
   */
  public static verifyMailgun(data: {
    signingKey: string;
    body: unknown;
  }): EmailEventVerification {
    const body: JSONObject | null =
      data.body && typeof data.body === "object" && !Array.isArray(data.body)
        ? (data.body as JSONObject)
        : null;
    const signed: unknown = body ? body["signature"] : null;

    if (!signed || typeof signed !== "object" || Array.isArray(signed)) {
      return refused("The event is not signed: it has no Mailgun signature.");
    }

    const timestamp: unknown = (signed as JSONObject)["timestamp"];
    const token: unknown = (signed as JSONObject)["token"];
    const signature: unknown = (signed as JSONObject)["signature"];

    if (
      typeof timestamp !== "string" ||
      typeof token !== "string" ||
      typeof signature !== "string" ||
      timestamp.length + token.length > MAX_SIGNED_TEXT_LENGTH ||
      !HEX_DIGEST.test(signature)
    ) {
      return refused("The event's Mailgun signature is not one.");
    }

    const expected: string = crypto
      .createHmac("sha256", data.signingKey.trim())
      .update(`${timestamp}${token}`)
      .digest("hex");

    // Both are 32 bytes, decoded from 64 checked hex characters.
    return crypto.timingSafeEqual(
      Buffer.from(expected, "hex") as Uint8Array,
      Buffer.from(signature, "hex") as Uint8Array,
    )
      ? { verified: true }
      : refused(
          "The event's signature does not match the Mailgun signing key saved under Settings > Emails.",
        );
  }

  // Postmark's basic auth: "Authorization: Basic base64(username:password)".
  public static verifyPostmark(data: {
    username: string;
    password: string;
    authorization: string | null;
  }): EmailEventVerification {
    const header: string = (data.authorization || "").trim();
    const match: RegExpMatchArray | null = header.match(/^Basic\s+(\S+)$/i);

    if (!match?.[1] || header.length > MAX_SIGNED_TEXT_LENGTH) {
      return refused(
        "The event has no basic auth. Put the username and password saved under Settings > Emails in the webhook's URL in Postmark.",
      );
    }

    const decoded: string = Buffer.from(match[1], "base64").toString("utf8");
    const colonAt: number = decoded.indexOf(":");

    if (colonAt < 0) {
      return refused("The event's basic auth is not a username and password.");
    }

    // Both compared, whatever the first says.
    const isUsername: boolean = isSameSecret(
      decoded.slice(0, colonAt),
      data.username,
    );
    const isPassword: boolean = isSameSecret(
      decoded.slice(colonAt + 1),
      data.password,
    );

    return isUsername && isPassword
      ? { verified: true }
      : refused(
          "The event's basic auth does not match the Postmark username and password saved under Settings > Emails.",
        );
  }

  public static verifyResend(data: {
    signingSecret: string;
    headers: Record<string, string | Array<string> | undefined>;
    rawBody: string;
    now?: Date | undefined;
  }): EmailEventVerification {
    const verification: StandardWebhookVerification =
      StandardWebhookSignature.verify({
        secret: data.signingSecret,
        headers: StandardWebhookSignature.readHeaders(data.headers),
        body: data.rawBody,
        now: data.now,
      });

    if (verification.verified) {
      return { verified: true };
    }

    switch (verification.failure) {
      case StandardWebhookFailure.SignatureMismatch:
        return refused(
          "The event's signature does not match the Resend signing secret saved under Settings > Emails.",
        );
      case StandardWebhookFailure.InvalidSecret:
        return refused(
          'The Resend signing secret saved under Settings > Emails is not one: it starts with "whsec_". Copy it again from the webhook in Resend.',
        );
      default:
        return refused(verification.message);
    }
  }
}
