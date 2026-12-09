/*
 * ---------------------------------------------------------------------------
 * The Runner half of the heartbeat's log lines (#12827).
 *
 * The server reads a global Runner's warnings and errors off POST
 * /heartbeat under CHECK_IN_LOG_LINES_FIELD (App's RunnerIngress keeps
 * them for OneUptime Health > Diagnostic Logs), so the client puts what
 * CheckInLogLineSender.read gave at the top of the body - and nothing at
 * all when it was given none.
 * ---------------------------------------------------------------------------
 */

import { CHECK_IN_LOG_LINES_FIELD } from "Common/Types/Fleet/FleetLog";
import { JSONObject } from "Common/Types/JSON";

type PostMock = jest.Mock;

const post: PostMock = jest.fn();

// RunnerClient builds its axios instance at module load.
jest.mock("axios", () => {
  return {
    __esModule: true,
    default: {
      // RunnerClient routes each request with an interceptor (#10442).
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

import AgentClient from "../../Services/RunnerClient";

function lastPostBody(): JSONObject {
  expect(post).toHaveBeenCalled();

  const calls: Array<Array<unknown>> = post.mock.calls as Array<Array<unknown>>;

  return calls[calls.length - 1]![1] as JSONObject;
}

describe("RunnerClient.heartbeat carries a global Runner's log lines", () => {
  beforeEach(() => {
    post.mockReset();
    post.mockResolvedValue({ status: 200, data: {} });
  });

  test("under the field the server reads, beside the rest of the heartbeat", async () => {
    const sent: JSONObject = {
      hostname: "oneuptime-runner-0",
      lines: [
        {
          time: "2026-12-04T11:59:00.000Z",
          level: "WARN",
          reference: null,
          message: "A runbook step took longer than its timeout.",
          stack: null,
        },
      ],
    };

    await AgentClient.heartbeat({
      agentVersion: "14.0.102",
      logLines: { [CHECK_IN_LOG_LINES_FIELD]: sent },
    });

    expect(post.mock.calls[0]![0]).toBe("/heartbeat");
    expect(lastPostBody()[CHECK_IN_LOG_LINES_FIELD]).toEqual(sent);
    expect(lastPostBody()["agentVersion"]).toBe("14.0.102");
    expect(Object.keys(lastPostBody())).not.toContain("logLines");
  });

  test("nothing at all when it has none to send", async () => {
    await AgentClient.heartbeat({ agentVersion: "14.0.102", logLines: {} });
    await AgentClient.heartbeat({ agentVersion: "14.0.102" });

    for (const call of post.mock.calls as Array<Array<unknown>>) {
      expect(Object.keys(call[1] as JSONObject)).not.toContain(
        CHECK_IN_LOG_LINES_FIELD,
      );
    }
  });
});
