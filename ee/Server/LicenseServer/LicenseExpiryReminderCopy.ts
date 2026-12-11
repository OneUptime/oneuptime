import { ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS } from "Common/Server/Enterprise/EnterpriseLicenseSnapshot";
import OneUptimeDate from "Common/Types/Date";

/*
 * What the license expiry reminder email (EnterpriseLicenseExpiryReminder.hbs,
 * sent by Jobs/SendLicenseNotificationEmails) says about where a license
 * stands.
 *
 * It has to say what actually happens. A lapsed license never stops a
 * self-hosted OneUptime instance: the instances keep running. What stops, at
 * the end of the grace period (ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS after
 * the expiry, the same period the customer's installation applies), is SCIM
 * provisioning and audit logging, and enterprise configuration becomes
 * read-only - until a renewed license is activated.
 *
 * oneuptime.com sends this email to every self-hosted version that uses the
 * license, so it also says what the older releases stop (see
 * LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE).
 *
 * The grace period is inclusive of its last moment, like the license
 * classifier's (ee/Server/License/LicenseToken.ts judgeExpiry).
 */

/*
 * The last OneUptime release where single sign-on stops with the license.
 * From 14.0.0 up to this release, single sign-on stops (and "Require SSO to
 * sign in" is no longer enforced) when the grace period ends; later releases
 * ship SAML and OIDC single sign-on in the Community Edition, so a lapse
 * leaves it alone. Releases before 14 never checked the license while
 * running, so "and earlier" can only over-warn them.
 * EnterpriseLicenseExpiryReminder.hbs names the same release.
 */
export const LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE: string = "14.0.10";

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

export interface LicenseExpiryReminderCopy {
  subject: string;
  emailTitle: string;
  expiryStatus: string;
  expiryStatusMessage: string;
}

// When the grace period after `expiresAt` ends (the last moment still in it).
export const getLicenseGraceEndsAt: (expiresAt: Date) => Date = (
  expiresAt: Date,
): Date => {
  return new Date(
    expiresAt.getTime() + ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS * DAY_IN_MS,
  );
};

export const getLicenseExpiryReminderCopy: (data: {
  companyName: string;
  expiresAt: Date;
  now: Date;
  // An evaluation license: its subject and title say the evaluation ends.
  isEvaluation?: boolean | undefined;
}) => LicenseExpiryReminderCopy = (data: {
  companyName: string;
  expiresAt: Date;
  now: Date;
  isEvaluation?: boolean | undefined;
}): LicenseExpiryReminderCopy => {
  const daysUntilExpiry: number = OneUptimeDate.getWholeDaysOfTimeBetween(
    data.now,
    data.expiresAt,
  );
  const isExpired: boolean = data.expiresAt.getTime() <= data.now.getTime();

  const graceEndsAt: Date = getLicenseGraceEndsAt(data.expiresAt);
  const graceEndsOn: string = OneUptimeDate.getDateAsFormattedString(
    graceEndsAt,
    {
      onlyShowDate: true,
    },
  );
  const gracePeriod: string = `${ENTERPRISE_LICENSE_GRACE_PERIOD_IN_DAYS}-day grace period`;
  const olderReleases: string = `On OneUptime ${LAST_RELEASE_WHERE_SSO_STOPS_WITH_THE_LICENSE} and earlier`;

  if (isExpired) {
    const daysAgo: number = Math.abs(daysUntilExpiry);
    const daysAgoText: string =
      daysAgo === 0 ? "today" : `${daysAgo} day${daysAgo === 1 ? "" : "s"} ago`;
    const isInGracePeriod: boolean =
      data.now.getTime() <= graceEndsAt.getTime();

    return {
      subject: `[Action Required] OneUptime Enterprise license for ${data.companyName} has expired`,
      emailTitle: "Your OneUptime Enterprise license has expired",
      expiryStatus: `Expired ${daysAgoText}`,
      expiryStatusMessage: isInGracePeriod
        ? `Your OneUptime Enterprise license expired ${daysAgoText}. Your self-hosted OneUptime instances keep running, and every enterprise feature stays on until its ${gracePeriod} ends on ${graceEndsOn}. Please renew it before then: when the grace period ends, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only until a renewed license is activated. ${olderReleases}, single sign-on (SSO) stops then too. Here are the details:`
        : `Your OneUptime Enterprise license expired ${daysAgoText}, and its ${gracePeriod} ended on ${graceEndsOn}. Your self-hosted OneUptime instances keep running, but SCIM provisioning and audit logging have stopped and enterprise configuration is read-only. ${olderReleases}, single sign-on (SSO) has stopped too. Please renew the license: everything resumes as soon as the renewed license is activated. Here are the details:`,
    };
  }

  const daysLeftText: string =
    daysUntilExpiry === 0
      ? "today"
      : `in ${daysUntilExpiry} day${daysUntilExpiry === 1 ? "" : "s"}`;

  /*
   * An evaluation that ends: the customer is deciding whether to buy, so
   * the email says what ends, and how to keep it (#13779).
   */
  if (data.isEvaluation) {
    return {
      subject: `[Reminder] OneUptime Enterprise evaluation for ${data.companyName} ends ${daysLeftText}`,
      emailTitle: `Your OneUptime Enterprise evaluation ends ${daysLeftText}`,
      expiryStatus: `Evaluation ends ${daysLeftText}`,
      expiryStatusMessage: `Your OneUptime Enterprise evaluation license expires ${daysLeftText}. To keep using the Enterprise features, talk to us about a license before then: reply to this email or write to sales@oneuptime.com. Your self-hosted OneUptime instances keep running either way, but without a license, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only when the ${gracePeriod} after the expiry ends, on ${graceEndsOn}. Here are the details:`,
    };
  }

  return {
    subject: `[Reminder] OneUptime Enterprise license for ${data.companyName} expires ${daysLeftText}`,
    emailTitle: `Your OneUptime Enterprise license expires ${daysLeftText}`,
    expiryStatus: `Expires ${daysLeftText}`,
    expiryStatusMessage: `Your OneUptime Enterprise license expires ${daysLeftText}. Please renew it before then. Your self-hosted OneUptime instances keep running either way, but without a renewal, SCIM provisioning and audit logging stop and enterprise configuration becomes read-only when the ${gracePeriod} after the expiry ends, on ${graceEndsOn}. ${olderReleases}, single sign-on (SSO) stops then too. Here are the details:`,
  };
};
