// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
// A global probe: one registered with the server's REGISTER_PROBE_KEY.
process.env["REGISTER_PROBE_KEY"] = "test-register-probe-key";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import ConfigLogLevel from "Common/Server/Types/ConfigLogLevel";
import logger from "Common/Server/Utils/Logger";
import {
  CHECK_IN_LOG_LINES_FIELD,
  CheckInLogLine,
  CheckInLogLines,
} from "Common/Types/Fleet/FleetLog";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import { HOSTNAME } from "../../Config";
import {
  checkAliveAndReport,
  readLogLinesForCheckIn,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";

/*
 * A GLOBAL PROBE'S WARNINGS AND ERRORS, SENT WITH ITS CHECK-IN (#12827).
 *
 * OneUptime Health > Diagnostic Logs lists the global probes' lines beside
 * the server's own. A probe has no Valkey, so each check-in carries what
 * it logged since the last one the server answered, under its hostname -
 * and a check-in the server did not answer sends them again with the next.
 * A project's own probe sends none: its lines stay on its project's
 * machines.
 */

const answer: (ok: boolean) => unknown = (ok: boolean): unknown => {
  return {
    isSuccess: (): boolean => {
      return ok;
    },
    statusCode: ok ? 200 : 502,
    data: {},
  };
};

// What each check-in sent of its log lines: their messages.
const sentMessages: (call: Array<unknown>) => Array<string> = (
  call: Array<unknown>,
): Array<string> => {
  const body: JSONObject = (call[0] as { data: JSONObject }).data;
  const sent: CheckInLogLines | undefined = body[CHECK_IN_LOG_LINES_FIELD] as
    | CheckInLogLines
    | undefined;

  return (sent?.lines || []).map((line: CheckInLogLine): string => {
    return line.message;
  });
};

beforeEach(() => {
  resetAliveCheckInProgress();
  LocalCache.setString(
    "PROBE",
    "PROBE_ID",
    "11111111-2222-3333-4444-555555555555",
  );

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
  jest.restoreAllMocks();
});

describe("a probe's check-in and its log lines", () => {
  test("a project's own probe sends none of its lines", () => {
    logger.error("A check of a project's private network failed.");

    expect(readLogLinesForCheckIn(false)).toEqual({});
  });

  test("a global probe's check-in carries what it logged since the last one the server answered, under its hostname", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const post = jest
      .spyOn(API, "post")
      .mockResolvedValue(answer(true) as never);

    logger.error("Could not reach https://status.example.com: ECONNREFUSED");
    logger.info("an info line is never sent");

    await checkAliveAndReport();

    const body: JSONObject = (post.mock.calls[0]![0] as { data: JSONObject })
      .data;
    const sent: CheckInLogLines = body[
      CHECK_IN_LOG_LINES_FIELD
    ] as unknown as CheckInLogLines;

    expect(sent.hostname).toBe(HOSTNAME);
    expect(sentMessages(post.mock.calls[0]!)).toContain(
      "Could not reach https://status.example.com: ECONNREFUSED",
    );
    expect(sentMessages(post.mock.calls[0]!)).not.toContain(
      "an info line is never sent",
    );

    // Answered: the next check-in does not send them again.
    await checkAliveAndReport();

    expect(sentMessages(post.mock.calls[1]!)).not.toContain(
      "Could not reach https://status.example.com: ECONNREFUSED",
    );
  });

  test("a check-in the server did not answer sends its lines again with the next", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const post = jest
      .spyOn(API, "post")
      .mockResolvedValue(answer(false) as never);

    logger.warn("A check took longer than its interval.");

    await checkAliveAndReport();
    expect(sentMessages(post.mock.calls[0]!)).toContain(
      "A check took longer than its interval.",
    );

    post.mockResolvedValue(answer(true) as never);
    await checkAliveAndReport();

    // The failed check-in's lines, and the error it logged of itself.
    expect(sentMessages(post.mock.calls[1]!)).toEqual(
      expect.arrayContaining([
        "A check took longer than its interval.",
        "Failed to send probe update to server.",
      ]),
    );
  });
});
