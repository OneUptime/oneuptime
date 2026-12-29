import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import "@testing-library/jest-dom";
import {
  act,
  cleanup,
  render,
  renderHook,
  screen,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";

/*
 * HOME FOLLOWS WHAT IT COUNTS AS IT CHANGES (#8963), ONE PART AT A TIME (#12439).
 *
 * Home's headline, its five numbers and Needs attention are read in one
 * batch (UseHomeOverview), and used to be read again only on Refresh, or
 * when a background tab was looked at again a minute later. A monitor going
 * offline, an incident a probe opened, an alert a teammate resolved left
 * Home where it was. Every kind the batch counts is announced by the server
 * as it changes (enableRealtimeEventsOn), and Home now hears those
 * announcements for the open project and reads again the part each moves:
 *
 *   - for every kind it counts: incidents, alerts, monitors, maintenance
 *     events and SLOs, each kind of change, each its own part, and for who
 *     owns an incident or an alert (#16255);
 *   - at once, then at most once every 30 seconds however many changes of
 *     that kind arrive (one coalesced read a part);
 *   - quietly: what is on screen stays, the refresh button stays still, and
 *     a read that fails keeps it;
 *   - never while the tab is hidden: once when it is looked at again;
 *   - a change heard while the batch is out waits for it, and is read after;
 *   - for the project on show, and never again once Home has gone.
 *
 * Upcoming maintenance follows its events the same way, so an event that
 * starts leaves it as it appears under maintenance in progress.
 *
 * The app's live connection is faked where Home asks for it
 * (LiveConnection); the batch, each part's read and the card's reads are
 * stubbed at their edges. HomeRefreshesOnlyWhatChanged reads the parts
 * through to the server, and counts the requests.
 */

interface Subscription {
  modelName: string;
  eventType: string;
  tenantId: string;
  onEvent: (modelId: unknown) => void;
  isStopped: boolean;
}

interface ListenRequest {
  modelType: { new (): { tableName: string } };
  eventType: string;
  tenantId: { toString: () => string };
}

interface OpenConnection {
  listenToModelEvent: (
    listen: ListenRequest,
    onEvent: (modelId: unknown) => void,
  ) => () => void;
}

const subscriptions: Array<Subscription> = [];
let isConnectionStarted: boolean = true;

jest.mock("../../../UI/Utils/LiveConnection", () => {
  const connection: OpenConnection = {
    listenToModelEvent: (
      listen: ListenRequest,
      onEvent: (modelId: unknown) => void,
    ): (() => void) => {
      const subscription: Subscription = {
        modelName: new listen.modelType().tableName,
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

  return {
    __esModule: true,
    getOpenLiveConnection: (): OpenConnection | null => {
      return isConnectionStarted ? connection : null;
    },
  };
});

const fetchOverviewMock: MockFunction = getJestMockFunction();
/*
 * Each part's read, and each total's, by the name its read had in
 * HomeOverviewData before the server read them in one request (#12710): a
 * request for some parts and totals (fetchHomeOverviewParts) reads each of
 * them here, so a test counts the reads of a part as it did. The requests
 * themselves are counted too (partsRequestMock).
 */
const partMocks: Record<string, MockFunction> = {
  fetchActiveIncidents: getJestMockFunction(),
  fetchActiveAlerts: getJestMockFunction(),
  fetchNotOperationalMonitors: getJestMockFunction(),
  fetchOngoingMaintenance: getJestMockFunction(),
  fetchSlosNeedingAttention: getJestMockFunction(),
  fetchTotalMonitors: getJestMockFunction(),
  fetchTotalSlos: getJestMockFunction(),
};
const PART_READ_NAMES: Record<string, string> = {
  activeIncidents: "fetchActiveIncidents",
  activeAlerts: "fetchActiveAlerts",
  notOperationalMonitors: "fetchNotOperationalMonitors",
  ongoingMaintenance: "fetchOngoingMaintenance",
  slosNeedingAttention: "fetchSlosNeedingAttention",
  totalMonitors: "fetchTotalMonitors",
  totalSlos: "fetchTotalSlos",
};
const partsRequestMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const cacheListMock: MockFunction = getJestMockFunction();

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      fetchHomeOverviewParts: (...args: Array<unknown>) => {
        return partsRequestMock(...args);
      },
      fetchHomeOverview: (...args: Array<unknown>) => {
        return fetchOverviewMock(...args);
      },
    };
  },
);

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/ModelListCache", () => {
  return {
    __esModule: true,
    default: {
      getList: (...args: Array<unknown>) => {
        return cacheListMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        return currentProjectId;
      },
    },
  };
});

jest.mock("react-i18next", () => {
  return {
    useTranslation: () => {
      return {
        t: (key: string, options?: unknown): string => {
          return (
            (options as { defaultValue?: string } | undefined)?.defaultValue ??
            key
          );
        },
        i18n: { language: "en" },
      };
    },
  };
});

import {
  HomeList,
  HomeOverviewData,
  HomeOverviewLoad,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import useHomeOverview, {
  HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS,
  HOME_OVERVIEW_LIVE_MODEL_TYPES,
  HOME_OVERVIEW_STALE_AFTER_MS,
  UseHomeOverviewResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UseHomeOverview";
import UpcomingMaintenance, {
  UPCOMING_MAINTENANCE_LIVE_MODEL_TYPES,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UpcomingMaintenance";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Alert from "../../../Models/DatabaseModels/Alert";
import Incident from "../../../Models/DatabaseModels/Incident";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "../../../Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "../../../Models/DatabaseModels/ServiceLevelObjective";
import ObjectID from "../../../Types/ObjectID";

const PROJECT_ID: string = "65f00000000000000000cccc";
const OTHER_PROJECT_ID: string = "65f00000000000000000dddd";
const currentProjectId: ObjectID | null = new ObjectID(PROJECT_ID);

// How close together two reads of one part may come.
const INTERVAL: number = HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS;

function listOf<T>(count: number): HomeList<T> {
  return { items: [], count: count };
}

/*
 * The batch's answer, with this many monitors not operational. Some monitors
 * and SLOs are set up: a change of theirs reads its part alone (with none,
 * it reads the total too - HomeRefreshesOnlyWhatChanged).
 */
function overviewWith(notOperational: number): HomeOverviewData {
  return {
    activeIncidents: listOf(0),
    activeAlerts: listOf(0),
    notOperationalMonitors: listOf(notOperational),
    ongoingMaintenance: listOf(0),
    slosNeedingAttention: listOf(0),
    totalMonitors: 4,
    totalSlos: 2,
  };
}

// The batch answers these in turn, the last one again.
let answers: Array<HomeOverviewData> = [];

function answerWith(...next: Array<HomeOverviewData>): void {
  answers = next;
}

// The monitors part answers these in turn, the last one again.
let monitorAnswers: Array<number> = [];

const active: () => Array<Subscription> = (): Array<Subscription> => {
  return subscriptions.filter((subscription: Subscription): boolean => {
    return !subscription.isStopped;
  });
};

// Announces a change to every subscription of one kind and kind of event.
async function announce(
  modelName: string,
  eventType: string = "Update",
): Promise<void> {
  await act(async (): Promise<void> => {
    for (const subscription of active()) {
      if (
        subscription.modelName === modelName &&
        subscription.eventType === eventType
      ) {
        subscription.onEvent("7b3b1548-23cd-46ab-8359-280eb34362af");
      }
    }
    await Promise.resolve();
  });
  await settle();
}

// Lets every read started settle, and React draw what it read.
async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    for (let index: number = 0; index < 8; index++) {
      await Promise.resolve();
    }
  });
}

async function advance(ms: number): Promise<void> {
  await act(async (): Promise<void> => {
    jest.advanceTimersByTime(ms);
    await Promise.resolve();
  });
  await settle();
}

let visibility: DocumentVisibilityState = "visible";

async function setVisibility(state: DocumentVisibilityState): Promise<void> {
  visibility = state;
  await act(async (): Promise<void> => {
    document.dispatchEvent(new Event("visibilitychange"));
    await Promise.resolve();
  });
  await settle();
}

interface Mounted {
  result: { current: UseHomeOverviewResult };
  rerender: (props: { projectId: ObjectID | null }) => void;
  unmount: () => void;
}

async function mountOverview(
  projectId: string | null = PROJECT_ID,
): Promise<Mounted> {
  let mounted: Mounted | null = null;

  await act(async (): Promise<void> => {
    const rendered: ReturnType<
      typeof renderHook<UseHomeOverviewResult, { projectId: ObjectID | null }>
    > = renderHook(
      (props: { projectId: ObjectID | null }): UseHomeOverviewResult => {
        return useHomeOverview(props.projectId);
      },
      {
        initialProps: {
          projectId: projectId ? new ObjectID(projectId) : null,
        },
      },
    );

    mounted = {
      result: rendered.result,
      rerender: rendered.rerender,
      unmount: rendered.unmount,
    };
  });

  await settle();

  return mounted as unknown as Mounted;
}

// The batch's reads.
function reads(): number {
  return fetchOverviewMock.mock.calls.length;
}

// A part's reads, by the name of its read.
function partReads(name: string): number {
  return partMocks[name]!.mock.calls.length;
}

// Every part's reads, of every kind.
function allPartReads(): number {
  return Object.keys(partMocks).reduce((sum: number, name: string): number => {
    return sum + partReads(name);
  }, 0);
}

function notOperationalShown(mounted: Mounted): number | undefined {
  return mounted.result.current.data?.notOperationalMonitors.count;
}

// What a part's read, or a total's, answers unless a test says otherwise.
function answerPart(name: string): Promise<unknown> {
  if (name === "fetchTotalMonitors") {
    return Promise.resolve(4);
  }

  if (name === "fetchTotalSlos") {
    return Promise.resolve(2);
  }

  if (name === "fetchNotOperationalMonitors") {
    const count: number =
      monitorAnswers.length > 1 ? monitorAnswers.shift()! : monitorAnswers[0]!;
    return Promise.resolve(listOf(count));
  }

  return Promise.resolve(listOf(0));
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-11-16T09:00:00.000Z"));
  subscriptions.length = 0;
  isConnectionStarted = true;
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });

  answerWith(overviewWith(0));
  fetchOverviewMock.mockImplementation((): Promise<HomeOverviewLoad> => {
    const answer: HomeOverviewData =
      answers.length > 1 ? answers.shift()! : answers[0]!;
    // What Home shows at once; nothing lands after it here (#12726).
    return Promise.resolve({ data: answer, later: [] });
  });

  monitorAnswers = [0];
  for (const name of Object.keys(partMocks)) {
    partMocks[name]!.mockImplementation((): Promise<unknown> => {
      return answerPart(name);
    });
  }

  // One request for the parts and totals it names: each read as before.
  partsRequestMock.mockImplementation((async (
    projectId: ObjectID,
    read: { parts: Array<string>; totals: Array<string> },
  ): Promise<Record<string, unknown>> => {
    const names: Array<string> = [...read.parts, ...read.totals];
    const values: Array<unknown> = await Promise.all(
      names.map((name: string): Promise<unknown> => {
        return partMocks[PART_READ_NAMES[name]!]!(
          projectId,
        ) as Promise<unknown>;
      }),
    );
    const answer: Record<string, unknown> = {};

    names.forEach((name: string, index: number): void => {
      answer[name] = values[index];
    });

    return answer;
  }) as never);
});

afterEach(() => {
  cleanup();
  fetchOverviewMock.mockReset();
  partsRequestMock.mockReset();
  for (const name of Object.keys(partMocks)) {
    partMocks[name]!.mockReset();
  }
  getListMock.mockReset();
  cacheListMock.mockReset();
  jest.useRealTimers();
});

describe("what Home listens for", () => {
  test("every kind the batch counts: incidents, alerts, monitors, maintenance events and SLOs", () => {
    expect(
      HOME_OVERVIEW_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
    ).toEqual([
      Incident.name,
      Alert.name,
      Monitor.name,
      ScheduledMaintenance.name,
      ServiceLevelObjective.name,
    ]);
  });

  test("every change the server announces of them, in the project on show", async () => {
    await mountOverview();

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}:${subscription.tenantId}`;
        })
        .sort(),
    ).toEqual(
      [
        ...["Incident", "Alert", "Monitor", "ScheduledMaintenance"].flatMap(
          (name: string): Array<string> => {
            return ["Create", "Update", "Delete"].map(
              (eventType: string): string => {
                return `${name}:${eventType}:${PROJECT_ID}`;
              },
            );
          },
        ),
        // An SLO is announced as it changes: its status, its budget.
        `ServiceLevelObjective:Update:${PROJECT_ID}`,
        // Whose an incident or an alert is, which its row says (#16255).
        ...[
          "IncidentOwnerUser",
          "IncidentOwnerTeam",
          "AlertOwnerUser",
          "AlertOwnerTeam",
        ].flatMap((name: string): Array<string> => {
          return ["Create", "Delete"].map((eventType: string): string => {
            return `${name}:${eventType}:${PROJECT_ID}`;
          });
        }),
      ].sort(),
    );
  });

  test("outside a project, and without the app's live connection, nothing is heard", async () => {
    await mountOverview(null);
    expect(subscriptions).toHaveLength(0);

    isConnectionStarted = false;
    await mountOverview();
    expect(subscriptions).toHaveLength(0);
    // The batch is read all the same.
    expect(reads()).toBe(1);
  });
});

describe("Home reads again the part a change moves", () => {
  test("a monitor going offline moves its number at once, without a reload", async () => {
    monitorAnswers = [1];
    const mounted: Mounted = await mountOverview();

    expect(reads()).toBe(1);
    expect(notOperationalShown(mounted)).toBe(0);

    await announce("Monitor", "Update");

    // The monitors part alone: not the batch, nor any other part.
    expect(reads()).toBe(1);
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(allPartReads()).toBe(1);
    expect(notOperationalShown(mounted)).toBe(1);
  });

  test.each([
    ["an incident opened", "Incident", "Create", "fetchActiveIncidents"],
    ["an alert resolved", "Alert", "Update", "fetchActiveAlerts"],
    [
      "a maintenance event deleted",
      "ScheduledMaintenance",
      "Delete",
      "fetchOngoingMaintenance",
    ],
    [
      "an SLO at risk",
      "ServiceLevelObjective",
      "Update",
      "fetchSlosNeedingAttention",
    ],
    [
      "a person given an incident",
      "IncidentOwnerUser",
      "Create",
      "fetchActiveIncidents",
    ],
    [
      "a team taken off an alert",
      "AlertOwnerTeam",
      "Delete",
      "fetchActiveAlerts",
    ],
  ])(
    "%s reads its own part again, and nothing else",
    async (
      _what: string,
      modelName: string,
      eventType: string,
      part: string,
    ) => {
      await mountOverview();

      await announce(modelName, eventType);

      expect(reads()).toBe(1);
      expect(partReads(part)).toBe(1);
      expect(allPartReads()).toBe(1);
    },
  );

  test("it is read again for the project on show", async () => {
    await mountOverview();

    await announce("Monitor");

    expect(
      (
        partMocks["fetchNotOperationalMonitors"]!.mock.calls[0]![0] as ObjectID
      ).toString(),
    ).toBe(PROJECT_ID);
  });

  test("quietly: what is on screen stays, and the refresh button stays still", async () => {
    answerWith(overviewWith(2));
    const mounted: Mounted = await mountOverview();

    let finish: (list: HomeList<Monitor>) => void = (): void => {};
    partMocks["fetchNotOperationalMonitors"]!.mockImplementationOnce(
      (): Promise<HomeList<Monitor>> => {
        return new Promise<HomeList<Monitor>>(
          (resolve: (list: HomeList<Monitor>) => void): void => {
            finish = resolve;
          },
        );
      },
    );

    await announce("Monitor");

    // Mid-read: the numbers stay, nothing spins, nothing loads.
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(notOperationalShown(mounted)).toBe(2);
    expect(mounted.result.current.isRefreshing).toBe(false);
    expect(mounted.result.current.isLoading).toBe(false);

    await act(async (): Promise<void> => {
      finish(listOf<Monitor>(3));
      await Promise.resolve();
    });
    await settle();

    expect(notOperationalShown(mounted)).toBe(3);
    expect(mounted.result.current.loadedAt).not.toBeNull();
  });

  test("a burst of changes, of every kind, is two reads of each part it moves", async () => {
    await mountOverview();

    for (let index: number = 0; index < 300; index++) {
      await announce("Monitor", "Update");
      await announce("Incident", "Create");
      await announce("Alert", "Delete");
    }

    // The first change of each kind, at once.
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(partReads("fetchActiveIncidents")).toBe(1);
    expect(partReads("fetchActiveAlerts")).toBe(1);

    await advance(INTERVAL);
    expect(partReads("fetchNotOperationalMonitors")).toBe(2);
    expect(partReads("fetchActiveIncidents")).toBe(2);
    expect(partReads("fetchActiveAlerts")).toBe(2);

    // Nothing more was announced: nothing more is read, and never the batch.
    await advance(INTERVAL * 4);
    expect(partReads("fetchNotOperationalMonitors")).toBe(2);
    expect(partReads("fetchActiveIncidents")).toBe(2);
    expect(partReads("fetchActiveAlerts")).toBe(2);
    expect(partReads("fetchOngoingMaintenance")).toBe(0);
    expect(partReads("fetchSlosNeedingAttention")).toBe(0);
    expect(reads()).toBe(1);
  });

  test("a read that fails keeps what is on screen, and says nothing", async () => {
    answerWith(overviewWith(5));
    const mounted: Mounted = await mountOverview();

    partMocks["fetchNotOperationalMonitors"]!.mockImplementationOnce(
      (): Promise<HomeList<Monitor>> => {
        return Promise.reject(new Error("Network error"));
      },
    );

    await announce("Monitor");

    expect(notOperationalShown(mounted)).toBe(5);
    expect(mounted.result.current.error).toBe("");

    // The next change reads again.
    monitorAnswers = [6];
    await advance(INTERVAL);
    await announce("Monitor");

    expect(notOperationalShown(mounted)).toBe(6);
  });

  test("a change heard while the first load is still out waits for it, and reads its part after it", async () => {
    let finishFirst: (data: HomeOverviewData) => void = (): void => {};
    fetchOverviewMock.mockImplementationOnce((): Promise<HomeOverviewLoad> => {
      return new Promise<HomeOverviewLoad>(
        (resolve: (load: HomeOverviewLoad) => void): void => {
          finishFirst = (data: HomeOverviewData): void => {
            resolve({ data: data, later: [] });
          };
        },
      );
    });
    monitorAnswers = [7];

    const mounted: Mounted = await mountOverview();
    expect(mounted.result.current.isLoading).toBe(true);

    await announce("Monitor");

    // The first load is not dropped for it, and its part waits.
    expect(reads()).toBe(1);
    expect(partReads("fetchNotOperationalMonitors")).toBe(0);

    await act(async (): Promise<void> => {
      finishFirst(overviewWith(1));
      await Promise.resolve();
    });
    await settle();

    // Then the change's part is read.
    expect(reads()).toBe(1);
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(notOperationalShown(mounted)).toBe(7);
    expect(mounted.result.current.isLoading).toBe(false);
  });
});

describe("a hidden Home tab", () => {
  test("reads nothing while hidden, and once when it is looked at again", async () => {
    await mountOverview();

    await setVisibility("hidden");
    await announce("Monitor");
    await announce("Incident", "Create");
    // Under a minute: nothing on screen is stale yet.
    await advance(INTERVAL);

    expect(allPartReads()).toBe(0);

    await setVisibility("visible");

    // The two parts that changed, once each; nothing was stale.
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(partReads("fetchActiveIncidents")).toBe(1);
    expect(allPartReads()).toBe(2);
    expect(reads()).toBe(1);
  });

  test("hidden for over a minute, with changes heard: the batch once when it is looked at again, and the part that changed", async () => {
    await mountOverview();

    await setVisibility("hidden");
    await announce("Monitor");
    await advance(HOME_OVERVIEW_STALE_AFTER_MS + 1000);

    await setVisibility("visible");

    expect(reads()).toBe(2);
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
  });

  test("hidden for over a minute with nothing heard: read once, as before", async () => {
    await mountOverview();

    await setVisibility("hidden");
    await advance(HOME_OVERVIEW_STALE_AFTER_MS + 1000);
    await setVisibility("visible");

    expect(reads()).toBe(2);
    expect(allPartReads()).toBe(0);
  });
});

describe("starting over and stopping", () => {
  test("another project: Home listens there, and no change of the first is read", async () => {
    const mounted: Mounted = await mountOverview();
    const first: Array<Subscription> = active();

    await act(async (): Promise<void> => {
      mounted.rerender({ projectId: new ObjectID(OTHER_PROJECT_ID) });
    });
    await settle();

    expect(
      first.every((subscription: Subscription): boolean => {
        return subscription.isStopped;
      }),
    ).toBe(true);
    expect(
      active().every((subscription: Subscription): boolean => {
        return subscription.tenantId === OTHER_PROJECT_ID;
      }),
    ).toBe(true);

    // The first project's subscriptions are stopped: a change there reads nothing.
    await act(async (): Promise<void> => {
      first[0]!.onEvent("7b3b1548-23cd-46ab-8359-280eb34362af");
      await Promise.resolve();
    });
    await settle();
    expect(allPartReads()).toBe(0);

    await announce("Monitor");
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);
    expect(
      (
        partMocks["fetchNotOperationalMonitors"]!.mock.calls[0]![0] as ObjectID
      ).toString(),
    ).toBe(OTHER_PROJECT_ID);
  });

  test("once Home has gone: no subscription, no read, no timer left behind", async () => {
    const mounted: Mounted = await mountOverview();

    await announce("Monitor");
    expect(partReads("fetchNotOperationalMonitors")).toBe(1);

    // A second change waits for the interval...
    await announce("Monitor");

    // ...and Home goes before it passes.
    mounted.unmount();

    expect(active()).toHaveLength(0);

    await advance(INTERVAL * 20);
    expect(allPartReads()).toBe(1);
    expect(reads()).toBe(1);
    expect(jest.getTimerCount()).toBe(0);
  });
});

/*
 * Upcoming maintenance reads on its own, beside the batch: an event that
 * starts at its time leaves it as it shows up under maintenance in
 * progress, both without a reload.
 */
describe("Upcoming maintenance follows its events", () => {
  const SCHEDULED: string = "65f000000000000000000021";
  const ONGOING: string = "65f000000000000000000023";
  const NOW: Date = new Date("2026-11-16T09:00:00.000Z");

  let upcoming: Array<ScheduledMaintenance> = [];

  function event(title: string): ScheduledMaintenance {
    return Object.assign(new ScheduledMaintenance(), {
      _id: "65f0000000000000000c0001",
      title: title,
      startsAt: new Date(NOW.getTime() + 60 * 60 * 1000),
      endsAt: new Date(NOW.getTime() + 3 * 60 * 60 * 1000),
    });
  }

  beforeEach(() => {
    upcoming = [event("Database upgrade")];

    cacheListMock.mockImplementation(() => {
      const states: Array<Record<string, unknown>> = [
        {
          id: new ObjectID(SCHEDULED),
          _id: SCHEDULED,
          order: 1,
          isScheduledState: true,
        },
        {
          id: new ObjectID(ONGOING),
          _id: ONGOING,
          order: 2,
          isOngoingState: true,
        },
      ];
      return Promise.resolve({
        data: states,
        count: states.length,
        skip: 0,
        limit: states.length,
      });
    });
    getListMock.mockImplementation(() => {
      return Promise.resolve({
        data: upcoming,
        count: upcoming.length,
        skip: 0,
        limit: 3,
      });
    });
  });

  async function renderCard(): Promise<void> {
    await act(async (): Promise<void> => {
      render(
        <MemoryRouter>
          <UpcomingMaintenance projectId={new ObjectID(PROJECT_ID)} now={NOW} />
        </MemoryRouter>,
      );
    });
    await settle();
  }

  test("it hears the project's maintenance events, every kind of change, and nothing else", async () => {
    expect(
      UPCOMING_MAINTENANCE_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
    ).toEqual([ScheduledMaintenance.name]);

    await renderCard();

    expect(
      active()
        .map((subscription: Subscription): string => {
          return `${subscription.modelName}:${subscription.eventType}:${subscription.tenantId}`;
        })
        .sort(),
    ).toEqual(
      [
        `ScheduledMaintenance:Create:${PROJECT_ID}`,
        `ScheduledMaintenance:Delete:${PROJECT_ID}`,
        `ScheduledMaintenance:Update:${PROJECT_ID}`,
      ].sort(),
    );
  });

  test("an event that starts at its time leaves the card, without a reload", async () => {
    await renderCard();

    expect(screen.getByText("Database upgrade")).toBeInTheDocument();
    expect(getListMock).toHaveBeenCalledTimes(1);

    // It moved to Ongoing: no longer waiting for its Starts At.
    upcoming = [];
    await announce("ScheduledMaintenance", "Update");

    expect(getListMock).toHaveBeenCalledTimes(2);
    expect(screen.queryByText("Database upgrade")).toBeNull();
  });

  test("an event scheduled shows up, and the card stays on screen while it is read", async () => {
    await renderCard();

    let finish: (value: unknown) => void = (): void => {};
    getListMock.mockImplementationOnce((): Promise<unknown> => {
      return new Promise<unknown>((resolve: (value: unknown) => void) => {
        finish = resolve;
      });
    });

    await announce("ScheduledMaintenance", "Create");

    // Mid-read: what was on screen stays.
    expect(screen.getByText("Database upgrade")).toBeInTheDocument();

    await act(async (): Promise<void> => {
      finish({
        data: [event("Database upgrade"), event("Network maintenance")],
        count: 2,
        skip: 0,
        limit: 3,
      });
      await Promise.resolve();
    });
    await settle();

    expect(screen.getByText("Network maintenance")).toBeInTheDocument();
  });
});
