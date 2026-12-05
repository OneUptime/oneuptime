import RunCron from "../../Utils/Cron";
import {
  INSTANCE_CAPACITY_HEALTH_PAGE_BUTTON_TEXT,
  INSTANCE_CAPACITY_HEALTH_ROUTE,
  toInstanceHealthCheckResult,
} from "./InstanceCapacityNotification";
import {
  INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
  INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
  runWithInstanceHealthLease,
} from "./InstanceHealthLock";
import {
  evaluateInstanceHealthNotification,
  getErrorMessage,
  InstanceHealthCheckResult,
} from "./InstanceHealthNotification";
import {
  INSTANCE_CAPACITY_EVENT_TYPES,
  InstanceCapacityLatestLogs,
  readInstanceCapacity,
} from "Common/Server/Utils/InstanceHealth/InstanceCapacityReader";
import InstanceHealthToldElsewhere from "Common/Server/Utils/InstanceHealth/InstanceHealthToldElsewhere";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import logger from "Common/Server/Utils/Logger";
import OneUptimeDate from "Common/Types/Date";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import { InstanceCapacityResult } from "Common/Types/InstanceCapacity/InstanceCapacity";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";

/*
 * TELLING THE MASTER ADMINS BEFORE THIS SERVER RUNS OUT OF ROOM.
 *
 * Every five minutes, on every edition and with nothing to configure: how
 * close Valkey's memory, the background jobs, PostgreSQL's connections and
 * the global probes are to their limits (Types/InstanceCapacity), and for
 * each one near its limit, one email to every master admin saying what is
 * running out, how close it is and the setting that gives it more room
 * (InstanceHealthNotification's state machine, under the instance-health
 * lease so two replicas never tell twice). OneUptime Health > Capacity
 * shows the same answer, live.
 *
 * Each check is its own: one whose datastore does not answer is held where
 * it is, and one whose email fails to send is retried after its cooldown,
 * while the others carry on.
 */

export const INSTANCE_CAPACITY_JOB_NAME: string =
  "InstanceHealth:EvaluateInstanceCapacity";
const LEASE_KEY: string = "oneuptime:instance-health:instance-capacity";

export async function evaluateInstanceCapacity(): Promise<void> {
  const {
    results,
    latestLogs,
  }: {
    results: Array<InstanceCapacityResult>;
    latestLogs: InstanceCapacityLatestLogs;
  } = await readInstanceCapacity();

  for (const result of results) {
    try {
      const check: InstanceHealthCheckResult | null =
        toInstanceHealthCheckResult(result);

      await evaluateInstanceHealthNotification({
        eventType: INSTANCE_CAPACITY_EVENT_TYPES[result.check],
        templateType: EmailTemplateType.InstanceCapacityWarning,
        healthRoute: INSTANCE_CAPACITY_HEALTH_ROUTE,
        healthPageButtonText: INSTANCE_CAPACITY_HEALTH_PAGE_BUTTON_TEXT,
        // Always on: a server should say it is running out of room unasked.
        isEnabled: true,
        latestLog: latestLogs[result.check],
        check: check,
        // And that it is over, with how long it lasted (#12788).
        sendsResolvedEmail: true,
        // Not again where the Enterprise Edition's own email told it (#12788).
        isToldElsewhere: (): Promise<boolean> => {
          return InstanceHealthToldElsewhere.isToldElsewhere(
            INSTANCE_CAPACITY_EVENT_TYPES[result.check],
          );
        },
      });
    } catch (error) {
      logger.error(
        `${INSTANCE_CAPACITY_JOB_NAME}: could not evaluate the ${result.check} check: ${getErrorMessage(error)}`,
      );
    }
  }
}

/*
 * One evaluation under the lease, recorded once it is done (OwnCheckRuns,
 * #12927): OneUptime Health says so when none has been for 15 minutes.
 */
export async function runEvaluateInstanceCapacityWithLock(): Promise<void> {
  await runWithInstanceHealthLease({
    jobName: INSTANCE_CAPACITY_JOB_NAME,
    lockLabel: LEASE_KEY,
    leaseTtlInSeconds: INSTANCE_HEALTH_LEASE_TTL_IN_SECONDS,
    run: async (): Promise<void> => {
      await evaluateInstanceCapacity();
      await OwnCheckRuns.record(OwnCheck.InstanceCapacity);
    },
  });
}

RunCron(
  INSTANCE_CAPACITY_JOB_NAME,
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      INSTANCE_HEALTH_JOB_TIMEOUT_IN_MINUTES,
    ),
  },
  async (): Promise<void> => {
    try {
      await runEvaluateInstanceCapacityWithLock();
    } catch (error) {
      logger.error(`${INSTANCE_CAPACITY_JOB_NAME}: ${getErrorMessage(error)}`);
      throw error;
    }
  },
);
