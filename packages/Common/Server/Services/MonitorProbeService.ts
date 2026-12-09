import ObjectID from "../../Types/ObjectID";
import RelationIdUtil from "../Utils/Database/RelationIdUtil";
import CreateBy from "../Types/Database/CreateBy";
import DeleteBy from "../Types/Database/DeleteBy";
import UpdateBy from "../Types/Database/UpdateBy";
import { OnCreate, OnDelete, OnFind, OnUpdate } from "../Types/Database/Hooks";
import ProjectReferencesService, {
  ProjectReferenceWrite,
} from "./ProjectReferencesService";
import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import MonitorProbe, {
  MonitorStepProbeResponse,
} from "../../Models/DatabaseModels/MonitorProbe";
import { JSONObject } from "../../Types/JSON";
import MonitorRecordEvidence from "../Utils/Monitor/MonitorRecordEvidence";
import Monitor from "../../Models/DatabaseModels/Monitor";
import QueryHelper from "../Types/Database/QueryHelper";
import { LIMIT_PER_PROJECT } from "../../Types/Database/LimitMax";
import MonitorService from "./MonitorService";
import ProbeService from "./ProbeService";
import MonitorType, {
  MonitorTypeHelper,
} from "../../Types/Monitor/MonitorType";
import CronTab from "../Utils/CronTab";
import logger, { EXTERNAL_FAULT, LogAttributes } from "../Utils/Logger";
import { SubscriptionStatusUtil } from "../../Types/Billing/SubscriptionStatus";
import MonitoringIntervalValidator from "../Utils/Monitor/MonitoringIntervalValidator";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_PER_CLAIM,
  SET_ASIDE_ROUNDS_PER_CLAIM,
  SET_ASIDE_SPREAD_IN_MINUTES,
} from "../Utils/Probe/ClaimSetAside";
import MonitorTieOnProbeChange from "../Utils/NetworkDevice/MonitorTieOnProbeChange";
import MonitorProbeSchedules, {
  KnownSchedules,
  ScheduledRun,
} from "../Utils/Probe/MonitorProbeSchedules";
import ProbeSchedulingMetrics, {
  MonitorHandedOut,
} from "../Utils/Probe/ProbeSchedulingMetrics";
import ClaimedMonitor, {
  ClaimedMonitorRow,
  PROBE_MONITOR_STEPS_VERSION,
} from "../Utils/Probe/ClaimedMonitor";
import ProbeMonitorStepsPace from "../Utils/Probe/ProbeMonitorStepsPace";
import {
  getClaimNextDueParameters,
  getClaimNextDueStatement,
  readClaimNextDue,
} from "../Utils/Probe/ClaimNextDue";
import ProbePendingWorkHints from "../Utils/Probe/ProbePendingWorkHints";
import { ProbePendingWorkFeature } from "../../Types/Probe/ProbePendingWork";

/*
 * The most monitor probes one claim hands out (claimMonitorProbesForProbing),
 * whatever the probe asks for: far more than a probe's fetch
 * (PROBE_MONITOR_FETCH_LIMIT) is ever set to, and few enough that one
 * statement never locks a probe's whole fleet.
 */
export const MAX_MONITOR_PROBES_PER_CLAIM: number = 5000;

// Lightweight non-TOAST monitor columns selected under FOR NO KEY UPDATE OF mp (#11746).
export const CLAIMABLE_MONITOR_COLUMNS: ReadonlyArray<string> = [
  `m."_id" AS "monitorId"`,
  `m."projectId" AS "monitorProjectId"`,
  `m."monitorType"`,
];

export const CLAIMED_MONITOR_COLUMNS: ReadonlyArray<string> = [
  `c."monitorId"`,
  `c."monitorProjectId"`,
  `c."monitorType"`,
];

// A row the claim's statement answers with.
interface ClaimedMonitorProbeRow extends ClaimedMonitorRow {
  // Null on the one row answered when nothing was claimed.
  _id?: string | null;
  // When its schedule made it due: its nextPingAt before the claim.
  dueAt?: Date | string | null;
  monitoringInterval?: string | null;
  // Whether the statement wrote its next run (its schedule was known).
  scheduled?: boolean | null;
  // Whether the read stepped over a due row nothing may probe.
  steppedOver?: boolean | null;
}

/*
 * What the read of the claimed monitors' steps answers for each
 * (attachMonitorStepsToClaimedRows): its steps as a probe is handed them,
 * where it has them made this release's way; otherwise its own steps, its
 * type, the version of the row they were read from (xmin) and the version
 * of the probe steps it has, if any.
 */
interface ClaimedMonitorStepsRow {
  monitorId?: string | null;
  probeMonitorSteps?: unknown;
  monitorSteps?: unknown;
  monitorType?: string | null;
  rowVersion?: string | null;
  probeMonitorStepsVersion?: number | null;
}

/*
 * A monitor's steps as a probe is handed them, made by a claim from the
 * steps it read (ClaimedMonitor.deriveProbeMonitorSteps), to keep on the
 * monitor (keepProbeMonitorSteps).
 */
export interface ProbeMonitorStepsToKeep {
  monitorId: string;
  // The row's xmin when its steps were read: they are kept on that version only.
  rowVersion: string;
  probeMonitorSteps: JSONObject;
}

/*
 * A monitor probe a claim handed out, with its monitor as the probe is
 * handed it (ClaimedMonitor): read by the claim's own statement, so a
 * probe's request for monitors is one round trip (#11120).
 */
export interface ClaimedMonitorProbe {
  // The MonitorProbe row claimed.
  monitorProbeId: ObjectID;
  // Its monitor: id, project, type, interval and steps.
  monitor: Monitor;
}

/*
 * The most a probe's pending count reports (countMonitorProbesDueForProbing).
 * It feeds KEDA's probe autoscaling, which only needs to know "more than a
 * full fleet's worth": the chart scales a probe on 10 pending monitors per
 * replica, up to 100 replicas, so anything past 1,000 changes nothing. The
 * count used to visit every due row, so the further a probe fell behind,
 * the more every scaling poll cost.
 */
export const PENDING_MONITOR_PROBE_COUNT_CAP: number = 10000;

/*
 * How many probes one statement of getOldestWaitingCheckDueAt reads: each
 * is one short index range, so a server with thousands of probes still
 * reads them in a few statements a minute.
 */
export const PROBES_PER_LATE_CHECK_READ: number = 500;

/*
 * What the answer to a probe's claim says of the monitors it left
 * (getMonitorsDueAfterClaim, #12311).
 */
export interface MonitorsDueAfterClaim {
  /*
   * Whether the claim handed out every monitor that was due for the probe:
   * false for a full batch, or one with as many synthetic monitors as the
   * probe had room for - either may have left some due.
   */
  handedOutEverythingDue: boolean;
  /*
   * When the probe's next monitor that may be handed out comes due: null
   * when none does; undefined when the claim may have left some due, or
   * the read of it failed - the answer then says nothing of it.
   */
  nextDueAt: Date | null | undefined;
}

export class Service extends ProjectReferencesService<MonitorProbe> {
  /*
   * The schedules this process has handed monitors out on, so a claim
   * writes their next runs in its own statement (MonitorProbeSchedules).
   */
  private readonly schedules: MonitorProbeSchedules = new MonitorProbeSchedules(
    (data: {
      monitoringInterval: string;
      fallback: Date;
      onUnreadable: () => void;
    }): Date => {
      return Service.resolveNextPingAt(data);
    },
  );

  /*
   * How many monitors' probe steps this process makes and keeps a second
   * (#12302): every monitor's first keep is a write of its row, and they
   * all come at once with the release that brings them.
   */
  private readonly probeStepsPace: ProbeMonitorStepsPace =
    new ProbeMonitorStepsPace();

  public constructor() {
    super(MonitorProbe);
  }

  /**
   * The next time a monitor with this interval is due, or `fallback`.
   *
   * Exported on the class (and covered directly by tests) because both
   * scheduling paths — the batch claim query and the single-monitor refresh
   * after an edit — have to agree about what a stored interval means. They
   * did not before: the claim query swallowed a parse failure silently and
   * fell back to one minute, so a monitor asking for five minutes was probed
   * four times more often than requested, indefinitely and invisibly.
   *
   * Order is load-bearing. cron-parser gets the RAW value first, so the
   * thousands of rows that were always valid take a byte-identical path and
   * anything the parser understands but our grammar does not ("@hourly") is
   * still honoured. Only when that fails do we try to read the value as a
   * human cadence ("5m", "Every 5 minutes"), which is what makes those rows
   * schedule correctly on deploy — before the data migration has run, and
   * for any row that later arrives through a hook-free write or a restore.
   */
  public static resolveNextPingAt(data: {
    monitoringInterval: string | null | undefined;
    fallback: Date;
    onUnreadable?: (() => void) | undefined;
  }): Date {
    if (!data.monitoringInterval) {
      return data.fallback;
    }

    try {
      return CronTab.getNextExecutionTime(data.monitoringInterval);
    } catch {
      // Not a cron expression. Try to read it as a human cadence instead.
    }

    const normalizedCron: string | null =
      MonitoringIntervalValidator.normalizeForRead(data.monitoringInterval);

    if (normalizedCron) {
      try {
        return CronTab.getNextExecutionTime(normalizedCron);
      } catch {
        // Normalizer produced something cron-parser rejects. Report it.
      }
    }

    if (data.onUnreadable) {
      data.onUnreadable();
    }

    return data.fallback;
  }

  public async pruneStaleLastMonitoringLogEntries(data: {
    monitorId: ObjectID;
    validMonitorStepIds: Array<string>;
  }): Promise<void> {
    const validIdSet: Set<string> = new Set(data.validMonitorStepIds);

    const monitorProbes: Array<MonitorProbe> = await this.findBy({
      query: {
        monitorId: data.monitorId,
      },
      select: {
        _id: true,
        lastMonitoringLog: true,
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const monitorProbe of monitorProbes) {
      if (!monitorProbe.id || !monitorProbe.lastMonitoringLog) {
        continue;
      }

      const existingLog: Record<string, unknown> =
        monitorProbe.lastMonitoringLog as unknown as Record<string, unknown>;
      const existingKeys: Array<string> = Object.keys(existingLog);
      const prunedLog: Record<string, unknown> = {};
      let removedAny: boolean = false;

      for (const key of existingKeys) {
        if (validIdSet.has(key)) {
          prunedLog[key] = existingLog[key];
        } else {
          removedAny = true;
        }
      }

      if (!removedAny) {
        continue;
      }

      await this.updateOneById({
        id: monitorProbe.id,
        data: {
          lastMonitoringLog: prunedLog as any,
          /*
           * The steps' check times go with the log (MonitorProbeLastCheckTimes):
           * cleared, the Monitors list reads them from the pruned log until
           * the row's next result starts the column again.
           */
          lastCheckTimes: null,
        },
        props: {
          isRoot: true,
        },
      });
    }
  }

  public async updateNextPingAtForMonitor(data: {
    monitorId: ObjectID;
  }): Promise<void> {
    const monitorProbes: Array<MonitorProbe> = await this.findBy({
      query: {
        monitorId: data.monitorId,
      },
      select: {
        nextPingAt: true,
        probeId: true,
        monitor: {
          monitoringInterval: true,
        },
      },
      limit: LIMIT_PER_PROJECT,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    for (const monitorProbe of monitorProbes) {
      if (!monitorProbe.probeId) {
        continue;
      }

      /*
       * The falsy guard matters: a Manual monitor (and every other row with
       * no interval) reaches here with undefined, and the old unguarded call
       * handed that straight to cron-parser, which threw and logged an error
       * for a perfectly ordinary row on every single interval edit.
       */
      const nextPing: Date = Service.resolveNextPingAt({
        monitoringInterval: monitorProbe?.monitor?.monitoringInterval,
        fallback: OneUptimeDate.addRemoveMinutes(
          OneUptimeDate.getCurrentDate(),
          1,
        ),
        onUnreadable: () => {
          logger.error(
            `updateNextPingAtForMonitor: monitoringInterval "${monitorProbe?.monitor?.monitoringInterval}" cannot be read as a schedule; falling back to a 1-minute cadence.`,
            {
              ...EXTERNAL_FAULT,
              monitorId: data.monitorId?.toString(),
            } as LogAttributes,
          );
        },
      });

      if (nextPing && monitorProbe.id) {
        await this.updateOneById({
          id: monitorProbe.id,
          data: {
            nextPingAt: nextPing,
          },
          props: {
            isRoot: true,
          },
        });
      }
    }

    /*
     * The new interval's next run can come before the time its probes
     * were told their next monitor comes due (#12311).
     */
    Service.markProbesPending(
      monitorProbes.map((monitorProbe: MonitorProbe): unknown => {
        return monitorProbe.probeId;
      }),
    );
  }

  /*
   * Atomically claims the monitor probes this probe should check now, and
   * moves each one's nextPingAt to its monitor's next scheduled run.
   * SKIP LOCKED keeps horizontally-scaled probe ingest instances (and a
   * probe running as several replicas) from handing one monitor out twice.
   *
   * ONE auto-committed statement, never a transaction (OneUptime issue
   * #7194): it reads the probe's due rows oldest first, locks those nobody
   * else holds (FOR NO KEY UPDATE SKIP LOCKED, the lock its UPDATE takes
   * anyway), writes each one's lastPingAt and next run, and lets go of them
   * when it ends - Postgres releases the locks whatever the app does next.
   * The claim used to SELECT ... FOR UPDATE, work out each next run in Node
   * and UPDATE, holding every row's lock across those round trips (#7194);
   * then it became two statements - a read of the due rows without a lock,
   * and a claim of those still due that nobody held.
   *
   * Two statements lost work under load (OneUptime issue #10819). Claims for
   * the same probe made at the same moment - its workers, its replicas, the
   * App replicas they reach - all read the same oldest rows, so all but one
   * found them taken by the time they claimed: an empty batch, while
   * thousands were due. A probe reads a short batch as "nothing more is
   * due" and waits for its next minute, so its workers stopped one by one:
   * measured with 39,700 assignments on one probe, 110 monitors handed out
   * a second against the 1,200 its replicas could check. Now each claim's
   * read skips what another claim holds and goes on to the next rows: claims
   * made at once hand out the next rows each, never nothing.
   *
   * The next runs are written by the same statement: Postgres cannot read a
   * cron expression, so they are worked out in Node before it, for every
   * schedule this process has seen (MonitorProbeSchedules), and bound as
   * two arrays. A row whose schedule is new to the process is written a
   * minute on, then given its real next run right after
   * (scheduleNewIntervals); one whose schedule cannot be read stays at a
   * minute on, as it always has.
   *
   * The subscription predicate admits a project with no subscription (NULL)
   * or one whose status is in
   * SubscriptionStatusUtil.getActiveSubscriptionStatuses(), bound as $4
   * rather than spelled out here. This SQL used to carry its own
   * hand-written active / trialing list, which left out past_due: a project
   * stopped being probed the moment ONE autopay attempt failed - including
   * while an India e-mandate card debit was merely still processing - even
   * though Stripe keeps retrying a past_due invoice and the dashboard still
   * called the project active. Paying customers' monitoring was silently
   * switched off. Monitoring now stops only when the subscription is truly
   * inactive (unpaid, canceled, incomplete, incomplete_expired, expired,
   * paused).
   *
   * A project a master admin blocked (Project.isBlocked) is not probed at
   * all until it is unblocked, as ProjectService's
   * getActiveProjectStatusQuery says for every other monitoring path.
   *
   * The read is a range scan of the (probeId, isEnabled, nextPingAt,
   * lastPingAt) index that stops once it has its rows: `nextPingAt <= now`,
   * oldest first, in the index's own order. It used to read
   * `(nextPingAt IS NULL OR nextPingAt <= now)` ordered `ASC NULLS FIRST`,
   * which no ASC NULLS LAST btree can serve, so every claim read EVERY due
   * row of the probe, joined each to its monitor and project, sorted them
   * all and kept the first few - measured on a seeded probe with 60,000
   * monitor probes, 24,000 of them paused or in a suspended project: 372 ms
   * and 39,774 buffers to hand out 200, from cache, with parallel workers.
   * A NULL nextPingAt was only ever a legacy row (a new one is due at
   * creation); setAsideUnprobeable makes any it finds due now.
   *
   * Rows due at the same moment are handed out by when each was last
   * handed out, oldest first (OneUptime issue #11386): lastPingAt, which
   * this statement writes. Each claimed row is stamped with its schedule's
   * next run, a whole minute, so all of a probe's one-minute monitors are
   * due at the same instant, and a busy probe hands them out over a round of
   * several claims. Ordered by nextPingAt alone, Postgres answered rows due
   * at the same instant in the order its index held them - where each
   * row's last write put it in the table, which moves as these writes move
   * the rows and vacuum frees their room - so a busy probe checked a
   * monitor anywhere in its round, somewhere else each minute: a minute
   * apart give or take the round (16 s of a 19 s round measured, with the
   * probe's one worker and 300 monitors). Now each round hands them out as
   * the round before did, so a monitor keeps its place and its checks are a
   * minute apart. And when a probe falls behind - its round runs past the
   * next minute, so what it reaches after the minute is stamped with the
   * minute after and misses one - those go first the next time, having
   * waited longest: the minutes missed go round the probe's monitors
   * instead of falling on whichever the table put last, as they would by
   * any fixed key (an id). A row never handed out (no lastPingAt: only rows
   * written before it was always set) waits behind the others due with it,
   * in the same round: NULLS LAST, as the index holds them. The order is the
   * index's own, so the read still sorts nothing; the wider key costs every
   * claimed row nothing more, since its index entry is written anyway.
   *
   * The same statement says whether the read stepped over a due row nothing
   * may probe (a paused monitor, a blocked project) - one of the first
   * SET_ASIDE_PER_CLAIM due before the first row it claimed, each looked up
   * by its monitor's and project's primary key (LATERAL ... LIMIT 1, which
   * the planner cannot turn into a join: joined, the range was planned as a
   * hash join over the whole Monitor table while other claims held 40
   * rows, 1,588 pages) - or the probe has a row with no nextPingAt. Only then are
   * they set aside (setAsideUnprobeable), so the next claim does not step
   * over them again; a probe with nothing to set aside pays no statement
   * for it. The same probe with its paused monitors set aside: 163 buffers.
   *
   * Each monitor handed out is counted with how late it was, past when its
   * schedule made it due (ProbeSchedulingMetrics: dispatch lag).
   *
   * The same statement hands back each claimed row's monitor as the probe
   * is handed it - its id, project, type, interval and steps (ClaimedMonitor),
   * read with the row by the claim's own join - so the probe's answer needs
   * no second read (OneUptime issue #11120). It used to be read again by
   * primary key after the claim: a second round trip for every request,
   * holding the request's probe scheduling slot. With every statement 50 ms
   * slower, as on a busy database, that read was 52 of a request's 124 ms.
   * The steps are the one column read after it, without its locks, and as
   * the probe is handed them: without their criteria (OneUptime issue
   * #12302, attachMonitorStepsToClaimedRows).
   *
   * A probe whose synthetic lane has room for fewer synthetic monitors than
   * it asks for sends that room as `syntheticLimit` (OneUptime issue
   * #12299): the claim then hands out at most that many synthetic monitors
   * and fills the rest of the batch with other monitors, in the same order
   * (getClaimableSql). The synthetic monitors it does not hand out stay
   * due, for this probe's next claim. They used to be handed out anyway -
   * each moved to its next check - and the probe, with no room to run them,
   * skipped them: no check and no result for that interval.
   *
   * Returns the MonitorProbe rows it claimed in the order it took them -
   * oldest due first, then longest ago handed out - each with its monitor.
   */
  public async claimMonitorProbesForProbing(data: {
    probeId: ObjectID;
    limit: number;
    // The most synthetic monitors to hand out; undefined for no such limit.
    syntheticLimit?: number | undefined;
  }): Promise<Array<ClaimedMonitorProbe>> {
    const currentDate: Date = OneUptimeDate.getCurrentDate();
    const fallbackNextPing: Date = OneUptimeDate.addRemoveMinutes(
      currentDate,
      1,
    );
    const known: KnownSchedules =
      this.schedules.knownSchedules(fallbackNextPing);
    const claimLimitValue: number = Service.claimLimit(data.limit);
    const syntheticLimitValue: number | null = Service.syntheticClaimLimit({
      syntheticLimit: data.syntheticLimit,
      claimLimit: claimLimitValue,
    });

    /*
     * Claim only lightweight scalar columns under FOR NO KEY UPDATE OF mp SKIP
     * LOCKED (fetching TOASTed m."monitorSteps" in a separate lock-free read
     * below so row locks are never held across TOAST detoasting), and short-
     * circuit the expensive "flags" CTE whenever the claim filled the full
     * requested batch ((SELECT count(*) FROM "claimable") < $3) (#11746).
     */
    const claimQuery: string = `
        WITH ${Service.getClaimableSql({
          limitsSynthetic: syntheticLimitValue !== null,
        })},
        "schedule" AS (
          SELECT * FROM unnest($5::text[], $6::timestamptz[])
            AS s("monitoringInterval", "nextPingAt")
        ),
        "claimed" AS (
          UPDATE "MonitorProbe" AS mp
          SET "lastPingAt" = $2,
              "nextPingAt" = COALESCE(s."nextPingAt", $7::timestamptz)
          FROM "claimable" c
          LEFT JOIN "schedule" s
            ON s."monitoringInterval" = c."monitoringInterval"
          WHERE mp."_id" = c."_id"
          RETURNING mp."_id", c."dueAt", c."lastHandedOutAt",
            c."monitoringInterval",
            (s."nextPingAt" IS NOT NULL) AS "scheduled",
            ${CLAIMED_MONITOR_COLUMNS.join(", ")}
        ),
        "flags" AS (
          SELECT (
            (SELECT count(*) FROM "claimable") < $3
            AND (
              EXISTS (
                SELECT 1
                FROM (
                  SELECT mp."monitorId", mp."projectId", mp."deletedAt"
                  FROM "MonitorProbe" mp
                  WHERE mp."probeId" = $1
                    AND mp."isEnabled" = true
                    AND mp."nextPingAt" <= $2
                    AND mp."nextPingAt" < COALESCE(
                      (SELECT min("dueAt") FROM "claimable"),
                      $2 + INTERVAL '1 millisecond'
                    )
                  ORDER BY mp."nextPingAt" ASC
                  LIMIT $8
                ) mp
                LEFT JOIN LATERAL (
                  SELECT * FROM "Monitor" m
                  WHERE m."_id" = mp."monitorId"
                  LIMIT 1
                ) m ON true
                LEFT JOIN LATERAL (
                  SELECT * FROM "Project" p
                  WHERE p."_id" = mp."projectId"
                  LIMIT 1
                ) p ON true
                WHERE (
                  ${Service.getProbeableSql("$4")}
                ) IS NOT TRUE
              )
              OR EXISTS (
                SELECT 1
                FROM "MonitorProbe" mp
                WHERE mp."probeId" = $1
                  AND mp."isEnabled" = true
                  AND mp."nextPingAt" IS NULL
              )
            )
          ) AS "steppedOver"
        )
        SELECT c."_id", c."dueAt", c."monitoringInterval", c."scheduled",
          ${CLAIMED_MONITOR_COLUMNS.join(", ")},
          f."steppedOver"
        FROM "flags" f
        LEFT JOIN "claimed" c ON true
        ORDER BY c."dueAt" ASC NULLS FIRST, c."lastHandedOutAt" ASC
      `;

    /*
     * A SELECT of the rows the UPDATE wrote, so the answer is those rows:
     * TypeORM hands a top-level UPDATE ... RETURNING back as
     * [rows, rowCount] instead. One row with no _id when nothing was
     * claimed, for the flag.
     */
    const parameters: Array<unknown> = [
      data.probeId.toString(),
      currentDate,
      claimLimitValue,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      known.intervals,
      known.nextPingAts,
      fallbackNextPing,
      SET_ASIDE_PER_CLAIM,
    ];

    if (syntheticLimitValue !== null) {
      parameters.push(syntheticLimitValue, MonitorType.SyntheticMonitor);
    }

    const answer: unknown = await this.getRepository().manager.query(
      claimQuery,
      parameters,
    );

    const rows: Array<ClaimedMonitorProbeRow> = Array.isArray(answer)
      ? (answer as Array<ClaimedMonitorProbeRow>)
      : [];
    const claimed: Array<ClaimedMonitorProbeRow> = rows.filter(
      (row: ClaimedMonitorProbeRow): boolean => {
        return Boolean(row._id);
      },
    );

    /*
     * The steps, in a separate lock-free read after the claim UPDATE has
     * committed and released FOR NO KEY UPDATE locks on MonitorProbe
     * (#11746): each monitor's as a probe is handed them, kept on the
     * monitor and made there when they are not (#12302).
     */
    await this.attachMonitorStepsToClaimedRows(claimed);

    await this.scheduleNewIntervals({
      claimed: claimed,
      currentDate: currentDate,
      fallbackNextPing: fallbackNextPing,
    });

    ProbeSchedulingMetrics.recordMonitorsHandedOut({
      handedOutAt: currentDate,
      monitors: claimed.map((row: ClaimedMonitorProbeRow): MonitorHandedOut => {
        return {
          dueAt: Service.toDate(row.dueAt),
          intervalInMs: this.schedules.getIntervalInMs(
            row.monitoringInterval || null,
          ),
        };
      }),
    });

    const steppedOver: boolean =
      claimed.length < claimLimitValue &&
      rows.some((row: ClaimedMonitorProbeRow): boolean => {
        return row.steppedOver === true;
      });

    if (steppedOver) {
      /*
       * Everything due before the first row claimed was stepped over by
       * the read: nothing may probe it right now, or another claim holds
       * it (set-aside passes those over). With nothing claimed, everything
       * due was: "before" a millisecond past now is everything due, the
       * statement asks for `<= now` as well.
       */
      const firstClaimedDueAt: Date | null = Service.toDate(claimed[0]?.dueAt);

      await this.setAsideUnprobeableSafely({
        probeId: data.probeId,
        currentDate: currentDate,
        dueBefore: firstClaimedDueAt || new Date(currentDate.getTime() + 1),
      });
    }

    return claimed.map((row: ClaimedMonitorProbeRow): ClaimedMonitorProbe => {
      return {
        monitorProbeId: new ObjectID(row._id!),
        monitor: ClaimedMonitor.fromRow(row),
      };
    });
  }

  /*
   * The steps of the monitors a claim took, read in one statement after the
   * claim's has committed and let go of its locks, so none is held while
   * TOASTed steps are read (#11746) - and read as a probe is handed them
   * (#12302).
   *
   * Each monitor keeps its steps as a probe is handed them beside its own
   * (Monitor.probeMonitorSteps): the criteria out - the server judges every
   * result, a probe never reads them - and the flags a probe reads in their
   * place worked out from them. The read takes those where they are ready,
   * made this release's way (PROBE_MONITOR_STEPS_VERSION), and the monitor's
   * own steps only where they are not: each CASE leaves out the column that
   * is not needed, so a monitor whose probe steps are ready has none of its
   * own TOASTed steps read. The claim used to read every claimed monitor's
   * whole steps on every check - criteria, incident and alert templates and
   * all, five to eight times what a probe is handed - for the route to take
   * most of it out again.
   *
   * Where they are not ready - steps changed since (Postgres empties them,
   * migration AddProbeMonitorSteps), never made, or made the older way - it
   * makes them from the steps it read (ClaimedMonitor
   * .deriveProbeMonitorSteps), hands those out, and keeps them for the next
   * claim (keepProbeMonitorSteps), as many as this process keeps a second
   * (ProbeMonitorStepsPace: once a release brings them, every monitor's
   * first keep would land at its first check). Those past the pace, steps
   * that cannot be made so, and a monitor whose probe steps a newer release
   * made (it leaves those for that release), are handed out whole, as they
   * always were: the route strips them (ClaimedMonitor
   * .stripCriteriaForProbe).
   */
  private async attachMonitorStepsToClaimedRows(
    claimed: Array<ClaimedMonitorProbeRow>,
  ): Promise<void> {
    const monitorIdsNeedingSteps: Array<string> = Array.from(
      new Set(
        claimed
          .filter((row: ClaimedMonitorProbeRow): boolean => {
            return Boolean(row.monitorId) && row.monitorSteps === undefined;
          })
          .map((row: ClaimedMonitorProbeRow): string => {
            return row.monitorId!;
          }),
      ),
    );

    if (monitorIdsNeedingSteps.length === 0) {
      return;
    }

    const ready: string = `(m."probeMonitorSteps" IS NOT NULL AND m."probeMonitorStepsVersion" = $2)`;

    const answer: unknown = await this.getRepository().manager.query(
      `SELECT m."_id" AS "monitorId",
         CASE WHEN ${ready} THEN m."probeMonitorSteps" END AS "probeMonitorSteps",
         CASE WHEN ${ready} THEN NULL ELSE m."monitorSteps" END AS "monitorSteps",
         CASE WHEN ${ready} THEN NULL ELSE m."monitorType" END AS "monitorType",
         CASE WHEN ${ready} THEN NULL ELSE m.xmin::text END AS "rowVersion",
         CASE WHEN ${ready} THEN NULL ELSE m."probeMonitorStepsVersion" END AS "probeMonitorStepsVersion"
       FROM "Monitor" m
       WHERE m."_id" = ANY($1::uuid[])`,
      [monitorIdsNeedingSteps, PROBE_MONITOR_STEPS_VERSION],
    );

    if (!Array.isArray(answer)) {
      return;
    }

    const stepsByMonitorId: Map<string, unknown> = new Map<string, unknown>();
    // Monitors whose probe steps this release can make and keep.
    const toMake: Array<{
      monitorId: string;
      rowVersion: string;
      monitorSteps: unknown;
      monitorType: string | null | undefined;
    }> = [];

    for (const row of answer as Array<ClaimedMonitorStepsRow>) {
      if (!row.monitorId) {
        continue;
      }

      const monitorId: string = String(row.monitorId).toLowerCase();

      if (
        row.probeMonitorSteps !== null &&
        row.probeMonitorSteps !== undefined
      ) {
        stepsByMonitorId.set(monitorId, row.probeMonitorSteps);
        continue;
      }

      // Until they are made, the whole steps, as before.
      stepsByMonitorId.set(monitorId, row.monitorSteps);

      const madeByNewerRelease: boolean =
        typeof row.probeMonitorStepsVersion === "number" &&
        row.probeMonitorStepsVersion > PROBE_MONITOR_STEPS_VERSION;

      if (
        !madeByNewerRelease &&
        row.rowVersion &&
        row.monitorSteps !== null &&
        row.monitorSteps !== undefined
      ) {
        toMake.push({
          monitorId: monitorId,
          rowVersion: row.rowVersion,
          monitorSteps: row.monitorSteps,
          monitorType: row.monitorType,
        });
      }
    }

    // As many as this process keeps now (ProbeMonitorStepsPace): the rest at a later claim.
    const toKeep: Array<ProbeMonitorStepsToKeep> = [];

    for (const row of toMake.slice(
      0,
      this.probeStepsPace.take(toMake.length),
    )) {
      const probeMonitorSteps: JSONObject | null =
        ClaimedMonitor.deriveProbeMonitorSteps({
          monitorSteps: row.monitorSteps,
          monitorType: row.monitorType,
        });

      if (probeMonitorSteps) {
        stepsByMonitorId.set(row.monitorId, probeMonitorSteps);
        toKeep.push({
          monitorId: row.monitorId,
          rowVersion: row.rowVersion,
          probeMonitorSteps: probeMonitorSteps,
        });
      }
    }

    for (const row of claimed) {
      if (row.monitorId && row.monitorSteps === undefined) {
        const steps: unknown = stepsByMonitorId.get(
          row.monitorId.toLowerCase(),
        );

        if (steps !== undefined) {
          row.monitorSteps = steps;
        }
      }
    }

    await this.keepProbeMonitorStepsSafely(toKeep);
  }

  /*
   * Keeps probe steps a claim made (attachMonitorStepsToClaimedRows) on
   * their monitors, in one statement, and returns how many it kept.
   *
   * Each is kept only on the version of the monitor's row its steps were
   * read from (xmin), under the row's lock: a write that changed the row
   * since - its steps, or anything else - wins, and the next claim makes
   * them again. Only where the monitor has none made this release's way or
   * a newer one: another claim that kept them first wins too, and a server
   * on an older release never writes over a newer release's. A row another
   * transaction holds is passed over (SKIP LOCKED), never waited for, so a
   * probe's request never waits on a monitor being saved.
   *
   * It writes only these two columns - never the monitor's steps or type -
   * so the triggers that empty them do not fire, nor any other trigger on a
   * monitor's steps (the network devices it names, migration
   * AddMonitorNetworkDevice).
   */
  public async keepProbeMonitorSteps(
    toKeep: Array<ProbeMonitorStepsToKeep>,
  ): Promise<number> {
    if (toKeep.length === 0) {
      return 0;
    }

    const answer: unknown = await this.getRepository().manager.query(
      `WITH "candidate" AS (
         SELECT * FROM unnest($1::uuid[], $2::text[], $3::text[])
           AS c("monitorId", "rowVersion", "probeMonitorSteps")
       ),
       "locked" AS (
         SELECT m."_id", c."probeMonitorSteps"
         FROM "candidate" c
         JOIN "Monitor" m ON m."_id" = c."monitorId"
         WHERE m.xmin::text = c."rowVersion"
           AND (
             m."probeMonitorSteps" IS NULL
             OR m."probeMonitorStepsVersion" IS NULL
             OR m."probeMonitorStepsVersion" < $4
           )
         FOR NO KEY UPDATE OF m SKIP LOCKED
       )
       UPDATE "Monitor" AS m
       SET "probeMonitorSteps" = l."probeMonitorSteps"::jsonb,
         "probeMonitorStepsVersion" = $4
       FROM "locked" l
       WHERE m."_id" = l."_id"`,
      [
        toKeep.map((kept: ProbeMonitorStepsToKeep): string => {
          return kept.monitorId;
        }),
        toKeep.map((kept: ProbeMonitorStepsToKeep): string => {
          return kept.rowVersion;
        }),
        toKeep.map((kept: ProbeMonitorStepsToKeep): string => {
          return JSON.stringify(kept.probeMonitorSteps);
        }),
        PROBE_MONITOR_STEPS_VERSION,
      ],
    );

    // An UPDATE comes back from TypeORM as [rows, rowCount].
    const kept: unknown = Array.isArray(answer) ? answer[1] : undefined;

    return typeof kept === "number" ? kept : 0;
  }

  /*
   * keepProbeMonitorSteps, never failing the claim: the probe is handed its
   * monitors either way, and a monitor whose probe steps were not kept has
   * them made again by its next claim.
   */
  private async keepProbeMonitorStepsSafely(
    toKeep: Array<ProbeMonitorStepsToKeep>,
  ): Promise<void> {
    try {
      await this.keepProbeMonitorSteps(toKeep);
    } catch (err) {
      logger.error(
        `claimMonitorProbesForProbing: could not keep the probe steps made for ${toKeep.length} claimed monitor(s); the next claim of each makes them again.`,
      );
      logger.error(err);
    }
  }

  /*
   * How many monitor probes one claim may hand out: what the probe asked
   * for, as a whole number, at least one and at most
   * MAX_MONITOR_PROBES_PER_CLAIM - a probe that asks for a million locks no
   * million rows in one statement.
   */
  public static claimLimit(limit: unknown): number {
    const asked: number = Math.floor(Number(limit));

    if (!Number.isFinite(asked) || asked < 1) {
      return 1;
    }

    return Math.min(asked, MAX_MONITOR_PROBES_PER_CLAIM);
  }

  /*
   * How many synthetic monitors one claim may hand out (#12299): what the
   * probe sent, as a whole number, at least 0 - or null, for no limit of
   * its own, when it sent none (an older probe), sent something that is no
   * count, or has room for as many as the whole claim may hand out. Only a
   * limit below the claim's own changes what the claim hands out, so only
   * then does the claim read the probe's due rows by type.
   */
  public static syntheticClaimLimit(data: {
    syntheticLimit: unknown;
    claimLimit: number;
  }): number | null {
    if (data.syntheticLimit === undefined || data.syntheticLimit === null) {
      return null;
    }

    const asked: number = Math.floor(Number(data.syntheticLimit));

    if (!Number.isFinite(asked)) {
      return null;
    }

    const limit: number = Math.max(0, asked);

    return limit < data.claimLimit ? limit : null;
  }

  /*
   * Whether a claim handed out every monitor that was due for its probe
   * (#12311): fewer than it could hand out (claimLimit), and - held to a
   * synthetic limit (syntheticClaimLimit) - fewer synthetic monitors than
   * that. Its read took every due row it could lock then, so only rows
   * another claim of the probe held at that moment were left, and that
   * claim hands them out. A full batch may have left more due, and so may
   * a claim with as many synthetic monitors as the probe had room for: the
   * synthetic ones past it stay due.
   */
  public static handedOutEverythingDue(data: {
    claimed: Array<ClaimedMonitorProbe>;
    limit: unknown;
    syntheticLimit: unknown;
  }): boolean {
    const claimLimitValue: number = Service.claimLimit(data.limit);

    if (data.claimed.length >= claimLimitValue) {
      return false;
    }

    const syntheticLimitValue: number | null = Service.syntheticClaimLimit({
      syntheticLimit: data.syntheticLimit,
      claimLimit: claimLimitValue,
    });

    if (syntheticLimitValue === null) {
      return true;
    }

    const syntheticClaimed: number = data.claimed.filter(
      (claimedMonitorProbe: ClaimedMonitorProbe): boolean => {
        return (
          claimedMonitorProbe.monitor?.monitorType ===
          MonitorType.SyntheticMonitor
        );
      },
    ).length;

    return syntheticClaimed < syntheticLimitValue;
  }

  /*
   * What the answer to a probe's claim says of the monitors it left
   * (#12311): when the claim handed out every monitor that was due for the
   * probe (handedOutEverythingDue), when its next one comes due
   * (getNextProbeDueAt), so the probe asks again then rather than at every
   * moment of every minute. A read that fails is logged and says nothing:
   * the claim has moved the monitors it handed out already, and the answer
   * must reach the probe whatever this read does.
   */
  public async getMonitorsDueAfterClaim(data: {
    probeId: ObjectID;
    // When the poll started, before its claim read anything.
    pollStartedAt: Date;
    claimed: Array<ClaimedMonitorProbe>;
    limit: unknown;
    syntheticLimit: unknown;
  }): Promise<MonitorsDueAfterClaim> {
    if (
      !Service.handedOutEverythingDue({
        claimed: data.claimed,
        limit: data.limit,
        syntheticLimit: data.syntheticLimit,
      })
    ) {
      return { handedOutEverythingDue: false, nextDueAt: undefined };
    }

    try {
      return {
        handedOutEverythingDue: true,
        nextDueAt: await this.getNextProbeDueAt({
          probeId: data.probeId,
          after: data.pollStartedAt,
        }),
      };
    } catch (err) {
      // It fails open: the probe asks again at its next moment, as before.
      logger.debug(
        `Could not read when the next monitor of probe ${data.probeId.toString()} comes due: its answer does not say, and it asks again at its next moment. ${err instanceof Error ? err.message : String(err)}`,
      );

      return { handedOutEverythingDue: true, nextDueAt: undefined };
    }
  }

  /*
   * The claim's "claimable" rows: the probe's due rows it may hand out,
   * oldest due first, then longest ago handed out, up to the claim's limit
   * ($3), locked for the claim (FOR NO KEY UPDATE OF mp SKIP LOCKED).
   *
   * With a synthetic limit ($9, the type's name $10; syntheticClaimLimit),
   * they are the first $3 of those rows once every synthetic row after the
   * first $9 is left out: two reads, each locking its own rows, merged and
   * cut to $3 in the same order. One read cannot say it - Postgres refuses
   * a locking clause beside the window function that would number the
   * synthetic rows.
   *
   *   - "claimableOther": the first $3 rows that are not synthetic.
   *   - "claimableSynthetic": the synthetic rows among the first $3 rows of
   *     any type, at most $9 of them. A synthetic row further on can never
   *     make the answer: every row before it in the answer would have to be
   *     handed out first, and there are $3 of them already. So the read of
   *     synthetic rows stops after $3 rows whatever their type, and a probe
   *     with thousands of due monitors and no synthetic ones reads $3 rows
   *     for it, not all of them. With $9 = 0 it reads none (LIMIT 0).
   *
   * Every row of the answer is one of those two reads' rows, so the answer
   * is exactly the first $3 rows of the merged order. A row a read locked
   * that the cut leaves out stays due, untouched, and the lock goes when the
   * statement ends. The read of other rows steps over due synthetic rows to
   * reach them: while a probe's synthetic lane is full, its synthetic
   * monitors wait, due, and its other monitors are handed out as before.
   */
  public static getClaimableSql(data: { limitsSynthetic: boolean }): string {
    const columns: string = `mp."_id", mp."nextPingAt" AS "dueAt",
            mp."lastPingAt" AS "lastHandedOutAt", m."monitoringInterval",
            ${CLAIMABLE_MONITOR_COLUMNS.join(", ")}`;
    const dueRows: string = `FROM "MonitorProbe" mp
          INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
          INNER JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND ${Service.getProbeableSql("$4")}`;
    const inClaimOrder: string = `ORDER BY mp."nextPingAt" ASC, mp."lastPingAt" ASC
          LIMIT $3
          FOR NO KEY UPDATE OF mp SKIP LOCKED`;

    if (!data.limitsSynthetic) {
      return `"claimable" AS (
          SELECT ${columns}
          ${dueRows}
          ${inClaimOrder}
        )`;
    }

    return `"claimableOther" AS (
          SELECT ${columns}
          ${dueRows}
            AND m."monitorType" <> $10
          ${inClaimOrder}
        ),
        "firstDue" AS (
          SELECT ${columns}
          ${dueRows}
          ${inClaimOrder}
        ),
        "claimableSynthetic" AS (
          SELECT f.* FROM "firstDue" f
          WHERE f."monitorType" = $10
          ORDER BY f."dueAt" ASC, f."lastHandedOutAt" ASC
          LIMIT $9
        ),
        "claimable" AS (
          SELECT u.* FROM (
            SELECT * FROM "claimableOther"
            UNION ALL
            SELECT * FROM "claimableSynthetic"
          ) u
          ORDER BY u."dueAt" ASC, u."lastHandedOutAt" ASC
          LIMIT $3
        )`;
  }

  /*
   * The second half of a claim, for the rows whose schedule the claim's
   * statement did not know (new to this process): each one's real next run,
   * worked out once per schedule, written over the minute the statement
   * gave it - only where the row still holds exactly what this claim wrote,
   * so a monitor made due again meanwhile (makeDueNowForMonitors), or
   * claimed again, keeps what it was given since. A schedule that cannot be
   * read keeps its minute, and is reported.
   */
  private async scheduleNewIntervals(data: {
    claimed: Array<ClaimedMonitorProbeRow>;
    currentDate: Date;
    fallbackNextPing: Date;
  }): Promise<void> {
    const ids: Array<string> = [];
    const nextPingAts: Array<string> = [];

    /*
     * Rows whose interval neither cron-parser nor the normalizer could
     * read. Collected and logged ONCE per batch below rather than per row:
     * this runs for every claimed monitor, every minute, on every
     * probe-ingest instance, so a per-row log line would flood.
     */
    const unreadableIntervals: Array<{
      monitorProbeId: string;
      monitoringInterval: string;
    }> = [];

    // One cron read per distinct schedule, however many monitors share it.
    const runs: Map<string, ScheduledRun> = new Map<string, ScheduledRun>();

    for (const row of data.claimed) {
      const monitoringInterval: string | null | undefined =
        row.monitoringInterval;

      if (!monitoringInterval || !row._id) {
        // No schedule at all: a minute on, as it always has been.
        continue;
      }

      if (row.scheduled) {
        continue;
      }

      let run: ScheduledRun | undefined = runs.get(monitoringInterval);

      if (!run) {
        run = this.schedules.nextRun(monitoringInterval, data.fallbackNextPing);
        runs.set(monitoringInterval, run);
      }

      if (!run.readable) {
        unreadableIntervals.push({
          monitorProbeId: row._id,
          monitoringInterval: monitoringInterval,
        });
        continue;
      }

      if (run.nextPingAt.getTime() !== data.fallbackNextPing.getTime()) {
        ids.push(row._id);
        nextPingAts.push(run.nextPingAt.toISOString());
      }
    }

    /*
     * One aggregated line per batch, at error level with EXTERNAL_FAULT.
     *
     * Not debug: LOG_LEVEL=ERROR is what ships, so a debug or warn line
     * here is deleted from stdout on exactly the installs where an operator
     * would go looking. This condition used to be swallowed by a bare
     * `catch {}`, which is why a monitor storing "5m" was probed every
     * minute instead of every five for as long as the row existed, with
     * nothing anywhere to grep for. EXTERNAL_FAULT marks it as tenant data
     * rather than our own failure, so it does not page us.
     */
    if (unreadableIntervals.length > 0) {
      logger.error(
        `claimMonitorProbesForProbing: ${unreadableIntervals.length} monitor(s) have a monitoringInterval that cannot be read as a schedule and are falling back to a 1-minute cadence. Fix the stored value - "*/5 * * * *" means every 5 minutes. Offenders: ${JSON.stringify(
          unreadableIntervals.slice(0, 20),
        )}`,
        EXTERNAL_FAULT,
      );
    }

    if (ids.length === 0) {
      return;
    }

    await this.getRepository().manager.query(
      `
        UPDATE "MonitorProbe" AS mp
        SET "nextPingAt" = schedule."nextPingAt"
        FROM unnest($1::uuid[], $2::timestamptz[])
          AS schedule("id", "nextPingAt")
        WHERE mp."_id" = schedule."id"
          AND mp."lastPingAt" = $3::timestamptz
          AND mp."nextPingAt" = $4::timestamptz
      `,
      [ids, nextPingAts, data.currentDate, data.fallbackNextPing],
    );
  }

  /*
   * setAsideUnprobeable, for the claim: housekeeping that must never cost
   * a probe the monitors it was just handed, so a failure is logged and
   * the claim answers as usual. The rows stay due and the next claim tries
   * again.
   */
  private async setAsideUnprobeableSafely(data: {
    probeId: ObjectID;
    currentDate: Date;
    dueBefore: Date;
  }): Promise<void> {
    try {
      /*
       * Another round while a round moved a full batch: there may be more
       * behind it. At most SET_ASIDE_ROUNDS_PER_CLAIM (Utils/Probe/ClaimSetAside).
       */
      for (let round: number = 0; round < SET_ASIDE_ROUNDS_PER_CLAIM; round++) {
        const moved: { setAside: number; madeDue: number } =
          await this.setAsideUnprobeable(data);

        if (
          moved.setAside < SET_ASIDE_PER_CLAIM &&
          moved.madeDue < SET_ASIDE_PER_CLAIM
        ) {
          break;
        }
      }
    } catch (err) {
      logger.error(
        `claimMonitorProbesForProbing: could not set aside the due monitor probes of probe ${data.probeId.toString()} that nothing may probe now; the next claim tries again.`,
      );
      logger.error(err);
    }
  }

  /*
   * Sets aside the probe's due rows that nothing may probe now, and makes
   * due any it has with no nextPingAt at all.
   *
   * Looks only at rows due before `dueBefore` - the first row the claim's
   * read could hand out, so exactly the rows that read stepped over - and
   * at no more than SET_ASIDE_PER_CLAIM of them, oldest first: on a probe
   * with nothing to set aside, the range is empty and the statement costs
   * an index probe. Each row is judged again here, in this statement
   * (getProbeableSql, IS NOT TRUE), and only one that still may not be
   * probed is moved: SET_ASIDE_FOR_MINUTES on, plus up to
   * SET_ASIDE_SPREAD_IN_MINUTES. A monitor turned back on between the
   * claim's read and this statement is therefore left due, and one turned
   * on after it is made due by MonitorService (makeDueNowForMonitors),
   * which waits for this statement's row locks and writes over it.
   *
   * Locks only the rows it moves, FOR NO KEY UPDATE SKIP LOCKED, for this
   * one self-committing statement (OneUptime issue #7194): a row another
   * claim or a result being stored holds is left for the next claim.
   * lastPingAt is left alone - it still says when the row was last handed
   * out.
   *
   * Returns how many rows it set aside, and how many it made due.
   */
  public async setAsideUnprobeable(data: {
    probeId: ObjectID;
    currentDate: Date;
    dueBefore: Date;
  }): Promise<{ setAside: number; madeDue: number }> {
    const setAsideQuery: string = `
        WITH "steppedOver" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND mp."nextPingAt" < $3
          ORDER BY mp."nextPingAt" ASC
          LIMIT $4
        ),
        "unprobeable" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          LEFT JOIN "Monitor" m ON mp."monitorId" = m."_id"
          LEFT JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."_id" IN (SELECT "_id" FROM "steppedOver")
            AND mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND (
              ${Service.getProbeableSql("$5")}
            ) IS NOT TRUE
          FOR NO KEY UPDATE OF mp SKIP LOCKED
        ),
        "setAside" AS (
          UPDATE "MonitorProbe" AS mp
          SET "nextPingAt" = $2::timestamptz
            + ($6::double precision + random() * $7::double precision)
              * INTERVAL '1 minute'
          FROM "unprobeable"
          WHERE mp."_id" = "unprobeable"."_id"
          RETURNING mp."_id"
        ),
        "unscheduled" AS (
          SELECT mp."_id"
          FROM "MonitorProbe" mp
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" IS NULL
          LIMIT $4
          FOR NO KEY UPDATE OF mp SKIP LOCKED
        ),
        "madeDue" AS (
          UPDATE "MonitorProbe" AS mp
          SET "nextPingAt" = $2::timestamptz
          FROM "unscheduled"
          WHERE mp."_id" = "unscheduled"."_id"
          RETURNING mp."_id"
        )
        SELECT
          (SELECT COUNT(*) FROM "setAside")::int AS "setAside",
          (SELECT COUNT(*) FROM "madeDue")::int AS "madeDue"
      `;

    const rows: unknown = await this.getRepository().manager.query(
      setAsideQuery,
      [
        data.probeId.toString(),
        data.currentDate,
        data.dueBefore,
        SET_ASIDE_PER_CLAIM,
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        SET_ASIDE_FOR_MINUTES,
        SET_ASIDE_SPREAD_IN_MINUTES,
      ],
    );

    const counts: { setAside?: unknown; madeDue?: unknown } | undefined =
      Array.isArray(rows) ? rows[0] : undefined;

    const result: { setAside: number; madeDue: number } = {
      setAside: Number(counts?.setAside) || 0,
      madeDue: Number(counts?.madeDue) || 0,
    };

    if (result.setAside > 0 || result.madeDue > 0) {
      logger.debug(
        `claimMonitorProbesForProbing: probe ${data.probeId.toString()} set aside ${result.setAside} due monitor probe(s) nothing may probe now, and made due ${result.madeDue} that had no next check.`,
      );
    }

    return result;
  }

  /*
   * How many of this probe's monitor probes are due by `dueAt` and may be
   * handed to it - the claim's own rule (getProbeableSql), counted up to
   * PENDING_MONITOR_PROBE_COUNT_CAP. What a probe's KEDA autoscaler reads.
   *
   * The same index range as the claim's read, stopped at the cap. It was a
   * countBy over a join of all three tables, which visited every due row
   * on every scaling poll - the most when the probe was furthest behind.
   *
   * With thousands due, Postgres joins them to their monitors with a hash
   * join, and the monitors' half of the rule is read from the Monitor
   * model's partial index of the monitors that may be probed: their ids
   * alone, 155 pages at 39,700 monitors. Before that index it read the
   * whole of "Monitor" to do so, 9,925 of the count's 10,689 pages, and
   * more with every monitor added to the install (OneUptime issue #11119).
   * A probe with more due than the cap stops at the cap, by the same index.
   */
  public async countMonitorProbesDueForProbing(data: {
    probeId: ObjectID;
    dueAt: Date;
  }): Promise<number> {
    const countQuery: string = `
        SELECT COUNT(*)::int AS "count"
        FROM (
          SELECT 1
          FROM "MonitorProbe" mp
          INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
          INNER JOIN "Project" p ON mp."projectId" = p."_id"
          WHERE mp."probeId" = $1
            AND mp."isEnabled" = true
            AND mp."nextPingAt" <= $2
            AND ${Service.getProbeableSql("$4")}
          LIMIT $3
        ) AS "pending"
      `;

    const rows: unknown = await this.getRepository().manager.query(countQuery, [
      data.probeId.toString(),
      data.dueAt,
      PENDING_MONITOR_PROBE_COUNT_CAP,
      SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
    ]);

    const count: unknown = Array.isArray(rows)
      ? (rows[0] as { count?: unknown } | undefined)?.count
      : undefined;

    return Number(count) || 0;
  }

  /*
   * For each probe, when its longest-waiting check was due: the oldest
   * nextPingAt, at or before `dueAt`, of the monitor probes the claim would
   * hand it now (getProbeableSql), or null when none waits. What
   * Probe:UpdateBehind reads once a minute to say a probe is behind - its
   * monitors checked later than their interval (Types/Probe/ProbeBehind,
   * OneUptime issue #9488).
   *
   * Per probe, the claim's own range of the (probeId, isEnabled,
   * nextPingAt) index, stopped at its first row that may be probed: a
   * probe that keeps up has next to nothing in it, and the claim sets aside
   * the due rows nothing may probe. PROBES_PER_LATE_CHECK_READ probes a
   * statement.
   */
  public async getOldestWaitingCheckDueAt(data: {
    probeIds: Array<ObjectID>;
    dueAt: Date;
  }): Promise<Map<string, Date | null>> {
    const oldest: Map<string, Date | null> = new Map<string, Date | null>();
    const probeIds: Array<string> = Array.from(
      new Set(
        data.probeIds
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      ),
    );

    for (
      let start: number = 0;
      start < probeIds.length;
      start += PROBES_PER_LATE_CHECK_READ
    ) {
      const chunk: Array<string> = probeIds.slice(
        start,
        start + PROBES_PER_LATE_CHECK_READ,
      );

      const rows: unknown = await this.getRepository().manager.query(
        `
          SELECT pr."probeId"::text AS "probeId",
            (
              SELECT mp."nextPingAt"
              FROM "MonitorProbe" mp
              INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
              INNER JOIN "Project" p ON mp."projectId" = p."_id"
              WHERE mp."probeId" = pr."probeId"
                AND mp."isEnabled" = true
                AND mp."nextPingAt" <= $2
                AND ${Service.getProbeableSql("$3")}
              ORDER BY mp."nextPingAt" ASC
              LIMIT 1
            ) AS "oldestDueAt"
          FROM unnest($1::uuid[]) AS pr("probeId")
        `,
        [
          chunk,
          data.dueAt,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      );

      for (const row of Array.isArray(rows) ? rows : []) {
        const probeRow: {
          probeId?: string;
          oldestDueAt?: Date | string | null;
        } = row as { probeId?: string; oldestDueAt?: Date | string | null };

        if (probeRow.probeId) {
          oldest.set(probeRow.probeId, Service.toDate(probeRow.oldestDueAt));
        }
      }
    }

    for (const probeId of probeIds) {
      if (!oldest.has(probeId)) {
        oldest.set(probeId, null);
      }
    }

    return oldest;
  }

  /*
   * When the probe's next monitor that a claim may hand out comes due, from
   * after `after` - when the poll that asks started, before its claim read
   * anything - or null when none does (#12311). What the answer to a claim
   * that handed out everything due tells the probe (ProbeMonitorsDue).
   *
   * The claim's own range of the (probeId, isEnabled, nextPingAt) index,
   * read on from where the claim stopped, each row judged by the claim's
   * own rule (getProbeableSql) and the first that passes kept: a probe's
   * next monitor is one row read, and the claimed ones are read with the
   * next run the claim gave them. Rows nothing may probe - a paused
   * monitor, a blocked project - are passed over, up to NEXT_DUE_ROWS_READ
   * of them; past that many, the last one read is the answer, and the
   * probe asks then (ClaimNextDue). Lock-free.
   */
  public async getNextProbeDueAt(data: {
    probeId: ObjectID;
    after: Date;
  }): Promise<Date | null> {
    const rows: unknown = await this.getRepository().manager.query(
      getClaimNextDueStatement({
        due: `mp."nextPingAt"`,
        sources: [
          {
            from: `"MonitorProbe" mp
            INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
            INNER JOIN "Project" p ON mp."projectId" = p."_id"`,
            where: `mp."probeId" = $1
              AND mp."isEnabled" = true`,
          },
        ],
        claimable: Service.getProbeableSql("$4"),
      }),
      getClaimNextDueParameters({
        probeId: data.probeId,
        after: data.after,
        ruleParameters: [
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      }),
    );

    return readClaimNextDue(rows);
  }

  /*
   * For each probe, how many monitor probes the claim would hand it
   * (getProbeableSql) and how many of them were due at or before
   * `lateBefore`: what OneUptime Health > Capacity reads to say a global
   * probe is falling behind its monitors (Types/InstanceCapacity), every
   * five minutes and on each look at the page.
   *
   * One pass of the probe's range of the (probeId, isEnabled, nextPingAt)
   * index a probe, both counts at once; the monitors' half of the rule is
   * read from the Monitor model's partial index, as the pending count's
   * is. PROBES_PER_LATE_CHECK_READ probes a statement.
   */
  public async countMonitorProbesLate(data: {
    probeIds: Array<ObjectID>;
    lateBefore: Date;
  }): Promise<Map<string, { monitors: number; late: number }>> {
    const counts: Map<string, { monitors: number; late: number }> = new Map<
      string,
      { monitors: number; late: number }
    >();
    const probeIds: Array<string> = Array.from(
      new Set(
        data.probeIds
          .map((id: ObjectID): string => {
            return id.toString();
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      ),
    );

    for (
      let start: number = 0;
      start < probeIds.length;
      start += PROBES_PER_LATE_CHECK_READ
    ) {
      const chunk: Array<string> = probeIds.slice(
        start,
        start + PROBES_PER_LATE_CHECK_READ,
      );

      const rows: unknown = await this.getRepository().manager.query(
        `
          SELECT pr."probeId"::text AS "probeId",
            c."monitors",
            c."late"
          FROM unnest($1::uuid[]) AS pr("probeId")
          CROSS JOIN LATERAL (
            SELECT COUNT(*)::int AS "monitors",
              (COUNT(*) FILTER (WHERE mp."nextPingAt" <= $2))::int AS "late"
            FROM "MonitorProbe" mp
            INNER JOIN "Monitor" m ON mp."monitorId" = m."_id"
            INNER JOIN "Project" p ON mp."projectId" = p."_id"
            WHERE mp."probeId" = pr."probeId"
              AND mp."isEnabled" = true
              AND ${Service.getProbeableSql("$3")}
          ) AS c
        `,
        [
          chunk,
          data.lateBefore,
          SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
        ],
      );

      for (const row of Array.isArray(rows) ? rows : []) {
        const probeRow: {
          probeId?: string;
          monitors?: number | string | null;
          late?: number | string | null;
        } = row as {
          probeId?: string;
          monitors?: number | string | null;
          late?: number | string | null;
        };

        if (probeRow.probeId) {
          counts.set(probeRow.probeId, {
            monitors: Number(probeRow.monitors) || 0,
            late: Number(probeRow.late) || 0,
          });
        }
      }
    }

    for (const probeId of probeIds) {
      if (!counts.has(probeId)) {
        counts.set(probeId, { monitors: 0, late: 0 });
      }
    }

    return counts;
  }

  /*
   * Makes every probe of these monitors due now, unless it is due already.
   * For a monitor that may be probed again - turned back on, unarchived,
   * out of its maintenance window, its manual incident resolved - whose
   * probes the claim may have set aside for up to SET_ASIDE_FOR_MINUTES
   * (setAsideUnprobeable): its next check is the next claim, as it was
   * before set-aside existed. A probe switched off on the monitor is made
   * due too, so it is due the moment it is switched back on.
   */
  public async makeDueNowForMonitors(data: {
    monitorIds: Array<ObjectID>;
  }): Promise<void> {
    await this.makeDueNow({ column: "monitorId", ids: data.monitorIds });
  }

  /*
   * The same for monitor probes by their own id: one switched back on
   * (onUpdateSuccess) may have been set aside before it was switched off.
   */
  public async makeDueNowForMonitorProbes(data: {
    monitorProbeIds: Array<ObjectID>;
  }): Promise<void> {
    await this.makeDueNow({ column: "_id", ids: data.monitorProbeIds });
  }

  /*
   * Matches every row it names, not only those with a nextPingAt in the
   * future, and moves each with LEAST: a row a claim is setting aside at
   * this very moment is matched as it was before that claim, waited for,
   * and moved back as that claim left it. Filtered on the future instead,
   * it would be read before the claim's write, left alone, and stay set
   * aside.
   *
   * Each probe with a row switched on among them is marked pending for its
   * monitors (#12311): a probe told when its next monitor comes due asks
   * only then, so one made due now would wait for it.
   */
  private async makeDueNow(data: {
    column: "monitorId" | "_id";
    ids: Array<ObjectID>;
  }): Promise<void> {
    const ids: Array<string> = data.ids
      .map((id: ObjectID): string => {
        return id.toString();
      })
      .filter((id: string): boolean => {
        return ObjectID.isValidUUID(id);
      });

    if (ids.length === 0) {
      return;
    }

    const rows: unknown = await this.getRepository().manager.query(
      `
        WITH "madeDue" AS (
          UPDATE "MonitorProbe"
          SET "nextPingAt" = LEAST(COALESCE("nextPingAt", $2::timestamptz), $2::timestamptz)
          WHERE "${data.column}" = ANY($1::uuid[])
            AND "deletedAt" IS NULL
          RETURNING "probeId", "isEnabled"
        )
        SELECT DISTINCT "probeId"::text AS "probeId"
        FROM "madeDue"
        WHERE "probeId" IS NOT NULL
          AND "isEnabled" = true
      `,
      [ids, OneUptimeDate.getCurrentDate()],
    );

    Service.markProbesPending(
      (Array.isArray(rows) ? rows : []).map((row: unknown): unknown => {
        return (row as { probeId?: unknown } | null)?.probeId;
      }),
    );
  }

  /*
   * Tells each probe, through its pending-work hints, that monitors of its
   * may be due before the time it was last told (#12311): a probe asks for
   * its monitors when the next one comes due, as the answer to its last
   * ask said, so one added, switched back on or made due early would wait
   * for that, up to its five-minute fallback. Without waiting for Redis,
   * and never throws: the write that made them due is saved already.
   */
  public static markProbesPending(probeIds: Array<unknown>): void {
    const marked: Set<string> = new Set<string>();

    for (const probeId of probeIds) {
      const id: string =
        probeId instanceof ObjectID
          ? probeId.toString()
          : typeof probeId === "string"
            ? probeId
            : "";

      if (!ObjectID.isValidUUID(id) || marked.has(id)) {
        continue;
      }

      marked.add(id);
      ProbePendingWorkHints.markPendingWithoutWaiting(
        new ObjectID(id),
        ProbePendingWorkFeature.Monitors,
      );
    }
  }

  /*
   * Whether a monitor probe may be handed to its probe now, as SQL over the
   * aliases the claim's statements use - `mp` (the MonitorProbe), `m` (its
   * Monitor) and `p` (its Project) - with the served subscription statuses
   * bound as `statusesParameter`. The claim's read keeps the rows it is
   * true for, the set-aside moves the rows it is not true for, and the
   * pending count counts the first kind: one definition, so a row the
   * claim would hand out is never one the set-aside moves.
   *
   * The monitor's four pause flags (MonitorPauseState: archived, switched
   * off, held by a manual incident, in a maintenance window), and the
   * project's getActiveProjectStatusQuery: not deleted or blocked, and its
   * subscriptions not inactive. Read through LEFT JOINs a missing monitor
   * or project is NULL here, never true. OneUptime Health counts the
   * monitors of a global probe that stopped reporting by it too (#12953).
   */
  public static getProbeableSql(statusesParameter: string): string {
    return [
      `mp."deletedAt" IS NULL`,
      `m."isArchived" = false`,
      `m."disableActiveMonitoring" = false`,
      `m."disableActiveMonitoringBecauseOfManualIncident" = false`,
      `m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false`,
      `m."deletedAt" IS NULL`,
      `p."deletedAt" IS NULL`,
      `p."isBlocked" = false`,
      `(p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
      `(p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY(${statusesParameter}::text[]))`,
    ].join("\n          AND ");
  }

  // A timestamptz as node-postgres hands it back, or null.
  private static toDate(value: Date | string | null | undefined): Date | null {
    if (!value) {
      return null;
    }

    const date: Date = value instanceof Date ? value : new Date(value);

    return isNaN(date.getTime()) ? null : date;
  }

  /*
   * On a create the probe is checked below with
   * ProbeService.isProbeAttachableToProject: the project's own probes and the
   * global ones, in one answer for an id from another project and one that
   * matches nothing. Nobody can change a monitor probe's probe (the column
   * takes no update); an update naming one gets the generic check, which
   * counts the global probes as the project's too.
   */
  protected override getRelationsCheckedByService(
    write?: ProjectReferenceWrite,
  ): Array<string> {
    return write?.kind === "update" ? [] : ["probe"];
  }

  /*
   * A probe's latest check is kept as the probe sent it: probe agreement
   * judges it again against the criteria (MonitorResource
   * .checkProbeAgreement), and a filter on the body needs the body. Everyone
   * else reads it cut as the monitor's logs are (MonitorRecordEvidence) -
   * the Probes page, the monitor's overview, the API - so every read that is
   * not OneUptime's own gets the redacted copy.
   */
  protected override async onFindSuccess(
    onFind: OnFind<MonitorProbe>,
    items: Array<MonitorProbe>,
  ): Promise<OnFind<MonitorProbe>> {
    if (!onFind.findBy.props.isRoot) {
      await this.redactLastChecksForReaders(items);
    }

    return { ...onFind, carryForward: items };
  }

  private async redactLastChecksForReaders(
    items: Array<MonitorProbe>,
  ): Promise<void> {
    const rows: Array<MonitorProbe> = items.filter(
      (item: MonitorProbe): boolean => {
        return Boolean(
          item.lastMonitoringLog &&
            typeof item.lastMonitoringLog === "object" &&
            Object.keys(item.lastMonitoringLog).length > 0,
        );
      },
    );

    if (rows.length === 0) {
      return;
    }

    // Each row's monitor: its switch and its steps decide what is shown.
    const monitorIdOfRow: Map<MonitorProbe, string> = new Map();
    const rowsWithoutMonitorId: Array<MonitorProbe> = [];

    for (const row of rows) {
      const monitorId: string | undefined =
        row.monitorId?.toString() || row.monitor?.id?.toString();

      if (monitorId) {
        monitorIdOfRow.set(row, monitorId);
      } else if (row.id) {
        rowsWithoutMonitorId.push(row);
      }
    }

    // A read that did not select the monitor's id still gets its monitor's rules.
    if (rowsWithoutMonitorId.length > 0) {
      const found: Array<MonitorProbe> = await this.findBy({
        query: {
          _id: QueryHelper.any(
            rowsWithoutMonitorId.map((row: MonitorProbe): ObjectID => {
              return row.id!;
            }),
          ),
        },
        select: {
          _id: true,
          monitorId: true,
        },
        limit: rowsWithoutMonitorId.length,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      const monitorIdOfRowId: Map<string, string> = new Map();

      for (const item of found) {
        if (item.id && item.monitorId) {
          monitorIdOfRowId.set(item.id.toString(), item.monitorId.toString());
        }
      }

      for (const row of rowsWithoutMonitorId) {
        const monitorId: string | undefined = monitorIdOfRowId.get(
          row.id!.toString(),
        );

        if (monitorId) {
          monitorIdOfRow.set(row, monitorId);
        }
      }
    }

    const monitorIds: Array<string> = Array.from(
      new Set<string>(monitorIdOfRow.values()),
    );

    const monitors: Array<Monitor> =
      monitorIds.length > 0
        ? await MonitorService.findBy({
            query: {
              _id: QueryHelper.any(
                monitorIds.map((id: string): ObjectID => {
                  return new ObjectID(id);
                }),
              ),
            },
            select: {
              _id: true,
              keepResponseContent: true,
              monitorSteps: true,
            },
            limit: monitorIds.length,
            skip: 0,
            props: {
              isRoot: true,
            },
          })
        : [];

    const monitorById: Map<string, Monitor> = new Map();

    for (const monitor of monitors) {
      if (monitor.id) {
        monitorById.set(monitor.id.toString(), monitor);
      }
    }

    for (const row of rows) {
      const monitorId: string | undefined = monitorIdOfRow.get(row);

      row.lastMonitoringLog = MonitorRecordEvidence.redactLastChecks({
        lastChecks: row.lastMonitoringLog as unknown as JSONObject,
        monitor: monitorId ? monitorById.get(monitorId) : undefined,
      }) as unknown as MonitorStepProbeResponse;
    }
  }

  protected override async onBeforeCreate(
    createBy: CreateBy<MonitorProbe>,
  ): Promise<OnCreate<MonitorProbe>> {
    await super.onBeforeCreate(createBy);

    const createData: Record<string, unknown> =
      createBy.data as unknown as Record<string, unknown>;

    /*
     * The monitor, the probe and the project, each under either of its names:
     * the two must agree (RelationIdUtil.readConsistent), so the probe
     * checked below is the probe attached.
     */
    const monitorId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      ["monitorId", "monitor"],
      "Monitor",
    );
    const probeId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      ["probeId", "probe"],
      "Probe",
    );
    const projectId: ObjectID | null = RelationIdUtil.readConsistent(
      createData,
      ["projectId", "project"],
      "Project",
    );

    if (monitorId && probeId) {
      const monitorProbe: MonitorProbe | null = await this.findOneBy({
        query: {
          monitorId: monitorId,
          probeId: probeId,
        },
        select: {
          _id: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (monitorProbe) {
        throw new BadDataException("Probe is already added to this monitor.");
      }
    }

    /*
     * The probe id on a create comes straight from the browser (the
     * Monitor > Probes table posts it), so it has to be checked against the
     * tenant exactly like the monitor-create path does - otherwise another
     * project's probe can be attached to this monitor.
     */
    if (probeId && projectId) {
      const isProbeAttachable: boolean =
        await ProbeService.isProbeAttachableToProject({
          probeId: probeId,
          projectId: projectId,
        });

      if (!isProbeAttachable) {
        throw new BadDataException(
          "Probe not found or it does not belong to this project.",
        );
      }
    }

    // Check if the monitor type supports probes
    if (monitorId) {
      const monitor: Monitor | null = await MonitorService.findOneById({
        id: monitorId,
        select: {
          monitorType: true,
        },
        props: {
          isRoot: true,
        },
      });

      if (
        monitor?.monitorType &&
        !MonitorTypeHelper.isProbableMonitor(monitor.monitorType)
      ) {
        throw new BadDataException(
          "Probes cannot be added to this monitor type.",
        );
      }
    }

    if (!createBy.data.nextPingAt) {
      createBy.data.nextPingAt = OneUptimeDate.getCurrentDate();
    }

    if (!createBy.data.lastPingAt) {
      createBy.data.lastPingAt = OneUptimeDate.getCurrentDate();
    }

    return { createBy, carryForward: null };
  }

  protected override async onCreateSuccess(
    onCreate: OnCreate<MonitorProbe>,
    createdItem: MonitorProbe,
  ): Promise<MonitorProbe> {
    /*
     * Refresh only the monitor this probe was just added to. Do NOT call
     * refreshProbeStatus(probeId) here: a global/shared probe can be attached
     * to thousands of monitors, and refreshing every one of them on a single
     * create storms the database and can 500 the request.
     */
    if (createdItem.monitorId) {
      await this.refreshMonitorStatusSafely(createdItem.monitorId);
    }

    /*
     * A probe added to a monitor can change which network device it checks
     * (issue #9904): its tie is worked out again. Not while the monitor is
     * being created - its tie was worked out from the very probes it is
     * created with, and one row at a time would read the rows before the
     * last one as its probes.
     */
    if (
      createdItem.monitorId &&
      !Service.isCreatedWithItsMonitor(onCreate.createBy)
    ) {
      await MonitorTieOnProbeChange.followProbesOf([createdItem.monitorId]);
    }

    /*
     * Due now (onBeforeCreate): its probe asks for it within seconds, not
     * when the answer to its last ask said its next monitor comes due
     * (#12311).
     */
    ProbePendingWorkHints.markPendingWithoutWaiting(
      createdItem.probeId,
      ProbePendingWorkFeature.Monitors,
    );

    return Promise.resolve(createdItem);
  }

  /*
   * Marks a create of one of the probes a new monitor is created with
   * (MonitorService.createMonitorProbes): the tie of a new monitor is worked
   * out from all of them before it exists, so none of them asks again.
   * Only OneUptime's own creates are marked.
   */
  public static readonly CREATED_WITH_ITS_MONITOR: string =
    "isCreatedWithItsMonitor";

  public static isCreatedWithItsMonitor(
    createBy: CreateBy<MonitorProbe>,
  ): boolean {
    return (
      Boolean(createBy.props.isRoot) &&
      createBy.miscDataProps?.[Service.CREATED_WITH_ITS_MONITOR] === true
    );
  }

  protected override async onBeforeUpdate(
    updateBy: UpdateBy<MonitorProbe>,
  ): Promise<OnUpdate<MonitorProbe>> {
    await super.onBeforeUpdate(updateBy);

    const updateData: Record<string, unknown> =
      updateBy.data as unknown as Record<string, unknown>;

    const updatesProbe: boolean =
      updateData["probe"] !== undefined || updateData["probeId"] !== undefined;

    if (!updatesProbe) {
      return { updateBy, carryForward: null };
    }

    const newProbeId: ObjectID | null = RelationIdUtil.readConsistent(
      updateData,
      ["probeId", "probe"],
      "Probe",
    );

    if (!newProbeId) {
      throw new BadDataException("Probe is required.");
    }

    const existingRows: Array<MonitorProbe> =
      await this.findRowsAndHoldUpdateToThem(updateBy, {
        _id: true,
        monitorId: true,
        probeId: true,
        projectId: true,
      });

    const attachableByProject: Map<string, boolean> = new Map();
    const monitorsTargetingNewProbe: Set<string> = new Set();
    const changedRowIds: Array<ObjectID> = [];
    const changedMonitorIds: Array<ObjectID> = [];
    const seenMonitorIds: Set<string> = new Set();

    for (const row of existingRows) {
      if (!row.id) {
        continue;
      }

      if (row.probeId?.toString() === newProbeId.toString()) {
        continue;
      }

      if (row.projectId) {
        const projectKey: string = row.projectId.toString();
        let isAttachable: boolean | undefined =
          attachableByProject.get(projectKey);

        if (isAttachable === undefined) {
          isAttachable = await ProbeService.isProbeAttachableToProject({
            probeId: newProbeId,
            projectId: row.projectId,
          });
          attachableByProject.set(projectKey, isAttachable);
        }

        if (!isAttachable) {
          throw new BadDataException(
            "Probe not found or it does not belong to this project.",
          );
        }
      }

      if (row.monitorId) {
        const monitorKey: string = row.monitorId.toString();

        if (monitorsTargetingNewProbe.has(monitorKey)) {
          throw new BadDataException("Probe is already added to this monitor.");
        }

        monitorsTargetingNewProbe.add(monitorKey);

        const existingConflict: MonitorProbe | null = await this.findOneBy({
          query: {
            monitorId: row.monitorId,
            probeId: newProbeId,
            _id: QueryHelper.notEquals(row.id),
          },
          select: {
            _id: true,
          },
          props: {
            isRoot: true,
          },
        });

        if (existingConflict) {
          throw new BadDataException("Probe is already added to this monitor.");
        }

        if (!seenMonitorIds.has(monitorKey)) {
          seenMonitorIds.add(monitorKey);
          changedMonitorIds.push(row.monitorId);
        }
      }

      changedRowIds.push(row.id);
    }

    return {
      updateBy,
      carryForward: {
        probeChangedRowIds: changedRowIds,
        probeChangedMonitorIds: changedMonitorIds,
        probeChangedTo: newProbeId,
      },
    };
  }

  protected override async onUpdateSuccess(
    onUpdate: OnUpdate<MonitorProbe>,
    updatedItemIds: ObjectID[],
  ): Promise<OnUpdate<MonitorProbe>> {
    const probeChangedRowIds: Array<ObjectID> =
      (onUpdate.carryForward?.probeChangedRowIds as Array<ObjectID>) || [];
    const probeChangedMonitorIds: Array<ObjectID> =
      (onUpdate.carryForward?.probeChangedMonitorIds as Array<ObjectID>) || [];

    const updatedIdSet: Set<string> = new Set(
      updatedItemIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    const actuallyChangedRowIds: Array<ObjectID> = probeChangedRowIds.filter(
      (id: ObjectID): boolean => {
        return updatedIdSet.has(id.toString());
      },
    );

    /*
     * When a row is reassigned to a different probe, clear the old probe's
     * cached log and schedule an immediate check on the new probe using a
     * root update (those columns are ServerOwned.Always).
     */
    if (actuallyChangedRowIds.length > 0) {
      const now: Date = OneUptimeDate.getCurrentDate();

      try {
        for (const rowId of actuallyChangedRowIds) {
          await this.updateOneById({
            id: rowId,
            data: {
              lastMonitoringLog: {} as any,
              // No step's check left, so none of their times (MonitorProbeLastCheckTimes).
              lastCheckTimes: {} as any,
              lastPingAt: now,
              nextPingAt: now,
            },
            props: {
              isRoot: true,
              ignoreHooks: true,
            },
          });
        }
      } catch (err) {
        logger.error(err);
      }

      // Due now on the new probe, which hears of it within seconds (#12311).
      Service.markProbesPending([onUpdate.carryForward?.probeChangedTo]);
    }

    /*
     * Switched back on: due now, as it would be had it never been set aside
     * (setAsideUnprobeable) before it was switched off. Its own try, like
     * the status refresh below: the row is saved already.
     */
    if (onUpdate.updateBy.data.isEnabled === true) {
      try {
        await this.makeDueNowForMonitorProbes({
          monitorProbeIds: updatedItemIds,
        });
      } catch (err) {
        logger.error(err);
      }
    }

    // Refresh the status of every monitor whose probe assignment or enabled flag changed.
    const monitorIdsToRefresh: Array<ObjectID> = [...probeChangedMonitorIds];
    const seenMonitorIds: Set<string> = new Set(
      probeChangedMonitorIds.map((id: ObjectID): string => {
        return id.toString();
      }),
    );

    if (onUpdate.updateBy.data.isEnabled !== undefined) {
      const monitorProbes: Array<MonitorProbe> = await this.findBy({
        query: {
          _id: QueryHelper.any(updatedItemIds),
        },
        select: {
          monitorId: true,
        },
        limit: LIMIT_PER_PROJECT,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

      for (const monitorProbe of monitorProbes) {
        if (
          monitorProbe.monitorId &&
          !seenMonitorIds.has(monitorProbe.monitorId.toString())
        ) {
          seenMonitorIds.add(monitorProbe.monitorId.toString());
          monitorIdsToRefresh.push(monitorProbe.monitorId);
        }
      }
    }

    for (const monitorId of monitorIdsToRefresh) {
      /*
       * Refresh only the monitor whose probe row changed. Do NOT call
       * refreshProbeStatus(probeId) here: a global/shared probe can be
       * attached to thousands of monitors, and refreshing all of them on a
       * single edit storms the database and 500s the request (the row itself
       * is already saved by this point).
       */
      await this.refreshMonitorStatusSafely(monitorId);
    }

    if (probeChangedMonitorIds.length > 0) {
      await MonitorTieOnProbeChange.followProbesOf(probeChangedMonitorIds);
    }

    return onUpdate;
  }

  /*
   * Removing a probe from a monitor changes the same aggregate that adding one
   * or toggling isEnabled changes - Monitor.isNoProbeEnabledOnThisMonitor and
   * isAllProbesDisconnectedFromThisMonitor. Without these hooks, deleting the
   * last probe left the monitor claiming it was still being watched: no
   * "No Probe Enabled" banner and no owner notification, even though nothing
   * was monitoring it any more.
   *
   * The monitorIds have to be read before the delete, because after it the
   * rows are gone.
   */
  protected override async onBeforeDelete(
    deleteBy: DeleteBy<MonitorProbe>,
  ): Promise<OnDelete<MonitorProbe>> {
    // The rows the delete removes, and the delete held to them.
    const itemsToDelete: Array<MonitorProbe> =
      await this.findRowsAndHoldDeleteToThem(deleteBy, {
        monitorId: true,
      });

    return {
      deleteBy,
      carryForward: {
        monitorIds: itemsToDelete
          .map((item: MonitorProbe) => {
            return item.monitorId;
          })
          .filter((monitorId: ObjectID | undefined) => {
            return Boolean(monitorId);
          }) as Array<ObjectID>,
      },
    };
  }

  protected override async onDeleteSuccess(
    onDelete: OnDelete<MonitorProbe>,
    _itemIdsBeforeDelete: Array<ObjectID>,
  ): Promise<OnDelete<MonitorProbe>> {
    const monitorIds: Array<ObjectID> =
      (onDelete.carryForward?.monitorIds as Array<ObjectID>) || [];

    const refreshedMonitorIds: Set<string> = new Set();

    for (const monitorId of monitorIds) {
      // A bulk delete can touch the same monitor many times over.
      if (refreshedMonitorIds.has(monitorId.toString())) {
        continue;
      }

      refreshedMonitorIds.add(monitorId.toString());

      await this.refreshMonitorStatusSafely(monitorId);
    }

    /*
     * A probe taken off a monitor can change which network device it
     * checks (issue #9904): each monitor's tie is worked out again, once.
     */
    await MonitorTieOnProbeChange.followProbesOf(monitorIds);

    return onDelete;
  }

  /*
   * Refresh a single monitor's aggregate probe status without letting a
   * failure bubble up. These refreshes run in post-commit hooks
   * (onCreateSuccess / onUpdateSuccess / onDeleteSuccess) after the
   * MonitorProbe row is already persisted, so a status-refresh error must not
   * turn a successful save into a 500 for the user — log it instead.
   */
  private async refreshMonitorStatusSafely(monitorId: ObjectID): Promise<void> {
    try {
      await MonitorService.refreshMonitorProbeStatus(monitorId);
    } catch (err) {
      logger.error(err);
    }
  }
}

export default new Service();
