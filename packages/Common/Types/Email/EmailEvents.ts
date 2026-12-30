/*
 * WHAT A MAIL SERVICE SAYS OF AN EMAIL AFTER IT TOOK IT (#12950).
 *
 * A mail service taking an email is not the email arriving. A mailbox
 * deleted after its owner left, or a full one, bounces the email minutes or
 * hours later, and a status page subscriber who no longer wants the emails
 * marks one as spam: the mail service hears of both, and OneUptime used to
 * hear of neither. An on-call email to a dead mailbox counted as sent, and
 * a rising bounce or complaint rate went unseen until the mail service
 * paused the account, and every email failed at once.
 *
 * Each mail service now tells the server through its events, posted to one
 * endpoint each, under the Notification API:
 *
 *   POST /notification/email/events/amazon-ses   Amazon SNS, signed by AWS,
 *                                                from the topic saved
 *   POST /notification/email/events/sendgrid     SendGrid's Event Webhook,
 *                                                signed with its ECDSA key
 *   POST /notification/email/events/mailgun      Mailgun's webhooks, signed
 *                                                with its signing key
 *   POST /notification/email/events/postmark     Postmark's webhooks, with
 *                                                the basic auth saved
 *   POST /notification/email/events/resend       Resend's webhooks, signed
 *                                                by Svix
 *
 * An event that is not signed with what Settings > Emails saved is refused.
 * One that is: an email delivered, one that bounced for good, one the mail
 * service did not deliver itself, one marked as spam, changes the email's
 * row in its project's Email Log (EmailLog), is counted for the server's
 * bounce and complaint rates (EmailReputation), and a bounce keeps the
 * address with the recipients the server's mail service refused (#9217).
 *
 * Pure, with no Node or browser APIs: the Admin Dashboard shows the
 * addresses to paste into each mail service from here.
 */

export enum EmailEventProvider {
  AmazonSes = "amazon-ses",
  SendGrid = "sendgrid",
  Mailgun = "mailgun",
  Postmark = "postmark",
  Resend = "resend",
}

// The order Settings > Emails lists them in.
export const EMAIL_EVENT_PROVIDERS: ReadonlyArray<EmailEventProvider> = [
  EmailEventProvider.AmazonSes,
  EmailEventProvider.SendGrid,
  EmailEventProvider.Mailgun,
  EmailEventProvider.Postmark,
  EmailEventProvider.Resend,
];

// Each one's name, as the mail service names itself: a name in every language.
export const EMAIL_EVENT_PROVIDER_NAMES: Readonly<
  Record<EmailEventProvider, string>
> = {
  [EmailEventProvider.AmazonSes]: "Amazon SES",
  [EmailEventProvider.SendGrid]: "SendGrid",
  [EmailEventProvider.Mailgun]: "Mailgun",
  [EmailEventProvider.Postmark]: "Postmark",
  [EmailEventProvider.Resend]: "Resend",
};

// What an event says of an email.
export enum EmailEventKind {
  // The recipient's mail server took it.
  Delivered = "delivered",
  // It bounced for good: the mailbox does not exist, or will never take it.
  HardBounce = "hard-bounce",
  // The recipient marked it as spam.
  Complaint = "complaint",
}

// Where the router is mounted, under the Notification API (/api/notification).
export const EMAIL_EVENTS_ROUTE: string = "/email/events";

/*
 * Where a mail service posts its events, from the address of the App's API
 * (APP_API_URL, ".../api"): ".../api/notification/email/events/sendgrid".
 */
export const getEmailEventsUrl: (
  appApiUrl: string,
  provider: EmailEventProvider,
) => string = (appApiUrl: string, provider: EmailEventProvider): string => {
  return `${appApiUrl.replace(/\/+$/, "")}/notification${EMAIL_EVENTS_ROUTE}/${provider}`;
};

export const isEmailEventProvider: (
  value: unknown,
) => value is EmailEventProvider = (
  value: unknown,
): value is EmailEventProvider => {
  return (
    typeof value === "string" &&
    (Object.values(EmailEventProvider) as Array<string>).includes(value)
  );
};
