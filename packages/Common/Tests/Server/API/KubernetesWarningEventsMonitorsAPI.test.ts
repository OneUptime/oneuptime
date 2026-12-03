import CommonAPI from "../../../Server/API/CommonAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import KubernetesWarningEventsMonitorsQuery, {
  KubernetesWarningEventsMonitor,
} from "../../../Server/Utils/Monitor/KubernetesWarningEventsMonitorsQuery";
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
  KUBERNETES_WARNING_EVENTS_MONITORS_PATH,
  MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH,
} from "../../../Types/Monitor/KubernetesWarningEventsMonitors";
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
 * POST /monitor/kubernetes-warning-events-monitors (#12433)
 *
 * The Logs monitors that raise alerts on a cluster's Warning events. A
 * cluster's Events page read every Logs monitor of the project, with all
 * of its steps, and matched them in the browser; it sends the cluster's
 * identifier here now, and the server answers the matches' ids and names
 * (KubernetesWarningEventsMonitorsQuery, which has its own suite, and a
 * Postgres one). Held here: who may ask, what is read off the request, and
 * the answer's shape.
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

const ROUTE: string = `/monitor${KUBERNETES_WARNING_EVENTS_MONITORS_PATH}`;
const CLUSTER: string = "aks-prod-westeurope";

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

describe("POST /monitor/kubernetes-warning-events-monitors", () => {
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
      .spyOn(KubernetesWarningEventsMonitorsQuery, "findMonitors")
      .mockResolvedValue([]);

    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectMonitor],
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

  test("answers each monitor that alerts, by id and name, in the query's order, uncached - asked with the member's own props", async () => {
    const first: KubernetesWarningEventsMonitor = {
      id: ObjectID.generate(),
      name: "All warnings",
    };
    const second: KubernetesWarningEventsMonitor = {
      id: ObjectID.generate(),
      name: "OOM kills",
    };
    querySpy.mockResolvedValue([first, second]);

    const result: { thrown: unknown } = await post({
      clusterIdentifier: CLUSTER,
    });

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      props: expect.objectContaining({ userId, tenantId: projectId }),
      clusterIdentifier: CLUSTER,
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual({
      monitors: [
        { _id: first.id.toString(), name: "All warnings" },
        { _id: second.id.toString(), name: "OOM kills" },
      ],
    });
  });

  test("none alerts: an empty list", async () => {
    const result: { thrown: unknown } = await post({
      clusterIdentifier: CLUSTER,
    });

    expect(result.thrown).toBeUndefined();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual({ monitors: [] });
  });

  test("a member who may not read monitors is refused before anything is read", async () => {
    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectIncident],
      }),
    );

    const result: { thrown: unknown } = await post({
      clusterIdentifier: CLUSTER,
    });

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((result.thrown as Error).message).toBe(
      "You do not have permission to read this project's monitors.",
    );
    expect(querySpy).not.toHaveBeenCalled();
  });

  test.each([
    ["no body", undefined],
    ["no cluster", {}],
    ["an empty cluster", { clusterIdentifier: "" }],
    ["a cluster that is not a string", { clusterIdentifier: 42 }],
    [
      "a cluster longer than any",
      {
        clusterIdentifier: "c".repeat(
          MAX_KUBERNETES_CLUSTER_IDENTIFIER_LENGTH + 1,
        ),
      },
    ],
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

    const result: { thrown: unknown } = await post({
      clusterIdentifier: CLUSTER,
    });

    expect(result.thrown).toBeDefined();
    expect(querySpy).not.toHaveBeenCalled();
  });
});
