/*
 * ---------------------------------------------------------------------------
 * The global Runner logs at the level a master admin raised it to (#12835).
 *
 * A master admin raises the global Runner's log level in OneUptime Health >
 * Diagnostic Logs, and the Runner is told at its next heartbeat. It logs at
 * it without a restart, at LOG_LEVEL again once an answer no longer carries
 * it, and a heartbeat the server did not answer changes nothing: the raise
 * still ends on time by itself.
 * ---------------------------------------------------------------------------
 */

jest.mock("../../Services/RunnerClient", () => {
  return {
    __esModule: true,
    default: { heartbeat: jest.fn(), disconnect: jest.fn() },
  };
});

jest.mock("../../Services/RegisterRunner", () => {
  return {
    __esModule: true,
    default: { registerRunner: jest.fn(), tryRegisterRunner: jest.fn() },
  };
});

import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger from "Common/Server/Utils/Logger";
import { applyRaisedLogLevel } from "Common/Server/Utils/RaisedLogLevel";
import {
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import { HeartbeatLoop } from "../../Jobs/Heartbeat";
import AgentClient from "../../Services/RunnerClient";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import KubernetesAgentMode from "../../Utils/KubernetesAgentMode";

const heartbeat: jest.Mock = AgentClient.heartbeat as jest.Mock;

const raiseFor: (minutes: number) => RaisedLogLevel = (
  minutes: number,
): RaisedLogLevel => {
  return {
    service: RaisedLogLevelService.Runner,
    level: "DEBUG",
    raisedAt: new Date(Date.now()).toISOString(),
    until: new Date(Date.now() + minutes * 60 * 1000).toISOString(),
    raisedByUserId: null,
  };
};

beforeEach(() => {
  heartbeat.mockReset();
  jest.spyOn(KubernetesAgentMode, "isActive").mockReturnValue(false);

  for (const method of ["info", "debug", "warn", "error"] as const) {
    jest.spyOn(console, method).mockImplementation((): void => {
      return undefined;
    });
  }

  jest
    .spyOn(logger, "getConfiguredLogLevel")
    .mockReturnValue(ConfigLogLevel.INFO);
});

afterEach(() => {
  applyRaisedLogLevel(null);
  GlobalRunnerMode.reset();
  jest.restoreAllMocks();
});

describe("the global Runner's heartbeat", () => {
  test("told the raise, logs at it, and at LOG_LEVEL again when an answer no longer carries it", async () => {
    heartbeat.mockResolvedValue({
      ok: true,
      statusCode: 200,
      isGlobalRunner: true,
      raisedLogLevel: raiseFor(15),
    });

    await new HeartbeatLoop().tick();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);

    heartbeat.mockResolvedValue({
      ok: true,
      statusCode: 200,
      isGlobalRunner: true,
    });

    await new HeartbeatLoop().tick();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });

  test("a heartbeat the server rejected keeps the raise, to its end", async () => {
    heartbeat.mockResolvedValue({
      ok: true,
      statusCode: 200,
      isGlobalRunner: true,
      raisedLogLevel: raiseFor(15),
    });
    await new HeartbeatLoop().tick();

    heartbeat.mockResolvedValue({ ok: false, statusCode: 502 });
    await new HeartbeatLoop().tick();

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
  });

  test("an answer from an older server, saying nothing of it, means LOG_LEVEL", async () => {
    heartbeat.mockResolvedValue({ ok: true, statusCode: 200 });

    await new HeartbeatLoop().tick();

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });
});
