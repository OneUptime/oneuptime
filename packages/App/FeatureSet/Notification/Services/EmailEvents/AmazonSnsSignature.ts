import { EmailEventVerification } from "./EmailEventSignatures";
import OutboundFetch from "Common/Server/Utils/OutboundFetch";
import logger from "Common/Server/Utils/Logger";
import { JSONObject } from "Common/Types/JSON";
import crypto from "crypto";

/*
 * AN AMAZON SNS MESSAGE, CHECKED (#12950).
 *
 * Amazon SES tells of bounces, complaints and deliveries through an SNS
 * topic, and SNS posts each message to the server signed with a key of
 * AWS's: the message names the certificate (SigningCertURL), and the
 * signature is RSA over the message's fields, each name and value on a
 * line of its own, in the order AWS documents ("Verifying the signatures
 * of Amazon SNS messages"): SHA1 for SignatureVersion 1, SHA256 for 2.
 *
 * AWS signs every topic's messages, so a signature alone says only that
 * the message is SNS's: whose topic it came from is the TopicArn, which
 * must be one Settings > Emails saved. Anyone with an AWS account could
 * otherwise subscribe a topic of their own to this endpoint.
 *
 * The certificate is read only from SNS's own hosts
 * (sns.<region>.amazonaws.com, and .com.cn), over HTTPS, and kept: AWS
 * changes it rarely.
 *
 * A topic's first message to a new subscription asks for it to be
 * confirmed: once it is checked as every message is, the server opens the
 * SubscribeURL it names - SNS's own, on one of those hosts, for the same
 * topic - and the subscription is confirmed with nothing for the admin to
 * copy.
 */

// The fields signed, in order, for each kind of message.
const NOTIFICATION_FIELDS: ReadonlyArray<string> = [
  "Message",
  "MessageId",
  "Subject",
  "Timestamp",
  "TopicArn",
  "Type",
];

const CONFIRMATION_FIELDS: ReadonlyArray<string> = [
  "Message",
  "MessageId",
  "SubscribeURL",
  "Timestamp",
  "Token",
  "TopicArn",
  "Type",
];

export const SNS_NOTIFICATION: string = "Notification";
export const SNS_SUBSCRIPTION_CONFIRMATION: string = "SubscriptionConfirmation";
export const SNS_UNSUBSCRIBE_CONFIRMATION: string = "UnsubscribeConfirmation";

const SNS_HOST: RegExp = /^sns\.[a-z0-9-]+\.amazonaws\.com(?:\.cn)?$/;
const SNS_CERTIFICATE_PATH: RegExp =
  /^\/SimpleNotificationService-[A-Za-z0-9]+\.pem$/;

// How long the certificate may take to read.
const CERTIFICATE_TIMEOUT_MS: number = 10000;

// The most certificates kept: one a region, and AWS seldom changes them.
const MAX_CERTIFICATES_KEPT: number = 20;

// The longest certificate read: one is under 2 KB.
const MAX_CERTIFICATE_LENGTH: number = 16384;

// The longest SubscribeURL opened: SNS's token is a few hundred characters.
const MAX_SUBSCRIBE_URL_LENGTH: number = 4096;

export type SnsCertificateReader = (url: string) => Promise<string>;

export default class AmazonSnsSignature {
  private static certificates: Map<string, string> = new Map();

  /*
   * The text SNS signs for a message: each field's name and value on lines
   * of their own. Null when a field it signs is missing, or the message is
   * of a type it does not sign this way.
   */
  public static getStringToSign(message: JSONObject): string | null {
    const type: unknown = message["Type"];
    let fields: ReadonlyArray<string>;

    if (type === SNS_NOTIFICATION) {
      fields = NOTIFICATION_FIELDS;
    } else if (
      type === SNS_SUBSCRIPTION_CONFIRMATION ||
      type === SNS_UNSUBSCRIBE_CONFIRMATION
    ) {
      fields = CONFIRMATION_FIELDS;
    } else {
      return null;
    }

    let text: string = "";

    for (const field of fields) {
      const value: unknown = message[field];

      // A notification is signed without a Subject when it has none.
      if (value === undefined && field === "Subject") {
        continue;
      }

      if (typeof value !== "string") {
        return null;
      }

      text += `${field}\n${value}\n`;
    }

    return text;
  }

  // Whether a certificate address is SNS's own: https, on an SNS host, a .pem of SNS's.
  public static isSigningCertUrl(text: unknown): boolean {
    if (typeof text !== "string" || text.length > 2048) {
      return false;
    }

    try {
      const url: URL = new URL(text);

      return (
        url.protocol === "https:" &&
        !url.username &&
        !url.password &&
        !url.port &&
        !url.search &&
        !url.hash &&
        SNS_HOST.test(url.hostname) &&
        SNS_CERTIFICATE_PATH.test(url.pathname)
      );
    } catch {
      return false;
    }
  }

  /*
   * Whether a SubscribeURL is SNS's own confirmation of a subscription to
   * `topicArn`: https, on an SNS host, the ConfirmSubscription action, for
   * that topic.
   */
  public static isSubscribeUrl(text: unknown, topicArn: unknown): boolean {
    if (
      typeof text !== "string" ||
      text.length > MAX_SUBSCRIBE_URL_LENGTH ||
      typeof topicArn !== "string"
    ) {
      return false;
    }

    try {
      const url: URL = new URL(text);

      return (
        url.protocol === "https:" &&
        !url.username &&
        !url.password &&
        !url.port &&
        !url.hash &&
        SNS_HOST.test(url.hostname) &&
        url.pathname === "/" &&
        url.searchParams.get("Action") === "ConfirmSubscription" &&
        url.searchParams.get("TopicArn") === topicArn &&
        Boolean(url.searchParams.get("Token"))
      );
    } catch {
      return false;
    }
  }

  /*
   * Confirms the subscription a checked SubscriptionConfirmation asks for,
   * by opening its SubscribeURL. Refused when the URL is not SNS's own.
   * An SNS topic's, named so: a status page subscriber's is
   * StatusPageSubscriberService.confirmSubscription, which only its
   * route calls.
   */
  public static async confirmTopicSubscription(data: {
    message: JSONObject;
    // Opens the URL; OutboundFetch when left out. For tests.
    open?: SnsCertificateReader | undefined;
  }): Promise<EmailEventVerification> {
    const url: unknown = data.message["SubscribeURL"];

    if (!AmazonSnsSignature.isSubscribeUrl(url, data.message["TopicArn"])) {
      return {
        verified: false,
        message:
          "The subscription confirmation names an address that is not Amazon SNS's own.",
      };
    }

    try {
      await (data.open || AmazonSnsSignature.fetchText)(url as string);
    } catch (err) {
      logger.warn(
        `Could not confirm the Amazon SNS subscription: ${(err as Error)?.message || String(err)}`,
      );

      return {
        verified: false,
        message:
          "Amazon SNS could not be reached to confirm the subscription. It sends the confirmation again.",
      };
    }

    return { verified: true };
  }

  /*
   * The topics Settings > Emails saved: one ARN, or several, one a line or
   * comma separated (SES can send bounces and complaints to topics of their own).
   */
  public static readTopicArns(text: string | null | undefined): Array<string> {
    return (text || "")
      .split(/[\s,]+/)
      .map((arn: string): string => {
        return arn.trim();
      })
      .filter((arn: string): boolean => {
        return arn.length > 0;
      });
  }

  public static async verify(data: {
    message: JSONObject;
    topicArns: Array<string>;
    // Reads a certificate; OutboundFetch when left out. For tests.
    readCertificate?: SnsCertificateReader | undefined;
  }): Promise<EmailEventVerification> {
    const message: JSONObject = data.message;
    const topicArn: unknown = message["TopicArn"];

    if (typeof topicArn !== "string" || !data.topicArns.includes(topicArn)) {
      return {
        verified: false,
        message:
          "The message is from an Amazon SNS topic that is not saved under Settings > Emails.",
      };
    }

    const stringToSign: string | null =
      AmazonSnsSignature.getStringToSign(message);
    const signature: unknown = message["Signature"];
    const version: unknown = message["SignatureVersion"];
    const certificateUrl: unknown = message["SigningCertURL"];

    if (
      !stringToSign ||
      typeof signature !== "string" ||
      (version !== "1" && version !== "2")
    ) {
      return {
        verified: false,
        message: "The message is not signed the way Amazon SNS signs one.",
      };
    }

    if (!AmazonSnsSignature.isSigningCertUrl(certificateUrl)) {
      return {
        verified: false,
        message:
          "The message names a signing certificate that is not Amazon SNS's.",
      };
    }

    let certificate: string;

    try {
      certificate = await AmazonSnsSignature.getCertificate(
        certificateUrl as string,
        data.readCertificate || AmazonSnsSignature.fetchText,
      );
    } catch (err) {
      logger.warn(
        `Could not read Amazon SNS's signing certificate: ${(err as Error)?.message || String(err)}`,
      );

      return {
        verified: false,
        message:
          "Amazon SNS's signing certificate could not be read, so the message could not be checked.",
      };
    }

    try {
      const verifier: crypto.Verify = crypto.createVerify(
        version === "2" ? "RSA-SHA256" : "RSA-SHA1",
      );

      verifier.update(stringToSign, "utf8");

      if (verifier.verify(certificate, signature, "base64")) {
        return { verified: true };
      }
    } catch {
      // A certificate or a signature that is not one: refused below.
    }

    return {
      verified: false,
      message: "The message's signature does not match Amazon SNS's.",
    };
  }

  // Forgets the certificates kept. For tests.
  public static clearCertificates(): void {
    AmazonSnsSignature.certificates.clear();
  }

  private static async getCertificate(
    url: string,
    read: SnsCertificateReader,
  ): Promise<string> {
    const kept: string | undefined = AmazonSnsSignature.certificates.get(url);

    if (kept) {
      return kept;
    }

    const certificate: string = await read(url);

    if (
      !certificate.includes("BEGIN CERTIFICATE") &&
      !certificate.includes("BEGIN PUBLIC KEY")
    ) {
      throw new Error("The certificate is not one.");
    }

    if (AmazonSnsSignature.certificates.size >= MAX_CERTIFICATES_KEPT) {
      AmazonSnsSignature.certificates.clear();
    }

    AmazonSnsSignature.certificates.set(url, certificate);

    return certificate;
  }

  // An SNS address's answer, as text: a certificate, or a confirmation.
  private static async fetchText(url: string): Promise<string> {
    const controller: AbortController = new AbortController();
    const timer: ReturnType<typeof setTimeout> = setTimeout(() => {
      controller.abort();
    }, CERTIFICATE_TIMEOUT_MS);

    try {
      const response: Response = await OutboundFetch.fetch(url, {
        method: "GET",
        signal: controller.signal,
        redirect: "error",
      });

      if (!response.ok) {
        throw new Error(`SNS answered HTTP ${response.status}.`);
      }

      const text: string = await response.text();

      if (text.length > MAX_CERTIFICATE_LENGTH) {
        throw new Error("The certificate is too long to be one.");
      }

      return text;
    } finally {
      clearTimeout(timer);
    }
  }
}
