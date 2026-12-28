import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, render, screen } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import MonitorStatusSummaryCards from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryCards";
import {
  countMonitorStatusSummaryTiles,
  getMonitorStatusSummaryQuery,
  getMonitorStatusSummaryTileQuery,
  getUnknownMonitorStatusIds,
  MONITOR_STATUS_SUMMARY_GROUP_BY,
  MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
  MONITOR_STATUS_SUMMARY_TILES,
  MonitorStatusSummaryCounts,
  MonitorStatusSummaryTile,
  MonitorStatusSummaryTileKey,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryTiles";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import Query from "../../../Types/BaseDatabase/Query";
import {
  CountByGroupResult,
  CountByGroupRow,
} from "../../../Types/Database/CountByGroup";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import { refreshSideMenuCounts } from "../../../UI/Components/SideMenu/SideMenuCountRefresh";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import type Realtime from "../../../UI/Utils/Realtime";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

/*
 * THE MONITORS LIST'S STATUS STRIP, IN ONE READ AND AT ITS OWN PACE (#12436).
 *
 * The strip over the Monitors list - Operational, Degraded, Offline, Paused -
 * asked a count for each tile and the project's statuses beside them: five
 * requests, and four scans of the monitors with the same filters. It asked
 * them again on every read of the table below it: every 5 s while monitors
 * changed, and on every page, sort and search, none of which changes its
 * numbers.
 *
 * Now it asks one grouped count - the monitors by status, and by whether
 * monitoring is off - with the project's statuses from ModelListCache, and
 * reads again as monitors change: at once after a quiet spell, then at
 * most every 30 s, never while the tab is hidden. A change made from the
 * list, which asks the counts beside it to count again, reads it at once.
 * Held here:
 *
 *   - every tile's number is the number its own count gave, on a project
 *     of many monitors in every state (and some that no tile counts);
 *   - the strip's reads: what it asks, how often, what reads it at once,
 *     and what it does for a status made since the statuses were read.
 *
 * Whether the Monitors list's own reads still read the strip is held where
 * the list is drawn (MonitorListLiveReadRequests).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-000000000a01",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12436000-0000-4000-8000-000000000a02",
);
const TEMPLATE_ID: string = "12436000-0000-4000-8000-000000000a03";

const NOW: Date = new Date("2026-12-03T10:00:00.000Z");
const SECOND: number = 1000;

interface FixtureStatus {
  _id: string;
  projectId: ObjectID;
  isOperationalState: boolean;
  isOfflineState: boolean;
}

interface FixtureMonitor {
  _id: string;
  projectId: ObjectID;
  isArchived: boolean;
  disableActiveMonitoring: boolean;
  currentMonitorStatusId: string;
  monitorTemplateId: string | null;
}

function statusOf(
  id: number,
  projectId: ObjectID,
  flags: { isOperationalState: boolean; isOfflineState: boolean },
): FixtureStatus {
  return {
    _id: `12436000-0000-4000-8000-0000000b${String(id).padStart(4, "0")}`,
    projectId: projectId,
    ...flags,
  };
}

// The project's statuses: the three of every project, and two of its own.
const OPERATIONAL: FixtureStatus = statusOf(1, PROJECT_ID, {
  isOperationalState: true,
  isOfflineState: false,
});
const DEGRADED: FixtureStatus = statusOf(2, PROJECT_ID, {
  isOperationalState: false,
  isOfflineState: false,
});
const OFFLINE: FixtureStatus = statusOf(3, PROJECT_ID, {
  isOperationalState: false,
  isOfflineState: true,
});
// A status that says both: Offline, as every tile reads it.
const BOTH: FixtureStatus = statusOf(4, PROJECT_ID, {
  isOperationalState: true,
  isOfflineState: true,
});
const MAINTENANCE: FixtureStatus = statusOf(5, PROJECT_ID, {
  isOperationalState: false,
  isOfflineState: false,
});
// Another project's: a monitor of this project in it is in no tile.
const ELSEWHERE: FixtureStatus = statusOf(6, OTHER_PROJECT_ID, {
  isOperationalState: true,
  isOfflineState: false,
});
// A status of no record, as a monitor's could only name by mistake.
const GONE_STATUS_ID: string = "12436000-0000-4000-8000-0000000b9999";

const PROJECT_STATUSES: Array<FixtureStatus> = [
  OPERATIONAL,
  DEGRADED,
  OFFLINE,
  BOTH,
  MAINTENANCE,
];
const EVERY_STATUS: Array<FixtureStatus> = [...PROJECT_STATUSES, ELSEWHERE];

const sameValue: (actual: unknown, expected: unknown) => boolean = (
  actual: unknown,
  expected: unknown,
): boolean => {
  if (expected instanceof ObjectID || actual instanceof ObjectID) {
    return String(actual) === String(expected);
  }

  return actual === expected;
};

/*
 * Whether a monitor matches a query as Postgres answers it: each column
 * equal, and a condition on its status a join to the status that holds it.
 */
function matches(monitor: FixtureMonitor, query: Query<Monitor>): boolean {
  for (const [key, expected] of Object.entries(
    query as Record<string, unknown>,
  )) {
    if (key === "currentMonitorStatus") {
      const status: FixtureStatus | undefined = EVERY_STATUS.find(
        (candidate: FixtureStatus): boolean => {
          return candidate._id === monitor.currentMonitorStatusId;
        },
      );

      if (!status) {
        return false;
      }

      for (const [field, value] of Object.entries(
        expected as Record<string, unknown>,
      )) {
        if (
          !sameValue(
            (status as unknown as Record<string, unknown>)[field],
            value,
          )
        ) {
          return false;
        }
      }

      continue;
    }

    if (
      !sameValue((monitor as unknown as Record<string, unknown>)[key], expected)
    ) {
      return false;
    }
  }

  return true;
}

// Each tile's number as its own count answered it, before #12436.
function countEachTileAlone(
  monitors: Array<FixtureMonitor>,
  baseQuery: Query<Monitor>,
): MonitorStatusSummaryCounts {
  const counts: Partial<MonitorStatusSummaryCounts> = {};

  for (const tile of MONITOR_STATUS_SUMMARY_TILES) {
    const query: Query<Monitor> = getMonitorStatusSummaryTileQuery({
      tile: tile,
      baseQuery: baseQuery,
      projectId: PROJECT_ID,
    });

    counts[tile.key] = monitors.filter((monitor: FixtureMonitor): boolean => {
      return matches(monitor, query);
    }).length;
  }

  return counts as MonitorStatusSummaryCounts;
}

// The grouped count, as Postgres answers it: GROUP BY the two columns.
function countByGroupOf(
  monitors: Array<FixtureMonitor>,
  query: Query<Monitor>,
): CountByGroupResult {
  const groups: Map<string, CountByGroupRow> = new Map();

  for (const monitor of monitors) {
    if (!matches(monitor, query)) {
      continue;
    }

    const key: string = `${monitor.currentMonitorStatusId}|${monitor.disableActiveMonitoring}`;
    const group: CountByGroupRow = groups.get(key) || {
      values: {
        currentMonitorStatusId: monitor.currentMonitorStatusId,
        disableActiveMonitoring: monitor.disableActiveMonitoring,
      },
      count: 0,
    };

    group.count += 1;
    groups.set(key, group);
  }

  return {
    groups: Array.from(groups.values()).sort(
      (a: CountByGroupRow, b: CountByGroupRow): number => {
        return b.count - a.count;
      },
    ),
    hasMore: false,
  };
}

function asModels(statuses: Array<FixtureStatus>): Array<MonitorStatus> {
  return statuses.map((status: FixtureStatus): MonitorStatus => {
    return Object.assign(new MonitorStatus(), {
      _id: status._id,
      isOperationalState: status.isOperationalState,
      isOfflineState: status.isOfflineState,
    });
  });
}

// The strip's numbers, from one grouped count and the project's statuses.
function countInOneRead(
  monitors: Array<FixtureMonitor>,
  baseQuery: Query<Monitor>,
): MonitorStatusSummaryCounts {
  return countMonitorStatusSummaryTiles({
    groups: countByGroupOf(
      monitors,
      getMonitorStatusSummaryQuery({
        baseQuery: baseQuery,
        projectId: PROJECT_ID,
      }),
    ).groups,
    statuses: asModels(PROJECT_STATUSES),
  });
}

function monitorOf(
  index: number,
  fields: Partial<FixtureMonitor>,
): FixtureMonitor {
  return {
    _id: `12436000-0000-4000-8000-0000000c${String(index).padStart(4, "0")}`,
    projectId: PROJECT_ID,
    isArchived: false,
    disableActiveMonitoring: false,
    currentMonitorStatusId: OPERATIONAL._id,
    monitorTemplateId: null,
    ...fields,
  };
}

/*
 * A project of many monitors, drawn from a seed: in every status, paused
 * or not, archived or not, from a template or not - with monitors of
 * another project among them, and some in a status no tile counts.
 */
function fixtureProject(seed: number, size: number): Array<FixtureMonitor> {
  const random: SeededRandom = seededRandom(seed);
  const statusIds: Array<string> = [
    ...EVERY_STATUS.map((status: FixtureStatus): string => {
      return status._id;
    }),
    GONE_STATUS_ID,
  ];
  const monitors: Array<FixtureMonitor> = [];

  for (let index: number = 0; index < size; index++) {
    monitors.push(
      monitorOf(index, {
        projectId: random(10) === 0 ? OTHER_PROJECT_ID : PROJECT_ID,
        isArchived: random(8) === 0,
        disableActiveMonitoring: random(5) === 0,
        currentMonitorStatusId: statusIds[random(statusIds.length)]!,
        monitorTemplateId: random(3) === 0 ? TEMPLATE_ID : null,
      }),
    );
  }

  return monitors;
}

describe("every tile's number, from one grouped count", () => {
  test("is the number the tile's own count gave, on a project with a monitor of every kind", () => {
    const monitors: Array<FixtureMonitor> = [
      monitorOf(1, { currentMonitorStatusId: OPERATIONAL._id }),
      monitorOf(2, { currentMonitorStatusId: OPERATIONAL._id }),
      monitorOf(3, { currentMonitorStatusId: OPERATIONAL._id }),
      monitorOf(4, { currentMonitorStatusId: DEGRADED._id }),
      monitorOf(5, { currentMonitorStatusId: MAINTENANCE._id }),
      monitorOf(6, { currentMonitorStatusId: OFFLINE._id }),
      monitorOf(7, { currentMonitorStatusId: BOTH._id }),
      // Paused, whatever the status.
      monitorOf(8, {
        currentMonitorStatusId: OFFLINE._id,
        disableActiveMonitoring: true,
      }),
      monitorOf(9, {
        currentMonitorStatusId: OPERATIONAL._id,
        disableActiveMonitoring: true,
      }),
      // In no tile: archived, of another project, in another project's status, in no status.
      monitorOf(10, { isArchived: true }),
      monitorOf(11, { projectId: OTHER_PROJECT_ID }),
      monitorOf(12, { currentMonitorStatusId: ELSEWHERE._id }),
      monitorOf(13, { currentMonitorStatusId: GONE_STATUS_ID }),
    ];

    const expected: MonitorStatusSummaryCounts = {
      [MonitorStatusSummaryTileKey.Operational]: 3,
      [MonitorStatusSummaryTileKey.Degraded]: 2,
      [MonitorStatusSummaryTileKey.Offline]: 2,
      [MonitorStatusSummaryTileKey.Paused]: 2,
    };

    expect(countEachTileAlone(monitors, { isArchived: false })).toEqual(
      expected,
    );
    expect(countInOneRead(monitors, { isArchived: false })).toEqual(expected);
  });

  test.each([
    [1, 2000],
    [12436, 2000],
    [7, 25],
  ])(
    "is the number the tile's own count gave, on a project drawn from seed %d (%d monitors), for the whole list and for a template's",
    (seed: number, size: number) => {
      const monitors: Array<FixtureMonitor> = fixtureProject(seed, size);

      const baseQueries: Array<Query<Monitor>> = [
        { isArchived: false },
        { isArchived: false, monitorTemplateId: new ObjectID(TEMPLATE_ID) },
      ];

      for (const baseQuery of baseQueries) {
        const alone: MonitorStatusSummaryCounts = countEachTileAlone(
          monitors,
          baseQuery,
        );

        expect(countInOneRead(monitors, baseQuery)).toEqual(alone);
      }

      if (size < 2000) {
        return;
      }

      /*
       * The project is one of many kinds: every tile counts some of it, a
       * template's monitors are some of them, and some are in no tile.
       */
      const whole: MonitorStatusSummaryCounts = countEachTileAlone(
        monitors,
        baseQueries[0]!,
      );
      const template: MonitorStatusSummaryCounts = countEachTileAlone(
        monitors,
        baseQueries[1]!,
      );
      const total: (counts: MonitorStatusSummaryCounts) => number = (
        counts: MonitorStatusSummaryCounts,
      ): number => {
        return Object.values(counts).reduce(
          (sum: number, count: number): number => {
            return sum + count;
          },
          0,
        );
      };

      for (const tile of MONITOR_STATUS_SUMMARY_TILES) {
        expect([tile.key, whole[tile.key] > 0]).toEqual([tile.key, true]);
        expect([tile.key, template[tile.key] > 0]).toEqual([tile.key, true]);
      }

      expect(total(template)).toBeLessThan(total(whole));
      expect(total(whole)).toBeLessThan(size);
    },
  );

  test("asks the strip's whole scope, grouped by status and by whether monitoring is off", () => {
    expect(MONITOR_STATUS_SUMMARY_GROUP_BY).toEqual([
      "currentMonitorStatusId",
      "disableActiveMonitoring",
    ]);
    expect(
      getMonitorStatusSummaryQuery({
        baseQuery: { monitorTemplateId: new ObjectID(TEMPLATE_ID) },
        projectId: PROJECT_ID,
      }),
    ).toEqual({
      monitorTemplateId: new ObjectID(TEMPLATE_ID),
      projectId: PROJECT_ID,
      isArchived: false,
    });

    // Each tile's own query is the strip's, narrowed.
    for (const tile of MONITOR_STATUS_SUMMARY_TILES) {
      expect(
        getMonitorStatusSummaryTileQuery({
          tile: tile,
          baseQuery: {},
          projectId: PROJECT_ID,
        }),
      ).toMatchObject(
        getMonitorStatusSummaryQuery({ baseQuery: {}, projectId: PROJECT_ID }),
      );
    }
  });

  test("reads a status id in any case, and counts no group without one", () => {
    expect(
      countMonitorStatusSummaryTiles({
        groups: [
          {
            values: {
              currentMonitorStatusId: OFFLINE._id.toUpperCase(),
              disableActiveMonitoring: false,
            },
            count: 4,
          },
          {
            values: {
              currentMonitorStatusId: null,
              disableActiveMonitoring: false,
            },
            count: 9,
          },
          // A flag that is neither: counted nowhere.
          {
            values: {
              currentMonitorStatusId: OFFLINE._id,
              disableActiveMonitoring: null,
            },
            count: 5,
          },
        ],
        statuses: asModels(PROJECT_STATUSES),
      }),
    ).toEqual({
      [MonitorStatusSummaryTileKey.Operational]: 0,
      [MonitorStatusSummaryTileKey.Degraded]: 0,
      [MonitorStatusSummaryTileKey.Offline]: 4,
      [MonitorStatusSummaryTileKey.Paused]: 0,
    });
  });

  test("names the statuses the groups hold that the statuses read do not", () => {
    expect(
      getUnknownMonitorStatusIds({
        groups: [
          {
            values: {
              currentMonitorStatusId: OPERATIONAL._id,
              disableActiveMonitoring: false,
            },
            count: 1,
          },
          {
            values: {
              currentMonitorStatusId: GONE_STATUS_ID,
              disableActiveMonitoring: false,
            },
            count: 1,
          },
          {
            values: {
              currentMonitorStatusId: GONE_STATUS_ID,
              disableActiveMonitoring: true,
            },
            count: 1,
          },
          {
            values: {
              currentMonitorStatusId: null,
              disableActiveMonitoring: true,
            },
            count: 1,
          },
        ],
        statuses: asModels(PROJECT_STATUSES),
      }),
    ).toEqual([GONE_STATUS_ID]);
  });
});

/*
 * The live connection, faked where the app keeps it (LiveConnection): it
 * delivers a monitor's change to whoever listens for that kind of change
 * of monitors in the project.
 */
interface FakeSubscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  onEvent: () => void;
  isStopped: boolean;
}

const subscriptions: Array<FakeSubscription> = [];

const fakeConnection: {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
    },
    onEvent: () => void,
  ) => () => void;
} = {
  listenToModelEvent: (
    listen: {
      modelType: { name: string };
      eventType: ModelEventType;
      tenantId: ObjectID;
    },
    onEvent: () => void,
  ): (() => void) => {
    const subscription: FakeSubscription = {
      modelName: listen.modelType.name,
      eventType: listen.eventType,
      tenantId: listen.tenantId.toString(),
      onEvent: onEvent,
      isStopped: false,
    };

    subscriptions.push(subscription);

    return (): void => {
      subscription.isStopped = true;
    };
  },
};

const announceMonitorChange: (eventType?: ModelEventType) => void = (
  eventType: ModelEventType = ModelEventType.Update,
): void => {
  act((): void => {
    for (const subscription of subscriptions) {
      if (
        !subscription.isStopped &&
        subscription.modelName === "Monitor" &&
        subscription.eventType === eventType &&
        subscription.tenantId === PROJECT_ID.toString()
      ) {
        subscription.onEvent();
      }
    }
  });
};

const settle: () => Promise<void> = async (): Promise<void> => {
  for (let i: number = 0; i < 6; i++) {
    await act(async (): Promise<void> => {
      await Promise.resolve();
    });
  }
};

const advance: (ms: number) => Promise<void> = async (
  ms: number,
): Promise<void> => {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
};

let isPageHidden: boolean = false;

describe("the strip's reads", () => {
  // The monitors on the server, as the strip's reads find them.
  let monitors: Array<FixtureMonitor> = [];
  // The statuses the server answers with.
  let statusesOnServer: Array<FixtureStatus> = [];
  let countByGroup: SpyInstance;
  let getList: SpyInstance;
  // When each grouped count was asked, from the start of the test.
  let countTimes: Array<number> = [];

  const statusReads: () => number = (): number => {
    return getList.mock.calls.filter((call: Array<unknown>): boolean => {
      return (call[0] as { modelType: unknown }).modelType === MonitorStatus;
    }).length;
  };

  const tile: (key: MonitorStatusSummaryTileKey) => string = (
    key: MonitorStatusSummaryTileKey,
  ): string => {
    return screen.getByTestId(`monitor-status-count-${key}`).textContent || "";
  };

  function strip(refreshToken?: string): React.ReactElement {
    return (
      <MonitorStatusSummaryCards
        projectId={PROJECT_ID}
        baseQuery={{ isArchived: false }}
        facetSelections={{}}
        facetOperators={{}}
        refreshToken={refreshToken}
      />
    );
  }

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW });
    window.localStorage.clear();
    ModelListCache.invalidate();
    subscriptions.length = 0;
    setOpenLiveConnection(fakeConnection as unknown as typeof Realtime);
    isPageHidden = false;

    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: (): DocumentVisibilityState => {
        return isPageHidden ? "hidden" : "visible";
      },
    });

    monitors = [
      monitorOf(1, { currentMonitorStatusId: OPERATIONAL._id }),
      monitorOf(2, { currentMonitorStatusId: OPERATIONAL._id }),
      monitorOf(3, { currentMonitorStatusId: DEGRADED._id }),
      monitorOf(4, { currentMonitorStatusId: OFFLINE._id }),
      monitorOf(5, {
        currentMonitorStatusId: OFFLINE._id,
        disableActiveMonitoring: true,
      }),
    ];
    statusesOnServer = [...PROJECT_STATUSES];
    countTimes = [];

    countByGroup = jest
      .spyOn(ModelAPI, "countByGroup")
      .mockImplementation((async (data: {
        query: Query<Monitor>;
      }): Promise<CountByGroupResult> => {
        countTimes.push(Date.now() - NOW.getTime());
        return countByGroupOf(monitors, data.query);
      }) as never) as unknown as SpyInstance;

    getList = jest.spyOn(ModelAPI, "getList").mockImplementation((async (data: {
      modelType: unknown;
    }): Promise<unknown> => {
      if (data.modelType !== MonitorStatus) {
        throw new Error("The strip reads no other list.");
      }

      return {
        data: asModels(statusesOnServer),
        count: statusesOnServer.length,
        skip: 0,
        limit: 10000,
      };
    }) as never) as unknown as SpyInstance;
  });

  afterEach(() => {
    cleanup();
    jest.useRealTimers();
    jest.restoreAllMocks();
    ModelListCache.invalidate();
    setOpenLiveConnection(null as unknown as typeof Realtime);
  });

  test("draws the four tiles from one grouped count, and the project's statuses from the cache", async () => {
    render(strip());
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(1);
    expect(countByGroup.mock.calls[0]![0]).toEqual({
      modelType: Monitor,
      query: { isArchived: false, projectId: PROJECT_ID },
      groupBy: ["currentMonitorStatusId", "disableActiveMonitoring"],
    });
    expect(statusReads()).toBe(1);
    expect(ModelAPI.getList).toHaveBeenCalledWith(
      expect.objectContaining({
        modelType: MonitorStatus,
        query: { projectId: PROJECT_ID },
      }),
    );

    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe("2");
    expect(tile(MonitorStatusSummaryTileKey.Degraded)).toBe("1");
    expect(tile(MonitorStatusSummaryTileKey.Offline)).toBe("1");
    expect(tile(MonitorStatusSummaryTileKey.Paused)).toBe("1");

    // The same strip drawn again within the minute: the statuses are the cache's.
    cleanup();
    render(strip());
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
    expect(statusReads()).toBe(1);
  });

  test("a monitor that changes reads the strip at once after a quiet spell, and its numbers follow", async () => {
    render(strip());
    await settle();
    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    monitors[0]!.currentMonitorStatusId = OFFLINE._id;
    announceMonitorChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe("1");
    expect(tile(MonitorStatusSummaryTileKey.Offline)).toBe("2");

    // A monitor made, and one deleted, read it too.
    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
    monitors.push(monitorOf(6, { currentMonitorStatusId: DEGRADED._id }));
    announceMonitorChange(ModelEventType.Create);
    await settle();

    expect(tile(MonitorStatusSummaryTileKey.Degraded)).toBe("2");

    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
    monitors.splice(4, 1);
    announceMonitorChange(ModelEventType.Delete);
    await settle();

    expect(tile(MonitorStatusSummaryTileKey.Paused)).toBe("0");
  });

  test("a storm of monitor changes reads it at most once every 30 seconds, and its last change is read", async () => {
    render(strip());
    await settle();

    // Five minutes of monitors changing, one every 1.5 seconds.
    for (let tick: number = 0; tick < 200; tick++) {
      monitors[tick % 4]!.disableActiveMonitoring = tick % 2 === 0;
      announceMonitorChange();
      await advance(1.5 * SECOND);
    }

    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    // The read as it is drawn, then the first change at once, then at most one every 30 s.
    const liveReads: Array<number> = countTimes.slice(1);

    expect(liveReads.length).toBeGreaterThan(2);
    expect(liveReads.length).toBeLessThanOrEqual(1 + (300 + 30) / 30);

    for (let index: number = 1; index < liveReads.length; index++) {
      expect(liveReads[index]! - liveReads[index - 1]!).toBeGreaterThanOrEqual(
        MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
      );
    }

    // Two hundred changes, where each read of the table read it again.
    expect(countByGroup.mock.calls.length).toBeLessThan(15);

    // The numbers are the last change's.
    const last: CountByGroupResult = countByGroupOf(monitors, {
      isArchived: false,
      projectId: PROJECT_ID,
    });
    const expected: MonitorStatusSummaryCounts = countMonitorStatusSummaryTiles(
      { groups: last.groups, statuses: asModels(PROJECT_STATUSES) },
    );

    expect(tile(MonitorStatusSummaryTileKey.Paused)).toBe(
      String(expected[MonitorStatusSummaryTileKey.Paused]),
    );
    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe(
      String(expected[MonitorStatusSummaryTileKey.Operational]),
    );

    // The statuses: from the cache, read again once its minute is up at most.
    expect(statusReads()).toBeLessThanOrEqual(1 + 330 / 60);
  });

  test("reads nothing while the tab is hidden, and once when it is looked at again", async () => {
    render(strip());
    await settle();
    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);

    isPageHidden = true;

    for (let tick: number = 0; tick < 20; tick++) {
      announceMonitorChange();
      await advance(10 * SECOND);
    }

    expect(countByGroup).toHaveBeenCalledTimes(1);

    isPageHidden = false;
    act((): void => {
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);
  });

  test("a change made from the list - a bulk run, a Delete, the list's Refresh - reads it at once, however recent its last read", async () => {
    render(strip());
    await settle();

    // A monitor changes: read at once, and the next not for 30 s.
    announceMonitorChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);

    // The reader turns monitoring off for a monitor, from the list's bulk actions.
    monitors[0]!.disableActiveMonitoring = true;
    announceMonitorChange();
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
    expect(tile(MonitorStatusSummaryTileKey.Paused)).toBe("2");
    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe("1");

    // Gone, it is asked nothing.
    cleanup();
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
  });

  test("the page's own refresh reads it at once", async () => {
    const rendered: ReturnType<typeof render> = render(strip("a"));
    await settle();

    announceMonitorChange();
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(2);

    rendered.rerender(strip("b"));
    await settle();

    expect(countByGroup).toHaveBeenCalledTimes(3);
  });

  test("a status made since the statuses were read reads them again, once, so its monitors are counted", async () => {
    const LATE: FixtureStatus = statusOf(7, PROJECT_ID, {
      isOperationalState: false,
      isOfflineState: true,
    });

    render(strip());
    await settle();

    expect(statusReads()).toBe(1);
    expect(tile(MonitorStatusSummaryTileKey.Offline)).toBe("1");

    // Someone makes a status, and a monitor goes into it.
    statusesOnServer = [...PROJECT_STATUSES, LATE];
    monitors[0]!.currentMonitorStatusId = LATE._id;

    await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
    announceMonitorChange();
    await settle();

    expect(statusReads()).toBe(2);
    expect(tile(MonitorStatusSummaryTileKey.Offline)).toBe("2");
    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe("1");

    // A status no read finds - not the project's - is read again for once.
    monitors[1]!.currentMonitorStatusId = ELSEWHERE._id;

    for (let read: number = 0; read < 3; read++) {
      await advance(MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS);
      announceMonitorChange();
      await settle();
    }

    // Once for it; and the cache's own minute.
    expect(statusReads()).toBeLessThanOrEqual(4);
    expect(tile(MonitorStatusSummaryTileKey.Operational)).toBe("0");
  });

  test("hears only its own project's monitors, and stops when it is gone", async () => {
    const rendered: ReturnType<typeof render> = render(strip());
    await settle();

    const listening: Array<FakeSubscription> = subscriptions.filter(
      (subscription: FakeSubscription): boolean => {
        return !subscription.isStopped;
      },
    );

    expect(
      listening.map((subscription: FakeSubscription): string => {
        return `${subscription.modelName} ${subscription.eventType} ${subscription.tenantId}`;
      }),
    ).toEqual([
      `Monitor ${ModelEventType.Create} ${PROJECT_ID.toString()}`,
      `Monitor ${ModelEventType.Update} ${PROJECT_ID.toString()}`,
      `Monitor ${ModelEventType.Delete} ${PROJECT_ID.toString()}`,
    ]);

    rendered.unmount();

    expect(
      subscriptions.every((subscription: FakeSubscription): boolean => {
        return subscription.isStopped;
      }),
    ).toBe(true);
  });
});

// Kept beside the tiles: what each tile is, by its key.
test("the strip's tiles are the four it always had", () => {
  expect(
    MONITOR_STATUS_SUMMARY_TILES.map((tile: MonitorStatusSummaryTile) => {
      return tile.key;
    }),
  ).toEqual([
    MonitorStatusSummaryTileKey.Operational,
    MonitorStatusSummaryTileKey.Degraded,
    MonitorStatusSummaryTileKey.Offline,
    MonitorStatusSummaryTileKey.Paused,
  ]);
});
