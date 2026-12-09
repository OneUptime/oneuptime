// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
process.env["PROBE_SEND_RECENT_LOGS"] = "false";

import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { JSONObject } from "Common/Types/JSON";
import API from "Common/Utils/API";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger from "Common/Server/Utils/Logger";
import { PROBE_RECENT_PROBLEMS_FIELD } from "Common/Types/Probe/ProbeRecentProblems";
import { PROBE_SEND_RECENT_LOGS } from "../../Config";
import { ProbeRequestStallPhase } from "../../Utils/ProbeApiDiagnostics";
import ProbeRecentProblems from "../../Utils/ProbeRecentProblems";
import {
  checkAliveAndReport,
  readRecentProblemsForCheckIn,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";

/*
 * PROBE_SEND_RECENT_LOGS=false: NOTHING OF IT IS SENT (#12964).
 *
 * The probe still logs its warnings and errors, its disconnections and its
 * startup settings to its own log; its check-ins carry none of them.
 */

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a probe started with PROBE_SEND_RECENT_LOGS=false", () => {
  test("reads the setting", () => {
    expect(PROBE_SEND_RECENT_LOGS).toBe(false);
  });

  test("sends no recent problems, startup settings or disconnections with its check-ins", async () => {
    jest.spyOn(console, "error").mockImplementation(() => {});
    jest.spyOn(console, "warn").mockImplementation(() => {});

    logger.error("Failed to send probe update to server.");
    logger.warn("Probe event loop was blocked for 2400ms.");
    ProbeRecentProblems.recordStartupSettings({
      probeIngestUrl: "https://oneuptime.example.com/probe-ingest",
    });

    for (let i: number = 0; i < 5; i++) {
      ProbeRecentProblems.recordRequestFailure({
        startedAtMs: Date.now() - (5 - i) * 60 * 1000,
        stalledAt: ProbeRequestStallPhase.TcpConnect,
        error: "timeout of 45000ms exceeded",
      });
    }
    ProbeRecentProblems.recordServerContact();

    expect(readRecentProblemsForCheckIn()).toEqual({});

    resetAliveCheckInProgress();
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );

    // eslint-disable-next-line @typescript-eslint/typedef
    const postSpy = jest.spyOn(API, "post").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
      data: {},
      headers: {},
    } as never);

    await checkAliveAndReport();

    expect(postSpy).toHaveBeenCalledTimes(1);

    const call: Array<unknown> = postSpy.mock.calls[0] as Array<unknown>;
    const body: JSONObject = (call[0] as JSONObject)["data"] as JSONObject;

    expect(body).not.toHaveProperty(PROBE_RECENT_PROBLEMS_FIELD);
  });
});
