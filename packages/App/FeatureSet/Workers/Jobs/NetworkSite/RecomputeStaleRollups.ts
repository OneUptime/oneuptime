import RunCron from "../../Utils/Cron";
import RunLockUnavailableError from "../../Utils/RunLockUnavailableError";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import OneUptimeDate from "Common/Types/Date";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import Semaphore, {
  SemaphoreLockTimeoutError,
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import NetworkSiteRollupQueue from "Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import ObjectID from "Common/Types/ObjectID";

/*
 * Cron backstop for the event-driven network-site rollup engine.
 *
 * Rollups are recomputed when something a site reads changes - a monitor's
 * status, a probe's poll verdict, a device added, archived, removed or
 * moved, a site moved - but the freshness fallback (a device with no
 * recorded poll outcome going stale) produces NO event: only the passage of
 * time changes the answer. Each rollup notes when that can next happen,
 * and this job rolls up the sites whose moment has come
 * (NetworkSite.nextRollupDueAt, NetworkSiteRollupDue, #12374), and every
 * site never rolled up. A site none of whose devices is on the fallback,
 * which is nearly every site, is due again only at its safety net - at
 * most NETWORK_SITE_ROLLUP_SAFETY_NET_IN_HOURS on, each site at a moment of
 * its own, so a quiet estate's sites come due a few a run - a backstop for
 * a change no event reported. It used to roll every site up again ten
 * minutes after its last rollup, almost always to the answer it already
 * had.
 *
 * The due sites are marked due for their projects' rollup jobs, which roll
 * them up a few seconds later (NetworkSiteRollupQueue) - each by itself,
 * not with the sites above it: a site above reads the same subtree, so it
 * is due by the same moment on its own, and is taken when it is. A quiet
 * estate's sweep no longer works out its root, over every device, each run.
 * Only that job rolls a project's sites up, one at a time per project, so
 * the sweep never rolls up a site while the job does (#12526): two rollups
 * of one site at once can both write its transition. The job rolls each
 * site up once however many marked it. The longest due go first and the
 * sweep is capped, so a large backlog (every site, just after an upgrade)
 * converges over a few runs instead of hammering the database in one.
 *
 * A project whose sites cannot be marked (the queue cannot take its job)
 * has them rolled up here, each by itself, as before the job existed.
 */
const MAX_SITES_PER_RUN: number = 500;

// Wall-clock budget of one sweep, mirrored by the job's own timeoutInMS.
const SWEEP_TIMEOUT_MINUTES: number = 4;

/*
 * How much of its time limit a sweep spends before it stops between sites,
 * leaving the site in flight room to finish before the limit.
 */
const SOFT_BUDGET_SHARE: number = 0.8;

/*
 * One sweep at a time (issue #8103).
 *
 * RunCron runs one copy of this job at a time across every worker replica
 * (CronLock), and the sweep stops between sites once its deadline has passed
 * - its time limit, or its lease lost. A sweep of 500 sites is several
 * queries per site, so that is what keeps a run inside its schedule.
 *
 * This Redis mutex is kept beside the lease for what the lease cannot cover.
 * The lease lapses half a minute past the time limit even while an await of
 * the run has not returned - a recompute stuck on a database lock - and the
 * next tick then selects THE SAME sites, because none of them has had
 * `nextRollupDueAt` moved on yet. Two runs recomputing the same site race the
 * timeline's close-open pair in NetworkSiteService.recomputeRollupForSite and
 * can leave two open rows for one transition, which no later run undoes.
 * redis-semaphore refreshes a held lock for as long as the run lasts, so an
 * overrunning sweep keeps the next one out; the timeout only bounds how long
 * a CRASHED worker's lock lingers.
 */
const SWEEP_LOCK_KEY: string = "NetworkSite:RecomputeStaleRollups";
const SWEEP_LOCK_NAMESPACE: string = "Workers.Cron";
const SWEEP_LOCK_TIMEOUT_MS: number = 5 * 60 * 1000;

RunCron(
  "NetworkSite:RecomputeStaleRollups",
  {
    schedule: EVERY_FIVE_MINUTE,
    runOnStartup: false,
    timeoutInMS: OneUptimeDate.convertMinutesToMilliseconds(
      SWEEP_TIMEOUT_MINUTES,
    ),
  },
  async (deadline: JobDeadline = JobDeadline.none()): Promise<void> => {
    /*
     * acquireAttemptsLimit: 1 — never queue behind the in-flight sweep. The
     * job re-runs every five minutes anyway; skipping is the correct
     * backpressure.
     */
    let mutex: SemaphoreMutex | null = null;

    try {
      mutex = await Semaphore.lock({
        key: SWEEP_LOCK_KEY,
        namespace: SWEEP_LOCK_NAMESPACE,
        lockTimeout: SWEEP_LOCK_TIMEOUT_MS,
        acquireAttemptsLimit: 1,
      });
    } catch (err) {
      if (err instanceof SemaphoreLockTimeoutError) {
        logger.debug(
          "NetworkSite:RecomputeStaleRollups - a sweep is already in flight. Skipping this tick.",
        );
        return;
      }

      // Valkey could not be asked: the run fails, and says why (#13050).
      throw new RunLockUnavailableError({
        jobName: "NetworkSite:RecomputeStaleRollups",
        lock: "the sweep lock",
        error: err,
      });
    }

    try {
      /*
       * The sites never rolled up first, then the longest due
       * (NetworkSiteService.findSitesDueForRollup).
       */
      const sitesToRecompute: Array<NetworkSite> =
        await NetworkSiteService.findSitesDueForRollup({
          limit: MAX_SITES_PER_RUN,
          now: OneUptimeDate.getCurrentDate(),
        });

      if (sitesToRecompute.length === 0) {
        return;
      }

      logger.debug(
        `RecomputeStaleRollups: recomputing ${sitesToRecompute.length} network site rollup(s) that are due.`,
      );

      /*
       * The deadline is what keeps the sweep inside its schedule on an estate
       * bigger than one run can cover: the run's own, which passes at its
       * time limit or when its lease is lost, and the soft budget before it.
       * Stopping early is safe and self correcting: nothing has been
       * half-written, and the sites left behind are still due - the longest
       * due of them first - so the next tick picks up where this one stopped.
       */
      const softBudgetEndsAt: number =
        Date.now() +
        OneUptimeDate.convertMinutesToMilliseconds(SWEEP_TIMEOUT_MINUTES) *
          SOFT_BUDGET_SHARE;

      const whyOutOfTime: () => string | null = (): string | null => {
        if (deadline.hasPassed()) {
          return "the run's deadline has passed";
        }

        return Date.now() > softBudgetEndsAt
          ? "out of time for this sweep"
          : null;
      };

      // Each project's sites, the longest due first, in the order the projects first come.
      const siteIdsByProject: Map<
        string,
        { projectId: ObjectID; siteIds: Array<ObjectID> }
      > = new Map();

      for (const site of sitesToRecompute) {
        if (!site.id || !site.projectId) {
          continue;
        }

        const projectKey: string = site.projectId.toString();
        const project: { projectId: ObjectID; siteIds: Array<ObjectID> } =
          siteIdsByProject.get(projectKey) || {
            projectId: site.projectId,
            siteIds: [],
          };

        project.siteIds.push(site.id);
        siteIdsByProject.set(projectKey, project);
      }

      /*
       * Marked due for the project's rollup job, each to be rolled up by
       * itself, one Valkey write and one queue add a project.
       */
      let markedDue: number = 0;
      const projectsNotMarked: Set<string> = new Set<string>();

      for (const [projectKey, project] of siteIdsByProject) {
        const outOfTime: string | null = whyOutOfTime();

        if (outOfTime) {
          logger.debug(
            `RecomputeStaleRollups: stopping after marking ${markedDue} of ${sitesToRecompute.length} site(s) due — ${outOfTime}. The rest are still due and lead the next one.`,
          );
          return;
        }

        if (await NetworkSiteRollupQueue.markDue({ ...project, alone: true })) {
          markedDue += project.siteIds.length;
        } else {
          projectsNotMarked.add(projectKey);
        }
      }

      /*
       * A site of a project whose sites could not be marked - or a site
       * with no project to mark it for - is rolled up here, each by itself,
       * the longest due first, as before the rollup job existed.
       */
      const sitesToRollUpHere: Array<NetworkSite> = sitesToRecompute.filter(
        (site: NetworkSite): boolean => {
          return (
            !site.projectId || projectsNotMarked.has(site.projectId.toString())
          );
        },
      );

      let recomputed: number = 0;

      for (const site of sitesToRollUpHere) {
        if (!site.id) {
          continue;
        }

        const outOfTime: string | null = whyOutOfTime();

        if (outOfTime) {
          logger.debug(
            `RecomputeStaleRollups: stopping after ${recomputed} of ${sitesToRollUpHere.length} site(s) — ${outOfTime}. The rest are still due and lead the next one.`,
          );
          break;
        }

        try {
          await NetworkSiteService.recomputeRollupForSite(site.id);
          recomputed++;
        } catch (error) {
          // One broken site must not starve the rest of the sweep.
          logger.error(
            `RecomputeStaleRollups: failed to recompute rollup for network site ${site.id.toString()}: ${error}`,
          );
        }
      }
    } finally {
      try {
        await Semaphore.release(mutex);
      } catch (err) {
        logger.error(
          `NetworkSite:RecomputeStaleRollups - Failed to release the sweep lock: ${err}`,
        );
      }
    }
  },
);
