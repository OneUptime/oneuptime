import ObjectID from "../../../Types/ObjectID";
import { KubernetesComplianceResponse } from "../../../Types/Kubernetes/Compliance/KubernetesComplianceApiTypes";
import {
  KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES,
  KubernetesComplianceSummary,
  getKubernetesComplianceSummaryNextDueAt,
  summarizeKubernetesCompliance,
} from "../../../Types/Kubernetes/Compliance/KubernetesComplianceSummary";
import KubernetesClusterService from "../../Services/KubernetesClusterService";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import KubernetesClusterCompliance from "./KubernetesClusterCompliance";

/*
 * EACH CLUSTER'S COMPLIANCE SUMMARY, KEPT FRESH (#9876).
 *
 * Kubernetes' Compliance page compares every cluster's hardening from the
 * summary on each cluster's record (KubernetesComplianceSummary), so no
 * visit scores a cluster. A summary is worked out from the very answer the
 * cluster's own Compliance page draws, and written:
 *
 *   - when that page is read: the answer is at hand, so the summary of a
 *     cluster someone just changed a switch on, or accepted a finding of,
 *     is that change's at once (KubernetesResourceAPI.getCompliance);
 *   - by the Kubernetes:RefreshComplianceSummaries job, every five minutes,
 *     for each cluster that is due (KubernetesCluster.complianceSummaryDueAt,
 *     #12345): one never scored; one whose inventory changed, no sooner
 *     than KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES after its last
 *     scoring (KubernetesResourceService); one whose compliance settings
 *     changed (DataSecurityComplianceSettingService); one with a finding
 *     accepted until a time that has come; and one whose summary reached
 *     its max age. A cluster nothing changed on is scored every few hours,
 *     not every fifteen minutes, and the job reads the clusters it scores,
 *     not the fleet.
 *
 * Written as OneUptime's own bookkeeping, in one statement and without the
 * update path's hooks: nobody changed the cluster, so nothing is audited,
 * no workflow runs, and updatedAt stays.
 */

// The most clusters one run of the job scores; the rest are next.
export const MAX_SUMMARIES_PER_RUN: number = 100;

/*
 * What a scoring's change mark is: when the cluster is due and when its
 * inventory last changed, to the microsecond, in UTC whatever the
 * session's time zone. Read before a scoring and asked again, by the
 * statement that writes its summary: still the same, nothing that marks
 * the cluster due landed while it scored, and its next scoring is due when
 * the answer says; not the same, an agent's pull or a setting landed in
 * the meantime - perhaps after the scoring read it - and the cluster stays
 * due within KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES. A change is
 * never lost to a scoring that ran beside it.
 */
const TIMESTAMP_TEXT: string = `'YYYY-MM-DD"T"HH24:MI:SS.US'`;

export const COMPLIANCE_SUMMARY_CHANGE_MARK_SQL: string = `concat_ws('|',
  to_char("complianceSummaryDueAt" AT TIME ZONE 'UTC', ${TIMESTAMP_TEXT}),
  COALESCE(to_char("inventoryChangedAt" AT TIME ZONE 'UTC', ${TIMESTAMP_TEXT}), '-'))`;

// The clusters the job looks after: no list shows an archived one.
const SCORED_CLUSTERS_SQL: string = `"isArchived" = false AND "deletedAt" IS NULL`;

export interface ComplianceSummaryCluster {
  id: ObjectID;
  projectId: ObjectID;
  name: string;
  provider: string | null;
}

export interface ComplianceSummaryRefreshResult {
  refreshed: number;
  failed: number;
  // Due but left for the next run: the run's cap or its deadline.
  left: number;
}

interface DueClusterRow {
  _id: string;
  projectId: string;
  name: string | null;
  clusterIdentifier: string | null;
  provider: string | null;
}

export default class KubernetesClusterComplianceSummary {
  /*
   * The cluster's change mark now (COMPLIANCE_SUMMARY_CHANGE_MARK_SQL),
   * read just before it is scored; null for a cluster that is gone.
   */
  @CaptureSpan()
  public static async readChangeMark(
    clusterId: ObjectID,
  ): Promise<string | null> {
    const rows: Array<{ changeMark: string | null }> = await this.query(
      `SELECT ${COMPLIANCE_SUMMARY_CHANGE_MARK_SQL} AS "changeMark"
         FROM "KubernetesCluster" WHERE "_id" = $1`,
      [clusterId.toString()],
    );

    return rows[0]?.changeMark || null;
  }

  /*
   * A cluster's answer, as its summary keeps it, written on its record with
   * when the cluster is due again. `changeMark` is what readChangeMark said
   * before the answer was worked out; with none, the cluster stays due
   * within the refresh interval, as when the mark moved.
   */
  @CaptureSpan()
  public static async store(data: {
    clusterId: ObjectID;
    compliance: KubernetesComplianceResponse;
    refreshedAt: Date;
    changeMark: string | null;
  }): Promise<KubernetesComplianceSummary> {
    const summary: KubernetesComplianceSummary = summarizeKubernetesCompliance(
      data.compliance,
      data.refreshedAt,
    );
    const nextDueAt: Date = getKubernetesComplianceSummaryNextDueAt({
      clusterId: data.clusterId.toString(),
      refreshedAt: data.refreshedAt,
      compliance: data.compliance,
    });
    const dueAgainSoon: Date = new Date(
      data.refreshedAt.getTime() +
        KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES * 60000,
    );

    await this.query(
      `UPDATE "KubernetesCluster"
          SET "complianceSummary" = $2::jsonb,
              "complianceSummaryRefreshedAt" = $3,
              "complianceSummaryDueAt" = CASE
                WHEN $4::text IS NOT NULL
                 AND ${COMPLIANCE_SUMMARY_CHANGE_MARK_SQL} = $4::text
                THEN $5::timestamptz
                ELSE LEAST("complianceSummaryDueAt", $6::timestamptz)
              END
        WHERE "_id" = $1`,
      [
        data.clusterId.toString(),
        JSON.stringify(summary),
        data.refreshedAt,
        data.changeMark,
        nextDueAt,
        dueAgainSoon,
      ],
    );

    return summary;
  }

  /*
   * The summary of an answer just worked out for a person, kept on the
   * cluster. A failure is logged, never handed on: the person asked for
   * the answer, which they get either way.
   */
  public static async storeQuietly(data: {
    clusterId: ObjectID;
    compliance: KubernetesComplianceResponse;
    refreshedAt: Date;
    changeMark: string | null;
  }): Promise<void> {
    try {
      await this.store(data);
    } catch (err) {
      logger.error(
        `Kubernetes compliance summary of cluster ${data.clusterId.toString()} was not stored: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  }

  // One cluster scored now, and its summary kept.
  @CaptureSpan()
  public static async refresh(
    cluster: ComplianceSummaryCluster,
    now: Date,
  ): Promise<KubernetesComplianceSummary> {
    const changeMark: string | null = await this.readChangeMark(cluster.id);
    const compliance: KubernetesComplianceResponse =
      await KubernetesClusterCompliance.readCompliance({
        projectId: cluster.projectId,
        cluster: {
          id: cluster.id,
          name: cluster.name,
          provider: cluster.provider,
        },
        now,
      });

    return await this.store({
      clusterId: cluster.id,
      compliance,
      refreshedAt: now,
      changeMark,
    });
  }

  /*
   * The clusters due, the one due longest first, at most `limit` of them,
   * read by the index on (isArchived, complianceSummaryDueAt): as many rows
   * as the run scores, however many clusters the fleet holds. How many are
   * due in all is counted only when they fill the run.
   */
  @CaptureSpan()
  public static async findDueClusters(data: {
    now: Date;
    limit: number;
  }): Promise<{ due: Array<ComplianceSummaryCluster>; dueCount: number }> {
    const rows: Array<DueClusterRow> = await this.query(
      `SELECT "_id", "projectId", "name", "clusterIdentifier", "provider"
         FROM "KubernetesCluster"
        WHERE ${SCORED_CLUSTERS_SQL} AND "complianceSummaryDueAt" <= $1
        ORDER BY "complianceSummaryDueAt"
        LIMIT $2`,
      [data.now, data.limit],
    );
    let dueCount: number = rows.length;

    if (rows.length >= data.limit) {
      const counted: Array<{ dueCount: number | string }> = await this.query(
        `SELECT count(*) AS "dueCount"
           FROM "KubernetesCluster"
          WHERE ${SCORED_CLUSTERS_SQL} AND "complianceSummaryDueAt" <= $1`,
        [data.now],
      );
      dueCount = Math.max(rows.length, Number(counted[0]?.dueCount || 0));
    }

    return {
      dueCount,
      due: rows.map((row: DueClusterRow): ComplianceSummaryCluster => {
        return {
          id: new ObjectID(row._id.toString()),
          projectId: new ObjectID(row.projectId.toString()),
          name: row.name || row.clusterIdentifier || row._id.toString(),
          provider: row.provider || null,
        };
      }),
    };
  }

  /*
   * What the job does each run: score each cluster that is due, until the
   * cap or the run's deadline. One that fails is logged and left due, so the
   * next run tries it again; the others are scored all the same.
   */
  @CaptureSpan()
  public static async refreshDueClusters(data: {
    now: Date;
    limit?: number | undefined;
    deadline?: JobDeadline | undefined;
  }): Promise<ComplianceSummaryRefreshResult> {
    const { due, dueCount } = await this.findDueClusters({
      now: data.now,
      limit: data.limit || MAX_SUMMARIES_PER_RUN,
    });
    const result: ComplianceSummaryRefreshResult = {
      refreshed: 0,
      failed: 0,
      left: dueCount - due.length,
    };

    for (let index: number = 0; index < due.length; index++) {
      if (data.deadline?.hasPassed()) {
        result.left += due.length - index;
        break;
      }

      const cluster: ComplianceSummaryCluster = due[index]!;

      try {
        await this.refresh(cluster, data.now);
        result.refreshed += 1;
      } catch (err) {
        result.failed += 1;
        logger.error(
          `Kubernetes compliance summary of cluster ${cluster.id.toString()} could not be worked out: ${err instanceof Error ? err.message : String(err)}`,
        );
      }
    }

    return result;
  }

  private static async query<T>(
    sql: string,
    parameters: Array<unknown>,
  ): Promise<Array<T>> {
    return (await KubernetesClusterService.getRepository().manager.query(
      sql,
      parameters,
    )) as Array<T>;
  }
}
