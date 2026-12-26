import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  FleetLoadResult,
  loadProjectFleet,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetDataLoader";
import {
  FleetCategory,
  FleetConnectionStatus,
  FleetItem,
  getFleetSummaryCounts,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Fleet/FleetTypes";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Host from "../../../Models/DatabaseModels/Host";
import Probe, {
  ProbeConnectionStatus,
} from "../../../Models/DatabaseModels/Probe";
import SecurityEventConnection from "../../../Models/DatabaseModels/SecurityEventConnection";
import HTTPErrorResponse from "../../../Types/API/HTTPErrorResponse";
import ListResult from "../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import { getProjectPermissionsStorageKey } from "../../../UI/Utils/Permission";

/*
 * WHAT INVENTORY > FLEET ASKS FOR (#20492).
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
const NUMBER_OF_SOURCES: number = 22;

type ModelType = { new (): BaseModel };

interface ListRequest {
  modelType: ModelType;
  query: Record<string, unknown>;
  select: Record<string, unknown>;
  sort: Record<string, unknown>;
}

let reader: Permission | null = null;
let requests: Array<ListRequest> = [];
let rows: Map<ModelType, Array<BaseModel>> = new Map();
let failing: ModelType | null = null;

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

async function load(): Promise<FleetLoadResult> {
  requests = [];

  return await loadProjectFleet({
    projectId: new ObjectID(PROJECT_ID),
    offProducts: [],
    serverVersion: "18.8.0",
  });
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

  if (!model.readRecordPermissions.includes(held)) {
    return [`${held} may not read ${name}`];
  }

  const refusals: Array<string> = [];

  for (const [column, value] of [
    ...Object.entries(request.query),
    ...Object.entries(request.select),
    ...Object.entries(request.sort),
  ]) {
    if (!model.getColumnAccessControlFor(column)?.read?.includes(held)) {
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

    if (request.modelType === failing) {
      throw new HTTPErrorResponse(500, { message: "Server Error" }, {});
    }

    const refusals: Array<string> = reader ? refusalsOf(request, reader) : [];

    if (refusals.length > 0) {
      throw new HTTPErrorResponse(422, { message: refusals.join(", ") }, {});
    }

    const data: Array<BaseModel> = rows.get(request.modelType) || [];

    return { data: data, count: data.length, skip: 0, limit: data.length };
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
          item.category,
          item.status,
          item.version,
          item.isOutdated,
        ];
      }),
    ).toEqual([
      [
        "Lab probe",
        FleetCategory.Probe,
        FleetConnectionStatus.Disconnected,
        "18.7.0",
        true,
      ],
      [
        "Office probe",
        FleetCategory.Probe,
        FleetConnectionStatus.Connected,
        "18.8.0",
        false,
      ],
    ]);
    expect(getFleetSummaryCounts(fleet.items).total).toBe(2);
    expect(fleet.hadPartialFailure).toBe(false);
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
    expect(fleet.hadPartialFailure).toBe(false);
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
    expect(fleet.hadPartialFailure).toBe(false);
  });

  test("say so when one could not be loaded, and list the others", async () => {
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
    expect(fleet.hadPartialFailure).toBe(true);
  });

  test("are all asked for while the reader's permissions are not known yet", async () => {
    await load();

    expect(modelsAskedFor()).toHaveLength(NUMBER_OF_SOURCES);
  });
});
