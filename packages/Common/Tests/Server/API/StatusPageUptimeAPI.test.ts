import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "../../../Models/DatabaseModels/MonitorStatusTimeline";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import StatusPageAPI from "../../../Server/API/StatusPageAPI";
import StatusPageService from "../../../Server/Services/StatusPageService";
import { MergedDowntimeTotals } from "../../../Server/Services/MonitorStatusTimelineService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { Green, Red } from "../../../Types/BrandColors";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  UptimeDailyAggregate,
  UptimeDayBucket,
} from "../../../Types/StatusPage/UptimeDailyAggregate";
import UptimePrecision from "../../../Types/StatusPage/UptimePrecision";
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
 * POST /status-page-api/uptime/:statusPageId, driven through its handler.
 *
 * The page's timeline rows arrive under one 10,000 row cap across every
 * monitor on the page, newest first. On a page with a flapping monitor that
 * is the last few days of the range, so a monitor resource is measured from
 * the uncapped day aggregate instead, and a monitor group from its uncapped
 * merged downtime. These tests pin that the handler hands both on: the utils
 * it calls have their own tests, but they cannot see whether the endpoint
 * uses them at all.
 *
 * All reads are spied on - no database is touched.
 */

const UPTIME_ROUTE: string = "/status-page/uptime/:statusPageId";

const DAY_SECONDS: number = 86400;

const START_DATE: string = "2026-06-02T00:00:00.000Z";
const END_DATE: string = "2026-08-01T00:00:00.000Z";

const MONITOR: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const GROUP_MONITOR: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const UNRECORDED_MONITOR: ObjectID = new ObjectID(
  "33333333-3333-4333-8333-333333333333",
);
const MONITOR_GROUP: ObjectID = new ObjectID(
  "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
);

const OPERATIONAL: MonitorStatus = new MonitorStatus();
OPERATIONAL.id = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
OPERATIONAL.name = "Operational";
OPERATIONAL.priority = 1;
OPERATIONAL.color = Green;

const OFFLINE: MonitorStatus = new MonitorStatus();
OFFLINE.id = new ObjectID("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb");
OFFLINE.name = "Offline";
OFFLINE.priority = 2;
OFFLINE.color = Red;

/*
 * Sixty days of buckets, five minutes Offline a day for the first 55 and one
 * minute a day for the last five: 99.6759...% up.
 */
function bucketsForSixtyDays(): Array<UptimeDayBucket> {
  const buckets: Array<UptimeDayBucket> = [];

  for (let index: number = 0; index < 60; index++) {
    const offline: number = index < 55 ? 300 : 60;
    const bucketStart: Date = new Date(
      new Date(START_DATE).getTime() + index * DAY_SECONDS * 1000,
    );

    buckets.push({
      bucketStart: bucketStart,
      bucketEnd: new Date(bucketStart.getTime() + DAY_SECONDS * 1000),
      daySeconds: DAY_SECONDS,
      coveredSeconds: DAY_SECONDS,
      statusDurations: [
        { monitorStatusId: OPERATIONAL.id!, seconds: DAY_SECONDS - offline },
        { monitorStatusId: OFFLINE.id!, seconds: offline },
      ],
    });
  }

  return buckets;
}

function row(data: {
  monitorId: ObjectID;
  status: MonitorStatus;
  startsAt: string;
  endsAt?: string | undefined;
}): MonitorStatusTimeline {
  const item: MonitorStatusTimeline = new MonitorStatusTimeline();
  item.monitorId = data.monitorId;
  item.monitorStatus = data.status;
  item.startsAt = new Date(data.startsAt);

  if (data.endsAt) {
    item.endsAt = new Date(data.endsAt);
  }

  return item;
}

/*
 * What survives the cap for a monitor: its last minute-long outage and the
 * open row after it. Measured alone, that is 60 s down in the 43,200 s from
 * the outage to the end of the range: 99.86%.
 */
function cappedRows(monitorId: ObjectID): Array<MonitorStatusTimeline> {
  return [
    row({
      monitorId: monitorId,
      status: OFFLINE,
      startsAt: "2026-07-31T12:00:00.000Z",
      endsAt: "2026-07-31T12:01:00.000Z",
    }),
    row({
      monitorId: monitorId,
      status: OPERATIONAL,
      startsAt: "2026-07-31T12:01:00.000Z",
    }),
  ];
}

function monitorResource(data: {
  name: string;
  monitorId: ObjectID;
  showUptimePercent?: boolean | undefined;
}): StatusPageResource {
  const monitor: Monitor = new Monitor();
  monitor._id = data.monitorId.toString();
  monitor.currentMonitorStatusId = OPERATIONAL.id!;

  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.displayName = data.name;
  resource.monitor = monitor;
  resource.monitorId = data.monitorId;
  resource.showUptimePercent = data.showUptimePercent ?? true;
  resource.uptimePercentPrecision = UptimePrecision.TWO_DECIMAL;
  return resource;
}

function monitorGroupResource(data?: {
  name?: string | undefined;
  showUptimePercent?: boolean | undefined;
}): StatusPageResource {
  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.displayName = data?.name || "Edge";
  resource.monitorGroupId = MONITOR_GROUP;
  resource.showUptimePercent = data?.showUptimePercent ?? true;
  resource.uptimePercentPrecision = UptimePrecision.TWO_DECIMAL;
  return resource;
}

/*
 * The group's monitor over the whole range, as the merged query measures
 * it: the same 280 minutes in sixty days as the buckets, 99.6759...% up.
 */
const MERGED_OVER_SIXTY_DAYS: MergedDowntimeTotals = {
  coveredSeconds: 60 * DAY_SECONDS,
  downtimeSeconds: 55 * 300 + 5 * 60,
};

function mockMergedDowntime(
  merged: MergedDowntimeTotals = MERGED_OVER_SIXTY_DAYS,
): ReturnType<typeof jest.spyOn> {
  return jest
    .spyOn(StatusPageService, "getMergedDowntimeForStatusPage")
    .mockResolvedValue(merged) as ReturnType<typeof jest.spyOn>;
}

// Every row of the page's monitors in the range, as the cap left them.
function pageRows(): Array<MonitorStatusTimeline> {
  return [
    ...cappedRows(MONITOR),
    ...cappedRows(GROUP_MONITOR),
    ...cappedRows(UNRECORDED_MONITOR),
  ];
}

/*
 * The read of the rows of some of the page's monitors
 * (StatusPageService.getMonitorStatusTimelineForStatusPage): those of the
 * monitors asked for.
 */
function mockRowRead(): ReturnType<typeof jest.spyOn> {
  return jest
    .spyOn(StatusPageService, "getMonitorStatusTimelineForStatusPage")
    .mockImplementation(
      async (data: {
        monitorIds: Array<ObjectID>;
      }): Promise<Array<MonitorStatusTimeline>> => {
        const asked: Set<string> = new Set<string>(
          data.monitorIds.map((monitorId: ObjectID): string => {
            return monitorId.toString();
          }),
        );

        return pageRows().filter((item: MonitorStatusTimeline): boolean => {
          return asked.has(item.monitorId!.toString());
        });
      },
    ) as ReturnType<typeof jest.spyOn>;
}

// The day aggregate of the sixty days: no day for the monitor nothing has recorded.
function aggregateOfSixtyDays(): UptimeDailyAggregate {
  return {
    monitors: [
      { monitorId: MONITOR, buckets: bucketsForSixtyDays() },
      { monitorId: GROUP_MONITOR, buckets: bucketsForSixtyDays() },
    ],
    isComplete: true,
    completeFrom: null,
    timezone: "UTC",
  };
}

function mockPage(options?: {
  uptimeDailyAggregate?: UptimeDailyAggregate | undefined;
}): void {
  const statusPage: StatusPage = new StatusPage();
  statusPage.downtimeMonitorStatuses = [OFFLINE];

  const uptimeDailyAggregate: UptimeDailyAggregate =
    options?.uptimeDailyAggregate || aggregateOfSixtyDays();

  jest
    .spyOn(StatusPageAPI.prototype, "checkHasReadAccess")
    .mockResolvedValue({ isOpenToEveryone: true });

  jest
    .spyOn(StatusPageAPI.prototype, "getStatusPageResourcesAndTimelines")
    .mockImplementation(
      async (data: { includeMonitorStatusTimelines?: boolean | undefined }) => {
        return {
          statusPageResources: [
            monitorResource({ name: "lp.chainflip.io", monitorId: MONITOR }),
            monitorGroupResource(),
            monitorResource({
              name: "New monitor",
              monitorId: UNRECORDED_MONITOR,
            }),
            monitorResource({
              name: "Hidden uptime",
              monitorId: MONITOR,
              showUptimePercent: false,
            }),
            monitorGroupResource({ name: "Edge again" }),
            monitorGroupResource({
              name: "Hidden group uptime",
              showUptimePercent: false,
            }),
          ],
          monitorStatuses: [OPERATIONAL, OFFLINE],
          // As the reader answers: none of the rows when it is asked for none.
          monitorStatusTimelines:
            data.includeMonitorStatusTimelines === false ? [] : pageRows(),
          uptimeDailyAggregate: uptimeDailyAggregate,
          monitorGroupCurrentStatuses: {},
          notMonitoredResourceIds: [],
          notMonitoredYetResourceIds: [],
          statusPageGroups: [],
          statusPage: statusPage,
          monitorsOnStatusPage: [MONITOR, GROUP_MONITOR, UNRECORDED_MONITOR],
          /*
           * The monitors the page shows a history or an uptime for: every one
           * here. The uptime endpoint does not read it; it reads each
           * resource's own switches.
           */
          monitorsOnStatusPageForTimeline: [
            MONITOR,
            GROUP_MONITOR,
            UNRECORDED_MONITOR,
          ],
          monitorsInGroup: {
            [MONITOR_GROUP.toString()]: [GROUP_MONITOR],
          },
          startDateForMonitorTimeline: new Date(START_DATE),
          endDateForMonitorTimeline: new Date(END_DATE),
        };
      },
    );

  mockMergedDowntime();
  mockRowRead();
}

async function uptimeByResourceName(range?: {
  startDate: string;
  endDate: string;
}): Promise<Record<string, number | null>> {
  const req: ExpressRequest = {
    params: {
      statusPageId: ObjectID.generate().toString(),
    },
    body: {
      startDate: range?.startDate || START_DATE,
      endDate: range?.endDate || END_DATE,
    },
    query: {},
    cookies: {},
    headers: {},
    socket: {},
    ips: [],
  } as unknown as ExpressRequest;

  const res: ExpressResponse = {
    send: jest.fn(),
    json: jest.fn(),
    setHeader: jest.fn(),
    status: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;

  const next: NextFunction = jest.fn() as unknown as NextFunction;

  await mockRouter.match("post", UPTIME_ROUTE).handlerFunction(req, res, next);

  expect(next).not.toHaveBeenCalled();

  const calls: Array<Array<unknown>> = (
    Response.sendJsonObjectResponse as unknown as jest.Mock
  ).mock.calls as Array<Array<unknown>>;

  expect(calls).toHaveLength(1);

  const payload: JSONObject = calls[0]![2] as JSONObject;

  const uptimes: Record<string, number | null> = {};

  for (const resourceUptime of payload[
    "statusPageResourceUptimes"
  ] as Array<JSONObject>) {
    uptimes[resourceUptime["statusPageResourceName"] as string] =
      resourceUptime["uptimePercent"] as number | null;
  }

  return uptimes;
}

describe("POST /status-page-api/uptime/:statusPageId", () => {
  beforeAll(() => {
    mockRouter.routes.length = 0;
    new StatusPageAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    mockPage();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("measures a monitor resource over the whole range, not the rows the cap left", async () => {
    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    // the capped rows alone say 99.86%.
    expect(uptimes["lp.chainflip.io"]).toBe(99.67);
  });

  it("measures a monitor group from its merged downtime, not the rows the cap left", async () => {
    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    // the capped rows alone say 99.86%.
    expect(uptimes["Edge"]).toBe(99.67);
    expect(uptimes["Edge again"]).toBe(99.67);
  });

  it("asks once per set of monitors, over the requested range and the page's downtime statuses", async () => {
    const mergedSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      StatusPageService,
      "getMergedDowntimeForStatusPage",
    ) as ReturnType<typeof jest.spyOn>;

    await uptimeByResourceName();

    // Edge and Edge again share a monitor group; the hidden one asks nothing.
    expect(mergedSpy).toHaveBeenCalledTimes(1);

    const request: {
      monitorIds: Array<ObjectID>;
      downtimeMonitorStatusIds: Array<ObjectID | string>;
      startDate: Date;
      endDate: Date;
    } = mergedSpy.mock.calls[0]![0] as {
      monitorIds: Array<ObjectID>;
      downtimeMonitorStatusIds: Array<ObjectID | string>;
      startDate: Date;
      endDate: Date;
    };

    expect(
      request.monitorIds.map((monitorId: ObjectID) => {
        return monitorId.toString();
      }),
    ).toEqual([GROUP_MONITOR.toString()]);
    expect(
      request.downtimeMonitorStatusIds.map((id: ObjectID | string) => {
        return id.toString();
      }),
    ).toEqual([OFFLINE.id!.toString()]);
    expect(request.startDate).toEqual(new Date(START_DATE));
    expect(request.endDate).toEqual(new Date(END_DATE));
  });

  it("sends no uptime for a monitor group with nothing recorded, not the 100% its rows read (issue #8960)", async () => {
    /*
     * Merged and nothing recorded: its monitors not checked yet, or off the
     * whole range. Its rows hold that time, which they read as up.
     */
    mockMergedDowntime({ coveredSeconds: 0, downtimeSeconds: 0 });

    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    expect(uptimes["Edge"]).toBeNull();
    expect(uptimes["Edge again"]).toBeNull();
    // A single monitor keeps its buckets' figure.
    expect(uptimes["lp.chainflip.io"]).not.toBeNull();
  });

  it("still sends no uptime for a monitor group that hides it", async () => {
    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    expect(uptimes["Hidden group uptime"]).toBeNull();
  });

  it("falls back to the rows for a monitor the aggregate has nothing for", async () => {
    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    expect(uptimes["New monitor"]).toBe(99.86);
  });

  it("still sends no uptime for a resource that hides it", async () => {
    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    expect(uptimes["Hidden uptime"]).toBeNull();
  });
});

/*
 * The page's timeline rows, up to 10,000 of them with their statuses, were
 * read on every request of this public endpoint, which nothing caches, and
 * measured nothing but what the aggregate and the merged downtime leave
 * out (#12540). Now only the rows of the monitors measured from them are
 * read: normally none.
 */
describe("POST /status-page-api/uptime/:statusPageId reads only the timeline rows it measures from", () => {
  type RowRequest = {
    monitorIds: Array<ObjectID>;
    startDate: Date;
    endDate: Date;
  };

  function readerAskedFor(): {
    includeMonitorStatusTimelines?: boolean | undefined;
  } {
    const reader: ReturnType<typeof jest.spyOn> = jest.spyOn(
      StatusPageAPI.prototype,
      "getStatusPageResourcesAndTimelines",
    ) as ReturnType<typeof jest.spyOn>;

    expect(reader).toHaveBeenCalledTimes(1);

    return reader.mock.calls[0]![0] as {
      includeMonitorStatusTimelines?: boolean | undefined;
    };
  }

  function rowRequests(): Array<RowRequest> {
    const rowRead: ReturnType<typeof jest.spyOn> = jest.spyOn(
      StatusPageService,
      "getMonitorStatusTimelineForStatusPage",
    ) as ReturnType<typeof jest.spyOn>;

    return rowRead.mock.calls.map((call: Array<unknown>): RowRequest => {
      return call[0] as RowRequest;
    });
  }

  function idsOf(monitorIds: Array<ObjectID>): Array<string> {
    return monitorIds
      .map((monitorId: ObjectID): string => {
        return monitorId.toString();
      })
      .sort();
  }

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new StatusPageAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
    mockPage();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("asks the page's reads for none of its timeline rows", async () => {
    await uptimeByResourceName();

    expect(readerAskedFor().includeMonitorStatusTimelines).toBe(false);
  });

  it("reads the rows of the monitor the aggregate has nothing for, and of no other, over the requested range", async () => {
    await uptimeByResourceName();

    const requests: Array<RowRequest> = rowRequests();

    expect(requests).toHaveLength(1);
    expect(idsOf(requests[0]!.monitorIds)).toEqual([
      UNRECORDED_MONITOR.toString(),
    ]);
    expect(requests[0]!.startDate).toEqual(new Date(START_DATE));
    expect(requests[0]!.endDate).toEqual(new Date(END_DATE));
  });

  it("reads no rows at all when the aggregate has days for every monitor and every monitor group was merged", async () => {
    const aggregate: UptimeDailyAggregate = aggregateOfSixtyDays();
    aggregate.monitors.push({
      monitorId: UNRECORDED_MONITOR,
      buckets: bucketsForSixtyDays(),
    });
    mockPage({ uptimeDailyAggregate: aggregate });

    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    expect(rowRequests()).toEqual([]);
    expect(uptimes["lp.chainflip.io"]).toBe(99.67);
    expect(uptimes["New monitor"]).toBe(99.67);
    expect(uptimes["Edge"]).toBe(99.67);
    expect(uptimes["Hidden uptime"]).toBeNull();
  });

  it("measures a monitor group the merge left out from its own monitors' rows, read with the rest that fall back", async () => {
    jest
      .spyOn(StatusPageAPI.prototype, "getMergedDowntimeByMonitorGroupId")
      .mockResolvedValue({});

    const uptimes: Record<string, number | null> = await uptimeByResourceName();

    const requests: Array<RowRequest> = rowRequests();

    expect(requests).toHaveLength(1);
    expect(idsOf(requests[0]!.monitorIds)).toEqual(
      [GROUP_MONITOR.toString(), UNRECORDED_MONITOR.toString()].sort(),
    );

    // The rows the cap left alone say 99.86%, as they did when every row was read.
    expect(uptimes["Edge"]).toBe(99.86);
    expect(uptimes["Edge again"]).toBe(99.86);
    expect(uptimes["New monitor"]).toBe(99.86);
    // A monitor with days keeps them.
    expect(uptimes["lp.chainflip.io"]).toBe(99.67);
  });

  /*
   * A range with no time in it up to now has no day in the aggregate, so
   * every monitor resource falls back. No row can count in it, and the
   * rows measured it at 100% - as they still do, unread.
   */
  const RANGES_WITH_NO_TIME: Array<{
    name: string;
    range: () => { startDate: string; endDate: string };
  }> = [
    {
      name: "a range that ends where it starts",
      range: () => {
        return { startDate: START_DATE, endDate: START_DATE };
      },
    },
    {
      name: "a range wholly ahead of now",
      range: () => {
        return {
          startDate: new Date(Date.now() + DAY_SECONDS * 1000).toISOString(),
          endDate: new Date(Date.now() + 2 * DAY_SECONDS * 1000).toISOString(),
        };
      },
    },
  ];

  for (const { name, range } of RANGES_WITH_NO_TIME) {
    it(`reads no rows for ${name}, and answers 100% for each monitor as its rows did`, async () => {
      mockPage({
        uptimeDailyAggregate: {
          monitors: [],
          isComplete: true,
          completeFrom: null,
          timezone: "UTC",
        },
      });
      mockMergedDowntime({ coveredSeconds: 0, downtimeSeconds: 0 });

      const uptimes: Record<string, number | null> =
        await uptimeByResourceName(range());

      expect(readerAskedFor().includeMonitorStatusTimelines).toBe(false);
      expect(rowRequests()).toEqual([]);

      expect(uptimes["lp.chainflip.io"]).toBe(100);
      expect(uptimes["New monitor"]).toBe(100);
      // Merged with nothing recorded: no uptime, as before.
      expect(uptimes["Edge"]).toBeNull();
    });
  }
});
