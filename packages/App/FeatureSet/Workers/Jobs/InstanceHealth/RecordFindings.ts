import { getInstallationHealthFacts } from "../../../../API/AdminHealth";
import RunCron from "../../Utils/Cron";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "./InstanceHealthLock";
import { getErrorMessage } from "./InstanceHealthNotification";
import { recordUpgradeReports } from "./RecordUpgradeReports";
import {
  pruneInstallationHealthHistory,
  recordInstallationHealthCheck,
} from "Common/Server/Utils/InstanceHealth/InstallationHealthHistory";
import { storeInstallationHealthAnswer } from "Common/Server/Utils/InstanceHealth/StoredInstallationHealthAnswer";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import InstallationHealthUtil, {
  InstallationHealthAnswer,
  InstallationHealthFacts,
} from "Common/Types/InstallationHealth/InstallationHealth";
import { InstallationHealthRecordedCheck } from "Common/Types/InstallationHealth/InstallationHealthHistory";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * WHAT NEEDED ATTENTION, KEPT (#12786).
 *
 * Every five minutes, on every edition and with nothing to configure, the
 * Workers ask what needs attention - the same answer `npm run doctor` and
 * OneUptime Health show - and keep it twice:
 *
 *   - the answer itself, for the Admin Dashboard to serve while it is
 *     younger than 5 minutes (StoredInstallationHealthAnswer), so loading
 *     OneUptime Health does not ask every datastore again;
 *   - the record: each finding's periods and each check
 *     (InstallationHealthHistory), so a finding that came and went overnight
 *     is still there in the morning, with when it began and when it cleared.
 *
 * Under the instance-health lease, like the capacity checks: two replicas
 * never record one check twice. A replica that cannot take it skips the
 * tick, and a stretch with no check is drawn as one, never as healthy.
 *
 * recordFindings returns what the check changed - the periods it opened and
 * closed, and every period open after it - for the job that tells master
 * admins once when a finding opens and once when it clears (#12788).
 *
 * Then, from the record it just wrote, the report of each upgrade whose new
 * release has run for 15 minutes (RecordUpgradeReports, #12894): one that
 * cannot be written is tried again at the next check.
 */

export const RECORD_FINDINGS_JOB_NAME: string = "InstanceHealth:RecordFindings";

const LEASE_KEY: string = "oneuptime:instance-health:record-findings";

export async function recordFindings(): Promise<InstallationHealthRecordedCheck> {
  const facts: InstallationHealthFacts = await getInstallationHealthFacts();

  const answer: InstallationHealthAnswer = InstallationHealthUtil.getAnswer({
    facts: facts,
    addressProof: null,
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
  });

  // Kept first: the page is served it even if the record cannot be written.
  await storeInstallationHealthAnswer(answer);

  const recorded: InstallationHealthRecordedCheck =
    await recordInstallationHealthCheck(answer);

  try {
    await pruneInstallationHealthHistory();
  } catch (error) {
    logger.error(
      `${RECORD_FINDINGS_JOB_NAME}: could not drop the record's oldest rows: ${getErrorMessage(error)}`,
    );
  }

  try {
    await recordUpgradeReports();
  } catch (error) {
    logger.error(
      `${RECORD_FINDINGS_JOB_NAME}: could not write an upgrade report: ${getErrorMessage(error)}`,
    );
  }

  return recorded;
}

export async function runRecordFindingsWithLock(): Promise<void> {
  await runWithInstanceHealthLease({
    jobName: RECORD_FINDINGS_JOB_NAME,
    lockLabel: LEASE_KEY,
    leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
    run: async (): Promise<void> => {
      await recordFindings();
    },
  });
}

RunCron(
  RECORD_FINDINGS_JOB_NAME,
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
    ),
  },
  async (): Promise<void> => {
    try {
      await runRecordFindingsWithLock();
    } catch (error) {
      logger.error(`${RECORD_FINDINGS_JOB_NAME}: ${getErrorMessage(error)}`);
      throw error;
    }
  },
);
