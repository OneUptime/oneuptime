import RunCron from "../../Utils/Cron";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "./InstanceHealthLock";
import {
  evaluateInstanceHealthNotification,
  getErrorMessage,
} from "./InstanceHealthNotification";
import {
  SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT,
  SERVED_CERTIFICATE_HEALTH_ROUTE,
  toServedCertificateCheckResult,
} from "./ServedCertificateNotification";
import { InstanceHealthLogEventType } from "Common/Models/DatabaseModels/InstanceHealthLog";
import { Host, ProvisionSsl } from "Common/Server/EnvironmentConfig";
import CertificateOrderFailures, {
  CertificateOrderFailure,
} from "Common/Server/Utils/Greenlock/CertificateOrderFailures";
import { getLatestInstanceHealthLog } from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import ServedCertificate from "Common/Server/Utils/InstanceHealth/ServedCertificate";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { ServedCertificateFact } from "Common/Types/InstallationHealth/ServedCertificate";
import HostAddressUtil from "Common/Utils/HostAddressUtil";
import { EVERY_FIFTEEN_MINUTE } from "Common/Utils/CronTime";

/*
 * TELLING THE MASTER ADMINS WHEN BROWSERS REFUSE THIS SERVER'S CERTIFICATE
 * (#12970).
 *
 * Every fifteen minutes, when HTTP_PROTOCOL=https: the certificate people get
 * at https://HOST, read from the server itself (ServedCertificate, kept ten
 * minutes, shared with OneUptime Health), and one email to every master
 * admin when browsers refuse it or it expires within two weeks - whoever
 * ends TLS: OneUptime's ingress, the operator's proxy, a load balancer or
 * cert-manager (ServedCertificateNotification, under the instance-health
 * lease so two replicas never tell twice). Nothing over plain HTTP, and
 * nothing is asked of any server but HOST.
 */

export const SERVED_CERTIFICATE_JOB_NAME: string =
  "InstanceHealth:EvaluateServedCertificate";
const LEASE_KEY: string = "oneuptime:instance-health:served-certificate";

export async function evaluateServedCertificate(): Promise<void> {
  const fact: ServedCertificateFact | null = await ServedCertificate.check();

  // Why HOST's last order failed, for the ingress's temporary certificate.
  let hostOrderError: string | null = null;

  if (ProvisionSsl) {
    const host: string = HostAddressUtil.stripPort(
      Host.trim().toLowerCase(),
    ).trim();
    const failures: Map<string, CertificateOrderFailure> = host
      ? await CertificateOrderFailures.get([host])
      : new Map<string, CertificateOrderFailure>();

    hostOrderError = failures.get(host)?.error || null;
  }

  await evaluateInstanceHealthNotification({
    eventType: InstanceHealthLogEventType.ServedCertificateNotification,
    templateType: EmailTemplateType.ServedCertificateWarning,
    healthRoute: SERVED_CERTIFICATE_HEALTH_ROUTE,
    healthPageButtonText: SERVED_CERTIFICATE_HEALTH_PAGE_BUTTON_TEXT,
    // Over plain HTTP there is no certificate to tell of.
    isEnabled: fact !== null,
    latestLog: await getLatestInstanceHealthLog(
      InstanceHealthLogEventType.ServedCertificateNotification,
    ),
    check: toServedCertificateCheckResult({
      fact: fact,
      isProvisioningSsl: ProvisionSsl,
      hostOrderError: hostOrderError,
    }),
  });
}

export async function runEvaluateServedCertificateWithLock(): Promise<void> {
  await runWithInstanceHealthLease({
    jobName: SERVED_CERTIFICATE_JOB_NAME,
    lockLabel: LEASE_KEY,
    leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
    run: evaluateServedCertificate,
  });
}

RunCron(
  SERVED_CERTIFICATE_JOB_NAME,
  {
    schedule: EVERY_FIFTEEN_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
    ),
  },
  async (): Promise<void> => {
    try {
      await runEvaluateServedCertificateWithLock();
    } catch (error) {
      logger.error(`${SERVED_CERTIFICATE_JOB_NAME}: ${getErrorMessage(error)}`);
      // The run fails, so its failure is counted and shown (#12930).
      throw error;
    }
  },
);
