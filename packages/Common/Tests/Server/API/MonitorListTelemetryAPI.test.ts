import CommonAPI from "../../../Server/API/CommonAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import MonitorListTelemetryQuery from "../../../Server/Utils/Monitor/MonitorListTelemetryQuery";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import {
  MAX_MONITORS_PER_LIST_TELEMETRY_READ,
  MONITOR_LIST_TELEMETRY_PATH,
  MonitorRowTelemetry,
} from "../../../Types/Monitor/MonitorListTelemetry";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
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
 * POST /monitor/list-telemetry (#12427)
 *
 * The monitor list's "Last checked" and "Response time" for a page of its
 * probe-based monitors: the page's monitor ids in, each one's two values
 * out. MonitorListTelemetryQuery has its own suite, and a Postgres one that
 * holds the answer to what the list worked out from the whole rows. Held
 * here: who may ask, what is read off the request, and the answer's shape.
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

const ROUTE: string = `/monitor${MONITOR_LIST_TELEMETRY_PATH}`;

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

function sentAnswer(): JSONObject {
  return (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
    .calls[0]![2] as JSONObject;
}

describe("POST /monitor/list-telemetry", () => {
  let projectId: ObjectID;
  let userId: ObjectID;
  let propsSpy: jest.SpyInstance;
  let querySpy: jest.SpyInstance;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new MonitorAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    projectId = ObjectID.generate();
    userId = ObjectID.generate();

    propsSpy = jest.spyOn(CommonAPI, "getDatabaseCommonInteractionProps");
    querySpy = jest
      .spyOn(MonitorListTelemetryQuery, "getTelemetry")
      .mockResolvedValue(new Map<string, MonitorRowTelemetry>());

    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.MonitorViewer],
      }),
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is mounted behind getUserMiddleware, and is no CRUD route's", () => {
    expect(mockRouter.match("POST", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
    ]);
  });

  test("answers each monitor's two values, uncached, read with the member's own props", async () => {
    const monitorA: ObjectID = ObjectID.generate();
    const monitorB: ObjectID = ObjectID.generate();
    querySpy.mockResolvedValue(
      new Map<string, MonitorRowTelemetry>([
        [
          monitorA.toString(),
          {
            lastCheckedAt: new Date("2026-12-03T10:00:05.123Z"),
            responseTimeInMs: 42.5,
          },
        ],
        [monitorB.toString(), { lastCheckedAt: null, responseTimeInMs: null }],
      ]),
    );

    const result: { thrown: unknown } = await post({
      monitorIds: [monitorA.toString(), monitorB.toString()],
    });

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      monitorIds: [monitorA, monitorB],
      props: expect.objectContaining({ userId, tenantId: projectId }),
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(sentAnswer()).toEqual({
      monitors: [
        {
          monitorId: monitorA.toString(),
          lastCheckedAt: "2026-12-03T10:00:05.123Z",
          responseTimeInMs: 42.5,
        },
        {
          monitorId: monitorB.toString(),
          lastCheckedAt: null,
          responseTimeInMs: null,
        },
      ],
    });
  });

  test("a server admin who is no member reads the project's, as the list's read let them", async () => {
    propsSpy.mockResolvedValue({
      tenantId: projectId,
      userId,
      userType: UserType.MasterAdmin,
      isMasterAdmin: true,
    });

    const result: { thrown: unknown } = await post({
      monitorIds: [ObjectID.generate().toString()],
    });

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectId }),
    );
  });

  test("a member who may not read monitor probes is refused before anything is read", async () => {
    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectIncident],
      }),
    );

    const result: { thrown: unknown } = await post({
      monitorIds: [ObjectID.generate().toString()],
    });

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((result.thrown as Error).message).toBe(
      "You do not have permission to read this project's monitor probes.",
    );
    expect(querySpy).not.toHaveBeenCalled();
  });

  test(`a request that is not one - no list, an id that is not a UUID, more than ${MAX_MONITORS_PER_LIST_TELEMETRY_READ} monitors - is refused before anything is read`, async () => {
    for (const body of [
      {},
      { monitorIds: ["not-a-uuid"] },
      {
        monitorIds: Array.from(
          { length: MAX_MONITORS_PER_LIST_TELEMETRY_READ + 1 },
          (): string => {
            return ObjectID.generate().toString();
          },
        ),
      },
    ]) {
      const result: { thrown: unknown } = await post(body);

      expect(result.thrown).toBeInstanceOf(BadDataException);
    }

    expect(querySpy).not.toHaveBeenCalled();
  });

  test("not signed in, or no project: refused, nothing read", async () => {
    for (const props of [
      { userType: UserType.Public },
      { userId, userType: UserType.User },
      { userId, userType: UserType.MasterAdmin, isMasterAdmin: true },
    ] as Array<DatabaseCommonInteractionProps>) {
      propsSpy.mockResolvedValue(props);

      const result: { thrown: unknown } = await post({
        monitorIds: [ObjectID.generate().toString()],
      });

      expect(result.thrown).toBeDefined();
    }

    expect(querySpy).not.toHaveBeenCalled();
  });
});
