import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import logger from "Common/Server/Utils/Logger";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import LicenseActivity from "./LicenseActivity";
import LicenseCustomerEmails, {
  LICENSE_EMAIL_SELECT,
  LicenseEmailKind,
  LicenseEmailResult,
} from "./LicenseCustomerEmails";

/*
 * TELLING A CUSTOMER ABOUT THEIR LICENSE AS SOON AS THERE IS NEWS (#13779).
 *
 * Run every minute by Jobs/SendCustomerLicenseEmails, on OneUptime Cloud:
 *
 *   - a license waiting for its license email (isLicenseEmailPending: a new
 *     one, unless whoever made it said not to) is sent it, once it has a
 *     contact to send it to;
 *   - a license whose expiry moved past the one its customer was last told
 *     of (customerNotifiedExpiresAt) by more than a day is a renewal: its
 *     contacts and its installations' master admins are told;
 *   - a license the job has never seen - one from before this, or one made
 *     without its email - starts from the expiry it has, and nobody is told
 *     anything; an expiry moved earlier, or by less than a day, is taken as
 *     it is, without an email.
 *
 * Each email is claimed for the quarter hour it is sent in (RETRY_BUCKET),
 * so two workers never send it twice, and one the mail service refused to
 * every recipient is tried again a quarter of an hour later - the license
 * still waits, or its customer still knows the old expiry - up to
 * MAX_LICENSE_EMAIL_ATTEMPTS times. Once it goes, or has failed that many
 * times, the license no longer waits and its customer is taken to know
 * the new expiry.
 */

// A renewal moves the expiry by more than this; less is a correction.
export const RENEWAL_THRESHOLD_IN_MS: number = 24 * 60 * 60 * 1000;

// How long before an email nobody got is tried again.
export const RETRY_BUCKET_IN_MS: number = 15 * 60 * 1000;

/*
 * How many times an email nobody got is tried, a quarter hour apart,
 * before the job stops waiting for it. The Admin Dashboard shows each
 * try's failure, and sends the email again when asked.
 */
export const MAX_LICENSE_EMAIL_ATTEMPTS: number = 4;

export enum CustomerLicenseEmailAction {
  SendLicenseEmail = "send-license-email",
  WaitForContacts = "wait-for-contacts",
  SendRenewalEmail = "send-renewal-email",
  StartFromExpiry = "start-from-expiry",
  MoveToExpiry = "move-to-expiry",
  Nothing = "nothing",
}

// What a license needs now.
export const decideCustomerLicenseEmail: (license: {
  isLicenseEmailPending?: boolean | undefined;
  customerNotifiedExpiresAt?: Date | undefined | null;
  expiresAt?: Date | undefined | null;
  contactCount: number;
}) => CustomerLicenseEmailAction = (license: {
  isLicenseEmailPending?: boolean | undefined;
  customerNotifiedExpiresAt?: Date | undefined | null;
  expiresAt?: Date | undefined | null;
  contactCount: number;
}): CustomerLicenseEmailAction => {
  if (!license.expiresAt) {
    return CustomerLicenseEmailAction.Nothing;
  }

  if (license.isLicenseEmailPending) {
    return license.contactCount > 0
      ? CustomerLicenseEmailAction.SendLicenseEmail
      : CustomerLicenseEmailAction.WaitForContacts;
  }

  if (!license.customerNotifiedExpiresAt) {
    return CustomerLicenseEmailAction.StartFromExpiry;
  }

  const expiresAtMs: number = OneUptimeDate.fromString(
    license.expiresAt,
  ).getTime();
  const toldMs: number = OneUptimeDate.fromString(
    license.customerNotifiedExpiresAt,
  ).getTime();

  if (expiresAtMs - toldMs > RENEWAL_THRESHOLD_IN_MS) {
    return CustomerLicenseEmailAction.SendRenewalEmail;
  }

  if (expiresAtMs !== toldMs) {
    return CustomerLicenseEmailAction.MoveToExpiry;
  }

  return CustomerLicenseEmailAction.Nothing;
};

// The key an email is claimed with: what it is, for which expiry, and when.
export const getCustomerLicenseEmailDedupKey: (data: {
  kind: LicenseEmailKind;
  expiresAt: Date;
  now: Date;
}) => string = (data: {
  kind: LicenseEmailKind;
  expiresAt: Date;
  now: Date;
}): string => {
  const bucket: number = Math.floor(data.now.getTime() / RETRY_BUCKET_IN_MS);

  return `${data.kind === LicenseEmailKind.Ready ? "LicenseEmail" : "RenewalEmail"}:${data.expiresAt.toISOString()}:${bucket}`;
};

const CUSTOMER_EMAIL_SELECT: typeof LICENSE_EMAIL_SELECT & {
  isLicenseEmailPending: true;
  customerNotifiedExpiresAt: true;
} = {
  ...LICENSE_EMAIL_SELECT,
  isLicenseEmailPending: true,
  customerNotifiedExpiresAt: true,
};

export default class CustomerLicenseEmailRun {
  /*
   * The licenses that may need something: those waiting for their email,
   * those the job has not seen, and those whose expiry is still ahead (or
   * just behind) - a renewal moves it ahead. A license long expired, whose
   * customer knows it, needs nothing until it is renewed.
   */
  public static async findLicenses(
    now: Date,
  ): Promise<Array<EnterpriseLicense>> {
    const queries: Array<Record<string, unknown>> = [
      { isLicenseEmailPending: true },
      {
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: QueryHelper.isNull(),
        expiresAt: QueryHelper.notNull(),
      },
      {
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: QueryHelper.notNull(),
        expiresAt: QueryHelper.greaterThan(
          new Date(now.getTime() - 2 * RENEWAL_THRESHOLD_IN_MS),
        ),
      },
    ];

    const licenses: Array<EnterpriseLicense> = [];
    const seen: Set<string> = new Set<string>();

    for (const query of queries) {
      const found: Array<EnterpriseLicense> =
        await EnterpriseLicenseService.findBy({
          query: query,
          select: CUSTOMER_EMAIL_SELECT,
          sort: {
            createdAt: SortOrder.Ascending,
          },
          skip: 0,
          limit: LIMIT_MAX,
          props: {
            isRoot: true,
          },
        });

      for (const license of found) {
        const id: string = license.id?.toString() || "";

        if (id && !seen.has(id)) {
          seen.add(id);
          licenses.push(license);
        }
      }
    }

    return licenses;
  }

  public static async run(now: Date): Promise<void> {
    const licenses: Array<EnterpriseLicense> =
      await CustomerLicenseEmailRun.findLicenses(now);

    for (const license of licenses) {
      try {
        await CustomerLicenseEmailRun.runFor(license, now);
      } catch (err) {
        logger.error(
          `Enterprise license server: could not email the customer of license ${license.id?.toString()}: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }
  }

  public static async runFor(
    license: EnterpriseLicense,
    now: Date,
  ): Promise<CustomerLicenseEmailAction> {
    const action: CustomerLicenseEmailAction = decideCustomerLicenseEmail({
      isLicenseEmailPending: license.isLicenseEmailPending,
      customerNotifiedExpiresAt: license.customerNotifiedExpiresAt,
      expiresAt: license.expiresAt,
      contactCount: LicenseCustomerEmails.getContacts(license).length,
    });

    switch (action) {
      case CustomerLicenseEmailAction.SendLicenseEmail:
      case CustomerLicenseEmailAction.SendRenewalEmail: {
        const kind: LicenseEmailKind =
          action === CustomerLicenseEmailAction.SendLicenseEmail
            ? LicenseEmailKind.Ready
            : LicenseEmailKind.Renewed;

        const result: LicenseEmailResult =
          await LicenseCustomerEmails.sendLicenseEmail({
            license,
            kind,
            dedupKey: getCustomerLicenseEmailDedupKey({
              kind,
              expiresAt: OneUptimeDate.fromString(license.expiresAt!),
              now,
            }),
            now,
          });

        // Another worker has it this quarter hour.
        if (!result.claimed) {
          return action;
        }

        // The mail service took it for nobody: tried again next quarter hour, a few times.
        if (result.delivery === EnterpriseLicenseEmailDelivery.Failed) {
          const failedAttempts: number = await LicenseActivity.countFailed({
            licenseId: license.id!,
            activityType:
              kind === LicenseEmailKind.Ready
                ? EnterpriseLicenseActivityType.LicenseEmail
                : EnterpriseLicenseActivityType.RenewalEmail,
            licenseExpiresAt: OneUptimeDate.fromString(license.expiresAt!),
          });

          if (failedAttempts < MAX_LICENSE_EMAIL_ATTEMPTS) {
            return action;
          }

          logger.warn(
            `Enterprise license server: the ${kind} email of license ${license.id?.toString()} failed ${failedAttempts} times; it is not tried again until a master admin sends it.`,
          );
        }

        await CustomerLicenseEmailRun.markTold(license);

        return action;
      }
      case CustomerLicenseEmailAction.StartFromExpiry:
      case CustomerLicenseEmailAction.MoveToExpiry:
        await CustomerLicenseEmailRun.markTold(license);
        return action;
      default:
        return action;
    }
  }

  // The customer knows the license's expiry, and its email is not waited for.
  private static async markTold(license: EnterpriseLicense): Promise<void> {
    await EnterpriseLicenseService.updateOneById({
      id: license.id!,
      data: {
        isLicenseEmailPending: false,
        customerNotifiedExpiresAt: license.expiresAt!,
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  }
}
