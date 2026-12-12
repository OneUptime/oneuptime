import PermissionSnapshots, {
  RequestPermissionSnapshots,
} from "../../../../Server/Utils/UserPermission/PermissionSnapshots";
import UserPermissionUtil from "../../../../Server/Utils/UserPermission/UserPermission";
import {
  ExpressRequest,
  ExpressResponse,
  OneUptimeRequest,
} from "../../../../Server/Utils/Express";
import PermissionScope from "../../../../Types/Database/AccessControl/PermissionScope";
import Dictionary from "../../../../Types/Dictionary";
import Email from "../../../../Types/Email";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ObjectID from "../../../../Types/ObjectID";
import Permission, {
  PermissionsArray,
  UserGlobalAccessPermission,
  UserPermission,
  UserTenantAccessPermission,
} from "../../../../Types/Permission";
import {
  GLOBAL_PERMISSIONS_HASH_HEADER,
  GLOBAL_PERMISSIONS_HEADER,
  PermissionSnapshotAnswer,
  PROJECT_PERMISSIONS_HASH_HEADER,
  PROJECT_PERMISSIONS_HEADER,
} from "../../../../Types/PermissionSnapshot";
import UserType from "../../../../Types/UserType";
import { createHash } from "crypto";
import { beforeEach, describe, expect, test } from "@jest/globals";

/*
 * WHAT AN ANSWER TELLS A BROWSER ABOUT THE PERSON'S PERMISSIONS: THE HASHES
 * OF THE SNAPSHOTS THAT CHANGED, NEVER THE SNAPSHOTS (#13705).
 *
 * Every answer to a signed-in person used to carry their snapshot in a
 * project in a `project-permissions` header: about 225 bytes for every row,
 * each team's rows written out again. Two teams that each grant some 78
 * permissions as Owned made 35 KB of headers, and an AWS Application Load
 * Balancer, which refuses an answer whose headers pass 32 KB whatever it is
 * set to, answered 502 for every request of that person about the project.
 *
 * Nothing here is replaced: the snapshots are serialized and hashed as the
 * server serializes and hashes them.
 */

const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

// AWS Application Load Balancer: the most an answer's headers may hold, whatever it is set to.
const ALB_RESPONSE_HEADER_LIMIT_IN_BYTES: number = 32 * 1024;

// The most a hash header holds: its name, ": ", 64 hex digits and CRLF.
const HASH_HEADER_LINE_IN_BYTES: number =
  PROJECT_PERMISSIONS_HASH_HEADER.length + 2 + 64 + 2;

const sha256Hex: (value: string) => string = (value: string): string => {
  return createHash("sha256").update(value, "utf8").digest("hex");
};

/*
 * One team's rows as AccessTokenService builds them: every permission it
 * grants, in Owned scope, on the team.
 */
const teamRows: (data: {
  teamId: ObjectID;
  teamName: string;
  permissions: Array<Permission>;
}) => Array<UserPermission> = (data: {
  teamId: ObjectID;
  teamName: string;
  permissions: Array<Permission>;
}): Array<UserPermission> => {
  return data.permissions.map((permission: Permission): UserPermission => {
    return {
      _type: "UserPermission",
      permission: permission,
      labelIds: [],
      isBlockPermission: false,
      scope: PermissionScope.Owned,
      teamId: data.teamId,
      teamName: data.teamName,
    };
  });
};

// The 78 permissions a team of the issue grants.
const TEAM_PERMISSIONS: Array<Permission> = (
  PermissionsArray as Array<Permission>
).slice(0, 78);

const tenantPermissionOfTeams: (
  teamCount: number,
) => UserTenantAccessPermission = (
  teamCount: number,
): UserTenantAccessPermission => {
  let permissions: Array<UserPermission> = [];

  for (let index: number = 0; index < teamCount; index++) {
    permissions = [
      ...permissions,
      ...teamRows({
        teamId: ObjectID.generate(),
        teamName: `Team ${index + 1}`,
        permissions: TEAM_PERMISSIONS,
      }),
    ];
  }

  return {
    _type: "UserTenantAccessPermission",
    projectId: PROJECT_ID,
    permissions: permissions,
  };
};

const GLOBAL_PERMISSION: UserGlobalAccessPermission = {
  _type: "UserGlobalAccessPermission",
  projectIds: [PROJECT_ID, OTHER_PROJECT_ID],
  globalPermissions: [
    Permission.Public,
    Permission.User,
    Permission.CurrentUser,
  ],
};

// A request getUserMiddleware has read: who signed in, and what they hold.
const signedInRequest: (data?: {
  tenantId?: ObjectID | undefined;
  tenantPermissions?: Dictionary<UserTenantAccessPermission> | undefined;
  globalPermission?: UserGlobalAccessPermission | undefined;
  headers?: Dictionary<string> | undefined;
}) => ExpressRequest = (data?: {
  tenantId?: ObjectID | undefined;
  tenantPermissions?: Dictionary<UserTenantAccessPermission> | undefined;
  globalPermission?: UserGlobalAccessPermission | undefined;
  headers?: Dictionary<string> | undefined;
}): ExpressRequest => {
  const request: Partial<OneUptimeRequest> = {
    headers: data?.headers || {},
    userType: UserType.User,
    userAuthorization: {
      userId: USER_ID,
      email: new Email("member@example.com"),
      isMasterAdmin: false,
      isGlobalLogin: true,
    },
  };

  const globalPermission: UserGlobalAccessPermission | undefined =
    data && "globalPermission" in data
      ? data.globalPermission
      : GLOBAL_PERMISSION;

  if (globalPermission) {
    request.userGlobalAccessPermission = globalPermission;
  }

  if (data?.tenantPermissions) {
    request.userTenantAccessPermission = data.tenantPermissions;
  }

  if (data?.tenantId) {
    request.tenantId = data.tenantId;
  }

  return request as unknown as ExpressRequest;
};

interface CapturedResponse {
  res: ExpressResponse;
  headers: Dictionary<string>;
}

const capturedResponse: () => CapturedResponse = (): CapturedResponse => {
  const headers: Dictionary<string> = {};

  const res: Partial<ExpressResponse> = {
    set: ((name: string, value: string): ExpressResponse => {
      headers[name] = value;
      return res as ExpressResponse;
    }) as unknown as ExpressResponse["set"],
  };

  return { res: res as ExpressResponse, headers };
};

// How many bytes the headers take on the wire: each "name: value\r\n".
const headerBytes: (headers: Dictionary<string>) => number = (
  headers: Dictionary<string>,
): number => {
  return Object.keys(headers).reduce((total: number, name: string): number => {
    return (
      total + Buffer.byteLength(`${name}: ${headers[name] || ""}\r\n`, "utf8")
    );
  }, 0);
};

beforeEach(() => {
  UserPermissionUtil.clearL1Cache();
});

describe("PermissionSnapshots.ofRequest", () => {
  test("reads the global snapshot, and the snapshot in the project the request names, each serialized and hashed as the server does", () => {
    const tenantPermission: UserTenantAccessPermission =
      tenantPermissionOfTeams(1);

    const snapshots: RequestPermissionSnapshots = PermissionSnapshots.ofRequest(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions: { [PROJECT_ID.toString()]: tenantPermission },
      }),
    );

    const serializedProject: string = JSON.stringify(
      JSONFunctions.serialize(tenantPermission),
    );
    const serializedGlobal: string = JSON.stringify(
      JSONFunctions.serialize(GLOBAL_PERMISSION),
    );

    expect(snapshots.project).toEqual({
      serializedJson: serializedProject,
      sha256Hex: sha256Hex(serializedProject),
    });
    expect(snapshots.global).toEqual({
      serializedJson: serializedGlobal,
      sha256Hex: sha256Hex(serializedGlobal),
    });
  });

  test("reads no project snapshot for a request that names no project, even one that read several (a request across projects)", () => {
    const snapshots: RequestPermissionSnapshots = PermissionSnapshots.ofRequest(
      signedInRequest({
        tenantPermissions: {
          [PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
          [OTHER_PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
        },
      }),
    );

    expect(snapshots.project).toBeNull();
    expect(snapshots.global).not.toBeNull();
  });

  test("reads no project snapshot when the person holds nothing in the project the request names", () => {
    const snapshots: RequestPermissionSnapshots = PermissionSnapshots.ofRequest(
      signedInRequest({
        tenantId: OTHER_PROJECT_ID,
        tenantPermissions: {
          [PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
        },
      }),
    );

    expect(snapshots.project).toBeNull();
  });

  test("reads no global snapshot when the person has none", () => {
    const snapshots: RequestPermissionSnapshots = PermissionSnapshots.ofRequest(
      signedInRequest({ globalPermission: undefined }),
    );

    expect(snapshots.global).toBeNull();
  });

  test("reads nothing for a request no person signed in to make: an API key's, or an anonymous one", () => {
    const apiKeyRequest: Partial<OneUptimeRequest> = {
      headers: {},
      userType: UserType.API,
      tenantId: PROJECT_ID,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
      },
    };

    expect(
      PermissionSnapshots.ofRequest(apiKeyRequest as unknown as ExpressRequest),
    ).toEqual({ global: null, project: null });

    expect(
      PermissionSnapshots.ofRequest({
        headers: {},
        userType: UserType.Public,
      } as unknown as ExpressRequest),
    ).toEqual({ global: null, project: null });
  });
});

describe("PermissionSnapshots.setHashHeaders", () => {
  test("names each snapshot by its hash when the request sends no hash", () => {
    const req: ExpressRequest = signedInRequest({
      tenantId: PROJECT_ID,
      tenantPermissions: {
        [PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
      },
    });
    const response: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(req, response.res);

    const snapshots: RequestPermissionSnapshots =
      PermissionSnapshots.ofRequest(req);

    expect(response.headers).toEqual({
      [GLOBAL_PERMISSIONS_HASH_HEADER]: snapshots.global!.sha256Hex,
      [PROJECT_PERMISSIONS_HASH_HEADER]: snapshots.project!.sha256Hex,
    });
  });

  test("says nothing of a snapshot whose hash the request sent: the browser has it", () => {
    const tenantPermissions: Dictionary<UserTenantAccessPermission> = {
      [PROJECT_ID.toString()]: tenantPermissionOfTeams(1),
    };
    const snapshots: RequestPermissionSnapshots = PermissionSnapshots.ofRequest(
      signedInRequest({ tenantId: PROJECT_ID, tenantPermissions }),
    );

    const bothCurrent: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions,
        headers: {
          [GLOBAL_PERMISSIONS_HASH_HEADER]: snapshots.global!.sha256Hex,
          [PROJECT_PERMISSIONS_HASH_HEADER]: snapshots.project!.sha256Hex,
        },
      }),
      bothCurrent.res,
    );

    expect(bothCurrent.headers).toEqual({});

    const projectChanged: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions,
        headers: {
          [GLOBAL_PERMISSIONS_HASH_HEADER]: snapshots.global!.sha256Hex,
          [PROJECT_PERMISSIONS_HASH_HEADER]: "a-hash-from-before",
        },
      }),
      projectChanged.res,
    );

    expect(projectChanged.headers).toEqual({
      [PROJECT_PERMISSIONS_HASH_HEADER]: snapshots.project!.sha256Hex,
    });
  });

  test("never sends a snapshot itself", () => {
    const response: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions: {
          [PROJECT_ID.toString()]: tenantPermissionOfTeams(2),
        },
      }),
      response.res,
    );

    expect(Object.keys(response.headers)).not.toContain(
      PROJECT_PERMISSIONS_HEADER,
    );
    expect(Object.keys(response.headers)).not.toContain(
      GLOBAL_PERMISSIONS_HEADER,
    );
  });

  test("the issue's own case: two teams that each grant 78 permissions as Owned make a 35 KB snapshot, which once went in a header an AWS load balancer refuses; the headers are now 64-digit hashes", () => {
    const tenantPermission: UserTenantAccessPermission =
      tenantPermissionOfTeams(2);

    const snapshotBytes: number = Buffer.byteLength(
      JSON.stringify(JSONFunctions.serialize(tenantPermission)),
      "utf8",
    );

    // What the answer used to carry in its `project-permissions` header.
    expect(snapshotBytes).toBeGreaterThan(ALB_RESPONSE_HEADER_LIMIT_IN_BYTES);

    const response: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions: { [PROJECT_ID.toString()]: tenantPermission },
      }),
      response.res,
    );

    expect(response.headers[PROJECT_PERMISSIONS_HASH_HEADER]).toMatch(
      /^[0-9a-f]{64}$/,
    );
    expect(response.headers[GLOBAL_PERMISSIONS_HASH_HEADER]).toMatch(
      /^[0-9a-f]{64}$/,
    );
    expect(headerBytes(response.headers)).toBeLessThanOrEqual(
      2 * HASH_HEADER_LINE_IN_BYTES,
    );
  });

  test("the headers stay the same size however much the person holds: one team, twenty teams, every project they are in", () => {
    const sizes: Array<number> = [1, 2, 20].map((teamCount: number): number => {
      const response: CapturedResponse = capturedResponse();

      PermissionSnapshots.setHashHeaders(
        signedInRequest({
          tenantId: PROJECT_ID,
          tenantPermissions: {
            [PROJECT_ID.toString()]: tenantPermissionOfTeams(teamCount),
          },
          globalPermission: {
            ...GLOBAL_PERMISSION,
            // A person in five hundred projects.
            projectIds: Array.from({ length: 500 }, (): ObjectID => {
              return ObjectID.generate();
            }),
          },
        }),
        response.res,
      );

      return headerBytes(response.headers);
    });

    expect(new Set(sizes).size).toBe(1);
    expect(sizes[0]).toBeLessThanOrEqual(2 * HASH_HEADER_LINE_IN_BYTES);
  });
});

describe("PermissionSnapshots.toAnswer", () => {
  test("answers each snapshot as it was hashed, beside its hash: the hash an answer's header names it by", () => {
    const tenantPermission: UserTenantAccessPermission =
      tenantPermissionOfTeams(2);
    const req: ExpressRequest = signedInRequest({
      tenantId: PROJECT_ID,
      tenantPermissions: { [PROJECT_ID.toString()]: tenantPermission },
    });

    const answer: PermissionSnapshotAnswer = PermissionSnapshots.toAnswer(
      PermissionSnapshots.ofRequest(req),
    );

    const response: CapturedResponse = capturedResponse();
    PermissionSnapshots.setHashHeaders(req, response.res);

    expect(answer.projectPermissions!.snapshot).toEqual(
      JSONFunctions.serialize(tenantPermission),
    );
    expect(answer.projectPermissions!.hash).toBe(
      response.headers[PROJECT_PERMISSIONS_HASH_HEADER],
    );
    expect(answer.projectPermissions!.hash).toBe(
      sha256Hex(JSON.stringify(answer.projectPermissions!.snapshot)),
    );

    expect(answer.globalPermissions!.snapshot).toEqual(
      JSONFunctions.serialize(GLOBAL_PERMISSION),
    );
    expect(answer.globalPermissions!.hash).toBe(
      response.headers[GLOBAL_PERMISSIONS_HASH_HEADER],
    );
  });

  test("a browser that keeps the answer's hashes and sends them back is told nothing more while the snapshots hold", () => {
    const tenantPermissions: Dictionary<UserTenantAccessPermission> = {
      [PROJECT_ID.toString()]: tenantPermissionOfTeams(2),
    };

    const answer: PermissionSnapshotAnswer = PermissionSnapshots.toAnswer(
      PermissionSnapshots.ofRequest(
        signedInRequest({ tenantId: PROJECT_ID, tenantPermissions }),
      ),
    );

    // Through JSON, as the browser gets it.
    const received: PermissionSnapshotAnswer = JSON.parse(
      JSON.stringify(answer),
    ) as PermissionSnapshotAnswer;

    const nextAnswer: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions,
        headers: {
          [GLOBAL_PERMISSIONS_HASH_HEADER]: received.globalPermissions!.hash,
          [PROJECT_PERMISSIONS_HASH_HEADER]: received.projectPermissions!.hash,
        },
      }),
      nextAnswer.res,
    );

    expect(nextAnswer.headers).toEqual({});
  });

  test("a snapshot that changes changes its hash, so the browser is told", () => {
    const before: UserTenantAccessPermission = tenantPermissionOfTeams(1);
    const after: UserTenantAccessPermission = {
      ...before,
      permissions: before.permissions.slice(1),
    };

    const hashBefore: string = PermissionSnapshots.toAnswer(
      PermissionSnapshots.ofRequest(
        signedInRequest({
          tenantId: PROJECT_ID,
          tenantPermissions: { [PROJECT_ID.toString()]: before },
        }),
      ),
    ).projectPermissions!.hash;

    const response: CapturedResponse = capturedResponse();

    PermissionSnapshots.setHashHeaders(
      signedInRequest({
        tenantId: PROJECT_ID,
        tenantPermissions: { [PROJECT_ID.toString()]: after },
        headers: { [PROJECT_PERMISSIONS_HASH_HEADER]: hashBefore },
      }),
      response.res,
    );

    expect(response.headers[PROJECT_PERMISSIONS_HASH_HEADER]).toMatch(
      /^[0-9a-f]{64}$/,
    );
    expect(response.headers[PROJECT_PERMISSIONS_HASH_HEADER]).not.toBe(
      hashBefore,
    );
  });

  test("answers null for a snapshot there is none of", () => {
    expect(
      PermissionSnapshots.toAnswer({ global: null, project: null }),
    ).toEqual({ globalPermissions: null, projectPermissions: null });

    const globalOnly: PermissionSnapshotAnswer = PermissionSnapshots.toAnswer(
      PermissionSnapshots.ofRequest(signedInRequest()),
    );

    expect(globalOnly.projectPermissions).toBeNull();
    expect(globalOnly.globalPermissions!.snapshot as JSONObject).toEqual(
      JSONFunctions.serialize(GLOBAL_PERMISSION),
    );
  });
});
