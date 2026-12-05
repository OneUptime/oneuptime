import CommonAPI from "../../../Server/API/CommonAPI";
import MonitorAPI from "../../../Server/API/MonitorAPI";
import UserMiddleware from "../../../Server/Middleware/UserAuthorization";
import HostServiceMonitorsQuery from "../../../Server/Utils/Monitor/HostServiceMonitorsQuery";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "../../../Server/Utils/Express";
import Response from "../../../Server/Utils/Response";
import { mockRouter } from "./Helpers";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import Color from "../../../Types/Color";
import Dictionary from "../../../Types/Dictionary";
import BadDataException from "../../../Types/Exception/BadDataException";
import NotAuthorizedException from "../../../Types/Exception/NotAuthorizedException";
import { JSONObject } from "../../../Types/JSON";
import {
  HOST_SERVICE_MONITORS_PATH,
  HostServiceKind,
  HostServiceMonitorSubject,
  MAX_HOST_SERVICE_SUBJECT_LENGTH,
  readHostServiceMonitorsAnswer,
} from "../../../Types/Monitor/HostServiceMonitors";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import Permission, {
  UserPermission,
  UserTenantAccessPermission,
} from "../../../Types/Permission";
import UserType from "../../../Types/UserType";
import { HostServiceMonitorMatch } from "../../../Utils/Monitor/HostServiceMonitorMatch";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * POST /monitor/host-service-monitors (#12433)
 *
 * The monitors that watch a service on a host. A Windows service's or a
 * systemd unit's page read every Host and Metrics monitor of the project,
 * with all of its steps, and matched them in the browser; it sends the
 * service and its host here now, and the server answers the matches
 * without their steps (HostServiceMonitorsQuery, which has its own suite,
 * and a Postgres one). Held here: who may ask, what is read off the
 * request, and the answer's shape.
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

const ROUTE: string = `/monitor${HOST_SERVICE_MONITORS_PATH}`;
const HOST_ID: string = "12433000-0000-4000-8000-0000000000a1";

const SPOOLER: HostServiceMonitorSubject = {
  kind: HostServiceKind.WindowsService,
  serviceName: "Spooler",
  hostId: HOST_ID,
  hostIdentifier: "web-01",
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

// A monitor as the query reads it: steps, status and pause flags.
function monitorAsRead(data: {
  name: string;
  isDisabled?: boolean | undefined;
}): Monitor {
  const monitor: Monitor = new Monitor();
  monitor._id = ObjectID.generate().toString();
  monitor.name = data.name;
  monitor.monitorType = MonitorType.Host;
  monitor.monitorSteps = new MonitorSteps();
  monitor.isArchived = false;
  monitor.disableActiveMonitoring = data.isDisabled ?? false;

  const status: MonitorStatus = new MonitorStatus();
  status.name = "Operational";
  status.color = new Color("#22c55e");
  monitor.currentMonitorStatus = status;

  return monitor;
}

function answered(): JSONObject {
  return (Response.sendJsonObjectResponse as unknown as jest.Mock).mock
    .calls[0]![2] as JSONObject;
}

describe("POST /monitor/host-service-monitors", () => {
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
      .spyOn(HostServiceMonitorsQuery, "findMonitors")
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

  test("answers each monitor that watches the service, in the query's order, uncached, without its steps - asked with the member's own props", async () => {
    const named: Monitor = monitorAsRead({ name: "Spooler on web-01" });
    const unsure: Monitor = monitorAsRead({
      name: "Spooler, started automatically",
      isDisabled: true,
    });
    const matches: Array<HostServiceMonitorMatch> = [
      { monitor: named, isForThisService: true },
      {
        monitor: unsure,
        isForThisService: false,
        doubt: { uncertainLabels: ["startup_mode"] },
      },
    ];
    querySpy.mockResolvedValue(matches);

    const result: { thrown: unknown } = await post(SPOOLER);

    expect(result.thrown).toBeUndefined();
    expect(querySpy).toHaveBeenCalledWith({
      projectId,
      props: expect.objectContaining({ userId, tenantId: projectId }),
      subject: SPOOLER,
    });
    expect(Response.setNoCacheHeaders).toHaveBeenCalled();

    const answer: JSONObject = answered();
    const entries: Array<JSONObject> = answer["matches"] as Array<JSONObject>;

    expect(entries).toHaveLength(2);
    expect(entries[0]).toEqual({
      monitor: expect.objectContaining({
        _id: named._id,
        name: "Spooler on web-01",
        disableActiveMonitoring: false,
      }),
      isForThisService: true,
    });
    expect(entries[1]).toEqual({
      monitor: expect.objectContaining({
        _id: unsure._id,
        name: "Spooler, started automatically",
        disableActiveMonitoring: true,
      }),
      isForThisService: false,
      doubt: { uncertainLabels: ["startup_mode"] },
    });

    // The steps were read to match, and stay on the server.
    for (const entry of entries) {
      expect(entry["monitor"] as JSONObject).not.toHaveProperty("monitorSteps");
    }

    // The page reads the status as the list route would have written it.
    expect(readHostServiceMonitorsAnswer(answer)).toHaveLength(2);
    expect(
      (entries[0]!["monitor"] as JSONObject)["currentMonitorStatus"],
    ).toEqual(
      expect.objectContaining({
        name: "Operational",
        color: { _type: "Color", value: "#22c55e" },
      }),
    );
  });

  test("none watches it: an empty list", async () => {
    const result: { thrown: unknown } = await post(SPOOLER);

    expect(result.thrown).toBeUndefined();
    expect(answered()).toEqual({ matches: [] });
  });

  test("a member who may not read monitors is refused before anything is read", async () => {
    propsSpy.mockResolvedValue(
      buildProps({
        projectId,
        userId,
        permissions: [Permission.ReadProjectIncident],
      }),
    );

    const result: { thrown: unknown } = await post(SPOOLER);

    expect(result.thrown).toBeInstanceOf(NotAuthorizedException);
    expect((result.thrown as Error).message).toBe(
      "You do not have permission to read this project's monitors.",
    );
    expect(querySpy).not.toHaveBeenCalled();
  });

  test.each([
    ["no body", undefined],
    ["a list", [SPOOLER]],
    ["no kind", { ...SPOOLER, kind: undefined }],
    ["a kind there is not", { ...SPOOLER, kind: "MacService" }],
    ["no service", { ...SPOOLER, serviceName: "" }],
    ["a service that is not a string", { ...SPOOLER, serviceName: 7 }],
    [
      "a service longer than any",
      {
        ...SPOOLER,
        serviceName: "s".repeat(MAX_HOST_SERVICE_SUBJECT_LENGTH + 1),
      },
    ],
    ["no host", { ...SPOOLER, hostId: undefined }],
    ["a host id that is not one", { ...SPOOLER, hostId: "web-01" }],
    ["no host name", { ...SPOOLER, hostIdentifier: undefined }],
    [
      "a host name longer than any",
      {
        ...SPOOLER,
        hostIdentifier: "h".repeat(MAX_HOST_SERVICE_SUBJECT_LENGTH + 1),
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

  test("only what names the service is read off the request", async () => {
    await post({ ...SPOOLER, projectId: ObjectID.generate().toString() });

    expect(querySpy).toHaveBeenCalledWith(
      expect.objectContaining({ projectId, subject: SPOOLER }),
    );
  });

  test("no tenant: refused as not a member, nothing read", async () => {
    propsSpy.mockResolvedValue({ userId, userType: UserType.User });

    const result: { thrown: unknown } = await post(SPOOLER);

    expect(result.thrown).toBeDefined();
    expect(querySpy).not.toHaveBeenCalled();
  });
});
