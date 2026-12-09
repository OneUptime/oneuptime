import RunCron from "../../Utils/Cron";
import { forEachWithConcurrency } from "../../Utils/BatchedWork";
import CronRunReport from "../../Utils/CronRunReport";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import PartialEntity from "Common/Types/Database/PartialEntity";
import OneUptimeDate from "Common/Types/Date";
import ObjectID from "Common/Types/ObjectID";
import ProbeBehindUtil, {
  ProbeLateChecks,
  ProbeLateDevicePolls,
} from "Common/Types/Probe/ProbeBehind";
import MonitorProbeService from "Common/Server/Services/MonitorProbeService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ProbeService from "Common/Server/Services/ProbeService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import ProbeStatusMonitorEvaluator from "Common/Server/Utils/Monitor/ProbeStatusMonitorEvaluator";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";

const PROBE_BEHIND_WRITE_CONCURRENCY: number = 10;
const PROBE_BEHIND_BULK_CHUNK_SIZE: number = 500;

/*
 * SAYING WHEN A PROBE IS BEHIND: ITS MONITORS CHECKED, OR ITS NETWORK
 * DEVICES POLLED, LATER THAN THEIR INTERVAL (OneUptime issues #9488, #9499).
 *
 * Every minute, for every connected probe: when its longest-waiting check
 * was due, by the claim's own rule of what may be checked
 * (MonitorProbeService.getOldestWaitingCheckDueAt, one short index range
 * per probe), and the same for the network devices it polls
 * (NetworkDeviceService.getOldestWaitingPollDueAt); and from each, what
 * Types/Probe/ProbeBehind keeps on the probe - the first and the latest
 * reading that found a check, or a poll, waiting more than a minute past
 * its time, and when the longest-waiting one was due at the latest, so the
 * probe lists can say how far behind it is ("Behind by 15 minutes"). The
 * probe's page in the Dashboard, the probe lists, the Admin Dashboard's
 * OneUptime Health, Probe Status monitors and the master admins'
 * notifications read those.
 *
 * A probe that is not connected keeps nothing: Disconnected says more, and
 * a probe that comes back starts again from on time. Writes only what
 * changed, without hooks (no owner notification, no audit entry, no version
 * bump): bookkeeping nobody but OneUptime writes. A probe that falls behind
 * or catches up has the Probe Status monitors that watch it evaluated at
 * once (#9501), as a probe that connects or disconnects does.
 *
 * One read failing never costs the other: a probe whose device polls could
 * not be read this minute keeps what it had of them, and its monitors are
 * read all the same.
 */

export const PROBE_BEHIND_JOB_NAME: string = "Probe:UpdateBehind";

type ProbeWithLateWork = Pick<
  Probe,
  | "id"
  | "checksLateSince"
  | "checksLastLateAt"
  | "checksLastLateDueAt"
  | "devicePollsLateSince"
  | "devicePollsLastLateAt"
  | "devicePollsLastLateDueAt"
>;

/*
 * Each probe's longest-waiting due time, or null when the read failed: the
 * probes then keep what they had of that work this minute, and the run
 * ends as failed once the rest is done (#13052).
 */
const readOldestDueAt: (data: {
  work: string;
  read: () => Promise<Map<string, Date | null>>;
  report: CronRunReport;
}) => Promise<Map<string, Date | null> | null> = async (data: {
  work: string;
  read: () => Promise<Map<string, Date | null>>;
  report: CronRunReport;
}): Promise<Map<string, Date | null> | null> => {
  try {
    return await data.read();
  } catch (err) {
    logger.error(
      `${PROBE_BEHIND_JOB_NAME}: could not read how long the probes' ${data.work} have waited; they keep what they had until the next reading.`,
    );
    logger.error(err);
    data.report.failed(err);
    return null;
  }
};

const writeLateWork: (data: {
  probeId: ObjectID;
  lateChecks?: ProbeLateChecks | undefined;
  latePolls?: ProbeLateDevicePolls | undefined;
}) => Promise<void> = async (data: {
  probeId: ObjectID;
  lateChecks?: ProbeLateChecks | undefined;
  latePolls?: ProbeLateDevicePolls | undefined;
}): Promise<void> => {
  /*
   * Set by name: a null is how a time is cleared, and a model's Date
   * column is typed without one.
   */
  const update: PartialEntity<Probe> = {};

  if (data.lateChecks) {
    (update as Record<string, unknown>)["checksLateSince"] =
      data.lateChecks.checksLateSince;
    (update as Record<string, unknown>)["checksLastLateAt"] =
      data.lateChecks.checksLastLateAt;
    (update as Record<string, unknown>)["checksLastLateDueAt"] =
      data.lateChecks.checksLastLateDueAt;
  }

  if (data.latePolls) {
    (update as Record<string, unknown>)["devicePollsLateSince"] =
      data.latePolls.devicePollsLateSince;
    (update as Record<string, unknown>)["devicePollsLastLateAt"] =
      data.latePolls.devicePollsLastLateAt;
    (update as Record<string, unknown>)["devicePollsLastLateDueAt"] =
      data.latePolls.devicePollsLastLateDueAt;
  }

  await ProbeService.updateColumnsByIdWithoutHooks({
    id: data.probeId,
    data: update,
    skipUpdateDateColumn: true,
  });
};

interface PendingProbeLateWorkUpdate {
  probeId: ObjectID;
  lateChecks?: ProbeLateChecks | undefined;
  latePolls?: ProbeLateDevicePolls | undefined;
  notifyWatchers?: boolean | undefined;
}

const getProbeRawQueryRunner: () =>
  | ((sql: string, params?: Array<unknown>) => Promise<unknown>)
  | null = ():
  | ((sql: string, params?: Array<unknown>) => Promise<unknown>)
  | null => {
  try {
    if (typeof ProbeService.getRepository === "function") {
      const repo: ReturnType<typeof ProbeService.getRepository> =
        ProbeService.getRepository();
      if (repo?.manager && typeof repo.manager.query === "function") {
        return repo.manager.query.bind(repo.manager);
      }
    }
  } catch {
    // Database not connected (e.g., unit tests mocking updateColumnsByIdWithoutHooks).
  }

  return null;
};

/*
 * Bulk-writes changed Probe late-work columns in a single SQL UPDATE FROM
 * unnest(...) per chunk (zero hooks, preserving updatedAt) instead of N
 * sequential per-probe UPDATE statements (#11746). Falls back cleanly to
 * bounded-concurrency per-probe writes when a raw query runner is unavailable
 * or the bulk write fails, preserving per-probe failure isolation.
 */
const writeLateWorkBatch: (data: {
  updates: Array<PendingProbeLateWorkUpdate>;
  errorVerb: "keep" | "clear";
  report: CronRunReport;
}) => Promise<Set<string>> = async (data: {
  updates: Array<PendingProbeLateWorkUpdate>;
  errorVerb: "keep" | "clear";
  report: CronRunReport;
}): Promise<Set<string>> => {
  const succeededIds: Set<string> = new Set<string>();

  if (data.updates.length === 0) {
    return succeededIds;
  }

  const queryRunner:
    | ((sql: string, params?: Array<unknown>) => Promise<unknown>)
    | null = getProbeRawQueryRunner();

  if (queryRunner) {
    try {
      for (
        let start: number = 0;
        start < data.updates.length;
        start += PROBE_BEHIND_BULK_CHUNK_SIZE
      ) {
        const chunk: Array<PendingProbeLateWorkUpdate> = data.updates.slice(
          start,
          start + PROBE_BEHIND_BULK_CHUNK_SIZE,
        );

        const ids: Array<string> = [];
        const updateChecks: Array<boolean> = [];
        const checksLateSince: Array<Date | null> = [];
        const checksLastLateAt: Array<Date | null> = [];
        const checksLastLateDueAt: Array<Date | null> = [];
        const updatePolls: Array<boolean> = [];
        const devicePollsLateSince: Array<Date | null> = [];
        const devicePollsLastLateAt: Array<Date | null> = [];
        const devicePollsLastLateDueAt: Array<Date | null> = [];

        for (const item of chunk) {
          ids.push(item.probeId.toString());
          updateChecks.push(Boolean(item.lateChecks));
          checksLateSince.push(item.lateChecks?.checksLateSince ?? null);
          checksLastLateAt.push(item.lateChecks?.checksLastLateAt ?? null);
          checksLastLateDueAt.push(
            item.lateChecks?.checksLastLateDueAt ?? null,
          );
          updatePolls.push(Boolean(item.latePolls));
          devicePollsLateSince.push(
            item.latePolls?.devicePollsLateSince ?? null,
          );
          devicePollsLastLateAt.push(
            item.latePolls?.devicePollsLastLateAt ?? null,
          );
          devicePollsLastLateDueAt.push(
            item.latePolls?.devicePollsLastLateDueAt ?? null,
          );
        }

        await queryRunner(
          `UPDATE "Probe" AS p
           SET "checksLateSince" = CASE WHEN u."updateChecks" THEN u."checksLateSince" ELSE p."checksLateSince" END,
               "checksLastLateAt" = CASE WHEN u."updateChecks" THEN u."checksLastLateAt" ELSE p."checksLastLateAt" END,
               "checksLastLateDueAt" = CASE WHEN u."updateChecks" THEN u."checksLastLateDueAt" ELSE p."checksLastLateDueAt" END,
               "devicePollsLateSince" = CASE WHEN u."updatePolls" THEN u."devicePollsLateSince" ELSE p."devicePollsLateSince" END,
               "devicePollsLastLateAt" = CASE WHEN u."updatePolls" THEN u."devicePollsLastLateAt" ELSE p."devicePollsLastLateAt" END,
               "devicePollsLastLateDueAt" = CASE WHEN u."updatePolls" THEN u."devicePollsLastLateDueAt" ELSE p."devicePollsLastLateDueAt" END
           FROM unnest(
             $1::uuid[],
             $2::boolean[],
             $3::timestamptz[],
             $4::timestamptz[],
             $5::timestamptz[],
             $6::boolean[],
             $7::timestamptz[],
             $8::timestamptz[],
             $9::timestamptz[]
           ) AS u(
             "_id",
             "updateChecks",
             "checksLateSince",
             "checksLastLateAt",
             "checksLastLateDueAt",
             "updatePolls",
             "devicePollsLateSince",
             "devicePollsLastLateAt",
             "devicePollsLastLateDueAt"
           )
           WHERE p."_id" = u."_id"
             AND p."deletedAt" IS NULL`,
          [
            ids,
            updateChecks,
            checksLateSince,
            checksLastLateAt,
            checksLastLateDueAt,
            updatePolls,
            devicePollsLateSince,
            devicePollsLastLateAt,
            devicePollsLastLateDueAt,
          ],
        );

        for (const item of chunk) {
          succeededIds.add(item.probeId.toString());
        }
      }

      data.report.partial({
        failed: 0,
        done: succeededIds.size,
        what: "probes",
      });

      return succeededIds;
    } catch (err) {
      logger.error(
        `${PROBE_BEHIND_JOB_NAME}: bulk update failed while attempting to ${data.errorVerb} probe behind status; falling back to per-probe updates.`,
      );
      logger.error(err);
    }
  }

  /*
   * The probes the bulk update wrote before it failed are counted with the
   * ones written one at a time below, so that a run says how many of all the
   * probes it wrote failed.
   */
  data.report.partial({
    failed: 0,
    done: succeededIds.size,
    what: "probes",
  });

  const remaining: Array<PendingProbeLateWorkUpdate> = data.updates.filter(
    (item: PendingProbeLateWorkUpdate): boolean => {
      return !succeededIds.has(item.probeId.toString());
    },
  );

  await forEachWithConcurrency<PendingProbeLateWorkUpdate>({
    items: remaining,
    concurrency: PROBE_BEHIND_WRITE_CONCURRENCY,
    // A probe whose write failed fails the run, once the others are written (#13052).
    report: data.report,
    what: "probes",
    work: async (item: PendingProbeLateWorkUpdate): Promise<void> => {
      await writeLateWork({
        probeId: item.probeId,
        lateChecks: item.lateChecks,
        latePolls: item.latePolls,
      });
      succeededIds.add(item.probeId.toString());
    },
    onError: (item: PendingProbeLateWorkUpdate, err: unknown): void => {
      logger.error(
        `${PROBE_BEHIND_JOB_NAME}: could not ${data.errorVerb} whether probe ${item.probeId.toString()} is behind; the next reading tries again.`,
      );
      logger.error(err);
    },
  });

  return succeededIds;
};

/*
 * Keyset-paginate Probe rows past LIMIT_MAX so deployments with >1,000 probes
 * never drop trailing probes (#11746).
 */
const forEachProbePage: (data: {
  baseQuery: Query<Probe>;
  select: Select<Probe>;
  onPage: (probes: Array<ProbeWithLateWork>) => Promise<void>;
}) => Promise<void> = async (data: {
  baseQuery: Query<Probe>;
  select: Select<Probe>;
  onPage: (probes: Array<ProbeWithLateWork>) => Promise<void>;
}): Promise<void> => {
  let cursor: ObjectID | null = null;

  for (;;) {
    const query: Query<Probe> = cursor
      ? {
          ...data.baseQuery,
          _id: QueryHelper.greaterThan(cursor),
        }
      : data.baseQuery;

    const page: Array<ProbeWithLateWork> = await ProbeService.findBy({
      query: query,
      select: data.select,
      sort: {
        _id: SortOrder.Ascending,
      },
      skip: 0,
      limit: LIMIT_MAX,
      props: {
        isRoot: true,
      },
    });

    if (page.length === 0) {
      break;
    }

    await data.onPage(page);

    if (page.length < LIMIT_MAX) {
      break;
    }

    const lastId: ObjectID | null | undefined = page[page.length - 1]?.id;
    if (!lastId || (cursor && lastId.toString() <= cursor.toString())) {
      break;
    }
    cursor = lastId;
  }
};

export const updateProbesBehind: (options?: {
  now?: Date | undefined;
  // The run's report, as RunCron hands it to the run function.
  report?: CronRunReport | undefined;
}) => Promise<void> = async (options?: {
  now?: Date | undefined;
  report?: CronRunReport | undefined;
}): Promise<void> => {
  const now: Date = options?.now || OneUptimeDate.getCurrentDate();
  const report: CronRunReport = options?.report || new CronRunReport();

  await forEachProbePage({
    baseQuery: {
      connectionStatus: ProbeConnectionStatus.Connected,
    },
    select: {
      _id: true,
      checksLateSince: true,
      checksLastLateAt: true,
      checksLastLateDueAt: true,
      devicePollsLateSince: true,
      devicePollsLastLateAt: true,
      devicePollsLastLateDueAt: true,
    },
    onPage: async (connected: Array<ProbeWithLateWork>): Promise<void> => {
      const probeIds: Array<ObjectID> = connected
        .map((probe: ProbeWithLateWork): ObjectID | undefined => {
          return probe.id || undefined;
        })
        .filter((id: ObjectID | undefined): id is ObjectID => {
          return Boolean(id);
        });

      const oldestCheckDueAt: Map<string, Date | null> | null =
        probeIds.length > 0
          ? await readOldestDueAt({
              work: "monitor checks",
              report: report,
              read: (): Promise<Map<string, Date | null>> => {
                return MonitorProbeService.getOldestWaitingCheckDueAt({
                  probeIds: probeIds,
                  dueAt: now,
                });
              },
            })
          : new Map<string, Date | null>();

      const oldestPollDueAt: Map<string, Date | null> | null =
        probeIds.length > 0
          ? await readOldestDueAt({
              work: "network device polls",
              report: report,
              read: (): Promise<Map<string, Date | null>> => {
                return NetworkDeviceService.getOldestWaitingPollDueAt({
                  probeIds: probeIds,
                  dueAt: now,
                });
              },
            })
          : new Map<string, Date | null>();

      const pendingUpdates: Array<PendingProbeLateWorkUpdate> = [];

      for (const probe of connected) {
        if (!probe.id) {
          continue;
        }

        const probeId: string = probe.id.toString();

        const lateChecks: ProbeLateChecks | undefined = oldestCheckDueAt
          ? ProbeBehindUtil.next({
              state: probe,
              isLate: ProbeBehindUtil.isCheckLate({
                oldestDueAt: oldestCheckDueAt.get(probeId),
                now: now,
              }),
              now: now,
              oldestDueAt: oldestCheckDueAt.get(probeId),
            })
          : undefined;

        const latePolls: ProbeLateDevicePolls | undefined = oldestPollDueAt
          ? ProbeBehindUtil.lateChecksAsDevicePolls(
              ProbeBehindUtil.next({
                state: ProbeBehindUtil.devicePollsAsLateChecks(probe),
                isLate: ProbeBehindUtil.isCheckLate({
                  oldestDueAt: oldestPollDueAt.get(probeId),
                  now: now,
                }),
                now: now,
                oldestDueAt: oldestPollDueAt.get(probeId),
              }),
            )
          : undefined;

        const haveChecksChanged: boolean = Boolean(
          lateChecks && ProbeBehindUtil.hasChanged(probe, lateChecks),
        );
        const havePollsChanged: boolean = Boolean(
          latePolls && ProbeBehindUtil.hasDevicePollsChanged(probe, latePolls),
        );

        if (!haveChecksChanged && !havePollsChanged) {
          continue;
        }

        const wasBehind: boolean = ProbeBehindUtil.isProbeBehind(probe);
        const isBehind: boolean = ProbeBehindUtil.isProbeBehind({
          ...probe,
          ...(haveChecksChanged ? lateChecks : {}),
          ...(havePollsChanged ? latePolls : {}),
        });

        pendingUpdates.push({
          probeId: probe.id,
          lateChecks: haveChecksChanged ? lateChecks : undefined,
          latePolls: havePollsChanged ? latePolls : undefined,
          notifyWatchers: wasBehind !== isBehind,
        });
      }

      const succeededIds: Set<string> = await writeLateWorkBatch({
        updates: pendingUpdates,
        errorVerb: "keep",
        report: report,
      });

      const watchersToNotify: Array<ObjectID> = pendingUpdates
        .filter((item: PendingProbeLateWorkUpdate): boolean => {
          return (
            Boolean(item.notifyWatchers) &&
            succeededIds.has(item.probeId.toString())
          );
        })
        .map((item: PendingProbeLateWorkUpdate): ObjectID => {
          return item.probeId;
        });

      /*
       * Fell behind, or caught up: the Probe Status monitors watching it are
       * judged now, not up to a minute from now (never throws).
       */
      if (watchersToNotify.length > 0) {
        await forEachWithConcurrency<ObjectID>({
          items: watchersToNotify,
          concurrency: PROBE_BEHIND_WRITE_CONCURRENCY,
          report: report,
          what: "Probe Status monitor evaluations",
          work: async (probeId: ObjectID): Promise<void> => {
            await ProbeStatusMonitorEvaluator.evaluateMonitorsWatchingProbe(
              probeId,
            );
          },
        });
      }
    },
  });

  // Not connected: nothing kept, of either.
  const disconnected: Map<string, ObjectID> = new Map<string, ObjectID>();

  for (const column of ["checksLateSince", "devicePollsLateSince"] as const) {
    await forEachProbePage({
      baseQuery: {
        connectionStatus: QueryHelper.notInOrNull([
          ProbeConnectionStatus.Connected,
        ]),
        [column]: QueryHelper.notNull(),
      },
      select: {
        _id: true,
      },
      onPage: async (probes: Array<ProbeWithLateWork>): Promise<void> => {
        for (const probe of probes) {
          if (probe.id) {
            disconnected.set(probe.id.toString(), probe.id);
          }
        }
      },
    });
  }

  if (disconnected.size > 0) {
    const clearUpdates: Array<PendingProbeLateWorkUpdate> = Array.from(
      disconnected.values(),
    ).map((probeId: ObjectID): PendingProbeLateWorkUpdate => {
      return {
        probeId: probeId,
        lateChecks: ProbeBehindUtil.cleared(),
        latePolls: ProbeBehindUtil.clearedDevicePolls(),
      };
    });

    await writeLateWorkBatch({
      updates: clearUpdates,
      errorVerb: "clear",
      report: report,
    });
  }
};

RunCron(
  PROBE_BEHIND_JOB_NAME,
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    await updateProbesBehind({ report: report });
  },
);
