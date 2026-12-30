import AsyncStorage from "@react-native-async-storage/async-storage";
import { clearTokens } from "../storage/keychain";
import { setServerUrl } from "../storage/serverUrl";
import {
  PERMISSION_SNAPSHOT_PATH,
  clearAllProjectPermissions,
  getProjectPermissionRows,
  permissionSnapshotFetchesSettled,
  readResponseHeader,
} from "./projectPermissions";
import apiClient from "./client";
import {
  AxiosError,
  type AxiosRequestConfig,
  type AxiosResponse,
  type InternalAxiosRequestConfig,
} from "axios";
import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";

/*
 * The API client keeps the person's permission rows from every answer
 * about a project (api/projectPermissions).
 *
 * The server names them on every answer to a request that names a project
 * in its `tenantid` header - UserAuthorization sets `project-permissions-hash`
 * unless the request sent the hash of the snapshot it already has, which
 * the app never does - and on a refusal too, which passes through the same
 * middleware first. The rows themselves are fetched from GET
 * /api/permission-snapshot (#13705); a server before that sends them in a
 * `project-permissions` header. This file drives the REAL interceptors in
 * src/api/client.ts with a custom `config.adapter`, as clientSsoDenial does:
 * nothing is re-implemented and no socket is opened.
 */

const PROJECT_A: string = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
const PROJECT_B: string = "bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb";

function snapshot(projectId: string, permission: string): string {
  return JSON.stringify({
    _type: "UserTenantAccessPermission",
    projectId: { _type: "ObjectID", value: projectId },
    permissions: [
      {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        scope: "All",
        isBlockPermission: false,
      },
    ],
  });
}

function adapterFor(data: {
  status: number;
  headers: Record<string, string>;
  data?: unknown;
}): (config: InternalAxiosRequestConfig) => Promise<AxiosResponse> {
  return (config: InternalAxiosRequestConfig): Promise<AxiosResponse> => {
    const response: AxiosResponse = {
      data: data.data ?? {},
      status: data.status,
      statusText: String(data.status),
      headers: data.headers,
      config,
    } as AxiosResponse;

    if (data.status >= 200 && data.status < 300) {
      return Promise.resolve(response);
    }

    return Promise.reject(
      new AxiosError(
        `Request failed with status code ${data.status}`,
        String(data.status),
        config,
        undefined,
        response,
      ),
    );
  };
}

async function call(data: {
  status: number;
  headers: Record<string, string>;
  tenantId?: string;
}): Promise<void> {
  const config: AxiosRequestConfig = {
    adapter: adapterFor({ status: data.status, headers: data.headers }),
  };

  if (data.tenantId !== undefined) {
    config.headers = { tenantid: data.tenantId };
  }

  try {
    await apiClient.get("/api/on-call-duty-policy-user-override", config);
  } catch {
    // A refusal is part of what is under test.
  }
}

beforeEach(async () => {
  await AsyncStorage.clear();
  await clearTokens();
  await setServerUrl("https://oneuptime.test");
  clearAllProjectPermissions();
});

afterEach(() => {
  clearAllProjectPermissions();
});

describe("the API client keeps the permission rows each answer carries", () => {
  test("an answer about a project leaves that project's rows", async () => {
    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions": snapshot(PROJECT_A, "OnCallMember") },
    });

    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.permission).toBe(
      "OnCallMember",
    );
    expect(getProjectPermissionRows(PROJECT_B)).toBeNull();
  });

  test("a refusal about a project leaves them too", async () => {
    await call({
      status: 400,
      tenantId: PROJECT_B,
      headers: { "project-permissions": snapshot(PROJECT_B, "OnCallAdmin") },
    });

    expect(getProjectPermissionRows(PROJECT_B)?.[0]?.permission).toBe(
      "OnCallAdmin",
    );
  });

  test("an answer to a request that names no project keeps nothing", async () => {
    await call({
      status: 200,
      headers: { "project-permissions": snapshot(PROJECT_A, "OnCallMember") },
    });

    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();

    // The control: the same answer, about the project, is kept.
    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions": snapshot(PROJECT_A, "OnCallMember") },
    });

    expect(getProjectPermissionRows(PROJECT_A)).toHaveLength(1);
  });

  test("an answer without the header leaves what was kept", async () => {
    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions": snapshot(PROJECT_A, "OnCallMember") },
    });
    await call({ status: 200, tenantId: PROJECT_A, headers: {} });

    expect(getProjectPermissionRows(PROJECT_A)?.[0]?.permission).toBe(
      "OnCallMember",
    );
  });
});

/*
 * A server since #13705 names the rows by their hash alone, and the client
 * fetches them from GET /api/permission-snapshot with the project's
 * tenantid - through the same client, so with no adapter of the request's
 * own: the client's default one stands in for the server here.
 */
describe("the API client fetches the rows an answer names by their hash (#13705)", () => {
  const defaultAdapter: AxiosRequestConfig["adapter"] =
    apiClient.defaults.adapter;

  let snapshotRequests: Array<InternalAxiosRequestConfig> = [];
  let snapshotStatus: number = 200;

  beforeEach(() => {
    snapshotRequests = [];
    snapshotStatus = 200;

    apiClient.defaults.adapter = (
      config: InternalAxiosRequestConfig,
    ): Promise<AxiosResponse> => {
      snapshotRequests.push(config);

      const projectId: string =
        readResponseHeader(config.headers, "tenantid") || "";

      return adapterFor({
        status: snapshotStatus,
        // The server names them on its own answer too: the request sent no hash.
        headers: { "project-permissions-hash": "hash-1" },
        data: {
          globalPermissions: {
            snapshot: { _type: "UserGlobalAccessPermission", projectIds: [] },
            hash: "global-hash",
          },
          projectPermissions: {
            snapshot: JSON.parse(snapshot(projectId, "OnCallMember")),
            hash: "hash-1",
          },
        },
      })(config);
    };
  });

  afterEach(() => {
    apiClient.defaults.adapter = defaultAdapter;
  });

  test("an answer about a project that names its rows by their hash: they are fetched for that project, once, and kept", async () => {
    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions-hash": "hash-1" },
    });
    await permissionSnapshotFetchesSettled();

    expect(snapshotRequests).toHaveLength(1);
    expect(snapshotRequests[0]!.url).toBe(PERMISSION_SNAPSHOT_PATH);
    expect(readResponseHeader(snapshotRequests[0]!.headers, "tenantid")).toBe(
      PROJECT_A,
    );
    // Read through the client, ObjectIDs and all.
    expect(getProjectPermissionRows(PROJECT_A)).toEqual([
      {
        permission: "OnCallMember",
        labelIds: [],
        scope: "All",
        isBlockPermission: false,
      },
    ]);

    // Every later answer names the same rows: nothing more is fetched.
    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions-hash": "hash-1" },
    });
    await permissionSnapshotFetchesSettled();

    expect(snapshotRequests).toHaveLength(1);
  });

  test("a refusal about a project names them too", async () => {
    await call({
      status: 403,
      tenantId: PROJECT_B,
      headers: { "project-permissions-hash": "hash-1" },
    });
    await permissionSnapshotFetchesSettled();

    expect(snapshotRequests).toHaveLength(1);
    expect(getProjectPermissionRows(PROJECT_B)?.[0]?.permission).toBe(
      "OnCallMember",
    );
  });

  test("a fetch the server refuses keeps nothing, and fails nothing else", async () => {
    snapshotStatus = 500;

    await call({
      status: 200,
      tenantId: PROJECT_A,
      headers: { "project-permissions-hash": "hash-1" },
    });
    await permissionSnapshotFetchesSettled();

    expect(snapshotRequests).toHaveLength(1);
    expect(getProjectPermissionRows(PROJECT_A)).toBeNull();
  });

  test("an answer to a request that names no project fetches nothing", async () => {
    await call({
      status: 200,
      headers: { "project-permissions-hash": "hash-1" },
    });
    await permissionSnapshotFetchesSettled();

    expect(snapshotRequests).toHaveLength(0);
  });
});
