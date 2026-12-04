import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import { EVERY_FIVE_MINUTE, EVERY_HOUR } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import EnterpriseLicenseService from "Common/Server/Services/EnterpriseLicenseService";
import EnterpriseLicenseInstanceService from "Common/Server/Services/EnterpriseLicenseInstanceService";
import EnterpriseLicense from "Common/Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseInstance from "Common/Models/DatabaseModels/EnterpriseLicenseInstance";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import EnterpriseLicenseUsageUtil from "Common/Utils/EnterpriseLicense/EnterpriseLicenseUsage";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import JobRotation from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";

/*
 * Reconciles each enterprise license's user count from what its instances
 * reported, every hour and on startup.
 *
 * A run reads every license, then reconciles them one by one, each under
 * its lock. It starts no license once its deadline has passed (the 5-minute
 * default time limit), and its next run starts with the licenses this one
 * did not reach (JobRotation, #12556). There are hundreds of licenses and a
 * run takes seconds; the deadline is for a database slow enough that it
 * would not. A license passed over keeps its count for an hour longer.
 */
const JOB_NAME: string = "EnterpriseLicense:ReconcileInstanceUsage";

// Every license, a page at a time, read before the first is reconciled.
async function readLicenses(): Promise<Array<EnterpriseLicense>> {
  const licenses: Array<EnterpriseLicense> = [];
  let skip: number = 0;

  for (;;) {
    const page: Array<EnterpriseLicense> =
      await EnterpriseLicenseService.findBy({
        query: {},
        select: {
          _id: true,
          currentUserCount: true,
          userCountUpdatedAt: true,
          userCountSource: true,
          legacyUserCount: true,
          legacyUserCountUpdatedAt: true,
        },
        sort: {
          createdAt: SortOrder.Ascending,
          _id: SortOrder.Ascending,
        },
        skip: skip,
        limit: LIMIT_MAX,
        props: {
          isRoot: true,
        },
      });

    licenses.push(...page);

    if (page.length < LIMIT_MAX) {
      return licenses;
    }

    skip += page.length;
  }
}

async function reconcileLicense(licenseId: ObjectID): Promise<void> {
  await EnterpriseLicenseService.runWithUsageAggregationLock({
    licenseId: licenseId,
    fn: async (): Promise<void> => {
      /*
       * Capture the cutoff only after acquiring this license's lock.
       * A delayed older sweep must not run after a newer report/sweep
       * while still evaluating activity with its earlier wall time.
       */
      const now: Date = OneUptimeDate.getCurrentDate();

      /*
       * Validation creates registration-only rows. Re-read both the
       * license and its instances after taking their shared lock so a
       * just-registered instance cannot be missed by a stale sweep.
       */
      const currentLicense: EnterpriseLicense | null =
        await EnterpriseLicenseService.findOneById({
          id: licenseId,
          select: {
            currentUserCount: true,
            userCountUpdatedAt: true,
            userCountSource: true,
            legacyUserCount: true,
            legacyUserCountUpdatedAt: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (!currentLicense) {
        return;
      }

      const instances: Array<EnterpriseLicenseInstance> =
        await EnterpriseLicenseInstanceService.findBy({
          query: {
            enterpriseLicenseId: licenseId,
          },
          select: {
            createdAt: true,
            userCount: true,
            userEmailHashes: true,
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

      const reconciledUserCount: number | null =
        EnterpriseLicenseUsageUtil.getEffectiveUserCount({
          instances,
          storedUserCount: currentLicense.currentUserCount,
          storedUserCountUpdatedAt: currentLicense.userCountUpdatedAt,
          storedUserCountSource: currentLicense.userCountSource,
          legacyUserCount: currentLicense.legacyUserCount,
          legacyUserCountUpdatedAt: currentLicense.legacyUserCountUpdatedAt,
          now,
        });
      const previousUserCount: number | null =
        currentLicense.currentUserCount ?? null;

      if (
        reconciledUserCount === previousUserCount ||
        reconciledUserCount === null
      ) {
        return;
      }

      /*
       * The shared lock covers every known usage writer. Keep a
       * compare-and-set as an additional guard for older processes
       * during a rolling deployment. The derived write deliberately
       * leaves userCountUpdatedAt untouched because only real
       * communication may advance that timestamp.
       */
      await EnterpriseLicenseService.updateColumnsByIdWithoutHooks({
        id: licenseId,
        data: {
          currentUserCount: reconciledUserCount,
        },
        expectedData: {
          currentUserCount: previousUserCount,
          userCountUpdatedAt: currentLicense.userCountUpdatedAt ?? null,
          userCountSource: currentLicense.userCountSource ?? null,
          legacyUserCount: currentLicense.legacyUserCount ?? null,
          legacyUserCountUpdatedAt:
            currentLicense.legacyUserCountUpdatedAt ?? null,
        },
      });
    },
  });
}

RunCron(
  JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_HOUR,
    runOnStartup: true,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    /*
     * Instance usage is stored only on hosted oneuptime.com. Self-hosted
     * installations report into it, but do not own the EnterpriseLicense
     * rows this sweep reconciles.
     */
    if (!IsBillingEnabled) {
      return;
    }

    await JobRotation.forEach({
      jobName: JOB_NAME,
      deadline: deadline,
      items: await readLicenses(),
      getKey: (license: EnterpriseLicense): string | undefined => {
        return license.id?.toString();
      },
      work: async (license: EnterpriseLicense): Promise<void> => {
        await reconcileLicense(license.id!);
      },
      onError: (license: EnterpriseLicense, error: unknown): void => {
        logger.error(
          `${JOB_NAME}: Error while processing license ${license.id?.toString() || "unknown"}: ${error}`,
        );
      },
    });
  },
);
