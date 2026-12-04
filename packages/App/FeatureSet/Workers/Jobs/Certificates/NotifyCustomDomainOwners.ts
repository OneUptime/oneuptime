import RunCron from "../../Utils/Cron";
import { EVERY_DAY } from "Common/Utils/CronTime";
import CustomDomainCertificateNotices, {
  CustomDomainCertificateNoticeRunResult,
} from "Common/Server/Utils/CustomDomain/CustomDomainCertificateNotices";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";

/*
 * Once a day, tells each project's owners of the custom domains whose
 * certificate is about to stop working for a cause only the project can
 * fix: a free certificate failing to renew, a CNAME record removed while
 * its certificate still serves, an uploaded certificate near its expiry
 * (#12983, CustomDomainCertificateNotices). One email per project, once
 * for each domain and each change; CUSTOM_DOMAIN_CERTIFICATE_EMAILS=false
 * turns the emails off, and the project's Setup health says it either way.
 * It reads every custom domain, so it takes its run's deadline and starts
 * no other domain past it (#12154).
 */
RunCron(
  "Certificates:NotifyCustomDomainOwners",
  {
    schedule: EVERY_DAY,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(30),
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    const result: CustomDomainCertificateNoticeRunResult =
      await CustomDomainCertificateNotices.run({ deadline: deadline });

    logger.debug(
      `Certificates:NotifyCustomDomainOwners - ${result.written} certificate notices kept, ${result.told} domains told to the owners of ${result.emailedProjects} projects`,
      { service: "workers" },
    );
  },
);
