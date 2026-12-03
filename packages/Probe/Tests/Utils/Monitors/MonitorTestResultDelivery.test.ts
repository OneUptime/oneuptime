process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "2b4d6f8a-0c1e-4a3c-9e5b-7d9f1b3d5f70";

/*
 * Common's API sends every request with Common's own copy of axios, so that
 * is the copy mocked here - its request function only, keeping its helpers
 * (axios.isAxiosError). SimulatedIngest answers through it.
 */
jest.mock("Common/node_modules/axios", () => {
  return Object.assign(
    jest.fn(),
    jest.requireActual("Common/node_modules/axios"),
  );
});

import { afterEach, beforeEach, describe, expect, test } from "@jest/globals";
import MonitorUtil, {
  REPORT_RESULT_RETRY_OPTIONS,
} from "../../../Utils/Monitors/Monitor";
import SimulatedIngest from "../../TestingUtils/SimulatedIngest";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import API, { RequestOptions } from "Common/Utils/API";
import logger from "Common/Server/Utils/Logger";

/*
 * A monitor test's result reaches OneUptime, or the probe says it did not.
 *
 * OneUptime answers 503 when it cannot queue a test's result, and API.fetch
 * returns that answer instead of throwing it. The probe used to read only
 * a thrown error as a failure, so a refused result passed for a recorded
 * one: the person who pressed Test waited for a result that never came, and
 * the probe's log said nothing. Now an error answer fails the report, with
 * what OneUptime said, and a failure that comes back fast is sent again.
 */

const transport: jest.Mock = jest.requireMock("Common/node_modules/axios");

// A step with nothing to check: the probe reports it without any network.
function makeMonitorTest(): MonitorTest {
  const monitorSteps: MonitorSteps = new MonitorSteps();
  monitorSteps.setMonitorStepsInstanceArray([new MonitorStep()]);

  return {
    id: ObjectID.generate(),
    projectId: ObjectID.generate(),
    monitorType: MonitorType.Website,
    monitorSteps,
  } as unknown as MonitorTest;
}

async function failureOf(promise: Promise<unknown>): Promise<Error | null> {
  try {
    await promise;
    return null;
  } catch (err) {
    return err as Error;
  }
}

beforeEach(() => {
  jest.spyOn(logger, "debug").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "info").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "warn").mockImplementation((() => {}) as never);
  jest.spyOn(logger, "error").mockImplementation((() => {}) as never);
});

afterEach(() => {
  jest.restoreAllMocks();
  transport.mockReset();
});

describe("what a monitor test's result is sent with", () => {
  test("up to four more tries, none started after a minute, only for failures a retry can fix", () => {
    expect(REPORT_RESULT_RETRY_OPTIONS).toEqual({
      retries: 4,
      exponentialBackoff: true,
      retryOnlyOnRetryableErrors: true,
      totalTimeoutInMs: 60 * 1000,
    });
  });

  test("the retries ride on the probe's usual request options", async () => {
    const fetchSpy: jest.SpyInstance = jest
      .spyOn(API, "fetch")
      .mockResolvedValue({ data: {}, statusCode: 200 } as never);

    const monitorTest: MonitorTest = makeMonitorTest();
    await MonitorUtil.probeMonitorTest(monitorTest);

    expect(fetchSpy).toHaveBeenCalledTimes(1);

    const call: { url: { toString: () => string }; options: RequestOptions } =
      fetchSpy.mock.calls[0]![0];

    expect(call.url.toString()).toBe(
      `https://oneuptime.example.com/probe-ingest/probe/response/monitor-test-ingest/${monitorTest.id!.toString()}`,
    );
    expect(call.options).toMatchObject(REPORT_RESULT_RETRY_OPTIONS);
    // Still the probe's own per-attempt timeout and redirect rule.
    expect(typeof call.options.timeout).toBe("number");
    expect(call.options.sameServerRedirectsOnly).toBe(true);
  });

  test("the probe's default redirect rule wins over anything on the retry options", async () => {
    const fetchSpy: jest.SpyInstance = jest
      .spyOn(API, "fetch")
      .mockResolvedValue({ data: {}, statusCode: 200 } as never);

    const retryOptions: Record<string, unknown> =
      REPORT_RESULT_RETRY_OPTIONS as Record<string, unknown>;
    retryOptions["sameServerRedirectsOnly"] = false;

    try {
      await MonitorUtil.probeMonitorTest(makeMonitorTest());
    } finally {
      delete retryOptions["sameServerRedirectsOnly"];
    }

    expect(fetchSpy).toHaveBeenCalledTimes(1);

    const call: { options: RequestOptions } = fetchSpy.mock.calls[0]![0];
    expect(call.options.sameServerRedirectsOnly).toBe(true);
  });
});

describe("an error answer is a failure, never a recorded result", () => {
  test("a 503 that outlasts the retries fails the report, saying what OneUptime answered", async () => {
    jest.spyOn(API, "fetch").mockResolvedValue(
      new HTTPErrorResponse(
        503,
        {
          message:
            "OneUptime's monitoring queue is temporarily unavailable. Retry this probe report shortly.",
        },
        {},
      ) as never,
    );

    const failure: Error | null = await failureOf(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    );

    expect(failure).not.toBeNull();
    expect(failure!.message).toContain("OneUptime answered HTTP 503");
    expect(failure!.message).toContain(
      "monitoring queue is temporarily unavailable",
    );
    expect(failure!.message).toContain("did not record the result");
    // Never the probe's key, which the request carried.
    expect(failure!.message).not.toContain("test-probe-key");
  });

  test("a successful answer reports nothing as failed", async () => {
    jest
      .spyOn(API, "fetch")
      .mockResolvedValue({ data: {}, statusCode: 200 } as never);

    await expect(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    ).resolves.toBeDefined();
  });

  test("no answer at all fails the report, as it always did", async () => {
    jest
      .spyOn(API, "fetch")
      .mockRejectedValue(new Error("connect ECONNREFUSED") as never);

    const failure: Error | null = await failureOf(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    );

    expect(failure).not.toBeNull();
    expect(failure!.message).toContain("to OneUptime failed");
  });
});

/*
 * Through the REAL API.fetch, against a OneUptime that answers what each
 * test says: how many tries a result gets, and when it stops.
 */
describe("sending a monitor test's result again", () => {
  let simulation: SimulatedIngest;

  beforeEach(() => {
    simulation = SimulatedIngest.install(transport);
  });

  test("a result OneUptime could not queue twice is recorded on the third try", async () => {
    simulation.answer(
      { kind: "error", statusCode: 503 },
      { kind: "error", statusCode: 503 },
      { kind: "stored" },
    );

    await expect(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    ).resolves.toBeDefined();

    expect(simulation.attempts).toHaveLength(3);
  });

  test("OneUptime refusing connections while it restarts is ridden out", async () => {
    simulation.answer(
      { kind: "refused" },
      { kind: "refused" },
      { kind: "stored" },
    );

    await expect(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    ).resolves.toBeDefined();

    expect(simulation.attempts).toHaveLength(3);
  });

  test("a 503 that never ends is tried five times in all, then fails", async () => {
    simulation.answer({ kind: "error", statusCode: 503 });

    const failure: Error | null = await failureOf(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    );

    expect(simulation.attempts).toHaveLength(5);
    expect(simulation.elapsedMs).toBeLessThan(60 * 1000);
    expect(failure).not.toBeNull();
    expect(failure!.message).toContain("OneUptime answered HTTP 503");
  });

  test("a result OneUptime refuses as malformed is not sent again", async () => {
    simulation.answer({ kind: "error", statusCode: 400 });

    const failure: Error | null = await failureOf(
      MonitorUtil.probeMonitorTest(makeMonitorTest()),
    );

    expect(simulation.attempts).toHaveLength(1);
    expect(failure).not.toBeNull();
    expect(failure!.message).toContain("OneUptime answered HTTP 400");
  });
});
