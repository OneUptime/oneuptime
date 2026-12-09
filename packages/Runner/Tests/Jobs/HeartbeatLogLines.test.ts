/*
 * ---------------------------------------------------------------------------
 * A global Runner's warnings and errors ride on its heartbeat (#12827).
 *
 * OneUptime Health > Diagnostic Logs lists the global Runner's lines beside
 * the server's own. The Runner has no Valkey, so each heartbeat carries
 * what it logged since the last one the server answered - and one the
 * server did not answer leaves them for the next. A project's own Runner
 * sends none: its lines stay on its project's machines.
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

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
      debug: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Fleet/CheckInLogLineSender", () => {
  return {
    __esModule: true,
    default: { read: jest.fn(), markSent: jest.fn() },
  };
});

import os from "os";
import { HeartbeatLoop } from "../../Jobs/Heartbeat";
import AgentClient from "../../Services/RunnerClient";
import GlobalRunnerMode from "../../Utils/GlobalRunnerMode";
import KubernetesAgentMode from "../../Utils/KubernetesAgentMode";
import CheckInLogLineSender from "Common/Server/Utils/Fleet/CheckInLogLineSender";
import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { JSONObject } from "Common/Types/JSON";

const heartbeat: jest.Mock = AgentClient.heartbeat as jest.Mock;
const read: jest.Mock = CheckInLogLineSender.read as jest.Mock;
const markSent: jest.Mock = CheckInLogLineSender.markSent as jest.Mock;

const LOG_LINES: JSONObject = {
  [CHECK_IN_LOG_LINES_FIELD]: {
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
  },
};

function sentBodies(): Array<JSONObject> {
  return heartbeat.mock.calls.map((call: Array<unknown>): JSONObject => {
    return call[0] as JSONObject;
  });
}

beforeEach(() => {
  heartbeat.mockReset();
  heartbeat.mockResolvedValue({ ok: true, statusCode: 200 });
  read.mockReset();
  read.mockReturnValue(LOG_LINES);
  markSent.mockReset();
  jest.spyOn(KubernetesAgentMode, "isActive").mockReturnValue(false);
});

afterEach(() => {
  GlobalRunnerMode.reset();
  jest.restoreAllMocks();
});

describe("the heartbeat and the Runner's log lines", () => {
  test("a global Runner sends its lines, under its host's name, and marks them sent once the server answered", async () => {
    GlobalRunnerMode.setFromServer(true);
    heartbeat.mockResolvedValue({
      ok: true,
      statusCode: 200,
      isGlobalRunner: true,
    });

    await new HeartbeatLoop().tick();

    expect(read).toHaveBeenCalledWith(os.hostname());
    expect(sentBodies()[0]!["logLines"]).toEqual(LOG_LINES);
    expect(markSent).toHaveBeenCalledTimes(1);
  });

  test("a heartbeat the server refused leaves them for the next", async () => {
    GlobalRunnerMode.setFromServer(true);
    heartbeat.mockResolvedValue({ ok: false, statusCode: 502 });

    await new HeartbeatLoop().tick();

    expect(sentBodies()[0]!["logLines"]).toEqual(LOG_LINES);
    expect(markSent).not.toHaveBeenCalled();
  });

  test("a project's own Runner sends none", async () => {
    await new HeartbeatLoop().tick();

    expect(read).not.toHaveBeenCalled();
    expect(Object.keys(sentBodies()[0]!)).not.toContain("logLines");
  });
});
