import CommonAPI from "../../../Server/API/CommonAPI";
import SecurityWatchlistAPI from "../../../Server/API/SecurityWatchlistAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import SecurityWatchlistReadersQuery from "../../../Server/Utils/SecurityEvent/Watchlists/SecurityWatchlistReadersQuery";
import ServerProductRoutes from "../../../Server/Utils/ServerProducts/ServerProductRoutes";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import { WatchlistReaderKind } from "../../../Types/SecurityEvent/SecurityWatchlistFilter";
import {
  SECURITY_WATCHLIST_READERS_PATH,
  SecurityWatchlistReadersByKey,
} from "../../../Types/SecurityEvent/SecurityWatchlistReaders";
import UserType from "../../../Types/UserType";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * POST /security-watchlist/readers (#12433)
 *
 * What reads each of the project's watchlists. The Watchlists pages read
 * every rule, Security Events monitor and hunt of the project, with what
 * each one reads, and matched them in the browser; they ask here now, and
 * the server answers each list's readers by name key
 * (SecurityWatchlistReadersQuery, which has its own suite, and a Postgres
 * one). Held here: who may ask, and the answer's shape.
 */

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
    setNoCacheHeaders: jest.fn(),
    sendEntityResponse: jest.fn(),
    sendErrorResponse: jest.fn(),
  };
});

const ROUTE: string = `/security-watchlist${SECURITY_WATCHLIST_READERS_PATH}`;

function buildProps(data: {
  projectId: ObjectID;
  userId: ObjectID;
  permissions: Array<Permission>;
}): DatabaseCommonInteractionProps {
  const grants: Array<UserPermission> = data.permissions.map(
    (permission: Permission): UserPermission => {
      return {
        _type: "UserPermission",
        permission: permission,
        labelIds: [],
        isBlockPermission: false,
      };
    },
  );

  const permissionMap: Dictionary<UserTenantAccessPermission> = {};
  permissionMap[data.projectId.toString()] = {
    _type: "UserTenantAccessPermission",
    projectId: data.projectId,
    permissions: grants,
  };

  return {
    tenantId: data.projectId,
    userId: data.userId,
    userType: UserType.User,
    userTenantAccessPermission: permissionMap,
  };
}

async function post(body: unknown): Promise<{ thrown: unknown }> {
  const req: ExpressRequest = {
    params: {},
    query: {},
    body,
    headers: {},
  } as unknown as ExpressRequest;
  const res: ExpressResponse = {
    send: jest.fn(),
    json: jest.fn(),
    status: jest.fn().mockReturnThis(),
  } as unknown as ExpressResponse;
  const next: jest.Mock = jest.fn();

  await mockRouter
    .match("POST", ROUTE)
    .handlerFunction(req, res, next as unknown as NextFunction);

  return { thrown: next.mock.calls[0] ? next.mock.calls[0][0] : undefined };
}

describe("POST /security-watchlist/readers", () => {
  let projectId: ObjectID;
  let userId: ObjectID;
  let propsSpy: jest.SpyInstance;
  let querySpy: jest.SpyInstance;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new SecurityWatchlistAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    projectId = ObjectID.generate();
    userId = ObjectID.generate();

    propsSpy = jest.spyOn(CommonAPI, "getDatabaseCommonInteractionProps");
    querySpy = jest
      .spyOn(SecurityWatchlistReadersQuery, "findReaders")
      .mockResolvedValue(new Map());

    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ProjectMember],
      }),
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is mounted behind getUserMiddleware, refused while Security Events is off, and is no CRUD route's", () => {
    const middlewares: Array<unknown> = mockRouter.match(
      "POST",
      ROUTE,
    ).middlewares;

    expect(middlewares.length).toBe(2);
    expect(middlewares[0]).toBe(UserMiddleware.getUserMiddleware);
    expect(ServerProductRoutes.isRefusal(middlewares[1])).toBe(true);
  });

  test("answers each list's readers by name key, in the query's order, uncached - asked with the member's own props", async () => {
    const readers: SecurityWatchlistReadersByKey = new Map([
      [
        "vip_users",
        [
          {
            kind: WatchlistReaderKind.DetectionRule,
            id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
            name: "VIP sign-in",
          },
          {
            kind: WatchlistReaderKind.Monitor,
            id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1",
            name: "VIP failures",
          },
        ],
      ],
      [
        "admins",
        [
          {
            kind: WatchlistReaderKind.Hunt,
            id: "cccccccc-cccc-4ccc-8ccc-ccccccccccc1",
            name: "Weekly admin review",
          },
        ],
      ],
    ]);
    querySpy.mockResolvedValue(readers);

    const result: { thrown: unknown } = await post({});

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      props: expect.objectContaining({ userId, tenantId: projectId }),
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual({
      lists: [
        {
          key: "vip_users",
          readers: [
            {
              kind: "Detection Rule",
              id: "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1",
              name: "VIP sign-in",
            },
            {
              kind: "Monitor",
              id: "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1",
              name: "VIP failures",
            },
          ],
        },
        {
          key: "admins",
          readers: [
            {
              kind: "Hunt",
              id: "cccccccc-cccc-4ccc-8ccc-ccccccccccc1",
              name: "Weekly admin review",
            },
          ],
        },
      ],
    });
  });

  test("nothing reads a list: no lists", async () => {
    const result: { thrown: unknown } = await post(undefined);

    expect(result.thrown).toBeUndefined();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual({ lists: [] });
  });

  test("a member who may not read the rules is refused, as the query refuses them, and nothing is answered", async () => {
    querySpy.mockRejectedValue(
      new NotAuthorizedException("You may not read rules."),
    );

    const result: { thrown: unknown } = await post({});

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect(Response.sendJsonObjectResponse).not.toHaveBeenCalled();
  });

  test("no tenant: refused as not a member, nothing read", async () => {
    propsSpy.mockResolvedValue({ userId, userType: UserType.User });

    const result: { thrown: unknown } = await post({});

    expect(result.thrown).toBeDefined();
    expect(querySpy).not.toHaveBeenCalled();
  });
});
