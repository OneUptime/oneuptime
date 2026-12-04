/*
 * WHAT A SERVER MONITOR'S AGENT IS TOLD TO LOOK FOR (#12655).
 *
 * The agent details at most 100 processes in a report. So that a process
 * filter does not read a process outside those as stopped, OneUptime's
 * answer to the agent's key check - which it asks when it starts, and every
 * 5 minutes after - names what the monitor's process filters look for, and
 * the agent looks for those among every process.
 *
 * The route's own handler is driven off the router's stack; the services
 * and the response are mocked at their module boundary, and the monitor's
 * steps come back through the column's transformer, as the database gives
 * them.
 */

jest.mock(
  "../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: {
        addServerMonitorIngestJob: jest.fn(),
      },
    };
  },
);

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return {
    __esModule: true,
    default: {
      monitorResource: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findOneBy: jest.fn(),
      // The key's lookup, by its value, through findOneBy above (#9012).
      findOneByPresentedKey: (
        jest.requireActual("./Helpers/PresentedKeyByValue") as {
          default: unknown;
        }
      ).default,
      getEnabledMonitorQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      getActiveProjectStatusQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: {
      sendEmptySuccessResponse: jest.fn(),
      sendJsonObjectResponse: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      trace: jest.fn(),
    },
  };
});

import ServerMonitorAPI from "../../FeatureSet/Telemetry/API/ServerMonitorIngest/ServerMonitor";
import MonitorService from "Common/Server/Services/MonitorService";
import Response from "Common/Server/Utils/Response";
import { ExpressRouter, RequestHandler } from "Common/Server/Utils/Express";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { JSONObject } from "Common/Types/JSON";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorStepsColumnTransformer from "Common/Types/Monitor/MonitorStepsColumnTransformer";
import { beforeEach, describe, expect, jest, test } from "@jest/globals";

const SECRET_KEY: string = "b1946ac9-2492-4b0f-9b2f-ee9b6cbe36ba";
const MONITOR_ID: string = "8f14e45f-ceea-467a-9575-1b0d0d3e7a9c";
const VERIFY_PATH: string = "/server-monitor/secret-key/verify/:secretkey";

const findOneBy: jest.Mock = MonitorService.findOneBy as unknown as jest.Mock;
const sendJsonObjectResponse: jest.Mock =
  Response.sendJsonObjectResponse as unknown as jest.Mock;

// Express 4 keeps these on each stack layer; its typings leave them out.
interface RouteLayer {
  route?:
    | {
        path: string;
        methods: Record<string, boolean>;
        stack: Array<{ handle: RequestHandler }>;
      }
    | undefined;
}

// The route's own handler: the last one in its stack.
function handlerFor(
  router: ExpressRouter,
  method: string,
  path: string,
): RequestHandler {
  const layers: Array<RouteLayer> = (
    router as unknown as { stack: Array<RouteLayer> }
  ).stack;

  const layer: RouteLayer | undefined = layers.find((candidate: RouteLayer) => {
    return (
      candidate.route?.path === path &&
      Boolean(candidate.route.methods[method.toLowerCase()])
    );
  });

  if (!layer?.route) {
    throw new Error(`${method} ${path} is not registered`);
  }

  return layer.route.stack[layer.route.stack.length - 1]!.handle;
}

function filter(checkOn: CheckOn, value: string | number): CriteriaFilter {
  return { checkOn: checkOn, filterType: FilterType.IsNotExecuting, value };
}

function criteria(input: {
  filters: Array<CriteriaFilter>;
  recoveryFilters?: Array<CriteriaFilter> | undefined;
  isEnabled?: boolean | undefined;
}): MonitorCriteriaInstance {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data!,
    filters: input.filters,
    recoveryFilters: input.recoveryFilters,
    isEnabled: input.isEnabled ?? true,
  };
  return instance;
}

// A monitor with these criteria, read back as the database gives it.
function monitorWith(...instances: Array<MonitorCriteriaInstance>): Monitor {
  const monitorCriteria: MonitorCriteria = new MonitorCriteria();
  monitorCriteria.data = { monitorCriteriaInstanceArray: instances };

  const step: MonitorStep = new MonitorStep();
  step.setMonitorCriteria(monitorCriteria);

  const steps: MonitorSteps = new MonitorSteps();
  steps.setMonitorStepsInstanceArray([step]);

  const monitor: Monitor = new Monitor();
  monitor._id = MONITOR_ID;
  monitor.monitorSteps = MonitorStepsColumnTransformer.from(
    JSON.parse(JSON.stringify(MonitorStepsColumnTransformer.to(steps))),
  ) as MonitorSteps;
  return monitor;
}

async function verify(): Promise<jest.Mock> {
  const next: jest.Mock = jest.fn() as unknown as jest.Mock;

  await (
    handlerFor(ServerMonitorAPI, "GET", VERIFY_PATH) as unknown as (
      ...args: Array<unknown>
    ) => Promise<void>
  )({ params: { secretkey: SECRET_KEY }, headers: {} }, {}, next);

  return next;
}

function answer(): JSONObject {
  expect(sendJsonObjectResponse).toHaveBeenCalledTimes(1);
  return sendJsonObjectResponse.mock.calls[0]![2] as JSONObject;
}

beforeEach(() => {
  jest.clearAllMocks();
});

describe("GET /server-monitor/secret-key/verify/:secretkey: what the agent is told to look for", () => {
  test("names what the process filters of the monitor's criteria that are on name, recovery filters included", async () => {
    findOneBy.mockResolvedValue(
      monitorWith(
        criteria({
          filters: [
            filter(CheckOn.ServerProcessName, "Nginx"),
            filter(CheckOn.CPUUsagePercent, 90),
          ],
          recoveryFilters: [
            filter(CheckOn.ServerProcessCommand, "node app.js"),
          ],
        }),
        criteria({
          filters: [filter(CheckOn.ServerProcessPID, 4321)],
        }),
        criteria({
          filters: [filter(CheckOn.ServerProcessName, "cron")],
          isEnabled: false,
        }),
      ) as never,
    );

    const next: jest.Mock = await verify();

    expect(next).not.toHaveBeenCalled();
    expect(answer()).toEqual({
      watchedProcesses: {
        names: ["nginx"],
        commands: ["node app.js"],
        pids: ["4321"],
      },
    });
    // The steps are read with the monitor, to be named.
    expect(
      (findOneBy.mock.calls[0]![0] as { select: JSONObject }).select,
    ).toMatchObject({ _id: true, monitorSteps: true });
  });

  test("names nothing for a monitor without process filters", async () => {
    findOneBy.mockResolvedValue(
      monitorWith(
        criteria({ filters: [filter(CheckOn.CPUUsagePercent, 90)] }),
      ) as never,
    );

    await verify();

    expect(answer()).toEqual({
      watchedProcesses: { names: [], commands: [], pids: [] },
    });
  });

  test("a key no monitor has is refused, and nothing is named", async () => {
    findOneBy.mockResolvedValue(null as never);

    const next: jest.Mock = await verify();

    expect(next).toHaveBeenCalledTimes(1);
    expect(sendJsonObjectResponse).not.toHaveBeenCalled();
  });
});
