/*
 * ---------------------------------------------------------------------------
 * The global Runner's raised log level, as its heartbeat answer carries it
 * (#12835).
 *
 * While a master admin has raised the global Runner's log level, the
 * server's heartbeat answer says to what and until when. The client hands
 * that on as it came; an answer without it, from an older server or with
 * nothing raised, hands on nothing, and one it cannot read is not taken.
 *
 * axios is mocked at module load (RunnerClient builds its instance then).
 * ---------------------------------------------------------------------------
 */

type PostMock = jest.Mock;

const post: PostMock = jest.fn();

jest.mock("axios", () => {
  return {
    __esModule: true,
    default: {
      create: (): {
        post: PostMock;
        interceptors: { request: { use: () => number } };
      } => {
        return {
          post,
          interceptors: {
            request: {
              use: (): number => {
                return 0;
              },
            },
          },
        };
      },
    },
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

import {
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import AgentClient, { HeartbeatResult } from "../../Services/RunnerClient";
import KubernetesAgentMode from "../../Utils/KubernetesAgentMode";

const RAISE: RaisedLogLevel = {
  service: RaisedLogLevelService.Runner,
  level: "DEBUG",
  raisedAt: "2026-12-04T10:00:00.000Z",
  until: "2026-12-04T10:15:00.000Z",
  raisedByUserId: null,
};

beforeEach(() => {
  post.mockReset();
  jest.spyOn(KubernetesAgentMode, "isActive").mockReturnValue(false);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the heartbeat answer's raised log level", () => {
  test("is handed on as the server said it", async () => {
    post.mockResolvedValue({
      status: 200,
      data: { status: "ok", isGlobalRunner: true, raisedLogLevel: RAISE },
    });

    const result: HeartbeatResult = await AgentClient.heartbeat({});

    expect(result.ok).toBe(true);
    expect(result.raisedLogLevel).toEqual(RAISE);
  });

  test("is not there when the server says none", async () => {
    post.mockResolvedValue({
      status: 200,
      data: { status: "ok", isGlobalRunner: true },
    });

    expect(await AgentClient.heartbeat({})).not.toHaveProperty(
      "raisedLogLevel",
    );
  });

  test.each([
    ["a level no raise takes", { ...RAISE, level: "TRACE" }],
    [
      "one longer than 4 hours",
      { ...RAISE, until: "2026-12-04T15:00:00.000Z" },
    ],
    ["no end", { ...RAISE, until: "soon" }],
    ["not an object", "DEBUG"],
  ])(
    "one it cannot read, %s, is not taken",
    async (_name: string, raisedLogLevel: unknown) => {
      post.mockResolvedValue({
        status: 200,
        data: { status: "ok", isGlobalRunner: true, raisedLogLevel },
      });

      expect(await AgentClient.heartbeat({})).not.toHaveProperty(
        "raisedLogLevel",
      );
    },
  );
});
