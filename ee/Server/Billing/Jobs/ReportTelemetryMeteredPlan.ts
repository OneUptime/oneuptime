import RunCron from "App/FeatureSet/Workers/Utils/Cron";
import RunLockUnavailableError from "App/FeatureSet/Workers/Utils/RunLockUnavailableError";
import { EVERY_FIVE_MINUTE, EVERY_HOUR } from "Common/Utils/CronTime";
import {
  IsBillingEnabled,
  IsDevelopment,
} from "Common/Server/EnvironmentConfig";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import {
  ActiveMonitoringMeteredPlan,
  LogDataIngestMeteredPlan,
  MetricsDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  ProfilesDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
} from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import logger from "Common/Server/Utils/Logger";
import ObjectID from "Common/Types/ObjectID";
import OneUptimeDate from "Common/Types/Date";
import MeteredReportPass, {
  METERED_REPORT_JOB_NAME,
  METERED_REPORT_JOB_TIMEOUT_MS,
  MeteredReportPassRunSummary,
  ValkeyMeteredReportPassStore,
  countMeteredReportProjectsLeft,
  readMeteredReportProjectPage,
  reportMeteredPlansOfProject,
} from "../MeteredReportPass";
import MeteredReportVisits from "../MeteredReportVisits";
import PaymentProviderWritePacer from "../PaymentProviderWritePacer";

/*
 * Reports every project's metered usage to the payment provider: a pass over
 * every project, which this job's hourly runs carry on until it is done, and
 * a new pass each day once the last one is (MeteredReportPass says how).
 * Only the projects with something to report are visited; the others are
 * passed over (MeteredReportVisits says which).
 */

const DEFAULT_PROJECT_CONCURRENCY: number = 5;
const DEFAULT_STRIPE_PACING_MS: number = 100;

function getProjectConcurrency(): number {
  const configured: string | undefined =
    process.env["BILLING_METERED_REPORT_CONCURRENCY"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed > 0) {
      return parsed;
    }
  }

  if (process.env["NODE_ENV"] === "test") {
    return 1;
  }

  return DEFAULT_PROJECT_CONCURRENCY;
}

// The least time between two of the report's usage writes to Stripe.
function getStripePacingIntervalMs(): number {
  const configured: string | undefined =
    process.env["BILLING_STRIPE_MIN_INTERVAL_MS"];

  if (configured !== undefined && configured.trim() !== "") {
    const parsed: number = Number.parseInt(configured, 10);

    if (Number.isFinite(parsed) && parsed >= 0) {
      return parsed;
    }
  }

  if (process.env["NODE_ENV"] === "test") {
    return 0;
  }

  return DEFAULT_STRIPE_PACING_MS;
}

export const METERED_PLANS_IN_REPORT_ORDER: ReadonlyArray<ServerMeteredPlan> = [
  LogDataIngestMeteredPlan,
  MetricsDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  ActiveMonitoringMeteredPlan,
  ProfilesDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
];

/*
 * The run's own lock, held for as long as the run lasts. RunCron's lock
 * (CronLock) keeps one run at a time too, but it is given back half a minute
 * past the run's time limit even while a plan of the run is still staging or
 * charging. Both are check-then-write - the days with no usage row are read,
 * then staged; the unreported rows are read, charged, then marked - and the
 * next run starts at the project in flight, so two runs over it could stage
 * a day twice, or charge it twice. This lock is kept every 30 seconds while
 * the run lasts, and lapses five minutes after a worker that died stopped
 * keeping it. A run that loses it stops before its next plan.
 */
const LOCK_NAMESPACE: string = "Workers.Cron";
const LOCK_TIMEOUT_MS: number = OneUptimeDate.convertMinutesToMilliseconds(5);
const LOCK_REFRESH_INTERVAL_MS: number = 30 * 1000;

RunCron(
  METERED_REPORT_JOB_NAME,
  {
    schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_HOUR,
    runOnStartup: false,
    timeoutInMS: METERED_REPORT_JOB_TIMEOUT_MS,
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    if (!IsBillingEnabled) {
      logger.debug(
        `${METERED_REPORT_JOB_NAME} Billing is not enabled. Skipping job.`,
      );
      return;
    }

    let mutex: SemaphoreMutex;

    try {
      mutex = await Semaphore.lock({
        key: METERED_REPORT_JOB_NAME,
        namespace: LOCK_NAMESPACE,
        lockTimeout: LOCK_TIMEOUT_MS,
        acquireAttemptsLimit: 1,
        refreshInterval: LOCK_REFRESH_INTERVAL_MS,
        onLockLost: (err: Error): void => {
          logger.warn(
            `${METERED_REPORT_JOB_NAME}: lost the run's lock; the run stops before its next plan.`,
          );
          logger.warn(err);
        },
      });
    } catch (err) {
      if (err instanceof SemaphoreLockTimeoutError) {
        logger.debug(
          `${METERED_REPORT_JOB_NAME}: a run is already reporting usage; skipping this one.`,
        );
        return;
      }

      // Valkey could not be asked: the run fails, and says why (#13050).
      throw new RunLockUnavailableError({
        jobName: METERED_REPORT_JOB_NAME,
        lock: "the run's lock",
        error: err,
      });
    }

    try {
      const pacer: PaymentProviderWritePacer = new PaymentProviderWritePacer({
        minIntervalMs: getStripePacingIntervalMs(),
      });

      const summary: MeteredReportPassRunSummary = await MeteredReportPass.run({
        store: ValkeyMeteredReportPassStore,
        readProjectPage: readMeteredReportProjectPage,
        countProjectsLeft: countMeteredReportProjectsLeft,
        reportProject: (data: {
          projectId: ObjectID;
          shouldStop: () => boolean;
        }): Promise<boolean> => {
          return reportMeteredPlansOfProject({
            projectId: data.projectId,
            plans: METERED_PLANS_IN_REPORT_ORDER,
            shouldStop: data.shouldStop,
            beforeUsageWrite: (): Promise<void> => {
              return pacer.beforeWrite();
            },
          });
        },
        selectProjectsToVisit: (
          page: Array<ObjectID>,
        ): Promise<ReadonlySet<string>> => {
          return MeteredReportVisits.readProjectsToVisit(page);
        },
        // Its time limit ran out, or a lock was lost.
        mustStop: (): boolean => {
          return deadline.hasPassed() || !mutex.isAcquired;
        },
        concurrency: getProjectConcurrency(),
        startPassWhenDone: IsDevelopment,
      });

      logger.debug(
        `${METERED_REPORT_JOB_NAME}: ${summary.outcome}, ${summary.projectsReported} project(s) reported, ${summary.projectsPassedOver} passed over with nothing to report.`,
      );
    } catch (err) {
      logger.error(`${METERED_REPORT_JOB_NAME}: the run failed.`);
      throw err;
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (err) {
        // A failed release only means the lock lapses on its own.
        logger.error(
          `${METERED_REPORT_JOB_NAME}: could not release the run's lock.`,
        );
        logger.error(err);
      }
    }
  },
);
