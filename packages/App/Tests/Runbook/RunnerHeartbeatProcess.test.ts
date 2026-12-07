import RunnerService from "Common/Server/Services/RunnerService";
import Runner from "Common/Models/DatabaseModels/Runner";
import FleetProcessRegistry from "Common/Server/Utils/Fleet/FleetProcessRegistry";
import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import Dictionary from "Common/Types/Dictionary";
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
 * POST /heartbeat lists the global Runner among the running OneUptime
 * processes (#12796).
 *
 * Its heartbeat says its host (hostInfo.hostname) and its release
 * (agentVersion): OneUptime Health > Support Bundle and the support bundle
 * list it beside the server's own processes, and say when it runs another
 * release. A project's own Runner runs on its project's machines and is
 * never listed.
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

function matchRoute(method: string, uri: string): MockRoute {
  const route: MockRoute | undefined = mockRoutes.find((route: MockRoute) => {
    return route.method === method.toUpperCase() && route.uri === uri;
  });

  if (!route) {
    throw new Error(`Route ${method} ${uri} was never registered`);
  }

  return route;
}

describe("POST /heartbeat lists the global Runner among the running processes", () => {
  let record: jest.SpyInstance;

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
    record = jest
      .spyOn(FleetProcessRegistry, "record")
      .mockResolvedValue(undefined);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a global Runner is listed under its host, with its release", async () => {
    await postHeartbeat(
      {
        agentVersion: "14.0.102",
        hostInfo: { hostname: "oneuptime-runner-0", platform: "linux" },
      },
      true,
    );

    expect(record).toHaveBeenCalledTimes(1);
    expect(record).toHaveBeenCalledWith({
      role: FleetRole.Runner,
      hostname: "oneuptime-runner-0",
      version: "14.0.102",
    });
  });

  test("a heartbeat that names no host lists nothing", async () => {
    await postHeartbeat({ agentVersion: "14.0.102" }, true);
    await postHeartbeat(
      { agentVersion: "14.0.102", hostInfo: { hostname: 42 } },
      true,
    );

    expect(record).not.toHaveBeenCalled();
  });

  test("a project's own Runner is never listed", async () => {
    await postHeartbeat(
      {
        agentVersion: "14.0.102",
        hostInfo: { hostname: "office-runner-host" },
      },
      false,
    );

    expect(record).not.toHaveBeenCalled();
  });
});
