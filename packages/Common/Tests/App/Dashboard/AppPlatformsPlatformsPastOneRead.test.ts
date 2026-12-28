import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import IsNull from "../../../Types/BaseDatabase/IsNull";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import NotEqualOrNull from "../../../Types/BaseDatabase/NotEqualOrNull";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import {
  CloudEnvironmentStatus,
  getCloudEnvironmentStatus,
} from "../../../Types/Cloud/CloudEnvironmentStatus";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import {
  CountByGroupResult,
  CountByGroupRow,
  CountByGroupValue,
} from "../../../Types/Database/CountByGroup";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import {
  AppPlatformEnvironmentRow,
  AppPlatformGroup,
  AppPlatformGroupTone,
  ENVIRONMENTS_SHOWN_PER_PLATFORM,
  getAppPlatformGroupTone,
  groupEnvironmentsByPlatform,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Utils/AppPlatformsOverview";
import {
  AppPlatformRowsRead,
  AppPlatformStoredCounts,
  ENVIRONMENTS_READ_AT_ONCE,
  fetchAppPlatformGroups,
  planAppPlatformRowReads,
  toAppPlatformEnvironmentRow,
  toAppPlatformGroups,
  toAppPlatformStoredCounts,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/AppPlatforms/Utils/AppPlatformsPlatformReads";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

/*
 * APP PLATFORMS' PLATFORMS CARD, PAST ONE READ (#12686).
 *
 * The card on App Platforms' Overview read every environment of the project
 * on each load - up to 10,000 rows, LIMIT_PER_PROJECT - to group them by
 * platform in the browser and list at most five of each. Past 10,000 a
 * platform, its count or the rows it should list were missing, and nothing
 * said so.
 *
 * Up to ENVIRONMENTS_READ_AT_ONCE environments are still one read. A larger
 * fleet is counted on the server - by platform, cloud and status, and the
 * quiet ones by platform - and each platform reads only the rows it lists,
 * a status at a time. Here a fleet of 12,437 environments is answered by a
 * stand-in for the server (ModelAPI's getList and countByGroup, which
 * honour the query, the order and the limit as the database does), and the
 * card's groups are held to the ones the browser would have worked out from
 * every one of them.
 */

// A CloudResource row as the database holds it.
interface Environment {
  _id: string;
  name: string;
  cloudResourceKind: string;
  cloudPlatform: string | null;
  cloudProvider: string | null;
  otelCollectorStatus: string | null;
  lastSeenAt: Date | null;
  isArchived: boolean;
}

interface SentList {
  kind: "list";
  query: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
}

interface SentCount {
  kind: "countByGroup";
  query: Record<string, unknown>;
  groupBy: Array<string>;
}

let fleet: Array<Environment> = [];
let sent: Array<SentList | SentCount> = [];

const HOUR_MS: number = 60 * 60 * 1000;
const NOW: number = Date.parse("2026-12-04T09:00:00.000Z");

function idOf(number: number): string {
  return `40000000-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

// One column's value against what a query asks of it, as the database reads it.
function holds(value: unknown, wanted: unknown): boolean {
  if (wanted instanceof IsNull) {
    return value === null || value === undefined;
  }

  if (wanted instanceof NotNull) {
    return value !== null && value !== undefined;
  }

  if (wanted instanceof NotEqualOrNull) {
    return value === null || value === undefined || value !== wanted.value;
  }

  if (
    typeof wanted === "string" ||
    typeof wanted === "boolean" ||
    typeof wanted === "number"
  ) {
    return value === wanted;
  }

  throw new Error(`This stand-in does not read ${String(wanted)}.`);
}

function matching(query: Record<string, unknown>): Array<Environment> {
  return fleet.filter((environment: Environment): boolean => {
    return Object.entries(query).every(
      ([column, wanted]: [string, unknown]): boolean => {
        return holds(
          (environment as unknown as Record<string, unknown>)[column],
          wanted,
        );
      },
    );
  });
}

/*
 * The database's order: by each column asked, in turn - a name as the
 * browser compares it, a time with the empty ones last, as Postgres sorts
 * ascending.
 */
function sorted(
  environments: Array<Environment>,
  sort: Record<string, unknown>,
): Array<Environment> {
  return [...environments].sort((a: Environment, b: Environment): number => {
    for (const [column, order] of Object.entries(sort)) {
      const direction: number = order === SortOrder.Descending ? -1 : 1;
      const left: unknown = (a as unknown as Record<string, unknown>)[column];
      const right: unknown = (b as unknown as Record<string, unknown>)[column];

      if (column === "lastSeenAt") {
        if (left === right) {
          continue;
        }
        if (left === null) {
          return 1;
        }
        if (right === null) {
          return -1;
        }
        const byTime: number =
          ((left as Date).getTime() - (right as Date).getTime()) * direction;
        if (byTime !== 0) {
          return byTime;
        }
        continue;
      }

      const byText: number =
        String(left ?? "").localeCompare(String(right ?? "")) * direction;

      if (byText !== 0) {
        return byText;
      }
    }

    return 0;
  });
}

beforeEach(() => {
  fleet = [];
  sent = [];

  jest.spyOn(ModelAPI, "getList").mockImplementation(((options: {
    modelType: { new (): BaseModel };
    query: Record<string, unknown>;
    sort: Record<string, unknown>;
    skip: number;
    limit: number;
  }): Promise<ListResult<BaseModel>> => {
    expect(new options.modelType().tableName).toBe("CloudResource");
    sent.push({
      kind: "list",
      query: options.query,
      sort: options.sort,
      limit: options.limit,
    });

    const found: Array<Environment> = sorted(
      matching(options.query),
      options.sort,
    );

    return Promise.resolve({
      data: found
        .slice(options.skip, options.skip + options.limit)
        .map((environment: Environment): BaseModel => {
          return Object.assign(new CloudResource(), environment);
        }),
      count: found.length,
      skip: options.skip,
      limit: options.limit,
    });
  }) as never);

  jest.spyOn(ModelAPI, "countByGroup").mockImplementation(((options: {
    modelType: { new (): BaseModel };
    query: Record<string, unknown>;
    groupBy: Array<string>;
  }): Promise<CountByGroupResult> => {
    expect(new options.modelType().tableName).toBe("CloudResource");
    sent.push({
      kind: "countByGroup",
      query: options.query,
      groupBy: options.groupBy,
    });

    const groups: Map<string, CountByGroupRow> = new Map<
      string,
      CountByGroupRow
    >();

    for (const environment of matching(options.query)) {
      const values: Record<string, CountByGroupValue> = {};

      for (const column of options.groupBy) {
        values[column] = ((environment as unknown as Record<string, unknown>)[
          column
        ] ?? null) as CountByGroupValue;
      }

      const key: string = JSON.stringify(values);
      const group: CountByGroupRow = groups.get(key) || { values, count: 0 };
      group.count = group.count + 1;
      groups.set(key, group);
    }

    return Promise.resolve({
      groups: Array.from(groups.values()),
      hasMore: false,
    });
  }) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
});

/*
 * A fleet drawn from a seeded stream: per platform as stored, how many
 * environments, on which cloud; each connected, gone quiet (heard from,
 * then not) or waiting for its first data - some of those stored as
 * "disconnected" with nothing seen, as rows that were set up and never
 * reported are. Archived environments and cloud resources of other kinds
 * beside them.
 */
function buildFleet(
  platforms: Array<{
    stored: string | null;
    provider: string | null;
    count: number;
  }>,
  seed: number,
): void {
  const random: SeededRandom = seededRandom(seed);
  let number: number = 0;

  for (const platform of platforms) {
    for (let index: number = 0; index < platform.count; index++) {
      number = number + 1;
      const draw: number = random(10);
      const isConnected: boolean = draw < 7;
      const isQuiet: boolean = draw === 7 || draw === 8;

      fleet.push({
        _id: idOf(number),
        // Names that do not sort the way they were made.
        name: `env-${String(random(1000000)).padStart(6, "0")}-${number}`,
        cloudResourceKind: CloudResourceKind.Environment,
        cloudPlatform: platform.stored,
        cloudProvider: platform.provider,
        otelCollectorStatus: isConnected
          ? "connected"
          : isQuiet || random(2) === 0
            ? "disconnected"
            : null,
        lastSeenAt:
          isConnected || isQuiet
            ? new Date(NOW - (1 + random(500)) * HOUR_MS)
            : null,
        isArchived: false,
      });
    }
  }

  // Neither archived environments nor other kinds of resource are counted.
  for (let index: number = 0; index < 50; index++) {
    number = number + 1;
    fleet.push({
      _id: idOf(number),
      name: `archived-${number}`,
      cloudResourceKind: CloudResourceKind.Environment,
      cloudPlatform: "aws_ecs",
      cloudProvider: "aws",
      otelCollectorStatus: "connected",
      lastSeenAt: new Date(NOW),
      isArchived: true,
    });
    number = number + 1;
    fleet.push({
      _id: idOf(number),
      name: `bucket-${number}`,
      cloudResourceKind: CloudResourceKind.Resource,
      cloudPlatform: "aws_ecs",
      cloudProvider: "aws",
      otelCollectorStatus: null,
      lastSeenAt: null,
      isArchived: false,
    });
  }
}

// What the browser worked out from every environment, as the card read them.
function fromEveryEnvironment(): Array<AppPlatformGroup> {
  return groupEnvironmentsByPlatform(
    sorted(
      matching({
        isArchived: false,
        cloudResourceKind: CloudResourceKind.Environment,
      }),
      { name: SortOrder.Ascending },
    ).map((environment: Environment): AppPlatformEnvironmentRow => {
      return toAppPlatformEnvironmentRow(
        Object.assign(new CloudResource(), environment),
      );
    }),
  );
}

// A group as the card draws it: its header, its counts, the rows it lists.
function asDrawn(group: AppPlatformGroup): Record<string, unknown> {
  return {
    platform: group.platform,
    title: group.title,
    providerLabel: group.providerLabel,
    provider: group.provider,
    total: group.total,
    connected: group.connected,
    quiet: group.quiet,
    tone: getAppPlatformGroupTone(group),
    listed: group.environments
      .slice(0, ENVIRONMENTS_SHOWN_PER_PLATFORM)
      .map((row: AppPlatformEnvironmentRow): string => {
        return row.name;
      }),
  };
}

function lists(): Array<SentList> {
  return sent.filter((request: SentList | SentCount): boolean => {
    return request.kind === "list";
  }) as Array<SentList>;
}

function counts(): Array<SentCount> {
  return sent.filter((request: SentList | SentCount): boolean => {
    return request.kind === "countByGroup";
  }) as Array<SentCount>;
}

const LARGE_FLEET: Array<{
  stored: string | null;
  provider: string | null;
  count: number;
}> = [
  { stored: "aws_ecs", provider: "aws", count: 6000 },
  { stored: "gcp_cloud_run", provider: "gcp", count: 4000 },
  { stored: "azure_container_apps", provider: "azure", count: 2000 },
  // A platform the catalogue does not know, named by its own value.
  { stored: "acme_paas", provider: "aws", count: 300 },
  // None reported yet, stored as nothing and as an empty text.
  { stored: null, provider: null, count: 100 },
  { stored: "", provider: null, count: 30 },
  // The same platform with spaces around it, grouped with the rest.
  { stored: " aws_ecs ", provider: "aws", count: 7 },
];

describe("a fleet larger than one read", () => {
  test("12,437 environments: every platform, its counts and the rows it lists are the ones every environment gives", async () => {
    buildFleet(LARGE_FLEET, 12686);

    const everyOne: Array<AppPlatformGroup> = fromEveryEnvironment();
    expect(
      everyOne.reduce((sum: number, group: AppPlatformGroup): number => {
        return sum + group.total;
      }, 0),
    ).toBe(12437);

    const groups: Array<AppPlatformGroup> = await fetchAppPlatformGroups();

    expect(groups.map(asDrawn)).toEqual(everyOne.map(asDrawn));
    // Each platform lists only the rows the card shows.
    for (const group of groups) {
      expect(group.environments.length).toBeLessThanOrEqual(
        ENVIRONMENTS_SHOWN_PER_PLATFORM,
      );
    }
  });

  test("whatever the seed, a platform's quiet and waiting rows come first, in the card's order", async () => {
    for (const seed of [1, 2, 3, 4, 5]) {
      fleet = [];
      sent = [];
      buildFleet(
        [
          { stored: "aws_ecs", provider: "aws", count: 90 },
          { stored: "gcp_cloud_run", provider: "gcp", count: 20 },
          { stored: "azure_app_service", provider: "azure", count: 3 },
        ],
        seed,
      );

      const groups: Array<AppPlatformGroup> = await fetchAppPlatformGroups();

      expect(groups.map(asDrawn)).toEqual(fromEveryEnvironment().map(asDrawn));
    }
  });

  test("it asks for tens of rows, never a page of 10,000, and never a list of ids", async () => {
    buildFleet(LARGE_FLEET, 12686);

    await fetchAppPlatformGroups();

    // The first read finds more than it holds; then two grouped counts.
    expect(lists()[0]!.limit).toBe(ENVIRONMENTS_READ_AT_ONCE);
    expect(
      counts().map((request: SentCount): Array<string> => {
        return request.groupBy;
      }),
    ).toEqual([
      ["cloudPlatform", "cloudProvider", "otelCollectorStatus"],
      ["cloudPlatform"],
    ]);

    for (const request of lists()) {
      expect(request.limit).toBeLessThanOrEqual(ENVIRONMENTS_READ_AT_ONCE);
      expect(request.limit).toBeLessThan(LIMIT_PER_PROJECT);
      expect(JSON.stringify(request.query)).not.toContain("Includes");
    }

    // Past the first read, each platform's reads list five rows at most.
    const rowsAsked: number = lists()
      .slice(1)
      .reduce((sum: number, request: SentList): number => {
        return sum + request.limit;
      }, 0);
    expect(rowsAsked).toBeLessThanOrEqual(
      ENVIRONMENTS_SHOWN_PER_PLATFORM * LARGE_FLEET.length,
    );
    // At most a read a status for each platform as stored.
    expect(lists().length - 1).toBeLessThanOrEqual(3 * LARGE_FLEET.length);
  });

  test("a platform's rows are read a status at a time, by the status's own rule", async () => {
    buildFleet([{ stored: "aws_ecs", provider: "aws", count: 300 }], 7);
    // Two waiting and one quiet, and the rest connected.
    fleet.forEach((environment: Environment, index: number): void => {
      environment.otelCollectorStatus = index < 3 ? null : "connected";
      environment.lastSeenAt = index < 2 ? null : new Date(NOW - HOUR_MS);
    });
    fleet[2]!.otelCollectorStatus = "disconnected";

    const groups: Array<AppPlatformGroup> = await fetchAppPlatformGroups();

    const tierReads: Array<SentList> = lists().slice(1);
    expect(
      tierReads.map((request: SentList): [unknown, number] => {
        return [request.sort, request.limit];
      }),
    ).toEqual([
      [{ name: SortOrder.Ascending }, 2],
      [{ lastSeenAt: SortOrder.Ascending, name: SortOrder.Ascending }, 1],
      [{ name: SortOrder.Ascending }, 2],
    ]);
    // The waiting, the quiet and the connected, as All Environments' chips read them.
    expect(tierReads[0]!.query["lastSeenAt"]).toBeInstanceOf(IsNull);
    expect(tierReads[0]!.query["otelCollectorStatus"]).toBeInstanceOf(
      NotEqualOrNull,
    );
    expect(tierReads[1]!.query["lastSeenAt"]).toBeInstanceOf(NotNull);
    expect(tierReads[2]!.query["otelCollectorStatus"]).toBe("connected");

    expect(groups).toHaveLength(1);
    expect(groups[0]!.total).toBe(300);
    expect(groups[0]!.connected).toBe(297);
    expect(getAppPlatformGroupTone(groups[0]!)).toBe(
      AppPlatformGroupTone.Partial,
    );
  });

  test("a platform none of whose environments was ever heard from waits; one heard from goes silent", async () => {
    buildFleet([{ stored: "gcp_cloud_run", provider: "gcp", count: 120 }], 9);
    fleet.forEach((environment: Environment): void => {
      environment.otelCollectorStatus = null;
      environment.lastSeenAt = null;
    });

    expect(getAppPlatformGroupTone((await fetchAppPlatformGroups())[0]!)).toBe(
      AppPlatformGroupTone.Waiting,
    );

    fleet[50]!.otelCollectorStatus = "disconnected";
    fleet[50]!.lastSeenAt = new Date(NOW - 3 * HOUR_MS);

    const silent: AppPlatformGroup = (await fetchAppPlatformGroups())[0]!;
    expect(getAppPlatformGroupTone(silent)).toBe(AppPlatformGroupTone.Silent);
    expect(silent.quiet).toBe(1);
  });
});

describe("a fleet one read holds", () => {
  test("forty environments are one read, grouped as before", async () => {
    buildFleet(
      [
        { stored: "aws_ecs", provider: "aws", count: 25 },
        { stored: "gcp_cloud_run", provider: "gcp", count: 15 },
      ],
      40,
    );

    const groups: Array<AppPlatformGroup> = await fetchAppPlatformGroups();

    expect(sent).toHaveLength(1);
    expect(lists()[0]!.limit).toBe(ENVIRONMENTS_READ_AT_ONCE);
    // Every environment is in its group, listed or not.
    expect(
      groups.map((group: AppPlatformGroup): number => {
        return group.environments.length;
      }),
    ).toEqual([25, 15]);
    expect(groups.map(asDrawn)).toEqual(fromEveryEnvironment().map(asDrawn));
  });

  test("exactly as many as one read holds is one read; one more is counted", async () => {
    buildFleet(
      [
        {
          stored: "aws_ecs",
          provider: "aws",
          count: ENVIRONMENTS_READ_AT_ONCE,
        },
      ],
      100,
    );

    await fetchAppPlatformGroups();
    expect(counts()).toHaveLength(0);
    expect(lists()).toHaveLength(1);

    fleet = [];
    sent = [];
    buildFleet(
      [
        {
          stored: "aws_ecs",
          provider: "aws",
          count: ENVIRONMENTS_READ_AT_ONCE + 1,
        },
      ],
      101,
    );

    const groups: Array<AppPlatformGroup> = await fetchAppPlatformGroups();
    expect(counts()).toHaveLength(2);
    expect(groups.map(asDrawn)).toEqual(fromEveryEnvironment().map(asDrawn));
  });
});

describe("the counts and the reads, worked out", () => {
  function grouped(
    rows: Array<[Record<string, CountByGroupValue>, number]>,
  ): CountByGroupResult {
    return {
      groups: rows.map(
        ([values, count]: [
          Record<string, CountByGroupValue>,
          number,
        ]): CountByGroupRow => {
          return { values, count };
        },
      ),
      hasMore: false,
    };
  }

  test("each platform as stored: connected, quiet, the rest waiting, and the cloud most of them name", () => {
    const stored: Array<AppPlatformStoredCounts> = toAppPlatformStoredCounts({
      byStatus: grouped([
        [
          {
            cloudPlatform: "acme_paas",
            cloudProvider: "aws",
            otelCollectorStatus: "connected",
          },
          3,
        ],
        [
          {
            cloudPlatform: "acme_paas",
            cloudProvider: "gcp",
            otelCollectorStatus: "connected",
          },
          5,
        ],
        [
          {
            cloudPlatform: "acme_paas",
            cloudProvider: "gcp",
            otelCollectorStatus: "disconnected",
          },
          4,
        ],
        [
          {
            cloudPlatform: "acme_paas",
            cloudProvider: null,
            otelCollectorStatus: null,
          },
          2,
        ],
        [
          {
            cloudPlatform: null,
            cloudProvider: null,
            otelCollectorStatus: null,
          },
          6,
        ],
      ]),
      quiet: grouped([[{ cloudPlatform: "acme_paas" }, 3]]),
    });

    expect(stored).toEqual([
      {
        storedPlatform: "acme_paas",
        provider: "gcp",
        connected: 8,
        quiet: 3,
        // One stored as disconnected never reported: it waits.
        waiting: 3,
      },
      {
        storedPlatform: null,
        provider: "",
        connected: 0,
        quiet: 0,
        waiting: 6,
      },
    ]);
  });

  test("a platform reads the waiting, then the quiet, then the connected, only as many as it can list", () => {
    const plan: (
      waiting: number,
      quiet: number,
      connected: number,
    ) => Array<[CloudEnvironmentStatus, number]> = (
      waiting: number,
      quiet: number,
      connected: number,
    ): Array<[CloudEnvironmentStatus, number]> => {
      return planAppPlatformRowReads({
        storedPlatform: "aws_ecs",
        provider: "aws",
        waiting,
        quiet,
        connected,
      }).map((read: AppPlatformRowsRead): [CloudEnvironmentStatus, number] => {
        return [read.status, read.limit];
      });
    };

    expect(plan(2, 1, 900)).toEqual([
      [CloudEnvironmentStatus.Waiting, 2],
      [CloudEnvironmentStatus.Disconnected, 1],
      [CloudEnvironmentStatus.Connected, 2],
    ]);
    expect(plan(7, 3, 900)).toEqual([[CloudEnvironmentStatus.Waiting, 5]]);
    expect(plan(0, 40, 2)).toEqual([[CloudEnvironmentStatus.Disconnected, 5]]);
    expect(plan(0, 0, 3)).toEqual([[CloudEnvironmentStatus.Connected, 3]]);
    expect(plan(0, 0, 0)).toEqual([]);
  });

  test("a platform stored more than one way is one group, its rows in the card's order", () => {
    const row: (
      name: string,
      isConnected: boolean,
      lastSeenHoursAgo: number | null,
    ) => AppPlatformEnvironmentRow = (
      name: string,
      isConnected: boolean,
      lastSeenHoursAgo: number | null,
    ): AppPlatformEnvironmentRow => {
      return {
        id: name,
        name,
        cloudPlatform: "",
        cloudProvider: "",
        isConnected,
        lastSeenAt:
          lastSeenHoursAgo === null
            ? null
            : new Date(NOW - lastSeenHoursAgo * HOUR_MS),
      };
    };

    const groups: Array<AppPlatformGroup> = toAppPlatformGroups([
      {
        counts: {
          storedPlatform: null,
          provider: "",
          connected: 4,
          quiet: 1,
          waiting: 0,
        },
        rows: [row("quiet-2h", false, 2), row("a-live", true, 0)],
      },
      {
        counts: {
          storedPlatform: "",
          provider: "",
          connected: 3,
          quiet: 1,
          waiting: 1,
        },
        rows: [
          row("never", false, null),
          row("quiet-9h", false, 9),
          row("b-live", true, 0),
          row("c-live", true, 0),
          row("d-live", true, 0),
        ],
      },
      {
        counts: {
          storedPlatform: " aws_ecs ",
          provider: "aws",
          connected: 1,
          quiet: 0,
          waiting: 0,
        },
        rows: [row("ecs-live", true, 0)],
      },
    ]);

    expect(
      groups.map((group: AppPlatformGroup): Array<unknown> => {
        return [
          group.platform,
          group.title,
          group.total,
          group.connected,
          group.quiet,
          group.environments.map((environment: AppPlatformEnvironmentRow) => {
            return environment.name;
          }),
        ];
      }),
    ).toEqual([
      ["aws_ecs", "AWS ECS / Fargate", 1, 1, 0, ["ecs-live"]],
      ["", "", 10, 7, 2, ["never", "quiet-9h", "quiet-2h", "a-live", "b-live"]],
    ]);
  });
});

describe("what the browser works out for a group", () => {
  test("its counts come with it, whether its rows are all there or not", () => {
    const now: Date = new Date(NOW);
    const groups: Array<AppPlatformGroup> = groupEnvironmentsByPlatform([
      {
        id: "1",
        name: "live",
        cloudPlatform: "aws_ecs",
        cloudProvider: "aws",
        isConnected: true,
        lastSeenAt: now,
      },
      {
        id: "2",
        name: "quiet",
        cloudPlatform: "aws_ecs",
        cloudProvider: "aws",
        isConnected: false,
        lastSeenAt: now,
      },
      {
        id: "3",
        name: "never",
        cloudPlatform: "aws_ecs",
        cloudProvider: "aws",
        isConnected: false,
        lastSeenAt: null,
      },
    ]);

    expect(groups[0]).toMatchObject({ total: 3, connected: 1, quiet: 1 });
    // The rule All Environments' Status column follows, row by row.
    expect(
      groups[0]!.environments.map(
        (environment: AppPlatformEnvironmentRow): CloudEnvironmentStatus => {
          return getCloudEnvironmentStatus({
            otelCollectorStatus: environment.isConnected
              ? "connected"
              : "disconnected",
            lastSeenAt: environment.lastSeenAt,
          });
        },
      ),
    ).toEqual([
      CloudEnvironmentStatus.Waiting,
      CloudEnvironmentStatus.Disconnected,
      CloudEnvironmentStatus.Connected,
    ]);
  });
});
