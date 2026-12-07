import RunCron from "../../Utils/Cron";
import { EVERY_FIFTEEN_MINUTE, EVERY_HOUR } from "Common/Utils/CronTime";
import {
  Host,
  ProvisionSsl,
  IsDevelopment,
  ServesOwnHostCertificate,
} from "Common/Server/EnvironmentConfig";
import logger from "Common/Server/Utils/Logger";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import QueueJobContext from "Common/Server/Utils/QueueJobContext";
import Domain from "Common/Types/Domain";
import AcmeCertificateService from "Common/Server/Services/AcmeCertificateService";
import GreenlockUtil from "Common/Server/Utils/Greenlock/Greenlock";
import CertificateLifetime from "Common/Server/Utils/Greenlock/CertificateLifetime";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import { CertificateOrderReason } from "Common/Server/Utils/Greenlock/CertificateOrderBudget";
import { CertificateOrderOutcome } from "Common/Server/Utils/Greenlock/CertificateOrderOutcome";
import OneUptimeDate from "Common/Types/Date";
import AcmeCertificate from "Common/Models/DatabaseModels/AcmeCertificate";

const JOB_NAME: string = "CoreSSL:EnsurePrimaryHostCertificate";

/*
 * Every hour: a run does nothing but read the host's certificate while it
 * has more than 30 days left. The order is placed like every other one -
 * under the name's lock, within the installation's Let's Encrypt budget -
 * and an order that is not placed now (another order of the host running,
 * the window's orders used up, Redis away for a moment) is placed by the
 * next run, an hour later rather than a day.
 */
RunCron(
  JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_FIFTEEN_MINUTE : EVERY_HOUR,
    runOnStartup: true,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(30),
  },
  async (deadline?: JobDeadline) => {
    if (!ProvisionSsl) {
      logger.debug(`${JOB_NAME}: provisioning disabled. Skipping execution.`);
      return;
    }

    /*
     * Your own certificate for HOST (SSL_CERTIFICATE_FILE, #12971): the
     * ingress serves it, so none is ordered from Let's Encrypt, even beside
     * PROVISION_SSL=true, which npm start and the Helm chart refuse.
     */
    if (ServesOwnHostCertificate) {
      logger.debug(
        `${JOB_NAME}: HOST is served with your own certificate (SSL_CERTIFICATE_FILE). Not ordering one from Let's Encrypt.`,
      );
      return;
    }

    /*
     * HOST without its port, as CertificateOwners.getPrimaryHostname and
     * run.sh's PRIMARY_DOMAIN name it: an IPv6 address keeps its brackets.
     */
    const hostnameOnly: string = HostAddressUtil.stripPort(
      Host.trim().toLowerCase(),
    );

    if (!hostnameOnly) {
      logger.warn(
        `${JOB_NAME}: HOST environment variable is empty. Unable to provision SSL.`,
      );
      return;
    }

    if (!Domain.isValidDomain(hostnameOnly)) {
      logger.warn(
        `${JOB_NAME}: HOST "${hostnameOnly}" is not a valid domain. Skipping SSL provisioning.`,
      );
      return;
    }

    try {
      const existingCertificate: AcmeCertificate | null =
        await AcmeCertificateService.findOneBy({
          query: {
            domain: hostnameOnly,
          },
          select: {
            _id: true,
            expiresAt: true,
            issuedAt: true,
          },
          props: {
            isRoot: true,
          },
        });

      if (existingCertificate?.expiresAt) {
        /*
         * With 30 days left, or a third of its life for a certificate that
         * lives less than 90 days: an ACME server of your own may issue
         * HOST's for a day (step-ca's default, #12984), which would
         * otherwise be ordered again every hour.
         */
        const renewalCheckDate: Date = new Date(
          OneUptimeDate.getCurrentDate().getTime() +
            CertificateLifetime.leadTimeInMs({
              leadTimeInMs: 30 * 24 * 60 * 60 * 1000,
              issuedAt: existingCertificate.issuedAt,
              expiresAt: existingCertificate.expiresAt,
            }),
        );

        if (existingCertificate.expiresAt > renewalCheckDate) {
          logger.debug(
            `${JOB_NAME}: existing certificate for ${hostnameOnly} is valid until ${existingCertificate.expiresAt.toISOString()}.`,
          );
          return;
        }
      }

      logger.debug(
        `${JOB_NAME}: ordering or renewing certificate for ${hostnameOnly}.`,
      );

      QueueJobContext.setPhase(
        `Ordering or renewing primary host certificate for ${hostnameOnly}`,
      );

      /*
       * The installation's own host: there is no CNAME to check. Like every
       * order, it takes the name's order lock and one unit of the
       * installation's Let's Encrypt budget, with a renewal's priority: the
       * installation's own certificate comes before new custom domains.
       */
      const outcome: CertificateOrderOutcome = await GreenlockUtil.orderCert({
        domain: hostnameOnly,
        reason: CertificateOrderReason.PrimaryHost,
        validateCname: null,
        deadline,
      });

      if (outcome === CertificateOrderOutcome.NotOrderedNow) {
        logger.debug(
          `${JOB_NAME}: another worker is ordering the certificate for ${hostnameOnly} right now.`,
        );
        return;
      }

      if (outcome === CertificateOrderOutcome.LimitReached) {
        logger.warn(
          `${JOB_NAME}: not ordering the certificate for ${hostnameOnly} now: this installation's Let's Encrypt orders for the next few minutes are used up. The next run orders it.`,
        );
        return;
      }

      logger.info(
        `${JOB_NAME}: certificate successfully issued or renewed for ${hostnameOnly}.`,
      );
    } catch (err) {
      /*
       * Let's Encrypt's reason and its next step are the message
       * (CertificateOrderError, #12969): on this line, which
       * `grep CoreSSL` and npm run doctor show. The stack only at debug.
       */
      const errorMessage: string =
        err instanceof Error ? err.message : String(err);
      logger.error(
        `${JOB_NAME}: failed to provision SSL for ${hostnameOnly}: ${errorMessage}`,
      );
      logger.debug(err);
      throw err;
    }
  },
);
