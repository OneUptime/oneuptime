import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { AgentKind } from "../../../../App/FeatureSet/Dashboard/src/Components/AgentVersion/AgentKind";
import {
  FleetLoadResult,
  INFRASTRUCTURE_AGENT_SILENT_AFTER_MINUTES,
  loadProjectFleet,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import FleetShow from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetShow";
import {
  FleetConnectionStatus,
  FleetItem,
  FleetKind,
  getFleetCounts,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import DatabaseServer from "../../../Models/DatabaseModels/DatabaseServer";
import DeviceManagementConnection from "../../../Models/DatabaseModels/DeviceManagementConnection";
import Host from "../../../Models/DatabaseModels/Host";
import KubernetesAiAgent from "../../../Models/DatabaseModels/KubernetesAiAgent";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import OpenStackCloud from "../../../Models/DatabaseModels/OpenStackCloud";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import ResourceAiAgent from "../../../Models/DatabaseModels/ResourceAiAgent";
import Runner, {
  RunnerConnectionStatus,
} from "../../../Models/DatabaseModels/Runner";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import StorageArray from "../../../Models/DatabaseModels/StorageArray";
import StorageArrayConnection from "../../../Models/DatabaseModels/StorageArrayConnection";
import VMwareVCenter from "../../../Models/DatabaseModels/VMwareVCenter";
import XcpNgConnection from "../../../Models/DatabaseModels/XcpNgConnection";
import XcpNgPool from "../../../Models/DatabaseModels/XcpNgPool";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import { LIMIT_PER_PROJECT } from "../../../Types/Database/LimitMax";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ProductKey from "../../../Types/Product/ProductKey";
import AiResourceType from "../../../Types/ResourceAiAgent/AiResourceType";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getProjectPermissionsStorageKey } from "../../../UI/Utils/Permission";

/*
 * WHAT INVENTORY > FLEET READS (#20492, #11262).
 *
 * Every record of every kind that has an agent, a probe, a Runner or a
 * connection, however many there are: the page used to stop at the first 200
 * of a kind, in no order, so what was down could be missing without a word.
 *
 * Each source of the page is a list of its own, and the server refuses a list
 * whole when its reader may not read the kind of record, or one column the
 * list selects, filters or sorts by. The page then has nothing of that source
 * and says that some could not be loaded.
 *
 * So every list the page asks for is held to who may read what, as the models
 * say it, for a reader of each permission that reads one of the kinds.
 */

const USER_ID: string = "20492000-0000-4000-8000-000000000001";
const PROJECT_ID: string = "20492000-0000-4000-8000-000000000002";
const OFFICE_PROBE_ID: string = "20492000-0000-4000-8000-000000000003";
const LAB_PROBE_ID: string = "20492000-0000-4000-8000-000000000004";
const HOST_ID: string = "20492000-0000-4000-8000-000000000005";

// The page lists this many kinds of agents and connections.
const NUMBER_OF_SOURCES: number = 25;

type ModelType = { new (): BaseModel };

interface ListRequest {
  modelType: ModelType;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
  limit: number;
  skip: number;
}

let reader: Permission | null = null;
let requests: Array<ListRequest> = [];
let rows: Map<ModelType, Array<BaseModel>> = new Map();
let failing: ModelType | "all" | null = null;

function holdInProject(permission: Permission): void {
  reader = permission;
  localStorage.setItem("user_id", USER_ID);
  localStorage.setItem("is_master_admin", "false");
  sessionStorage.setItem("current_project_id", PROJECT_ID);
  localStorage.setItem(
    getProjectPermissionsStorageKey(PROJECT_ID)!,
    JSON.stringify({
      projectId: PROJECT_ID,
      permissions: [{ permission: permission }],
    }),
  );
}

async function load(
  offProducts: Array<ProductKey> = [],
): Promise<FleetLoadResult> {
  requests = [];

  return await loadProjectFleet({
    projectId: new ObjectID(PROJECT_ID),
    offProducts: offProducts,
    serverVersion: "18.8.0",
  });
}

let numberOfRecords: number = 0;

// A record of a kind, as the server sends it.
function record<T extends BaseModel>(
  modelType: { new (): T },
  fields: Partial<Record<string, unknown>>,
): T {
  const row: T = new modelType();
  Object.assign(row, {
    _id: `11262000-0000-4000-8000-${(++numberOfRecords)
      .toString()
      .padStart(12, "0")}`,
    ...fields,
  });
  return row;
}

function minutesAgo(minutes: number): Date {
  return new Date(Date.now() - minutes * 60 * 1000);
}

// What Fleet lists for one record, or nothing.
async function rowOf(row: BaseModel): Promise<FleetItem | undefined> {
  rows = new Map([[row.constructor as ModelType, [row]]]);
  const fleet: FleetLoadResult = await load();
  expect(fleet.failed).toEqual([]);
  expect(fleet.items.length).toBeLessThanOrEqual(1);
  return fleet.items[0];
}

function modelsAskedFor(): Array<ModelType> {
  return requests.map((request: ListRequest): ModelType => {
    return request.modelType;
  });
}

// What of `request` the server refuses whoever holds `held` alone.
function refusalsOf(request: ListRequest, held: Permission): Array<string> {
  const model: BaseModel = new request.modelType();
  const name: string = request.modelType.name;
  const tableReaders: Array<Permission> = model.readRecordPermissions;
  /*
   * One permission reads every operational resource (a monitor is one), and
   * of it each column that lets in everyone its table does.
   */
  const holdsWildcard: boolean =
    held === Permission.ReadAllOperationalResources &&
    model.isOperationalResource;

  if (!tableReaders.includes(held) && !holdsWildcard) {
    return [`${held} may not read ${name}`];
  }

  const mayReadColumn: (column: string) => boolean = (
    column: string,
  ): boolean => {
    const readers: Array<Permission> =
      model.getColumnAccessControlFor(column)?.read || [];

    return (
      readers.includes(held) ||
      (holdsWildcard &&
        tableReaders.every((permission: Permission): boolean => {
          return readers.includes(permission);
        }))
    );
  };

  const refusals: Array<string> = [];

  for (const [column, value] of [
    ...Object.entries(request.query),
    ...Object.entries(request.select),
    ...Object.entries(request.sort),
  ]) {
    if (!mayReadColumn(column)) {
      refusals.push(`${held} may not read ${name}.${column}`);
    }

    const related: ModelType | undefined =
      model.getTableColumnMetadata(column)?.modelType;

    if (!related || typeof value !== "object") {
      continue;
    }

    for (const inner of Object.keys(value as Record<string, unknown>)) {
      if (
        !new related().getTableColumnMetadata(inner)?.canReadOnRelationQuery
      ) {
        refusals.push(`nobody reads ${inner} through ${name}.${column}`);
      }
    }
  }

  return refusals;
}

function probe(data: {
  id: string;
  name: string;
  status: ProbeConnectionStatus;
  version?: string;
}): Probe {
  const row: Probe = new Probe();
  row._id = data.id;
  row.name = data.name;
  row.connectionStatus = data.status;
  row.lastAlive = new Date("2026-12-26T09:00:00.000Z");

  if (data.version) {
    row.reportedVersion = data.version;
  }

  return row;
}

beforeEach(() => {
  reader = null;
  rows = new Map();
  failing = null;

  jest.spyOn(ModelAPI, "getList").mockImplementation((async (
    request: ListRequest,
  ): Promise<ListResult<BaseModel>> => {
    requests.push(request);

    if (failing === "all" || request.modelType === failing) {
      throw new HTTPErrorResponse(400, { message: "The clocks differ." }, {});
    }

    const refusals: Array<string> = reader ? refusalsOf(request, reader) : [];

    if (refusals.length > 0) {
      throw new HTTPErrorResponse(422, { message: refusals.join(", ") }, {});
    }

    // A page of them, never more than a list may hold.
    const all: Array<BaseModel> = rows.get(request.modelType) || [];
    const limit: number = Math.min(request.limit, LIMIT_PER_PROJECT);

    return {
      data: all.slice(request.skip, request.skip + limit),
      count: all.length,
      skip: request.skip,
      limit: limit,
    };
  }) as unknown as typeof ModelAPI.getList);
});

afterEach(() => {
  jest.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("the sources of Inventory > Fleet", () => {
  test("list the project's own probes, with their status and version", async () => {
    holdInProject(Permission.ProjectMember);
    rows.set(Probe, [
      probe({
        id: OFFICE_PROBE_ID,
        name: "Office probe",
        status: ProbeConnectionStatus.Connected,
        version: "18.8.0",
      }),
      probe({
        id: LAB_PROBE_ID,
        name: "Lab probe",
        status: ProbeConnectionStatus.Disconnected,
        version: "18.7.0",
      }),
    ]);

    const fleet: FleetLoadResult = await load();

    expect(
      fleet.items.map((item: FleetItem) => {
        return [
          item.name,
          item.kind,
          item.status,
          item.version,
          item.isOutdated,
        ];
      }),
    ).toEqual([
      [
        "Lab probe",
        FleetKind.Probe,
        FleetConnectionStatus.Disconnected,
        "18.7.0",
        true,
      ],
      [
        "Office probe",
        FleetKind.Probe,
        FleetConnectionStatus.Connected,
        "18.8.0",
        false,
      ],
    ]);
    expect(getFleetCounts(fleet.items)[FleetShow.All]).toBe(2);
    expect(fleet.failed).toEqual([]);
  });

  test("say nothing of a probe's version to a reader who may not read it", async () => {
    holdInProject(Permission.ReadProjectMonitor);
    rows.set(Probe, [
      probe({
        id: OFFICE_PROBE_ID,
        name: "Office probe",
        status: ProbeConnectionStatus.Connected,
      }),
    ]);

    const fleet: FleetLoadResult = await load();

    expect(fleet.items).toHaveLength(1);
    expect(fleet.items[0]).toMatchObject({
      name: "Office probe",
      status: FleetConnectionStatus.Connected,
      version: null,
      isOutdated: false,
      latestVersion: null,
    });
    // What the page draws a probe's version from.
    expect(fleet.items[0]!.probeRecord).toBeUndefined();
    expect(fleet.failed).toEqual([]);
  });

  test("ask for nothing that the reader may not read", async () => {
    holdInProject(Permission.ProjectOwner);
    await load();

    expect(new Set(modelsAskedFor()).size).toBe(NUMBER_OF_SOURCES);

    const readers: Set<Permission> = new Set(
      modelsAskedFor().flatMap((modelType: ModelType): Array<Permission> => {
        return new modelType().readRecordPermissions;
      }),
    );
    const refused: Array<string> = [];

    for (const permission of readers) {
      holdInProject(permission);
      await load();

      refused.push(
        ...requests.flatMap((request: ListRequest): Array<string> => {
          return refusalsOf(request, permission);
        }),
      );
    }

    expect(refused).toEqual([]);
  });

  test("leave out a kind that the reader may not read, and do not say that it is missing", async () => {
    holdInProject(Permission.ProjectMember);

    const fleet: FleetLoadResult = await load();

    expect(modelsAskedFor()).not.toContain(SecurityEventConnection);
    expect(modelsAskedFor()).toHaveLength(NUMBER_OF_SOURCES - 1);
    expect(fleet.failed).toEqual([]);
  });

  test("name the one that could not be loaded, and list the others", async () => {
    holdInProject(Permission.ProjectOwner);
    failing = Probe;

    const host: Host = new Host();
    host._id = HOST_ID;
    host.name = "web-1";
    rows.set(Host, [host]);

    const fleet: FleetLoadResult = await load();

    expect(
      fleet.items.map((item: FleetItem): string => {
        return item.name;
      }),
    ).toEqual(["web-1"]);
    expect(fleet.failed).toEqual(["Probes"]);
    expect(fleet.error).toBeNull();
  });

  test("say why, when none of them could be loaded", async () => {
    holdInProject(Permission.ProjectOwner);
    failing = "all";

    const fleet: FleetLoadResult = await load();

    expect(fleet.items).toEqual([]);
    expect(fleet.failed).toHaveLength(NUMBER_OF_SOURCES);
    expect(fleet.error).toBe("The clocks differ.");
  });

  test("are all asked for while the reader's permissions are not known yet", async () => {
    await load();

    expect(modelsAskedFor()).toHaveLength(NUMBER_OF_SOURCES);
  });

  test("leave out the products that are off on this server", async () => {
    holdInProject(Permission.ProjectOwner);
    await load([ProductKey.Hosts, ProductKey.Monitors]);

    const models: Array<ModelType> = modelsAskedFor();
    expect(models).not.toContain(Host);
    expect(models).not.toContain(Monitor);
    expect(models).not.toContain(Probe);
    expect(models).toContain(KubernetesCluster);
  });
});

describe("however many there are", () => {
  test("a kind with more than one list may hold is read to its end, and what is down is first", async () => {
    holdInProject(Permission.ProjectOwner);

    const many: number = LIMIT_PER_PROJECT + 1_250;
    const hosts: Array<BaseModel> = [];

    for (let index: number = 0; index < many; index++) {
      hosts.push(
        record(Host, {
          name: `edge-${index}`,
          // The very last one is down.
          otelCollectorStatus:
            index === many - 1 ? "disconnected" : "connected",
          agentVersion: "0.140.0",
          lastSeenAt: new Date("2026-12-26T09:00:00.000Z"),
        }),
      );
    }
    rows.set(Host, hosts);

    const fleet: FleetLoadResult = await load();

    expect(getFleetCounts(fleet.items)[FleetShow.All]).toBe(many);
    expect(getFleetCounts(fleet.items)[FleetShow.NeedsAttention]).toBe(1);
    expect(fleet.items[0]!.name).toBe(`edge-${many - 1}`);
    expect(
      new Set(
        fleet.items.map((item: FleetItem): string => {
          return item.id;
        }),
      ).size,
    ).toBe(many);
    expect(
      requests
        .filter((request: ListRequest): boolean => {
          return request.modelType === Host;
        })
        .map((request: ListRequest): number => {
          return request.skip;
        }),
    ).toEqual([0, LIMIT_PER_PROJECT]);
  });
});

describe("what each kind of record is", () => {
  beforeEach(() => {
    holdInProject(Permission.ProjectOwner);
  });

  const SEEN: Date = new Date("2026-12-26T09:00:00.000Z");

  test("a host: its collector, the agent of an Android device, or read by a probe", async () => {
    expect(
      await rowOf(
        record(Host, {
          name: "web-1",
          osType: "linux",
          otelCollectorStatus: "connected",
          agentVersion: "0.140.0",
          collectorInstanceUid: "0191",
          lastSeenAt: SEEN,
        }),
      ),
    ).toMatchObject({
      name: "web-1",
      kind: FleetKind.HostCollector,
      status: FleetConnectionStatus.Connected,
      version: "0.140.0",
      agentKind: AgentKind.HostCollector,
      isOutdated: true,
      lastSeenAt: SEEN,
      upgradeGuideContext: {
        hostOsType: "linux",
        isHostCollectorManaged: true,
      },
    });

    expect(
      await rowOf(
        record(Host, {
          hostIdentifier: "till-7",
          osType: "android",
          otelCollectorStatus: "disconnected",
        }),
      ),
    ).toMatchObject({
      name: "till-7",
      kind: FleetKind.AndroidAgent,
      status: FleetConnectionStatus.Disconnected,
      agentKind: AgentKind.AndroidAgent,
      version: null,
      isOutdated: false,
    });

    const agentless: FleetItem | undefined = await rowOf(
      record(Host, {
        name: "nas",
        collectionMethod: "Probe",
        collectionStatus: "AuthFailed",
        collectionErrorMessage: "Permission denied (publickey).",
        otelCollectorStatus: "connected",
      }),
    );
    expect(agentless).toMatchObject({
      name: "nas",
      kind: FleetKind.AgentlessHost,
      status: FleetConnectionStatus.Error,
      statusDetail: "Permission denied (publickey).",
      isOutdated: false,
    });
    // It has no agent, so no version and no upgrade.
    expect(agentless!.agentKind).toBeUndefined();
  });

  test.each([
    ["Succeeded", "connected", FleetConnectionStatus.Connected],
    ["PartiallySucceeded", "connected", FleetConnectionStatus.Connected],
    // The probe that read it is gone.
    ["Succeeded", "disconnected", FleetConnectionStatus.Disconnected],
    ["Failed", "connected", FleetConnectionStatus.Error],
    ["Paused", "connected", FleetConnectionStatus.Paused],
    // Not read yet with these settings.
    [undefined, "connected", FleetConnectionStatus.Connected],
    [undefined, undefined, FleetConnectionStatus.Disconnected],
  ])(
    "a vCenter a probe reads, %s and %s, is %s",
    async (
      collectionStatus: string | undefined,
      otelCollectorStatus: string | undefined,
      expected: FleetConnectionStatus,
    ) => {
      expect(
        await rowOf(
          record(VMwareVCenter, {
            name: "vcenter",
            collectionMethod: "Probe",
            collectionStatus: collectionStatus,
            collectionError: "Login failed",
            otelCollectorStatus: otelCollectorStatus,
          }),
        ),
      ).toMatchObject({
        kind: FleetKind.AgentlessVCenter,
        status: expected,
        statusDetail:
          expected === FleetConnectionStatus.Error ? "Login failed" : undefined,
      });
    },
  );

  test("a vCenter or a cloud with an agent has a version", async () => {
    expect(
      await rowOf(
        record(VMwareVCenter, {
          name: "vcenter",
          otelCollectorStatus: "connected",
          agentVersion: "0.140.0",
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.VMwareAgent,
      agentKind: AgentKind.VMwareAgent,
      isOutdated: true,
    });
    expect(
      await rowOf(
        record(OpenStackCloud, { name: "cloud", collectionMethod: "Probe" }),
      ),
    ).toMatchObject({ kind: FleetKind.AgentlessOpenStackCloud });
  });

  test("a Server / VM monitor's agent: silent after five minutes, and none where nothing was ever installed", async () => {
    const monitor: (receivedAt: Date | undefined) => Monitor = (
      receivedAt: Date | undefined,
    ): Monitor => {
      return record(Monitor, {
        name: "billing-db",
        monitorType: MonitorType.Server,
        serverMonitorRequestReceivedAt: receivedAt,
      });
    };

    expect(await rowOf(monitor(undefined))).toBeUndefined();
    // Only these monitors are asked for.
    expect(
      requests.find((request: ListRequest): boolean => {
        return request.modelType === Monitor;
      })!.query,
    ).toMatchObject({ monitorType: MonitorType.Server });

    expect(
      await rowOf(
        monitor(minutesAgo(INFRASTRUCTURE_AGENT_SILENT_AFTER_MINUTES - 1)),
      ),
    ).toMatchObject({
      name: "billing-db",
      kind: FleetKind.InfrastructureAgent,
      status: FleetConnectionStatus.Connected,
    });
    expect(
      await rowOf(
        monitor(minutesAgo(INFRASTRUCTURE_AGENT_SILENT_AFTER_MINUTES + 1)),
      ),
    ).toMatchObject({ status: FleetConnectionStatus.Disconnected });
  });

  test("what a probe reads for a connection is listed once, as the connection", async () => {
    expect(
      await rowOf(
        record(XcpNgPool, { name: "pool", collectionMethod: "Probe" }),
      ),
    ).toBeUndefined();
    expect(
      await rowOf(record(XcpNgPool, { name: "pool", agentVersion: "0.167.0" })),
    ).toMatchObject({ kind: FleetKind.XcpNgAgent });
    expect(
      await rowOf(
        record(XcpNgConnection, {
          name: "Rack 3",
          collectionStatus: "Succeeded",
          lastSuccessfulCollectionAt: SEEN,
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.XcpNgConnection,
      status: FleetConnectionStatus.Connected,
      lastSeenAt: SEEN,
    });

    expect(
      await rowOf(
        record(StorageArray, {
          name: "pure-1",
          storageSystem: StorageSystem.PureStorageFlashArray,
        }),
      ),
    ).toMatchObject({ kind: FleetKind.StorageArrayAgent });
    // An array that a probe reads is in the list as its connection.
    expect(
      await rowOf(
        record(StorageArray, {
          name: "3par-1",
          storageSystem: StorageSystem.Hpe3par,
        }),
      ),
    ).toBeUndefined();
    expect(
      await rowOf(
        record(StorageArrayConnection, {
          name: "Powerstore",
          collectionStatus: "Failed",
          collectionError: "HTTP 401",
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.StorageArrayConnection,
      status: FleetConnectionStatus.Error,
      statusDetail: "HTTP 401",
    });
  });

  test("a database only known from the calls to it has no agent, and is not listed", async () => {
    expect(
      await rowOf(record(DatabaseServer, { name: "orders", lastSeenAt: SEEN })),
    ).toBeUndefined();
    expect(
      await rowOf(
        record(DatabaseServer, {
          name: "orders",
          otelCollectorStatus: "connected",
          collectorLastSeenAt: SEEN,
          lastSeenAt: new Date(),
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.DatabaseAgent,
      status: FleetConnectionStatus.Connected,
      // When its agent was last heard of, not the database.
      lastSeenAt: SEEN,
    });
  });

  test("an AI agent leads to its resource, and the one in Kubernetes is named by its cluster", async () => {
    const hostId: string = "20492000-0000-4000-8000-0000000000aa";
    const agent: FleetItem | undefined = await rowOf(
      record(ResourceAiAgent, {
        resourceType: AiResourceType.Host,
        resourceId: new ObjectID(hostId),
        resourceIdentifier: "web-1",
        connectionStatus: "connected",
        agentVersion: "18.8.0",
        lastAliveAt: SEEN,
      }),
    );
    expect(agent).toMatchObject({
      kind: FleetKind.AiAgent,
      name: "web-1",
      status: FleetConnectionStatus.Connected,
      isOutdated: false,
    });
    expect(agent!.resourceRoute.toString()).toBe(
      `/dashboard/${PROJECT_ID}/host/${hostId}/ai/agent`,
    );

    const cluster: KubernetesCluster = new KubernetesCluster();
    cluster.name = "prod-eks";
    expect(
      await rowOf(
        record(KubernetesAiAgent, {
          kubernetesClusterId: new ObjectID(hostId),
          kubernetesCluster: cluster,
          connectionStatus: "disconnected",
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.AiAgent,
      name: "prod-eks",
      status: FleetConnectionStatus.Disconnected,
    });
  });

  test("a Runner that never connected says no version; one that did says whether it is old", async () => {
    expect(
      await rowOf(
        record(Runner, {
          name: "new",
          connectionStatus: RunnerConnectionStatus.Disconnected,
          agentVersion: "1.0.0",
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.Runner,
      version: null,
      isOutdated: false,
    });
    expect(
      await rowOf(
        record(Runner, {
          name: "old",
          connectionStatus: RunnerConnectionStatus.Connected,
          agentVersion: "18.1.0",
          lastAlive: SEEN,
        }),
      ),
    ).toMatchObject({
      version: "18.1.0",
      isOutdated: true,
      latestVersion: "18.8.0",
      status: FleetConnectionStatus.Connected,
    });
  });

  test("a connection: paused, failing with what it said, or connected", async () => {
    expect(
      await rowOf(
        record(CloudConnection, {
          name: "AWS",
          isEnabled: true,
          lastError: " AccessDenied ",
          lastSuccessfulPullAt: SEEN,
        }),
      ),
    ).toMatchObject({
      kind: FleetKind.CloudConnection,
      status: FleetConnectionStatus.Error,
      statusDetail: "AccessDenied",
      lastSeenAt: SEEN,
    });
    expect(
      await rowOf(
        record(CloudConnection, {
          name: "AWS",
          isEnabled: false,
          lastError: "AccessDenied",
        }),
      ),
    ).toMatchObject({ status: FleetConnectionStatus.Paused });
    expect(
      await rowOf(
        record(DeviceManagementConnection, { name: "Esper", isEnabled: true }),
      ),
    ).toMatchObject({
      kind: FleetKind.DeviceManagementConnection,
      status: FleetConnectionStatus.Connected,
      lastSeenAt: null,
    });
  });
});
