import RunCron from "../../Utils/Cron";
import { EVERY_FIVE_MINUTE } from "Common/Utils/CronTime";
import OneUptimeDate from "Common/Types/Date";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import NetworkSiteService from "Common/Server/Services/NetworkSiteService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Semaphore, {
  SemaphoreMutex,
} from "Common/Server/Infrastructure/Semaphore";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import NetworkSiteRollupQueue from "Common/Server/Utils/NetworkSite/NetworkSiteRollupQueue";
import ObjectID from "Common/Types/ObjectID";

/*
 * Cron backstop for the event-driven network-site rollup engine.
 *
 * Rollups are normally recomputed when a monitor status change stamps a
 * device or when a device changes site, but the freshness fallback (a device
 * with no recorded poll outcome going stale) produces NO event — only the
 * passage of time changes the answer. This job sweeps sites whose rollup has
 * not run recently (or ever) so that drift is bounded.
 *
 * The stale sites are marked due for their projects' rollup jobs, which roll
 * them up, and the sites above them, a few seconds later
 * (NetworkSiteRollupQueue). Only that job rolls a project's sites up, one at
 * a time per project, so the sweep never rolls up a site while the job does
 * (#12526): two rollups of one site at once can both write its transition.
 * A stale ancestor matches the same query and is marked in the same sweep,
 * and the job rolls each site up once however many marked it. Oldest
 * rollups go first and the sweep is capped, so a large install converges
 * over a few runs instead of hammering the database in one.
 *
 * A project whose sites cannot be marked (the queue cannot take its job)
 * has them rolled up here, each by itself, as before the job existed.
 */
const STALE_AFTER_MINUTES: number = 10;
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
 * `lastRollupAt` stamped yet. Two runs recomputing the same site race the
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
      logger.debug(
        `NetworkSite:RecomputeStaleRollups - Could not acquire the sweep lock; a sweep is already in flight (or Redis is unavailable). Skipping this tick: ${err}`,
      );
      return;
    }

    try {
      /*
       * Sites that have NEVER been rolled up go first, and that ordering is
       * load-bearing.
       *
       * `lastRollupAt IS NULL` is a brand-new site, and Postgres sorts NULLs
       * LAST in an ascending order — so a plain `lastRollupAt ASC` put the
       * one site that has never had a verdict behind every site that merely
       * has an old one. Past MAX_SITES_PER_RUN stale sites, which is any real
       * estate, a new site would never reach the front of the queue and would
       * never get its first rollup at all.
       *
       * Two passes rather than one clever ORDER BY: the never-rolled-up set
       * is small and drains immediately, and each query keeps a shape the
       * `lastRollupAt` index can serve.
       */
      const neverRolledUp: Array<NetworkSite> = await NetworkSiteService.findBy(
        {
          query: {
            lastRollupAt: QueryHelper.isNull(),
          },
          select: {
            _id: true,
            projectId: true,
          },
          sort: {
            createdAt: SortOrder.Ascending,
          },
          limit: MAX_SITES_PER_RUN,
          skip: 0,
          props: {
            isRoot: true,
          },
        },
      );

      const remaining: number = MAX_SITES_PER_RUN - neverRolledUp.length;

      const staleSites: Array<NetworkSite> =
        remaining > 0
          ? await NetworkSiteService.findBy({
              query: {
                lastRollupAt: QueryHelper.lessThan(
                  OneUptimeDate.getSomeMinutesAgo(STALE_AFTER_MINUTES),
                ),
              },
              select: {
                _id: true,
                projectId: true,
              },
              sort: {
                lastRollupAt: SortOrder.Ascending,
              },
              limit: remaining,
              skip: 0,
              props: {
                isRoot: true,
              },
            })
          : [];

      const sitesToRecompute: Array<NetworkSite> = [
        ...neverRolledUp,
        ...staleSites,
      ];

      if (sitesToRecompute.length === 0) {
        return;
      }

      logger.debug(
        `RecomputeStaleRollups: recomputing ${sitesToRecompute.length} network site rollup(s) (${neverRolledUp.length} never rolled up).`,
      );

      /*
       * The deadline is what keeps the sweep inside its schedule on an estate
       * bigger than one run can cover: the run's own, which passes at its
       * time limit or when its lease is lost, and the soft budget before it.
       * Stopping early is safe and self correcting: nothing has been
       * half-written, and the sites left behind are still the oldest, so the
       * next tick picks up exactly where this one stopped.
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

      // Each project's sites, the oldest first, in the order the projects first come.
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

      // Marked due for the project's rollup job, one Valkey write and one queue add a project.
      let markedDue: number = 0;
      const projectsNotMarked: Set<string> = new Set<string>();

      for (const [projectKey, project] of siteIdsByProject) {
        const outOfTime: string | null = whyOutOfTime();

        if (outOfTime) {
          logger.debug(
            `RecomputeStaleRollups: stopping after marking ${markedDue} of ${sitesToRecompute.length} site(s) due — ${outOfTime}. The rest are still the oldest and lead the next one.`,
          );
          return;
        }

        if (await NetworkSiteRollupQueue.markDue(project)) {
          markedDue += project.siteIds.length;
        } else {
          projectsNotMarked.add(projectKey);
        }
      }

      /*
       * A site of a project whose sites could not be marked - or a site
       * with no project to mark it for - is rolled up here, each by itself,
       * the oldest first, as before the rollup job existed.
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
            `RecomputeStaleRollups: stopping after ${recomputed} of ${sitesToRollUpHere.length} site(s) — ${outOfTime}. The rest are still the oldest and lead the next one.`,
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
