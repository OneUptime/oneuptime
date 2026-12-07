// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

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
import { applyRaisedLogLevel } from "Common/Server/Utils/RaisedLogLevel";
import {
  RAISED_LOG_LEVEL_ANSWER_FIELD,
  RaisedLogLevel,
  RaisedLogLevelService,
} from "Common/Types/AdminDashboard/RaisedLogLevel";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import {
  checkAliveAndReport,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";

/*
 * THE GLOBAL PROBES' RAISED LOG LEVEL (#12835), AS A PROBE TAKES IT UP.
 *
 * A master admin raises the global probes' level in OneUptime Health >
 * Diagnostic Logs, and each global probe is told at its next check-in, in
 * /alive's answer. It logs at it without a restart, back at LOG_LEVEL when
 * an answer no longer carries it - and on time when the server cannot be
 * reached.
 */

const raiseFor: (minutes: number) => RaisedLogLevel = (
  minutes: number,
): RaisedLogLevel => {
  return {
    service: RaisedLogLevelService.Probe,
    level: "DEBUG",
    raisedAt: new Date(Date.now()).toISOString(),
    until: new Date(Date.now() + minutes * 60 * 1000).toISOString(),
    raisedByUserId: null,
  };
};

const answer: (data: JSONObject | undefined, ok?: boolean) => unknown = (
  data: JSONObject | undefined,
  ok: boolean = true,
): unknown => {
  return {
    isSuccess: (): boolean => {
      return ok;
    },
    statusCode: ok ? 200 : 502,
    data,
  };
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
  applyRaisedLogLevel(null);
  jest.restoreAllMocks();
});

describe("a global probe's check-in", () => {
  test("told the raise, logs at it, and at LOG_LEVEL again when an answer no longer carries it", async () => {
    jest.spyOn(API, "post").mockResolvedValue(
      answer({
        [RAISED_LOG_LEVEL_ANSWER_FIELD]: raiseFor(15),
      } as unknown as JSONObject) as never,
    );

    await checkAliveAndReport();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);

    jest.spyOn(API, "post").mockResolvedValue(answer({}) as never);

    await checkAliveAndReport();
    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });

  test("an empty answer, as an older server gives, means LOG_LEVEL", async () => {
    jest.spyOn(API, "post").mockResolvedValue(answer(undefined) as never);

    await checkAliveAndReport();

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.INFO);
  });

  test("a check-in the server did not answer keeps the raise, to its end", async () => {
    jest.spyOn(API, "post").mockResolvedValue(
      answer({
        [RAISED_LOG_LEVEL_ANSWER_FIELD]: raiseFor(15),
      } as unknown as JSONObject) as never,
    );
    await checkAliveAndReport();

    jest
      .spyOn(API, "post")
      .mockResolvedValue(answer(undefined, false) as never);
    await checkAliveAndReport();

    expect(logger.getLogLevel()).toBe(ConfigLogLevel.DEBUG);
  });
});
