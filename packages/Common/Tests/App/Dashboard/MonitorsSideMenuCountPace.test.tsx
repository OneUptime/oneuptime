import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup } from "@testing-library/react";
import type { SpyInstance } from "jest-mock";
import React from "react";
import { MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS } from "../../../../App/FeatureSet/Dashboard/src/Components/Monitor/MonitorStatusSummaryTiles";
import MonitorsSideMenu, {
  MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Monitor/SideMenu";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import Project from "../../../Models/DatabaseModels/Project";
import Query from "../../../Types/BaseDatabase/Query";
import IconProp from "../../../Types/Icon/IconProp";
import ObjectID from "../../../Types/ObjectID";
import ModelEventType from "../../../Types/Realtime/ModelEventType";
import Route from "../../../Types/API/Route";
import { LIVE_ROWS_MIN_INTERVAL_IN_MS } from "../../../UI/Components/ModelTable/LiveRows";
import SideMenu from "../../../UI/Components/SideMenu/SideMenu";
import { refreshSideMenuCounts } from "../../../UI/Components/SideMenu/SideMenuCountRefresh";
import { setOpenLiveConnection } from "../../../UI/Utils/LiveConnection";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ProjectUtil from "../../../UI/Utils/Project";
import type Realtime from "../../../UI/Utils/Realtime";
import NotOperationalMonitorQuery from "../../../Utils/Monitor/NotOperationalMonitorQuery";
import {
  DESKTOP_WIDTH,
  PROJECT_ID,
  entryTitle,
  goTo,
  renderMenu,
  sectionRoot,
  setViewportWidth,
} from "./SideMenuHarness";

/*
 * THE MONITORS MENU'S FOUR COUNTS, AT A PACE OF THEIR OWN (#12671).
 *
 * Disabled, Not Operational, Probes Disconnected and No Probe Enabled each
 * count the monitors their list shows, and count again when monitors change.
 * In an outage monitors change every few seconds, and the four counted again
 * at the live rows' pace, every 5 s: 48 counts a minute on every open
 * Monitors page. They count at the status strip's pace now, every 30 s at
 * most, and at once for a change made from a list. Held here:
 *
 *   - each count still asks what the list it opens shows - the partial
 *     indexes' questions, and Not Operational's (#6400, #8096) - and draws
 *     the monitors' numbers;
 *   - a storm of monitor changes counts each at most once every 30 s, and
 *     the last change is counted;
 *   - a change made from a list counts all four at once;
 *   - the pace is the menu's to ask for: a count that asks none keeps the
 *     live rows' pace.
 *
 * ModelAPI answers each count from the monitors below, as Postgres would;
 * the app's live connection is faked where the counts ask for it.
 */

const NOW: Date = new Date("2026-12-04T10:00:00.000Z");
const SECOND: number = 1000;

const OPERATIONAL_STATUS_ID: string = "12671000-0000-4000-8000-000000000001";
const DEGRADED_STATUS_ID: string = "12671000-0000-4000-8000-000000000002";

const OPERATIONAL_STATUS_IDS: ReadonlyArray<string> = [OPERATIONAL_STATUS_ID];

interface FixtureMonitor {
  isArchived: boolean;
  disableActiveMonitoring: boolean;
  isAllProbesDisconnectedFromThisMonitor: boolean;
  isNoProbeEnabledOnThisMonitor: boolean;
  currentMonitorStatusId: string;
}

function monitorOf(fields: Partial<FixtureMonitor>): FixtureMonitor {
  return {
    isArchived: false,
    disableActiveMonitoring: false,
    isAllProbesDisconnectedFromThisMonitor: false,
    isNoProbeEnabledOnThisMonitor: false,
    currentMonitorStatusId: OPERATIONAL_STATUS_ID,
    ...fields,
  };
}

// The monitors on the server, as the counts find them.
let monitors: Array<FixtureMonitor> = [];

/*
 * Whether a monitor matches a count's question as Postgres answers it: each
 * column equal, and a condition on its status a join to that status.
 */
function matches(monitor: FixtureMonitor, query: Query<Monitor>): boolean {
  for (const [key, expected] of Object.entries(
    query as Record<string, unknown>,
  )) {
    if (key === "projectId") {
      if (String(expected) !== PROJECT_ID) {
        return false;
      }

      continue;
    }

    if (key === "currentMonitorStatus") {
      const status: Record<string, unknown> = expected as Record<
        string,
        unknown
      >;
      const isOperational: boolean = OPERATIONAL_STATUS_IDS.includes(
        monitor.currentMonitorStatusId,
      );

      if (
        status["isOperationalState"] !== isOperational ||
        String(status["projectId"]) !== PROJECT_ID
      ) {
        return false;
      }

      continue;
    }

    if ((monitor as unknown as Record<string, unknown>)[key] !== expected) {
      return false;
    }
  }

  return true;
}

// The badges' questions, as the lists they open ask them.
const DISABLED: Query<Monitor> = {
  projectId: PROJECT_ID,
  isArchived: false,
  disableActiveMonitoring: true,
} as Query<Monitor>;
const NOT_OPERATIONAL: Query<Monitor> = {
  projectId: PROJECT_ID,
  ...NotOperationalMonitorQuery.getQuery(PROJECT_ID),
} as Query<Monitor>;
const PROBES_DISCONNECTED: Query<Monitor> = {
  projectId: PROJECT_ID,
  isArchived: false,
  isAllProbesDisconnectedFromThisMonitor: true,
} as Query<Monitor>;
const NO_PROBE_ENABLED: Query<Monitor> = {
  projectId: PROJECT_ID,
  isArchived: false,
  isNoProbeEnabledOnThisMonitor: true,
} as Query<Monitor>;

type BadgeName =
  | "Disabled"
  | "Not Operational"
  | "Probes Disconnected"
  | "No Probe Enabled";

const BADGES: ReadonlyArray<{
  name: BadgeName;
  section: string;
  query: Query<Monitor>;
}> = [
  { name: "Disabled", section: "Monitors", query: DISABLED },
  {
    name: "Not Operational",
    section: "Attention Required",
    query: NOT_OPERATIONAL,
  },
  {
    name: "Probes Disconnected",
    section: "Attention Required",
    query: PROBES_DISCONNECTED,
  },
  {
    name: "No Probe Enabled",
    section: "Attention Required",
    query: NO_PROBE_ENABLED,
  },
];

// Which badge a count's question is: by the condition only it asks.
function badgeAsked(query: Query<Monitor>): BadgeName | "other" {
  const asked: Record<string, unknown> = query as Record<string, unknown>;

  if ("currentMonitorStatus" in asked) {
    return "Not Operational";
  }

  if (asked["disableActiveMonitoring"] === true) {
    return "Disabled";
  }

  if (asked["isAllProbesDisconnectedFromThisMonitor"] === true) {
    return "Probes Disconnected";
  }

  if (asked["isNoProbeEnabledOnThisMonitor"] === true) {
    return "No Probe Enabled";
  }

  return "other";
}

function expectedCount(query: Query<Monitor>): number {
  return monitors.filter((monitor: FixtureMonitor): boolean => {
    return matches(monitor, query);
  }).length;
}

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

const announceMonitorChange: () => void = (): void => {
  act((): void => {
    for (const subscription of subscriptions) {
      if (
        !subscription.isStopped &&
        subscription.modelName === "Monitor" &&
        subscription.eventType === ModelEventType.Update &&
        subscription.tenantId === PROJECT_ID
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

function badgeText(section: string, name: BadgeName): string {
  const anchor: HTMLAnchorElement | undefined = Array.from(
    sectionRoot(section).querySelectorAll("a"),
  ).find((candidate: HTMLAnchorElement): boolean => {
    return entryTitle(candidate) === name;
  });

  if (!anchor) {
    throw new Error(`No entry "${name}" in section "${section}".`);
  }

  return (anchor.querySelector("[data-ou-pill]")?.textContent || "").trim();
}

function project(): Project {
  const value: Project = new Project();
  value._id = PROJECT_ID;
  return value;
}

// When each badge was counted, from the start of the test, in order.
let countTimes: Map<string, Array<number>> = new Map();
let count: SpyInstance;

beforeEach(() => {
  jest.useFakeTimers({ now: NOW });
  subscriptions.length = 0;
  setOpenLiveConnection(fakeConnection as unknown as typeof Realtime);
  setViewportWidth(DESKTOP_WIDTH);
  goTo(`/dashboard/${PROJECT_ID}/monitors`);

  monitors = [
    monitorOf({}),
    monitorOf({}),
    monitorOf({ currentMonitorStatusId: DEGRADED_STATUS_ID }),
    monitorOf({
      currentMonitorStatusId: DEGRADED_STATUS_ID,
      disableActiveMonitoring: true,
    }),
    monitorOf({ isAllProbesDisconnectedFromThisMonitor: true }),
    monitorOf({ isNoProbeEnabledOnThisMonitor: true }),
    monitorOf({ isArchived: true, disableActiveMonitoring: true }),
  ];
  countTimes = new Map();

  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));

  count = jest.spyOn(ModelAPI, "count").mockImplementation((async (data: {
    modelType: unknown;
    query: Query<Monitor>;
  }): Promise<number> => {
    const name: string =
      data.modelType === Monitor ? badgeAsked(data.query) : "other";
    const times: Array<number> = countTimes.get(name) || [];

    times.push(Date.now() - NOW.getTime());
    countTimes.set(name, times);

    return data.modelType === Monitor ? expectedCount(data.query) : 0;
  }) as never) as unknown as SpyInstance;

  // The menu's other reads (the workspaces it may link to): none connected.
  jest.spyOn(ModelAPI, "getList").mockResolvedValue({
    data: [],
    count: 0,
    skip: 0,
    limit: 0,
  } as never);
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
  setOpenLiveConnection(null as unknown as typeof Realtime);
});

describe("the Monitors menu's counts", () => {
  test("are paced as the status strip over the list is: once every 30 seconds at most", () => {
    expect(MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS).toBe(30 * SECOND);
    expect(MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS).toBe(
      MONITOR_STATUS_SUMMARY_MIN_INTERVAL_IN_MS,
    );
    expect(MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS).toBeGreaterThan(
      LIVE_ROWS_MIN_INTERVAL_IN_MS,
    );
  });

  test("each asks what the list it opens shows, and draws the monitors' number", async () => {
    await renderMenu(<MonitorsSideMenu project={project()} />);
    await settle();

    expect(
      count.mock.calls
        .map((call: Array<unknown>): unknown => {
          return (call[0] as { query: unknown }).query;
        })
        .sort((a: unknown, b: unknown): number => {
          return JSON.stringify(a).localeCompare(JSON.stringify(b));
        }),
    ).toEqual(
      BADGES.map((badge: { query: Query<Monitor> }): unknown => {
        return badge.query;
      }).sort((a: unknown, b: unknown): number => {
        return JSON.stringify(a).localeCompare(JSON.stringify(b));
      }),
    );

    // Archived monitors are in none; monitoring off is Disabled's, not Not Operational's.
    expect(badgeText("Monitors", "Disabled")).toBe("1");
    expect(badgeText("Attention Required", "Not Operational")).toBe("1");
    expect(badgeText("Attention Required", "Probes Disconnected")).toBe("1");
    expect(badgeText("Attention Required", "No Probe Enabled")).toBe("1");
  });

  test("a storm of monitor changes - one a second for five minutes - counts each at most once every 30 seconds, and the last change is counted", async () => {
    await renderMenu(<MonitorsSideMenu project={project()} />);
    await settle();

    for (let tick: number = 0; tick < 300; tick++) {
      const monitor: FixtureMonitor = monitors[tick % 6]!;

      monitor.currentMonitorStatusId =
        tick % 2 === 0 ? DEGRADED_STATUS_ID : OPERATIONAL_STATUS_ID;
      monitor.isAllProbesDisconnectedFromThisMonitor = tick % 3 === 0;
      announceMonitorChange();
      await advance(SECOND);
    }

    // The storm is over; its last change is counted within the pace.
    monitors.push(
      monitorOf({ currentMonitorStatusId: DEGRADED_STATUS_ID }),
      monitorOf({ isNoProbeEnabledOnThisMonitor: true }),
    );
    announceMonitorChange();
    await advance(MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS);

    for (const badge of BADGES) {
      const times: Array<number> = countTimes.get(badge.name) || [];
      // The count as the menu is drawn, then the live recounts.
      const live: Array<number> = times.slice(1);

      expect(live.length).toBeGreaterThan(2);
      // Five and a half minutes: the first change at once, then one every 30 s at most.
      expect(live.length).toBeLessThanOrEqual(1 + 330 / 30);

      for (let index: number = 1; index < live.length; index++) {
        expect({
          badge: badge.name,
          apart: live[index]! - live[index - 1]! >= 30 * SECOND,
        }).toEqual({ badge: badge.name, apart: true });
      }

      // A count of none draws no badge.
      expect(badgeText(badge.section, badge.name)).toBe(
        expectedCount(badge.query) === 0
          ? ""
          : String(expectedCount(badge.query)),
      );
    }

    // Three hundred changes: at the live rows' pace each badge counted about 60 times.
    expect(count.mock.calls.length).toBeLessThanOrEqual(4 * (1 + 1 + 330 / 30));
    expect(countTimes.get("other")).toBeUndefined();
  });

  test("a change made from a list - a bulk run, a Delete, the list's Refresh - counts all four at once, however recent their last count", async () => {
    await renderMenu(<MonitorsSideMenu project={project()} />);
    await settle();

    // A monitor changes: counted at once, and the next not for 30 s.
    announceMonitorChange();
    await settle();
    expect(count.mock.calls.length).toBe(8);

    // The reader turns monitoring off for two monitors from the list's bulk actions.
    monitors[0]!.disableActiveMonitoring = true;
    monitors[2]!.disableActiveMonitoring = true;
    announceMonitorChange();
    act((): void => {
      refreshSideMenuCounts();
    });
    await settle();

    expect(count.mock.calls.length).toBe(12);
    expect(badgeText("Monitors", "Disabled")).toBe("3");
    expect(badgeText("Attention Required", "Not Operational")).toBe("");
  });
});

describe("a side menu's count", () => {
  test("keeps the live rows' pace unless its menu asks for another", async () => {
    // Two counts of monitors: one paced as the Monitors menu's, one not.
    await renderMenu(
      <SideMenu
        sections={[
          {
            title: "Counts",
            items: [
              {
                link: { title: "Paced", to: new Route("/paced") },
                icon: IconProp.Pause,
                modelType: Monitor,
                countMinIntervalInMs: MONITORS_MENU_COUNT_MIN_INTERVAL_IN_MS,
                countQuery: DISABLED,
              },
              {
                link: { title: "Unpaced", to: new Route("/unpaced") },
                icon: IconProp.NoSignal,
                modelType: Monitor,
                countQuery: PROBES_DISCONNECTED,
              },
            ],
          },
        ]}
      />,
    );
    await settle();

    // One minute of monitors changing, one a second.
    for (let tick: number = 0; tick < 60; tick++) {
      announceMonitorChange();
      await advance(SECOND);
    }

    // As drawn, then at once, then every 30 s or every 5 s at most.
    expect(countTimes.get("Disabled")!.length).toBeLessThanOrEqual(1 + 1 + 2);
    expect(countTimes.get("Probes Disconnected")!.length).toBeGreaterThan(10);
    expect(countTimes.get("Probes Disconnected")!.length).toBeLessThanOrEqual(
      1 + 1 + 60 / 5,
    );
  });
});
