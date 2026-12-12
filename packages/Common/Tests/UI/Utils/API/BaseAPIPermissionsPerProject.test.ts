// Must stay the first import: the client's URLs are built from HOST on load.
import { DASHBOARD_ORIGIN } from "./DashboardHost";
import FakeAxiosServer, {
  RENEWED_SESSION,
  FakeReply,
  FakeTransport,
  Gate,
  SentRequest,
  createGate,
  settle,
} from "./FakeAxiosServer";
import BaseAPI from "../../../../UI/Utils/API/API";
import PermissionSnapshotRefresh from "../../../../UI/Utils/API/PermissionSnapshotRefresh";
import { IDENTITY_URL } from "../../../../UI/Config";
import ModelAPI from "../../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../../UI/Utils/Navigation";
import PermissionUtil, {
  getProjectPermissionsHashStorageKey,
  getProjectPermissionsStorageKey,
} from "../../../../UI/Utils/Permission";
import PermissionGate, {
  ModelAction,
} from "../../../../UI/Utils/PermissionGate";
import LocalStorage from "../../../../UI/Utils/LocalStorage";
import User from "../../../../UI/Utils/User";
import Label from "../../../../Models/DatabaseModels/Label";
import HTTPErrorResponse from "../../../../Types/API/HTTPErrorResponse";
import HTTPMethod from "../../../../Types/API/HTTPMethod";
import HTTPResponse from "../../../../Types/API/HTTPResponse";
import Route from "../../../../Types/API/Route";
import URL from "../../../../Types/API/URL";
import Dictionary from "../../../../Types/Dictionary";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ListResult from "../../../../Types/BaseDatabase/ListResult";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import { PERMISSION_SNAPSHOT_ROUTE } from "../../../../Types/PermissionSnapshot";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import axios from "axios";

jest.mock("axios", () => {
  // Keep the real helpers (axios.isAxiosError, AxiosError) and fake only the call.
  return Object.assign(jest.fn(), jest.requireActual("axios"));
});

/*
 * WHAT A REQUEST SAYS ABOUT THE PERMISSION SNAPSHOTS, WHERE AN ANSWER'S
 * WORD OF THEM IS KEPT, AND WHERE THE SNAPSHOTS COME FROM - with two
 * projects open in two tabs.
 *
 * The server names the person's snapshot in a project by its hash on an
 * answer about that project (`project-permissions-hash`), unless the
 * request's own hash says the browser already has it
 * (Server/Middleware/UserAuthorization), and their global snapshot the
 * same way. The browser then fetches the snapshot itself from GET
 * /api/permission-snapshot. The snapshots once came in headers of their
 * own, `project-permissions` and `global-permissions`, which grew with
 * every team the person is in until a proxy in front of OneUptime refused
 * the answer (#13705): a server before that still sends them, and they are
 * kept as they come.
 *
 * The browser kept a snapshot and its hash under one name for every
 * project, so every request of one tab sent the hash of whichever project's
 * answer had come back last - the other tab's - and each answer overwrote
 * the other tab's role. Each snapshot is kept for the project it names,
 * with its hash, and each request sends the hash of the project its
 * tenantid header names. Everything runs through the real client, down to
 * where axios would open a socket.
 */

const mockedAxios: FakeTransport = axios as unknown as FakeTransport;

const API_ORIGIN: string = `${DASHBOARD_ORIGIN}/api`;

const OWNED_PROJECT_ID: string = "6f000000-0000-4000-8000-000000000001";
const VIEWED_PROJECT_ID: string = "6f000000-0000-4000-8000-000000000002";
const THIRD_PROJECT_ID: string = "6f000000-0000-4000-8000-000000000003";

const OWNED_HASH: string = "owned-project-hash";
const VIEWED_HASH: string = "viewed-project-hash";
const THIRD_HASH: string = "third-project-hash";
const GLOBAL_HASH: string = "global-hash";

const SHARED_SNAPSHOT_KEY: string = "project_permissions";
const SHARED_HASH_KEY: string = "project-permissions-hash";

const LABELS_URL: string = `${API_ORIGIN}/label/get-list?limit=10&skip=0`;

const SNAPSHOT_URL: string = `${API_ORIGIN}${PERMISSION_SNAPSHOT_ROUTE}`;

const RESOURCE_URL: string = `${API_ORIGIN}/on-call-duty-policy/current-on-duty-escalation-policies`;

const REFRESH_URL: string = URL.fromString(IDENTITY_URL.toString())
  .addRoute("/refresh-token")
  .toString();

// A list answer, as the API writes one: no labels.
const EMPTY_LIST: JSONObject = { data: [], count: 0, skip: 0, limit: 10 };

let server: FakeAxiosServer;

// The person's role in a project, as the server holds it.
interface ProjectRole {
  projectId: string;
  permissions: Array<Permission>;
  hash: string;
}

const OWNER: ProjectRole = {
  projectId: OWNED_PROJECT_ID,
  permissions: [Permission.ProjectOwner],
  hash: OWNED_HASH,
};

const VIEWER: ProjectRole = {
  projectId: VIEWED_PROJECT_ID,
  permissions: [Permission.Viewer],
  hash: VIEWED_HASH,
};

const THIRD_ADMIN: ProjectRole = {
  projectId: THIRD_PROJECT_ID,
  permissions: [Permission.ProjectAdmin],
  hash: THIRD_HASH,
};

// The person's global snapshot, the same in every tab.
const GLOBAL_SNAPSHOT: UserGlobalAccessPermission = {
  _type: "UserGlobalAccessPermission",
  globalPermissions: [Permission.CurrentUser],
  projectIds: [new ObjectID(OWNED_PROJECT_ID), new ObjectID(VIEWED_PROJECT_ID)],
};

type ProjectSnapshotFunction = (role: ProjectRole) => JSONObject;

// The person's snapshot in a project, serialized as the server sends it.
const projectSnapshotOf: ProjectSnapshotFunction = (
  role: ProjectRole,
): JSONObject => {
  return JSONFunctions.serialize({
    _type: "UserTenantAccessPermission",
    projectId: new ObjectID(role.projectId),
    permissions: role.permissions.map((permission: Permission): JSONObject => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    }),
  } as JSONObject);
};

type KeptSnapshotFunction = (role: ProjectRole) => UserTenantAccessPermission;

// The snapshot as the browser keeps it: read from the answer, as API reads every answer (HTTPResponse).
const keptSnapshotOf: KeptSnapshotFunction = (
  role: ProjectRole,
): UserTenantAccessPermission => {
  return JSONFunctions.deserialize(
    projectSnapshotOf(role),
  ) as unknown as UserTenantAccessPermission;
};

type HashHeaderFunction = (role: ProjectRole) => Dictionary<string>;

// What an answer about the role's project says of it: its snapshot's hash, and nothing else.
const hashHeaderOf: HashHeaderFunction = (
  role: ProjectRole,
): Dictionary<string> => {
  return { "project-permissions-hash": role.hash };
};

const GLOBAL_HASH_HEADER: Dictionary<string> = {
  "global-permissions-hash": GLOBAL_HASH,
};

type SnapshotAnswerFunction = (data: {
  project?: ProjectRole | null | undefined;
  global?: boolean | undefined;
}) => JSONObject;

// What GET /api/permission-snapshot answers.
const snapshotAnswer: SnapshotAnswerFunction = (data: {
  project?: ProjectRole | null | undefined;
  global?: boolean | undefined;
}): JSONObject => {
  return {
    globalPermissions:
      data.global === false
        ? null
        : {
            snapshot: JSONFunctions.serialize(GLOBAL_SNAPSHOT as JSONObject),
            hash: GLOBAL_HASH,
          },
    projectPermissions: data.project
      ? { snapshot: projectSnapshotOf(data.project), hash: data.project.hash }
      : null,
  };
};

type ServeSnapshotsFunction = (roles: Array<ProjectRole>) => void;

/*
 * The server's answer to GET /api/permission-snapshot, to whoever asks: the
 * person's role in the project the request's tenantid names, beside their
 * global snapshot.
 */
const serveSnapshots: ServeSnapshotsFunction = (
  roles: Array<ProjectRole>,
): void => {
  server.respond(
    HTTPMethod.GET,
    SNAPSHOT_URL,
    (request: SentRequest): FakeReply => {
      const projectId: string | undefined = request.headers["tenantid"];

      return {
        status: 200,
        data: snapshotAnswer({
          project: projectId
            ? roles.find((role: ProjectRole): boolean => {
                return role.projectId === projectId;
              }) || null
            : null,
        }),
      };
    },
  );
};

type SnapshotRequestsFunction = () => Array<string | undefined>;

// The project each fetch of the snapshots named: undefined for the global one alone.
const snapshotRequests: SnapshotRequestsFunction = (): Array<
  string | undefined
> => {
  return server
    .requestsTo(HTTPMethod.GET, SNAPSHOT_URL)
    .map((request: SentRequest): string | undefined => {
      return request.headers["tenantid"];
    });
};

type OpenTabFunction = (projectId: string) => void;

// The person moves to the tab that shows `projectId`.
const openTab: OpenTabFunction = (projectId: string): void => {
  window.sessionStorage.clear();
  window.history.replaceState(
    null,
    "",
    `/dashboard/${projectId}/settings/labels`,
  );
};

type ListLabelsFunction = () => Promise<ListResult<Label>>;

// The Labels table's read, as the tab makes it: its tenantid is the tab's project.
const listLabels: ListLabelsFunction = async (): Promise<ListResult<Label>> => {
  return await ModelAPI.getList<Label>({
    modelType: Label,
    query: {},
    limit: 10,
    skip: 0,
    select: { name: true },
    sort: {},
  });
};

type GetAboutFunction = (
  projectId: string | null,
  headerName?: string,
) => Promise<HTTPResponse<JSONObject> | HTTPErrorResponse>;

// A request about `projectId`, named the way the caller names it.
const getAbout: GetAboutFunction = async (
  projectId: string | null,
  headerName: string = "tenantid",
): Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> => {
  return await BaseAPI.get<JSONObject>({
    url: URL.fromString(RESOURCE_URL),
    headers: projectId ? { [headerName]: projectId } : {},
  });
};

type HashesSentFunction = () => Array<string | undefined>;

// The project hash each request sent: every request but the snapshot fetches.
const projectHashesSent: HashesSentFunction = (): Array<string | undefined> => {
  return server.sent
    .filter((request: SentRequest): boolean => {
      return request.url !== SNAPSHOT_URL;
    })
    .map((request: SentRequest): string | undefined => {
      return request.headers["project-permissions-hash"];
    });
};

type CanCreateLabelFunction = () => boolean;

const canCreateLabel: CanCreateLabelFunction = (): boolean => {
  return PermissionGate.check(new Label(), ModelAction.Create).isAllowed;
};

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
  PermissionGate.clearPermissionPropsCache();
  PermissionSnapshotRefresh.reset();

  server = new FakeAxiosServer(mockedAxios);

  jest.spyOn(User, "isMasterAdmin").mockReturnValue(false);
  jest.spyOn(User, "logout").mockResolvedValue(null);
  jest.spyOn(Navigation, "navigate").mockImplementation((): void => {});
  jest
    .spyOn(Navigation, "getCurrentRoute")
    .mockReturnValue(new Route("/dashboard"));
});

afterEach(() => {
  mockedAxios.mockReset();
  jest.restoreAllMocks();
  jest.useRealTimers();
  PermissionSnapshotRefresh.reset();
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

describe("an answer that names a project snapshot by its hash (#13705)", () => {
  test("fetches the snapshot, keeps it for that project with its hash, and reaches the page that asked only once it is kept", async () => {
    openTab(OWNED_PROJECT_ID);
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
    ]);

    await listLabels();

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID]);
    expect(
      localStorage.getItem(getProjectPermissionsStorageKey(OWNED_PROJECT_ID)!),
    ).not.toBeNull();
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      OWNED_HASH,
    );
    // The global snapshot came with it: one request for both.
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
    expect(canCreateLabel()).toBe(true);
  });

  test("the page's answer waits for the snapshot it named", async () => {
    const snapshotAnswered: Gate = createGate();

    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          data: snapshotAnswer({ project: OWNER }),
          gate: snapshotAnswered.promise,
        },
      ]);

    let landed: boolean = false;

    const read: Promise<ListResult<Label>> = listLabels().then(
      (result: ListResult<Label>): ListResult<Label> => {
        landed = true;
        return result;
      },
    );

    await settle();

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID]);
    expect(landed).toBe(false);

    snapshotAnswered.open();
    await read;

    // By the time the page reads its gates, the snapshot is there.
    expect(canCreateLabel()).toBe(true);
  });

  test("an answer waits for its snapshot no longer than LONGEST_WAIT_IN_MS, and the snapshot is kept when it lands", async () => {
    jest.useFakeTimers();

    const snapshotAnswered: Gate = createGate();

    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          data: snapshotAnswer({ project: OWNER }),
          gate: snapshotAnswered.promise,
        },
      ]);

    let landed: boolean = false;

    const read: Promise<ListResult<Label>> = listLabels().then(
      (result: ListResult<Label>): ListResult<Label> => {
        landed = true;
        return result;
      },
    );

    await jest.advanceTimersByTimeAsync(
      PermissionSnapshotRefresh.LONGEST_WAIT_IN_MS - 1,
    );
    expect(landed).toBe(false);

    await jest.advanceTimersByTimeAsync(1);
    expect(landed).toBe(true);
    expect((await read).count).toBe(0);
    expect(canCreateLabel()).toBe(false);

    snapshotAnswered.open();
    await jest.advanceTimersByTimeAsync(0);
    await PermissionSnapshotRefresh.settled();

    expect(canCreateLabel()).toBe(true);
  });

  test("the answers of a page's first reads, all naming the same snapshot, fetch it once and all wait for that one fetch", async () => {
    openTab(OWNED_PROJECT_ID);
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
    ]);

    await Promise.all([listLabels(), listLabels(), listLabels()]);

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID]);
    expect(canCreateLabel()).toBe(true);
  });

  test("its own fetch goes out with the project's tenantid and no hashes, and does not wait for itself, though its answer names the snapshots too", async () => {
    jest.useFakeTimers();

    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        {
          status: 200,
          data: EMPTY_LIST,
          headers: { ...hashHeaderOf(OWNER), ...GLOBAL_HASH_HEADER },
        },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          data: snapshotAnswer({ project: OWNER }),
          // The server names them on every answer whose request sent no hash.
          headers: { ...hashHeaderOf(OWNER), ...GLOBAL_HASH_HEADER },
        },
      ]);

    let landed: boolean = false;

    void listLabels().then((): void => {
      landed = true;
    });

    // No timer runs: nothing waits out LONGEST_WAIT_IN_MS.
    await jest.advanceTimersByTimeAsync(0);

    expect(landed).toBe(true);

    const fetches: Array<SentRequest> = server.requestsTo(
      HTTPMethod.GET,
      SNAPSHOT_URL,
    );

    expect(fetches).toHaveLength(1);
    expect(fetches[0]!.headers["tenantid"]).toBe(OWNED_PROJECT_ID);
    expect(fetches[0]!.headers["project-permissions-hash"]).toBeUndefined();
    expect(fetches[0]!.headers["global-permissions-hash"]).toBeUndefined();
  });

  test("a hash the browser already keeps fetches nothing", async () => {
    PermissionUtil.setProjectPermissions(keptSnapshotOf(OWNER), {
      hash: OWNED_HASH,
    });

    openTab(OWNED_PROJECT_ID);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
    ]);

    await listLabels();

    expect(snapshotRequests()).toEqual([]);
  });

  test("a hash that changed fetches the snapshot again: the role the server holds now is the one kept", async () => {
    PermissionUtil.setProjectPermissions(keptSnapshotOf(VIEWER), {
      hash: VIEWED_HASH,
    });

    const promoted: ProjectRole = {
      ...VIEWER,
      permissions: [Permission.ProjectOwner],
      hash: "viewed-project-hash-after-promotion",
    };

    openTab(VIEWED_PROJECT_ID);
    expect(canCreateLabel()).toBe(false);

    serveSnapshots([promoted]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(promoted) },
    ]);

    await listLabels();

    expect(snapshotRequests()).toEqual([VIEWED_PROJECT_ID]);
    expect(PermissionUtil.getProjectPermissionsHash(VIEWED_PROJECT_ID)).toBe(
      promoted.hash,
    );
    expect(canCreateLabel()).toBe(true);
  });

  test("two tabs' answers keep both projects' roles: the Owner's tab offers Create Label, the Viewer's locks it", async () => {
    serveSnapshots([OWNER, VIEWER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(VIEWER) },
      { status: 200, data: EMPTY_LIST },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();

    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    openTab(OWNED_PROJECT_ID);
    expect(canCreateLabel()).toBe(true);

    openTab(VIEWED_PROJECT_ID);
    expect(canCreateLabel()).toBe(false);

    // The Owner's tab reads again: the Viewer's tab is still locked.
    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    expect(canCreateLabel()).toBe(false);

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID, VIEWED_PROJECT_ID]);
  });

  test("a snapshot that lands for the other tab while this tab's read is in flight changes nothing here", async () => {
    const ownedAnswer: Gate = createGate();

    serveSnapshots([OWNER, VIEWER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      {
        status: 200,
        data: EMPTY_LIST,
        gate: ownedAnswer.promise,
      },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(VIEWER) },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();

    // The Owner's tab refreshes; its answer is slow.
    const refresh: Promise<ListResult<Label>> = listLabels();
    await settle();

    // Meanwhile the Viewer's tab reads.
    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    // The Owner's tab draws while its own answer is still on its way.
    openTab(OWNED_PROJECT_ID);
    expect(canCreateLabel()).toBe(true);

    ownedAnswer.open();
    await refresh;

    openTab(VIEWED_PROJECT_ID);
    expect(canCreateLabel()).toBe(false);
  });

  test("an answer about another project - a page that reads several - fetches and keeps that project's snapshot, not this tab's", async () => {
    serveSnapshots([OWNER, VIEWER, THIRD_ADMIN]);
    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: {}, headers: hashHeaderOf(VIEWER) },
      { status: 200, data: {}, headers: hashHeaderOf(OWNER) },
      { status: 200, data: {}, headers: hashHeaderOf(THIRD_ADMIN) },
    ]);

    openTab(VIEWED_PROJECT_ID);
    await getAbout(VIEWED_PROJECT_ID);
    // My On-Call Policies: every project of the person, in turn.
    await getAbout(OWNED_PROJECT_ID);
    await getAbout(THIRD_PROJECT_ID);

    expect(snapshotRequests()).toEqual([
      VIEWED_PROJECT_ID,
      OWNED_PROJECT_ID,
      THIRD_PROJECT_ID,
    ]);
    expect(canCreateLabel()).toBe(false);
    expect(PermissionUtil.getProjectPermissionsHash(THIRD_PROJECT_ID)).toBe(
      THIRD_HASH,
    );
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      OWNED_HASH,
    );
  });

  test("is never kept under the name every project shared", async () => {
    serveSnapshots([OWNER, VIEWER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(VIEWER) },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    expect(localStorage.getItem(SHARED_SNAPSHOT_KEY)).toBeNull();
    expect(localStorage.getItem(SHARED_HASH_KEY)).toBeNull();
  });

  test("an answer about no project fetches nothing for a project hash it names", async () => {
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: {}, headers: hashHeaderOf(OWNER) },
    ]);

    await getAbout(null);

    expect(snapshotRequests()).toEqual([]);
    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
  });
});

describe("what the snapshot fetch answers", () => {
  test("that the person holds nothing in the project: the copy this browser kept for it is forgotten", async () => {
    PermissionUtil.setProjectPermissions(keptSnapshotOf(OWNER), {
      hash: OWNED_HASH,
    });

    openTab(OWNED_PROJECT_ID);
    expect(canCreateLabel()).toBe(true);

    server
      .on(HTTPMethod.POST, LABELS_URL, [
        {
          status: 200,
          data: EMPTY_LIST,
          headers: { "project-permissions-hash": "a-hash-after-removal" },
        },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        { status: 200, data: snapshotAnswer({ project: null }) },
      ]);

    await listLabels();

    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      null,
    );
    expect(canCreateLabel()).toBe(false);
  });

  test("a snapshot of another project than the one asked about is not kept", async () => {
    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        { status: 200, data: snapshotAnswer({ project: VIEWER }) },
      ]);

    await listLabels();

    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getProjectPermissions(VIEWED_PROJECT_ID)).toBeNull();
  });

  test("an answer that is no answer of the route - a proxy's page - keeps nothing, and the request it came on still succeeds", async () => {
    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          rawData: "<html><body>Sign in to the Wi-Fi</body></html>",
        },
      ]);

    const result: ListResult<Label> = await listLabels();

    expect(result.count).toBe(0);
    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
  });

  test("a snapshot without its hash is not kept", async () => {
    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          data: {
            globalPermissions: {
              snapshot: JSONFunctions.serialize(GLOBAL_SNAPSHOT as JSONObject),
            },
            projectPermissions: {
              snapshot: projectSnapshotOf(OWNER),
              hash: "",
            },
          },
        },
      ]);

    await listLabels();

    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
  });

  test("a fetch that fails is not tried again with every answer, but once the pause is over", async () => {
    let nowInMs: number = 1_000_000;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowInMs;
    });

    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        { status: 500, data: { message: "Something went wrong." } },
        { status: 200, data: snapshotAnswer({ project: OWNER }) },
      ]);

    const first: ListResult<Label> = await listLabels();

    expect(first.count).toBe(0);
    expect(snapshotRequests()).toHaveLength(1);
    expect(canCreateLabel()).toBe(false);

    nowInMs += PermissionSnapshotRefresh.FAILED_FETCH_PAUSE_IN_MS - 1;
    await listLabels();

    expect(snapshotRequests()).toHaveLength(1);

    nowInMs += 1;
    await listLabels();

    expect(snapshotRequests()).toHaveLength(2);
    expect(canCreateLabel()).toBe(true);
  });

  test("a fetch that gets no answer at all fails the request it came on no more than one that is refused", async () => {
    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [{ networkErrorCode: "ECONNRESET" }]);

    const result: ListResult<Label> = await listLabels();

    expect(result.count).toBe(0);
    expect(PermissionUtil.getProjectPermissions(OWNED_PROJECT_ID)).toBeNull();
  });

  test("a storage that refuses to keep it does not fail the request it came on", async () => {
    openTab(OWNED_PROJECT_ID);
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      {
        status: 200,
        data: EMPTY_LIST,
        headers: { ...hashHeaderOf(OWNER), ...GLOBAL_HASH_HEADER },
      },
    ]);

    jest.spyOn(LocalStorage, "setItem").mockImplementation((): void => {
      throw new Error("QuotaExceededError");
    });

    const result: ListResult<Label> = await listLabels();

    expect(result.count).toBe(0);
  });
});

/*
 * The person's global snapshot is kept by the same rule as a project's: its
 * hash only beside it. A hash kept without it would tell the server the
 * browser has a snapshot it does not have, so the server would never name
 * it again.
 */
describe("an answer's word of the global snapshot", () => {
  type GlobalHashesSentFunction = () => Array<string | undefined>;

  const globalHashesSent: GlobalHashesSentFunction = (): Array<
    string | undefined
  > => {
    return server.sent
      .filter((request: SentRequest): boolean => {
        return request.url !== SNAPSHOT_URL;
      })
      .map((request: SentRequest): string | undefined => {
        return request.headers["global-permissions-hash"];
      });
  };

  test("a global hash alone fetches the global snapshot alone, which is kept with its hash, and the next request sends it", async () => {
    serveSnapshots([]);
    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: {}, headers: GLOBAL_HASH_HEADER },
      { status: 200, data: {} },
    ]);

    await getAbout(null);
    await getAbout(null);

    // Asked with no project.
    expect(snapshotRequests()).toEqual([undefined]);
    expect(PermissionUtil.getGlobalPermissions()?.globalPermissions).toEqual([
      Permission.CurrentUser,
    ]);
    expect(globalHashesSent()).toEqual([undefined, GLOBAL_HASH]);
  });

  test("while a project's fetch is under way, a word of the global snapshot alone waits for it rather than asking again", async () => {
    const snapshotAnswered: Gate = createGate();

    openTab(OWNED_PROJECT_ID);
    server
      .on(HTTPMethod.POST, LABELS_URL, [
        { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      ])
      .on(HTTPMethod.GET, RESOURCE_URL, [
        { status: 200, data: {}, headers: GLOBAL_HASH_HEADER },
      ])
      .on(HTTPMethod.GET, SNAPSHOT_URL, [
        {
          status: 200,
          data: snapshotAnswer({ project: OWNER }),
          gate: snapshotAnswered.promise,
        },
      ]);

    const labels: Promise<ListResult<Label>> = listLabels();
    await settle();

    const about: Promise<HTTPResponse<JSONObject> | HTTPErrorResponse> =
      getAbout(null);
    await settle();

    snapshotAnswered.open();
    await Promise.all([labels, about]);

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID]);
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
  });

  test("a global snapshot the storage refuses leaves no hash, and no older snapshot, so the next request asks for it again", async () => {
    PermissionUtil.setGlobalPermissions(
      {
        _type: "UserGlobalAccessPermission",
        globalPermissions: [Permission.CurrentUser, Permission.User],
        projectIds: [],
      },
      { hash: "an-older-global-hash" },
    );

    openTab(OWNED_PROJECT_ID);
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      {
        status: 200,
        data: EMPTY_LIST,
        headers: { ...GLOBAL_HASH_HEADER, ...hashHeaderOf(OWNER) },
      },
      { status: 200, data: EMPTY_LIST },
    ]);

    const realSetItem: typeof LocalStorage.setItem = LocalStorage.setItem;

    jest
      .spyOn(LocalStorage, "setItem")
      .mockImplementation((key: string, value: unknown): void => {
        // Too big to keep, however much room is made.
        if (key === "global_permissions") {
          throw new Error("QuotaExceededError");
        }

        realSetItem(key, value as never);
      });

    const result: ListResult<Label> = await listLabels();
    await listLabels();

    expect(result.count).toBe(0);
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
    // The first read sent the older hash; the second sends none, so the server names the snapshot again.
    expect(globalHashesSent()).toEqual(["an-older-global-hash", undefined]);
    // The project's snapshot of the same fetch is kept all the same.
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      OWNED_HASH,
    );
  });
});

/*
 * A server before #13705 sends the snapshots themselves, in headers of
 * their own: while an upgrade is under way, a tab of the new version can be
 * answered by one. What it sends is kept as it comes, and nothing is
 * fetched for it.
 */
describe("an answer of a server before #13705, which sends the snapshots themselves", () => {
  type SnapshotHeaderFunction = (role: ProjectRole) => Dictionary<string>;

  // The `project-permissions` header and its hash, as such a server writes them.
  const snapshotHeadersOf: SnapshotHeaderFunction = (
    role: ProjectRole,
  ): Dictionary<string> => {
    return {
      "project-permissions": JSON.stringify(projectSnapshotOf(role)),
      "project-permissions-hash": role.hash,
    };
  };

  const GLOBAL_SNAPSHOT_HEADERS: Dictionary<string> = {
    "global-permissions": JSON.stringify(
      JSONFunctions.serialize(GLOBAL_SNAPSHOT as JSONObject),
    ),
    "global-permissions-hash": GLOBAL_HASH,
  };

  test("keeps a project's snapshot for the project it names, with the hash sent beside it, and the global one with its own; nothing is fetched", async () => {
    openTab(OWNED_PROJECT_ID);
    server.on(HTTPMethod.POST, LABELS_URL, [
      {
        status: 200,
        data: EMPTY_LIST,
        headers: { ...snapshotHeadersOf(OWNER), ...GLOBAL_SNAPSHOT_HEADERS },
      },
    ]);

    await listLabels();

    expect(snapshotRequests()).toEqual([]);
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      OWNED_HASH,
    );
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
    expect(canCreateLabel()).toBe(true);
  });

  test("two tabs' answers keep both projects' roles", async () => {
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: snapshotHeadersOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: snapshotHeadersOf(VIEWER) },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    expect(canCreateLabel()).toBe(false);
    openTab(OWNED_PROJECT_ID);
    expect(canCreateLabel()).toBe(true);
    expect(snapshotRequests()).toEqual([]);
  });

  test("a snapshot header that cannot be read is left out, and the request still succeeds", async () => {
    openTab(OWNED_PROJECT_ID);
    server.on(HTTPMethod.POST, LABELS_URL, [
      {
        status: 200,
        data: EMPTY_LIST,
        headers: {
          "project-permissions": "{not json",
          "project-permissions-hash": OWNED_HASH,
          "global-permissions": "[1, 2]",
        },
      },
    ]);

    const result: ListResult<Label> = await listLabels();

    expect(result.count).toBe(0);
    expect(PermissionUtil.getProjectPermissions()).toBeNull();
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
    expect(snapshotRequests()).toEqual([]);
  });
});

describe("the hash a request sends", () => {
  test("is the hash of the project its tenantid names, in each tab", async () => {
    serveSnapshots([OWNER, VIEWER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(VIEWER) },
      { status: 200, data: EMPTY_LIST },
      { status: 200, data: EMPTY_LIST },
      { status: 200, data: EMPTY_LIST },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    // From here every request already has its project's snapshot.
    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    await listLabels();
    openTab(OWNED_PROJECT_ID);
    await listLabels();

    expect(
      server
        .requestsTo(HTTPMethod.POST, LABELS_URL)
        .map((request: SentRequest): string => {
          return request.headers["tenantid"] || "";
        }),
    ).toEqual([
      OWNED_PROJECT_ID,
      VIEWED_PROJECT_ID,
      OWNED_PROJECT_ID,
      VIEWED_PROJECT_ID,
      OWNED_PROJECT_ID,
    ]);
    expect(projectHashesSent()).toEqual([
      undefined,
      undefined,
      OWNED_HASH,
      VIEWED_HASH,
      OWNED_HASH,
    ]);
    // Each snapshot was fetched once.
    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID, VIEWED_PROJECT_ID]);
  });

  test("is that project's hash when a request names another project than the tab's", async () => {
    PermissionUtil.setProjectPermissions(
      {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(THIRD_PROJECT_ID),
        permissions: [],
      } as UserTenantAccessPermission,
      { hash: THIRD_HASH },
    );
    PermissionUtil.setProjectPermissions(
      {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(VIEWED_PROJECT_ID),
        permissions: [],
      } as UserTenantAccessPermission,
      { hash: VIEWED_HASH },
    );

    openTab(VIEWED_PROJECT_ID);
    server.on(HTTPMethod.GET, RESOURCE_URL, [{ status: 200, data: {} }]);

    await getAbout(THIRD_PROJECT_ID);

    expect(projectHashesSent()).toEqual([THIRD_HASH]);
  });

  test("reads the tenantid header whatever its case", async () => {
    PermissionUtil.setProjectPermissions(
      {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(OWNED_PROJECT_ID),
        permissions: [],
      } as UserTenantAccessPermission,
      { hash: OWNED_HASH },
    );

    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: {} },
      { status: 200, data: {} },
    ]);

    await getAbout(OWNED_PROJECT_ID, "TenantId");
    await getAbout(` ${OWNED_PROJECT_ID.toUpperCase()} `);

    expect(projectHashesSent()).toEqual([OWNED_HASH, OWNED_HASH]);
  });

  test("an answer to a request that names its project in another case still fetches that project's snapshot", async () => {
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: {}, headers: hashHeaderOf(OWNER) },
    ]);

    await getAbout(` ${OWNED_PROJECT_ID.toUpperCase()} `, "TenantId");

    expect(snapshotRequests()).toEqual([OWNED_PROJECT_ID]);
    expect(PermissionUtil.getProjectPermissionsHash(OWNED_PROJECT_ID)).toBe(
      OWNED_HASH,
    );
  });

  test("is no project hash for a request about no project, while the person's global hash still goes", async () => {
    PermissionUtil.setProjectPermissions(
      {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(OWNED_PROJECT_ID),
        permissions: [],
      } as UserTenantAccessPermission,
      { hash: OWNED_HASH },
    );
    PermissionUtil.setGlobalPermissions(GLOBAL_SNAPSHOT, { hash: GLOBAL_HASH });

    openTab(OWNED_PROJECT_ID);
    server.on(HTTPMethod.GET, RESOURCE_URL, [{ status: 200, data: {} }]);

    await getAbout(null);

    expect(projectHashesSent()).toEqual([undefined]);
    expect(server.sent[0]!.headers["global-permissions-hash"]).toBe(
      GLOBAL_HASH,
    );
  });

  test("is no hash for a project whose snapshot is not kept, so the server names it", async () => {
    localStorage.setItem(
      getProjectPermissionsHashStorageKey(OWNED_PROJECT_ID)!,
      OWNED_HASH,
    );

    server.on(HTTPMethod.GET, RESOURCE_URL, [{ status: 200, data: {} }]);

    await getAbout(OWNED_PROJECT_ID);

    expect(projectHashesSent()).toEqual([undefined]);
  });

  test("is never the hash every project shared", async () => {
    localStorage.setItem(SHARED_HASH_KEY, "old-shared-hash");
    localStorage.setItem(
      SHARED_SNAPSHOT_KEY,
      JSON.stringify({ projectId: OWNED_PROJECT_ID, permissions: [] }),
    );

    openTab(OWNED_PROJECT_ID);
    serveSnapshots([OWNER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(OWNER) },
    ]);

    await listLabels();

    expect(projectHashesSent()).toEqual([undefined]);
    // Left where it was, for a tab still running the version before.
    expect(localStorage.getItem(SHARED_HASH_KEY)).toBe("old-shared-hash");
  });

  test("the global hash one tab's fetch left goes with the other tab's requests, on purpose", async () => {
    serveSnapshots([OWNER, VIEWER]);
    server.on(HTTPMethod.POST, LABELS_URL, [
      {
        status: 200,
        data: EMPTY_LIST,
        headers: { ...hashHeaderOf(OWNER), ...GLOBAL_HASH_HEADER },
      },
      { status: 200, data: EMPTY_LIST, headers: hashHeaderOf(VIEWER) },
    ]);

    openTab(OWNED_PROJECT_ID);
    await listLabels();
    openTab(VIEWED_PROJECT_ID);
    await listLabels();

    expect(
      server.requestsTo(HTTPMethod.POST, LABELS_URL)[1]!.headers[
        "global-permissions-hash"
      ],
    ).toBe(GLOBAL_HASH);
    expect(PermissionUtil.getGlobalPermissions()?.globalPermissions).toEqual([
      Permission.CurrentUser,
    ]);
  });

  test("a request goes out without its hashes when they cannot be read, rather than not at all", async () => {
    jest
      .spyOn(PermissionUtil, "getGlobalPermissionsHash")
      .mockImplementation((): string | null => {
        throw new Error("SecurityError");
      });

    server.on(HTTPMethod.GET, RESOURCE_URL, [{ status: 200, data: {} }]);

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await getAbout(OWNED_PROJECT_ID);

    expect(response.statusCode).toBe(200);
    expect(server.sent[0]!.headers["global-permissions-hash"]).toBeUndefined();
    expect(server.sent[0]!.headers["project-permissions-hash"]).toBeUndefined();
    expect(server.sent[0]!.headers["tenantid"]).toBe(OWNED_PROJECT_ID);
  });

  test("an answer whose snapshot cannot be kept still reaches its caller", async () => {
    jest
      .spyOn(PermissionUtil, "setProjectPermissions")
      .mockImplementation((): void => {
        throw new Error("QuotaExceededError");
      });

    serveSnapshots([OWNER]);
    server.on(HTTPMethod.GET, RESOURCE_URL, [
      { status: 200, data: { answered: true }, headers: hashHeaderOf(OWNER) },
    ]);

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await getAbout(OWNED_PROJECT_ID);

    expect(response.statusCode).toBe(200);
    expect(response.data).toEqual({ answered: true });
  });

  test("a replay after a lapsed session sends the same project's hash", async () => {
    PermissionUtil.setProjectPermissions(
      {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(VIEWED_PROJECT_ID),
        permissions: [],
      } as UserTenantAccessPermission,
      { hash: VIEWED_HASH },
    );

    serveSnapshots([VIEWER]);
    server
      .on(HTTPMethod.GET, RESOURCE_URL, [
        { status: 401, data: { message: "Authentication required." } },
        { status: 200, data: {}, headers: hashHeaderOf(VIEWER) },
      ])
      .on(HTTPMethod.POST, REFRESH_URL, [RENEWED_SESSION]);

    const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
      await getAbout(VIEWED_PROJECT_ID);

    expect(response.statusCode).toBe(200);

    const toResource: Array<SentRequest> = server.requestsTo(
      HTTPMethod.GET,
      RESOURCE_URL,
    );

    // The refused request and its replay, each with the project's own hash.
    expect(toResource).toHaveLength(2);

    for (const request of toResource) {
      expect(request.headers["project-permissions-hash"]).toBe(VIEWED_HASH);
    }

    // The refresh carries no project hash: it is about no project.
    expect(
      server.requestsTo(HTTPMethod.POST, REFRESH_URL)[0]!.headers[
        "project-permissions-hash"
      ],
    ).toBeUndefined();

    // The replay's answer named the hash the browser keeps: nothing was fetched.
    expect(snapshotRequests()).toEqual([]);
  });
});
