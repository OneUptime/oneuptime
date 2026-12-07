import RunnerService from "Common/Server/Services/RunnerService";
import Runner from "Common/Models/DatabaseModels/Runner";
import FleetLogStream from "Common/Server/Utils/Fleet/FleetLogStream";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Dictionary from "Common/Types/Dictionary";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { FleetRole } from "Common/Types/Fleet/FleetRole";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  test,
} from "@jest/globals";

/*
 * ---------------------------------------------------------------------------
 * POST /heartbeat keeps the global Runner's warnings and errors (#12827).
 *
 * The global Runner sends what it logged since its last answered heartbeat
 * under CHECK_IN_LOG_LINES_FIELD (packages/Runner CheckInLogLineSender), and
 * OneUptime Health > Diagnostic Logs lists them beside the server's own. A
 * project's own Runner runs on its project's machines: what it sends is
 * never kept.
 * ---------------------------------------------------------------------------
 */

type RouterFunction = (
  req: ExpressRequest,
  res: ExpressResponse,
  next: NextFunction,
) => void | Promise<void>;

type MockRoute = {
  method: string;
  uri: string;
  middleware: RouterFunction;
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
) => (
  uri: string,
  middleware: RouterFunction,
  handlerFunction: RouterFunction,
) => void;

const registerRoute: RegisterRouteFunction = (method: string) => {
  return (
    uri: string,
    middleware: RouterFunction,
    handlerFunction: RouterFunction,
  ): void => {
    mockRoutes.push({
      method: method.toUpperCase(),
      uri,
      middleware,
      handlerFunction,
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

// Import AFTER the jest.mock calls above (they are hoisted by jest).
import RunnerIngressAPI from "../../FeatureSet/Runbook/API/RunnerIngress";
import { RunnerExpressRequest } from "../../FeatureSet/Runbook/Types/Request";

const SENT: JSONObject = {
  hostname: "oneuptime-runner-0",
  lines: [
    {
      time: "2026-12-04T11:59:00.000Z",
      level: "ERROR",
      reference: null,
      message: "Could not clone the repository: authentication failed",
      stack: null,
    },
  ],
};

function matchRoute(method: string, uri: string): MockRoute {
  const route: MockRoute | undefined = mockRoutes.find((route: MockRoute) => {
    return route.method === method.toUpperCase() && route.uri === uri;
  });

  if (!route) {
    throw new Error(`Route ${method} ${uri} was never registered`);
  }

  return route;
}

describe("POST /heartbeat keeps the global Runner's log lines", () => {
  let keepSentLines: jest.SpyInstance;

  function buildRunner(isGlobalRunner: boolean): Runner {
    return {
      id: ObjectID.generate(),
      ...(isGlobalRunner ? {} : { projectId: ObjectID.generate() }),
      name: isGlobalRunner ? "Global Runner" : "office-runner",
      isGlobalRunner,
    } as unknown as Runner;
  }

  async function postHeartbeat(
    body: JSONObject,
    isGlobalRunner: boolean,
  ): Promise<void> {
    const req: RunnerExpressRequest = {
      params: {} as Dictionary<string>,
      query: {},
      body: body,
      headers: {},
      runner: buildRunner(isGlobalRunner),
    } as unknown as RunnerExpressRequest;

    const res: ExpressResponse = {
      send: jest.fn(),
      json: jest.fn(),
      status: jest.fn().mockReturnThis(),
    } as unknown as ExpressResponse;

    const next: jest.Mock = jest.fn();

    await matchRoute("POST", "/heartbeat").handlerFunction(
      req,
      res,
      next as unknown as NextFunction,
    );

    expect(next).not.toHaveBeenCalled();
  }

  beforeAll(() => {
    mockRoutes.length = 0;
    new RunnerIngressAPI();
  });

  beforeEach(() => {
    jest.clearAllMocks();

    jest.spyOn(RunnerService, "heartbeat").mockResolvedValue(undefined);
    jest
      .spyOn(RunnerIngressAPI, "isPickedByACodeRepository")
      .mockResolvedValue(false);
    keepSentLines = jest
      .spyOn(FleetLogStream, "keepSentLines")
      .mockImplementation((): void => {
        return undefined;
      });
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a global Runner's lines are kept as the Runner's", async () => {
    await postHeartbeat(
      { agentVersion: "14.0.102", [CHECK_IN_LOG_LINES_FIELD]: SENT },
      true,
    );

    expect(keepSentLines).toHaveBeenCalledTimes(1);
    expect(keepSentLines).toHaveBeenCalledWith(FleetRole.Runner, SENT);
  });

  test("a project's own Runner's lines are never kept", async () => {
    await postHeartbeat(
      { agentVersion: "14.0.102", [CHECK_IN_LOG_LINES_FIELD]: SENT },
      false,
    );

    expect(keepSentLines).not.toHaveBeenCalled();
  });
});
