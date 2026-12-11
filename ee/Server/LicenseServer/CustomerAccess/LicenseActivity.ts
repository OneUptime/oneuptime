import EnterpriseLicenseActivity from "Common/Models/DatabaseModels/EnterpriseLicenseActivity";
import EnterpriseLicenseActivityService from "Common/Server/Services/EnterpriseLicenseActivityService";
import PostgresErrorTranslator from "Common/Server/Utils/Database/PostgresErrorTranslator";
import logger from "Common/Server/Utils/Logger";
import Email from "Common/Types/Email";
import EnterpriseLicenseActivityType from "Common/Types/EnterpriseLicense/EnterpriseLicenseActivityType";
import EnterpriseLicenseEmailDelivery from "Common/Types/EnterpriseLicense/EnterpriseLicenseEmailDelivery";
import EnterpriseLicenseReminderStage from "Common/Types/EnterpriseLicense/EnterpriseLicenseReminderStage";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";

/*
 * WHAT A LICENSE'S CUSTOMER WAS SENT, AND WHAT THEY DID (#13779).
 *
 * Every email to the people at a customer is recorded before it is sent
 * (claim) and marked with how it went once it has been (finish). An
 * automatic email - the license email a new license sends, a renewal, a
 * reminder - is claimed with a key that names it, which a license holds
 * once (the unique index on enterpriseLicenseId and dedupKey): a second
 * claim of the same key, by a job run again or on another worker at the
 * same time, is refused, and that email is not sent twice.
 */

export interface LicenseActivityClaim {
  licenseId: ObjectID;
  activityType: EnterpriseLicenseActivityType;
  dedupKey?: string | undefined;
  reminderStage?: EnterpriseLicenseReminderStage | undefined;
  recipients?: Array<string> | undefined;
  licenseExpiresAt?: Date | undefined;
  actorEmail?: string | undefined;
  instanceId?: string | undefined;
  deliveryStatus?: EnterpriseLicenseEmailDelivery | undefined;
}

export default class LicenseActivity {
  /*
   * Records what is about to happen. Answers the record's id, or null when
   * the key was claimed before: then it must not happen again.
   */
  public static async claim(
    data: LicenseActivityClaim,
  ): Promise<ObjectID | null> {
    const activity: EnterpriseLicenseActivity = new EnterpriseLicenseActivity();
    activity.enterpriseLicenseId = data.licenseId;
    activity.activityType = data.activityType;

    if (data.dedupKey) {
      activity.dedupKey = data.dedupKey;
    }

    if (data.reminderStage) {
      activity.reminderStage = data.reminderStage;
    }

    if (data.recipients) {
      activity.recipients = data.recipients;
    }

    if (data.licenseExpiresAt) {
      activity.licenseExpiresAt = data.licenseExpiresAt;
    }

    if (data.actorEmail) {
      activity.actorEmail = new Email(data.actorEmail);
    }

    if (data.instanceId) {
      activity.instanceId = data.instanceId;
    }

    if (data.deliveryStatus) {
      activity.deliveryStatus = data.deliveryStatus;
    }

    try {
      const created: EnterpriseLicenseActivity =
        await EnterpriseLicenseActivityService.create({
          data: activity,
          props: {
            isRoot: true,
          },
        });

      return created.id || null;
    } catch (err) {
      if (data.dedupKey && PostgresErrorTranslator.isUniqueViolation(err)) {
        return null;
      }

      throw err;
    }
  }

  // Records what happened, when nothing can make it happen twice.
  public static async record(data: LicenseActivityClaim): Promise<void> {
    try {
      await LicenseActivity.claim({ ...data, dedupKey: undefined });
    } catch (err) {
      // The record is for OneUptime's admins; what it records has happened.
      logger.error(
        `Enterprise license server: could not record ${data.activityType} for license ${data.licenseId.toString()}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  // How an email that was claimed went.
  public static async finish(data: {
    activityId: ObjectID;
    deliveryStatus: EnterpriseLicenseEmailDelivery;
    recipients?: Array<string> | undefined;
  }): Promise<void> {
    await EnterpriseLicenseActivityService.updateOneById({
      id: data.activityId,
      data: {
        deliveryStatus: data.deliveryStatus,
        ...(data.recipients ? { recipients: data.recipients } : {}),
      },
      props: {
        isRoot: true,
        ignoreHooks: true,
      },
    });
  }

  // When a license last had an activity of a type, if it ever had one.
  public static async getLastAt(data: {
    licenseId: ObjectID;
    activityType: EnterpriseLicenseActivityType;
  }): Promise<Date | null> {
    const last: EnterpriseLicenseActivity | null =
      await EnterpriseLicenseActivityService.findOneBy({
        query: {
          enterpriseLicenseId: data.licenseId,
          activityType: data.activityType,
        },
        select: {
          _id: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        props: {
          isRoot: true,
        },
      });

    return last?.createdAt ? OneUptimeDate.fromString(last.createdAt) : null;
  }

  // How many times an email for one expiry of a license reached nobody.
  public static async countFailed(data: {
    licenseId: ObjectID;
    activityType: EnterpriseLicenseActivityType;
    licenseExpiresAt: Date;
  }): Promise<number> {
    return (
      await EnterpriseLicenseActivityService.countBy({
        query: {
          enterpriseLicenseId: data.licenseId,
          activityType: data.activityType,
          licenseExpiresAt: data.licenseExpiresAt,
          deliveryStatus: EnterpriseLicenseEmailDelivery.Failed,
        },
        props: {
          isRoot: true,
        },
      })
    ).toNumber();
  }

  // How sending to several people went, from how many the mail service took.
  public static getDelivery(data: {
    sent: number;
    failed: number;
  }): EnterpriseLicenseEmailDelivery {
    if (data.sent === 0 && data.failed === 0) {
      return EnterpriseLicenseEmailDelivery.NoRecipients;
    }

    if (data.failed === 0) {
      return EnterpriseLicenseEmailDelivery.Sent;
    }

    if (data.sent === 0) {
      return EnterpriseLicenseEmailDelivery.Failed;
    }

    return EnterpriseLicenseEmailDelivery.PartlySent;
  }
}
