import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/KubernetesContainer";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ColumnLength from "../../Types/Database/ColumnLength";
import ObjectID from "../../Types/ObjectID";
import {
  truncateLongText,
  truncateShortText,
} from "../Utils/Database/TruncateColumnValue";
import logger from "../Utils/Logger";

/*
 * ------------------------------------------------------------------
 * KubernetesContainerService
 *
 * Inventory + latest-metric writes for container rows. Mirrors the
 * shape of KubernetesResourceService but keyed by
 * (podNamespaceKey, podName, name) since containers don't have a
 * top-level metadata.name of their own.
 *
 * Callers:
 *   - OtelLogsIngestService            -> bulkUpsert (snapshot),
 *                                         deleteForPods (a watch's
 *                                         DELETED pod)
 *   - OtelMetricsIngestService         -> bulkUpdateLatestMetrics
 *   - CleanupStaleResources worker     -> deleteStaleForCluster
 * ------------------------------------------------------------------
 */

export interface ParsedKubernetesContainer {
  podNamespaceKey: string;
  podName: string;
  name: string;
  image: string | null;
  state: string | null;
  reason: string | null;
  isReady: boolean | null;
  restartCount: number | null;
  memoryLimitBytes: number | null;
  lastSeenAt: Date;
}

// A pod of a cluster, by the key its containers' rows carry.
export interface KubernetesPodRef {
  podNamespaceKey: string;
  podName: string;
}

export interface ContainerLatestMetric {
  podNamespaceKey: string;
  podName: string;
  name: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  observedAt: Date;
}

const UPSERT_BATCH_SIZE: number = 500;
const STALE_DELETE_WARN_THRESHOLD: number = 500;

const UPSERT_COLUMNS: Array<string> = [
  "projectId",
  "kubernetesClusterId",
  "podNamespaceKey",
  "podName",
  "name",
  "image",
  "state",
  "reason",
  "isReady",
  "restartCount",
  "memoryLimitBytes",
  "lastSeenAt",
  "version",
];

/*
 * What a snapshot says of a container. The agent sends every pod every five
 * minutes and nearly all say the same each time, so updatedAt moves only
 * when one of these changed; lastSeenAt moves every time (#12344).
 */
const SNAPSHOT_COLUMNS: Array<string> = [
  "image",
  "state",
  "reason",
  "isReady",
  "restartCount",
  "memoryLimitBytes",
];

const SNAPSHOT_CHANGED_SQL: string = SNAPSHOT_COLUMNS.map(
  (column: string): string => {
    return `EXCLUDED."${column}" IS DISTINCT FROM "KubernetesContainer"."${column}"`;
  },
).join("\n              OR ");

/*
 * KubernetesContainer's text columns are bounded varchars — podName and
 * image at 500 chars, podNamespaceKey / name / state / reason at 100.
 * The bulk paths below go through manager.query(), which skips the
 * length validation DatabaseService applies to ordinary writes, so a
 * single oversized value aborts the whole 500-row INSERT chunk it rides
 * in. Clamp per value instead, so one pathological pod can never drop
 * the rest of the snapshot.
 */
function sanitizeContainer(
  c: ParsedKubernetesContainer,
): ParsedKubernetesContainer {
  return {
    ...c,
    podNamespaceKey: truncateShortText(c.podNamespaceKey),
    podName: truncateLongText(c.podName),
    name: truncateShortText(c.name),
    image: truncateLongText(c.image),
    state: truncateShortText(c.state),
    reason: truncateShortText(c.reason),
  };
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /**
   * Upsert a batch of parsed containers for a single (project, cluster)
   * pair. Uses ON CONFLICT on the UNIQUE (projectId, clusterId,
   * podNamespaceKey, podName, name) index with a dominance guard on
   * lastSeenAt so out-of-order ingest never regresses a newer snapshot.
   *
   * Note: the upsert deliberately leaves latestCpuPercent /
   * latestMemoryBytes / metricsUpdatedAt untouched — those are owned
   * by the separate metric write path.
   */
  @CaptureSpan()
  public async bulkUpsert(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    containers: Array<ParsedKubernetesContainer>;
  }): Promise<void> {
    if (data.containers.length === 0) {
      return;
    }

    const containers: Array<ParsedKubernetesContainer> = data.containers.map(
      (c: ParsedKubernetesContainer) => {
        const sanitized: ParsedKubernetesContainer = sanitizeContainer(c);
        if (sanitized.podName !== c.podName) {
          logger.warn(
            `KubernetesContainer podName exceeds ${ColumnLength.LongText} chars; truncated to "${sanitized.podName}" (cluster ${data.kubernetesClusterId.toString()}).`,
          );
        }
        return sanitized;
      },
    );

    for (let i: number = 0; i < containers.length; i += UPSERT_BATCH_SIZE) {
      const chunk: Array<ParsedKubernetesContainer> = containers.slice(
        i,
        i + UPSERT_BATCH_SIZE,
      );

      const valueFragments: Array<string> = [];
      const params: Array<unknown> = [];
      let paramIndex: number = 1;

      for (const c of chunk) {
        const placeholders: Array<string> = [];
        for (let p: number = 0; p < UPSERT_COLUMNS.length; p++) {
          placeholders.push(`$${paramIndex++}`);
        }
        valueFragments.push(`(${placeholders.join(", ")})`);

        params.push(
          data.projectId.toString(),
          data.kubernetesClusterId.toString(),
          c.podNamespaceKey,
          c.podName,
          c.name,
          c.image,
          c.state,
          c.reason,
          c.isReady,
          c.restartCount,
          c.memoryLimitBytes !== null && c.memoryLimitBytes !== undefined
            ? Math.trunc(c.memoryLimitBytes).toString()
            : null,
          c.lastSeenAt,
          0, // version (BaseModel @VersionColumn)
        );
      }

      const sql: string = `
        INSERT INTO "KubernetesContainer" (
          "projectId", "kubernetesClusterId",
          "podNamespaceKey", "podName", "name",
          "image", "state", "reason", "isReady", "restartCount",
          "memoryLimitBytes", "lastSeenAt", "version"
        )
        VALUES ${valueFragments.join(", ")}
        ON CONFLICT ("projectId", "kubernetesClusterId", "podNamespaceKey", "podName", "name")
        DO UPDATE SET
          ${SNAPSHOT_COLUMNS.map((column: string): string => {
            return `"${column}" = EXCLUDED."${column}"`;
          }).join(",\n          ")},
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "updatedAt" = CASE
            WHEN ${SNAPSHOT_CHANGED_SQL}
            THEN now() ELSE "KubernetesContainer"."updatedAt" END
        WHERE EXCLUDED."lastSeenAt" >= "KubernetesContainer"."lastSeenAt"
      `;

      await this.getRepository().manager.query(sql, params);
    }
  }

  /**
   * Hard-delete all containers in a cluster whose last snapshot is
   * older than olderThan. Returns the number of deleted rows.
   */
  @CaptureSpan()
  public async deleteStaleForCluster(data: {
    kubernetesClusterId: ObjectID;
    olderThan: Date;
  }): Promise<number> {
    const result: Array<{ affected?: number }> | { affected?: number } =
      await this.getRepository().manager.query(
        `DELETE FROM "KubernetesContainer" WHERE "kubernetesClusterId" = $1 AND "lastSeenAt" < $2`,
        [data.kubernetesClusterId.toString(), data.olderThan],
      );

    let affected: number = 0;
    if (Array.isArray(result) && result.length >= 2) {
      const second: unknown = (result as Array<unknown>)[1];
      if (typeof second === "number") {
        affected = second;
      }
    }

    if (affected > STALE_DELETE_WARN_THRESHOLD) {
      logger.warn(
        `KubernetesContainer cleanup deleted ${affected} stale rows for cluster ${data.kubernetesClusterId.toString()} — larger than expected; investigate agent health.`,
      );
    }

    return affected;
  }

  /*
   * Delete the containers of pods that were deleted (#12488): the rows of
   * every container of each, whatever their names. Returns how many went.
   */
  @CaptureSpan()
  public async deleteForPods(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    pods: Array<KubernetesPodRef>;
  }): Promise<number> {
    let affected: number = 0;

    for (let i: number = 0; i < data.pods.length; i += UPSERT_BATCH_SIZE) {
      const chunk: Array<KubernetesPodRef> = data.pods.slice(
        i,
        i + UPSERT_BATCH_SIZE,
      );
      const params: Array<unknown> = [
        data.projectId.toString(),
        data.kubernetesClusterId.toString(),
      ];
      const valueFragments: Array<string> = chunk.map(
        (pod: KubernetesPodRef): string => {
          // The identity clamps of bulkUpsert, so the rows it wrote match.
          params.push(
            truncateShortText(pod.podNamespaceKey || ""),
            truncateLongText(pod.podName),
          );
          return `($${params.length - 1}::text, $${params.length}::text)`;
        },
      );

      const result: unknown = await this.getRepository().manager.query(
        `DELETE FROM "KubernetesContainer" AS c
          USING (VALUES ${valueFragments.join(", ")}) AS v("ns", "pod")
          WHERE c."projectId" = $1
            AND c."kubernetesClusterId" = $2
            AND c."podNamespaceKey" = v."ns"
            AND c."podName" = v."pod"`,
        params,
      );
      if (Array.isArray(result) && typeof result[1] === "number") {
        affected += result[1];
      }
    }

    return affected;
  }

  /**
   * Update latestCpuPercent/latestMemoryBytes/metricsUpdatedAt for a
   * batch of containers. Plain UPDATE — if the snapshot row doesn't
   * exist yet, the metric write is silently skipped; the next k8s
   * snapshot creates the row and the next metric flush catches up.
   *
   * The WHERE guard ensures out-of-order metric points don't regress
   * a newer observation.
   */
  @CaptureSpan()
  public async bulkUpdateLatestMetrics(data: {
    projectId: ObjectID;
    kubernetesClusterId: ObjectID;
    metrics: Array<ContainerLatestMetric>;
  }): Promise<void> {
    if (data.metrics.length === 0) {
      return;
    }

    /*
     * Build a single CTE-style UPDATE per chunk: VALUES table joined to
     * the live table on the natural key. Cheaper than firing one UPDATE
     * per row and atomic per chunk.
     */
    for (let i: number = 0; i < data.metrics.length; i += UPSERT_BATCH_SIZE) {
      const chunk: Array<ContainerLatestMetric> = data.metrics.slice(
        i,
        i + UPSERT_BATCH_SIZE,
      );

      const valueFragments: Array<string> = [];
      const params: Array<unknown> = [
        data.projectId.toString(),
        data.kubernetesClusterId.toString(),
      ];
      let paramIndex: number = 3;

      for (const m of chunk) {
        valueFragments.push(
          `($${paramIndex++}, $${paramIndex++}, $${paramIndex++}, $${paramIndex++}::numeric, $${paramIndex++}::bigint, $${paramIndex++}::timestamptz)`,
        );
        /*
         * The identity clamps MUST match bulkUpsert's, or this mirror
         * UPDATE would silently miss the row the upsert just wrote
         * under the truncated podName.
         */
        params.push(
          truncateShortText(m.podNamespaceKey),
          truncateLongText(m.podName),
          truncateShortText(m.name),
          m.cpuPercent !== null && m.cpuPercent !== undefined
            ? m.cpuPercent
            : null,
          m.memoryBytes !== null && m.memoryBytes !== undefined
            ? Math.trunc(m.memoryBytes).toString()
            : null,
          m.observedAt,
        );
      }

      const sql: string = `
        UPDATE "KubernetesContainer" AS k
        SET
          "latestCpuPercent" = COALESCE(v."cpu", k."latestCpuPercent"),
          "latestMemoryBytes" = COALESCE(v."mem", k."latestMemoryBytes"),
          "metricsUpdatedAt" = v."observedAt",
          "updatedAt" = now()
        FROM (VALUES ${valueFragments.join(", ")})
          AS v("ns", "pod", "name", "cpu", "mem", "observedAt")
        WHERE
          k."projectId" = $1
          AND k."kubernetesClusterId" = $2
          AND k."podNamespaceKey" = v."ns"
          AND k."podName" = v."pod"
          AND k."name" = v."name"
          AND (k."metricsUpdatedAt" IS NULL OR v."observedAt" >= k."metricsUpdatedAt")
      `;

      await this.getRepository().manager.query(sql, params);
    }
  }
}

export default new Service();
