import ObjectID from "../../../Types/ObjectID";

/*
 * ------------------------------------------------------------------
 * HostInventorySweep
 *
 * The Docker and Podman stale-cleanup workers' statements for one page of
 * connected hosts (#12362). For each connected host, every five minutes,
 * the workers ran a DELETE of its stale rows, a COUNT of its containers
 * and an update of the host through the ORM (a read for its unique
 * checks, its hooks, and a new row version of the host whether or not a
 * count had changed). That is 80,000 statements a run for 20,000 hosts.
 * A page of up to 10,000 hosts now takes two:
 *
 *   - one DELETE of every host's rows last seen before that host's own
 *     cutoff, which counts what each host lost (for the warning a host
 *     that lost many rows gets);
 *   - one UPDATE of the hosts whose container counts moved, and only
 *     those, without the ORM. Nothing the ORM's update does applies to
 *     the counts: the hosts' feed leaves the rollup counters out
 *     (ResourceFeedUtil), the audit log does not track them
 *     (AUDIT_LOG_REPORTED_COLUMNS), and neither table sends realtime
 *     events or runs workflows. A host it writes gets a new updatedAt and
 *     version, as the ORM's update gave it.
 *
 * The hosts and their cutoffs go as two arrays, so a page of any size is
 * two parameters, and the DELETE reads each host's rows through the index
 * on its host column, as the per-host DELETE did.
 * ------------------------------------------------------------------
 */

export interface HostInventoryTables {
  hostTable: string;
  resourceTable: string;
  hostColumn: string;
}

export const DOCKER_INVENTORY_TABLES: HostInventoryTables = {
  hostTable: "DockerHost",
  resourceTable: "DockerResource",
  hostColumn: "dockerHostId",
};

export const PODMAN_INVENTORY_TABLES: HostInventoryTables = {
  hostTable: "PodmanHost",
  resourceTable: "PodmanResource",
  hostColumn: "podmanHostId",
};

export interface HostStaleCutoff {
  hostId: ObjectID;
  olderThan: Date;
}

export interface HostSweepStatement {
  sql: string;
  params: Array<unknown>;
}

export function getStaleRowsOfHostsStatement(
  tables: HostInventoryTables,
  hosts: Array<HostStaleCutoff>,
): HostSweepStatement {
  return {
    sql: `WITH "swept" AS (
        DELETE FROM "${tables.resourceTable}" AS r
        USING unnest($1::uuid[], $2::timestamptz[]) AS h("hostId", "olderThan")
        WHERE r."${tables.hostColumn}" = h."hostId"
          AND r."lastSeenAt" < h."olderThan"
        RETURNING r."${tables.hostColumn}" AS "hostId"
      )
      SELECT "hostId"::text AS "hostId", COUNT(*)::text AS "deleted"
      FROM "swept"
      GROUP BY "hostId"`,
    params: [
      hosts.map((host: HostStaleCutoff): string => {
        return host.hostId.toString();
      }),
      hosts.map((host: HostStaleCutoff): Date => {
        return host.olderThan;
      }),
    ],
  };
}

/*
 * The counts the hosts list shows: a host's containers by state, from its
 * own project's live rows, as getContainerCountsForHost reads them for
 * one. A host with no container left counts zero.
 */
export function getContainerCountsOfHostsStatement(
  tables: HostInventoryTables,
  hostIds: Array<ObjectID>,
): HostSweepStatement {
  return {
    sql: `UPDATE "${tables.hostTable}" AS h SET
        "containersRunning" = c."running",
        "containersStopped" = c."stopped",
        "containersPaused" = c."paused",
        "updatedAt" = now(),
        "version" = h."version" + 1
      FROM (
        SELECT host."_id" AS "hostId",
          COUNT(r."_id") FILTER (WHERE LOWER(r."state") = 'running')::integer AS "running",
          COUNT(r."_id") FILTER (WHERE LOWER(r."state") IN ('exited', 'dead', 'created'))::integer AS "stopped",
          COUNT(r."_id") FILTER (WHERE LOWER(r."state") = 'paused')::integer AS "paused"
        FROM "${tables.hostTable}" AS host
        LEFT JOIN "${tables.resourceTable}" AS r
          ON r."${tables.hostColumn}" = host."_id"
         AND r."projectId" = host."projectId"
         AND r."kind" = 'Container'
         AND r."deletedAt" IS NULL
        WHERE host."_id" = ANY($1::uuid[])
        GROUP BY host."_id"
      ) AS c
      WHERE h."_id" = c."hostId"
        AND (h."containersRunning", h."containersStopped", h."containersPaused")
          IS DISTINCT FROM (c."running", c."stopped", c."paused")`,
    params: [
      hostIds.map((hostId: ObjectID): string => {
        return hostId.toString();
      }),
    ],
  };
}

// What each host lost, from the DELETE's rows.
export function readDeletedPerHost(
  rows: Array<{ hostId: string; deleted: string }>,
): Map<string, number> {
  const deletedPerHost: Map<string, number> = new Map<string, number>();

  for (const row of rows) {
    deletedPerHost.set(row.hostId, parseInt(row.deleted, 10) || 0);
  }

  return deletedPerHost;
}

/*
 * How many rows an UPDATE or a DELETE wrote: TypeORM answers such a
 * statement with its rows and that count.
 */
export function readAffectedRowCount(result: unknown): number {
  if (Array.isArray(result) && result.length >= 2) {
    const count: unknown = (result as Array<unknown>)[1];

    if (typeof count === "number") {
      return count;
    }
  }

  return 0;
}
