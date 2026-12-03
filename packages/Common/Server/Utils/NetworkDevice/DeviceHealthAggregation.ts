import {
  AggregateColumn,
  AggregateOrder,
  AggregateRow,
} from "../../Types/Database/AggregateBy";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import AggregateResultUtil from "../../Types/Database/AggregateResultUtil";
import { DeviceHealthStateInput } from "../../../Utils/NetworkDevice/DeviceHealthStateUtil";
import {
  DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES,
  DEVICE_MIN_STALE_WINDOW_IN_MINUTES,
  DEVICE_MISSED_POLL_ALLOWANCE,
} from "../../../Utils/NetworkDevice/DeviceReachabilityUtil";
import OneUptimeDate from "../../../Types/Date";
import { DeviceHealthState } from "../../../Utils/NetworkSite/SiteStatusRollupUtil";

/*
 * Counting device health for a whole estate WITHOUT loading the estate.
 *
 * The obvious way to make a per-site health rollup fast is to write the
 * classification rule a second time, in SQL: `CASE WHEN isReachable = false
 * THEN 'down' WHEN ...`. That is also the way to guarantee the product
 * eventually contradicts itself — a device the site card counts as healthy and
 * the topology map next to it draws red — which is the exact outcome
 * DeviceHealthStateUtil was created to make impossible. A rule with two
 * implementations has two behaviours the moment either one is edited.
 *
 * So the rule does not move. What moves is the DATA REDUCTION.
 *
 * `deviceHealthState` is a pure function of seven facts about a row, and six
 * of them are already booleans, three-state flags or a column that only ever
 * holds two values. Group the table by those facts in SQL and 80,000 rows
 * collapse into at most a few per site — one bucket per distinct combination
 * that actually occurs. Then hand each bucket back to the REAL classifier
 * once and multiply its verdict by the bucket's count.
 *
 * One rule, one implementation, and the wire carries buckets instead of rows.
 *
 * The one fact that is not already discrete is staleness — "nothing has polled
 * this device in a long time" — because the window is per-device, derived from
 * each row's own interval. That predicate is computed in SQL below, from the
 * very constants DeviceReachabilityUtil derives its window from, so there is
 * still only one definition of how long "a long time" is.
 */

/**
 * Column names on `NetworkDevice`, qualified with the alias
 * `DatabaseService.aggregateBy` runs under (which is the model name).
 */
function column(columnName: string): string {
  return `"NetworkDevice"."${columnName}"`;
}

/*
 * The staleness window, in minutes, as SQL — the exact expression
 * `DeviceReachabilityUtil.getStaleWindowInMinutes` computes in TypeScript,
 * built from the same three exported constants so the two cannot drift.
 */
const STALE_WINDOW_IN_MINUTES_SQL: string = `GREATEST(
  (CASE
    WHEN ${column("pollingIntervalInMinutes")} IS NULL
      OR ${column("pollingIntervalInMinutes")} <= 0
    THEN ${DEFAULT_DEVICE_POLLING_INTERVAL_IN_MINUTES}
    ELSE GREATEST(${column("pollingIntervalInMinutes")}, 1)
  END)::numeric * ${DEVICE_MISSED_POLL_ALLOWANCE},
  ${DEVICE_MIN_STALE_WINDOW_IN_MINUTES}
)`;

/*
 * Newest of the two contact timestamps — `DeviceReachabilityUtil`'s `newerOf`.
 * Postgres GREATEST ignores NULL arguments and is NULL only when every
 * argument is, which is precisely that function's behaviour.
 */
const LAST_CONTACT_AT_SQL: string = `GREATEST(${column(
  "lastPolledAt",
)}, ${column("lastSeenAt")})`;

/**
 * The name of the bound parameter carrying "now".
 *
 * Passed in rather than using the database's `NOW()` so that a caller
 * classifying several groups — or comparing an aggregate against a row it also
 * fetched — measures every one of them against a single instant. `NOW()` would
 * also be the transaction's start time rather than the caller's, which is a
 * different clock from the one the TypeScript rule reads.
 */
export const DEVICE_HEALTH_NOW_PARAMETER: string = "deviceHealthNow";

/** Aliases the grouped columns come back under. */
export enum DeviceHealthGroupAlias {
  SiteId = "siteId",
  MonitorStatusId = "monitorStatusId",
  MonitoringMethod = "monitoringMethod",
  IsReachable = "isReachable",
  HasBeenPolled = "hasBeenPolled",
  HasBeenSeen = "hasBeenSeen",
  IsStale = "isStale",
  HasDownInterfaces = "hasDownInterfaces",
  DeviceCount = "deviceCount",
  InterfacesDownTotal = "interfacesDownTotal",
  FreshUntilInMs = "freshUntilInMs",
}

/*
 * Every fact `deviceHealthState` reads, and nothing else.
 *
 * Reduced to its coarsest form on purpose: `interfacesDown` is grouped as
 * "> 0 or not" rather than by value, and the timestamps as "set or not" plus
 * the staleness verdict, because that is all the rule can distinguish. Grouping
 * by the raw values instead would produce almost one bucket per device and
 * defeat the whole exercise.
 */
const DEVICE_HEALTH_DISCRIMINATOR_COLUMNS: Array<AggregateColumn> = [
  {
    expression: column("currentMonitorStatusId"),
    alias: DeviceHealthGroupAlias.MonitorStatusId,
  },
  /*
   * Grouped raw rather than pre-parsed into "is monitor backed", because
   * `NetworkDeviceMonitoringMethodUtil.parse` owns what an unrecognised or
   * NULL value means and there is no reason for SQL to hold a second opinion.
   * The column only ever holds a handful of distinct values, so the raw form
   * costs nothing in bucket count.
   *
   * Every consumer of a bucket reads it. `deviceHealthInputForGroup` and
   * `deviceRollupStateForGroup` carry it into the classifier inputs, where
   * the shared reachability rule uses it to decide whether the poll facts
   * beside it mean anything. On a monitor-backed device they do not: its
   * `isReachable` mirrors the bound monitor (NULL when nothing is bound) and
   * its `lastSeenAt` is whatever a probe last found before it stopped asking
   * — so an unstamped monitor-backed bucket has to classify as "unknown",
   * not as whatever those leftovers happen to say, or the site card and the
   * device list under it describe two different networks. The Overview's
   * fleet tally reads it for the same reason one level up (issue #3392: a
   * tally that dropped it reported every ping-only device as Pending
   * forever).
   *
   * Dropping it from the group keys would therefore not be a harmless
   * simplification: a bucket that mixed probe-polled and monitor-backed devices with
   * the same poll facts would classify all of them by the poll rule. On a
   * real fleet it also costs nothing, because `monitoringMethod` is almost
   * perfectly correlated with whether the device carries a stamped monitor
   * status — which is already a group key — so it splits no bucket that
   * `currentMonitorStatusId` had not split anyway.
   */
  {
    expression: column("monitoringMethod"),
    alias: DeviceHealthGroupAlias.MonitoringMethod,
  },
  {
    expression: column("isReachable"),
    alias: DeviceHealthGroupAlias.IsReachable,
  },
  {
    expression: `(${column("lastPolledAt")} IS NOT NULL)`,
    alias: DeviceHealthGroupAlias.HasBeenPolled,
  },
  {
    expression: `(${column("lastSeenAt")} IS NOT NULL)`,
    alias: DeviceHealthGroupAlias.HasBeenSeen,
  },
  /*
   * Guarded by the only branch that can read it.
   *
   * `DeviceReachabilityUtil` lets staleness decide up-vs-down in exactly one
   * case — a row with no recorded poll outcome that has nevertheless been seen
   * (`isReachable IS NULL AND lastSeenAt IS NOT NULL`), which is a row written
   * before the outcome column existed. Everywhere else staleness is an
   * annotation the health rule ignores entirely.
   *
   * So the interval arithmetic is skipped for every row that cannot be
   * affected by it — which, after the backfill migration, is essentially all
   * of them. The guard is not an optimisation that changes the answer: for any
   * row outside that branch the classifier's verdict is identical whether this
   * says true or false, and constant-false keeps the buckets from splitting on
   * a fact nothing reads.
   */
  {
    /*
     * Written as "how many minutes since last contact, compared against the
     * window" rather than as "before now minus an interval", which is both
     * the shape `DeviceReachabilityUtil` uses and the one that cannot
     * overflow.
     *
     * The interval form — `now - make_interval(mins => window)` — takes an
     * `int` parameter, and `pollingIntervalInMinutes` is an unbounded `integer`
     * column with no CHECK behind it. Any value above 214,748,364 overflows
     * `int4` on the `* 10`, and Postgres aborts the STATEMENT: one absurd row
     * would 500 the overview, the hierarchy drill-down and every rollup for
     * the whole project. The TypeScript twin is a double and has no such
     * ceiling, so that was a genuine divergence rather than a shared limit.
     * `::numeric` and a subtraction have neither.
     */
    expression: `(
      CASE WHEN ${column("isReachable")} IS NULL
                AND ${column("lastSeenAt")} IS NOT NULL
      THEN (
        ${LAST_CONTACT_AT_SQL} IS NOT NULL
        AND EXTRACT(
          EPOCH FROM (:${DEVICE_HEALTH_NOW_PARAMETER}::timestamptz - ${LAST_CONTACT_AT_SQL})
        ) / 60 > ${STALE_WINDOW_IN_MINUTES_SQL}
      )
      ELSE false END
    )`,
    alias: DeviceHealthGroupAlias.IsStale,
  },
  {
    expression: `(COALESCE(${column("interfacesDown")}, 0) > 0)`,
    alias: DeviceHealthGroupAlias.HasDownInterfaces,
  },
];

/** How many devices are in a bucket. */
export const DEVICE_COUNT_AGGREGATE: AggregateColumn = {
  expression: "COUNT(*)",
  alias: DeviceHealthGroupAlias.DeviceCount,
};

/**
 * How many INTERFACES are down across a bucket's devices.
 *
 * A real SUM, not a count of devices with dark ports: a switch with three
 * down interfaces contributes three. Carried alongside the bucket counts so a
 * caller that wants both the fleet's health tally and its total dark ports
 * gets them from one statement.
 */
export const INTERFACES_DOWN_AGGREGATE: AggregateColumn = {
  expression: `COALESCE(SUM(${column("interfacesDown")}), 0)`,
  alias: DeviceHealthGroupAlias.InterfacesDownTotal,
};

/** Both aggregates, which is what every health grouping selects. */
export const DEVICE_HEALTH_AGGREGATES: Array<AggregateColumn> = [
  DEVICE_COUNT_AGGREGATE,
  INTERFACES_DOWN_AGGREGATE,
];

/*
 * When the freshness fallback next changes a bucket's answer, in epoch
 * milliseconds (#12374).
 *
 * Staleness is the one fact the rollup reads that the passing of time alone
 * changes, and only in the branch the IsStale column is guarded by: a device
 * with no recorded poll outcome that has been seen reads as up until its
 * last contact plus its window has passed, then as down, and no event says
 * so. This is the earliest such moment among the bucket's devices that have
 * not reached it yet: NULL when none is in that branch, or every one already
 * reads as stale. Built from the expressions the IsStale column reads, so
 * the moment it names is the one after which that column reads true.
 *
 * In milliseconds as numeric, never as an interval: a window is derived from
 * an unbounded `pollingIntervalInMinutes`, and interval arithmetic on an
 * absurd one would abort the statement (see the IsStale column). A moment
 * past what a Date holds is read as none (parseDeviceHealthGroup).
 */
export const DEVICE_FRESH_UNTIL_AGGREGATE: AggregateColumn = {
  expression: `MIN(
    CASE WHEN ${column("isReachable")} IS NULL
              AND ${column("lastSeenAt")} IS NOT NULL
              AND ${LAST_CONTACT_AT_SQL} IS NOT NULL
              AND EXTRACT(
                EPOCH FROM (:${DEVICE_HEALTH_NOW_PARAMETER}::timestamptz - ${LAST_CONTACT_AT_SQL})
              ) / 60 <= ${STALE_WINDOW_IN_MINUTES_SQL}
    THEN EXTRACT(EPOCH FROM ${LAST_CONTACT_AT_SQL}) * 1000
      + ${STALE_WINDOW_IN_MINUTES_SQL} * 60000
    END
  )`,
  alias: DeviceHealthGroupAlias.FreshUntilInMs,
};

/*
 * What a site rollup selects (NetworkSiteService.recomputeRollupForSite):
 * every health grouping's aggregates, and when each bucket next goes stale.
 */
export const DEVICE_ROLLUP_AGGREGATES: Array<AggregateColumn> = [
  ...DEVICE_HEALTH_AGGREGATES,
  DEVICE_FRESH_UNTIL_AGGREGATE,
];

/*
 * The summary strip's six numbers, as getFleetSummary counts them in one
 * row: the three reachability states partition the fleet.
 */
export const DEVICE_FLEET_SUMMARY_AGGREGATES: Array<AggregateColumn> = [
  {
    expression: `COUNT(*) FILTER (WHERE ${column("isReachable")} = true)`,
    alias: "devicesUp",
  },
  {
    expression: `COUNT(*) FILTER (WHERE ${column("isReachable")} = false)`,
    alias: "devicesDown",
  },
  {
    expression: `COUNT(*) FILTER (WHERE ${column("isReachable")} IS NULL)`,
    alias: "devicesPending",
  },
  {
    expression: `COALESCE(SUM(${column("interfacesDown")}), 0)`,
    alias: "interfacesDown",
  },
  {
    expression: `COUNT(*)`,
    alias: "totalDevices",
  },
  {
    expression: `COUNT(*) FILTER (WHERE ${column("siteId")} IS NULL)`,
    alias: "devicesWithoutSite",
  },
];

/** Aliases the fleet scan's own columns come back under (getFleetScan). */
export enum DeviceFleetScanAlias {
  Vendor = "vendor",
  DevicesWithoutSite = "devicesWithoutSite",
  SnmpFailing = "snmpFailing",
}

/*
 * A device's vendor as the Overview groups it: trimmed, and the empty
 * string for a device with none yet (never walked, or walked by one that
 * does not say) - the caller names that "Unknown".
 */
export const DEVICE_VENDOR_GROUP_COLUMN: AggregateColumn = {
  expression: `COALESCE(NULLIF(TRIM(${column("vendor")}), ''), '')`,
  alias: DeviceFleetScanAlias.Vendor,
};

/** How many of a bucket's devices are attached to no site. */
export const DEVICES_WITHOUT_SITE_AGGREGATE: AggregateColumn = {
  expression: `COUNT(*) FILTER (WHERE ${column("siteId")} IS NULL)`,
  alias: DeviceFleetScanAlias.DevicesWithoutSite,
};

/*
 * How many of a bucket's devices answer ping while their SNMP walk fails:
 * the filter of the Overview's SNMP-failing attention read
 * (isReachable = true, isSnmpReachable = false), counted.
 */
export const SNMP_FAILING_AGGREGATE: AggregateColumn = {
  expression: `COUNT(*) FILTER (WHERE ${column(
    "isReachable",
  )} = true AND ${column("isSnmpReachable")} = false)`,
  alias: DeviceFleetScanAlias.SnmpFailing,
};

/*
 * The fleet scan's buckets: every fact the health rule reads, and the
 * vendor - one scan answers the health tally, the vendor breakdown and the
 * summary strip together (NetworkDeviceService.getFleetScan).
 */
export const DEVICE_FLEET_SCAN_GROUP_COLUMNS: Array<AggregateColumn> = [
  ...DEVICE_HEALTH_DISCRIMINATOR_COLUMNS,
  DEVICE_VENDOR_GROUP_COLUMN,
];

/** What each fleet-scan bucket counts. */
export const DEVICE_FLEET_SCAN_AGGREGATES: Array<AggregateColumn> = [
  DEVICE_COUNT_AGGREGATE,
  INTERFACES_DOWN_AGGREGATE,
  DEVICES_WITHOUT_SITE_AGGREGATE,
  SNMP_FAILING_AGGREGATE,
];

/*
 * Buckets in vendor order, by the database's own collation: the order the
 * vendor breakdown breaks a tie of counts by, as its own read did.
 */
export const DEVICE_FLEET_SCAN_ORDER: Array<AggregateOrder> = [
  {
    expression: `"${DeviceFleetScanAlias.Vendor}"`,
    sortOrder: SortOrder.Ascending,
  },
];

/*
 * The health-bucket key of a bucket: the facts the health rule reads, so
 * the fleet scan's buckets (split by vendor too) merge back into exactly
 * the buckets a health grouping returns.
 */
export function deviceHealthGroupKey(group: DeviceHealthGroup): string {
  return JSON.stringify([
    group.siteId,
    group.monitorStatusId,
    group.monitoringMethod,
    group.isReachable,
    group.hasBeenPolled,
    group.hasBeenSeen,
    group.isStale,
    group.hasDownInterfaces,
  ]);
}

/*
 * Health buckets in DEVICE_HEALTH_GROUP_ORDER: status ascending, a bucket
 * with none last (Postgres sorts NULL last in an ascending order), then the
 * biggest bucket first. A status id compares as its text, which orders as
 * the uuid does: lower-case hexadecimal, fixed width.
 */
export function sortDeviceHealthGroups(
  groups: Array<DeviceHealthGroup>,
): Array<DeviceHealthGroup> {
  return [...groups].sort(
    (first: DeviceHealthGroup, second: DeviceHealthGroup): number => {
      if (first.monitorStatusId !== second.monitorStatusId) {
        if (first.monitorStatusId === null) {
          return 1;
        }

        if (second.monitorStatusId === null) {
          return -1;
        }

        return first.monitorStatusId < second.monitorStatusId ? -1 : 1;
      }

      return second.deviceCount - first.deviceCount;
    },
  );
}

/** Health buckets for the whole matched set, with no per-site breakdown. */
export const DEVICE_HEALTH_GROUP_COLUMNS: Array<AggregateColumn> = [
  ...DEVICE_HEALTH_DISCRIMINATOR_COLUMNS,
];

/** Health buckets broken down by the site each device is attached to. */
export const DEVICE_HEALTH_GROUP_COLUMNS_BY_SITE: Array<AggregateColumn> = [
  { expression: column("siteId"), alias: DeviceHealthGroupAlias.SiteId },
  ...DEVICE_HEALTH_DISCRIMINATOR_COLUMNS,
];

/**
 * A stable order for the buckets.
 *
 * `SiteStatusRollupUtil.worstStatus` documents that a priority tie keeps the
 * FIRST contributor. Buckets arrive in whatever order a HashAggregate produces
 * them, which is not merely unspecified but can differ between two executions
 * of the same statement — so without this, a project that ever defined two
 * MonitorStatus rows at the same priority could see a site's rolled-up status
 * flip between page loads with nothing having changed.
 *
 * Sorting a few thousand already-aggregated rows costs nothing next to the
 * scan that produced them.
 */
export const DEVICE_HEALTH_GROUP_ORDER: Array<AggregateOrder> = [
  {
    expression: `"${DeviceHealthGroupAlias.MonitorStatusId}"`,
    sortOrder: SortOrder.Ascending,
  },
  {
    expression: `"${DeviceHealthGroupAlias.DeviceCount}"`,
    sortOrder: SortOrder.Descending,
  },
];

/** One bucket, as read back out of an aggregate row. */
export interface DeviceHealthGroup {
  // Null for the ungrouped form, and for devices attached to no site.
  siteId: string | null;
  monitorStatusId: string | null;
  /*
   * Null for rows written before the column existed, which
   * `NetworkDeviceMonitoringMethodUtil.parse` reads as Probe.
   */
  monitoringMethod: string | null;
  isReachable: boolean | null;
  hasBeenPolled: boolean;
  hasBeenSeen: boolean;
  isStale: boolean;
  hasDownInterfaces: boolean;
  deviceCount: number;
  // Sum of `interfacesDown` over the bucket's devices.
  interfacesDownTotal: number;
  /*
   * When the first of the bucket's devices on the freshness fallback goes
   * stale (DEVICE_FRESH_UNTIL_AGGREGATE): null when none will. Only on a
   * read that selects it - a site rollup's (DEVICE_ROLLUP_AGGREGATES).
   */
  freshUntil?: Date | null | undefined;
}

// The latest moment a Date can hold, in milliseconds.
const MAX_DATE_IN_MS: number = 8.64e15;

// When a bucket next goes stale, as its row says: null for none, or one past what a Date holds.
function readFreshUntil(row: AggregateRow): Date | null {
  const value: string | number | boolean | Date | null | undefined =
    row[DeviceHealthGroupAlias.FreshUntilInMs];
  // Postgres sends numeric as text; an empty one is no moment, not the epoch.
  const inMs: number =
    typeof value === "number"
      ? value
      : typeof value === "string" && value.trim() !== ""
        ? Number(value)
        : Number.NaN;

  if (!Number.isFinite(inMs) || inMs < 0 || inMs > MAX_DATE_IN_MS) {
    return null;
  }

  // Never a moment before the one Postgres named: the device is fresh up to it.
  return new Date(Math.ceil(inMs));
}

export function parseDeviceHealthGroup(row: AggregateRow): DeviceHealthGroup {
  const group: DeviceHealthGroup = {
    siteId: AggregateResultUtil.toStringOrNull(
      row,
      DeviceHealthGroupAlias.SiteId,
    ),
    monitorStatusId: AggregateResultUtil.toStringOrNull(
      row,
      DeviceHealthGroupAlias.MonitorStatusId,
    ),
    monitoringMethod: AggregateResultUtil.toStringOrNull(
      row,
      DeviceHealthGroupAlias.MonitoringMethod,
    ),
    isReachable: AggregateResultUtil.toNullableBoolean(
      row,
      DeviceHealthGroupAlias.IsReachable,
    ),
    hasBeenPolled: AggregateResultUtil.toBoolean(
      row,
      DeviceHealthGroupAlias.HasBeenPolled,
    ),
    hasBeenSeen: AggregateResultUtil.toBoolean(
      row,
      DeviceHealthGroupAlias.HasBeenSeen,
    ),
    isStale: AggregateResultUtil.toBoolean(row, DeviceHealthGroupAlias.IsStale),
    hasDownInterfaces: AggregateResultUtil.toBoolean(
      row,
      DeviceHealthGroupAlias.HasDownInterfaces,
    ),
    deviceCount: AggregateResultUtil.toNumber(
      row,
      DeviceHealthGroupAlias.DeviceCount,
    ),
    interfacesDownTotal: AggregateResultUtil.toNumber(
      row,
      DeviceHealthGroupAlias.InterfacesDownTotal,
    ),
  };

  // Only a read that selected it says it; every other bucket stays as it was.
  if (DeviceHealthGroupAlias.FreshUntilInMs in row) {
    group.freshUntil = readFreshUntil(row);
  }

  return group;
}

/*
 * How far back a synthetic "stale" timestamp is placed.
 *
 * `deviceHealthInputForGroup` hands the classifier dates rather than the
 * staleness flag itself, because the flag is not part of the classifier's
 * input shape — it is something the classifier derives. So the dates have to
 * be chosen to make it derive the answer SQL already reached: comfortably
 * outside any window `getStaleWindowInMinutes` can return for the default
 * interval (60 minutes) to mean stale, and the caller's own "now" to mean
 * fresh.
 */
const SYNTHETIC_STALE_AGE_IN_MINUTES: number = 365 * 24 * 60;

/**
 * One bucket, expressed as the input the REAL classifier takes.
 *
 * The dates are synthetic and deliberately so: SQL has already decided
 * staleness per device, against each device's own interval, and a bucket has
 * no single interval to re-derive it from. Feeding back the default interval
 * plus a timestamp on the correct side of that window reproduces the verdict
 * exactly — and, importantly, leaves the decision itself with
 * `deviceHealthState` rather than copying it here.
 */
export function deviceHealthInputForGroup(data: {
  group: DeviceHealthGroup;
  // The OFFLINE end of the bucket's stamped MonitorStatus, if it has one.
  monitorStatusIsOffline?: boolean | undefined;
  now: Date;
}): DeviceHealthStateInput {
  const { group, now } = data;

  const contactAt: Date = group.isStale
    ? OneUptimeDate.addRemoveMinutes(now, -SYNTHETIC_STALE_AGE_IN_MINUTES)
    : now;

  return {
    monitorStatusIsOffline: data.monitorStatusIsOffline,
    isReachable: group.isReachable,
    lastPolledAt: group.hasBeenPolled ? contactAt : null,
    lastSeenAt: group.hasBeenSeen ? contactAt : null,
    /*
     * Left unset on purpose. The window has already been applied in SQL
     * against each device's real interval; re-supplying an interval here
     * would ask the classifier to re-derive staleness from a bucket that no
     * longer has one. Unset reads as the column default, which is the window
     * the synthetic dates above are placed relative to.
     */
    pollingIntervalInMinutes: undefined,
    /*
     * Carried verbatim — the classifier parses it, and NULL reads as Probe
     * there. See the discriminator column for why a bucket cannot drop it.
     */
    monitoringMethod: group.monitoringMethod,
    interfacesDown: group.hasDownInterfaces ? 1 : 0,
  };
}

/**
 * One bucket, expressed as the input the site ROLLUP rule takes.
 *
 * `SiteStatusRollupUtil` answers a different question from
 * `deviceHealthState` — which MonitorStatus a site inherits, rather than how
 * healthy one device is — but it reads the same reachability facts, so the
 * same buckets serve it.
 *
 * `deviceCount` is carried through because the two rollup policies disagree
 * about whether it matters. Worst-of is indifferent: one representative per
 * bucket produces the identical winner that every device in the bucket
 * would have. A percentage is not — a bucket of four hundred healthy devices
 * and a bucket of one dark device are the same NUMBER of buckets, and
 * scoring the share off buckets would read that region as 50% down.
 *
 * The synthetic timestamps are chosen exactly as in
 * `deviceHealthInputForGroup`, and for the same reason.
 */
export function deviceRollupStateForGroup(data: {
  group: DeviceHealthGroup;
  // Priority of the bucket's stamped MonitorStatus, when it has one.
  monitorStatusPriority?: number | undefined;
  /*
   * Whether that stamped status is the project's operational row. Undefined
   * when the row could not be resolved, which drops the bucket back to its
   * reachability facts — the same fallback the missing-priority case takes.
   */
  monitorStatusIsOperational?: boolean | undefined;
  now: Date;
}): DeviceHealthState {
  const { group, now } = data;

  const contactAt: Date = group.isStale
    ? OneUptimeDate.addRemoveMinutes(now, -SYNTHETIC_STALE_AGE_IN_MINUTES)
    : now;

  return {
    currentMonitorStatusId: group.monitorStatusId,
    monitorStatusPriority: data.monitorStatusPriority,
    monitorStatusIsOperational: data.monitorStatusIsOperational,
    isReachable: group.isReachable,
    lastPolledAt: group.hasBeenPolled ? contactAt : null,
    lastSeenAt: group.hasBeenSeen ? contactAt : null,
    // See deviceHealthInputForGroup — staleness is already applied.
    pollingIntervalInMinutes: undefined,
    // ...and for why this rides along with the poll facts it qualifies.
    monitoringMethod: group.monitoringMethod,
    deviceCount: group.deviceCount,
  };
}

/**
 * The fleet-wide numbers the device summary strip and the network overview
 * both print. Counted in Postgres — see `NetworkDeviceService.getFleetSummary`.
 */
export interface DeviceFleetSummary {
  devicesUp: number;
  devicesDown: number;
  devicesPending: number;
  // Interfaces, not devices: a switch with three dark ports contributes three.
  interfacesDown: number;
  totalDevices: number;
  devicesWithoutSite: number;
}

/**
 * Everything the Network Overview and the device and site summary strips
 * count over the fleet, from ONE scan of the project's devices - see
 * `NetworkDeviceService.getFleetScan` and readDeviceFleetScan.
 */
export interface DeviceFleetScan {
  // The summary strip's numbers, as getFleetSummary counts them.
  summary: DeviceFleetSummary;
  // The health buckets getHealthGroups returns for the whole fleet.
  healthGroups: Array<DeviceHealthGroup>;
  /*
   * Every vendor's device count, biggest first, a tie broken by the vendor
   * in the database's collation (getVendorBreakdown's order); the empty
   * string for devices with no vendor yet.
   */
  vendors: Array<{ vendor: string; count: number }>;
  // Devices that answer ping while their SNMP walk fails.
  snmpFailing: number;
}

/*
 * The fleet scan's rows, read back into what it answers
 * (NetworkDeviceService.getFleetScan). Rows arrive in vendor order
 * (DEVICE_FLEET_SCAN_ORDER).
 *
 *  - the health buckets are the rows merged across vendors - exactly the
 *    buckets a health grouping returns, in DEVICE_HEALTH_GROUP_ORDER;
 *  - the vendors are the rows merged across health facts, biggest first,
 *    a tie of counts keeping the database's vendor order;
 *  - the summary strip's numbers add up over every row: up, down and
 *    pending by the row's isReachable.
 */
export function readDeviceFleetScan(
  rows: Array<AggregateRow>,
): DeviceFleetScan {
  const summary: DeviceFleetSummary = {
    devicesUp: 0,
    devicesDown: 0,
    devicesPending: 0,
    interfacesDown: 0,
    totalDevices: 0,
    devicesWithoutSite: 0,
  };
  let snmpFailing: number = 0;
  const groupsByKey: Map<string, DeviceHealthGroup> = new Map<
    string,
    DeviceHealthGroup
  >();
  // Insertion order is the database's vendor order.
  const countsByVendor: Map<string, number> = new Map<string, number>();

  for (const row of rows) {
    const bucket: DeviceHealthGroup = parseDeviceHealthGroup(row);
    const vendor: string =
      AggregateResultUtil.toStringOrNull(row, DeviceFleetScanAlias.Vendor) ||
      "";

    summary.totalDevices += bucket.deviceCount;
    summary.interfacesDown += bucket.interfacesDownTotal;
    summary.devicesWithoutSite += AggregateResultUtil.toNumber(
      row,
      DeviceFleetScanAlias.DevicesWithoutSite,
    );

    if (bucket.isReachable === true) {
      summary.devicesUp += bucket.deviceCount;
    } else if (bucket.isReachable === false) {
      summary.devicesDown += bucket.deviceCount;
    } else {
      summary.devicesPending += bucket.deviceCount;
    }

    snmpFailing += AggregateResultUtil.toNumber(
      row,
      DeviceFleetScanAlias.SnmpFailing,
    );

    const key: string = deviceHealthGroupKey(bucket);
    const group: DeviceHealthGroup | undefined = groupsByKey.get(key);

    if (group) {
      group.deviceCount += bucket.deviceCount;
      group.interfacesDownTotal += bucket.interfacesDownTotal;
    } else {
      groupsByKey.set(key, { ...bucket });
    }

    countsByVendor.set(
      vendor,
      (countsByVendor.get(vendor) || 0) + bucket.deviceCount,
    );
  }

  // A stable sort: equal counts keep the database's vendor order.
  const vendors: Array<{ vendor: string; count: number }> = Array.from(
    countsByVendor.entries(),
  )
    .map(([vendor, count]: [string, number]) => {
      return { vendor: vendor, count: count };
    })
    .sort(
      (
        first: { vendor: string; count: number },
        second: { vendor: string; count: number },
      ): number => {
        return second.count - first.count;
      },
    );

  return {
    summary: summary,
    healthGroups: sortDeviceHealthGroups(Array.from(groupsByKey.values())),
    vendors: vendors,
    snmpFailing: snmpFailing,
  };
}
