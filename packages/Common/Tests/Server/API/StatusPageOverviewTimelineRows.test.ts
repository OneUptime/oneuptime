import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import StatusPageAPI, {
  PUBLIC_STATUS_PAGE_CACHE_CONTROL,
} from "../../../Server/API/StatusPageAPI";
import IncidentStateService from "../../../Server/Services/IncidentStateService";
import MonitorGroupService from "../../../Server/Services/MonitorGroupService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import StatusPageGroupService from "../../../Server/Services/StatusPageGroupService";
import StatusPageHistoryChartBarColorRuleService from "../../../Server/Services/StatusPageHistoryChartBarColorRuleService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import StatusPageService from "../../../Server/Services/StatusPageService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { Green, Red } from "../../../Types/BrandColors";
import { JSONArray, JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  UptimeDailyAggregate,
  UptimeDayBucket,
} from "../../../Types/StatusPage/UptimeDailyAggregate";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
import StatusPageOverviewTimelines from "../../../Utils/StatusPage/StatusPageOverviewTimelines";
import { mockRouter } from "./Helpers";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";

/*
 * PasswordHash has a known, pre-existing TS5.9 compile failure under ts-jest
 * (Buffer vs BinaryLike) that breaks every suite whose import graph reaches
 * it. Nothing here touches password hashing; stub the module before the
 * service import graph drags it into compilation.
 */
jest.mock("../../../Server/Utils/PasswordHash", () => {
  return {
    __esModule: true,
    default: class PasswordHashStub {},
  };
});

jest.mock("../../../Server/Utils/Express", () => {
  return {
    getRouter: () => {
      return mockRouter;
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    sendEntityArrayResponse: jest.fn(),
    sendJsonObjectResponse: jest.fn(),
    sendEmptySuccessResponse: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
    setNoCacheHeaders: jest.fn(),
  };
});

/*
 * The overview without its timeline rows (issue #12393).
 *
 * The status page asks for its overview with ?monitorStatusTimelines=false:
 * it draws nothing from the rows - up to 10,000 of them, read from Postgres
 * on every build of the overview, about half a kilobyte of JSON each. The
 * overview every visitor shares is now built without them, and a reader
 * that asks for them - every reader that does not say false, as before - is
 * sent them, read once per overview.
 *
 * Every read is spied on; no database is touched.
 */

const OVERVIEW_ROUTE: string = "/status-page/overview/:statusPageIdOrDomain";
const SUMMARY_ROUTE: string = "/status-page/summary/:statusPageIdOrDomain";

const DAY_MS: number = 24 * 60 * 60 * 1000;
const HISTORY_DAYS: number = 90;

const PROJECT_ID: ObjectID = new ObjectID(
  "72000000-0000-4000-8000-000000000093",
);

const MONITOR_API: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-000000000093",
);
const MONITOR_WEB: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-000000000093",
);
// On the page, but its resource shows neither its history nor its uptime.
const MONITOR_QUIET: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-000000000093",
);

const OPERATIONAL: MonitorStatus = new MonitorStatus();
OPERATIONAL.id = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-000000000093");
OPERATIONAL.name = "Operational";
OPERATIONAL.priority = 1;
OPERATIONAL.color = Green;
OPERATIONAL.isOperationalState = true;

const OFFLINE: MonitorStatus = new MonitorStatus();
OFFLINE.id = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-000000000094");
OFFLINE.name = "Offline";
OFFLINE.priority = 2;
OFFLINE.color = Red;

function monitorResource(data: {
  name: string;
  monitorId: ObjectID;
  showsHistory: boolean;
}): StatusPageResource {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.displayName = data.name;
  resource.monitorId = data.monitorId;
  resource.showUptimePercent = data.showsHistory;
  resource.showStatusHistoryChart = data.showsHistory;
  resource.showCurrentStatus = true;
  resource.uptimePercentPrecision = UptimePrecision.TWO_DECIMAL;
  return resource;
}

// A monitor that flaps: an Offline row and an Operational row, over and over.
function flappingRows(
  monitorId: ObjectID,
  count: number,
): Array<MonitorStatusTimeline> {
  const rows: Array<MonitorStatusTimeline> = [];

  for (let index: number = 0; index < count; index++) {
    const row: MonitorStatusTimeline = new MonitorStatusTimeline();
    const status: MonitorStatus = index % 2 === 0 ? OPERATIONAL : OFFLINE;
    row._id = ObjectID.generate().toString();
    row.monitorId = monitorId;
    row.monitorStatusId = status.id!;
    row.monitorStatus = status;
    row.startsAt = new Date(Date.now() - (index + 1) * 60 * 60 * 1000);

    // The newest row is the one still open.
    if (index > 0) {
      row.endsAt = new Date(Date.now() - index * 60 * 60 * 1000);
    }

    rows.push(row);
  }

  return rows;
}

const ROWS: Array<MonitorStatusTimeline> = [
  ...flappingRows(MONITOR_API, 40),
  ...flappingRows(MONITOR_WEB, 40),
];

// A day bucket for every day of the window, as the server cuts them.
function dayBuckets(startDate: Date, endDate: Date): Array<UptimeDayBucket> {
  const buckets: Array<UptimeDayBucket> = [];

  for (
    let dayStart: number = startDate.getTime();
    dayStart < endDate.getTime();
    dayStart += DAY_MS
  ) {
    const dayEnd: number = Math.min(dayStart + DAY_MS, endDate.getTime());
    const seconds: number = (dayEnd - dayStart) / 1000;

    buckets.push({
      bucketStart: new Date(dayStart),
      bucketEnd: new Date(dayEnd),
      daySeconds: seconds,
      coveredSeconds: seconds,
      statusDurations: [
        { monitorStatusId: OPERATIONAL.id!, seconds: seconds - 60 },
        { monitorStatusId: OFFLINE.id!, seconds: 60 },
      ],
    });
  }

  return buckets;
}

type WindowArgs = {
  monitorIds: Array<ObjectID>;
  startDate: Date;
  endDate: Date;
  timezone?: string | undefined;
};

type Spies = {
  // The page's row: the first read of every build of the overview.
  buildSpy: jest.SpyInstance;
  // The timeline rows.
  rowsSpy: jest.SpyInstance;
  // The monitors' day buckets, cut per zone.
  aggregateSpy: jest.SpyInstance;
};

function mockPage(): Spies {
  const statusPage: StatusPage = new StatusPage();
  statusPage._id = ObjectID.generate().toString();
  statusPage.projectId = PROJECT_ID;
  statusPage.showUptimeHistoryInDays = HISTORY_DAYS;
  statusPage.downtimeMonitorStatuses = [OFFLINE];

  jest
    .spyOn(StatusPageService, "getProjectIdOfStatusPage")
    .mockResolvedValue(PROJECT_ID as never);

  // A page open to everyone.
  (
    jest.spyOn(StatusPageService, "findOneById") as unknown as jest.SpyInstance
  ).mockImplementation(() => {
    const page: StatusPage = new StatusPage();
    page.isPublicStatusPage = true;
    return Promise.resolve(page);
  });

  const buildSpy: jest.SpyInstance = (
    jest.spyOn(StatusPageService, "findOneBy") as unknown as jest.SpyInstance
  ).mockResolvedValue(statusPage as never);

  (
    jest.spyOn(MonitorStatusService, "findBy") as unknown as jest.SpyInstance
  ).mockResolvedValue([OPERATIONAL, OFFLINE] as never);

  (
    jest.spyOn(StatusPageGroupService, "findBy") as unknown as jest.SpyInstance
  ).mockResolvedValue([] as never);

  (
    jest.spyOn(
      StatusPageResourceService,
      "findBy",
    ) as unknown as jest.SpyInstance
  ).mockImplementation(() => {
    return Promise.resolve([
      monitorResource({
        name: "API",
        monitorId: MONITOR_API,
        showsHistory: true,
      }),
      monitorResource({
        name: "Web",
        monitorId: MONITOR_WEB,
        showsHistory: true,
      }),
      monitorResource({
        name: "Quiet",
        monitorId: MONITOR_QUIET,
        showsHistory: false,
      }),
    ]);
  });

  (
    jest.spyOn(
      MonitorGroupService,
      "getMonitorGroupResourcesByGroupIds",
    ) as unknown as jest.SpyInstance
  ).mockResolvedValue({} as never);

  (
    jest.spyOn(
      MonitorGroupService,
      "getCurrentStatusesForMonitorGroups",
    ) as unknown as jest.SpyInstance
  ).mockResolvedValue({} as never);

  const rowsSpy: jest.SpyInstance = (
    jest.spyOn(
      StatusPageService,
      "getMonitorStatusTimelineForStatusPage",
    ) as unknown as jest.SpyInstance
  ).mockResolvedValue(ROWS as never);

  const aggregateSpy: jest.SpyInstance = (
    jest.spyOn(
      StatusPageService,
      "getUptimeDailyAggregateForStatusPage",
    ) as unknown as jest.SpyInstance
  ).mockImplementation((args: unknown) => {
    const request: WindowArgs = args as WindowArgs;
    const aggregate: UptimeDailyAggregate = {
      monitors: request.monitorIds.map((monitorId: ObjectID) => {
        return {
          monitorId: monitorId,
          buckets: dayBuckets(request.startDate, request.endDate),
        };
      }),
      isComplete: true,
      completeFrom: null,
      timezone: request.timezone || "UTC",
    };

    return Promise.resolve(aggregate);
  });

  (
    jest.spyOn(
      StatusPageService,
      "getMonitorGroupUptimeDailyAggregateForStatusPage",
    ) as unknown as jest.SpyInstance
  ).mockImplementation((args: unknown) => {
    return Promise.resolve({
      monitorGroups: [],
      timezone: (args as WindowArgs).timezone || "UTC",
    });
  });

  (
    jest.spyOn(
      IncidentStateService,
      "getUnresolvedIncidentStates",
    ) as unknown as jest.SpyInstance
  ).mockResolvedValue([] as never);

  (
    jest.spyOn(
      StatusPageHistoryChartBarColorRuleService,
      "findBy",
    ) as unknown as jest.SpyInstance
  ).mockResolvedValue([] as never);

  return { buildSpy, rowsSpy, aggregateSpy };
}

// The handler fills its caches on detached promise chains; let them settle.
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, 0);
  });
}

interface Answer {
  payload: JSONObject;
  headers: Record<string, string>;
  next: NextFunction;
}

let statusPageId: string;

async function ask(data: {
  route?: string;
  method: "get" | "post";
  query?: JSONObject;
  body?: JSONObject;
}): Promise<Answer> {
  const req: ExpressRequest = {
    params: { statusPageIdOrDomain: statusPageId },
    body: data.body || {},
    query: data.query || {},
    cookies: {},
    headers: {},
    socket: {},
    ips: [],
  } as unknown as ExpressRequest;
  const headers: Record<string, string> = {};
  const res: ExpressResponse = {
    send: jest.fn(),
    json: jest.fn(),
    setHeader: jest.fn((name: string, value: string) => {
      headers[name.toLowerCase()] = value;
    }),
    getHeader: jest.fn((name: string) => {
      return headers[name.toLowerCase()];
    }),
    removeHeader: jest.fn(),
    status: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;
  const next: NextFunction = jest.fn() as unknown as NextFunction;

  const sent: jest.Mock =
    Response.sendJsonObjectResponse as unknown as jest.Mock;
  const before: number = sent.mock.calls.length;

  await mockRouter
    .match(data.method, data.route || OVERVIEW_ROUTE)
    .handlerFunction(req, res, next);
  await settle();

  expect(next).not.toHaveBeenCalled();
  expect(sent.mock.calls.length).toBe(before + 1);

  return {
    payload: sent.mock.calls[before]![2] as JSONObject,
    headers: headers,
    next: next,
  };
}

// What the status page sends (Overview.tsx).
const AS_THE_STATUS_PAGE_ASKS: JSONObject = {
  timezone: "Europe/Berlin",
  [StatusPageOverviewTimelines.PARAMETER]:
    StatusPageOverviewTimelines.LEAVE_OUT,
};

function withoutRows(payload: JSONObject): JSONObject {
  const rest: JSONObject = { ...payload };
  delete rest["monitorStatusTimelines"];
  return rest;
}

describe("the overview a status page asks for: without its timeline rows (#12393)", () => {
  let api: StatusPageAPI;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    mockRouter.params.length = 0;
    api = new StatusPageAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    StatusPageAPI.clearOverviewResponseCache();
    statusPageId = ObjectID.generate().toString();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("answers the status page's GET without the rows, and never reads them", async () => {
    const spies: Spies = mockPage();

    const answer: Answer = await ask({
      method: "get",
      query: AS_THE_STATUS_PAGE_ASKS,
    });

    expect(answer.payload).not.toHaveProperty("monitorStatusTimelines");
    expect(spies.rowsSpy).not.toHaveBeenCalled();

    // Everything its bars, uptime and statuses come from is there.
    expect(answer.payload).toEqual(
      expect.objectContaining({
        statusPageResources: expect.any(Array),
        monitorStatuses: expect.any(Array),
        uptimeDailyAggregate: expect.any(Object),
        monitorGroupUptimeDailyAggregate: expect.any(Object),
        monitorGroupMergedDowntime: expect.any(Object),
        monitorGroupCurrentStatuses: expect.any(Object),
      }),
    );

    // A day bucket for every day of the window, for each monitor it draws.
    const aggregate: JSONObject = answer.payload[
      "uptimeDailyAggregate"
    ] as JSONObject;
    expect(
      (aggregate["monitors"] as JSONArray).map((monitor: unknown) => {
        return (monitor as JSONObject)["monitorId"];
      }),
    ).toEqual([MONITOR_API.toString(), MONITOR_WEB.toString()]);
    expect(aggregate["timezone"]).toBe("Europe/Berlin");

    // And the page's next refresh reads nothing at all.
    await ask({ method: "get", query: AS_THE_STATUS_PAGE_ASKS });
    expect(spies.buildSpy).toHaveBeenCalledTimes(1);
    expect(spies.aggregateSpy).toHaveBeenCalledTimes(1);
    expect(spies.rowsSpy).not.toHaveBeenCalled();
  });

  it("answers a POST whose body says false without them too", async () => {
    const spies: Spies = mockPage();

    const answer: Answer = await ask({
      method: "post",
      body: { timezone: "Europe/Berlin", monitorStatusTimelines: false },
    });

    expect(answer.payload).not.toHaveProperty("monitorStatusTimelines");
    expect(spies.rowsSpy).not.toHaveBeenCalled();
  });

  it("sends every other reader the rows, as before: a GET or POST that does not say false", async () => {
    const spies: Spies = mockPage();

    for (const request of [
      { method: "get" as const },
      { method: "post" as const },
      { method: "get" as const, query: { timezone: "Europe/Berlin" } },
      { method: "post" as const, body: { timezone: "Europe/Berlin" } },
      {
        method: "get" as const,
        query: { [StatusPageOverviewTimelines.PARAMETER]: "true" },
      },
    ]) {
      const answer: Answer = await ask(request);

      expect({
        request,
        rows: (answer.payload["monitorStatusTimelines"] as JSONArray).length,
      }).toEqual({ request, rows: ROWS.length });
    }

    // Read once, for the overview every reader shares, whatever the zone.
    expect(spies.rowsSpy).toHaveBeenCalledTimes(1);
    expect(spies.buildSpy).toHaveBeenCalledTimes(1);
  });

  it("reads the rows of the monitors whose history or uptime the page shows, over the window of its uptime history", async () => {
    const spies: Spies = mockPage();

    await ask({ method: "get" });

    const rowsRequest: WindowArgs = spies.rowsSpy.mock
      .calls[0]![0] as WindowArgs;
    const aggregateRequest: WindowArgs = spies.aggregateSpy.mock
      .calls[0]![0] as WindowArgs;

    expect(
      rowsRequest.monitorIds.map((monitorId: ObjectID) => {
        return monitorId.toString();
      }),
    ).toEqual([MONITOR_API.toString(), MONITOR_WEB.toString()]);
    expect(rowsRequest.monitorIds).toEqual(aggregateRequest.monitorIds);
    expect(rowsRequest.startDate.getTime()).toBe(
      aggregateRequest.startDate.getTime(),
    );
    expect(rowsRequest.endDate.getTime()).toBe(
      aggregateRequest.endDate.getTime(),
    );
    expect(
      (rowsRequest.endDate.getTime() - rowsRequest.startDate.getTime()) /
        DAY_MS,
    ).toBeCloseTo(HISTORY_DAYS, 2);
  });

  it("is the same overview with the rows or without them, built once for both", async () => {
    const spies: Spies = mockPage();

    const forThePage: Answer = await ask({
      method: "get",
      query: AS_THE_STATUS_PAGE_ASKS,
    });
    const forAReader: Answer = await ask({
      method: "get",
      query: { timezone: "Europe/Berlin" },
    });

    expect(withoutRows(forAReader.payload)).toEqual(forThePage.payload);
    expect(forAReader.payload["monitorStatusTimelines"]).toHaveLength(
      ROWS.length,
    );

    // One build of the overview, one cut of its history, one read of its rows.
    expect(spies.buildSpy).toHaveBeenCalledTimes(1);
    expect(spies.aggregateSpy).toHaveBeenCalledTimes(1);
    expect(spies.rowsSpy).toHaveBeenCalledTimes(1);

    // The page's own answer is smaller by every byte of the rows.
    expect(
      JSON.stringify(forAReader.payload).length -
        JSON.stringify(forThePage.payload).length,
    ).toBeGreaterThan(
      JSON.stringify(forAReader.payload["monitorStatusTimelines"]).length,
    );
  });

  it("gives each answer its own ETag, both kept by any cache for a page open to everyone", async () => {
    mockPage();

    const forThePage: Answer = await ask({
      method: "get",
      query: AS_THE_STATUS_PAGE_ASKS,
    });
    const forAReader: Answer = await ask({
      method: "get",
      query: { timezone: "Europe/Berlin" },
    });

    expect(forThePage.headers["etag"]).toBeDefined();
    expect(forAReader.headers["etag"]).toBeDefined();
    expect(forThePage.headers["etag"]).not.toBe(forAReader.headers["etag"]);

    for (const answer of [forThePage, forAReader]) {
      expect(answer.headers["cache-control"]).toBe(
        PUBLIC_STATUS_PAGE_CACHE_CONTROL,
      );
    }

    // And the same answer again, with the same ETag.
    const again: Answer = await ask({
      method: "get",
      query: AS_THE_STATUS_PAGE_ASKS,
    });
    expect(again.payload).toBe(forThePage.payload);
    expect(again.headers["etag"]).toBe(forThePage.headers["etag"]);
  });

  it("the summary reads no rows", async () => {
    const spies: Spies = mockPage();

    await ask({ method: "get", route: SUMMARY_ROUTE });
    await ask({ method: "post", route: SUMMARY_ROUTE });

    expect(spies.rowsSpy).not.toHaveBeenCalled();
  });

  it("buildOverviewResponse sends them unless told false, as the route does", async () => {
    const spies: Spies = mockPage();
    const id: ObjectID = new ObjectID(statusPageId);

    const full: JSONObject = await api.buildOverviewResponse(id);
    expect(full["monitorStatusTimelines"]).toHaveLength(ROWS.length);
    expect(spies.rowsSpy).toHaveBeenCalledTimes(1);

    const lean: JSONObject = await api.buildOverviewResponse(id, {
      withMonitorStatusTimelines: false,
    });
    expect(lean).not.toHaveProperty("monitorStatusTimelines");
    expect(spies.rowsSpy).toHaveBeenCalledTimes(1);
  });
});
