import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { act, cleanup, renderHook } from "@testing-library/react";

/*
 * HOME READS AGAIN ONLY THE PART A CHANGE MOVES, AT A SUMMARY'S PACE (#12439).
 *
 * Home followed every change of five kinds - incidents, alerts, monitors,
 * maintenance events, SLOs - by reading its whole batch again: 7 to 13
 * requests, at most every five seconds. In an outage, when incidents,
 * alerts and monitors change every second, that is 84 to 156 requests a
 * minute from every open Home tab, most of them answering what had not
 * changed: a monitor flapping moves only the monitors that are not
 * operational, an SLO's evaluation only the SLOs at risk.
 *
 * Now each part follows the changes of its own kind and is read alone: at
 * once for the first change, then at most once every 30 seconds however
 * many follow. The two totals (monitors, SLOs) move only when one is
 * created, archived or deleted: a change of their kind reads them at most
 * once every five minutes after they were last read, and at once while
 * there are none.
 *
 * And each read is ONE request (#12710): the batch, a part, a part with its
 * total, or a total, read on the server, which works out the states a part
 * is scoped to - no state list is read from here. A request that read a
 * part names it "<table> list" (its rows and its count, as a list's answer
 * gave them), and one that read a total "<table> count".
 *
 * Everything below the hook is real - the batch, each part's read, the
 * request - and so is the server's code that answers it
 * (HomeOverviewServerStandIn): only its database stands in for the server,
 * answering from what it holds. The app's live connection is faked where
 * Home asks for it (LiveConnection).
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
    getOpenLiveConnection: (): OpenConnection => {
      return connection;
    },
  };
});

import useHomeOverview, {
  HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS,
  HOME_OVERVIEW_LIVE_MODEL_TYPES,
  HOME_OVERVIEW_SECTIONS,
  HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS,
  HomeOverviewSection,
  UseHomeOverviewResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UseHomeOverview";
import { HomeOverviewData } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import ObjectID from "../../../Types/ObjectID";
import {
  HomeOverviewRequestSeen,
  HomeOverviewServerStandIn,
  HomeOverviewTableRead,
  standInForHomeOverviewServer,
} from "../../Helpers/HomeOverviewServerStandIn";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

const PROJECT_ID: string = "65f00000000000000000eeee";
const MINUTE: number = 60 * 1000;
const PACE: number = HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS;
const TOTALS_PACE: number = HOME_OVERVIEW_TOTALS_MIN_INTERVAL_IN_MS;

// What the server holds now: each part's number, and the two totals.
interface Server {
  Incident: number;
  Alert: number;
  Monitor: number;
  ScheduledMaintenance: number;
  ServiceLevelObjective: number;
  totalMonitors: number;
  totalSlos: number;
}

let server: Server;

// Every request Home sent, in order: what it asked for, and when.
let standIn: HomeOverviewServerStandIn;
let requests: Array<HomeOverviewRequestSeen> = [];

// The table each part and total reads.
const TABLE_OF: Record<string, string> = {
  activeIncidents: "Incident",
  activeAlerts: "Alert",
  notOperationalMonitors: "Monitor",
  ongoingMaintenance: "ScheduledMaintenance",
  slosNeedingAttention: "ServiceLevelObjective",
  totalMonitors: "Monitor",
  totalSlos: "ServiceLevelObjective",
};

// What a request read: "<table> list" for each part, "<table> count" for each total.
function readsOf(request: HomeOverviewRequestSeen): Array<string> {
  return [
    ...request.parts.map((part: string): string => {
      return `${TABLE_OF[part]} list`;
    }),
    ...request.totals.map((total: string): string => {
      return `${TABLE_OF[total]} count`;
    }),
  ];
}
// A read held mid-flight by a test, released when it says.
let holdNext: ((table: string) => boolean) | null = null;
let held: Array<() => void> = [];
let failNext: string | null = null;

function stateOf<T extends BaseModel>(
  modelType: { new (id?: ObjectID): T },
  id: string,
  values: Record<string, unknown>,
): T {
  return Object.assign(new modelType(new ObjectID(id)), values);
}

// A project's states: open ones first, then resolved, as a project has them.
const STATES: Record<string, Array<BaseModel>> = {
  IncidentState: [
    stateOf(IncidentState, "65f0000000000000000a0001", {
      order: 1,
      isResolvedState: false,
    }),
    stateOf(IncidentState, "65f0000000000000000a0002", {
      order: 2,
      isResolvedState: false,
    }),
    stateOf(IncidentState, "65f0000000000000000a0003", {
      order: 3,
      isResolvedState: true,
    }),
  ],
  AlertState: [
    stateOf(AlertState, "65f0000000000000000b0001", {
      order: 1,
      isResolvedState: false,
    }),
    stateOf(AlertState, "65f0000000000000000b0002", {
      order: 2,
      isResolvedState: true,
    }),
  ],
  ScheduledMaintenanceState: [
    stateOf(ScheduledMaintenanceState, "65f0000000000000000c0001", {
      order: 1,
      isScheduledState: true,
    }),
    stateOf(ScheduledMaintenanceState, "65f0000000000000000c0002", {
      order: 2,
      isOngoingState: true,
    }),
    stateOf(ScheduledMaintenanceState, "65f0000000000000000c0003", {
      order: 3,
      isEndedState: true,
    }),
  ],
};

// The rows a part's list answers: as many as it holds, five at most.
function rowsOf(
  modelType: { new (): BaseModel },
  count: number,
  limit: number,
): Array<BaseModel> {
  const rows: Array<BaseModel> = [];

  for (let index: number = 0; index < Math.min(count, limit); index++) {
    rows.push(
      Object.assign(new modelType(), {
        _id: `65f00000000000000${String(index).padStart(7, "0")}`,
        name: `Row ${index + 1}`,
      }),
    );
  }

  return rows;
}

/*
 * What the server holds when it is asked: an answer a test holds back is
 * the one it had then, however late it comes.
 */
async function answer<T>(table: string, value: () => T): Promise<T> {
  const result: T = value();
  const isFailing: boolean = failNext === table;

  if (isFailing) {
    failNext = null;
  }

  if (holdNext && holdNext(table)) {
    holdNext = null;
    await new Promise<void>((resolve: () => void) => {
      held.push(resolve);
    });
  }

  if (isFailing) {
    throw new Error("The server could not be reached.");
  }

  return result;
}

function partCountOf(table: string): number {
  return (server as unknown as Record<string, number>)[table] || 0;
}

const active: () => Array<Subscription> = (): Array<Subscription> => {
  return subscriptions.filter((subscription: Subscription): boolean => {
    return !subscription.isStopped;
  });
};

// Announces one change, as the server does, without waiting for its reads.
function hear(modelName: string, eventType: string): void {
  for (const subscription of active()) {
    if (
      subscription.modelName === modelName &&
      subscription.eventType === eventType
    ) {
      subscription.onEvent("7b3b1548-23cd-46ab-8359-280eb34362af");
    }
  }
}

// Lets every read started settle, and React draw what it read.
async function settle(): Promise<void> {
  await act(async (): Promise<void> => {
    for (let index: number = 0; index < 10; index++) {
      await Promise.resolve();
    }
  });
}

async function announce(
  modelName: string,
  eventType: string = "Update",
): Promise<void> {
  await act(async (): Promise<void> => {
    hear(modelName, eventType);
    await Promise.resolve();
  });
  await settle();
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
  unmount: () => void;
}

async function mountHome(): Promise<Mounted> {
  let mounted: Mounted | null = null;

  await act(async (): Promise<void> => {
    const rendered: ReturnType<typeof renderHook<UseHomeOverviewResult, void>> =
      renderHook((): UseHomeOverviewResult => {
        return useHomeOverview(new ObjectID(PROJECT_ID));
      });

    mounted = { result: rendered.result, unmount: rendered.unmount };
  });

  await settle();

  return mounted as unknown as Mounted;
}

/*
 * What the requests sent after the first `mark` of them read, as
 * "<table> <list|count>": a test takes its mark as requests.length.
 */
function sentAfter(mark: number): Array<string> {
  return requests.slice(mark).flatMap(readsOf);
}

function timesSent(mark: number, sent: string): number {
  return sentAfter(mark).filter((request: string): boolean => {
    return request === sent;
  }).length;
}

function shown(mounted: Mounted): HomeOverviewData {
  const data: HomeOverviewData | null = mounted.result.current.data;
  expect(data).not.toBeNull();
  return data as HomeOverviewData;
}

// The numbers on screen, as the headline and the stat strip read them.
function numbersShown(mounted: Mounted): Server {
  const data: HomeOverviewData = shown(mounted);

  return {
    Incident: data.activeIncidents.count,
    Alert: data.activeAlerts.count,
    Monitor: data.notOperationalMonitors.count,
    ScheduledMaintenance: data.ongoingMaintenance.count,
    ServiceLevelObjective: data.slosNeedingAttention.count,
    totalMonitors: data.totalMonitors,
    totalSlos: data.totalSlos,
  };
}

/*
 * A minute-by-minute count of the requests sent from `from` on - those
 * counted, all of them unless asked - for as many minutes as asked.
 */
function perMinute(
  from: number,
  minutes: number,
  isCounted: (request: HomeOverviewRequestSeen) => boolean = (): boolean => {
    return true;
  },
): Array<number> {
  const counts: Array<number> = new Array<number>(minutes).fill(0);

  for (const request of requests) {
    const minute: number = Math.floor((request.at - from) / MINUTE);

    if (isCounted(request) && minute >= 0 && minute < minutes) {
      counts[minute] = (counts[minute] || 0) + 1;
    }
  }

  return counts;
}

/*
 * Changes for a while at ten a second, each one of the kinds given, drawn
 * from a seeded stream, with what the server holds moving now and then.
 */
async function stream(data: {
  kinds: ReadonlyArray<string>;
  seconds: number;
  seed: number;
}): Promise<void> {
  const random: SeededRandom = seededRandom(data.seed);
  const eventTypes: Array<string> = ["Create", "Update", "Delete"];

  for (let tenth: number = 0; tenth < data.seconds * 10; tenth++) {
    const kind: string = data.kinds[random(data.kinds.length)] as string;
    // An SLO is announced only as it changes.
    const eventType: string =
      kind === "ServiceLevelObjective"
        ? "Update"
        : (eventTypes[random(eventTypes.length)] as string);

    if (random(10) === 0) {
      const counts: Record<string, number> = server as unknown as Record<
        string,
        number
      >;
      counts[kind] = random(12);
    }

    await act(async (): Promise<void> => {
      hear(kind, eventType);
      jest.advanceTimersByTime(100);
      await Promise.resolve();
      await Promise.resolve();
    });
  }

  await settle();
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-12-04T09:00:00.000Z"));
  subscriptions.length = 0;
  requests = [];
  held = [];
  holdNext = null;
  failNext = null;
  visibility = "visible";
  ModelListCache.invalidate();

  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });

  server = {
    Incident: 2,
    Alert: 1,
    Monitor: 3,
    ScheduledMaintenance: 0,
    ServiceLevelObjective: 1,
    totalMonitors: 40,
    totalSlos: 6,
  };

  /*
   * The server, down to its database: a part's page and count from what it
   * holds of the part, a total from its total, and the project's states.
   * A test holds back or fails a read of one table, and with it the
   * request that read it.
   */
  standIn = standInForHomeOverviewServer({
    incidentStates: (): Array<unknown> => {
      return STATES["IncidentState"]!;
    },
    alertStates: (): Array<unknown> => {
      return STATES["AlertState"]!;
    },
    maintenanceStates: (): Array<unknown> => {
      return STATES["ScheduledMaintenanceState"]!;
    },
    findBy: (read: HomeOverviewTableRead): Promise<Array<BaseModel>> => {
      const table: string = new read.modelType().tableName || "";

      return answer<Array<BaseModel>>(table, (): Array<BaseModel> => {
        return rowsOf(read.modelType, partCountOf(table), read.limit || 5);
      });
    },
    countBy: (read: HomeOverviewTableRead): Promise<number> => {
      const table: string = new read.modelType().tableName || "";
      // A total counts every one not archived; a part, what it lists.
      const isTotal: boolean =
        Object.keys(read.query).sort().join(",") === "isArchived,projectId";

      return answer<number>(table, (): number => {
        if (!isTotal) {
          return partCountOf(table);
        }

        return table === "Monitor" ? server.totalMonitors : server.totalSlos;
      });
    },
  });
  requests = standIn.requests;

  // Home reads through its one request now: a list or a count beside it is a bug.
  jest.spyOn(ModelAPI, "getList").mockImplementation((() => {
    throw new Error("Home read a list past its one request.");
  }) as never);
  jest.spyOn(ModelAPI, "count").mockImplementation((() => {
    throw new Error("Home read a count past its one request.");
  }) as never);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("what each part follows", () => {
  test("one part for each kind the batch counts, each read alone", () => {
    expect(
      HOME_OVERVIEW_SECTIONS.map((section: HomeOverviewSection): string => {
        return section.modelType.name;
      }),
    ).toEqual(
      HOME_OVERVIEW_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
    );
    // A change of monitors or SLOs can move their total too.
    expect(
      HOME_OVERVIEW_SECTIONS.map((section: HomeOverviewSection): string => {
        return section.total || "";
      }),
    ).toEqual(["", "", "totalMonitors", "", "totalSlos"]);
  });

  test("the first load reads the whole batch in one request: every part and both totals, and no state list", async () => {
    await mountHome();

    expect(requests).toHaveLength(1);
    expect(sentAfter(0).sort()).toEqual(
      [
        "Incident list",
        "Alert list",
        "Monitor list",
        "ScheduledMaintenance list",
        "ServiceLevelObjective list",
        "Monitor count",
        "ServiceLevelObjective count",
      ].sort(),
    );
    expect(requests[0]!.tenantId).toBe(PROJECT_ID);
  });
});

describe("a change reads only the part it moves", () => {
  test.each([
    ["an incident opened", "Incident", "Create", "Incident list"],
    ["an alert resolved", "Alert", "Update", "Alert list"],
    ["a monitor going offline", "Monitor", "Update", "Monitor list"],
    [
      "a maintenance event deleted",
      "ScheduledMaintenance",
      "Delete",
      "ScheduledMaintenance list",
    ],
    [
      "an SLO's budget burning",
      "ServiceLevelObjective",
      "Update",
      "ServiceLevelObjective list",
    ],
  ])(
    "%s: one request, for that part alone",
    async (
      _what: string,
      modelName: string,
      eventType: string,
      request: string,
    ) => {
      await mountHome();
      const mark: number = requests.length;

      await announce(modelName, eventType);

      expect(requests.length - mark).toBe(1);
      expect(sentAfter(mark)).toEqual([request]);
    },
  );

  test("and only that part moves on screen, without a reload", async () => {
    const mounted: Mounted = await mountHome();
    const loadedAt: Date | null = mounted.result.current.loadedAt;

    // Both moved on the server; only the incident's change was heard.
    server.Incident = 3;
    server.Alert = 5;
    await advance(1000);
    await announce("Incident", "Create");

    expect(shown(mounted).activeIncidents.count).toBe(3);
    expect(shown(mounted).activeIncidents.items).toHaveLength(3);
    expect(shown(mounted).activeAlerts.count).toBe(1);
    // Quietly: nothing loads, nothing spins; it says when it read.
    expect(mounted.result.current.isLoading).toBe(false);
    expect(mounted.result.current.isRefreshing).toBe(false);
    expect(mounted.result.current.loadedAt!.getTime()).toBeGreaterThan(
      loadedAt!.getTime(),
    );
  });

  test("an incident change is one request, and reads no state list: the server works out the open states", async () => {
    await mountHome();
    const mark: number = requests.length;

    await announce("Incident", "Update");
    // A minute on: the state list would have left its cache by now.
    await advance(MINUTE);
    await announce("Incident", "Update");

    expect(requests.length - mark).toBe(2);
    expect(sentAfter(mark)).toEqual(["Incident list", "Incident list"]);
  });
});

describe("at a summary's pace", () => {
  test("a burst of one kind: read at once, then once more 30 seconds later, and no more", async () => {
    await mountHome();
    const mark: number = requests.length;

    for (let index: number = 0; index < 300; index++) {
      await announce("Monitor", "Update");
    }

    expect(sentAfter(mark)).toEqual(["Monitor list"]);

    await advance(PACE - 1);
    expect(sentAfter(mark)).toEqual(["Monitor list"]);

    await advance(1);
    expect(sentAfter(mark)).toEqual(["Monitor list", "Monitor list"]);

    // Nothing more was announced: nothing more is read.
    await advance(PACE * 4);
    expect(sentAfter(mark)).toHaveLength(2);
  });

  test("an outage - ten changes a second of incidents, alerts and monitors for ten minutes - is at most 7 requests in any minute", async () => {
    await mountHome();
    // The first load's requests are its own: the minutes start after it.
    await advance(1000);
    const from: number = Date.now();

    await stream({
      kinds: ["Incident", "Alert", "Monitor"],
      seconds: 600,
      seed: 12439,
    });

    const minutes: Array<number> = perMinute(from, 10);

    /*
     * Each of the three parts twice a minute, and the monitors' total once
     * in five minutes: 62 requests. No state list (#12710): the incident
     * and alert ones were read once a minute each as their cache ran out,
     * 80 requests in ten minutes then. The whole batch every five seconds
     * was 7 requests a time here: 84 a minute.
     */
    expect(Math.max(...minutes)).toBeLessThanOrEqual(7);
    expect(
      minutes.reduce((sum: number, count: number): number => {
        return sum + count;
      }, 0),
    ).toBeLessThanOrEqual(62);
    expect(sentAfter(0)).not.toContain("IncidentState list");
  });

  test("every kind changing at once, for ten minutes, is at most 12 requests in any minute: each part twice, and no state list", async () => {
    await mountHome();
    await advance(1000);
    const from: number = Date.now();

    await stream({
      kinds: HOME_OVERVIEW_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
      seconds: 600,
      seed: 2026,
    });

    const minutes: Array<number> = perMinute(from, 10);

    /*
     * Five parts twice a minute, and each total once in five minutes: 104
     * requests. With a state list for incidents, alerts and maintenance once
     * a minute each, it was 15 a minute at most and 131 in ten minutes.
     */
    expect(Math.max(...minutes)).toBeLessThanOrEqual(12);
    expect(
      minutes.reduce((sum: number, count: number): number => {
        return sum + count;
      }, 0),
    ).toBeLessThanOrEqual(104);
  });

  test("whatever kinds change, each part is read at most twice a minute, no state list ever, and a total at most once in five", async () => {
    await mountHome();
    await advance(1000);
    const from: number = Date.now();

    await stream({
      kinds: HOME_OVERVIEW_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
      seconds: 600,
      seed: 2026,
    });

    for (const table of [
      "Incident",
      "Alert",
      "Monitor",
      "ScheduledMaintenance",
      "ServiceLevelObjective",
    ]) {
      for (let minute: number = 0; minute < 10; minute++) {
        const lists: number = requests.filter(
          (request: HomeOverviewRequestSeen): boolean => {
            return (
              readsOf(request).includes(`${table} list`) &&
              request.at >= from + minute * MINUTE &&
              request.at < from + (minute + 1) * MINUTE
            );
          },
        ).length;

        expect(lists).toBeLessThanOrEqual(2);
      }
    }

    // The states are the server's to work out: no state list is read here.
    for (const state of [
      "IncidentState",
      "AlertState",
      "ScheduledMaintenanceState",
    ]) {
      expect(sentAfter(0).join(" ")).not.toContain(state);
    }

    // Ten minutes: each total twice at most, five minutes apart.
    for (const table of ["Monitor", "ServiceLevelObjective"]) {
      const counts: Array<number> = requests
        .filter((request: HomeOverviewRequestSeen): boolean => {
          return (
            readsOf(request).includes(`${table} count`) && request.at >= from
          );
        })
        .map((request: HomeOverviewRequestSeen): number => {
          return request.at;
        });

      expect(counts.length).toBeLessThanOrEqual(2);

      for (let index: number = 1; index < counts.length; index++) {
        expect(counts[index]! - counts[index - 1]!).toBeGreaterThanOrEqual(
          TOTALS_PACE,
        );
      }
    }
  });

  test("the headline and the numbers catch up with the server once the changes stop", async () => {
    const mounted: Mounted = await mountHome();

    await stream({
      kinds: HOME_OVERVIEW_LIVE_MODEL_TYPES.map(
        (modelType: { new (): BaseModel }): string => {
          return modelType.name;
        },
      ),
      seconds: 90,
      seed: 31,
    });

    // The last change of each kind is read, at most 30 seconds after it.
    server.totalMonitors = 41;
    server.totalSlos = 7;
    await announce("Monitor", "Create");
    await announce("ServiceLevelObjective", "Update");
    await advance(PACE);

    const parts: Server = numbersShown(mounted);
    expect({
      Incident: parts.Incident,
      Alert: parts.Alert,
      Monitor: parts.Monitor,
      ScheduledMaintenance: parts.ScheduledMaintenance,
      ServiceLevelObjective: parts.ServiceLevelObjective,
    }).toEqual({
      Incident: server.Incident,
      Alert: server.Alert,
      Monitor: server.Monitor,
      ScheduledMaintenance: server.ScheduledMaintenance,
      ServiceLevelObjective: server.ServiceLevelObjective,
    });

    // The totals within five minutes of the batch's read of them.
    await advance(TOTALS_PACE);
    expect(numbersShown(mounted)).toEqual(server);
  });
});

describe("the totals", () => {
  test("a monitor change reads no total while there are some: it follows five minutes after the batch read it, once", async () => {
    const mounted: Mounted = await mountHome();

    server.totalMonitors = 41;
    await advance(MINUTE);
    const mark: number = requests.length;
    await announce("Monitor", "Create");

    expect(sentAfter(mark)).toEqual(["Monitor list"]);
    expect(shown(mounted).totalMonitors).toBe(40);

    // More changes meanwhile: still one read of the total.
    await advance(MINUTE);
    await announce("Monitor", "Delete");
    await advance(TOTALS_PACE - 2 * MINUTE - 1);
    expect(timesSent(mark, "Monitor count")).toBe(0);

    await advance(1);
    expect(timesSent(mark, "Monitor count")).toBe(1);
    expect(shown(mounted).totalMonitors).toBe(41);

    // Nothing more heard: nothing more read.
    await advance(TOTALS_PACE * 3);
    expect(timesSent(mark, "Monitor count")).toBe(1);
  });

  test("the first monitor created shows at once, read with its part", async () => {
    server.totalMonitors = 0;
    server.Monitor = 0;
    const mounted: Mounted = await mountHome();
    expect(shown(mounted).totalMonitors).toBe(0);
    const mark: number = requests.length;

    server.totalMonitors = 1;
    await announce("Monitor", "Create");

    // The part and its total, in one request.
    expect(requests.length - mark).toBe(1);
    expect(sentAfter(mark).sort()).toEqual(["Monitor count", "Monitor list"]);
    expect(shown(mounted).totalMonitors).toBe(1);

    // There is one now: the next change reads the part alone.
    await advance(PACE);
    await announce("Monitor", "Update");
    expect(sentAfter(mark).sort()).toEqual(
      ["Monitor count", "Monitor list", "Monitor list"].sort(),
    );
  });

  test("in a project with none, a monitor created while the first load is out shows as soon as the load is in", async () => {
    server.totalMonitors = 0;
    server.Monitor = 0;
    holdNext = (table: string): boolean => {
      return table === "Monitor";
    };
    const mounted: Mounted = await mountHome();
    const mark: number = requests.length;

    // Created after the load counted none: the change waits for the load.
    server.totalMonitors = 1;
    await announce("Monitor", "Create");
    expect(sentAfter(mark)).toEqual([]);

    await act(async (): Promise<void> => {
      held.shift()!();
      await Promise.resolve();
    });
    await settle();

    // The load said none: the change reads the total with its part, before React draws.
    expect(requests.length - mark).toBe(1);
    expect(sentAfter(mark).sort()).toEqual(["Monitor count", "Monitor list"]);
    expect(shown(mounted).totalMonitors).toBe(1);
  });

  test("the first SLO shows once it is evaluated: an SLO is announced only as it changes", async () => {
    server.totalSlos = 0;
    server.ServiceLevelObjective = 0;
    const mounted: Mounted = await mountHome();
    const mark: number = requests.length;

    server.totalSlos = 1;
    server.ServiceLevelObjective = 1;
    await announce("ServiceLevelObjective", "Update");

    expect(requests.length - mark).toBe(1);
    expect(sentAfter(mark).sort()).toEqual(
      ["ServiceLevelObjective count", "ServiceLevelObjective list"].sort(),
    );
    expect(shown(mounted).totalSlos).toBe(1);
    expect(shown(mounted).slosNeedingAttention.count).toBe(1);
  });

  test("a total due while the tab is hidden is read when it is looked at again, once", async () => {
    const mounted: Mounted = await mountHome();
    const mark: number = requests.length;

    server.totalSlos = 9;
    await announce("ServiceLevelObjective", "Update");
    // Read again just before the tab is put away, so nothing is stale.
    await advance(TOTALS_PACE - 20 * 1000);
    await announce("ServiceLevelObjective", "Update");
    await setVisibility("hidden");
    // The total falls due while nobody looks.
    await advance(30 * 1000);

    expect(timesSent(mark, "ServiceLevelObjective count")).toBe(0);

    await setVisibility("visible");

    expect(timesSent(mark, "ServiceLevelObjective count")).toBe(1);
    expect(shown(mounted).totalSlos).toBe(9);

    // And it waits its five minutes again from then.
    await advance(PACE);
    await announce("ServiceLevelObjective", "Update");
    await advance(TOTALS_PACE - PACE - 1);
    expect(timesSent(mark, "ServiceLevelObjective count")).toBe(1);
    await advance(1);
    expect(timesSent(mark, "ServiceLevelObjective count")).toBe(2);
  });

  test("Refresh reads the totals with the batch, and the next change waits five minutes from then", async () => {
    const mounted: Mounted = await mountHome();

    await advance(4 * MINUTE);
    server.totalMonitors = 44;
    await act(async (): Promise<void> => {
      mounted.result.current.refresh();
      await Promise.resolve();
    });
    await settle();
    expect(shown(mounted).totalMonitors).toBe(44);

    await advance(1000);
    const mark: number = requests.length;
    await announce("Monitor", "Update");

    // The batch's read, four minutes in, was the last: due at nine, not five.
    await advance(TOTALS_PACE - 1000 - 1);
    expect(timesSent(mark, "Monitor count")).toBe(0);

    await advance(1);
    expect(timesSent(mark, "Monitor count")).toBe(1);
  });
});

describe("a part's answer and the batch", () => {
  test("a part read while Refresh's batch goes out gives way to the batch's answer", async () => {
    const mounted: Mounted = await mountHome();

    // The part's read is held on the server...
    holdNext = (table: string): boolean => {
      return table === "Monitor";
    };
    server.Monitor = 4;
    await announce("Monitor", "Update");
    expect(held).toHaveLength(1);

    // ...Refresh's batch goes out after it and comes back first...
    server.Monitor = 6;
    await act(async (): Promise<void> => {
      mounted.result.current.refresh();
      await Promise.resolve();
    });
    await settle();
    expect(shown(mounted).notOperationalMonitors.count).toBe(6);

    // ...and the part's older answer, coming back last, leaves it be.
    await act(async (): Promise<void> => {
      held.shift()!();
      await Promise.resolve();
    });
    await settle();

    expect(shown(mounted).notOperationalMonitors.count).toBe(6);
  });

  test("a part that cannot be read keeps what is on screen, and says nothing; the next change reads it", async () => {
    const mounted: Mounted = await mountHome();

    server.Alert = 7;
    failNext = "Alert";
    await announce("Alert", "Create");

    expect(shown(mounted).activeAlerts.count).toBe(1);
    expect(mounted.result.current.error).toBe("");

    await advance(PACE);
    await announce("Alert", "Update");
    expect(shown(mounted).activeAlerts.count).toBe(7);
  });

  test("a change heard while the first load is out waits for it, then reads its part", async () => {
    holdNext = (table: string): boolean => {
      return table === "ServiceLevelObjective";
    };
    const mounted: Mounted = await mountHome();
    expect(mounted.result.current.isLoading).toBe(true);
    const mark: number = requests.length;

    server.ServiceLevelObjective = 3;
    await announce("ServiceLevelObjective", "Update");

    // The first load is not dropped for it, and nothing more goes out.
    expect(sentAfter(mark)).toEqual([]);

    await act(async (): Promise<void> => {
      held.shift()!();
      await Promise.resolve();
    });
    await settle();

    // Then the part is read: the change may have come after the load read it.
    expect(sentAfter(mark)).toEqual(["ServiceLevelObjective list"]);
    expect(shown(mounted).slosNeedingAttention.count).toBe(3);
    expect(mounted.result.current.isLoading).toBe(false);
  });

  test("a first load that failed is read again whole by the next change, quietly", async () => {
    failNext = "Monitor";
    const mounted: Mounted = await mountHome();
    expect(mounted.result.current.data).toBeNull();
    expect(mounted.result.current.error).not.toBe("");
    const mark: number = requests.length;

    await announce("Alert", "Create");

    // Nothing on screen to update a part of: the batch.
    expect(timesSent(mark, "Monitor count")).toBe(1);
    expect(shown(mounted).activeAlerts.count).toBe(1);
    expect(mounted.result.current.error).toBe("");
  });

  test("a tab hidden over a minute with changes heard: the parts that changed, and the batch, whose answer stands", async () => {
    const mounted: Mounted = await mountHome();
    const mounting: number = requests.length;

    await setVisibility("hidden");
    server.Incident = 9;
    await announce("Incident", "Create");
    await advance(2 * MINUTE);

    expect(sentAfter(mounting)).toHaveLength(0);

    await setVisibility("visible");

    expect(sentAfter(mounting)).toContain("Incident list");
    // The batch, once: its count of monitors among the rest.
    expect(timesSent(mounting, "Monitor count")).toBe(1);
    expect(shown(mounted).activeIncidents.count).toBe(9);
  });

  test("once Home has gone: no subscription, no read and no timer left behind", async () => {
    const mounted: Mounted = await mountHome();

    await announce("Monitor", "Update");
    // A second change waits for the pace, and a total for its five minutes.
    await announce("Monitor", "Update");
    const mark: number = requests.length;

    mounted.unmount();

    expect(active()).toHaveLength(0);

    await advance(TOTALS_PACE * 2);
    expect(sentAfter(mark)).toHaveLength(0);
    expect(jest.getTimerCount()).toBe(0);
  });
});
