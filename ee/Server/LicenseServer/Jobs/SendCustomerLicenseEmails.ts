import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import OneUptimeDate from "Common/Types/Date";
import CustomerLicenseEmailRun from "../CustomerAccess/CustomerLicenseEmailRun";

/*
 * The license email a new Enterprise license sends its customer, and the
 * email a renewal sends them, within a minute (#13779): see
 * CustomerAccess/CustomerLicenseEmailRun.
 */
RunCron(
  "EnterpriseLicense:SendCustomerLicenseEmails",
  {
    schedule: EVERY_MINUTE,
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

    await CustomerLicenseEmailRun.run(OneUptimeDate.getCurrentDate());
  },
);
