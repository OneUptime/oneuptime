import { mockRouter } from "./Helpers";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import Response from "../../../Server/Utils/Response";
import UserPermissionUtil from "../../../Server/Utils/UserPermission/UserPermission";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
  OneUptimeRequest,
} from "../../../Server/Utils/Express";
import PermissionSnapshotAPI, {
  NOT_A_PERSON_MESSAGE,
} from "../../../Server/API/PermissionSnapshotAPI";
import Email from "../../../Types/Email";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import JSONFunctions from "../../../Types/JSONFunctions";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserGlobalAccessPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import {
  PERMISSION_SNAPSHOT_ROUTE,
  PermissionSnapshotAnswer,
} from "../../../Types/PermissionSnapshot";
import UserType from "../../../Types/UserType";
import { createHash } from "crypto";
import {
  afterAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";

/*
 * GET /api/permission-snapshot (#13705): where the Dashboard and the mobile
 * app read the person's permission snapshots, now that an answer's headers
 * name them by their hashes alone. The route's own handler runs here, after
 * the request getUserMiddleware would have read.
 */

jest.mock("../../../Server/Utils/Express", () => {
  return {
    __esModule: true,
    default: {
      getRouter: () => {
        return mockRouter;
      },
    },
  };
});

jest.mock("../../../Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
    },
  };
});

const USER_ID: ObjectID = new ObjectID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);

const GLOBAL_PERMISSION: UserGlobalAccessPermission = {
  _type: "UserGlobalAccessPermission",
  projectIds: [PROJECT_ID],
  globalPermissions: [Permission.CurrentUser],
};

const TENANT_PERMISSION: UserTenantAccessPermission = {
  _type: "UserTenantAccessPermission",
  projectId: PROJECT_ID,
  permissions: [
    {
      _type: "UserPermission",
      permission: Permission.ProjectOwner,
      labelIds: [],
      isBlockPermission: false,
    },
  ],
};

const sha256Hex: (value: string) => string = (value: string): string => {
  return createHash("sha256").update(value, "utf8").digest("hex");
};

type RouteOf = (typeof mockRouter.routes)[number];

const route: () => RouteOf = (): RouteOf => {
  return mockRouter.match("get", PERMISSION_SNAPSHOT_ROUTE);
};

interface Asked {
  answer: PermissionSnapshotAnswer | undefined;
  forwarded: unknown;
}

const ask: (req: Partial<OneUptimeRequest>) => Promise<Asked> = async (
  req: Partial<OneUptimeRequest>,
): Promise<Asked> => {
  const next: Mock<(error?: unknown) => void> = jest.fn();

  await route().handlerFunction(
    { headers: {}, ...req } as unknown as ExpressRequest,
    {} as ExpressResponse,
    next as unknown as NextFunction,
  );

  const answers: Array<Array<unknown>> = jest.mocked(
    Response.sendJsonObjectResponse,
  ).mock.calls as Array<Array<unknown>>;

  return {
    answer: answers[0]?.[2] as PermissionSnapshotAnswer | undefined,
    forwarded: next.mock.calls[0]?.[0],
  };
};

const signedIn: Partial<OneUptimeRequest> = {
  userType: UserType.User,
  userAuthorization: {
    userId: USER_ID,
    email: new Email("member@example.com"),
    isMasterAdmin: false,
    isGlobalLogin: true,
  },
  userGlobalAccessPermission: GLOBAL_PERMISSION,
};

beforeEach(() => {
  jest.clearAllMocks();
  UserPermissionUtil.clearL1Cache();
});

afterAll(() => {
  mockRouter.routes.length = 0;
});

describe("GET /api/permission-snapshot", () => {
  test("is a GET route that reads who asks with getUserMiddleware, and asks an anonymous caller to sign in again, before its handler", () => {
    expect(PermissionSnapshotAPI).toBe(mockRouter);
    expect(route().method).toBe("GET");
    expect(route().middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
      UserMiddleware.requireUserAuthentication,
    ]);
  });

  test("answers the person's global snapshot and their snapshot in the project the request names, each with its hash", async () => {
    const asked: Asked = await ask({
      ...signedIn,
      tenantId: PROJECT_ID,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: TENANT_PERMISSION,
      },
    });

    const projectSnapshot: string = JSON.stringify(
      JSONFunctions.serialize(TENANT_PERMISSION),
    );
    const globalSnapshot: string = JSON.stringify(
      JSONFunctions.serialize(GLOBAL_PERMISSION),
    );

    expect(asked.forwarded).toBeUndefined();
    expect(asked.answer).toEqual({
      globalPermissions: {
        snapshot: JSON.parse(globalSnapshot),
        hash: sha256Hex(globalSnapshot),
      },
      projectPermissions: {
        snapshot: JSON.parse(projectSnapshot),
        hash: sha256Hex(projectSnapshot),
      },
    });
  });

  test("answers the global snapshot alone for a request that names no project", async () => {
    const asked: Asked = await ask(signedIn);

    expect(asked.answer?.projectPermissions).toBeNull();
    expect(asked.answer?.globalPermissions?.hash).toMatch(/^[0-9a-f]{64}$/);
  });

  test("answers no project snapshot for a project the person holds nothing in", async () => {
    const asked: Asked = await ask({
      ...signedIn,
      tenantId: ObjectID.generate(),
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: TENANT_PERMISSION,
      },
    });

    expect(asked.answer?.projectPermissions).toBeNull();
    expect(asked.answer?.globalPermissions).not.toBeNull();
  });

  test("refuses an API key, which no browser keeps snapshots for", async () => {
    const asked: Asked = await ask({
      userType: UserType.API,
      tenantId: PROJECT_ID,
      userTenantAccessPermission: {
        [PROJECT_ID.toString()]: TENANT_PERMISSION,
      },
    });

    expect(asked.answer).toBeUndefined();
    expect(asked.forwarded).toEqual(
      new NotAuthorizedException(NOT_A_PERSON_MESSAGE),
    );
  });
});
