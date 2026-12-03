import DatabaseService from "./DatabaseService";
import Model from "../../Models/DatabaseModels/PodmanResource";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ColumnLength from "../../Types/Database/ColumnLength";
import ObjectID from "../../Types/ObjectID";
import OneUptimeDate from "../../Types/Date";
import { JSONObject } from "../../Types/JSON";
import {
  truncateLongText,
  truncateShortText,
} from "../Utils/Database/TruncateColumnValue";
import { getCoalescedColumnsChangedSql } from "../Utils/Database/InventoryUpsertChange";
import {
  HostStaleCutoff,
  HostSweepStatement,
  PODMAN_INVENTORY_TABLES,
  getContainerCountsOfHostsStatement,
  getStaleRowsOfHostsStatement,
  readAffectedRowCount,
  readDeletedPerHost,
} from "../Utils/Database/HostInventorySweep";
import logger from "../Utils/Logger";

/*
 * ------------------------------------------------------------------
 * PodmanResourceService
 *
 * Writes and reads the Podman inventory table populated by the
 * telemetry ingest path. Container rows are upserted from the
 * docker_stats receiver metric stream — every container.* metric
 * carries container.id / container.name / container.image.name
 * resource attributes, which is enough to maintain a live inventory
 * of running containers per host without any agent-side change.
 *
 * Image / Network / Volume kinds are reserved for a follow-up agent
 * change that adds a snapshot poller; the schema is ready for them.
 *
 * Rows are hard-deleted once lastSeenAt falls behind the staleness
 * threshold (default: 15 min) so containers that stopped emitting
 * metrics fall off the list automatically.
 * ------------------------------------------------------------------
 */

export interface ParsedPodmanContainer {
  containerName: string;
  containerId: string | null;
  imageName: string | null;
  state: string;
  cpuPercent: number | null;
  memoryBytes: number | null;
  observedAt: Date;
  /*
   * The container labels the agent copies onto its metrics (Compose /
   * Testcontainers keys, see CONTAINER_CLASSIFIER_LABEL_KEYS): MERGED into
   * the row's labels, never replacing what the inventory snapshot wrote.
   * Null / omitted leaves the labels alone.
   */
  labels?: JSONObject | null | undefined;
  /*
   * When the container's current run started (metric time − container.uptime).
   * Fills an empty resourceCreationTimestamp, and moves it forward when
   * the container was restarted or recreated under the same name.
   */
  startedAt?: Date | null | undefined;
}

export interface ParsedPodmanResource {
  kind: string;
  name: string;
  containerId: string | null;
  imageName: string | null;
  state: string | null;
  labels: JSONObject | null;
  resourceCreationTimestamp: Date | null;
  lastSeenAt: Date;
}

export interface PodmanHostInventoryCounts {
  containersRunning: number;
  containersStopped: number;
  containersPaused: number;
}

const UPSERT_BATCH_SIZE: number = 500;
const STALE_DELETE_WARN_THRESHOLD: number = 100;

// What bulkUpsert's snapshot writes, each kept when the snapshot leaves it out.
const SNAPSHOT_COLUMNS: Array<string> = [
  "containerId",
  "imageName",
  "state",
  "labels",
  "resourceCreationTimestamp",
];

/*
 * PodmanResource's text columns are bounded varchars — name / imageName
 * at 500 chars, kind / containerId / state at 100. These bulk paths go
 * through manager.query(), which skips the length validation
 * DatabaseService applies to ordinary writes, so a single oversized
 * value aborts the whole 500-row INSERT chunk it rides in. Clamp per
 * value instead, so one pathological container can never drop the rest.
 */
function sanitizeContainer(c: ParsedPodmanContainer): ParsedPodmanContainer {
  return {
    ...c,
    containerName: truncateLongText(c.containerName),
    containerId: truncateShortText(c.containerId),
    imageName: truncateLongText(c.imageName),
    state: truncateShortText(c.state),
  };
}

function sanitizeResource(r: ParsedPodmanResource): ParsedPodmanResource {
  return {
    ...r,
    kind: truncateShortText(r.kind),
    name: truncateLongText(r.name),
    containerId: truncateShortText(r.containerId),
    imageName: truncateLongText(r.imageName),
    state: truncateShortText(r.state),
  };
}

export class Service extends DatabaseService<Model> {
  public constructor() {
    super(Model);
  }

  /**
   * Upsert a batch of Container rows for a single (project, host)
   * pair. Uses ON CONFLICT on the UNIQUE (projectId, podmanHostId,
   * kind, name) index with a dominance guard on lastSeenAt so
   * out-of-order ingest never regresses a newer observation.
   *
   * Containers are upserted from metric snapshots (no separate
   * inventory snapshot path), so this also writes
   * latestCpuPercent / latestMemoryBytes / metricsUpdatedAt in the
   * same statement — saves a round trip vs. the K8s pattern of
   * upsert-then-update.
   */
  @CaptureSpan()
  public async bulkUpsertContainers(data: {
    projectId: ObjectID;
    podmanHostId: ObjectID;
    containers: Array<ParsedPodmanContainer>;
  }): Promise<void> {
    if (data.containers.length === 0) {
      return;
    }

    const containers: Array<ParsedPodmanContainer> = data.containers.map(
      (c: ParsedPodmanContainer) => {
        const sanitized: ParsedPodmanContainer = sanitizeContainer(c);
        if (sanitized.containerName !== c.containerName) {
          logger.warn(
            `PodmanResource container name exceeds ${ColumnLength.LongText} chars; truncated to "${sanitized.containerName}" (host ${data.podmanHostId.toString()}).`,
          );
        }
        return sanitized;
      },
    );

    for (let i: number = 0; i < containers.length; i += UPSERT_BATCH_SIZE) {
      const chunk: Array<ParsedPodmanContainer> = containers.slice(
        i,
        i + UPSERT_BATCH_SIZE,
      );

      const valueFragments: Array<string> = [];
      const params: Array<unknown> = [];
      let p: number = 1;

      for (const c of chunk) {
        valueFragments.push(
          `($${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}::numeric, $${p++}::bigint, $${p++}::timestamptz, $${p++}::timestamptz, $${p++}, $${p++}::jsonb, $${p++}::timestamptz)`,
        );
        params.push(
          data.projectId.toString(),
          data.podmanHostId.toString(),
          "Container",
          c.containerName,
          c.containerId,
          c.imageName,
          c.state,
          c.cpuPercent !== null && c.cpuPercent !== undefined
            ? c.cpuPercent
            : null,
          c.memoryBytes !== null && c.memoryBytes !== undefined
            ? Math.trunc(c.memoryBytes).toString()
            : null,
          c.observedAt,
          c.observedAt,
          0, // version (BaseModel @VersionColumn)
          c.labels && Object.keys(c.labels).length > 0
            ? JSON.stringify(c.labels)
            : null,
          c.startedAt || null,
        );
      }

      /*
       * The same container name with a different id is a recreated
       * container: its labels and start time replace the old ones. Else
       * the metric labels are merged into whatever the inventory wrote,
       * and the start time only moves forward (a restart) — by more than
       * a minute, so clock jitter between scrapes never rewrites it.
       * Labels the row holds already are kept as they are, not merged
       * into a copy: every scrape carries them, and a merge writes the
       * row's whole label set again, out of line when it is large
       * (#12344).
       */
      const sql: string = `
        INSERT INTO "PodmanResource" (
          "projectId", "podmanHostId", "kind", "name",
          "containerId", "imageName", "state",
          "latestCpuPercent", "latestMemoryBytes",
          "metricsUpdatedAt", "lastSeenAt", "version",
          "labels", "resourceCreationTimestamp"
        )
        VALUES ${valueFragments.join(", ")}
        ON CONFLICT ("projectId", "podmanHostId", "kind", "name")
        DO UPDATE SET
          "containerId" = COALESCE(EXCLUDED."containerId", "PodmanResource"."containerId"),
          "imageName" = COALESCE(EXCLUDED."imageName", "PodmanResource"."imageName"),
          "state" = EXCLUDED."state",
          "latestCpuPercent" = COALESCE(EXCLUDED."latestCpuPercent", "PodmanResource"."latestCpuPercent"),
          "latestMemoryBytes" = COALESCE(EXCLUDED."latestMemoryBytes", "PodmanResource"."latestMemoryBytes"),
          "metricsUpdatedAt" = EXCLUDED."metricsUpdatedAt",
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "labels" = CASE
            WHEN EXCLUDED."labels" IS NULL THEN "PodmanResource"."labels"
            WHEN lower(left(EXCLUDED."containerId", 12)) <> lower(left("PodmanResource"."containerId", 12))
              THEN EXCLUDED."labels"
            WHEN jsonb_typeof("PodmanResource"."labels") = 'object'
              AND "PodmanResource"."labels" @> EXCLUDED."labels"
              THEN "PodmanResource"."labels"
            WHEN jsonb_typeof("PodmanResource"."labels") = 'object'
              THEN "PodmanResource"."labels" || EXCLUDED."labels"
            ELSE EXCLUDED."labels"
          END,
          "resourceCreationTimestamp" = CASE
            WHEN EXCLUDED."resourceCreationTimestamp" IS NULL THEN "PodmanResource"."resourceCreationTimestamp"
            WHEN "PodmanResource"."resourceCreationTimestamp" IS NULL
              OR lower(left(EXCLUDED."containerId", 12)) <> lower(left("PodmanResource"."containerId", 12))
              OR EXCLUDED."resourceCreationTimestamp" > "PodmanResource"."resourceCreationTimestamp" + interval '1 minute'
              THEN EXCLUDED."resourceCreationTimestamp"
            ELSE "PodmanResource"."resourceCreationTimestamp"
          END,
          "updatedAt" = now()
        WHERE EXCLUDED."lastSeenAt" >= "PodmanResource"."lastSeenAt"
      `;

      await this.getRepository().manager.query(sql, params);
    }
  }

  /**
   * Upsert a batch of resources for any kind. Used by the snapshot
   * ingest path (Container / Image / Network / Volume rows from the
   * Podman agent's inventory poller). Container rows from this path
   * carry full state (running / exited / paused / restarting / dead /
   * created), unlike the metric-derived path which only sees running
   * containers.
   */
  @CaptureSpan()
  public async bulkUpsert(data: {
    projectId: ObjectID;
    podmanHostId: ObjectID;
    resources: Array<ParsedPodmanResource>;
  }): Promise<void> {
    if (data.resources.length === 0) {
      return;
    }

    const resources: Array<ParsedPodmanResource> = data.resources.map(
      (r: ParsedPodmanResource) => {
        const sanitized: ParsedPodmanResource = sanitizeResource(r);
        if (sanitized.name !== r.name) {
          logger.warn(
            `PodmanResource name exceeds ${ColumnLength.LongText} chars; truncated to "${sanitized.name}" (host ${data.podmanHostId.toString()}).`,
          );
        }
        return sanitized;
      },
    );

    for (let i: number = 0; i < resources.length; i += UPSERT_BATCH_SIZE) {
      const chunk: Array<ParsedPodmanResource> = resources.slice(
        i,
        i + UPSERT_BATCH_SIZE,
      );

      const valueFragments: Array<string> = [];
      const params: Array<unknown> = [];
      let p: number = 1;

      for (const r of chunk) {
        valueFragments.push(
          `($${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}, $${p++}::timestamptz, $${p++}::timestamptz, $${p++})`,
        );
        params.push(
          data.projectId.toString(),
          data.podmanHostId.toString(),
          r.kind,
          r.name,
          r.containerId,
          r.imageName,
          r.state,
          r.labels ? JSON.stringify(r.labels) : null,
          r.resourceCreationTimestamp,
          r.lastSeenAt,
          0, // version
        );
      }

      const sql: string = `
        INSERT INTO "PodmanResource" (
          "projectId", "podmanHostId", "kind", "name",
          "containerId", "imageName", "state", "labels",
          "resourceCreationTimestamp", "lastSeenAt", "version"
        )
        VALUES ${valueFragments.join(", ")}
        ON CONFLICT ("projectId", "podmanHostId", "kind", "name")
        DO UPDATE SET
          "containerId" = COALESCE(EXCLUDED."containerId", "PodmanResource"."containerId"),
          "imageName" = COALESCE(EXCLUDED."imageName", "PodmanResource"."imageName"),
          "state" = COALESCE(EXCLUDED."state", "PodmanResource"."state"),
          "labels" = CASE
            WHEN EXCLUDED."labels" IS NULL OR EXCLUDED."labels" = "PodmanResource"."labels"
              THEN "PodmanResource"."labels"
            ELSE EXCLUDED."labels"
          END,
          "resourceCreationTimestamp" = COALESCE(EXCLUDED."resourceCreationTimestamp", "PodmanResource"."resourceCreationTimestamp"),
          "lastSeenAt" = EXCLUDED."lastSeenAt",
          "updatedAt" = CASE
            WHEN ${getCoalescedColumnsChangedSql({ table: "PodmanResource", columns: SNAPSHOT_COLUMNS })}
            THEN now() ELSE "PodmanResource"."updatedAt" END
        WHERE EXCLUDED."lastSeenAt" >= "PodmanResource"."lastSeenAt"
      `;

      await this.getRepository().manager.query(sql, params);
    }
  }

  /**
   * Hard-delete all resources on a host whose last observation is
   * older than olderThan. Returns the number of deleted rows.
   */
  @CaptureSpan()
  public async deleteStaleForHost(data: {
    podmanHostId: ObjectID;
    olderThan: Date;
  }): Promise<number> {
    const result: Array<{ affected?: number }> | { affected?: number } =
      await this.getRepository().manager.query(
        `DELETE FROM "PodmanResource" WHERE "podmanHostId" = $1 AND "lastSeenAt" < $2`,
        [data.podmanHostId.toString(), data.olderThan],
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
        `PodmanResource cleanup deleted ${affected} stale rows for host ${data.podmanHostId.toString()} — larger than expected; investigate agent health.`,
      );
    }

    return affected;
  }

  /**
   * Compute container state breakdowns for a single host from the
   * inventory table. Used by the cleanup worker to refresh the cached
   * counts on PodmanHost so the Hosts page / dashboard widget shows
   * accurate numbers without needing a SQL aggregation per render.
   */
  @CaptureSpan()
  public async getContainerCountsForHost(data: {
    projectId: ObjectID;
    podmanHostId: ObjectID;
  }): Promise<PodmanHostInventoryCounts> {
    const rows: Array<{
      running: string;
      stopped: string;
      paused: string;
    }> = await this.getRepository().manager.query(
      `SELECT
         COUNT(*) FILTER (WHERE LOWER("state") = 'running')::text AS "running",
         COUNT(*) FILTER (WHERE LOWER("state") IN ('exited', 'dead', 'created'))::text AS "stopped",
         COUNT(*) FILTER (WHERE LOWER("state") = 'paused')::text AS "paused"
       FROM "PodmanResource"
       WHERE "projectId" = $1
         AND "podmanHostId" = $2
         AND "kind" = 'Container'
         AND "deletedAt" IS NULL`,
      [data.projectId.toString(), data.podmanHostId.toString()],
    );

    const row:
      | { running: string; stopped: string; paused: string }
      | undefined = rows[0];
    return {
      containersRunning: row ? parseInt(row.running, 10) || 0 : 0,
      containersStopped: row ? parseInt(row.stopped, 10) || 0 : 0,
      containersPaused: row ? parseInt(row.paused, 10) || 0 : 0,
    };
  }

  /**
   * The stale rows of a page of hosts, each against its own cutoff, in one
   * statement (#12362): deleteStaleForHost for every host at once. Returns
   * how many rows went.
   */
  @CaptureSpan()
  public async deleteStaleForHosts(
    hosts: Array<HostStaleCutoff>,
  ): Promise<number> {
    if (hosts.length === 0) {
      return 0;
    }

    const statement: HostSweepStatement = getStaleRowsOfHostsStatement(
      PODMAN_INVENTORY_TABLES,
      hosts,
    );
    const deletedPerHost: Map<string, number> = readDeletedPerHost(
      await this.getRepository().manager.query(statement.sql, statement.params),
    );

    let total: number = 0;

    for (const [hostId, deleted] of deletedPerHost) {
      total += deleted;

      if (deleted > STALE_DELETE_WARN_THRESHOLD) {
        logger.warn(
          `PodmanResource cleanup deleted ${deleted} stale rows for host ${hostId} — larger than expected; investigate agent health.`,
        );
      }
    }

    return total;
  }

  /**
   * The cached container counts of a page of hosts, from the inventory,
   * in one statement, written only where they moved and without the ORM
   * (#12362, HostInventorySweep). Returns how many hosts were written.
   */
  @CaptureSpan()
  public async refreshContainerCountsForHosts(
    podmanHostIds: Array<ObjectID>,
  ): Promise<number> {
    if (podmanHostIds.length === 0) {
      return 0;
    }

    const statement: HostSweepStatement = getContainerCountsOfHostsStatement(
      PODMAN_INVENTORY_TABLES,
      podmanHostIds,
    );

    return readAffectedRowCount(
      await this.getRepository().manager.query(statement.sql, statement.params),
    );
  }

  public getStaleThresholdDate(nowOverride?: Date): Date {
    const minutes: number = this.getStaleThresholdMinutes();
    return OneUptimeDate.addRemoveMinutes(
      nowOverride || OneUptimeDate.getCurrentDate(),
      -minutes,
    );
  }

  public getStaleThresholdMinutes(): number {
    const raw: string | undefined =
      process.env["PODMAN_INVENTORY_STALE_MINUTES"];
    if (raw) {
      const parsed: number = parseInt(raw, 10);
      if (!isNaN(parsed) && parsed >= 5) {
        return parsed;
      }
    }
    return 15;
  }
}

export default new Service();
