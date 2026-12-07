import CommonAPI from "../../../Server/API/CommonAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import MonitorSeriesOpenRecordsQuery from "../../../Server/Utils/Monitor/MonitorSeriesOpenRecordsQuery";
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
  MAX_SERIES_OPEN_RECORDS_FINGERPRINTS,
  MONITOR_SERIES_OPEN_RECORDS_PATH,
} from "../../../Types/Monitor/MonitorSeriesOpenRecords";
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
 * POST /monitor/series-open-records (#12680)
 *
 * The open incidents or alerts of the series a grouped monitor's Series
 * card lists, each with the listed series it is open for - a record that
 * stands for many of them included (MonitorSeriesOpenRecordsQuery, which
 * has its own suite, and a Postgres one). Held here: who may ask, what is
 * read off the request, and the answer's shape.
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

const ROUTE: string = `/monitor${MONITOR_SERIES_OPEN_RECORDS_PATH}`;
const MONITOR_ID: string = "12680000-0000-4000-8000-0000000000a1";
const RECORD_ID: string = "12680000-0000-4000-8000-0000000000d1";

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

describe("POST /monitor/series-open-records", () => {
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
      .spyOn(MonitorSeriesOpenRecordsQuery, "findOpenRecords")
      .mockResolvedValue([]);

    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectIncident],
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

  test("answers each open record with the listed series it is open for, uncached - read with the member's own props", async () => {
    querySpy.mockResolvedValue([
      { _id: RECORD_ID, number: "INC-7", fingerprints: ["pod-51", "pod-52"] },
    ]);

    const result: { thrown: unknown } = await post({
      monitorId: MONITOR_ID,
      kind: "Incident",
      fingerprints: ["pod-1", "pod-51", "pod-52"],
    });

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      props: expect.objectContaining({ userId, tenantId: projectId }),
      request: {
        monitorId: new ObjectID(MONITOR_ID),
        kind: "Incident",
        fingerprints: ["pod-1", "pod-51", "pod-52"],
      },
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();
    expect(
      (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
        .calls[0]![2] as JSONObject,
    ).toEqual({
      records: [
        { _id: RECORD_ID, number: "INC-7", fingerprints: ["pod-51", "pod-52"] },
      ],
    });
  });

  test("a member who reads incidents and not alerts is refused the alerts before anything is read", async () => {
    const result: { thrown: unknown } = await post({
      monitorId: MONITOR_ID,
      kind: "Alert",
      fingerprints: ["pod-1"],
    });

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((result.thrown as Error).message).toBe(
      "You do not have permission to read this project's alerts.",
    );
    expect(querySpy).not.toHaveBeenCalled();
  });

  test("a member who reads alerts and not incidents is refused the incidents, and answered the alerts", async () => {
    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadAlert],
      }),
    );

    const refused: { thrown: unknown } = await post({
      monitorId: MONITOR_ID,
      kind: "Incident",
      fingerprints: ["pod-1"],
    });

    expect(refused.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((refused.thrown as Error).message).toBe(
      "You do not have permission to read this project's incidents.",
    );
    expect(querySpy).not.toHaveBeenCalled();

    const answered: { thrown: unknown } = await post({
      monitorId: MONITOR_ID,
      kind: "Alert",
      fingerprints: ["pod-1"],
    });

    expect(answered.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledTimes(1);
  });

  test("a server admin is answered for the project the request names", async () => {
    propsSpy.mockResolvedValue({
      tenantId: projectId,
      userId,
      userType: UserType.User,
      isMasterAdmin: true,
    });

    const result: { thrown: unknown } = await post({
      monitorId: MONITOR_ID,
      kind: "Alert",
      fingerprints: ["pod-1"],
    });

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectId }),
    );
  });

  test.each([
    ["no body", undefined],
    ["no monitor", { kind: "Incident", fingerprints: ["pod-1"] }],
    [
      "a kind that is neither",
      { monitorId: MONITOR_ID, kind: "Monitor", fingerprints: ["pod-1"] },
    ],
    [
      "more series than any card lists",
      {
        monitorId: MONITOR_ID,
        kind: "Incident",
        fingerprints: Array.from(
          { length: MAX_SERIES_OPEN_RECORDS_FINGERPRINTS + 1 },
          (_: unknown, index: number): string => {
            return `pod-${index}`;
          },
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
      monitorId: MONITOR_ID,
      kind: "Incident",
      fingerprints: ["pod-1"],
    });

    expect(result.thrown).toBeDefined();
    expect(querySpy).not.toHaveBeenCalled();
  });
});
