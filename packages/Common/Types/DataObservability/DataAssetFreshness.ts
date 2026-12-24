import DataAssetKind, { doesDataAssetKindHoldRows } from "./DataAssetKind";

/*
 * WHETHER A TABLE IS AS FRESH AS IT USUALLY IS.
 *
 * The catalog shows every table as Fresh, Late or Unknown at a glance,
 * from two things the collection keeps: when the table last changed, and
 * how often it usually changes. A table is Late once it has gone twice its
 * usual interval without a change, and at least fifteen minutes past it,
 * so a table that changes every minute is not called late after a quiet
 * minute and one that loads nightly is called late the morning its load
 * does not come. Collection writes the same answer as a metric
 * (oneuptime.data.table.overdue_seconds), so the "Table Is Late" alert
 * fires exactly when the table turns Late on the page.
 */

export enum DataAssetFreshness {
  Fresh = "Fresh",
  Late = "Late",
  Unknown = "Unknown",
  // Its database is not watched, or has not read it since it is watched again.
  NotWatched = "Not Watched",
  // Views hold no rows of their own: their freshness is their sources'.
  NotApplicable = "Not Applicable",
}

// The least slack past the usual interval before a table is called late.
export const MIN_LATENESS_SLACK_IN_SECONDS: number = 15 * 60;

export interface DataAssetFreshnessResult {
  freshness: DataAssetFreshness;
  // When the table becomes late without a change; null when that cannot be said.
  lateAt: Date | null;
  // How long it has been late; 0 when it is not.
  overdueBySeconds: number;
}

/*
 * WHEN A TABLE BECOMES LATE WITHOUT A CHANGE - twice its usual interval after
 * its last change, and at least fifteen minutes past it - or null when that
 * cannot be said: a view, or a table whose rhythm is not known yet.
 *
 * Kept on the table as it is collected (DataAsset.lateAt), so a list can ask
 * for the late tables - lateAt before now - and sort by how overdue they
 * are, on the server, without the answer going stale between collections.
 */
export function getDataAssetLateAt(data: {
  kind: DataAssetKind | undefined | null;
  lastChangedAt: Date | string | undefined | null;
  updateIntervalInSeconds: number | undefined | null;
}): Date | null {
  if (data.kind && !doesDataAssetKindHoldRows(data.kind)) {
    return null;
  }

  if (
    !data.lastChangedAt ||
    !data.updateIntervalInSeconds ||
    data.updateIntervalInSeconds <= 0
  ) {
    return null;
  }

  const changedAt: number = new Date(data.lastChangedAt).getTime();

  if (!Number.isFinite(changedAt)) {
    return null;
  }

  const allowedSeconds: number = Math.max(
    data.updateIntervalInSeconds * 2,
    data.updateIntervalInSeconds + MIN_LATENESS_SLACK_IN_SECONDS,
  );

  return new Date(changedAt + allowedSeconds * 1000);
}

/*
 * THE TABLES LATE AT A MOMENT ARE THE ONES WHOSE lateAt IS AT OR BEFORE THIS.
 *
 * A table is late once it is a whole second past its lateAt
 * (getDataAssetFreshness says how late in whole seconds, and a table 0
 * seconds late is fresh), so a read of the late tables by their lateAt
 * (DataAsset.lateAt) asks for those at or before one second ago, and finds
 * exactly the tables the rule calls late.
 */
export function getDataAssetLateBefore(now: Date): Date {
  return new Date(now.getTime() - 1000);
}

/*
 * Only a table that its database has read since it is watched is judged:
 * the server forgets when it last read the tables of a database that is
 * stopped or archived (DataAsset.lastCollectedAt), as nobody knows then when
 * they change. A caller that leaves lastCollectedAt out judges by the rest.
 */
export function getDataAssetFreshness(data: {
  kind: DataAssetKind | undefined | null;
  lastCollectedAt?: Date | undefined | null;
  lastChangedAt: Date | undefined | null;
  updateIntervalInSeconds: number | undefined | null;
  now: Date;
}): DataAssetFreshnessResult {
  if (data.kind && !doesDataAssetKindHoldRows(data.kind)) {
    return {
      freshness: DataAssetFreshness.NotApplicable,
      lateAt: null,
      overdueBySeconds: 0,
    };
  }

  if (data.lastCollectedAt === null) {
    return {
      freshness: DataAssetFreshness.NotWatched,
      lateAt: null,
      overdueBySeconds: 0,
    };
  }

  const lateAt: Date | null = getDataAssetLateAt(data);

  if (!lateAt) {
    return {
      freshness: DataAssetFreshness.Unknown,
      lateAt: null,
      overdueBySeconds: 0,
    };
  }

  const overdueBySeconds: number = Math.max(
    0,
    Math.floor((data.now.getTime() - lateAt.getTime()) / 1000),
  );

  return {
    freshness:
      overdueBySeconds > 0 ? DataAssetFreshness.Late : DataAssetFreshness.Fresh,
    lateAt,
    overdueBySeconds,
  };
}
