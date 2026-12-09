import { EmailEventSecrets } from "../../Config";
import AmazonSnsSignature, {
  SNS_NOTIFICATION,
  SNS_SUBSCRIPTION_CONFIRMATION,
  SnsCertificateReader,
} from "./AmazonSnsSignature";
import EmailEventReader, { EmailDeliveryEvent } from "./EmailEventReader";
import EmailEventSignatures, {
  EmailEventVerification,
  SENDGRID_SIGNATURE_HEADER,
  SENDGRID_TIMESTAMP_HEADER,
} from "./EmailEventSignatures";
import { EmailEventProvider } from "Common/Types/Email/EmailEvents";
import { JSONObject } from "Common/Types/JSON";

/*
 * ONE POST OF A MAIL SERVICE'S EVENTS, TAKEN OR REFUSED (#12950).
 *
 * What the endpoint does before anything is written: a mail service with
 * nothing saved under Settings > Emails to check its events with has them
 * refused (403), an event not signed with what is saved is refused (401),
 * and only then is the body read for what it says of the server's emails
 * (EmailEventReader). Amazon SNS's first message asks for its subscription
 * to be confirmed: checked as every message is, then confirmed.
 *
 * No Express here: the route (API/EmailEvents) hands over what came, and
 * answers with the status this decides.
 */

export interface EmailEventPost {
  provider: EmailEventProvider;
  headers: Record<string, string | Array<string> | undefined>;
  // The body's text as it came: what SendGrid and Resend sign.
  rawBody: string;
  // The body as it was parsed: JSON, or SNS's text read as the JSON it holds.
  body: unknown;
  now?: Date | undefined;
  // Reads SNS's certificate and opens its SubscribeURL; OutboundFetch when left out. For tests.
  readUrl?: SnsCertificateReader | undefined;
}

export interface EmailEventIntakeResult {
  /*
   * What to answer: 200 taken, 401 not signed so, 403 not set up, 503 an
   * SNS subscription that could not be confirmed yet.
   */
  httpStatus: number;
  // Why it was refused, for the server's log: never what an event says.
  refusal: string | null;
  // What it says of the server's emails, when taken.
  events: Array<EmailDeliveryEvent>;
}

const refused: (
  httpStatus: number,
  refusal: string,
) => EmailEventIntakeResult = (
  httpStatus: number,
  refusal: string,
): EmailEventIntakeResult => {
  return { httpStatus: httpStatus, refusal: refusal, events: [] };
};

const taken: (events: Array<EmailDeliveryEvent>) => EmailEventIntakeResult = (
  events: Array<EmailDeliveryEvent>,
): EmailEventIntakeResult => {
  return { httpStatus: 200, refusal: null, events: events };
};

const readHeader: (
  headers: Record<string, string | Array<string> | undefined>,
  name: string,
) => string | null = (
  headers: Record<string, string | Array<string> | undefined>,
  name: string,
): string | null => {
  const value: string | Array<string> | undefined = headers[name];
  const first: string | undefined = Array.isArray(value) ? value[0] : value;

  return typeof first === "string" && first.trim() ? first : null;
};

const isObject: (value: unknown) => value is JSONObject = (
  value: unknown,
): value is JSONObject => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

export default class EmailEventIntake {
  // Whether Settings > Emails saved what this mail service's events are checked with.
  public static isSetUp(
    provider: EmailEventProvider,
    secrets: EmailEventSecrets,
  ): boolean {
    switch (provider) {
      case EmailEventProvider.AmazonSes:
        return (
          AmazonSnsSignature.readTopicArns(secrets.amazonSesTopicArns).length >
          0
        );
      case EmailEventProvider.SendGrid:
        return Boolean(secrets.sendgridVerificationKey);
      case EmailEventProvider.Mailgun:
        return Boolean(secrets.mailgunSigningKey);
      case EmailEventProvider.Postmark:
        return Boolean(secrets.postmarkUsername && secrets.postmarkPassword);
      case EmailEventProvider.Resend:
        return Boolean(secrets.resendSigningSecret);
      default:
        return false;
    }
  }

  public static async take(
    post: EmailEventPost,
    secrets: EmailEventSecrets,
  ): Promise<EmailEventIntakeResult> {
    if (!EmailEventIntake.isSetUp(post.provider, secrets)) {
      return refused(
        403,
        "Nothing is saved under Settings > Emails to check this mail service's events with, so they are refused.",
      );
    }

    if (post.provider === EmailEventProvider.AmazonSes) {
      return await EmailEventIntake.takeAmazonSns(post, secrets);
    }

    const verification: EmailEventVerification = EmailEventIntake.verify(
      post,
      secrets,
    );

    if (!verification.verified) {
      return refused(401, verification.message);
    }

    switch (post.provider) {
      case EmailEventProvider.SendGrid:
        return taken(EmailEventReader.readSendGrid(post.body));
      case EmailEventProvider.Mailgun:
        return taken(EmailEventReader.readMailgun(post.body));
      case EmailEventProvider.Postmark:
        return taken(EmailEventReader.readPostmark(post.body));
      case EmailEventProvider.Resend:
        return taken(EmailEventReader.readResend(post.body));
      default:
        return refused(404, "Not a mail service the server reads events of.");
    }
  }

  // The signature of a post of SendGrid, Mailgun, Postmark or Resend.
  private static verify(
    post: EmailEventPost,
    secrets: EmailEventSecrets,
  ): EmailEventVerification {
    switch (post.provider) {
      case EmailEventProvider.SendGrid:
        return EmailEventSignatures.verifySendGrid({
          verificationKey: secrets.sendgridVerificationKey || "",
          signature: readHeader(post.headers, SENDGRID_SIGNATURE_HEADER),
          timestamp: readHeader(post.headers, SENDGRID_TIMESTAMP_HEADER),
          rawBody: post.rawBody,
        });
      case EmailEventProvider.Mailgun:
        return EmailEventSignatures.verifyMailgun({
          signingKey: secrets.mailgunSigningKey || "",
          body: post.body,
        });
      case EmailEventProvider.Postmark:
        return EmailEventSignatures.verifyPostmark({
          username: secrets.postmarkUsername || "",
          password: secrets.postmarkPassword || "",
          authorization: readHeader(post.headers, "authorization"),
        });
      case EmailEventProvider.Resend:
        return EmailEventSignatures.verifyResend({
          signingSecret: secrets.resendSigningSecret || "",
          headers: post.headers,
          rawBody: post.rawBody,
          now: post.now,
        });
      default:
        return {
          verified: false,
          message: "Not a mail service the server reads events of.",
        };
    }
  }

  /*
   * Amazon SNS's message: checked (its signature, and a topic saved), then
   * a subscription confirmed, or a notification's SES event read. Any other
   * message SNS sends - an unsubscribe confirmation - is taken, and says
   * nothing of an email.
   */
  private static async takeAmazonSns(
    post: EmailEventPost,
    secrets: EmailEventSecrets,
  ): Promise<EmailEventIntakeResult> {
    if (!isObject(post.body)) {
      return refused(
        401,
        "The message is not signed the way Amazon SNS signs one.",
      );
    }

    const message: JSONObject = post.body;

    const verification: EmailEventVerification =
      await AmazonSnsSignature.verify({
        message: message,
        topicArns: AmazonSnsSignature.readTopicArns(secrets.amazonSesTopicArns),
        readCertificate: post.readUrl,
      });

    if (!verification.verified) {
      return refused(401, verification.message);
    }

    if (message["Type"] === SNS_SUBSCRIPTION_CONFIRMATION) {
      const confirmation: EmailEventVerification =
        await AmazonSnsSignature.confirmTopicSubscription({
          message: message,
          open: post.readUrl,
        });

      // SNS sends a confirmation it was not answered 2xx for again.
      return confirmation.verified
        ? taken([])
        : refused(503, confirmation.message);
    }

    if (message["Type"] !== SNS_NOTIFICATION) {
      return taken([]);
    }

    let event: unknown = null;

    try {
      event =
        typeof message["Message"] === "string"
          ? JSON.parse(message["Message"])
          : null;
    } catch {
      event = null;
    }

    /*
     * A message that is not an SES notification - the text SES sends to
     * check an event destination it was given - is AWS's all the same:
     * taken, and it says nothing of an email.
     */
    if (!isObject(event)) {
      return taken([]);
    }

    return taken(EmailEventReader.readAmazonSes(event));
  }
}
