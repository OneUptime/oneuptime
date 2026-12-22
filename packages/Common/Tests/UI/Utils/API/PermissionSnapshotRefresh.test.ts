import PermissionSnapshotRefresh, {
  PermissionSnapshotFetcher,
} from "../../../../UI/Utils/API/PermissionSnapshotRefresh";
import PermissionUtil from "../../../../UI/Utils/Permission";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * PermissionSnapshotRefresh (#13705): one fetch of GET
 * /api/permission-snapshot at a time for what is asked, a pause after one
 * that failed, and what of its answer is kept. BaseAPIPermissionsPerProject
 * runs it through the Dashboard's own API code; this holds it to each rule
 * alone.
 */

const PROJECT_ID: string = "6f000000-0000-4000-8000-000000000001";
const OTHER_PROJECT_ID: string = "6f000000-0000-4000-8000-000000000002";

const GLOBAL_HASH: string = "global-hash";
const PROJECT_HASH: string = "project-hash";

interface Deferred {
  promise: Promise<JSONObject | null>;
  resolve: (answer: JSONObject | null) => void;
  reject: (error: Error) => void;
}

const deferred: () => Deferred = (): Deferred => {
  let resolve: (answer: JSONObject | null) => void = (): void => {};
  let reject: (error: Error) => void = (): void => {};

  const promise: Promise<JSONObject | null> = new Promise<JSONObject | null>(
    (
      done: (answer: JSONObject | null) => void,
      fail: (error: Error) => void,
    ) => {
      resolve = done;
      reject = fail;
    },
  );

  return { promise, resolve, reject };
};

// An answer of the route, read as API reads every answer (HTTPResponse).
const answerOf: (data: {
  projectId?: string | null | undefined;
  projectHash?: string | undefined;
  permissions?: Array<Permission> | undefined;
}) => JSONObject = (data: {
  projectId?: string | null | undefined;
  projectHash?: string | undefined;
  permissions?: Array<Permission> | undefined;
}): JSONObject => {
  const globalSnapshot: UserGlobalAccessPermission = {
    _type: "UserGlobalAccessPermission",
    globalPermissions: [Permission.CurrentUser],
    projectIds: [new ObjectID(PROJECT_ID)],
  };

  const projectSnapshot: UserTenantAccessPermission | null = data.projectId
    ? {
        _type: "UserTenantAccessPermission",
        projectId: new ObjectID(data.projectId),
        permissions: (data.permissions || [Permission.ProjectOwner]).map(
          (permission: Permission) => {
            return {
              _type: "UserPermission",
              permission: permission,
              labelIds: [],
              isBlockPermission: false,
            };
          },
        ),
      }
    : null;

  return JSONFunctions.deserialize(
    JSONFunctions.serialize({
      globalPermissions: {
        snapshot: globalSnapshot as unknown as JSONObject,
        hash: GLOBAL_HASH,
      },
      projectPermissions: projectSnapshot
        ? {
            snapshot: projectSnapshot as unknown as JSONObject,
            hash: data.projectHash || PROJECT_HASH,
          }
        : null,
    }),
  );
};

type FetcherMock = Mock<PermissionSnapshotFetcher>;

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  PermissionSnapshotRefresh.reset();
});

afterEach(() => {
  jest.restoreAllMocks();
  jest.useRealTimers();
  PermissionSnapshotRefresh.reset();
  localStorage.clear();
});

describe("PermissionSnapshotRefresh.refresh", () => {
  test("fetches a project's snapshots once however many answers ask while it is under way", async () => {
    const answer: Deferred = deferred();
    const fetchSnapshots: FetcherMock = jest.fn(() => {
      return answer.promise;
    });

    const first: Promise<void> | null = PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });
    const second: Promise<void> | null = PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID.toUpperCase(),
      fetchSnapshots,
    });

    expect(first).not.toBeNull();
    expect(second).toBe(first);
    expect(fetchSnapshots).toHaveBeenCalledTimes(1);
    expect(fetchSnapshots).toHaveBeenCalledWith(PROJECT_ID);

    answer.resolve(answerOf({ projectId: PROJECT_ID }));
    await first;

    expect(PermissionUtil.getProjectPermissionsHash(PROJECT_ID)).toBe(
      PROJECT_HASH,
    );
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
  });

  test("a fetch of one project's snapshots is not one of another's: each project is fetched", () => {
    const fetchSnapshots: FetcherMock = jest.fn(() => {
      return deferred().promise;
    });

    const first: Promise<void> | null = PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });
    const second: Promise<void> | null = PermissionSnapshotRefresh.refresh({
      projectId: OTHER_PROJECT_ID,
      fetchSnapshots,
    });

    expect(second).not.toBe(first);
    expect(fetchSnapshots.mock.calls).toEqual([
      [PROJECT_ID],
      [OTHER_PROJECT_ID],
    ]);
  });

  test("the global snapshot alone waits for any fetch under way, which brings it; a project's does not wait for the global one alone", () => {
    const fetchSnapshots: FetcherMock = jest.fn(() => {
      return deferred().promise;
    });

    const projectFetch: Promise<void> | null =
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      });

    expect(
      PermissionSnapshotRefresh.refresh({ projectId: null, fetchSnapshots }),
    ).toBe(projectFetch);
    expect(fetchSnapshots).toHaveBeenCalledTimes(1);

    PermissionSnapshotRefresh.reset();

    const globalFetch: Promise<void> | null = PermissionSnapshotRefresh.refresh(
      {
        projectId: null,
        fetchSnapshots,
      },
    );

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).not.toBe(globalFetch);
    expect(fetchSnapshots.mock.calls).toEqual([
      [PROJECT_ID],
      [null],
      [PROJECT_ID],
    ]);
  });

  test("a project's id that names no project asks for nothing", () => {
    const fetchSnapshots: FetcherMock = jest.fn(() => {
      return deferred().promise;
    });

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: "not-a-project",
        fetchSnapshots,
      }),
    ).toBeNull();
    expect(fetchSnapshots).not.toHaveBeenCalled();
  });

  test("after a fetch that failed, the same is not asked again until the pause is over; others still are", async () => {
    let nowInMs: number = 5_000_000;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowInMs;
    });

    const fetchSnapshots: FetcherMock = jest.fn(async () => {
      return null;
    });

    await PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });

    nowInMs += PermissionSnapshotRefresh.FAILED_FETCH_PAUSE_IN_MS - 1;

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).toBeNull();

    // Another project, and the global snapshot alone, are not held back by it.
    await PermissionSnapshotRefresh.refresh({
      projectId: OTHER_PROJECT_ID,
      fetchSnapshots,
    });
    await PermissionSnapshotRefresh.refresh({
      projectId: null,
      fetchSnapshots,
    });

    nowInMs += 1;

    await PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });

    expect(fetchSnapshots.mock.calls).toEqual([
      [PROJECT_ID],
      [OTHER_PROJECT_ID],
      [null],
      [PROJECT_ID],
    ]);
  });

  test("a fetch that throws counts as one that failed, and what waits for it resolves", async () => {
    let nowInMs: number = 5_000_000;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowInMs;
    });

    const fetchSnapshots: FetcherMock = jest.fn(async () => {
      throw new Error("Network Error");
    });

    await expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).resolves.toBeUndefined();

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).toBeNull();

    nowInMs += PermissionSnapshotRefresh.FAILED_FETCH_PAUSE_IN_MS;

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).not.toBeNull();
  });

  test("an answer that is no answer of the route counts as a fetch that failed", async () => {
    const fetchSnapshots: FetcherMock = jest.fn(async () => {
      return { message: "Welcome to the proxy" } as JSONObject;
    });

    await PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });

    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).toBeNull();
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
  });

  test("a fetch that succeeds after one that failed lifts the pause at once", async () => {
    let nowInMs: number = 5_000_000;
    jest.spyOn(Date, "now").mockImplementation((): number => {
      return nowInMs;
    });

    const fetchSnapshots: FetcherMock = jest
      .fn<PermissionSnapshotFetcher>()
      .mockResolvedValueOnce(null)
      .mockResolvedValue(answerOf({ projectId: PROJECT_ID }));

    await PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });

    nowInMs += PermissionSnapshotRefresh.FAILED_FETCH_PAUSE_IN_MS;

    await PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots,
    });

    nowInMs += 1;

    // The snapshot changes again a moment later: it is asked for at once.
    expect(
      PermissionSnapshotRefresh.refresh({
        projectId: PROJECT_ID,
        fetchSnapshots,
      }),
    ).not.toBeNull();
    expect(fetchSnapshots).toHaveBeenCalledTimes(3);
  });

  test("settled() resolves once every fetch under way has landed", async () => {
    const first: Deferred = deferred();
    const second: Deferred = deferred();

    PermissionSnapshotRefresh.refresh({
      projectId: PROJECT_ID,
      fetchSnapshots: () => {
        return first.promise;
      },
    });
    PermissionSnapshotRefresh.refresh({
      projectId: OTHER_PROJECT_ID,
      fetchSnapshots: () => {
        return second.promise;
      },
    });

    let isSettled: boolean = false;

    const settling: Promise<void> = PermissionSnapshotRefresh.settled().then(
      () => {
        isSettled = true;
      },
    );

    first.resolve(answerOf({ projectId: PROJECT_ID }));
    await Promise.resolve();
    await Promise.resolve();

    expect(isSettled).toBe(false);

    second.resolve(answerOf({ projectId: OTHER_PROJECT_ID }));
    await settling;

    expect(isSettled).toBe(true);
    expect(
      PermissionUtil.getProjectPermissions(OTHER_PROJECT_ID),
    ).not.toBeNull();
  });
});

describe("PermissionSnapshotRefresh.keepAnswer", () => {
  test("keeps the global snapshot and the project's, each with its hash", () => {
    expect(
      PermissionSnapshotRefresh.keepAnswer(
        answerOf({ projectId: PROJECT_ID }),
        PROJECT_ID,
      ),
    ).toBe(true);

    expect(
      PermissionUtil.getProjectPermissions(PROJECT_ID)?.permissions.map(
        (row: { permission: Permission }) => {
          return row.permission;
        },
      ),
    ).toEqual([Permission.ProjectOwner]);
    expect(PermissionUtil.getProjectPermissionsHash(PROJECT_ID)).toBe(
      PROJECT_HASH,
    );
    expect(PermissionUtil.getGlobalPermissions()?.globalPermissions).toEqual([
      Permission.CurrentUser,
    ]);
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
  });

  test("keeps no project snapshot that names another project than the one asked about", () => {
    PermissionSnapshotRefresh.keepAnswer(
      answerOf({ projectId: OTHER_PROJECT_ID }),
      PROJECT_ID,
    );

    expect(PermissionUtil.getProjectPermissions(PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getProjectPermissions(OTHER_PROJECT_ID)).toBeNull();
    // The global snapshot is the person's wherever they are.
    expect(PermissionUtil.getGlobalPermissionsHash()).toBe(GLOBAL_HASH);
  });

  test("an answer that the person holds nothing in the project forgets what was kept for it, and nothing of another project", () => {
    PermissionSnapshotRefresh.keepAnswer(
      answerOf({ projectId: PROJECT_ID }),
      PROJECT_ID,
    );
    PermissionSnapshotRefresh.keepAnswer(
      answerOf({ projectId: OTHER_PROJECT_ID, projectHash: "other-hash" }),
      OTHER_PROJECT_ID,
    );

    PermissionSnapshotRefresh.keepAnswer(answerOf({}), PROJECT_ID);

    expect(PermissionUtil.getProjectPermissions(PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getProjectPermissionsHash(PROJECT_ID)).toBeNull();
    expect(PermissionUtil.getProjectPermissionsHash(OTHER_PROJECT_ID)).toBe(
      "other-hash",
    );
  });

  test("an answer to a fetch about no project leaves every project's snapshot as it was", () => {
    PermissionSnapshotRefresh.keepAnswer(
      answerOf({ projectId: PROJECT_ID }),
      PROJECT_ID,
    );

    PermissionSnapshotRefresh.keepAnswer(answerOf({}), null);

    expect(PermissionUtil.getProjectPermissionsHash(PROJECT_ID)).toBe(
      PROJECT_HASH,
    );
  });

  test("keeps nothing of an answer that is not the route's, and says so", () => {
    expect(
      PermissionSnapshotRefresh.keepAnswer(
        { data: [], count: 0 } as JSONObject,
        PROJECT_ID,
      ),
    ).toBe(false);
    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
  });

  test("keeps no snapshot that comes without its hash, nor a hash without its snapshot", () => {
    const projectPermissions: JSONObject = answerOf({ projectId: PROJECT_ID })[
      "projectPermissions"
    ] as JSONObject;

    PermissionSnapshotRefresh.keepAnswer(
      {
        globalPermissions: { hash: GLOBAL_HASH },
        projectPermissions: { snapshot: projectPermissions["snapshot"] },
      } as JSONObject,
      PROJECT_ID,
    );

    expect(PermissionUtil.getGlobalPermissions()).toBeNull();
    expect(PermissionUtil.getGlobalPermissionsHash()).toBeNull();
    expect(PermissionUtil.getProjectPermissions(PROJECT_ID)).toBeNull();
  });
});

describe("PermissionSnapshotRefresh.waitAtMost", () => {
  test("resolves when what it waits for does", async () => {
    jest.useFakeTimers();

    let isDone: boolean = false;

    const waiting: Promise<void> = PermissionSnapshotRefresh.waitAtMost(
      Promise.resolve(),
      PermissionSnapshotRefresh.LONGEST_WAIT_IN_MS,
    ).then(() => {
      isDone = true;
    });

    await jest.advanceTimersByTimeAsync(0);
    await waiting;

    expect(isDone).toBe(true);
    // Its timer went with it.
    expect(jest.getTimerCount()).toBe(0);
  });

  test("resolves once the wait is over, however long what it waits for takes", async () => {
    jest.useFakeTimers();

    let isDone: boolean = false;

    void PermissionSnapshotRefresh.waitAtMost(
      new Promise<void>(() => {
        // Never lands.
      }),
      1000,
    ).then(() => {
      isDone = true;
    });

    await jest.advanceTimersByTimeAsync(999);
    expect(isDone).toBe(false);

    await jest.advanceTimersByTimeAsync(1);
    expect(isDone).toBe(true);
  });

  test("resolves, and never rejects, when what it waits for rejects", async () => {
    await expect(
      PermissionSnapshotRefresh.waitAtMost(
        Promise.reject(new Error("Network Error")),
        1000,
      ),
    ).resolves.toBeUndefined();
  });
});
