import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import { EVERY_DAY, EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import EnterpriseLicenseInstanceService from "Common/Server/Services/EnterpriseLicenseInstanceService";
import GlobalConfigService from "Common/Server/Services/GlobalConfigService";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import GlobalConfig from "Common/Models/DatabaseModels/GlobalConfig";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import logger from "Common/Server/Utils/Logger";
import {
  DueReminder,
  getDueReminder,
} from "../CustomerAccess/ExpiryReminderSchedule";
import LicenseCustomerEmails, {
  LICENSE_EMAIL_SELECT,
} from "../CustomerAccess/LicenseCustomerEmails";

/*
 * THE REMINDERS AN ENTERPRISE LICENSE'S CUSTOMER GETS, ONCE A DAY.
 *
 *   - Its expiry: a few reminders, each once for each expiry date, before
 *     and after it expires (CustomerAccess/ExpiryReminderSchedule, #13779).
 *     Not every day for two months, as before.
 *   - Its user limit: while its installations together have more users
 *     than it allows, at most once a week.
 *
 * To its contacts, each with a link of their own to the license page, the
 * master admins its installations report every day, and OneUptime's own
 * copy (Settings' Enterprise license notification email). See
 * CustomerAccess/LicenseCustomerEmails.
 */
RunCron(
  "EnterpriseLicense:SendLicenseNotificationEmails",
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_DAY,
    runOnStartup: false,
  },
  async () => {
    /*
     * Licenses are issued and tracked on the hosted oneuptime.com (billing
     * enabled). Self-hosted installs have an empty license table and skip.
     */
    if (!IsBillingEnabled) {
      return;
    }

    const globalConfig: GlobalConfig | null =
      await GlobalConfigService.findOneById({
        id: ObjectID.getZeroObjectID(),
        select: {
          enterpriseLicenseNotificationEmail: true,
          enterpriseLicenseExpiryReminderDays: true,
        },
        props: {
          isRoot: true,
        },
      });

    const oneUptimeCopy: string | undefined =
      globalConfig?.enterpriseLicenseNotificationEmail?.toString();

    const reminderDays: number =
      globalConfig?.enterpriseLicenseExpiryReminderDays ||
      EnterpriseLicenseUsageUtil.defaultExpiryReminderDays;

    const licenses: Array<EnterpriseLicense> =
      await EnterpriseLicenseService.findBy({
        query: {},
        select: {
          ...LICENSE_EMAIL_SELECT,
          currentUserCount: true,
          userCountUpdatedAt: true,
          userCountSource: true,
          legacyUserCount: true,
          legacyUserCountUpdatedAt: true,
        },
        sort: {
          createdAt: SortOrder.Ascending,
        },
        skip: 0,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    for (const license of licenses) {
      try {
        const instances: Array<EnterpriseLicenseInstance> =
          await EnterpriseLicenseInstanceService.findBy({
            query: {
              enterpriseLicenseId: license.id!,
            },
            select: {
              _id: true,
              createdAt: true,
              userCount: true,
              userEmailHashes: true,
              masterAdminEmails: true,
              lastReportedAt: true,
            },
            sort: {
              createdAt: SortOrder.Ascending,
            },
            skip: 0,
            limit: LIMIT_MAX,
            props: {
              isRoot: true,
            },
          });
        const now: Date = OneUptimeDate.getCurrentDate();

        const masterAdmins: Array<string> =
          LicenseCustomerEmails.getMasterAdminEmailsOf(instances);

        // --- User limit ---

        const currentUserCount: number =
          EnterpriseLicenseUsageUtil.getEffectiveUserCount({
            instances,
            storedUserCount: license.currentUserCount,
            storedUserCountUpdatedAt: license.userCountUpdatedAt,
            storedUserCountSource: license.userCountSource,
            legacyUserCount: license.legacyUserCount,
            legacyUserCountUpdatedAt: license.legacyUserCountUpdatedAt,
            now,
          }) ?? 0;

        const userLimit: number | undefined = license.userLimit;

        if (
          typeof userLimit === "number" &&
          userLimit > 0 &&
          currentUserCount > userLimit
        ) {
          await LicenseCustomerEmails.sendUserLimitEmail({
            license,
            userCount: currentUserCount,
            instanceCount: instances.length,
            masterAdmins,
            oneUptimeCopy,
            now,
          });
        }

        // --- Expiry reminder ---

        if (!license.expiresAt) {
          continue;
        }

        const due: DueReminder | null = getDueReminder({
          expiresAt: OneUptimeDate.fromString(license.expiresAt),
          reminderDays,
          now,
        });

        if (!due) {
          continue;
        }

        await LicenseCustomerEmails.sendExpiryReminder({
          license,
          stage: due.stage,
          masterAdmins,
          oneUptimeCopy,
          now,
        });
      } catch (error) {
        logger.error(
          `EnterpriseLicense:SendLicenseNotificationEmails: Error while processing license of ${license.companyName}: ${error}`,
        );
      }
    }
  },
);
