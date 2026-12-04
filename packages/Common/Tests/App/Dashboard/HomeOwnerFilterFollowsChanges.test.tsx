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
 * A HOME FILTERED BY OWNER STAYS FILTERED AS IT FOLLOWS CHANGES (#12701).
 *
 * Home reads one part again when a record of its kind changes (#12439).
 * Filtered by owner, that read is narrowed to the filter like the batch's:
 * a team that filtered Home to its own work must never see the project's
 * open incidents come back because someone opened one somewhere else.
 *
 * - Every read - the first, Refresh, a part read after a change, the batch
 *   a tab reads when it is looked at again - carries the filter on show.
 * - Who owns a record decides whether it counts, so an owner added to or
 *   taken off an incident or an alert - whose owner tables announce it
 *   (#12591) - reads that part as a change of the record does, at the same
 *   pace. Only while Home is filtered: unfiltered, owners count for nothing.
 * - The two totals stay the project's: they say whether the project has
 *   monitors and SLOs at all, whoever owns them.
 * - Another filter is another page: what was counted for the last one
 *   leaves the screen at once, and an answer for it that lands late is
 *   dropped.
 * - The same filter built again on every render reads nothing more.
 *
 * Everything below the hook is real - the batch, each part's read, the one
 * request each is (#12710) - and so is the server's code that answers it
 * (HomeOverviewServerStandIn), which puts the filter the request carries in
 * each part's query. Only its database stands in: it counts what the filter
 * in each read matches. A read of a part is recorded as its list (its count
 * reads the same query, beside it), a total as its count. The app's live
 * connection is faked where Home asks for it (LiveConnection).
 */

interface Subscription {
  modelName: string;
  eventType: string;
  onEvent: (modelId: unknown) => void;
  isStopped: boolean;
}

interface ListenRequest {
  modelType: { new (): { tableName: string } };
  eventType: string;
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
  HOME_OVERVIEW_STALE_AFTER_MS,
  UseHomeOverviewResult,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Home/UseHomeOverview";
import { HomeOverviewData } from "../../../../App/FeatureSet/Dashboard/src/Components/Home/HomeOverviewData";
import ModelListCache from "../../../UI/Utils/ModelListCache";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AlertState from "../../../Models/DatabaseModels/AlertState";
import IncidentState from "../../../Models/DatabaseModels/IncidentState";
import ScheduledMaintenanceState from "../../../Models/DatabaseModels/ScheduledMaintenanceState";
import OwnedBy, {
  OWNED_BY_QUERY_KEY,
  OwnedByMatch,
} from "../../../Types/BaseDatabase/OwnedBy";
import ObjectID from "../../../Types/ObjectID";
import {
  HomeOverviewServerStandIn,
  HomeOverviewTableRead,
  standInForHomeOverviewServer,
} from "../../Helpers/HomeOverviewServerStandIn";

const PROJECT_ID: string = "65f00000000000000000dddd";
const SRE_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000c0001";
const PAYMENTS_TEAM_ID: string = "0193a1b2-3c4d-4e5f-8a9b-0000000c0002";

const SRE: OwnedBy = new OwnedBy({ teamIds: [SRE_TEAM_ID] });
const PAYMENTS: OwnedBy = new OwnedBy({ teamIds: [PAYMENTS_TEAM_ID] });
const NOBODY: OwnedBy = new OwnedBy({ match: OwnedByMatch.NoOwner });

// The five parts, by the table each one lists.
type Part =
  | "Incident"
  | "Alert"
  | "Monitor"
  | "ScheduledMaintenance"
  | "ServiceLevelObjective";

const PARTS: ReadonlyArray<Part> = [
  "Incident",
  "Alert",
  "Monitor",
  "ScheduledMaintenance",
  "ServiceLevelObjective",
];

type Counts = Record<Part, number>;

/*
 * What the server holds: each part's number for the whole project and for
 * each filter (by its string form), and the project's two totals.
 */
interface Server {
  counts: Map<string, Counts>;
  totalMonitors: number;
  totalSlos: number;
}

let server: Server;

/*
 * One read of the database, and the owner filter its query carried ("" for
 * none): a part's rows ("list", its count reads the same query beside it),
 * or a total ("count").
 */
interface Request {
  table: string;
  kind: "list" | "count";
  owners: string;
}

let requests: Array<Request> = [];
// The requests the Dashboard sent, as the server read them.
let standIn: HomeOverviewServerStandIn;
// A read held mid-flight by a test, released when it says.
let holdNext: ((table: string) => boolean) | null = null;
let held: Array<() => void> = [];

function stateOf<T extends BaseModel>(
  modelType: { new (id?: ObjectID): T },
  id: string,
  values: Record<string, unknown>,
): T {
  return Object.assign(new modelType(new ObjectID(id)), values);
}

const STATES: Record<string, Array<BaseModel>> = {
  IncidentState: [
    stateOf(IncidentState, "65f0000000000000000d0001", {
      order: 1,
      isResolvedState: false,
    }),
    stateOf(IncidentState, "65f0000000000000000d0002", {
      order: 2,
      isResolvedState: true,
    }),
  ],
  AlertState: [
    stateOf(AlertState, "65f0000000000000000e0001", {
      order: 1,
      isResolvedState: false,
    }),
    stateOf(AlertState, "65f0000000000000000e0002", {
      order: 2,
      isResolvedState: true,
    }),
  ],
  ScheduledMaintenanceState: [
    stateOf(ScheduledMaintenanceState, "65f0000000000000000f0001", {
      order: 1,
      isScheduledState: true,
    }),
    stateOf(ScheduledMaintenanceState, "65f0000000000000000f0002", {
      order: 2,
      isOngoingState: true,
    }),
    stateOf(ScheduledMaintenanceState, "65f0000000000000000f0003", {
      order: 3,
      isEndedState: true,
    }),
  ],
};

function ownersIn(query: unknown): string {
  const owners: unknown = (query as Record<string, unknown> | undefined)?.[
    OWNED_BY_QUERY_KEY
  ];

  return owners instanceof OwnedBy ? owners.toString() : "";
}

function countOf(table: string, owners: string): number {
  const counts: Counts | undefined = server.counts.get(owners);

  return counts ? counts[table as Part] || 0 : 0;
}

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

// What the server holds when asked: a held answer is the one it had then.
async function answer<T>(table: string, value: () => T): Promise<T> {
  const result: T = value();

  if (holdNext && holdNext(table)) {
    holdNext = null;
    await new Promise<void>((resolve: () => void) => {
      held.push(resolve);
    });
  }

  return result;
}

function hear(modelName: string, eventType: string): void {
  for (const subscription of subscriptions) {
    if (
      !subscription.isStopped &&
      subscription.modelName === modelName &&
      subscription.eventType === eventType
    ) {
      subscription.onEvent("7b3b1548-23cd-46ab-8359-280eb34362af");
    }
  }
}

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

// The filter Home is given, as the page hands it: built again on each render.
interface Props {
  filter: OwnedBy | null;
}

interface Mounted {
  result: { current: UseHomeOverviewResult };
  rerender: (props: Props) => Promise<void>;
}

async function mountHome(filter: OwnedBy | null): Promise<Mounted> {
  let rendered: {
    result: { current: UseHomeOverviewResult };
    rerender: (props: Props) => void;
  } | null = null;

  await act(async (): Promise<void> => {
    rendered = renderHook(
      (props: Props): UseHomeOverviewResult => {
        return useHomeOverview(
          new ObjectID(PROJECT_ID),
          [],
          props.filter ? OwnedBy.fromJSON(props.filter.toJSON()) : null,
        );
      },
      { initialProps: { filter: filter } },
    );
  });

  await settle();

  const mounted: {
    result: { current: UseHomeOverviewResult };
    rerender: (props: Props) => void;
  } = rendered as unknown as {
    result: { current: UseHomeOverviewResult };
    rerender: (props: Props) => void;
  };

  return {
    result: mounted.result,
    rerender: async (props: Props): Promise<void> => {
      await act(async (): Promise<void> => {
        mounted.rerender(props);
        await Promise.resolve();
      });
      await settle();
    },
  };
}

// The requests sent after the first `mark` of them.
function sentAfter(mark: number): Array<Request> {
  return requests.slice(mark);
}

function shown(mounted: Mounted): HomeOverviewData {
  const data: HomeOverviewData | null = mounted.result.current.data;
  expect(data).not.toBeNull();
  return data as HomeOverviewData;
}

function numbersShown(mounted: Mounted): Counts {
  const data: HomeOverviewData = shown(mounted);

  return {
    Incident: data.activeIncidents.count,
    Alert: data.activeAlerts.count,
    Monitor: data.notOperationalMonitors.count,
    ScheduledMaintenance: data.ongoingMaintenance.count,
    ServiceLevelObjective: data.slosNeedingAttention.count,
  };
}

function countsFor(filter: OwnedBy | null): Counts {
  return server.counts.get(filter ? filter.toString() : "") as Counts;
}

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(new Date("2026-12-04T09:00:00.000Z"));
  subscriptions.length = 0;
  requests = [];
  held = [];
  holdNext = null;
  visibility = "visible";
  ModelListCache.invalidate();

  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: (): DocumentVisibilityState => {
      return visibility;
    },
  });

  server = {
    counts: new Map<string, Counts>([
      [
        "",
        {
          Incident: 6,
          Alert: 5,
          Monitor: 4,
          ScheduledMaintenance: 2,
          ServiceLevelObjective: 3,
        },
      ],
      [
        SRE.toString(),
        {
          Incident: 2,
          Alert: 1,
          Monitor: 1,
          ScheduledMaintenance: 1,
          ServiceLevelObjective: 0,
        },
      ],
      [
        PAYMENTS.toString(),
        {
          Incident: 1,
          Alert: 0,
          Monitor: 2,
          ScheduledMaintenance: 0,
          ServiceLevelObjective: 1,
        },
      ],
      [
        NOBODY.toString(),
        {
          Incident: 3,
          Alert: 4,
          Monitor: 1,
          ScheduledMaintenance: 1,
          ServiceLevelObjective: 2,
        },
      ],
    ]),
    totalMonitors: 40,
    totalSlos: 6,
  };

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
      const owners: string = ownersIn(read.query);
      requests.push({ table: table, kind: "list", owners: owners });

      return answer<Array<BaseModel>>(table, (): Array<BaseModel> => {
        return rowsOf(read.modelType, countOf(table, owners), read.limit || 5);
      });
    },
    countBy: (read: HomeOverviewTableRead): Promise<number> | number => {
      const table: string = new read.modelType().tableName || "";
      const owners: string = ownersIn(read.query);
      // A total reads every monitor or SLO; a part, those with a problem.
      const isTotal: boolean =
        (table === "Monitor" &&
          read.query["currentMonitorStatus"] === undefined) ||
        (table === "ServiceLevelObjective" &&
          read.query["sloStatus"] === undefined);

      if (!isTotal) {
        // A part's count: beside its list, which stands for both.
        return countOf(table, owners);
      }

      requests.push({ table: table, kind: "count", owners: owners });

      return answer<number>(table, (): number => {
        return table === "Monitor" ? server.totalMonitors : server.totalSlos;
      });
    },
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
  jest.useRealTimers();
});

describe("filtered by owner, a change reads its part narrowed to the filter", () => {
  test.each(
    PARTS.map((part: Part): [Part] => {
      return [part];
    }),
  )(
    "%s: one read, with the filter, and the filter's number on screen - never the project's",
    async (part: Part) => {
      const mounted: Mounted = await mountHome(SRE);
      expect(numbersShown(mounted)).toEqual(countsFor(SRE));

      // It moved for the team and for the project; Home hears it changed.
      countsFor(SRE)[part] += 2;
      countsFor(null)[part] += 7;
      const mark: number = requests.length;

      await announce(part, "Update");

      expect(sentAfter(mark)).toEqual([
        { table: part, kind: "list", owners: SRE.toString() },
      ]);
      expect(numbersShown(mounted)).toEqual(countsFor(SRE));
      expect(mounted.result.current.isRefreshing).toBe(false);
    },
  );

  test("a record with no owners is followed by a Home filtered to them", async () => {
    const mounted: Mounted = await mountHome(NOBODY);
    countsFor(NOBODY).Incident = 5;
    const mark: number = requests.length;

    await announce("Incident", "Create");

    expect(sentAfter(mark)).toEqual([
      { table: "Incident", kind: "list", owners: NOBODY.toString() },
    ]);
    expect(numbersShown(mounted).Incident).toBe(5);
  });

  test("the totals a change reads stay the project's", async () => {
    // None yet: a change of monitors reads their total with the part.
    server.totalMonitors = 0;
    const mounted: Mounted = await mountHome(SRE);
    expect(shown(mounted).totalMonitors).toBe(0);

    server.totalMonitors = 1;
    countsFor(SRE).Monitor = 1;
    const mark: number = requests.length;

    await announce("Monitor", "Create");

    expect(sentAfter(mark)).toEqual(
      expect.arrayContaining([
        { table: "Monitor", kind: "list", owners: SRE.toString() },
        { table: "Monitor", kind: "count", owners: "" },
      ]),
    );
    expect(sentAfter(mark)).toHaveLength(2);
    expect(shown(mounted).totalMonitors).toBe(1);
  });
});

// The owner tables that announce an owner added or taken off, and their part.
const OWNER_TABLES: ReadonlyArray<[string, Part]> = [
  ["IncidentOwnerUser", "Incident"],
  ["IncidentOwnerTeam", "Incident"],
  ["AlertOwnerUser", "Alert"],
  ["AlertOwnerTeam", "Alert"],
];

// The tables Home listens to now, each once.
function listenedTo(): Array<string> {
  return [
    ...new Set(
      subscriptions
        .filter((subscription: Subscription): boolean => {
          return !subscription.isStopped;
        })
        .map((subscription: Subscription): string => {
          return subscription.modelName;
        }),
    ),
  ].sort();
}

describe("filtered by owner, an owner added or taken off reads its part", () => {
  test.each(
    OWNER_TABLES.flatMap(
      ([table, part]: [string, Part]): Array<[string, string, Part]> => {
        return [
          [table, "Create", part],
          [table, "Delete", part],
        ];
      },
    ),
  )(
    "%s %s: one read of the %s, with the filter, and the filter's number on screen",
    async (table: string, eventType: string, part: Part) => {
      const mounted: Mounted = await mountHome(SRE);

      // The team now owns one more of them, or one fewer; the record did not change.
      countsFor(SRE)[part] += eventType === "Create" ? 1 : -1;
      const mark: number = requests.length;

      await announce(table, eventType);

      expect(sentAfter(mark)).toEqual([
        { table: part, kind: "list", owners: SRE.toString() },
      ]);
      expect(numbersShown(mounted)).toEqual(countsFor(SRE));
      expect(mounted.result.current.isRefreshing).toBe(false);
    },
  );

  test("only the owner tables that announce their changes are listened to, beside the five kinds", async () => {
    await mountHome(SRE);

    expect(listenedTo()).toEqual(
      [
        ...PARTS,
        ...OWNER_TABLES.map(([table]: [string, Part]): string => {
          return table;
        }),
      ].sort(),
    );
  });

  test("an incident and its owners changing together read the part at once, then once more at the part's pace", async () => {
    const mounted: Mounted = await mountHome(SRE);

    // Opened, then given the team as its owner a moment later.
    const mark: number = requests.length;
    await announce("Incident", "Create");
    countsFor(SRE).Incident += 1;
    await announce("IncidentOwnerTeam", "Create");

    expect(sentAfter(mark)).toEqual([
      { table: "Incident", kind: "list", owners: SRE.toString() },
    ]);

    await advance(HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS);

    expect(sentAfter(mark)).toEqual([
      { table: "Incident", kind: "list", owners: SRE.toString() },
      { table: "Incident", kind: "list", owners: SRE.toString() },
    ]);
    expect(numbersShown(mounted).Incident).toBe(countsFor(SRE).Incident);
  });

  test("not filtered, owners are not listened to: an owner added or taken off reads nothing", async () => {
    await mountHome(null);

    expect(listenedTo()).toEqual([...PARTS].sort());

    const mark: number = requests.length;

    for (const [table] of OWNER_TABLES) {
      await announce(table, "Create");
      await announce(table, "Delete");
    }

    expect(sentAfter(mark)).toEqual([]);
  });

  test("a filter set starts listening to owners, and Clear all stops it", async () => {
    const mounted: Mounted = await mountHome(null);

    await mounted.rerender({ filter: SRE });

    expect(listenedTo()).toEqual(
      [
        ...PARTS,
        ...OWNER_TABLES.map(([table]: [string, Part]): string => {
          return table;
        }),
      ].sort(),
    );

    countsFor(SRE).Alert += 1;
    const filtered: number = requests.length;
    await announce("AlertOwnerUser", "Create");

    expect(sentAfter(filtered)).toEqual([
      { table: "Alert", kind: "list", owners: SRE.toString() },
    ]);
    expect(numbersShown(mounted).Alert).toBe(countsFor(SRE).Alert);

    await mounted.rerender({ filter: null });

    expect(listenedTo()).toEqual([...PARTS].sort());

    const cleared: number = requests.length;
    await announce("AlertOwnerUser", "Delete");
    await advance(HOME_OVERVIEW_LIVE_MIN_INTERVAL_IN_MS);

    expect(sentAfter(cleared)).toEqual([]);
  });

  test("another filter keeps listening to owners, and reads for the filter on show", async () => {
    const mounted: Mounted = await mountHome(SRE);
    const listened: Array<string> = listenedTo();

    await mounted.rerender({ filter: PAYMENTS });

    expect(listenedTo()).toEqual(listened);

    countsFor(PAYMENTS).Incident += 2;
    const mark: number = requests.length;
    await announce("IncidentOwnerUser", "Create");

    expect(sentAfter(mark)).toEqual([
      { table: "Incident", kind: "list", owners: PAYMENTS.toString() },
    ]);
    expect(numbersShown(mounted)).toEqual(countsFor(PAYMENTS));
  });
});

describe("every other read carries the filter too", () => {
  test("the first load: each part's list, and the totals without it", async () => {
    await mountHome(SRE);

    // One request, which carries the filter as a list's query does.
    expect(standIn.requests).toHaveLength(1);
    expect(standIn.requests[0]!.owners).toEqual(SRE.toJSON());

    const parts: Array<Request> = requests.filter(
      (request: Request): boolean => {
        return PARTS.includes(request.table as Part) && request.kind === "list";
      },
    );

    expect(
      parts.map((request: Request): string => {
        return request.table;
      }),
    ).toEqual(expect.arrayContaining([...PARTS]));
    expect(parts).toHaveLength(PARTS.length);

    for (const request of parts) {
      expect(request.owners).toBe(SRE.toString());
    }

    for (const request of requests.filter((request: Request): boolean => {
      return request.kind === "count";
    })) {
      expect(request.owners).toBe("");
    }
  });

  test("Refresh reads the batch again, filtered", async () => {
    const mounted: Mounted = await mountHome(SRE);
    countsFor(SRE).Alert = 4;
    const mark: number = requests.length;

    await act(async (): Promise<void> => {
      mounted.result.current.refresh();
      await Promise.resolve();
    });
    await settle();

    const lists: Array<Request> = sentAfter(mark).filter(
      (request: Request): boolean => {
        return PARTS.includes(request.table as Part);
      },
    );

    expect(lists.length).toBeGreaterThanOrEqual(PARTS.length);

    for (const request of lists) {
      expect(request.owners).toBe(
        request.kind === "count" ? "" : SRE.toString(),
      );
    }

    expect(numbersShown(mounted).Alert).toBe(4);
  });

  test("a tab looked at again after a minute reads the batch, filtered", async () => {
    const mounted: Mounted = await mountHome(SRE);
    await setVisibility("hidden");
    countsFor(SRE).Incident = 9;
    countsFor(null).Incident = 30;
    await advance(HOME_OVERVIEW_STALE_AFTER_MS + 1000);
    const mark: number = requests.length;

    await setVisibility("visible");

    const incidentReads: Array<Request> = sentAfter(mark).filter(
      (request: Request): boolean => {
        return request.table === "Incident";
      },
    );

    expect(incidentReads).toEqual([
      { table: "Incident", kind: "list", owners: SRE.toString() },
    ]);
    expect(numbersShown(mounted).Incident).toBe(9);
  });
});

describe("another filter is another page", () => {
  test("what was counted for the last one leaves the screen at once, and the new one is read", async () => {
    const mounted: Mounted = await mountHome(SRE);
    expect(numbersShown(mounted)).toEqual(countsFor(SRE));

    // The next batch's incidents are held, so the page is caught mid-read.
    holdNext = (table: string): boolean => {
      return table === "Incident";
    };
    const mark: number = requests.length;

    await mounted.rerender({ filter: PAYMENTS });

    expect(mounted.result.current.data).toBeNull();
    expect(mounted.result.current.isLoading).toBe(true);

    held.shift()!();
    await settle();

    expect(numbersShown(mounted)).toEqual(countsFor(PAYMENTS));

    for (const request of sentAfter(mark).filter(
      (request: Request): boolean => {
        return PARTS.includes(request.table as Part) && request.kind === "list";
      },
    )) {
      expect(request.owners).toBe(PAYMENTS.toString());
    }
  });

  test("a part read for the last filter that lands after the change is dropped", async () => {
    const mounted: Mounted = await mountHome(SRE);

    // The team's incidents moved; the read that follows is held.
    countsFor(SRE).Incident = 9;
    holdNext = (table: string): boolean => {
      return table === "Incident";
    };
    await announce("Incident", "Create");
    expect(held).toHaveLength(1);

    await mounted.rerender({ filter: PAYMENTS });
    expect(numbersShown(mounted)).toEqual(countsFor(PAYMENTS));

    // The team's answer lands now: Payments' number stays.
    held.shift()!();
    await settle();

    expect(numbersShown(mounted).Incident).toBe(countsFor(PAYMENTS).Incident);
  });

  test("Clear all reads the project's numbers again, with no filter in any read", async () => {
    const mounted: Mounted = await mountHome(SRE);
    const mark: number = requests.length;

    await mounted.rerender({ filter: null });

    expect(numbersShown(mounted)).toEqual(countsFor(null));

    for (const request of sentAfter(mark)) {
      expect(request.owners).toBe("");
    }
    expect(standIn.requests[standIn.requests.length - 1]!.owners).toBe(
      undefined,
    );

    // And a change after it reads the part for the whole project.
    countsFor(null).Alert = 11;
    const afterClear: number = requests.length;
    await announce("Alert", "Create");

    expect(sentAfter(afterClear)).toEqual([
      { table: "Alert", kind: "list", owners: "" },
    ]);
    expect(numbersShown(mounted).Alert).toBe(11);
  });

  test("the same filter, built again on every render, reads nothing more", async () => {
    const mounted: Mounted = await mountHome(SRE);
    const mark: number = requests.length;

    for (let index: number = 0; index < 5; index++) {
      await mounted.rerender({
        filter: new OwnedBy({ teamIds: [SRE_TEAM_ID] }),
      });
    }

    expect(sentAfter(mark)).toEqual([]);
    expect(numbersShown(mounted)).toEqual(countsFor(SRE));
  });
});
