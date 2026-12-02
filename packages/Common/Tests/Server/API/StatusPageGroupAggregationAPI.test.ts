import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import StatusPage from "../../../Models/DatabaseModels/StatusPage";
import StatusPageGroup from "../../../Models/DatabaseModels/StatusPageGroup";
import StatusPageResource from "../../../Models/DatabaseModels/StatusPageResource";
import StatusPageAPI from "../../../Server/API/StatusPageAPI";
import MonitorGroupService from "../../../Server/Services/MonitorGroupService";
import MonitorStatusService from "../../../Server/Services/MonitorStatusService";
import StatusPageGroupService from "../../../Server/Services/StatusPageGroupService";
import StatusPageResourceService from "../../../Server/Services/StatusPageResourceService";
import StatusPageService from "../../../Server/Services/StatusPageService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import Color from "../../../Types/Color";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import StatusPageGroupStatusAggregation from "../../../Types/StatusPage/StatusPageGroupStatusAggregation";
import { StatusPageSummary } from "../../../Types/StatusPage/StatusPageSummary";
import StatusPageSummaryBuilder from "../../../Utils/StatusPage/StatusPageSummaryBuilder";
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

// Avoid the unrelated PasswordHash TS5.9 Buffer/BinaryLike compile failure.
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

const BADGE_ROUTE: string = "/status-page/badge/:statusPageId";
const UPTIME_ROUTE: string = "/status-page/uptime/:statusPageId";
const TOKEN: string = "agg-badge-token";

const BADGE_NAME_PATTERN: RegExp = /<text x="100" y="14">([^<]*)<\/text>/;

function makeStatus(data: {
  name: string;
  priority: number;
  color: string;
  isOperational?: boolean | undefined;
  isOffline?: boolean | undefined;
}): MonitorStatus {
  const model: MonitorStatus = new MonitorStatus();
  model._id = ObjectID.generate().toString();
  model.name = data.name;
  model.priority = data.priority;
  model.color = Color.fromString(data.color);
  model.isOperationalState = data.isOperational === true;
  model.isOfflineState = data.isOffline === true;
  return model;
}

const OPERATIONAL: MonitorStatus = makeStatus({
  name: "Operational",
  priority: 1,
  color: "#2ab57d",
  isOperational: true,
});
const DEGRADED: MonitorStatus = makeStatus({
  name: "Degraded",
  priority: 2,
  color: "#f59e0b",
});
const OFFLINE: MonitorStatus = makeStatus({
  name: "Offline",
  priority: 3,
  color: "#ef4444",
  isOffline: true,
});

function makeGroup(data: {
  name: string;
  parent?: StatusPageGroup | undefined;
  statusAggregation?: StatusPageGroupStatusAggregation | undefined;
  offlineThresholdPercent?: number | undefined;
}): StatusPageGroup {
  const group: StatusPageGroup = new StatusPageGroup();
  group._id = ObjectID.generate().toString();
  group.name = data.name;
  group.showCurrentStatus = true;
  group.showUptimePercent = false;
  if (data.parent) {
    group.parentStatusPageGroupId = new ObjectID(data.parent._id!);
  }
  if (data.statusAggregation !== undefined) {
    group.statusAggregation = data.statusAggregation;
  }
  if (data.offlineThresholdPercent !== undefined) {
    group.offlineThresholdPercent = data.offlineThresholdPercent;
  }
  return group;
}

function makeMonitorResource(data: {
  name: string;
  status: MonitorStatus;
  group?: StatusPageGroup | undefined;
  isMonitoringOff?: boolean | undefined;
}): StatusPageResource {
  const monitor: Monitor = new Monitor();
  monitor._id = ObjectID.generate().toString();
  monitor.currentMonitorStatusId = new ObjectID(data.status._id!);
  monitor.disableActiveMonitoring = data.isMonitoringOff === true;

  const resource: StatusPageResource = new StatusPageResource();
  resource._id = ObjectID.generate().toString();
  resource.displayName = data.name;
  resource.monitor = monitor;
  resource.monitorId = new ObjectID(monitor._id);
  resource.showCurrentStatus = true;
  resource.showUptimePercent = false;
  if (data.group) {
    resource.statusPageGroupId = new ObjectID(data.group._id!);
  }
  return resource;
}

function mockBadgePage(data: {
  resources: Array<StatusPageResource>;
  groups: Array<StatusPageGroup>;
}): { groupFindSpy: ReturnType<typeof jest.spyOn> } {
  const statusPage: StatusPage = new StatusPage();
  statusPage._id = ObjectID.generate().toString();
  statusPage.projectId = ObjectID.generate();
  statusPage.embeddedOverallStatusToken = TOKEN;

  jest
    .spyOn(StatusPageService, "findOneBy")
    .mockResolvedValue(statusPage as never);
  jest
    .spyOn(StatusPageResourceService, "findBy")
    .mockResolvedValue(data.resources as never);
  jest
    .spyOn(MonitorStatusService, "findBy")
    .mockResolvedValue([OPERATIONAL, DEGRADED, OFFLINE] as never);
  jest
    .spyOn(MonitorGroupService, "getMonitorGroupResourcesByGroupIds")
    .mockResolvedValue({} as never);

  const groupFindSpy: ReturnType<typeof jest.spyOn> = jest
    .spyOn(StatusPageGroupService, "findBy")
    .mockResolvedValue(data.groups as never);

  return { groupFindSpy };
}

async function askBadgeStatusName(): Promise<string> {
  const req: ExpressRequest = {
    params: { statusPageId: ObjectID.generate().toString() },
    query: { token: TOKEN },
    body: {},
    headers: {},
  } as unknown as ExpressRequest;

  let sent: string = "";

  const res: ExpressResponse = {
    setHeader: jest.fn(),
    status: jest.fn().mockReturnThis(),
    send: jest.fn().mockImplementation((body: unknown) => {
      sent = String(body);
      return res;
    }),
  } as unknown as ExpressResponse;

  await mockRouter
    .match("get", BADGE_ROUTE)
    .handlerFunction(req, res, jest.fn() as never);

  return BADGE_NAME_PATTERN.exec(sent)?.[1] || "";
}

async function askUptimeGroupStatuses(data: {
  groups: Array<StatusPageGroup>;
  resources: Array<StatusPageResource>;
  notMonitored?: Array<StatusPageResource> | undefined;
}): Promise<Record<string, string | null>> {
  const statusPage: StatusPage = new StatusPage();
  statusPage.downtimeMonitorStatuses = [OFFLINE];

  jest
    .spyOn(StatusPageAPI.prototype, "checkHasReadAccess")
    .mockResolvedValue({ isOpenToEveryone: true });

  jest
    .spyOn(StatusPageAPI.prototype, "getStatusPageResourcesAndTimelines")
    .mockResolvedValue({
      statusPageResources: data.resources,
      monitorStatuses: [OPERATIONAL, DEGRADED, OFFLINE],
      monitorStatusTimelines: [],
      uptimeDailyAggregate: {
        monitors: [],
        isComplete: true,
        completeFrom: null,
        timezone: "UTC",
      },
      monitorGroupCurrentStatuses: {},
      notMonitoredResourceIds: (data.notMonitored || []).map(
        (resource: StatusPageResource): string => {
          return resource._id!.toString();
        },
      ),
      notMonitoredYetResourceIds: [],
      statusPageGroups: data.groups,
      statusPage: statusPage,
      monitorsOnStatusPage: [],
      monitorsOnStatusPageForTimeline: [],
      monitorsInGroup: {},
      startDateForMonitorTimeline: new Date("2026-10-01T00:00:00.000Z"),
      endDateForMonitorTimeline: new Date("2026-10-31T00:00:00.000Z"),
    });

  jest
    .spyOn(StatusPageService, "getMergedDowntimeForStatusPage")
    .mockResolvedValue({ coveredSeconds: 0, downtimeSeconds: 0 });

  const req: ExpressRequest = {
    params: { statusPageId: ObjectID.generate().toString() },
    body: {
      startDate: "2026-10-01T00:00:00.000Z",
      endDate: "2026-10-31T00:00:00.000Z",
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

  const payload: JSONObject = calls[calls.length - 1]![2] as JSONObject;
  const result: Record<string, string | null> = {};

  for (const item of payload["groupUptimes"] as Array<JSONObject>) {
    const status: MonitorStatus | null =
      (item["currentStatus"] as MonitorStatus | null) || null;
    result[item["statusPageGroupName"] as string] = status?.name || null;
  }

  return result;
}

describe("StatusPageAPI configurable group status aggregation", () => {
  beforeAll(() => {
    mockRouter.routes.length = 0;
    new StatusPageAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("GET /status-page/badge/:statusPageId", () => {
    it("renders Degraded when a Partial Outage group has 1 of 2 monitors offline", async () => {
      const apiGroup: StatusPageGroup = makeGroup({
        name: "API",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });

      const { groupFindSpy } = mockBadgePage({
        groups: [apiGroup],
        resources: [
          makeMonitorResource({
            name: "Node 1",
            status: OFFLINE,
            group: apiGroup,
          }),
          makeMonitorResource({
            name: "Node 2",
            status: OPERATIONAL,
            group: apiGroup,
          }),
        ],
      });

      expect(await askBadgeStatusName()).toBe("Degraded");
      expect(groupFindSpy).toHaveBeenCalledTimes(1);
    });

    it("renders Operational when a Best Status redundant group still has one Operational monitor", async () => {
      const failoverGroup: StatusPageGroup = makeGroup({
        name: "Active-Active Edge",
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });

      mockBadgePage({
        groups: [failoverGroup],
        resources: [
          makeMonitorResource({
            name: "Edge A",
            status: OFFLINE,
            group: failoverGroup,
          }),
          makeMonitorResource({
            name: "Edge B",
            status: OPERATIONAL,
            group: failoverGroup,
          }),
        ],
      });

      expect(await askBadgeStatusName()).toBe("Operational");
    });

    it("honours Threshold percentage and nested group rollup in the badge", async () => {
      const root: StatusPageGroup = makeGroup({
        name: "Global",
        statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        offlineThresholdPercent: 60,
      });
      const regionA: StatusPageGroup = makeGroup({
        name: "US",
        parent: root,
        statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
      });
      const regionB: StatusPageGroup = makeGroup({
        name: "EU",
        parent: root,
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });

      mockBadgePage({
        groups: [root, regionA, regionB],
        resources: [
          // US -> Offline (WorstStatus)
          makeMonitorResource({
            name: "US-1",
            status: OFFLINE,
            group: regionA,
          }),
          // EU -> Operational (BestStatus: 1 offline + 1 operational)
          makeMonitorResource({
            name: "EU-1",
            status: OFFLINE,
            group: regionB,
          }),
          makeMonitorResource({
            name: "EU-2",
            status: OPERATIONAL,
            group: regionB,
          }),
        ],
      });

      // Global sees 1/2 (50%) offline < 60% threshold -> Degraded.
      expect(await askBadgeStatusName()).toBe("Degraded");
    });

    it("does not query StatusPageGroupService on flat status pages", async () => {
      const { groupFindSpy } = mockBadgePage({
        groups: [],
        resources: [
          makeMonitorResource({ name: "Main Site", status: OPERATIONAL }),
        ],
      });

      expect(await askBadgeStatusName()).toBe("Operational");
      expect(groupFindSpy).not.toHaveBeenCalled();
    });
  });

  describe("POST /status-page/uptime/:statusPageId", () => {
    it("returns aggregated group statuses for Partial Outage, Threshold, Best Status, and nested hierarchies", async () => {
      const partial: StatusPageGroup = makeGroup({
        name: "Partial Group",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const thresholdLow: StatusPageGroup = makeGroup({
        name: "Threshold Below",
        statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        offlineThresholdPercent: 60,
      });
      const thresholdHit: StatusPageGroup = makeGroup({
        name: "Threshold Hit",
        statusAggregation: StatusPageGroupStatusAggregation.Threshold,
        offlineThresholdPercent: 50,
      });
      const redundant: StatusPageGroup = makeGroup({
        name: "Redundant",
        statusAggregation: StatusPageGroupStatusAggregation.BestStatus,
      });
      const parent: StatusPageGroup = makeGroup({
        name: "Platform",
        statusAggregation: StatusPageGroupStatusAggregation.WorstStatus,
      });
      const childPartial: StatusPageGroup = makeGroup({
        name: "Sub Partial",
        parent: parent,
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });
      const childEmpty: StatusPageGroup = makeGroup({
        name: "Sub Paused",
        parent: childPartial,
      });

      const pausedResource: StatusPageResource = makeMonitorResource({
        name: "Paused",
        status: OPERATIONAL,
        group: childEmpty,
        isMonitoringOff: true,
      });

      const statuses: Record<string, string | null> =
        await askUptimeGroupStatuses({
          groups: [
            partial,
            thresholdLow,
            thresholdHit,
            redundant,
            parent,
            childPartial,
            childEmpty,
          ],
          resources: [
            makeMonitorResource({
              name: "P1",
              status: OFFLINE,
              group: partial,
            }),
            makeMonitorResource({
              name: "P2",
              status: OPERATIONAL,
              group: partial,
            }),
            makeMonitorResource({
              name: "TL1",
              status: OFFLINE,
              group: thresholdLow,
            }),
            makeMonitorResource({
              name: "TL2",
              status: OPERATIONAL,
              group: thresholdLow,
            }),
            makeMonitorResource({
              name: "TH1",
              status: OFFLINE,
              group: thresholdHit,
            }),
            makeMonitorResource({
              name: "TH2",
              status: OPERATIONAL,
              group: thresholdHit,
            }),
            makeMonitorResource({
              name: "R1",
              status: OFFLINE,
              group: redundant,
            }),
            makeMonitorResource({
              name: "R2",
              status: OPERATIONAL,
              group: redundant,
            }),
            // Sub Partial has 1 offline + 1 operational (plus a paused child that must not dilute it) -> Degraded
            makeMonitorResource({
              name: "SP1",
              status: OFFLINE,
              group: childPartial,
            }),
            makeMonitorResource({
              name: "SP2",
              status: OPERATIONAL,
              group: childPartial,
            }),
            pausedResource,
          ],
          notMonitored: [pausedResource],
        });

      expect(statuses["Partial Group"]).toBe("Degraded");
      expect(statuses["Threshold Below"]).toBe("Degraded");
      expect(statuses["Threshold Hit"]).toBe("Offline");
      expect(statuses["Redundant"]).toBe("Operational");
      expect(statuses["Sub Paused"]).toBeNull();
      expect(statuses["Sub Partial"]).toBe("Degraded");
      expect(statuses["Platform"]).toBe("Degraded");
    });
  });

  describe("Summary overallStatus consistency", () => {
    it("propagates group-aggregated overallStatus into StatusPageSummaryBuilder", () => {
      const apiGroup: StatusPageGroup = makeGroup({
        name: "API",
        statusAggregation: StatusPageGroupStatusAggregation.PartialOutage,
      });

      const resources: Array<StatusPageResource> = [
        makeMonitorResource({
          name: "Node 1",
          status: OFFLINE,
          group: apiGroup,
        }),
        makeMonitorResource({
          name: "Node 2",
          status: OPERATIONAL,
          group: apiGroup,
        }),
      ];

      const overallStatus: MonitorStatus | null =
        StatusPageService.getOverallMonitorStatus({
          statusPageResources: resources,
          monitorStatuses: [OPERATIONAL, DEGRADED, OFFLINE],
          monitorGroupCurrentStatuses: {},
          statusPageGroups: [apiGroup],
        });

      expect(overallStatus?.name).toBe("Degraded");

      const summary: StatusPageSummary = StatusPageSummaryBuilder.fromOverview({
        overallStatus: {
          _id: overallStatus!._id,
          name: overallStatus!.name,
          color: { _type: "Color", value: overallStatus!.color!.toString() },
          isOperationalState: Boolean(overallStatus!.isOperationalState),
        },
        statusPageResources: [],
        resourceGroups: [],
        monitorStatuses: [],
        monitorGroupCurrentStatuses: {},
        notMonitoredResourceIds: [],
        monitorsInGroup: {},
        activeIncidents: [],
        activeEpisodes: [],
        scheduledMaintenanceEvents: [],
        scheduledMaintenanceStates: [],
      });

      expect(summary.overallStatus).toEqual({
        name: "Degraded",
        color: "#f59e0b",
        isOperational: false,
      });
    });
  });
});
