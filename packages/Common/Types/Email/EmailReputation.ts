/*
 * HOW OFTEN THE SERVER'S EMAILS BOUNCE, AND ARE MARKED AS SPAM (#12950).
 *
 * A mail service judges an account by two rates: the share of its emails
 * that bounce for good, and the share its recipients mark as spam. Amazon
 * SES reviews an account whose bounce rate reaches 5%, or whose complaint
 * rate passes 0.1%, and may pause its sending at 10% and 0.5%; SendGrid,
 * Mailgun, Postmark and Resend hold accounts to rates like these. Once the
 * account is paused, every email fails at once.
 *
 * The mail service tells the server of each bounce and complaint through
 * its events (EmailEvents), and the server counts them with the emails it
 * sent through its own settings, by the hour, for a day
 * (NotificationDeliveryLedger). These are the rates of those counts, as
 * Settings > Emails shows them and Admin Health warns of them.
 *
 * Pure, with no Node or browser APIs.
 */

// The server's own emails of the last 24 hours.
export interface EmailReputationCounts {
  // The emails the mail service took.
  sent: number;
  // Those it said later bounced for good.
  bounced: number;
  // Those a recipient marked as spam.
  complained: number;
}

export interface EmailReputationRates {
  // From 0 to 100: null when no email was sent to work it out from.
  bouncePercent: number | null;
  complaintPercent: number | null;
}

// Amazon SES reviews an account whose bounce rate reaches this...
export const EMAIL_BOUNCE_REVIEW_PERCENT: number = 5;

// ...and may pause its sending at this.
export const EMAIL_BOUNCE_PAUSE_PERCENT: number = 10;

// It reviews an account whose complaint rate passes this...
export const EMAIL_COMPLAINT_REVIEW_PERCENT: number = 0.1;

// ...and may pause its sending at this.
export const EMAIL_COMPLAINT_PAUSE_PERCENT: number = 0.5;

/*
 * The fewest bounces Admin Health warns of: two mistyped addresses on a
 * quiet day are not a rate any mail service acts on. Any complaint over
 * the rate is warned of: each is somebody who did not want the email.
 */
export const EMAIL_BOUNCES_TO_WARN: number = 5;
export const EMAIL_COMPLAINTS_TO_WARN: number = 1;

export const EMPTY_EMAIL_REPUTATION_COUNTS: Readonly<EmailReputationCounts> = {
  sent: 0,
  bounced: 0,
  complained: 0,
};

export default class EmailReputation {
  /*
   * The rates of the counts. An email bounced or complained of was sent,
   * even when its send was counted more than a day ago: the share is of
   * whichever is more, so it is never more than 100%.
   */
  public static getRates(counts: EmailReputationCounts): EmailReputationRates {
    const sent: number = Math.max(
      counts.sent,
      counts.bounced + counts.complained,
    );

    if (sent <= 0) {
      return { bouncePercent: null, complaintPercent: null };
    }

    return {
      bouncePercent: (counts.bounced / sent) * 100,
      complaintPercent: (counts.complained / sent) * 100,
    };
  }

  // At least EMAIL_BOUNCES_TO_WARN bounces, and a bounce rate a mail service reviews.
  public static isBounceRateHigh(counts: EmailReputationCounts): boolean {
    const percent: number | null =
      EmailReputation.getRates(counts).bouncePercent;

    return (
      counts.bounced >= EMAIL_BOUNCES_TO_WARN &&
      percent !== null &&
      percent >= EMAIL_BOUNCE_REVIEW_PERCENT
    );
  }

  // A complaint, and a complaint rate past what a mail service reviews.
  public static isComplaintRateHigh(counts: EmailReputationCounts): boolean {
    const percent: number | null =
      EmailReputation.getRates(counts).complaintPercent;

    return (
      counts.complained >= EMAIL_COMPLAINTS_TO_WARN &&
      percent !== null &&
      percent > EMAIL_COMPLAINT_REVIEW_PERCENT
    );
  }

  // Whether a mail service may pause the account for its bounces.
  public static isBounceRateAtPause(counts: EmailReputationCounts): boolean {
    const percent: number | null =
      EmailReputation.getRates(counts).bouncePercent;

    return percent !== null && percent >= EMAIL_BOUNCE_PAUSE_PERCENT;
  }

  // Whether a mail service may pause the account for its complaints.
  public static isComplaintRateAtPause(counts: EmailReputationCounts): boolean {
    const percent: number | null =
      EmailReputation.getRates(counts).complaintPercent;

    return percent !== null && percent >= EMAIL_COMPLAINT_PAUSE_PERCENT;
  }

  /*
   * How many decimals a rate is written with: a small one to the
   * hundredth, "0.25", since a tenth of a percent is the line; else to the
   * tenth, "6.3".
   */
  public static getRateDecimals(percent: number): number {
    return percent < 1 ? 2 : 1;
  }

  /*
   * A rate as Admin Health's findings write it, in English as their values
   * are, before the "%" their words carry: "6.3", "0.25", "0".
   */
  public static formatRate(percent: number): string {
    return String(
      Number(percent.toFixed(EmailReputation.getRateDecimals(percent))),
    );
  }
}
