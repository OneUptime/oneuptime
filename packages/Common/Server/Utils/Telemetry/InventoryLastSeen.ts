import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import InventoryItemRelationship from "../../../Models/DatabaseModels/InventoryItemRelationship";
import EntitySource from "../../../Types/Telemetry/EntitySource";
import EntityType from "../../../Types/Telemetry/EntityType";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";

/*
 * "LAST SEEN" ON INVENTORY ROWS, AND THE COPY OF IT AN INDEX HOLDS (#12217).
 *
 * The entity registry bumps the lastSeenAt of every item and relationship
 * still in telemetry, once in each five-minute window (EntityRegistry's
 * reconcileByNaturalKey). An update that changes a column any index names
 * cannot be HOT: it writes an entry into every index of the table and
 * leaves a dead one in each for vacuum. lastSeenAt had an index of its own
 * on both tables, so no bump was HOT - on one self-hosted install, 0 of
 * 9.3 million on InventoryItemRelationship, whose indexes had grown to nine
 * times the size of its rows.
 *
 * What reads lastSeenAt across projects is the prune of what telemetry
 * stopped reporting (InventoryItem:PruneStaleEntities), whose time to live
 * is a day or more. So the index holds coarseLastSeenAt instead: lastSeenAt
 * a day at a time. A bump moves it only when lastSeenAt is a day or more
 * past it - or before it, should a clock have gone back - so it is never
 * later than lastSeenAt and never a day behind:
 *
 *   coarseLastSeenAt <= lastSeenAt < coarseLastSeenAt + 1 day.
 *
 * Every other bump changes no indexed column, and can be HOT. The prune
 * narrows by the coarse column, through its index - every row whose
 * lastSeenAt is before the cutoff has its coarse copy before it too - and
 * decides by lastSeenAt on the row, so it deletes what it deleted before.
 * A row the column was never written for (until the data migration
 * BackfillInventoryCoarseLastSeenAt has run) is not found, so it is kept:
 * the prune only ever removes less while that runs, never more.
 *
 * Only discovered rows are pruned, and the indexes hold discovered rows
 * alone. A bump writes the copy to whatever row it bumps; a host the
 * managed device import hands back to telemetry takes it from its
 * lastSeenAt (ManagedDeviceInventory.releaseHost), since the import's own
 * bumps of lastSeenAt never write it.
 */

export const COARSE_LAST_SEEN_STEP_IN_MS: number = 24 * 60 * 60 * 1000;

/*
 * The coarseLastSeenAt a bump to `lastSeenAt` writes, or undefined when the
 * row's stays: written when the row has none, or lastSeenAt is a day or
 * more past it, or before it.
 */
export function getCoarseLastSeenAtToWrite(data: {
  coarseLastSeenAt: Date | null | undefined;
  lastSeenAt: Date;
}): Date | undefined {
  const seen: number = data.lastSeenAt.getTime();
  const coarse: number = data.coarseLastSeenAt
    ? new Date(data.coarseLastSeenAt).getTime()
    : NaN;

  if (
    !Number.isFinite(coarse) ||
    seen < coarse ||
    seen >= coarse + COARSE_LAST_SEEN_STEP_IN_MS
  ) {
    return data.lastSeenAt;
  }

  return undefined;
}

/*
 * The discovered items of a type that telemetry last reported before
 * `seenBefore`: what InventoryItem:PruneStaleEntities deletes. Narrowed by
 * the coarse copy, which the index of ("entityType", "coarseLastSeenAt") of
 * discovered rows holds, and decided by lastSeenAt.
 */
export function getStaleEntitiesQuery(data: {
  entityType: EntityType;
  seenBefore: Date;
}): Query<InventoryItem> {
  return {
    entityType: data.entityType,
    /*
     * Discovered rows ONLY. `lastSeenAt` is a staleness signal solely for
     * the rows telemetry made, which ingest re-bumps every reconcile
     * window. A row of the other two sources is bumped only while
     * telemetry happens to report the same entity; otherwise its
     * lastSeenAt stays where it was made, and every one of them crosses
     * any TTL simply by existing long enough. Without this predicate the
     * sweep deletes every manually created CI and every inventory-mirrored
     * row on its first run past the shortest TTL. See EntitySource.
     */
    source: EntitySource.Discovered,
    coarseLastSeenAt: QueryHelper.lessThan(data.seenBefore),
    lastSeenAt: QueryHelper.lessThan(data.seenBefore),
  };
}

/*
 * The discovered relationships telemetry last reported before
 * `seenBefore`, as getStaleEntitiesQuery finds items: by the index of
 * ("coarseLastSeenAt") of discovered rows, decided by lastSeenAt.
 */
export function getStaleRelationshipsQuery(data: {
  seenBefore: Date;
}): Query<InventoryItemRelationship> {
  return {
    // Discovered edges only - see getStaleEntitiesQuery.
    source: EntitySource.Discovered,
    coarseLastSeenAt: QueryHelper.lessThan(data.seenBefore),
    lastSeenAt: QueryHelper.lessThan(data.seenBefore),
  };
}

export interface CoarseLastSeenAtBackfillPage {
  // Rows the page read: fewer than asked for means it was the last.
  read: number;
  // Of those, the ones it wrote: a bump may have written one first.
  written: number;
  // Where the next page starts; undefined when it read none.
  lastId?: string | undefined;
}

export interface CoarseLastSeenAtBackfillStatement {
  sql: string;
  params: Array<unknown>;
}

/*
 * One page of the coarseLastSeenAt backfill, for the data migration
 * BackfillInventoryCoarseLastSeenAt: the next `limit` discovered rows of the
 * table by id after `afterId` that were seen but have no coarseLastSeenAt
 * get their lastSeenAt as it - the value a bump would have given them, so
 * the invariant above holds from the first write. A row a bump wrote
 * meanwhile already has one, and is left as the bump wrote it (the UPDATE
 * checks again on the row it writes). updatedAt is left alone: nothing about
 * the row changed. A page holds only rows still to write, so a run stopped
 * part way, or a second run, writes no row twice.
 */
export function buildCoarseLastSeenAtBackfillStatement(data: {
  tableName: "InventoryItem" | "InventoryItemRelationship";
  afterId?: string | undefined;
  limit: number;
}): CoarseLastSeenAtBackfillStatement {
  const params: Array<unknown> = [
    Math.max(1, Math.floor(data.limit)),
    EntitySource.Discovered,
  ];

  if (data.afterId) {
    params.push(data.afterId);
  }

  return {
    sql: `WITH "page" AS (
  SELECT "_id"
  FROM "${data.tableName}"
  WHERE "source" = $2
    AND "coarseLastSeenAt" IS NULL
    AND "lastSeenAt" IS NOT NULL${
      data.afterId ? `\n    AND "_id" > $3::uuid` : ""
    }
  ORDER BY "_id" ASC
  LIMIT $1
),
"written" AS (
  UPDATE "${data.tableName}" AS r
  SET "coarseLastSeenAt" = r."lastSeenAt"
  FROM "page" AS p
  WHERE r."_id" = p."_id"
    AND r."coarseLastSeenAt" IS NULL
  RETURNING r."_id"
)
SELECT
  (SELECT COUNT(*) FROM "page")::int AS "read",
  (SELECT COUNT(*) FROM "written")::int AS "written",
  (SELECT p."_id"::text FROM "page" AS p ORDER BY p."_id" DESC LIMIT 1) AS "lastId"`,
    params: params,
  };
}

// What the statement above answers, as a page.
export function readCoarseLastSeenAtBackfillPage(
  rows: Array<Record<string, unknown>>,
): CoarseLastSeenAtBackfillPage {
  const row: Record<string, unknown> = rows[0] || {};
  const lastId: unknown = row["lastId"];

  return {
    read: Number(row["read"]) || 0,
    written: Number(row["written"]) || 0,
    lastId: typeof lastId === "string" && lastId ? lastId : undefined,
  };
}
