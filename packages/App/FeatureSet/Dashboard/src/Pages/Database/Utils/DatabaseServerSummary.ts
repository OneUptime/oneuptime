import { DATABASE_SERVER_LIVE_WINDOW_MINUTES } from "./DatabaseServerPresentation";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import GreaterThan from "Common/Types/BaseDatabase/GreaterThan";
import Query from "Common/Types/BaseDatabase/Query";
import {
  CountByGroupRow,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import DatabaseServerDiscoverySource, {
  DATABASE_SERVER_DISCOVERY_SOURCES,
} from "Common/Types/DatabaseServer/DatabaseServerDiscoverySource";
import {
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";

/*
 * The numbers behind the stat strip at the top of the Databases list, and
 * how they turn into tiles. The fetching lives in
 * Components/DatabaseServer/DatabaseServerSummaryStrip.tsx; this file is
 * pure so the wording and the arithmetic are unit-tested without a
 * renderer.
 */

export interface DatabaseFleetCounts {
  // Unarchived databases.
  total: number;
  // Unarchived databases whose engine metrics are connected.
  engineMetricsConnected: number;
  // Unarchived databases any source saw inside the live window.
  seenRecently: number;
  // Unarchived databases per discoverySource value.
  bySource: Record<string, number>;
}

export interface DatabaseFleetSummaryTile {
  title: string;
  value: string;
  sublabel: string;
}

/*
 * THE STRIP'S NUMBERS IN TWO READS, WHERE THEY WERE NINE (#12442).
 *
 * The strip asked a count for each of its numbers: the databases, those
 * with engine metrics connected, those seen recently and those of each
 * discovery source - nine requests, and nine scans with the same filter.
 * It asks one grouped count of the databases, by discovery source and by
 * engine-metrics status, which holds every number but one
 * (countDatabaseFleet), and one count of those seen recently: when one was
 * last seen is a time, which no group holds.
 */
export const DATABASE_FLEET_SUMMARY_GROUP_BY: Array<
  "discoverySource" | "otelCollectorStatus"
> = ["discoverySource", "otelCollectorStatus"];

// The engine-metrics status of a database whose engine metrics arrive.
export const DATABASE_ENGINE_METRICS_CONNECTED_STATUS: string = "connected";

// The databases the strip counts: every one not archived.
export const getDatabaseFleetSummaryQuery: () => Query<DatabaseServer> =
  (): Query<DatabaseServer> => {
    return { isArchived: false };
  };

/*
 * Those any source saw inside the live window: the strip's one count of its
 * own, beside the grouped count.
 */
export const getDatabasesSeenRecentlyQuery: (
  seenSince: Date,
) => Query<DatabaseServer> = (seenSince: Date): Query<DatabaseServer> => {
  return {
    ...getDatabaseFleetSummaryQuery(),
    lastSeenAt: new GreaterThan<Date>(seenSince),
  };
};

/*
 * The strip's numbers, out of the databases counted by discovery source and
 * engine-metrics status (DATABASE_FLEET_SUMMARY_GROUP_BY), as each number's
 * own count counted them: the total is every group; engine metrics
 * connected the groups whose status is "connected" word for word; each
 * source its groups. A source no tile names is counted in the total alone.
 * Seen recently is counted apart, and is never more than the total.
 */
export function countDatabaseFleet(data: {
  groups: ReadonlyArray<CountByGroupRow>;
  seenRecently: number;
}): DatabaseFleetCounts {
  let total: number = 0;
  let engineMetricsConnected: number = 0;
  const bySource: Record<string, number> = {};

  for (const source of DATABASE_SERVER_DISCOVERY_SOURCES) {
    bySource[source] = 0;
  }

  for (const group of data.groups) {
    total += group.count;

    if (
      group.values["otelCollectorStatus"] ===
      DATABASE_ENGINE_METRICS_CONNECTED_STATUS
    ) {
      engineMetricsConnected += group.count;
    }

    const source: CountByGroupValue | undefined =
      group.values["discoverySource"];

    if (
      typeof source === "string" &&
      DATABASE_SERVER_DISCOVERY_SOURCES.includes(
        source as DatabaseServerDiscoverySource,
      )
    ) {
      bySource[source] = (bySource[source] || 0) + group.count;
    }
  }

  return {
    total: total,
    engineMetricsConnected: engineMetricsConnected,
    seenRecently: Math.min(total, Math.max(0, data.seenRecently || 0)),
    bySource: bySource,
  };
}

/*
 * The strip's counts are project-wide — nothing the table below shows (a
 * page, a sort, a search, a facet) changes them — so a table fetch
 * refreshes them only once they are this old: a refresh click a while
 * later, or the live window having moved on. What does change them (a
 * create, an archive) refreshes them at once.
 */
export const DATABASE_FLEET_SUMMARY_MIN_REFRESH_MS: number = 15 * 1000;

/** Whether counts fetched at `lastRefreshedAt` are due a refresh at `now`. */
export function isDatabaseFleetSummaryStale(data: {
  lastRefreshedAt: number | null;
  now: number;
}): boolean {
  if (data.lastRefreshedAt === null) {
    return true;
  }
  return (
    data.now - data.lastRefreshedAt >= DATABASE_FLEET_SUMMARY_MIN_REFRESH_MS
  );
}

/*
 * Short, lowercase source names for the breakdown line — "4 from traces ·
 * 2 Kubernetes · 1 manual" reads better in a tile than the filter labels.
 */
// Each source's share of the fleet, as the strip words it: "3 collector".
const SOURCE_SHORT_LABELS: Record<DatabaseServerDiscoverySource, string> = {
  [DatabaseServerDiscoverySource.Collector]: translationKey(
    "{{count}} collector",
  ),
  [DatabaseServerDiscoverySource.ClientSpans]: translationKey(
    "{{count}} from traces",
  ),
  [DatabaseServerDiscoverySource.Kubernetes]: translationKey(
    "{{count}} Kubernetes",
  ),
  [DatabaseServerDiscoverySource.Docker]: translationKey("{{count}} Docker"),
  [DatabaseServerDiscoverySource.Podman]: translationKey("{{count}} Podman"),
  [DatabaseServerDiscoverySource.Manual]: translationKey("{{count}} manual"),
};

function formatCount(n: number): string {
  if (!Number.isFinite(n) || n < 0) {
    return "0";
  }
  return String(Math.round(n));
}

/**
 * "4 from traces · 2 Kubernetes · 1 manual" — busiest source first, ties in
 * the filter's order. Sources with no databases are left out.
 */
export function describeDatabaseSourceBreakdown(
  bySource: Record<string, number>,
): string {
  const entries: Array<{
    source: DatabaseServerDiscoverySource;
    count: number;
  }> = DATABASE_SERVER_DISCOVERY_SOURCES.map(
    (
      source: DatabaseServerDiscoverySource,
    ): { source: DatabaseServerDiscoverySource; count: number } => {
      const count: number = Number(bySource?.[source]) || 0;
      return { source, count };
    },
  ).filter(
    (entry: {
      source: DatabaseServerDiscoverySource;
      count: number;
    }): boolean => {
      return entry.count > 0;
    },
  );

  entries.sort(
    (
      a: { source: DatabaseServerDiscoverySource; count: number },
      b: { source: DatabaseServerDiscoverySource; count: number },
    ): number => {
      if (b.count !== a.count) {
        return b.count - a.count;
      }
      return (
        DATABASE_SERVER_DISCOVERY_SOURCES.indexOf(a.source) -
        DATABASE_SERVER_DISCOVERY_SOURCES.indexOf(b.source)
      );
    },
  );

  return entries
    .map(
      (entry: {
        source: DatabaseServerDiscoverySource;
        count: number;
      }): string => {
        return translateTemplate(SOURCE_SHORT_LABELS[entry.source], {
          count: formatCount(entry.count),
        });
      },
    )
    .join(" · ");
}

export function summarizeDatabaseFleet(
  counts: DatabaseFleetCounts,
): Array<DatabaseFleetSummaryTile> {
  const total: number = Math.max(0, Number(counts.total) || 0);
  const connected: number = Math.min(
    total,
    Math.max(0, Number(counts.engineMetricsConnected) || 0),
  );
  const seen: number = Math.min(
    total,
    Math.max(0, Number(counts.seenRecently) || 0),
  );
  const breakdown: string = describeDatabaseSourceBreakdown(
    counts.bySource || {},
  );

  return [
    {
      title: "Databases",
      value: formatCount(total),
      sublabel: breakdown || "none discovered yet",
    },
    {
      title: "Seen recently",
      value: formatCount(seen),
      sublabel: translateTemplate("in the last {{minutes}} min", {
        minutes: DATABASE_SERVER_LIVE_WINDOW_MINUTES,
      }),
    },
    {
      title: "Engine metrics",
      value: formatCount(connected),
      sublabel:
        total === 0
          ? EMPTY_VALUE_MARK
          : connected === 0
            ? "no Database Agent connected yet"
            : translateTemplate("{{percent}}% of databases", {
                percent: Math.round((connected / total) * 100),
              }),
    },
    {
      /*
       * Databases no agent is reporting for right now. They may be known only
       * from Kubernetes, Docker or Podman — not from application queries — so
       * the sublabel says what is missing, not where the row came from.
       */
      title: "Without engine metrics",
      value: formatCount(total - connected),
      sublabel:
        total - connected > 0
          ? "no Database Agent or collector reporting"
          : total > 0
            ? "every database reports engine metrics"
            : "—",
    },
  ];
}
