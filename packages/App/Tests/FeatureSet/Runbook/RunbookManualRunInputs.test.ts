import RunbookAPI from "../../../FeatureSet/Runbook/API/Runbook";
import RunRunbook from "../../../FeatureSet/Runbook/Services/RunRunbook";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import RunbookExecution from "Common/Models/DatabaseModels/RunbookExecution";
import CommonAPI from "Common/Server/API/CommonAPI";
import RunbookExecutionService from "Common/Server/Services/RunbookExecutionService";
import RunbookService from "Common/Server/Services/RunbookService";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Response from "Common/Server/Utils/Response";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import Permission, {
  UserTenantAccessPermission,
} from "Common/Types/Permission";
import RunbookStepType from "Common/Types/Runbook/RunbookStepType";
import UserType from "Common/Types/UserType";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type MockRoute = {
  method: string;
  uri: string;
  handlerFunction: RouterFunction;
};

type MockRouter = {
  get: jest.Mock;
  post: jest.Mock;
  put: jest.Mock;
  delete: jest.Mock;
};

const mockRoutes: Array<MockRoute> = [];

type RegisterRouteFunction = (
  method: string,
) => (uri: string, ...functions: Array<RouterFunction>) => void;

const registerRoute: RegisterRouteFunction = (method: string) => {
  return (uri: string, ...functions: Array<RouterFunction>): void => {
    mockRoutes.push({
      method: method.toUpperCase(),
      uri,
      handlerFunction: functions[functions.length - 1]!,
    });
  };
};

const mockRouter: MockRouter = {
  get: jest.fn().mockImplementation(registerRoute("get")),
  post: jest.fn().mockImplementation(registerRoute("post")),
  put: jest.fn().mockImplementation(registerRoute("put")),
  delete: jest.fn().mockImplementation(registerRoute("delete")),
};

jest.mock("Common/Server/Utils/Express", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/Express",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    default: {
      ...((actual["default"] as Record<string, unknown>) || {}),
      getRouter: (): MockRouter => {
        return mockRouter;
      },
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendJsonObjectResponse: jest.fn(),
      sendErrorResponse: jest.fn(),
      sendEmptySuccessResponse: jest.fn(),
      sendEntityResponse: jest.fn(),
    },
  };
});

jest.mock("../../../FeatureSet/Runbook/Services/RunRunbook", () => {
  return {
    __esModule: true,
    default: {
      startExecution: jest.fn(),
    },
  };
});

const PROJECT_ID: ObjectID = ObjectID.generate();
const USER_ID: ObjectID = ObjectID.generate();
const RUNBOOK_ID: ObjectID = ObjectID.generate();
const EXECUTION_ID: ObjectID = ObjectID.generate();

function makeRequest(body: JSONObject): ExpressRequest {
  const tenantPermission: UserTenantAccessPermission = {
    projectId: PROJECT_ID,
    permissions: [
      {
        permission: Permission.ProjectOwner,
        labelIds: [],
        _type: "UserPermission",
      },
    ],
    _type: "UserTenantAccessPermission",
  };

  return {
    params: { runbookId: RUNBOOK_ID.toString() },
    headers: { tenantid: PROJECT_ID.toString() },
    body,
    userType: UserType.User,
    userAuthorization: {
      userId: USER_ID,
      email: "ops@example.com",
      name: "Ops Engineer",
      isMasterAdmin: false,
      userGlobalAccessPermission: {
        projectIds: [PROJECT_ID],
        globalPermissions: [Permission.User],
        _type: "UserGlobalAccessPermission",
      },
    },
    userTenantAccessPermission: {
      [PROJECT_ID.toString()]: tenantPermission,
    },
  } as unknown as ExpressRequest;
}

describe("POST /run/:runbookId manual test inputs", () => {
  let runHandler: RouterFunction;
  let createdExecution: RunbookExecution | null = null;

  beforeAll(() => {
    new RunbookAPI();
    const route: MockRoute | undefined = mockRoutes.find((r: MockRoute) => {
      return r.method === "POST" && r.uri === "/run/:runbookId";
    });
    if (!route) {
      throw new Error("POST /run/:runbookId route not registered");
    }
    runHandler = route.handlerFunction;
  });

  beforeEach(() => {
    createdExecution = null;
    jest.clearAllMocks();

    jest
      .spyOn(CommonAPI, "getDatabaseCommonInteractionProps")
      .mockResolvedValue({
        tenantId: PROJECT_ID,
        userId: USER_ID,
        userType: UserType.User,
        userTenantAccessPermission: {
          [PROJECT_ID.toString()]: {
            projectId: PROJECT_ID,
            permissions: [
              {
                permission: Permission.ProjectOwner,
                _type: "UserPermission",
              },
            ],
            _type: "UserTenantAccessPermission",
          },
        },
      } as never);

    const runbook: Runbook = new Runbook();
    runbook._id = RUNBOOK_ID.toString();
    runbook.projectId = PROJECT_ID;
    runbook.isEnabled = true;
    runbook.steps = [
      {
        id: "s1",
        order: 0,
        type: RunbookStepType.Bash,
        title: "Echo host",
        config: { script: "echo $ONEUPTIME_INPUT_HOST" },
      },
    ];

    jest.spyOn(RunbookService, "findOneById").mockResolvedValue(runbook);

    jest
      .spyOn(RunbookExecutionService, "create")
      .mockImplementation(async (args: { data: RunbookExecution }) => {
        createdExecution = args.data;
        args.data._id = EXECUTION_ID.toString();
        return args.data;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("persists validated inputs on the created RunbookExecution", async () => {
    const req: ExpressRequest = makeRequest({
      inputs: { host: "web-1", retries: 3 },
    });
    const res: ExpressResponse = {} as ExpressResponse;
    const next: NextFunction = jest.fn();

    await runHandler(req, res, next);

    expect(next).not.toHaveBeenCalled();
    expect(createdExecution).not.toBeNull();
    expect(createdExecution?.inputs).toEqual({ host: "web-1", retries: 3 });
    expect(RunRunbook.startExecution).toHaveBeenCalledTimes(1);
    expect(Response.sendJsonObjectResponse).toHaveBeenCalledTimes(1);
  });

  test("rejects non-object inputs before creating execution or starting run", async () => {
    const req: ExpressRequest = makeRequest({
      inputs: ["not-an-object"] as unknown as JSONObject,
    });
    const res: ExpressResponse = {} as ExpressResponse;
    const next: jest.Mock = jest.fn();

    await runHandler(req, res, next);

    expect(next).toHaveBeenCalledTimes(1);
    expect(next.mock.calls[0]?.[0]).toBeInstanceOf(BadDataException);
    expect(createdExecution).toBeNull();
    expect(RunRunbook.startExecution).not.toHaveBeenCalled();
  });

  test("omits inputs when none are passed", async () => {
    const req: ExpressRequest = makeRequest({});
    const res: ExpressResponse = {} as ExpressResponse;
    const next: NextFunction = jest.fn();

    await runHandler(req, res, next);

    expect(next).not.toHaveBeenCalled();
    expect(createdExecution).not.toBeNull();
    expect(createdExecution?.inputs).toBeUndefined();
    expect(RunRunbook.startExecution).toHaveBeenCalledTimes(1);
  });
});
