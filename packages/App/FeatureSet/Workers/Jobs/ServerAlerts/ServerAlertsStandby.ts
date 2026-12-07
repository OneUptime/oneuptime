import { runTellMasterAdminsWithLock } from "./TellMasterAdmins";
import BasicCron from "Common/Server/Utils/BasicCron";
import OwnCheckRuns, {
  OwnCheck,
} from "Common/Server/Utils/InstanceHealth/OwnCheckRuns";
import logger from "Common/Server/Utils/Logger";
import { EVERY_MINUTE } from "Common/Utils/CronTime";

/*
 * TELLING MASTER ADMINS EVEN WHEN NO SERVER WORKS THE QUEUES (#12784).
 *
 * Master admins hear that email, the probes, Valkey, PostgreSQL or the
 * background work fail from ServerAlerts:TellMasterAdmins, a queue job run
 * every five minutes. When no server takes jobs from the queues - the
 * worker pods crash-loop while the app pods keep serving - it never runs,
 * and nothing tells anyone: not that the background work stopped, nor
 * anything else.
 *
 * So every server that loads the workers' jobs - the app's, which run with
 * DISABLE_QUEUE_WORKERS=true beside a worker tier of their own, as much as
 * the workers' - keeps a timer of its own, outside the queues: once a
 * minute it reads when the job last ran (OwnCheckRuns), and when none has
 * for SERVER_ALERTS_STANDBY_AFTER_MS, it runs the same look in its own
 * process. Under the same lease and from the same state
 * (GlobalConfig.serverAlertState), so however many servers keep the timer,
 * and while the queue job runs too, each change is told once. A run that
 * finishes is recorded like the job's, so the others stand by again.
 *
 * Nothing is run while the time the job last ran cannot be read: that is
 * no Valkey answering, and the lease the look needs is in Valkey too. With
 * the queues on a Valkey of their own, both are kept in it and in the cache
 * Valkey (QueueValkeyCache, #13051), so the timer reads them through an
 * outage of either: of the cache Valkey, when the queue job still runs and
 * should, and of the queue Valkey, when it cannot.
 */

export const SERVER_ALERTS_STANDBY_JOB_NAME: string = "ServerAlerts:Standby";

/*
 * The job runs every five minutes: once it has missed a run, by two
 * minutes, the timer runs the look itself.
 */
export const SERVER_ALERTS_STANDBY_AFTER_MS: number = 7 * 60 * 1000;

/*
 * Runs the look when the queue job is late. Resolves whether it ran it.
 * Never rejects: a failed look is logged, and tried again a minute later.
 */
export const runServerAlertsStandby: (options?: {
  now?: Date | undefined;
  // How long this process has run, in ms: the job is given its chance first.
  uptimeInMs?: number | undefined;
}) => Promise<boolean> = async (options?: {
  now?: Date | undefined;
  uptimeInMs?: number | undefined;
}): Promise<boolean> => {
  const now: Date = options?.now || new Date();
  const uptimeInMs: number =
    options?.uptimeInMs ?? Math.round(process.uptime() * 1000);

  if (uptimeInMs < SERVER_ALERTS_STANDBY_AFTER_MS) {
    return false;
  }

  let lastRun: Date | null;

  try {
    lastRun = await OwnCheckRuns.getLastRun(OwnCheck.ServerAlerts);
  } catch (err) {
    logger.debug(
      `${SERVER_ALERTS_STANDBY_JOB_NAME}: could not read when master admins' alerts last ran, so it stands by: ${(err as Error)?.message || String(err)}`,
    );
    return false;
  }

  if (
    lastRun &&
    now.getTime() - lastRun.getTime() < SERVER_ALERTS_STANDBY_AFTER_MS
  ) {
    return false;
  }

  logger.warn(
    `${SERVER_ALERTS_STANDBY_JOB_NAME}: master admins' alerts have not run from the queues since ${
      lastRun ? lastRun.toISOString() : "this server started"
    }, so this server runs them itself.`,
  );

  try {
    await runTellMasterAdminsWithLock();
  } catch (err) {
    logger.error(
      `${SERVER_ALERTS_STANDBY_JOB_NAME}: master admins' alerts failed: ${(err as Error)?.message || String(err)}`,
    );
  }

  return true;
};

// Starts the timer, once per process: Workers' init calls it.
export const startServerAlertsStandby: () => void = (): void => {
  BasicCron({
    jobName: SERVER_ALERTS_STANDBY_JOB_NAME,
    options: {
      schedule: EVERY_MINUTE,
      runOnStartup: false,
    },
    runFunction: async (): Promise<void> => {
      await runServerAlertsStandby();
    },
  });
};
