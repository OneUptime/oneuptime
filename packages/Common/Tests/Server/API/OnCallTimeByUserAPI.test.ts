import CommonAPI from "../../../Server/API/CommonAPI";
import OnCallDutyPolicyTimeLogAPI from "../../../Server/API/OnCallDutyPolicyTimeLogAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import OnCallTimeByUserQuery from "../../../Server/Utils/OnCall/OnCallTimeByUserQuery";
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
import ObjectID from "../../../Types/ObjectID";
import {
  ON_CALL_TIME_BY_USER_PATH,
  OnCallTimeByUserJSON,
} from "../../../Types/OnCallDutyPolicy/OnCallTimeByUser";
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
 * POST /on-call-duty-policy-time-log/minutes-by-user (#12444)
 *
 * User On-Call Time's rows: each person's whole minutes on call in the
 * range the body names, added up on the server where the page read every
 * time log of the range to add them up itself (OnCallTimeByUserQuery, with
 * a Postgres suite of its own; the adding up, OnCallTimeByUserTally, has
 * its own too). Held here: who may ask, what is read off the request, and
 * the answer.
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

const ROUTE: string = `/on-call-duty-policy-time-log${ON_CALL_TIME_BY_USER_PATH}`;
const USER_ID: string = "12444000-0000-4000-8000-0000000000a1";

const RANGE: JSONObject = {
  startsAt: "2026-10-25T00:00:00.000Z",
  endsAt: "2026-11-24T00:00:00.000Z",
};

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

describe("POST /on-call-duty-policy-time-log/minutes-by-user", () => {
  let projectId: ObjectID;
  let userId: ObjectID;
  let propsSpy: jest.SpyInstance;
  let querySpy: jest.SpyInstance;

  beforeAll(() => {
    mockRouter.routes.length = 0;
    new OnCallDutyPolicyTimeLogAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    projectId = ObjectID.generate();
    userId = ObjectID.generate();

    propsSpy = jest.spyOn(CommonAPI, "getDatabaseCommonInteractionProps");
    querySpy = jest
      .spyOn(OnCallTimeByUserQuery, "getMinutesByUser")
      .mockResolvedValue({ users: [] });

    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadOnCallDutyPolicyTimeLog],
      }),
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("is mounted behind getUserMiddleware, beside the table's own routes", () => {
    expect(mockRouter.match("POST", ROUTE).middlewares).toEqual([
      UserMiddleware.getUserMiddleware,
    ]);
    // The table's CRUD routes are still there: the page's other readers use them.
    expect(
      mockRouter.match("POST", "/on-call-duty-policy-time-log/get-list"),
    ).toBeDefined();
  });

  test("answers each person's minutes, uncached - read with the member's own props, for the range asked", async () => {
    const answer: OnCallTimeByUserJSON = {
      users: [
        {
          userId: USER_ID,
          minutes: 1560,
          user: { _id: USER_ID, name: "Grace Hopper" },
        },
      ],
    };

    querySpy.mockResolvedValue(answer);

    const result: { thrown: unknown } = await post(RANGE);

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      range: {
        startsAt: new Date("2026-10-25T00:00:00.000Z"),
        endsAt: new Date("2026-11-24T00:00:00.000Z"),
      },
      props: expect.objectContaining({ userId, tenantId: projectId }),
    });
    // A stint still going on adds a minute every minute.
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual(answer);
  });

  test.each([
    ["a project member", Permission.ProjectMember],
    ["an on-call viewer", Permission.OnCallViewer],
    ["a viewer", Permission.Viewer],
  ])(
    "%s, who may list the project's time logs, is answered",
    async (_: string, permission: Permission) => {
      propsSpy.mockResolvedValue(
        buildProps({ projectId, userId, permissions: [permission] }),
      );

      const result: { thrown: unknown } = await post(RANGE);

      expect(result.thrown).toBeUndefined();
      expect(querySpy).toHaveBeenCalledTimes(1);
    },
  );

  test("a member who may not read the project's on-call time logs is refused before anything is read", async () => {
    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectIncident],
      }),
    );

    const result: { thrown: unknown } = await post(RANGE);

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((result.thrown as Error).message).toBe(
      "You do not have permission to read this project's on-call time logs.",
    );
    expect(querySpy).not.toHaveBeenCalled();
  });

  test("a server admin is answered for the project the request names", async () => {
    propsSpy.mockResolvedValue({
      tenantId: projectId,
      userId,
      userType: UserType.User,
      isMasterAdmin: true,
    });

    const result: { thrown: unknown } = await post(RANGE);

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectId }),
    );
  });

  test.each([
    ["no body", undefined],
    ["no range", {}],
    ["no end", { startsAt: RANGE["startsAt"] }],
    ["no start", { endsAt: RANGE["endsAt"] }],
    ["a start that is no date", { startsAt: "soon", endsAt: RANGE["endsAt"] }],
  ])(
    "%s is refused, saying what is wrong, before anything is read",
    async (_: string, body: unknown) => {
      const result: { thrown: unknown } = await post(body);

      expect(result.thrown).toBeInstanceOf(BadDataException);
      expect(querySpy).not.toHaveBeenCalled();
    },
  );

  test("no tenant: refused as not a member, nothing read", async () => {
    propsSpy.mockResolvedValue({ userId, userType: UserType.User });

    const result: { thrown: unknown } = await post(RANGE);

    expect(result.thrown).toBeDefined();
    expect(querySpy).not.toHaveBeenCalled();
  });

  test("a member of another project is refused for this one, nothing read", async () => {
    propsSpy.mockResolvedValue({
      ...buildProps({
        projectId: ObjectID.generate(),
        userId,
        permissions: [Permission.ProjectOwner],
      }),
      tenantId: projectId,
    });

    const result: { thrown: unknown } = await post(RANGE);

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect(querySpy).not.toHaveBeenCalled();
  });
});
