import ChangeEvent from "../../../../../Models/AnalyticsModels/ChangeEvent";
import Host from "../../../../../Models/DatabaseModels/Host";
import InventoryItem from "../../../../../Models/DatabaseModels/InventoryItem";
import Monitor from "../../../../../Models/DatabaseModels/Monitor";
import StatusPage from "../../../../../Models/DatabaseModels/StatusPage";
import StatusPageResource from "../../../../../Models/DatabaseModels/StatusPageResource";
import ChangeEventService from "../../../../../Server/Services/ChangeEventService";
import CloudResourceOwnerTeamService from "../../../../../Server/Services/CloudResourceOwnerTeamService";
import CloudResourceOwnerUserService from "../../../../../Server/Services/CloudResourceOwnerUserService";
import DataSecurityIdentityService from "../../../../../Server/Services/DataSecurityIdentityService";
import HostOwnerTeamService from "../../../../../Server/Services/HostOwnerTeamService";
import HostOwnerUserService from "../../../../../Server/Services/HostOwnerUserService";
import HostService from "../../../../../Server/Services/HostService";
import InventoryItemService from "../../../../../Server/Services/InventoryItemService";
import MonitorOwnerTeamService from "../../../../../Server/Services/MonitorOwnerTeamService";
import MonitorOwnerUserService from "../../../../../Server/Services/MonitorOwnerUserService";
import MonitorService from "../../../../../Server/Services/MonitorService";
import NetworkDeviceService from "../../../../../Server/Services/NetworkDeviceService";
import NetworkFlowService from "../../../../../Server/Services/NetworkFlowService";
import SecurityCaseService from "../../../../../Server/Services/SecurityCaseService";
import SecurityEventService from "../../../../../Server/Services/SecurityEventService";
import ServerlessFunctionOwnerTeamService from "../../../../../Server/Services/ServerlessFunctionOwnerTeamService";
import ServerlessFunctionOwnerUserService from "../../../../../Server/Services/ServerlessFunctionOwnerUserService";
import ServiceOwnerTeamService from "../../../../../Server/Services/ServiceOwnerTeamService";
import ServiceOwnerUserService from "../../../../../Server/Services/ServiceOwnerUserService";
import StatusPageResourceService from "../../../../../Server/Services/StatusPageResourceService";
import AnalyticsModelPermission from "../../../../../Server/Types/AnalyticsDatabase/ModelPermission";
import ModelPermission from "../../../../../Server/Types/Database/Permissions/Index";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../../Server/Utils/Logger";
import SecurityCaseImpact, {
  IMPACT_CHANGE_LOOKBACK_IN_DAYS,
  IMPACT_MAX_CLOUD_RESOURCES_READ,
  IMPACT_MAX_EDGE_ROWS,
  buildEdgeActivityStatement,
  buildFlowPeersStatement,
  buildReachedRequestsStatement,
  getCaseAddresses,
} from "../../../../../Server/Utils/SecurityCase/Context/SecurityCaseImpact";
import InBetween from "../../../../../Types/BaseDatabase/InBetween";
import SecurityCaseDataAtRisk from "../../../../../Server/Utils/SecurityCase/Context/SecurityCaseDataAtRisk";
import SecurityConnections from "../../../../../Server/Utils/SecurityEvent/Connections/SecurityConnections";
import TelemetryReadAccess from "../../../../../Server/Utils/Telemetry/TelemetryReadAccess";
import TopologyQueries from "../../../../../Server/Utils/Topology/TopologyQueries";
import DatabaseCommonInteractionProps from "../../../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import NotAuthorizedException from "../../../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../../../Types/JSON";
import ObjectID from "../../../../../Types/ObjectID";
import {
  SecurityCaseExposureEvidenceKind,
  SecurityCaseImpactJson,
  SecurityCaseImpactRecordJson,
  SecurityCaseImpactSource,
  SecurityCaseInternetExposure,
} from "../../../../../Types/SecurityCase/SecurityCaseContext";
import {
  SecurityConnectedResourceJson,
  SecurityConnectionCertainty,
  SecurityConnectionKind,
  SecurityConnectionsJson,
} from "../../../../../Types/SecurityCase/SecurityConnection";
import { SecurityEntityType } from "../../../../../Types/SecurityCase/SecurityEntity";
import {
  TopologyConnectionRowJSON,
  TopologyConnectionSectionJSON,
  TopologyEntityResponseJSON,
} from "../../../../../Types/Topology/TopologyApi";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import {
  AnsweredReads,
  answerReadsOf,
} from "../../../../Helpers/ClickhouseRequest";
import {
  echoStatement,
  readStatementValues,
} from "../../../../Helpers/StatementEcho";

/*
 * What a case puts at risk: what its records call and what calls them, the
 * monitors and status pages watching them, who owns them, what last changed
 * on them, the machines its addresses talked to - and whether OneUptime has
 * seen them reached from the internet, on evidence only. With the reader's
 * own permissions; a refusal or a failure said, never shown as nothing.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const CASE_ID: ObjectID = new ObjectID("22222222-2222-4222-8222-222222222222");
const SERVICE_ID: string = "33333333-3333-4333-8333-333333333333";
const HOST_ID: string = "44444444-4444-4444-8444-444444444444";
const ITEM_ID: string = "55555555-5555-4555-8555-555555555555";
const MONITOR_ID: string = "66666666-6666-4666-8666-666666666666";
const STATUS_PAGE_ID: string = "77777777-7777-4777-8777-777777777777";
const TEAM_ID: string = "88888888-8888-4888-8888-888888888888";
const USER_ID: string = "99999999-9999-4999-8999-999999999999";

const FIRST: Date = new Date("2026-10-27T06:00:00.000Z");
const NOW: Date = new Date("2026-10-27T12:00:00.000Z");

const CALLER: DatabaseCommonInteractionProps = {
  userId: new ObjectID("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"),
  tenantId: PROJECT_ID,
};

function at(minutes: number): Date {
  return new Date(FIRST.getTime() + minutes * 60 * 1000);
}

function connectedResource(
  kind: SecurityConnectionKind,
  id: string,
  name: string,
  extra: Partial<SecurityConnectedResourceJson> = {},
): SecurityConnectedResourceJson {
  return {
    kind,
    id,
    name,
    certainty: SecurityConnectionCertainty.Exact,
    matches: [],
    activeIncidents: { count: 0, items: [] },
    activeAlerts: { count: 0, items: [] },
    monitors: { count: 0, items: [] },
    recentChanges: [],
    ...extra,
  };
}

function connections(
  overrides: Partial<SecurityConnectionsJson> = {},
): SecurityConnectionsJson {
  return {
    windowStart: at(-30).toISOString(),
    windowEnd: at(90).toISOString(),
    resources: [
      connectedResource(
        SecurityConnectionKind.Service,
        SERVICE_ID,
        "checkout",
        {
          inventoryItemId: ITEM_ID,
          monitors: {
            count: 1,
            items: [{ id: MONITOR_ID, title: "Checkout API" }],
          },
        },
      ),
      connectedResource(SecurityConnectionKind.Host, HOST_ID, "web-1"),
    ],
    hasMoreResources: false,
    unmatched: [],
    unreadableKinds: [],
    failedKinds: [],
    ...overrides,
  };
}

function section(
  rows: Array<Partial<TopologyConnectionRowJSON>>,
): TopologyConnectionSectionJSON {
  return {
    total: rows.length,
    unknownTotal: 0,
    nextOffset: null,
    rows: rows.map((row: Partial<TopologyConnectionRowJSON>) => {
      return {
        relationshipType: "depends-on",
        direction: "out" as const,
        otherKey: "k",
        otherKnown: true,
        otherName: null,
        otherType: "Service",
        callCount: 1,
        errorCount: 0,
        avgDurationMs: 5,
        lastSeenAt: null,
        ...row,
      };
    }),
  };
}

function queryResult(rows: Array<JSONObject>): never {
  return {
    json: async (): Promise<JSONObject> => {
      return { data: rows } as unknown as JSONObject;
    },
  } as never;
}

let permissionCheck: jest.SpyInstance;
let topologyRead: jest.SpyInstance;
let flowQuery: jest.SpyInstance;
let eventQuery: jest.SpyInstance;

function caseRead(entities: Array<JSONObject>): void {
  jest.spyOn(SecurityCaseService, "findOneBy").mockResolvedValue({
    _id: CASE_ID.toString(),
    id: CASE_ID,
    projectId: PROJECT_ID,
    entities,
    createdAt: at(1),
    firstDetectedAt: at(0),
    lastDetectedAt: at(60),
  } as never);
}

beforeEach(() => {
  jest.spyOn(logger, "error").mockImplementation((): void => {});
  caseRead([
    { type: SecurityEntityType.IpAddress, value: "203.0.113.7" },
    { type: SecurityEntityType.Host, value: "web-1" },
  ]);
  jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(connections());

  permissionCheck = jest
    .spyOn(ModelPermission, "checkReadQueryPermission")
    .mockResolvedValue({} as never);

  const item: InventoryItem = new InventoryItem();
  item._id = ITEM_ID;
  item.entityKey = "service:checkout";
  jest.spyOn(InventoryItemService, "findBy").mockResolvedValue([item]);

  topologyRead = jest.spyOn(TopologyQueries, "getEntity").mockResolvedValue({
    entity: { key: "service:checkout" },
    sections: {
      calls: section([
        { otherKey: "service:payments", otherName: "payments", callCount: 40 },
        { otherKey: "db:orders", otherName: "orders", otherType: "Database" },
      ]),
      calledBy: section([{ otherKey: "service:web", otherName: "web" }]),
      runsOn: section([{ otherKey: "host:web-1", otherName: "web-1" }]),
      related: section([]),
    },
    isScanLimited: false,
  } as unknown as TopologyEntityResponseJSON);

  jest.spyOn(ServiceOwnerTeamService, "findBy").mockResolvedValue([
    {
      serviceId: new ObjectID(SERVICE_ID),
      team: { _id: TEAM_ID, name: "Payments" },
    },
  ] as never);
  jest.spyOn(ServiceOwnerUserService, "findBy").mockResolvedValue([
    {
      serviceId: new ObjectID(SERVICE_ID),
      user: { _id: USER_ID, name: "", email: "kim@acme.example" },
    },
  ] as never);
  jest.spyOn(HostOwnerTeamService, "findBy").mockResolvedValue([]);
  jest.spyOn(HostOwnerUserService, "findBy").mockResolvedValue([]);

  const deploy: ChangeEvent = new ChangeEvent();
  deploy._id = new ObjectID("abababab-abab-4bab-8bab-abababababab");
  deploy.time = at(-120);
  deploy.title = "checkout v1.4.2";
  deploy.eventType = "deployment";
  deploy.primaryEntityId = new ObjectID(SERVICE_ID);
  deploy.attributes = { "service.version": "v1.4.2" } as never;
  jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([deploy]);

  const monitor: Monitor = new Monitor();
  monitor._id = MONITOR_ID;
  jest
    .spyOn(MonitorService, "findBy")
    .mockImplementation(async (data: unknown): Promise<Array<Monitor>> => {
      return (data as { query: JSONObject }).query["services"] ? [monitor] : [];
    });

  const shown: StatusPageResource = new StatusPageResource();
  shown.statusPageId = new ObjectID(STATUS_PAGE_ID);
  shown.monitorId = new ObjectID(MONITOR_ID);
  const page: StatusPage = new StatusPage();
  page.name = "Acme Status";
  shown.statusPage = page;
  jest.spyOn(StatusPageResourceService, "findBy").mockResolvedValue([shown]);

  // Every device's flows: a project-wide read, nothing blocked.
  jest
    .spyOn(TelemetryReadAccess, "getScope")
    .mockResolvedValue({ readableIds: null, blockedIds: [] } as never);
  jest
    .spyOn(TelemetryReadAccess, "getServiceFilter")
    .mockResolvedValue({} as never);
  flowQuery = jest.spyOn(NetworkFlowService, "executeQuery").mockResolvedValue(
    queryResult([
      {
        caseAddress: "203.0.113.7",
        peerAddress: "10.0.3.17",
        direction: "out",
        bytes: "1048576",
        packets: "900",
        lastSeen: "2026-10-27 06:40:00.000000000",
      },
    ]),
  );
  eventQuery = jest
    .spyOn(SecurityEventService, "executeQuery")
    .mockResolvedValue(
      queryResult([
        {
          principalIp: "203.0.113.7",
          requestOutcome: "Reached App",
          firstSeen: "2026-10-27 06:05:00.000000000",
        },
      ]),
    );

  const host: Host = new Host();
  host._id = HOST_ID;
  host.name = "web-1";
  host.hostIpAddresses = "10.0.0.5, 198.51.100.20";
  jest.spyOn(HostService, "findBy").mockResolvedValue([host]);
  jest.spyOn(NetworkDeviceService, "findBy").mockResolvedValue([]);
});

afterEach(() => {
  jest.restoreAllMocks();
});

async function impact(): Promise<SecurityCaseImpactJson> {
  const read: SecurityCaseImpactJson | null = await SecurityCaseImpact.build({
    projectId: PROJECT_ID,
    securityCaseId: CASE_ID,
    props: CALLER,
    now: NOW,
  });

  expect(read).not.toBeNull();

  return read!;
}

function recordOf(
  json: SecurityCaseImpactJson,
  kind: SecurityConnectionKind,
): SecurityCaseImpactRecordJson {
  return json.records.find((record: SecurityCaseImpactRecordJson): boolean => {
    return record.kind === kind;
  })!;
}

describe("SecurityCaseImpact.build", () => {
  test("a case the reader may not read, or of another project, has no impact", async () => {
    jest.spyOn(SecurityCaseService, "findOneBy").mockResolvedValue(null);

    expect(
      await SecurityCaseImpact.build({
        projectId: PROJECT_ID,
        securityCaseId: CASE_ID,
        props: CALLER,
        now: NOW,
      }),
    ).toBeNull();
  });

  test("says what each record calls, what calls it and what it runs on", async () => {
    const service: SecurityCaseImpactRecordJson = recordOf(
      await impact(),
      SecurityConnectionKind.Service,
    );

    expect(
      service.calls?.map((peer: { name: string }): string => {
        return peer.name;
      }),
    ).toEqual(["payments", "orders"]);
    expect(service.calledBy?.[0]?.name).toBe("web");
    expect(service.runsOn?.[0]?.name).toBe("web-1");
    expect(topologyRead).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: PROJECT_ID,
        entityKey: "service:checkout",
      }),
    );
    // A record with no inventory item has no place on the map: not known.
    expect(
      recordOf(await impact(), SecurityConnectionKind.Host).calls,
    ).toBeNull();
  });

  test("reads the service map over the last week, as the Topology pages allow", async () => {
    await impact();

    const request: { rangeStart: Date } = topologyRead.mock.calls[0]![0] as {
      rangeStart: Date;
    };

    expect(request.rangeStart.toISOString()).toBe("2026-10-20T12:00:00.000Z");
    expect(permissionCheck).toHaveBeenCalledTimes(2);
  });

  test("says who owns each record, the monitors watching it and the status pages that show them", async () => {
    const json: SecurityCaseImpactJson = await impact();
    const service: SecurityCaseImpactRecordJson = recordOf(
      json,
      SecurityConnectionKind.Service,
    );

    expect(service.owners).toEqual({
      teams: [{ id: TEAM_ID, name: "Payments" }],
      users: [{ id: USER_ID, name: "kim@acme.example" }],
    });
    expect(recordOf(json, SecurityConnectionKind.Host).owners).toEqual({
      teams: [],
      users: [],
    });
    expect(service.monitors).toEqual({
      count: 1,
      items: [{ id: MONITOR_ID, title: "Checkout API" }],
    });
    expect(json.statusPages).toEqual([
      { id: STATUS_PAGE_ID, name: "Acme Status", monitorIds: [MONITOR_ID] },
    ]);
  });

  test("a monitor the case names is a monitor whose status pages count, and its owners are its own", async () => {
    const NAMED_MONITOR_ID: string = "cdcdcdcd-cdcd-4dcd-8dcd-cdcdcdcdcdcd";
    const MONITOR_TEAM_ID: string = "dcdcdcdc-dcdc-4cdc-8cdc-dcdcdcdcdcdc";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.Monitor,
            NAMED_MONITOR_ID,
            "Checkout site",
            { monitors: null, recentChanges: null },
          ),
        ],
      }),
    );
    const monitorsRead: jest.SpyInstance = jest
      .spyOn(MonitorService, "findBy")
      .mockResolvedValue([]);
    const shown: StatusPageResource = new StatusPageResource();
    shown.statusPageId = new ObjectID(STATUS_PAGE_ID);
    shown.monitorId = new ObjectID(NAMED_MONITOR_ID);
    const page: StatusPage = new StatusPage();
    page.name = "Acme Status";
    shown.statusPage = page;
    const pagesRead: jest.SpyInstance = jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockResolvedValue([shown]);
    const owners: jest.SpyInstance = jest
      .spyOn(MonitorOwnerTeamService, "findBy")
      .mockResolvedValue([
        {
          monitorId: new ObjectID(NAMED_MONITOR_ID),
          team: { _id: MONITOR_TEAM_ID, name: "Web" },
        },
      ] as never);
    jest.spyOn(MonitorOwnerUserService, "findBy").mockResolvedValue([]);
    const changes: jest.SpyInstance = jest
      .spyOn(ChangeEventService, "findBy")
      .mockResolvedValue([]);

    const json: SecurityCaseImpactJson = await impact();

    expect(json.statusPages).toEqual([
      {
        id: STATUS_PAGE_ID,
        name: "Acme Status",
        monitorIds: [NAMED_MONITOR_ID],
      },
    ]);
    // The monitor itself: no read for the monitors watching it.
    expect(monitorsRead).not.toHaveBeenCalled();
    expect(
      JSON.stringify(
        (pagesRead.mock.calls[0]![0] as { query: JSONObject }).query[
          "monitorId"
        ],
      ),
    ).toContain(NAMED_MONITOR_ID);
    expect(recordOf(json, SecurityConnectionKind.Monitor).owners).toEqual({
      teams: [{ id: MONITOR_TEAM_ID, name: "Web" }],
      users: [],
    });
    expect(
      (owners.mock.calls[0]![0] as { props: DatabaseCommonInteractionProps })
        .props,
    ).toBe(CALLER);
    // A monitor records no change of its own to look for.
    expect(changes).not.toHaveBeenCalled();
  });

  test("a cloud resource's and a serverless function's owners, from their own owner tables", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";
    const FUNCTION_ID: string = "fefefefe-fefe-4efe-8efe-fefefefefefe";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
          connectedResource(
            SecurityConnectionKind.ServerlessFunction,
            FUNCTION_ID,
            "checkout-handler",
            { activeIncidents: null, activeAlerts: null, monitors: null },
          ),
        ],
      }),
    );
    const cloudTeams: jest.SpyInstance = jest
      .spyOn(CloudResourceOwnerTeamService, "findBy")
      .mockResolvedValue([
        {
          cloudResourceId: new ObjectID(CLOUD_ID),
          team: { _id: TEAM_ID, name: "Platform" },
        },
      ] as never);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(ServerlessFunctionOwnerTeamService, "findBy")
      .mockResolvedValue([]);
    jest.spyOn(ServerlessFunctionOwnerUserService, "findBy").mockResolvedValue([
      {
        serverlessFunctionId: new ObjectID(FUNCTION_ID),
        user: { _id: USER_ID, name: "Kim Morgan", email: "kim@acme.example" },
      },
    ] as never);

    const json: SecurityCaseImpactJson = await impact();

    expect(recordOf(json, SecurityConnectionKind.CloudResource).owners).toEqual(
      { teams: [{ id: TEAM_ID, name: "Platform" }], users: [] },
    );
    expect(
      recordOf(json, SecurityConnectionKind.ServerlessFunction).owners,
    ).toEqual({ teams: [], users: [{ id: USER_ID, name: "Kim Morgan" }] });
    expect(
      (cloudTeams.mock.calls[0]![0] as { query: JSONObject }).query[
        "projectId"
      ],
    ).toBe(PROJECT_ID);
  });

  test("says what last changed on each record before the first detection, with its version", async () => {
    expect(
      recordOf(await impact(), SecurityConnectionKind.Service).lastChange,
    ).toEqual({
      id: "abababab-abab-4bab-8bab-abababababab",
      time: at(-120).toISOString(),
      title: "checkout v1.4.2",
      eventType: "deployment",
      version: "v1.4.2",
      isBeforeFirstDetection: true,
    });
  });

  test("a cloud change keeps the facts its title is worded from in the reader's language", async () => {
    const cloud: ChangeEvent = new ChangeEvent();
    cloud._id = new ObjectID("abababab-abab-4bab-8bab-abababababac");
    cloud.time = at(-90);
    cloud.title = "UpdateService on checkout";
    cloud.eventType = "deployment";
    cloud.primaryEntityId = new ObjectID(SERVICE_ID);
    cloud.attributes = {
      "oneuptime.change.source": "cloud",
      "oneuptime.cloud.operation": "UpdateService",
      "oneuptime.change.status": "succeeded",
    } as never;
    jest.spyOn(ChangeEventService, "findBy").mockResolvedValue([cloud]);

    expect(
      recordOf(await impact(), SecurityConnectionKind.Service).lastChange,
    ).toEqual({
      id: "abababab-abab-4bab-8bab-abababababac",
      time: at(-90).toISOString(),
      title: "UpdateService on checkout",
      eventType: "deployment",
      cloudChange: {
        operation: "UpdateService",
        resource: "checkout",
        failed: false,
      },
      isBeforeFirstDetection: true,
    });
  });

  test("a cloud resource's changes are read by the attribute that names it, as its Changes page reads them", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    // As the recorder writes it: no primary record, the resource by its attribute.
    const cloud: ChangeEvent = new ChangeEvent();
    cloud._id = new ObjectID("abababab-abab-4bab-8bab-abababababad");
    cloud.time = at(-45);
    cloud.title = "Failed: DeleteLoadBalancer on checkout-alb";
    cloud.eventType = "cloud-change";
    cloud.attributes = {
      "oneuptime.change.source": "cloud",
      "oneuptime.cloud.operation": "DeleteLoadBalancer",
      "oneuptime.change.status": "failed",
      "oneuptime.cloud.resource_name": "checkout-alb",
      "oneuptime.resource.type": "CloudResource",
      "oneuptime.resource.id": CLOUD_ID,
    } as never;

    const reads: jest.SpyInstance = jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(
        async (data: unknown): Promise<Array<ChangeEvent>> => {
          const query: JSONObject = (data as { query: JSONObject }).query;

          // Only the read by the attribute finds it: its primary record is none.
          return query["attributes"] ? [cloud] : [];
        },
      );

    expect(
      recordOf(await impact(), SecurityConnectionKind.CloudResource).lastChange,
    ).toEqual({
      id: "abababab-abab-4bab-8bab-abababababad",
      time: at(-45).toISOString(),
      title: "Failed: DeleteLoadBalancer on checkout-alb",
      eventType: "cloud-change",
      cloudChange: {
        operation: "DeleteLoadBalancer",
        resource: "checkout-alb",
        failed: true,
      },
      // 45 minutes before the case's first detection.
      isBeforeFirstDetection: true,
    });

    const byAttribute: { query: JSONObject; props: unknown } = reads.mock.calls
      .map((call: Array<unknown>) => {
        return call[0] as { query: JSONObject; props: unknown };
      })
      .find((call: { query: JSONObject }): boolean => {
        return Boolean(call.query["attributes"]);
      })!;

    expect(byAttribute.query["attributes"]).toEqual({
      "oneuptime.resource.id": CLOUD_ID,
    });
    expect(byAttribute.query["projectId"]).toBe(PROJECT_ID);
    // In the case's window, as the case's reader may read.
    expect(byAttribute.query["time"]).toBeInstanceOf(InBetween);
    expect(byAttribute.props).toBe(CALLER);
  });

  test("a cloud resource's health event is its last change, with the facts its title is worded from", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-vm",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    // As the recorder writes Azure Resource Health's: the resource by its attribute.
    const health: ChangeEvent = new ChangeEvent();
    health._id = new ObjectID("abababab-abab-4bab-8bab-abababababae");
    health.time = at(-30);
    health.title = "Azure Resource Health: Available → Degraded";
    health.eventType = "provider-event";
    health.attributes = {
      "oneuptime.change.source": "cloud-health",
      "oneuptime.cloud.operation": "ResourceHealth Degraded",
      "oneuptime.resource.type": "CloudResource",
      "oneuptime.resource.id": CLOUD_ID,
    } as never;

    jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(
        async (data: unknown): Promise<Array<ChangeEvent>> => {
          const query: JSONObject = (data as { query: JSONObject }).query;

          return query["attributes"] ? [health] : [];
        },
      );

    expect(
      recordOf(await impact(), SecurityConnectionKind.CloudResource).lastChange,
    ).toEqual({
      id: "abababab-abab-4bab-8bab-abababababae",
      time: at(-30).toISOString(),
      title: "Azure Resource Health: Available → Degraded",
      eventType: "provider-event",
      cloudHealth: {
        source: "azure-resource",
        event: "Degraded",
        status: "Available",
      },
      isBeforeFirstDetection: true,
    });
  });

  test("a change both reads find is listed once, and the latest of all is the last change", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    function change(id: string, minutes: number): ChangeEvent {
      const row: ChangeEvent = new ChangeEvent();
      row._id = new ObjectID(id);
      row.time = at(minutes);
      row.title = `change ${id.slice(-2)}`;
      row.eventType = "cloud-change";
      row.primaryEntityId = new ObjectID(CLOUD_ID);
      row.attributes = { "oneuptime.resource.id": CLOUD_ID } as never;
      return row;
    }

    const older: ChangeEvent = change(
      "abababab-abab-4bab-8bab-ababababab01",
      -300,
    );
    const latest: ChangeEvent = change(
      "abababab-abab-4bab-8bab-ababababab02",
      -10,
    );

    jest
      .spyOn(ChangeEventService, "findBy")
      .mockImplementation(
        async (data: unknown): Promise<Array<ChangeEvent>> => {
          const query: JSONObject = (data as { query: JSONObject }).query;

          return query["attributes"] ? [latest, older] : [older];
        },
      );

    const json: SecurityCaseImpactJson = await impact();

    expect(
      recordOf(json, SecurityConnectionKind.CloudResource).lastChange?.id,
    ).toBe("abababab-abab-4bab-8bab-ababababab02");
  });

  /*
   * Only what the case's reader may read, from a week before the case's
   * window to its end: the read by the attribute asks with the reader's own
   * permissions and the very window the records' own read asks for, so a
   * change outside it is never found, and a reader who may not read changes
   * is told so rather than shown none.
   */
  test("a cloud resource's changes are read in the case's own window, as the records' are", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    const reads: jest.SpyInstance = jest
      .spyOn(ChangeEventService, "findBy")
      .mockResolvedValue([]);

    const json: SecurityCaseImpactJson = await impact();
    const queries: Array<JSONObject> = reads.mock.calls.map(
      (call: Array<unknown>): JSONObject => {
        return (call[0] as { query: JSONObject }).query;
      },
    );
    const byRecord: JSONObject = queries.find((query: JSONObject) => {
      return !query["attributes"];
    })!;
    const byAttribute: JSONObject = queries.find((query: JSONObject) => {
      return Boolean(query["attributes"]);
    })!;
    const window: InBetween<Date> = byAttribute[
      "time"
    ] as unknown as InBetween<Date>;

    expect(window).toEqual(byRecord["time"]);
    expect(new Date(window.startValue).toISOString()).toBe(
      new Date(
        new Date(json.windowStart).getTime() -
          IMPACT_CHANGE_LOOKBACK_IN_DAYS * 24 * 60 * 60 * 1000,
      ).toISOString(),
    );
    expect(new Date(window.endValue).toISOString()).toBe(json.windowEnd);
    // Every read asks as the case's reader, in the case's project.
    for (const call of reads.mock.calls) {
      expect((call[0] as { props: unknown }).props).toBe(CALLER);
      expect((call[0] as { query: JSONObject }).query["projectId"]).toBe(
        PROJECT_ID,
      );
    }
  });

  test("a reader who may not read changes is told so, and no cloud change is shown", async () => {
    const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(ChangeEventService, "findBy")
      .mockRejectedValue(new NotAuthorizedException("no"));

    const json: SecurityCaseImpactJson = await impact();

    expect(json.unreadableSources).toContain(SecurityCaseImpactSource.Changes);
    expect(
      recordOf(json, SecurityConnectionKind.CloudResource).lastChange,
    ).toBeNull();
    expect(logger.error).not.toHaveBeenCalled();
  });

  test(`at most ${IMPACT_MAX_CLOUD_RESOURCES_READ} cloud resources' changes are read`, async () => {
    const many: Array<SecurityConnectedResourceJson> = Array.from({
      length: IMPACT_MAX_CLOUD_RESOURCES_READ + 5,
    }).map((_value: unknown, index: number): SecurityConnectedResourceJson => {
      return connectedResource(
        SecurityConnectionKind.CloudResource,
        `efefefef-efef-4fef-8fef-${String(index).padStart(12, "0")}`,
        `resource-${index}`,
      );
    });

    jest
      .spyOn(SecurityConnections, "forCase")
      .mockResolvedValue(connections({ resources: many }));
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    const reads: jest.SpyInstance = jest
      .spyOn(ChangeEventService, "findBy")
      .mockResolvedValue([]);

    await impact();

    // The records' own read, then one a cloud resource.
    expect(reads).toHaveBeenCalledTimes(1 + IMPACT_MAX_CLOUD_RESOURCES_READ);
  });

  test("a case with no cloud resource reads its records' own changes only", async () => {
    // The default case: a service and a host.
    const reads: jest.SpyInstance = jest.spyOn(ChangeEventService, "findBy");

    await impact();

    expect(reads).toHaveBeenCalledTimes(1);
    expect(
      (reads.mock.calls[0]![0] as { query: JSONObject }).query["attributes"],
    ).toBeUndefined();
  });

  test("lists the machines the case's addresses talked to, the busiest first", async () => {
    const json: SecurityCaseImpactJson = await impact();

    expect(json.flowPeers).toEqual([
      {
        caseAddress: "203.0.113.7",
        peerAddress: "10.0.3.17",
        direction: "out",
        bytes: 1048576,
        packets: 900,
        lastSeen: "2026-10-27T06:40:00.000Z",
      },
    ]);

    const statement: Statement = flowQuery.mock.calls[0]![0] as Statement;

    expect(readStatementValues(statement)).toContainEqual(["203.0.113.7"]);
  });

  test("says the records are reachable from the internet, on evidence: a public request that reached the app, then a public address", async () => {
    const json: SecurityCaseImpactJson = await impact();

    expect(json.internet).toEqual({
      exposure: SecurityCaseInternetExposure.Yes,
      evidence: [
        {
          kind: SecurityCaseExposureEvidenceKind.PublicRequestReachedApp,
          address: "203.0.113.7",
          time: at(5).toISOString(),
          requestOutcome: "Reached App",
        },
        {
          kind: SecurityCaseExposureEvidenceKind.PublicAddress,
          address: "198.51.100.20",
          recordName: "web-1",
        },
      ],
    });
    expect(json.unreadableSources).toEqual([]);
    expect(json.failedSources).toEqual([]);
    // One read for the requests that reached the app, one for what the edge did.
    expect(eventQuery).toHaveBeenCalledTimes(2);
  });

  /*
   * The security events read for the edge: the requests from the case's
   * addresses that Cloudflare (or another edge) acted on, grouped by what it
   * did, beside the app's own requests from the same addresses.
   */
  function eventsWithEdge(edge: Array<JSONObject> | Error): void {
    eventQuery.mockImplementation(async (statement: Statement) => {
      if (statement.query.includes("AS edgeAction")) {
        if (edge instanceof Error) {
          throw edge;
        }

        return queryResult(edge);
      }

      return queryResult([
        {
          principalIp: "203.0.113.7",
          requestOutcome: "Reached App",
          firstSeen: "2026-10-27 06:05:00.000000000",
        },
      ]);
    });
  }

  test("says what the edge did with the case's addresses, beside how far their requests got in the app", async () => {
    eventsWithEdge([
      {
        principalIp: "203.0.113.7",
        vendorName: "Cloudflare",
        edgeAction: "blocked",
        requestOutcome: "Rejected",
        requests: "380",
        maxSampleInterval: "10",
      },
      {
        principalIp: "203.0.113.7",
        vendorName: "Cloudflare",
        edgeAction: "challenged",
        requestOutcome: "Rejected",
        requests: "20",
        maxSampleInterval: "10",
      },
      {
        principalIp: "203.0.113.7",
        vendorName: "Cloudflare",
        edgeAction: "logged",
        requestOutcome: "Reached App",
        requests: "3",
        maxSampleInterval: "1",
      },
      // The app's own logs and traces: no edge action, an outcome of their own.
      {
        principalIp: "203.0.113.7",
        vendorName: "OneUptime",
        edgeAction: "",
        requestOutcome: "Reached App",
        requests: "7",
        maxSampleInterval: "0",
      },
      {
        principalIp: "203.0.113.7",
        vendorName: "OneUptime",
        edgeAction: "",
        requestOutcome: "Reached Database",
        requests: "2",
        maxSampleInterval: "0",
      },
    ]);

    const json: SecurityCaseImpactJson = await impact();

    expect(json.edge).toEqual({
      addresses: [
        {
          address: "203.0.113.7",
          edges: [
            {
              edge: "Cloudflare",
              blocked: 380,
              challenged: 20,
              passedChallenge: 0,
              logged: 3,
              letThrough: 0,
              other: 0,
              isEstimate: true,
            },
          ],
          app: { rejected: 0, reachedApp: 7, errored: 0, reachedDatabase: 2 },
        },
      ],
    });
    expect(json.failedSources).toEqual([]);

    // For the case's addresses only, in the case's project.
    const statement: Statement = eventQuery.mock.calls
      .map((call: Array<unknown>): Statement => {
        return call[0] as Statement;
      })
      .find((candidate: Statement): boolean => {
        return candidate.query.includes("AS edgeAction");
      })!;

    expect(readStatementValues(statement)).toContainEqual(["203.0.113.7"]);
    expect(JSON.stringify(readStatementValues(statement))).toContain(
      PROJECT_ID.toString(),
    );
  });

  test("an edge no event names says nothing at the edge", async () => {
    eventsWithEdge([]);

    expect((await impact()).edge).toEqual({ addresses: [] });
  });

  test("an edge read that fails is said, and the rest of the impact is still told", async () => {
    eventsWithEdge(new Error("ClickHouse timed out"));

    const json: SecurityCaseImpactJson = await impact();

    expect(json.edge).toBeNull();
    expect(json.failedSources).toEqual([SecurityCaseImpactSource.Events]);
    expect(json.internet.exposure).toBe(SecurityCaseInternetExposure.Yes);
    expect(logger.error).toHaveBeenCalled();
  });

  test("a case naming no address reads no flows and no requests, and knows nothing to say about the internet but its records' own addresses", async () => {
    caseRead([{ type: SecurityEntityType.Host, value: "web-1" }]);
    jest.spyOn(HostService, "findBy").mockResolvedValue([]);

    const json: SecurityCaseImpactJson = await impact();

    expect(flowQuery).not.toHaveBeenCalled();
    expect(eventQuery).not.toHaveBeenCalled();
    expect(json.flowPeers).toEqual([]);
    expect(json.internet).toEqual({
      exposure: SecurityCaseInternetExposure.Unknown,
      evidence: [],
    });
  });

  test("says which facts the reader's role cannot read, never showing them as nothing", async () => {
    permissionCheck.mockRejectedValue(new NotAuthorizedException("no"));
    jest
      .spyOn(ServiceOwnerTeamService, "findBy")
      .mockRejectedValue(new NotAuthorizedException("no"));
    jest
      .spyOn(TelemetryReadAccess, "getScope")
      .mockRejectedValue(new NotAuthorizedException("no"));

    const json: SecurityCaseImpactJson = await impact();
    const service: SecurityCaseImpactRecordJson = recordOf(
      json,
      SecurityConnectionKind.Service,
    );

    expect(json.unreadableSources).toEqual([
      SecurityCaseImpactSource.Dependencies,
      SecurityCaseImpactSource.NetworkFlows,
      SecurityCaseImpactSource.Owners,
    ]);
    expect(service.calls).toBeNull();
    expect(service.owners).toBeNull();
    expect(json.flowPeers).toBeNull();
    // The rest is still told.
    expect(json.statusPages).toHaveLength(1);
    expect(topologyRead).not.toHaveBeenCalled();
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("says which facts could not be read this time", async () => {
    jest
      .spyOn(StatusPageResourceService, "findBy")
      .mockRejectedValue(new Error("connection reset"));

    const json: SecurityCaseImpactJson = await impact();

    expect(json.statusPages).toBeNull();
    expect(json.failedSources).toEqual([SecurityCaseImpactSource.StatusPages]);
    expect(logger.error).toHaveBeenCalled();
  });

  test("says some records are hidden when the reader's role cannot read every kind the case names", async () => {
    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        unreadableKinds: [SecurityConnectionKind.NetworkDevice],
        hasMoreResources: true,
      }),
    );

    const json: SecurityCaseImpactJson = await impact();

    expect(json.unreadableSources).toEqual([SecurityCaseImpactSource.Records]);
    expect(json.hasMoreRecords).toBe(true);
  });

  test("names the data the case puts at risk, read as the reader from the case's entities", async () => {
    const entities: Array<JSONObject> = [
      { type: SecurityEntityType.IpAddress, value: "203.0.113.7" },
      {
        type: SecurityEntityType.User,
        value: "arn:aws:sts::123456789012:assumed-role/exporter/i-0abc",
      },
    ];
    caseRead(entities);

    const dataAtRisk: jest.SpyInstance = jest
      .spyOn(SecurityCaseDataAtRisk, "read")
      .mockResolvedValue({
        stores: [
          {
            id: "s1",
            name: "card-vault",
            kind: "AWS S3 bucket",
            sensitivity: "Restricted",
            dataTypeIds: ["credit-card-number"],
            estimatedRecords: 1200000,
            exposure: "Public",
            isNamedByCase: false,
            reachedThrough: ["exporter"],
            identityCount: 14,
            externalIdentityCount: 2,
          },
        ],
        identities: [],
        hasMoreStores: false,
      });

    const json: SecurityCaseImpactJson = await impact();

    expect(
      json.dataAtRisk?.stores.map((store: { name: string }) => {
        return store.name;
      }),
    ).toEqual(["card-vault"]);
    expect(dataAtRisk).toHaveBeenCalledWith({
      projectId: PROJECT_ID,
      entities,
      props: CALLER,
    });
  });

  test("a role that cannot read Data Security sees the data stores named among what it cannot read", async () => {
    caseRead([
      {
        type: SecurityEntityType.User,
        value: "arn:aws:iam::123456789012:role/app",
      },
    ]);
    jest
      .spyOn(DataSecurityIdentityService, "findBy")
      .mockRejectedValue(new NotAuthorizedException("no"));

    const json: SecurityCaseImpactJson = await impact();

    expect(json.dataAtRisk).toBeNull();
    expect(json.unreadableSources).toEqual([
      SecurityCaseImpactSource.DataStores,
    ]);
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("data at risk that could not be read is said, and the rest of the impact is told", async () => {
    jest
      .spyOn(SecurityCaseDataAtRisk, "read")
      .mockRejectedValue(new Error("connection reset"));

    const json: SecurityCaseImpactJson = await impact();

    expect(json.dataAtRisk).toBeNull();
    expect(json.failedSources).toEqual([SecurityCaseImpactSource.DataStores]);
    expect(json.records).toHaveLength(2);
  });

  test("reads every fact as the reader", async () => {
    await impact();

    for (const spy of [
      InventoryItemService.findBy,
      ServiceOwnerTeamService.findBy,
      ServiceOwnerUserService.findBy,
      ChangeEventService.findBy,
      MonitorService.findBy,
      StatusPageResourceService.findBy,
      HostService.findBy,
    ] as Array<unknown>) {
      expect(spy).toHaveBeenCalledWith(
        expect.objectContaining({ props: CALLER }),
      );
    }
  });
});

/*
 * THE CHANGES, READ AS CLICKHOUSE IS SENT THEM (#12542).
 *
 * The tests above stand in for ChangeEventService.findBy whole, so the read
 * itself was never compiled. It asked for the records' changes with
 * Postgres's QueryHelper.any - a TypeORM operator, which the ClickHouse
 * client could not write ("TypeError: Cannot convert a Symbol value to a
 * string") - and the Changes failed for every case that named a record.
 * Here the service's own findBy compiles each read, and the client's own
 * code writes it into the request it sends (Helpers/ClickhouseRequest).
 */
describe("a case's changes, read as ClickHouse is sent them", () => {
  const CLOUD_ID: string = "efefefef-efef-4fef-8fef-efefefefefef";

  // A deploy of the case's service, as ClickHouse answers its row.
  const DEPLOY_ROW: JSONObject = {
    _id: "abababab-abab-4bab-8bab-abababababab",
    time: "2026-10-27 04:00:00.000000000",
    eventType: "deployment",
    title: "checkout v1.4.2",
    primaryEntityId: SERVICE_ID,
    attributes: { "service.version": "v1.4.2" },
  };

  // A cloud resource's change: no primary record, the resource by its attribute.
  const CLOUD_ROW: JSONObject = {
    _id: "abababab-abab-4bab-8bab-abababababad",
    time: "2026-10-27 05:15:00.000000000",
    eventType: "cloud-change",
    title: "Failed: DeleteLoadBalancer on checkout-alb",
    primaryEntityId: "",
    attributes: {
      "oneuptime.change.source": "cloud",
      "oneuptime.cloud.operation": "DeleteLoadBalancer",
      "oneuptime.change.status": "failed",
      "oneuptime.cloud.resource_name": "checkout-alb",
      "oneuptime.resource.type": "CloudResource",
      "oneuptime.resource.id": CLOUD_ID,
    },
  };

  let reads: AnsweredReads;

  beforeEach(() => {
    // The service's own read, in place of the stand-in every test above uses.
    jest.spyOn(ChangeEventService, "findBy").mockRestore();
    // The reader may read changes: what they may read is not what this tests.
    jest
      .spyOn(AnalyticsModelPermission, "checkReadPermission")
      .mockImplementation((async (
        _modelType: unknown,
        query: unknown,
        select: unknown,
      ): Promise<unknown> => {
        return { query, select };
      }) as never);
    reads = answerReadsOf(
      ChangeEventService,
      (statement: Statement): Array<JSONObject> => {
        const sent: string = echoStatement(statement);

        if (sent.includes("primaryEntityId IN")) {
          return [DEPLOY_ROW];
        }

        return sent.includes(CLOUD_ID) ? [CLOUD_ROW] : [];
      },
    );
  });

  test("the records' changes are sent by the records' ids, and each record names its last", async () => {
    const json: SecurityCaseImpactJson = await impact();

    // Read, not failed: before #12542 the Changes failed here, every time.
    expect(json.failedSources).toEqual([]);
    expect(json.unreadableSources).toEqual([]);
    expect(logger.error).not.toHaveBeenCalled();
    expect(recordOf(json, SecurityConnectionKind.Service).lastChange).toEqual({
      id: "abababab-abab-4bab-8bab-abababababab",
      time: at(-120).toISOString(),
      title: "checkout v1.4.2",
      eventType: "deployment",
      version: "v1.4.2",
      isBeforeFirstDetection: true,
    });
    // The host's changes were asked for too; none was answered.
    expect(recordOf(json, SecurityConnectionKind.Host).lastChange).toBeNull();

    // One read, by both records' ids: a list of texts ClickHouse matches the column against.
    expect(reads.statements).toHaveLength(1);
    expect(echoStatement(reads.statements[0]!)).toContain(
      `primaryEntityId IN _CAST(['${SERVICE_ID}', '${HOST_ID}'], 'Array(String)')`,
    );
  });

  test("a cloud resource's changes are sent by the attribute that names it, beside the records' own", async () => {
    jest.spyOn(SecurityConnections, "forCase").mockResolvedValue(
      connections({
        resources: [
          connectedResource(
            SecurityConnectionKind.Service,
            SERVICE_ID,
            "checkout",
          ),
          connectedResource(
            SecurityConnectionKind.CloudResource,
            CLOUD_ID,
            "checkout-alb",
          ),
        ],
      }),
    );
    jest.spyOn(CloudResourceOwnerTeamService, "findBy").mockResolvedValue([]);
    jest.spyOn(CloudResourceOwnerUserService, "findBy").mockResolvedValue([]);

    const json: SecurityCaseImpactJson = await impact();

    expect(json.failedSources).toEqual([]);
    expect(
      recordOf(json, SecurityConnectionKind.CloudResource).lastChange,
    ).toEqual({
      id: "abababab-abab-4bab-8bab-abababababad",
      time: at(-45).toISOString(),
      title: "Failed: DeleteLoadBalancer on checkout-alb",
      eventType: "cloud-change",
      cloudChange: {
        operation: "DeleteLoadBalancer",
        resource: "checkout-alb",
        failed: true,
      },
      isBeforeFirstDetection: true,
    });
    expect(recordOf(json, SecurityConnectionKind.Service).lastChange?.id).toBe(
      "abababab-abab-4bab-8bab-abababababab",
    );

    // The records' own read, then the cloud resource's by its attribute.
    expect(reads.statements).toHaveLength(2);
    expect(echoStatement(reads.statements[0]!)).toContain(
      `primaryEntityId IN _CAST(['${SERVICE_ID}', '${CLOUD_ID}'], 'Array(String)')`,
    );
    expect(echoStatement(reads.statements[1]!)).toContain(
      `attributes['oneuptime.resource.id'] = '${CLOUD_ID}'`,
    );
  });

  test("every read stays in the case's project and its window, as the case's reader", async () => {
    const reader: jest.SpyInstance = jest.spyOn(
      AnalyticsModelPermission,
      "checkReadPermission",
    );

    await impact();

    const sent: string = echoStatement(reads.statements[0]!);

    expect(sent).toContain(`projectId = '${PROJECT_ID.toString()}'`);
    expect(sent).toMatch(/time >= _CAST\('[^']+', 'DateTime64\(9\)'\)/);
    expect(sent).toMatch(/time <= _CAST\('[^']+', 'DateTime64\(9\)'\)/);
    expect(reader).toHaveBeenCalledWith(
      ChangeEvent,
      expect.anything(),
      expect.anything(),
      CALLER,
      undefined,
      expect.anything(),
    );
  });
});

describe("the reads an impact is made of", () => {
  test("the case's addresses: each once, in one spelling, only its addresses", () => {
    expect(
      getCaseAddresses([
        { type: SecurityEntityType.IpAddress, value: "203.0.113.7" },
        { type: SecurityEntityType.IpAddress, value: " 203.0.113.7 " },
        { type: SecurityEntityType.IpAddress, value: "::ffff:203.0.113.7" },
        { type: SecurityEntityType.IpAddress, value: "2001:0DB8::7" },
        { type: SecurityEntityType.IpAddress, value: "not an address" },
        { type: SecurityEntityType.Host, value: "198.51.100.1" },
      ]),
    ).toEqual(["203.0.113.7", "2001:db8:0:0:0:0:0:7"]);
  });

  test("the flows' SQL binds the addresses and keeps to the reader's devices", () => {
    const statement: Statement = buildFlowPeersStatement({
      projectId: PROJECT_ID,
      addresses: ["203.0.113.7'); DROP TABLE x; --"],
      start: at(0),
      end: at(60),
      devices: { serviceIds: [new ObjectID(HOST_ID)] },
      limit: 10,
    });

    expect(statement.query).not.toContain("DROP TABLE");
    expect(statement.query).toContain("networkDeviceId IN (");
    expect(statement.query).toContain(
      "GROUP BY caseAddress, peerAddress, direction",
    );
  });

  test("the requests' SQL asks only for those that reached the app", () => {
    const statement: Statement = buildReachedRequestsStatement({
      projectId: PROJECT_ID,
      addresses: ["203.0.113.7"],
      start: at(0),
      end: at(60),
      serviceFilter: {},
      limit: 10,
    });

    expect(statement.query).toContain("requestOutcome IN (");
    expect(JSON.stringify(readStatementValues(statement))).toContain(
      "Reached App",
    );
    expect(JSON.stringify(readStatementValues(statement))).toContain(
      "Reached Database",
    );
    expect(JSON.stringify(readStatementValues(statement))).not.toContain(
      "Rejected",
    );
  });

  test("the edge's SQL counts each event as the requests it stands for, by address, product, edge action and outcome", () => {
    const statement: Statement = buildEdgeActivityStatement({
      projectId: PROJECT_ID,
      addresses: ["203.0.113.7'); DROP TABLE x; --"],
      start: at(0),
      end: at(60),
      serviceFilter: {},
      limit: IMPACT_MAX_EDGE_ROWS,
    });
    const params: string = JSON.stringify(readStatementValues(statement));

    expect(statement.query).not.toContain("DROP TABLE");
    expect(statement.query).toContain("principalIp IN (");
    // An event Cloudflare sampled stands for its sample interval's requests.
    expect(statement.query).toContain(
      "sum(greatest(toUInt64(1), toUInt64OrZero(attributes[",
    );
    expect(statement.query).toContain("AS maxSampleInterval");
    expect(statement.query).toContain(
      "GROUP BY principalIp, vendorName, edgeAction, requestOutcome",
    );
    expect(params).toContain("oneuptime.edge.action");
    expect(params).toContain("oneuptime.edge.sample_interval");
    // Web requests only: what an edge acts on, and what the app answered.
    expect(readStatementValues(statement)).toContain(4002);
    expect(readStatementValues(statement)).toContain(IMPACT_MAX_EDGE_ROWS);
  });
});
