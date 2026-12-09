import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import RunLockUnavailableError from "../../Utils/RunLockUnavailableError";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import OneUptimeDate from "Common/Types/Date";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import NetworkDeviceDiscoveryScan from "Common/Models/DatabaseModels/NetworkDeviceDiscoveryScan";
import NetworkDeviceDiscoveryScanService from "Common/Server/Services/NetworkDeviceDiscoveryScanService";
import NetworkDeviceAutoImportRuleEngineService, {
  AUTO_IMPORT_SWEEP_LOCK_KEY,
  AUTO_IMPORT_SWEEP_LOCK_NAMESPACE,
  AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS,
  ExistingHostnamesByProjectId,
  ExistingMonitorsByProjectId,
  ImportAttemptBudgetsByProjectId,
} from "Common/Server/Services/NetworkDeviceAutoImportRuleEngineService";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { DISCOVERY_SCAN_IMPORTABLE_STATUSES } from "Common/Utils/NetworkDiscovery/DiscoveryScanStatus";
import { AutoImportRuleRunResult } from "Common/Types/NetworkAutomation/RuleRunResult";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";

/*
 * The automatic half of network device auto-import rules (issue #3378).
 *
 * The probe-ingest result endpoint stores a scan's discovered hosts and
 * clears the scan's autoImportProcessedAt marker in the same write; this job
 * sweeps every minute for scans whose marker is NULL and hands each to the
 * rule engine, which imports what the project's rules claim and stamps the
 * marker behind a compare-and-set on the run state it read. Scans in
 * rule-less projects are stamped without importing, so unprocessed results
 * can never accumulate and mass-import months later when a project writes
 * its first rule.
 *
 * "Scans" here means finished AND running ones
 * (DISCOVERY_SCAN_IMPORTABLE_STATUSES). A sweep reports its progress every
 * 30 seconds, with the hosts it has found whenever they changed, and each
 * report that carries hosts clears the marker (one of progress alone does
 * not: issue #12375). So a long scan feeds this job in batches rather than in
 * one lump at the end — which is the whole of OneUptime issue #3599: 527
 * already-discovered switches were unimportable for a day because the sweep
 * that found them had not finished.
 *
 * Evaluation deliberately does NOT run inside the ingest request: importing
 * hundreds of devices is minutes of paced work, the probe synchronously
 * waits on that response, and a process restart mid-run would lose the work
 * silently. Here, a crashed pass simply leaves the marker NULL and the next
 * tick resumes — device creation is idempotent per (project, address), so
 * resuming re-creates nothing.
 */

// Wall-clock budget of one sweep, mirrored by the job's own timeoutInMS.
const SWEEP_TIMEOUT_MINUTES: number = 10;

/*
 * One engine writer at a time (issue #8103).
 *
 * RunCron runs one copy of this job at a time across every worker replica
 * (CronLock), and the sweep stops between scans once its deadline has passed
 * - its time limit, or its lease lost - leaving the scans it did not reach
 * marker-NULL for the next tick, which resumes them (device creation is
 * idempotent per project and address).
 *
 * The sweep still takes this Redis mutex, for what the lease does not
 * serialize. The manual Run Now path, an API request rather than a run of
 * this job, takes the same lock for its real runs: two writers over the same
 * marker-NULL scan race the engine's check-then-create idempotency into
 * duplicate devices, sweep against Run Now as much as sweep against sweep.
 * That is also why the lock identity lives on the ENGINE
 * (AUTO_IMPORT_SWEEP_LOCK_*), so the two can never drift apart. And the lease
 * lapses half a minute past the time limit even while an import of the run
 * has not returned, where redis-semaphore refreshes this lock for as long as
 * the run lasts; its timeout only bounds how long a CRASHED worker's lock
 * lingers.
 */

RunCron(
  "NetworkDeviceDiscovery:ProcessAutoImportRules",
  {
    schedule: EVERY_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      SWEEP_TIMEOUT_MINUTES,
    ),
  },
  async (
    deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    /*
     * acquireAttemptsLimit: 1 — never queue behind the in-flight sweep. The
     * job re-runs every minute anyway; skipping is the correct backpressure.
     */
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: AUTO_IMPORT_SWEEP_LOCK_KEY,
        namespace: AUTO_IMPORT_SWEEP_LOCK_NAMESPACE,
        lockTimeout: AUTO_IMPORT_SWEEP_LOCK_TIMEOUT_MS,
        acquireAttemptsLimit: 1,
      });
    } catch (err) {
      if (err instanceof SemaphoreLockTimeoutError) {
        logger.debug(
          "NetworkDeviceDiscovery:ProcessAutoImportRules - a sweep (or Run Now) is already in flight. Skipping this tick.",
        );
        return;
      }

      // Valkey could not be asked: the run fails, and says why (#13050).
      throw new RunLockUnavailableError({
        jobName: "NetworkDeviceDiscovery:ProcessAutoImportRules",
        lock: "the auto-import engine's lock",
        error: err,
      });
    }

    try {
      /*
       * Minimal columns only: discoveredDevices is multi-megabyte jsonb on
       * big sweeps, and this snapshot spans every unprocessed scan across
       * every project. The engine re-reads each scan in full — and
       * re-checks its status and marker on that fresh read, since this
       * snapshot ages while earlier scans are processed.
       */
      const unprocessedScans: Array<NetworkDeviceDiscoveryScan> =
        await NetworkDeviceDiscoveryScanService.findBy({
          query: {
            /*
             * A scan that is STILL SWEEPING counts, not only a finished one.
             * The probe uploads what it has found every 30 seconds now, and
             * each upload clears the marker below — so the hosts a long sweep
             * has already confirmed are importable within a minute of being
             * found instead of waiting for the whole range (OneUptime issue
             * #3599, and the 24-hour sweep of #3598 that made it matter).
             */
            status: QueryHelper.any(DISCOVERY_SCAN_IMPORTABLE_STATUSES),
            autoImportProcessedAt: QueryHelper.isNull(),
          },
          select: {
            _id: true,
            projectId: true,
          },
          /*
           * Oldest results first, so under a backlog (worker outage, first
           * deploy) the freshness horizon retires stale scans before newer
           * results wait behind them. A scan that is still sweeping has no
           * completedAt and Postgres orders NULLs last under ASC, which is
           * where it belongs: a finished result is final, a running one will
           * be offered again in a minute.
           */
          sort: {
            completedAt: SortOrder.Ascending,
          },
          limit: LIMIT_MAX,
          skip: 0,
          props: {
            isRoot: true,
          },
        });

      if (unprocessedScans.length === 0) {
        return;
      }

      /*
       * Shared across the whole sweep: a device created from one scan must
       * read as registered when an overlapping scan reports the same
       * address moments later.
       */
      const existingHostnamesByProjectId: ExistingHostnamesByProjectId =
        new Map();
      const existingMonitorsByProjectId: ExistingMonitorsByProjectId =
        new Map();
      const attemptBudgetsByProjectId: ImportAttemptBudgetsByProjectId =
        new Map();
      const cappedProjectIds: Set<string> = new Set();

      let scansReached: number = 0;
      // The scans whose import threw, and the first of their errors.
      let scansFailed: number = 0;
      let firstScanError: unknown = undefined;

      for (const scan of unprocessedScans) {
        /*
         * Between scans, never inside one: an import in flight finishes, and
         * the scans not reached keep their NULL marker for the next tick.
         */
        if (deadline.hasPassed()) {
          logger.debug(
            `NetworkDeviceDiscovery:ProcessAutoImportRules - the run's deadline has passed; stopping after ${scansReached} of ${unprocessedScans.length} scan(s). The next tick resumes the other ${unprocessedScans.length - scansReached}.`,
          );
          break;
        }

        scansReached++;

        const projectId: string = scan.projectId?.toString() || "";

        /*
         * Device and active-monitor caps are per project per sweep, not per
         * scan. Once one scan reaches either cap, leave the rest of that
         * project's markers untouched for the next tick while still serving
         * other projects in this sweep.
         */
        if (projectId && cappedProjectIds.has(projectId)) {
          continue;
        }

        try {
          const result: AutoImportRuleRunResult | null =
            await NetworkDeviceAutoImportRuleEngineService.processCompletedScan(
              {
                scanId: scan.id!,
                existingHostnamesByProjectId: existingHostnamesByProjectId,
                existingMonitorsByProjectId: existingMonitorsByProjectId,
                attemptBudgetsByProjectId: attemptBudgetsByProjectId,
              },
            );

          if (result?.isTruncated && projectId) {
            cappedProjectIds.add(projectId);
          }

          if (
            result &&
            (result.devicesCreated > 0 ||
              result.devicesFailed > 0 ||
              result.monitorsCreated > 0 ||
              result.monitorsFailed > 0)
          ) {
            logger.info(
              `NetworkDeviceDiscovery:ProcessAutoImportRules - scan ${scan.id?.toString()}: ${result.devicesCreated} device(s) auto-imported, ${result.hostsSkippedAlreadyRegistered} already registered, ${result.hostsExcluded} excluded, ${result.devicesFailed} device import(s) failed; ${result.monitorsCreated} active monitor(s) created, ${result.monitorsSkippedAlreadyExisting} requested monitor(s) skipped because monitoring already existed, ${result.monitorsSkippedUnsupportedHost} requested monitor(s) unsupported, ${result.monitorsFailed} monitor create(s) failed${
                result.isTruncated
                  ? "; capped — the next tick will resume this scan"
                  : ""
              }.`,
              { projectId: scan.projectId?.toString() } as LogAttributes,
            );
          } else if (
            result &&
            (result.hostsSkippedAlreadyRegistered > 0 ||
              result.hostsExcluded > 0 ||
              result.monitorsSkippedAlreadyExisting > 0 ||
              result.monitorsSkippedUnsupportedHost > 0)
          ) {
            logger.debug(
              `NetworkDeviceDiscovery:ProcessAutoImportRules - scan ${scan.id?.toString()} required no writes: ${result.hostsSkippedAlreadyRegistered} host(s) already registered, ${result.hostsExcluded} excluded, ${result.monitorsSkippedAlreadyExisting} requested monitor(s) already covered, ${result.monitorsSkippedUnsupportedHost} requested monitor(s) unsupported.`,
              { projectId: scan.projectId?.toString() } as LogAttributes,
            );
          }
        } catch (err) {
          /*
           * One bad scan must never abort the whole sweep: it keeps its
           * marker, is tried again next tick, and the run ends as failed
           * once every other scan was worked on (#13052). A device or a
           * monitor the import could not create is not the run's failure:
           * the rule's run records it, with why.
           */
          if (scansFailed === 0) {
            firstScanError = err;
          }

          scansFailed++;
          logger.error(
            `NetworkDeviceDiscovery:ProcessAutoImportRules - Error processing scan ${scan.id?.toString()}: ${err}`,
            { projectId: scan.projectId?.toString() } as LogAttributes,
          );
        }
      }

      report.partial({
        failed: scansFailed,
        done: scansReached - scansFailed,
        what: "discovery scans",
        error: firstScanError,
      });
    } finally {
      /*
       * Released in `finally` so a throw anywhere in the sweep frees the
       * lock for the next tick instead of wedging the job until the lock
       * times out.
       */
      try {
        await Semaphore.release(mutex);
      } catch (err) {
        logger.error(
          `NetworkDeviceDiscovery:ProcessAutoImportRules - Error releasing the sweep lock: ${err}`,
        );
      }
    }
  },
);
