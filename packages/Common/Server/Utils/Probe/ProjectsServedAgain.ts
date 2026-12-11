import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import logger from "../Logger";
import {
  SET_ASIDE_FOR_MINUTES,
  SET_ASIDE_SPREAD_IN_MINUTES,
  readMadeDueProbeIds,
} from "./ClaimSetAside";
import ProbePendingWorkHints from "./ProbePendingWorkHints";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../../Types/Billing/SubscriptionStatus";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import { ProbePendingWorkFeature } from "../../../Types/Probe/ProbePendingWork";
import { DataSource } from "typeorm";

/*
 * A PROJECT SERVED AGAIN - UNBLOCKED, OR ITS SUBSCRIPTIONS ACTIVE AGAIN - HAS
 * ITS PROBES' WORK DONE WITHIN SECONDS (#12697).
 *
 * The probes' claims hand out nothing of a project that is not served:
 * deleted, blocked by a master admin, or with either subscription in an
 * inactive status (ProjectService.getActiveProjectStatusQuery). Each claim
 * also sets aside the due rows it steps over, SET_ASIDE_FOR_MINUTES on plus
 * up to SET_ASIDE_SPREAD_IN_MINUTES (Utils/Probe/ClaimSetAside), so while a
 * project is not served each of its due rows is moved up to twenty minutes
 * on, and again every time it comes due. A project paid for or unblocked
 * waited that long for its first check, collection or scan. And a probe
 * asks again only when the server last said its next work comes due - an
 * answer that left the project's rows out - or at its five-minute fallback
 * (#12311), so up to five minutes more.
 *
 * Now a write that serves a project again makes due now each row of its
 * probe work that a set-aside may have moved - due within
 * RESUME_DUE_WITHIN_MINUTES, or with no due time - and tells each probe the
 * rows are on (ProbePendingWorkHints.markProbesPending), as switching a
 * monitor back on does (MonitorProbeService.makeDueNow). A row due later
 * was never set aside: it keeps its time, and its probe hears of it at its
 * next ask, before it comes due. A row no probe works - a store a worker
 * scans, a vCenter its agent collects - keeps its own schedule.
 *
 * Only a project that was not served before the write and is after it: a
 * move between two active statuses makes nothing due. The writer reads
 * which projects were served before it writes (readServedBefore) and hands
 * that to resume once it has.
 *
 * Never throws: the write is saved already, and a row this misses comes
 * due when its set-aside ends, as before.
 */

/*
 * The furthest on a set-aside moves a row, and a minute more for a claim
 * whose clock runs a little ahead of this server's.
 */
export const RESUME_DUE_WITHIN_MINUTES: number =
  SET_ASIDE_FOR_MINUTES + SET_ASIDE_SPREAD_IN_MINUTES + 1;

// A table of probe work, as the claims that set its rows aside read it.
export interface ProbeWorkTable {
  table: string;
  // When a probe next does each kind of the row's work.
  dueColumns: Array<string>;
  // What a probe is told is waiting when they are made due.
  features: Array<ProbePendingWorkFeature>;
  // The probe the row is on.
  probeColumn: string;
  /*
   * For a row that names no probe, the parent whose probe works it, as its
   * claim reads it: an OpenStack check runs from its cloud's probe.
   */
  parentProbe?:
    | { table: string; idColumn: string; probeColumn: string }
    | undefined;
  // The rows of the table a probe works: the others keep their own schedule.
  where: string;
}

/*
 * Every table a probe's claim sets rows aside in (getClaimSetAsideStatement,
 * MonitorProbeService.setAsideUnprobeable,
 * NetworkDeviceService.setAsideUnpollable).
 */
export const PROBE_WORK_TABLES: ReadonlyArray<ProbeWorkTable> = [
  {
    table: "MonitorProbe",
    dueColumns: ["nextPingAt"],
    features: [ProbePendingWorkFeature.Monitors],
    probeColumn: "probeId",
    /*
     * A probe switched off on its monitor is made due when it is switched
     * back on (MonitorProbeService.onUpdateSuccess).
     */
    where: `"probeId" IS NOT NULL
            AND "isEnabled" = true`,
  },
  {
    table: "NetworkDevice",
    dueColumns: ["nextPollAt"],
    features: [ProbePendingWorkFeature.NetworkDevices],
    probeColumn: "probeId",
    where: `"probeId" IS NOT NULL`,
  },
  {
    table: "VMwareVCenter",
    dueColumns: ["nextCollectionAt"],
    features: [ProbePendingWorkFeature.VMware],
    probeColumn: "collectionProbeId",
    where: `"collectionProbeId" IS NOT NULL`,
  },
  {
    table: "XcpNgConnection",
    dueColumns: ["nextCollectionAt"],
    features: [ProbePendingWorkFeature.XcpNg],
    probeColumn: "collectionProbeId",
    where: `"collectionProbeId" IS NOT NULL`,
  },
  {
    table: "StorageArrayConnection",
    dueColumns: ["nextCollectionAt"],
    features: [ProbePendingWorkFeature.StorageArray],
    probeColumn: "collectionProbeId",
    where: `"collectionProbeId" IS NOT NULL`,
  },
  {
    table: "Host",
    dueColumns: ["nextCollectionAt"],
    features: [ProbePendingWorkFeature.HostCollection],
    probeColumn: "collectionProbeId",
    where: `"collectionMethod" = 'Probe'
            AND "collectionProbeId" IS NOT NULL`,
  },
  {
    table: "OpenStackCloud",
    dueColumns: ["nextCollectionAt"],
    features: [ProbePendingWorkFeature.OpenStackWork],
    probeColumn: "collectionProbeId",
    where: `"collectionProbeId" IS NOT NULL`,
  },
  {
    table: "OpenStackCloudCheck",
    dueColumns: ["nextApiCheckAt", "nextLifecycleCheckAt"],
    features: [ProbePendingWorkFeature.OpenStackChecks],
    probeColumn: "probeId",
    parentProbe: {
      table: "OpenStackCloud",
      idColumn: "openStackCloudId",
      probeColumn: "collectionProbeId",
    },
    where: `(
              "probeId" IS NOT NULL
              OR "openStackCloudId" IN (
                SELECT c."_id" FROM "OpenStackCloud" c
                WHERE c."projectId" = ANY($1::uuid[])
                  AND c."collectionProbeId" IS NOT NULL
              )
            )`,
  },
  {
    // A store no probe scans is the workers' (DataSecurityWorkerClaim).
    table: "DataStore",
    dueColumns: ["nextTableHealthCollectionAt", "nextContentScanAt"],
    features: [
      ProbePendingWorkFeature.DataObservability,
      ProbePendingWorkFeature.DataSecurity,
    ],
    probeColumn: "scanProbeId",
    where: `"scanProbeId" IS NOT NULL`,
  },
];

/*
 * The projects among $1 that are served, by the rule every probe claim reads
 * (getServedProjectSql), with the served statuses bound as $2.
 */
export const SERVED_PROJECTS_STATEMENT: string = `
        SELECT p."_id"::text AS "id"
        FROM "Project" p
        WHERE p."_id" = ANY($1::uuid[])
          AND p."deletedAt" IS NULL
          AND p."isBlocked" = false
          AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
          AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))
      `;

// The columns of a project's subscription statuses.
const SUBSCRIPTION_STATUS_COLUMNS: Array<string> = [
  "paymentProviderSubscriptionStatus",
  "paymentProviderMeteredSubscriptionStatus",
];

/*
 * Makes the rows of `table` of the projects $1 due now ($2) in each due
 * column a set-aside may have moved - due by $3, or with no due time - and
 * answers the probes they are on, each once, as "probeId". A later due time
 * is kept.
 *
 * Matches every row due by $3, not only those due in the future, and moves
 * each with LEAST: a row a claim is setting aside at this very moment is
 * matched as it was, waited for, and moved back as that claim left it
 * (getMakeDueNowStatement).
 */
export function getResumeStatement(table: ProbeWorkTable): string {
  const assignments: string = table.dueColumns
    .map((column: string): string => {
      return `"${column}" = CASE WHEN "${column}" > $3::timestamptz THEN "${column}" ELSE LEAST(COALESCE("${column}", $2::timestamptz), $2::timestamptz) END`;
    })
    .join(",\n            ");

  const isAnyDueByThen: string = table.dueColumns
    .map((column: string): string => {
      return `"${column}" IS NULL OR "${column}" <= $3::timestamptz`;
    })
    .join("\n              OR ");

  const parent: ProbeWorkTable["parentProbe"] = table.parentProbe;

  const returning: string = parent
    ? `"${table.probeColumn}", "${parent.idColumn}"`
    : `"${table.probeColumn}"`;

  const probe: string = parent
    ? `COALESCE(md."${table.probeColumn}", parent."${parent.probeColumn}")`
    : `md."${table.probeColumn}"`;

  const parentJoin: string = parent
    ? `\n        LEFT JOIN "${parent.table}" parent ON parent."_id" = md."${parent.idColumn}"`
    : "";

  return `
        WITH "madeDue" AS (
          UPDATE "${table.table}"
          SET ${assignments}
          WHERE "projectId" = ANY($1::uuid[])
            AND "deletedAt" IS NULL
            AND ${table.where}
            AND (
              ${isAnyDueByThen}
            )
          RETURNING ${returning}
        )
        SELECT DISTINCT ${probe}::text AS "probeId"
        FROM "madeDue" md${parentJoin}
        WHERE ${probe} IS NOT NULL
      `;
}

// The ids that are ids, as text, each once.
function idsOf(projectIds: Array<ObjectID>): Array<string> {
  const ids: Set<string> = new Set();

  for (const projectId of projectIds) {
    const id: string = projectId ? projectId.toString() : "";

    if (ObjectID.isValidUUID(id)) {
      ids.add(id);
    }
  }

  return Array.from(ids);
}

function messageOf(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

export default class ProjectsServedAgain {
  /*
   * Whether a write of these Project columns may serve a project again:
   * isBlocked written false, or a subscription status written that is
   * served (an active one, or none).
   */
  public static mayServeAgain(data: unknown): boolean {
    if (!data || typeof data !== "object") {
      return false;
    }

    const written: Record<string, unknown> = data as Record<string, unknown>;

    if (written["isBlocked"] === false) {
      return true;
    }

    return SUBSCRIPTION_STATUS_COLUMNS.some((column: string): boolean => {
      const status: unknown = written[column];

      return (
        status !== undefined &&
        SubscriptionStatusUtil.isSubscriptionActive(
          (status as SubscriptionStatus | null) || undefined,
        )
      );
    });
  }

  /*
   * Before a write of `data` to these projects: those served now, for
   * resume to compare with once it is written. Null, read nothing, when the
   * write cannot serve a project again (mayServeAgain): resume then does
   * nothing.
   */
  public static async readServedBefore(
    projectIds: Array<ObjectID>,
    data: unknown,
  ): Promise<Set<string> | null> {
    if (!ProjectsServedAgain.mayServeAgain(data)) {
      return null;
    }

    return await ProjectsServedAgain.readServed(projectIds);
  }

  /*
   * The projects among these that are served now, by id: one read. Null when
   * it could not be read, which resume takes as nothing to do.
   */
  public static async readServed(
    projectIds: Array<ObjectID>,
  ): Promise<Set<string> | null> {
    const ids: Array<string> = idsOf(projectIds);

    if (ids.length === 0) {
      return new Set();
    }

    try {
      const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

      if (!dataSource) {
        return null;
      }

      const rows: unknown = await dataSource.query(SERVED_PROJECTS_STATEMENT, [
        ids,
        SubscriptionStatusUtil.getActiveSubscriptionStatuses(),
      ]);

      return new Set(
        (Array.isArray(rows) ? rows : [])
          .map((row: unknown): string => {
            const id: unknown = (row as { id?: unknown } | null)?.id;

            return typeof id === "string" ? id : "";
          })
          .filter((id: string): boolean => {
            return ObjectID.isValidUUID(id);
          }),
      );
    } catch (err) {
      logger.error(
        `ProjectsServedAgain could not read whether projects ${ids.join(", ")} are served; any served again has its probe work picked up when it next comes due: ${messageOf(err)}`,
      );

      return null;
    }
  }

  /*
   * After a write to these projects: each served now that was not among
   * `servedBefore` has its probe work made due now, and each probe that work
   * is on is told. Nothing when `servedBefore` is null. Never throws.
   */
  public static async resume(data: {
    projectIds: Array<ObjectID>;
    servedBefore: Set<string> | null;
  }): Promise<void> {
    const servedBefore: Set<string> | null = data.servedBefore;

    if (!servedBefore) {
      return;
    }

    const notServedBefore: Array<ObjectID> = data.projectIds.filter(
      (projectId: ObjectID): boolean => {
        return Boolean(projectId) && !servedBefore.has(projectId.toString());
      },
    );

    if (notServedBefore.length === 0) {
      return;
    }

    const servedNow: Set<string> | null =
      await ProjectsServedAgain.readServed(notServedBefore);

    if (!servedNow || servedNow.size === 0) {
      return;
    }

    const projectIds: Array<string> = Array.from(servedNow);
    const now: Date = OneUptimeDate.getCurrentDate();
    const parameters: Array<unknown> = [
      projectIds,
      now,
      OneUptimeDate.addRemoveMinutes(now, RESUME_DUE_WITHIN_MINUTES),
    ];

    const probesTold: Set<string> = new Set();

    for (const table of PROBE_WORK_TABLES) {
      for (const probeId of await ProjectsServedAgain.resumeTable(
        table,
        parameters,
      )) {
        probesTold.add(probeId);
      }
    }

    logger.info(
      `Projects ${projectIds.join(", ")} are served again: their probe work is due now, and ${probesTold.size} probe(s) were told.`,
    );
  }

  // One table's rows, and the probes they are on told. Never throws.
  private static async resumeTable(
    table: ProbeWorkTable,
    parameters: Array<unknown>,
  ): Promise<Array<string>> {
    let probeIds: Array<string> = [];

    try {
      const dataSource: DataSource | null = PostgresAppInstance.getDataSource();

      if (!dataSource) {
        return [];
      }

      probeIds = readMadeDueProbeIds(
        await dataSource.query(getResumeStatement(table), parameters),
      );
    } catch (err) {
      logger.error(
        `ProjectsServedAgain could not make the ${table.table} rows of projects served again due now; they are picked up when they next come due: ${messageOf(err)}`,
      );

      return [];
    }

    await ProbePendingWorkHints.markProbesPending({
      features: table.features,
      readProbeIds: async (): Promise<Array<string>> => {
        return probeIds;
      },
    });

    return probeIds;
  }
}
