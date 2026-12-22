import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useState,
} from "react";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { getValueOrQuietDash } from "Common/UI/Components/Table/TableEmptyValue";
import DatabaseServer from "Common/Models/DatabaseModels/DatabaseServer";
import { CountByGroupResult } from "Common/Types/Database/CountByGroup";
import OneUptimeDate from "Common/Types/Date";
import IconProp from "Common/Types/Icon/IconProp";
import Icon from "Common/UI/Components/Icon/Icon";
import {
  DATABASE_FLEET_SUMMARY_GROUP_BY,
  DatabaseFleetCounts,
  DatabaseFleetSummaryTile,
  countDatabaseFleet,
  getDatabaseFleetSummaryQuery,
  getDatabasesSeenRecentlyQuery,
  summarizeDatabaseFleet,
} from "../../Pages/Database/Utils/DatabaseServerSummary";
import { DATABASE_SERVER_LIVE_WINDOW_MINUTES } from "../../Pages/Database/Utils/DatabaseServerPresentation";

/*
 * The stat strip above the Databases table: how many databases there are
 * and where they came from, how many were seen recently, and how many have
 * engine metrics connected.
 *
 * Strictly decorative — the table is the source of truth — so it renders
 * nothing while loading, nothing when there is nothing to summarise (the
 * empty state already has the setup guide) and nothing on error.
 */

export interface ComponentProps {
  // Bump to refetch, e.g. after the create modal adds a database.
  refreshToken?: number | null | undefined;
}

interface TileStyle {
  icon: IconProp;
  bg: string;
  ring: string;
  text: string;
}

const TILE_STYLES: ReadonlyArray<TileStyle> = [
  {
    icon: IconProp.Database,
    bg: "bg-blue-50",
    ring: "ring-blue-200",
    text: "text-blue-600",
  },
  {
    icon: IconProp.Clock,
    bg: "bg-sky-50",
    ring: "ring-sky-200",
    text: "text-sky-600",
  },
  {
    icon: IconProp.CheckCircle,
    bg: "bg-emerald-50",
    ring: "ring-emerald-200",
    text: "text-emerald-600",
  },
  {
    icon: IconProp.Info,
    bg: "bg-amber-50",
    ring: "ring-amber-200",
    text: "text-amber-600",
  },
];

const FALLBACK_TILE_STYLE: TileStyle = {
  icon: IconProp.Info,
  bg: "bg-slate-50",
  ring: "ring-slate-200",
  text: "text-slate-600",
};

/*
 * Two requests, issued together (#12442): one grouped count of the
 * databases by discovery source and engine-metrics status, which holds the
 * total, those with engine metrics connected and each source's share, and
 * one count of those seen recently. It was nine counts.
 */
export async function fetchDatabaseFleetCounts(): Promise<DatabaseFleetCounts> {
  const seenSince: Date = OneUptimeDate.getSomeMinutesAgo(
    DATABASE_SERVER_LIVE_WINDOW_MINUTES,
  );

  const [groups, seenRecently]: [CountByGroupResult, number] =
    await Promise.all([
      ModelAPI.countByGroup<DatabaseServer>({
        modelType: DatabaseServer,
        query: getDatabaseFleetSummaryQuery(),
        groupBy: DATABASE_FLEET_SUMMARY_GROUP_BY,
      }),
      ModelAPI.count<DatabaseServer>({
        modelType: DatabaseServer,
        query: getDatabasesSeenRecentlyQuery(seenSince),
      }),
    ]);

  return countDatabaseFleet({
    groups: groups.groups,
    seenRecently: seenRecently,
  });
}

const DatabaseServerSummaryStrip: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const [counts, setCounts] = useState<DatabaseFleetCounts | null>(null);
  const [failed, setFailed] = useState<boolean>(false);

  useEffect(() => {
    // A superseded fetch must not overwrite the newer one's result.
    let ignore: boolean = false;

    fetchDatabaseFleetCounts()
      .then((result: DatabaseFleetCounts): void => {
        if (ignore) {
          return;
        }
        setCounts(result);
        setFailed(false);
      })
      .catch((): void => {
        if (ignore) {
          return;
        }
        setFailed(true);
      });

    return (): void => {
      ignore = true;
    };
  }, [props.refreshToken]);

  if (failed || !counts || counts.total <= 0) {
    return <></>;
  }

  const tiles: Array<DatabaseFleetSummaryTile> = summarizeDatabaseFleet(counts);

  return (
    <div
      data-testid="database-fleet-summary"
      className="mb-6 grid grid-cols-2 gap-4 lg:grid-cols-4"
    >
      {tiles.map(
        (tile: DatabaseFleetSummaryTile, index: number): ReactElement => {
          const style: TileStyle = TILE_STYLES[index] || FALLBACK_TILE_STYLE;
          return (
            <div
              key={tile.title}
              data-testid="database-fleet-summary-tile"
              className="h-full rounded-xl border border-gray-200 bg-white p-4 shadow-sm"
            >
              <div className="mb-3 flex items-center justify-between">
                <span className="text-xs font-medium uppercase tracking-wider text-gray-500">
                  {tile.title}
                </span>
                <div
                  className={`flex h-7 w-7 items-center justify-center rounded-md ${style.bg} ring-1 ring-inset ${style.ring}`}
                >
                  <Icon
                    icon={style.icon}
                    className={`h-3.5 w-3.5 ${style.text}`}
                  />
                </div>
              </div>
              <div className="text-2xl font-semibold leading-none text-gray-900">
                {tile.value}
              </div>
              <div className="mt-1 truncate text-xs text-gray-500">
                {getValueOrQuietDash(tile.sublabel, { isSmall: true })}
              </div>
            </div>
          );
        },
      )}
    </div>
  );
};

export default DatabaseServerSummaryStrip;
