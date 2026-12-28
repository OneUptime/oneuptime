import {
  AppPlatformEnvironmentRow,
  AppPlatformGroup,
  ENVIRONMENTS_SHOWN_PER_PLATFORM,
  compareAppPlatformEnvironments,
  groupEnvironmentsByPlatform,
  newAppPlatformGroup,
  orderAppPlatformGroups,
} from "./AppPlatformsOverview";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import Query from "Common/Types/BaseDatabase/Query";
import Select from "Common/Types/BaseDatabase/Select";
import Sort from "Common/Types/BaseDatabase/Sort";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  CloudEnvironmentStatus,
  buildCloudEnvironmentStatusQuery,
} from "Common/Types/Cloud/CloudEnvironmentStatus";
import { CloudResourceKind } from "Common/Types/Cloud/CloudResourceKind";
import {
  CountByGroupResult,
  CountByGroupValue,
} from "Common/Types/Database/CountByGroup";
import ModelAPI, { ListResult } from "Common/UI/Utils/ModelAPI/ModelAPI";

/*
 * WHAT THE PLATFORMS CARD READS (#12686).
 *
 * The card on App Platforms' Overview has a group for each platform the
 * apps run on. Each group counts its environments, says whether they are
 * connected, and lists at most ENVIRONMENTS_SHOWN_PER_PLATFORM of them, the
 * ones that need a look first. It used to read every environment of the
 * project on each load - up to 10,000 rows - and group them in the browser.
 * Past 10,000, a platform or some of its environments were missing from
 * the card, and nothing said so.
 *
 *   - A project with up to ENVIRONMENTS_READ_AT_ONCE environments - nearly
 *     every project - is still one read, grouped here as before.
 *   - A larger one is counted on the server instead: its environments by
 *     platform, cloud and status in one grouped count, and those that went
 *     quiet by platform in another. Then each platform reads only the rows
 *     it lists, a status at a time, in the card's order: waiting for their
 *     first data (by name), then quiet (heard from longest ago first), then
 *     connected (by name). Each read asks for no more rows than the
 *     platform can still list, so the card reads tens of rows, whatever
 *     the size of the fleet.
 */

// A project with this many environments or fewer is read in one go.
export const ENVIRONMENTS_READ_AT_ONCE: number = 100;

// Every environment the card is over: App Platforms' own, not archived.
export const APP_PLATFORM_ENVIRONMENTS_QUERY: Query<CloudResource> = {
  isArchived: false,
  cloudResourceKind: CloudResourceKind.Environment,
};

const ROW_SELECT: Select<CloudResource> = {
  name: true,
  cloudPlatform: true,
  cloudProvider: true,
  otelCollectorStatus: true,
  lastSeenAt: true,
};

export function toAppPlatformEnvironmentRow(
  item: CloudResource,
): AppPlatformEnvironmentRow {
  return {
    id: (item._id as string) || "",
    name: (item.name as string) || "",
    cloudPlatform: (item.cloudPlatform as string) || "",
    cloudProvider: (item.cloudProvider as string) || "",
    isConnected: item.otelCollectorStatus === "connected",
    lastSeenAt: item.lastSeenAt ? new Date(item.lastSeenAt) : null,
  };
}

/*
 * One platform as the database stores it: null for environments that
 * report none yet. How many of its environments are in each status, and
 * the cloud most of them name.
 */
export interface AppPlatformStoredCounts {
  storedPlatform: string | null;
  provider: string;
  connected: number;
  quiet: number;
  waiting: number;
}

// A read of one platform's rows of one status, as many as it can list.
export interface AppPlatformRowsRead {
  storedPlatform: string | null;
  status: CloudEnvironmentStatus;
  limit: number;
}

function textOf(value: CountByGroupValue | undefined): string | null {
  return typeof value === "string" ? value : null;
}

/*
 * The grouped counts, by platform as stored: `byStatus` grouped by
 * cloudPlatform, cloudProvider and otelCollectorStatus; `quiet`, the
 * environments that went quiet, grouped by cloudPlatform. The rest of a
 * platform's environments that are not connected wait for their first data.
 */
export function toAppPlatformStoredCounts(data: {
  byStatus: CountByGroupResult;
  quiet: CountByGroupResult;
}): Array<AppPlatformStoredCounts> {
  interface Tally {
    total: number;
    connected: number;
    quiet: number;
    // Its environments by cloud, for the cloud most of them name.
    providers: Map<string, number>;
  }

  // By platform as stored; null is a key of its own.
  const tallies: Map<string | null, Tally> = new Map<string | null, Tally>();

  const tallyOf: (storedPlatform: string | null) => Tally = (
    storedPlatform: string | null,
  ): Tally => {
    let tally: Tally | undefined = tallies.get(storedPlatform);

    if (!tally) {
      tally = {
        total: 0,
        connected: 0,
        quiet: 0,
        providers: new Map<string, number>(),
      };
      tallies.set(storedPlatform, tally);
    }

    return tally;
  };

  for (const group of data.byStatus.groups) {
    const tally: Tally = tallyOf(textOf(group.values["cloudPlatform"]));
    const provider: string = textOf(group.values["cloudProvider"]) || "";

    tally.total = tally.total + group.count;

    if (group.values["otelCollectorStatus"] === "connected") {
      tally.connected = tally.connected + group.count;
    }

    if (provider) {
      tally.providers.set(
        provider,
        (tally.providers.get(provider) || 0) + group.count,
      );
    }
  }

  for (const group of data.quiet.groups) {
    const tally: Tally = tallyOf(textOf(group.values["cloudPlatform"]));
    tally.quiet = tally.quiet + group.count;
  }

  return Array.from(tallies.entries()).map(
    ([storedPlatform, tally]: [
      string | null,
      Tally,
    ]): AppPlatformStoredCounts => {
      let provider: string = "";
      let most: number = 0;

      for (const [name, count] of Array.from(tally.providers.entries())) {
        if (count > most || (count === most && name < provider)) {
          provider = name;
          most = count;
        }
      }

      return {
        storedPlatform,
        provider,
        connected: tally.connected,
        quiet: tally.quiet,
        waiting: Math.max(0, tally.total - tally.connected - tally.quiet),
      };
    },
  );
}

/*
 * The reads one platform needs for the rows it lists: a status at a time,
 * in the card's order, each as long as the rows it can still list - and
 * none for a status it has no room left for.
 */
export function planAppPlatformRowReads(
  counts: AppPlatformStoredCounts,
): Array<AppPlatformRowsRead> {
  const reads: Array<AppPlatformRowsRead> = [];
  let room: number = ENVIRONMENTS_SHOWN_PER_PLATFORM;

  for (const [status, count] of [
    [CloudEnvironmentStatus.Waiting, counts.waiting],
    [CloudEnvironmentStatus.Disconnected, counts.quiet],
    [CloudEnvironmentStatus.Connected, counts.connected],
  ] as Array<[CloudEnvironmentStatus, number]>) {
    const limit: number = Math.min(count, room);

    if (limit > 0) {
      reads.push({
        storedPlatform: counts.storedPlatform,
        status,
        limit,
      });
      room = room - limit;
    }
  }

  return reads;
}

// The order the card lists one status's rows in.
function sortOf(status: CloudEnvironmentStatus): Sort<CloudResource> {
  return status === CloudEnvironmentStatus.Disconnected
    ? { lastSeenAt: SortOrder.Ascending, name: SortOrder.Ascending }
    : { name: SortOrder.Ascending };
}

async function readRows(
  read: AppPlatformRowsRead,
): Promise<Array<AppPlatformEnvironmentRow>> {
  const result: ListResult<CloudResource> =
    await ModelAPI.getList<CloudResource>({
      modelType: CloudResource,
      query: {
        ...APP_PLATFORM_ENVIRONMENTS_QUERY,
        cloudPlatform:
          read.storedPlatform === null ? new IsNull() : read.storedPlatform,
        ...buildCloudEnvironmentStatusQuery(read.status),
      } as Query<CloudResource>,
      select: ROW_SELECT,
      sort: sortOf(read.status),
      skip: 0,
      limit: read.limit,
    });

  return result.data.map(toAppPlatformEnvironmentRow);
}

/*
 * The card's groups from the server's counts and each platform's rows: a
 * platform stored more than one way (none, or with spaces around it) is
 * one group, as the browser groups it.
 */
export function toAppPlatformGroups(
  platforms: Array<{
    counts: AppPlatformStoredCounts;
    rows: Array<AppPlatformEnvironmentRow>;
  }>,
): Array<AppPlatformGroup> {
  const groups: Map<string, AppPlatformGroup> = new Map<
    string,
    AppPlatformGroup
  >();

  for (const platform of platforms) {
    const name: string = (platform.counts.storedPlatform || "").trim();
    let group: AppPlatformGroup | undefined = groups.get(name);

    if (!group) {
      group = newAppPlatformGroup(name, platform.counts.provider);
      groups.set(name, group);
    }

    group.total =
      group.total +
      platform.counts.connected +
      platform.counts.quiet +
      platform.counts.waiting;
    group.connected = group.connected + platform.counts.connected;
    group.quiet = group.quiet + platform.counts.quiet;
    group.environments.push(...platform.rows);
  }

  const ordered: Array<AppPlatformGroup> = orderAppPlatformGroups(
    Array.from(groups.values()),
  );

  for (const group of ordered) {
    group.environments = group.environments
      .sort(compareAppPlatformEnvironments)
      .slice(0, ENVIRONMENTS_SHOWN_PER_PLATFORM);
  }

  return ordered;
}

// A fleet larger than one read: counted on the server, a few rows each.
async function fetchCountedAppPlatformGroups(): Promise<
  Array<AppPlatformGroup>
> {
  const [byStatus, quiet]: [CountByGroupResult, CountByGroupResult] =
    await Promise.all([
      ModelAPI.countByGroup<CloudResource>({
        modelType: CloudResource,
        query: APP_PLATFORM_ENVIRONMENTS_QUERY,
        groupBy: ["cloudPlatform", "cloudProvider", "otelCollectorStatus"],
      }),
      ModelAPI.countByGroup<CloudResource>({
        modelType: CloudResource,
        query: {
          ...APP_PLATFORM_ENVIRONMENTS_QUERY,
          ...buildCloudEnvironmentStatusQuery(
            CloudEnvironmentStatus.Disconnected,
          ),
        } as Query<CloudResource>,
        groupBy: ["cloudPlatform"],
      }),
    ]);

  const counts: Array<AppPlatformStoredCounts> = toAppPlatformStoredCounts({
    byStatus,
    quiet,
  });

  const platforms: Array<{
    counts: AppPlatformStoredCounts;
    rows: Array<AppPlatformEnvironmentRow>;
  }> = await Promise.all(
    counts.map(
      async (
        platform: AppPlatformStoredCounts,
      ): Promise<{
        counts: AppPlatformStoredCounts;
        rows: Array<AppPlatformEnvironmentRow>;
      }> => {
        const rows: Array<Array<AppPlatformEnvironmentRow>> = await Promise.all(
          planAppPlatformRowReads(platform).map(readRows),
        );

        return { counts: platform, rows: rows.flat() };
      },
    ),
  );

  return toAppPlatformGroups(platforms);
}

/*
 * The card's groups: one read of every environment when there are few,
 * else counted on the server and a few rows read for each platform.
 */
export async function fetchAppPlatformGroups(): Promise<
  Array<AppPlatformGroup>
> {
  const first: ListResult<CloudResource> =
    await ModelAPI.getList<CloudResource>({
      modelType: CloudResource,
      query: APP_PLATFORM_ENVIRONMENTS_QUERY,
      select: ROW_SELECT,
      sort: { name: SortOrder.Ascending },
      skip: 0,
      limit: ENVIRONMENTS_READ_AT_ONCE,
    });

  if (first.count <= first.data.length) {
    return groupEnvironmentsByPlatform(
      first.data.map(toAppPlatformEnvironmentRow),
    );
  }

  return await fetchCountedAppPlatformGroups();
}
