import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  FAILED_FETCH_PAUSE_IN_MS,
  clearAllProjectPermissions,
  getProjectPermissionRows,
  permissionSnapshotFetchesSettled,
  readPermissionSnapshotAnswer,
  readResponseHeader,
  recordProjectPermissions,
  subscribeToProjectPermissions,
  type PermissionSnapshotFetcher,
} from "./projectPermissions";
import type { ProjectPermissionRow } from "../oncall/globalOverrideAccess";

/*
 * The person's permission rows in each project, as the server last said
 * them on an answer about that project: by their hash, in the
 * `project-permissions-hash` header, which the app fetches the rows for
 * from GET /api/permission-snapshot (#13705) - or, from a server before
 * that, in a `project-permissions` header of their own. The cover sheet
 * reads them to know, before anything is chosen, whether the server would
 * accept cover for every policy.
 */

const PROJECT_A: string = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";

function snapshot(
  projectId: string,
  permissions: Array<Record<string, unknown>>,
): string {
  return JSON.stringify({
    _type: "UserTenantAccessPermission",
    projectId: { _type: "ObjectID", value: projectId },
    permissions: permissions,
  });
}

const LIMITED_TO_A_LABEL: Record<string, unknown> = {
  _type: "UserPermission",
  permission: "OnCallMember",
  labelIds: [{ _type: "ObjectID", value: "label-a" }],
  scope: "Labels",
  isBlockPermission: false,
};

const OVER_THE_WHOLE_PROJECT: Record<string, unknown> = {
  _type: "UserPermission",
  permission: "OnCallMember",
  labelIds: [],
  scope: "All",
  isBlockPermission: false,
};

// Headers as axios hands them over: an AxiosHeaders-like object with get().
function axiosHeaders(values: Record<string, string>): {
  get: (name: string) => string | undefined;
} {
  return {
    get: (name: string): string | undefined => {
      return values[name.toLowerCase()];
    },
  };
}

afterEach(() => {
  clearAllProjectPermissions();
});

describe("keeping a project's permission rows", () => {
  test("keeps the rows an answer about the project carries", () => {
    recordProjectPermissions(
      PROJECT_A,
      axiosHeaders({
        "project-permissions": snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]),
      }),
    );

    expect(getProjectPermissionRows(PROJECT_A)).toEqual([
      {
        permission: "OnCallMember",
        labelIds: [{ _type: "ObjectID", value: "label-a" }],
        scope: "Labels",
        isBlockPermission: false,
      },
    ]);
    expect(getProjectPermissionRows(PROJECT_B)).toBeNull();
  });

  test("reads the header whatever its casing, from plain headers too", () => {
    recordProjectPermissions(PROJECT_A, {
      "Project-Permissions": snapshot(PROJECT_A, [OVER_THE_WHOLE_PROJECT]),
    });

    expect(getProjectPermissionRows(PROJECT_A)).toHaveLength(1);
    expect(getProjectPermissionRows(PROJECT_A.toUpperCase())).toHaveLength(1);
  });

  test("an answer without the header, or with one it cannot read, keeps what was there", () => {
    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]),
    });

    const kept: Array<ProjectPermissionRow> | null =
      getProjectPermissionRows(PROJECT_A);

    recordProjectPermissions(PROJECT_A, {});
    recordProjectPermissions(PROJECT_A, { "project-permissions": "{broken" });
    recordProjectPermissions(PROJECT_A, null);

    expect(getProjectPermissionRows(PROJECT_A)).toBe(kept);
  });

  test("a snapshot naming another project is not kept under this one", () => {
    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_B, [OVER_THE_WHOLE_PROJECT]),
    });

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
  });

  test("a later answer replaces the rows, and tells whoever listens", () => {
    const listener: jest.Mock = jest.fn();
    const unsubscribe: () => void = subscribeToProjectPermissions(
      listener as unknown as () => void,
    );

    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]),
    });
    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_A, [OVER_THE_WHOLE_PROJECT]),
    });

    expect(listener).toHaveBeenCalledTimes(2);
    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("All");

    unsubscribe();
    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]),
    });

    expect(listener).toHaveBeenCalledTimes(2);
  });

  test("the same snapshot again - every answer carries it - changes nothing", () => {
    const listener: jest.Mock = jest.fn();
    const unsubscribe: () => void = subscribeToProjectPermissions(
      listener as unknown as () => void,
    );
    const value: string = snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]);

    recordProjectPermissions(PROJECT_A, { "project-permissions": value });
    const first: Array<ProjectPermissionRow> | null =
      getProjectPermissionRows(PROJECT_A);
    recordProjectPermissions(PROJECT_A, { "project-permissions": value });

    expect(listener).toHaveBeenCalledTimes(1);
    expect(getProjectPermissionRows(PROJECT_A)).toBe(first);

    unsubscribe();
  });

  test("signing out forgets every project's rows", () => {
    const listener: jest.Mock = jest.fn();
    const unsubscribe: () => void = subscribeToProjectPermissions(
      listener as unknown as () => void,
    );

    recordProjectPermissions(PROJECT_A, {
      "project-permissions": snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]),
    });
    recordProjectPermissions(PROJECT_B, {
      "project-permissions": snapshot(PROJECT_B, [OVER_THE_WHOLE_PROJECT]),
    });
    listener.mockClear();

    clearAllProjectPermissions();

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
    expect(getProjectPermissionRows(PROJECT_B)).toBeNull();
    expect(listener).toHaveBeenCalledTimes(1);

    // Nothing left to forget: nobody is told again.
    clearAllProjectPermissions();
    expect(listener).toHaveBeenCalledTimes(1);

    unsubscribe();
  });

  test("an answer about no project is not kept", () => {
    recordProjectPermissions("", {
      "project-permissions": snapshot(PROJECT_A, [OVER_THE_WHOLE_PROJECT]),
    });

    expect(getProjectPermissionRows("")).toBeNull();
    expect(getProjectPermissionRows(null)).toBeNull();
  });
});

/*
 * GET /api/permission-snapshot's answer, as the API client hands it over:
 * its ObjectIDs already read as plain text (client.ts's
 * normalizeResponseData).
 */
function snapshotAnswer(data: {
  projectId: string | null;
  hash?: string | undefined;
  permissions?: Array<Record<string, unknown>> | undefined;
}): Record<string, unknown> {
  return {
    globalPermissions: {
      snapshot: { _type: "UserGlobalAccessPermission", projectIds: [] },
      hash: "global-hash",
    },
    projectPermissions: data.projectId
      ? {
          snapshot: {
            _type: "UserTenantAccessPermission",
            projectId: data.projectId,
            permissions: (data.permissions || [OVER_THE_WHOLE_PROJECT]).map(
              (row: Record<string, unknown>) => {
                return {
                  ...row,
                  labelIds: (row["labelIds"] as Array<{ value: string }>).map(
                    (labelId: { value: string }): string => {
                      return labelId.value;
                    },
                  ),
                };
              },
            ),
          },
          hash: data.hash || "hash-1",
        }
      : null,
  };
}

interface Deferred {
  promise: Promise<unknown>;
  resolve: (answer: unknown) => void;
}

function deferred(): Deferred {
  let resolve: (answer: unknown) => void = (): void => {};

  const promise: Promise<unknown> = new Promise<unknown>(
    (done: (answer: unknown) => void) => {
      resolve = done;
    },
  );

  return { promise, resolve };
}

type FetcherMock = jest.Mock<PermissionSnapshotFetcher>;

describe("fetching the rows an answer names by their hash (#13705)", () => {
  test("an answer that names rows the app does not hold fetches them for its project, keeps them, and tells whoever listens", async () => {
    const listener: jest.Mock = jest.fn();
    const unsubscribe: () => void = subscribeToProjectPermissions(
      listener as unknown as () => void,
    );
    const fetchSnapshot: FetcherMock = jest.fn(async () => {
      return snapshotAnswer({
        projectId: PROJECT_A,
        permissions: [LIMITED_TO_A_LABEL],
      });
    });

    recordProjectPermissions(
      PROJECT_A.toUpperCase(),
      axiosHeaders({ "project-permissions-hash": "hash-1" }),
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot).toHaveBeenCalledWith(PROJECT_A);
    expect(getProjectPermissionRows(PROJECT_A)).toEqual([
      {
        permission: "OnCallMember",
        labelIds: ["label-a"],
        scope: "Labels",
        isBlockPermission: false,
      },
    ]);
    expect(listener).toHaveBeenCalledTimes(1);

    unsubscribe();
  });

  test("every answer that names the same rows while they are on their way waits for that one fetch", async () => {
    const answer: Deferred = deferred();
    const fetchSnapshot: FetcherMock = jest.fn(() => {
      return answer.promise;
    });

    for (let index: number = 0; index < 5; index++) {
      recordProjectPermissions(
        PROJECT_A,
        { "project-permissions-hash": "hash-1" },
        fetchSnapshot,
      );
    }

    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    answer.resolve(snapshotAnswer({ projectId: PROJECT_A }));
    await permissionSnapshotFetchesSettled();

    expect(getProjectPermissionRows(PROJECT_A)).toHaveLength(1);
  });

  test("rows the app holds at that hash are not fetched again; rows at a new hash are", async () => {
    const fetchSnapshot: FetcherMock = jest
      .fn<PermissionSnapshotFetcher>()
      .mockResolvedValueOnce(snapshotAnswer({ projectId: PROJECT_A }))
      .mockResolvedValueOnce(
        snapshotAnswer({
          projectId: PROJECT_A,
          hash: "hash-2",
          permissions: [LIMITED_TO_A_LABEL],
        }),
      );

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    // Every answer names it: the app never sends the hash back.
    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot).toHaveBeenCalledTimes(1);
    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("All");

    // An admin changes the person's role: the next answer names new rows.
    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-2" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot).toHaveBeenCalledTimes(2);
    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("Labels");
  });

  test("each project's rows are fetched for that project", async () => {
    const fetchSnapshot: FetcherMock = jest.fn(async (projectId: string) => {
      return snapshotAnswer({ projectId });
    });

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    recordProjectPermissions(
      PROJECT_B,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot.mock.calls).toEqual([[PROJECT_A], [PROJECT_B]]);
    expect(getProjectPermissionRows(PROJECT_A)).toHaveLength(1);
    expect(getProjectPermissionRows(PROJECT_B)).toHaveLength(1);
  });

  test("a fetch that fails is not tried again with every answer, but once the pause is over", async () => {
    let nowInMs: number = 2_000_000;
    const now: jest.SpiedFunction<typeof Date.now> = jest
      .spyOn(Date, "now")
      .mockImplementation((): number => {
        return nowInMs;
      });

    const fetchSnapshot: FetcherMock = jest
      .fn<PermissionSnapshotFetcher>()
      .mockRejectedValueOnce(new Error("Network Error"))
      .mockResolvedValueOnce({ message: "Not an answer of the route" })
      .mockResolvedValue(snapshotAnswer({ projectId: PROJECT_A }));

    const answer: () => Promise<void> = async (): Promise<void> => {
      recordProjectPermissions(
        PROJECT_A,
        { "project-permissions-hash": "hash-1" },
        fetchSnapshot,
      );
      await permissionSnapshotFetchesSettled();
    };

    await answer();
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    nowInMs += FAILED_FETCH_PAUSE_IN_MS - 1;
    await answer();
    expect(fetchSnapshot).toHaveBeenCalledTimes(1);

    // An answer that holds no rows fails too.
    nowInMs += 1;
    await answer();
    expect(fetchSnapshot).toHaveBeenCalledTimes(2);
    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();

    nowInMs += FAILED_FETCH_PAUSE_IN_MS;
    await answer();
    expect(fetchSnapshot).toHaveBeenCalledTimes(3);
    expect(getProjectPermissionRows(PROJECT_A)).toHaveLength(1);

    now.mockRestore();
  });

  test("an answer that the person holds nothing in the project forgets the rows held for it", async () => {
    const listener: jest.Mock = jest.fn();
    const fetchSnapshot: FetcherMock = jest
      .fn<PermissionSnapshotFetcher>()
      .mockResolvedValueOnce(snapshotAnswer({ projectId: PROJECT_A }))
      .mockResolvedValueOnce(snapshotAnswer({ projectId: null }));

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    const unsubscribe: () => void = subscribeToProjectPermissions(
      listener as unknown as () => void,
    );

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-after-removal" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
    expect(listener).toHaveBeenCalledTimes(1);

    unsubscribe();
  });

  test("rows that name another project are not kept under this one", async () => {
    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      async () => {
        return snapshotAnswer({ projectId: PROJECT_B });
      },
    );
    await permissionSnapshotFetchesSettled();

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
    expect(getProjectPermissionRows(PROJECT_B)).toBeNull();
  });

  test("rows a fetch brings after the person signed out are not kept for the next person", async () => {
    const answer: Deferred = deferred();
    const fetchSnapshot: FetcherMock = jest.fn(() => {
      return answer.promise;
    });

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );

    clearAllProjectPermissions();

    // The next person's first answer names their own rows, and asks for them.
    const nextPersonsAnswer: Deferred = deferred();
    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-of-the-next-person" },
      () => {
        return nextPersonsAnswer.promise;
      },
    );

    answer.resolve(
      snapshotAnswer({
        projectId: PROJECT_A,
        permissions: [LIMITED_TO_A_LABEL],
      }),
    );
    // Everything the last person's fetch does once it lands.
    await new Promise<void>((done: () => void) => {
      setTimeout(done, 0);
    });

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();

    nextPersonsAnswer.resolve(
      snapshotAnswer({
        projectId: PROJECT_A,
        hash: "hash-of-the-next-person",
      }),
    );
    await permissionSnapshotFetchesSettled();

    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("All");
  });

  test("an answer that names a hash, with nothing to fetch it, keeps nothing", () => {
    recordProjectPermissions(PROJECT_A, {
      "project-permissions-hash": "hash-1",
    });

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
  });

  test("a server before #13705 sends the rows themselves: they are kept, and nothing is fetched", async () => {
    const fetchSnapshot: FetcherMock = jest.fn(async () => {
      return snapshotAnswer({ projectId: PROJECT_A });
    });
    const value: string = snapshot(PROJECT_A, [LIMITED_TO_A_LABEL]);

    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions": value, "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot).not.toHaveBeenCalled();
    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("Labels");

    // Upgraded: its next answer names the rows by their hash alone, and they are fetched.
    recordProjectPermissions(
      PROJECT_A,
      { "project-permissions-hash": "hash-1" },
      fetchSnapshot,
    );
    await permissionSnapshotFetchesSettled();

    expect(fetchSnapshot).toHaveBeenCalledTimes(1);
    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.scope).toBe("All");
  });
});

describe("reading an answer of GET /api/permission-snapshot", () => {
  test("the rows of the project asked about, with their hash", () => {
    expect(
      readPermissionSnapshotAnswer(
        snapshotAnswer({ projectId: PROJECT_A, hash: " hash-1 " }),
        PROJECT_A,
      ),
    ).toEqual({
      rows: [
        {
          permission: "OnCallMember",
          labelIds: [],
          scope: "All",
          isBlockPermission: false,
        },
      ],
      hash: "hash-1",
    });
  });

  test("the rows as a server writes them, before the client reads their ids, too", () => {
    expect(
      readPermissionSnapshotAnswer(
        {
          globalPermissions: null,
          projectPermissions: {
            snapshot: JSON.parse(snapshot(PROJECT_A, [LIMITED_TO_A_LABEL])),
            hash: "hash-1",
          },
        },
        PROJECT_A,
      ),
    ).toEqual({
      rows: [
        {
          permission: "OnCallMember",
          labelIds: [{ _type: "ObjectID", value: "label-a" }],
          scope: "Labels",
          isBlockPermission: false,
        },
      ],
      hash: "hash-1",
    });
  });

  test("'none' when the person holds nothing in the project", () => {
    expect(
      readPermissionSnapshotAnswer(
        snapshotAnswer({ projectId: null }),
        PROJECT_A,
      ),
    ).toBe("none");
  });

  test("null for anything else: no answer, a list, rows without a hash, rows of another project", () => {
    expect(readPermissionSnapshotAnswer(null, PROJECT_A)).toBeNull();
    expect(readPermissionSnapshotAnswer("<html>", PROJECT_A)).toBeNull();
    expect(readPermissionSnapshotAnswer([], PROJECT_A)).toBeNull();
    expect(readPermissionSnapshotAnswer({}, PROJECT_A)).toBeNull();
    expect(
      readPermissionSnapshotAnswer(
        { projectPermissions: { snapshot: {}, hash: "" } },
        PROJECT_A,
      ),
    ).toBeNull();
    expect(
      readPermissionSnapshotAnswer(
        snapshotAnswer({ projectId: PROJECT_B }),
        PROJECT_A,
      ),
    ).toBeNull();
  });
});

describe("reading a response header", () => {
  test("by name, whatever its casing, and only a text value", () => {
    expect(readResponseHeader({ "X-Thing": "1" }, "x-thing")).toBe("1");
    expect(
      readResponseHeader(axiosHeaders({ "x-thing": "2" }), "X-Thing"),
    ).toBe("2");
    expect(readResponseHeader({ "x-thing": 3 }, "x-thing")).toBeNull();
    expect(readResponseHeader(undefined, "x-thing")).toBeNull();
  });
});
