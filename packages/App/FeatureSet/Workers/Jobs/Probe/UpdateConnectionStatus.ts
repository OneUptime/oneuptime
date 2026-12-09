import RunCron from "../../Utils/Cron";
import ProbeConnectionDowntimeGrace from "../../Utils/ProbeConnectionDowntimeGrace";
import { forEachWithConcurrency } from "../../Utils/BatchedWork";
import CronRunReport from "../../Utils/CronRunReport";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import ObjectID from "Common/Types/ObjectID";
import ProbeService from "Common/Server/Services/ProbeService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";

const PROBE_STATUS_FLIP_CONCURRENCY: number = 10;

async function findAllProbesPaginated(
  baseQuery: Query<Probe>,
): Promise<Array<Probe>> {
  const results: Array<Probe> = [];
  let cursor: ObjectID | null = null;

  for (;;) {
    const query: Query<Probe> = cursor
      ? {
          ...baseQuery,
          _id: QueryHelper.greaterThan(cursor),
        }
      : baseQuery;

    const page: Array<Probe> = await ProbeService.findBy({
      query: query,
      select: {
        _id: true,
        projectId: true,
      },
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

    results.push(...page);

    if (page.length < LIMIT_MAX) {
      break;
    }

    const lastId: ObjectID | null | undefined = page[page.length - 1]?.id;
    if (!lastId || (cursor && lastId.toString() <= cursor.toString())) {
      break;
    }
    cursor = lastId;
  }

  return results;
}

/*
 * Staleness cutoff, chosen for exact parity with the historical in-process
 * check `OneUptimeDate.getDifferenceInMinutes(now, lastAlive) > 2`:
 * moment's diff-in-minutes truncates, so "difference > 2 minutes" was only
 * true once a probe was >= 3 whole minutes stale. The SQL predicate
 * `lastAlive <= now - 3 minutes` flips at exactly the same instant.
 */
const STALE_CUTOFF_IN_MINUTES: number = 3;

/*
 * After a gap in the ticks (the app was down), no probe is marked
 * Disconnected until one full cutoff has passed: silence while OneUptime
 * itself was not listening says nothing about the probe. See
 * ProbeConnectionDowntimeGrace.
 */
const downtimeGrace: ProbeConnectionDowntimeGrace =
  new ProbeConnectionDowntimeGrace(STALE_CUTOFF_IN_MINUTES);

type FlipCandidate = {
  probe: Probe;
  newStatus: ProbeConnectionStatus;
};

RunCron(
  "Probe:UpdateConnectionStatus",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    logger.debug("Checking Probe:UpdateConnectionStatus", {
      service: "workers",
    });

    /*
     * Three minutes of silence while OneUptime was receiving (issue #2825).
     * The grace below covers the ticks themselves stopping; this also covers
     * OneUptime's ingress being down while the workers kept ticking (the app
     * pods of a split deployment), and its ingest queue running behind. With
     * no such time it is exactly three minutes ago.
     */
    const staleCutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: STALE_CUTOFF_IN_MINUTES,
    });

    /*
     * Fetch ONLY the probes whose stored status disagrees with what their
     * lastAlive implies, instead of every probe row in the system every
     * minute. On a steady-state deployment both queries return zero rows —
     * the common case costs two indexed-predicate SELECTs and nothing else.
     *
     * A NULL connectionStatus (probe that never had one stamped) counts as
     * "disagrees" for both directions, mirroring the old in-process
     * comparison `probe.connectionStatus !== computedStatus`. The
     * notify-owners hook (ProbeService.onBeforeUpdate) independently skips
     * NULL→anything transitions, so no extra notifications are introduced.
     */
    const canMarkProbesDisconnected: boolean =
      await downtimeGrace.canMarkProbesDisconnected();

    if (!canMarkProbesDisconnected) {
      logger.debug(
        "Probe:UpdateConnectionStatus is in its post-downtime grace period - not marking any probe Disconnected yet",
        { service: "workers" },
      );
    }

    const toDisconnect: Array<Probe> = canMarkProbesDisconnected
      ? await findAllProbesPaginated({
          // Stale OR never seen at all.
          lastAlive: QueryHelper.lessThanEqualToOrNull(staleCutoff),
          connectionStatus: QueryHelper.notInOrNull([
            ProbeConnectionStatus.Disconnected,
          ]),
        })
      : [];

    const toConnect: Array<Probe> = await findAllProbesPaginated({
      lastAlive: QueryHelper.greaterThan(staleCutoff),
      connectionStatus: QueryHelper.notInOrNull([
        ProbeConnectionStatus.Connected,
      ]),
    });

    /*
     * A probe can appear in BOTH lists in one narrow case: its
     * connectionStatus is NULL (matches neither notInOrNull filter) and a
     * heartbeat landed between the two SELECTs, moving it from stale to
     * fresh. The connect query ran later, so its verdict is the fresher
     * one — drop the disconnect flip rather than writing both.
     */
    const toConnectIds: Set<string> = new Set(
      toConnect.map((probe: Probe) => {
        return probe.id?.toString() || "";
      }),
    );

    const flips: Array<FlipCandidate> = [
      ...toDisconnect
        .filter((probe: Probe) => {
          return !toConnectIds.has(probe.id?.toString() || "");
        })
        .map((probe: Probe) => {
          return {
            probe,
            newStatus: ProbeConnectionStatus.Disconnected,
          };
        }),
      ...toConnect.map((probe: Probe) => {
        return {
          probe,
          newStatus: ProbeConnectionStatus.Connected,
        };
      }),
    ];

    if (flips.length === 0) {
      return;
    }

    logger.debug(
      `Found ${toDisconnect.length} probe(s) to mark Disconnected and ${toConnect.length} to mark Connected`,
      { service: "workers" },
    );

    await forEachWithConcurrency<FlipCandidate>({
      items: flips,
      concurrency: PROBE_STATUS_FLIP_CONCURRENCY,
      // A probe left with the wrong status fails the run (#13052).
      report: report,
      what: "probe status changes",
      work: async (flip: FlipCandidate): Promise<void> => {
        if (!flip.probe.id) {
          return;
        }

        /*
         * Full-pipeline update on purpose: the status flip is what fires
         * ProbeService's hooks (owner notifications, monitor status
         * refresh). Those hooks are the expensive part, which is exactly
         * why the queries above make sure this only ever runs for probes
         * that actually changed state.
         */
        await ProbeService.updateOneById({
          id: flip.probe.id,
          data: {
            connectionStatus: flip.newStatus,
          },
          props: {
            isRoot: true,
          },
        });
      },
      onError: (flip: FlipCandidate, error: unknown): void => {
        logger.error(
          `Probe:UpdateConnectionStatus: could not mark probe ${flip.probe.id?.toString()} ${flip.newStatus}; the next run tries again.`,
          {
            service: "workers",
            projectId: flip.probe.projectId?.toString(),
          },
        );
        logger.error(error, {
          service: "workers",
          projectId: flip.probe.projectId?.toString(),
        });
      },
    });
  },
);
