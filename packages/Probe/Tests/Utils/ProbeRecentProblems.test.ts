// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
// A proxy with a password, which the startup settings never send.
process.env["HTTPS_PROXY_URL"] =
  "http://probe-user:hunter2-pass@proxy.internal:3128";

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import { JSONObject } from "Common/Types/JSON";
import API, { RequestOutcome } from "Common/Utils/API";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger from "Common/Server/Utils/Logger";
import {
  PROBE_RECENT_PROBLEMS_FIELD,
  PROBE_STARTUP_SETTINGS_RESEND_MS,
  ProbeRecentProblemsReport,
  ProbeSelfTestOutcome,
  ProbeStallPhase,
} from "Common/Types/Probe/ProbeRecentProblems";
import ProbeApiDiagnostics, {
  ProbeRequestStallPhase,
} from "../../Utils/ProbeApiDiagnostics";
import ProbeRecentProblems, {
  PROBE_DISCONNECTION_MIN_FAILED_REQUESTS,
} from "../../Utils/ProbeRecentProblems";
import ProxyConfig from "../../Utils/ProxyConfig";
import {
  checkAliveAndReport,
  readRecentProblemsForCheckIn,
  resetAliveCheckInProgress,
} from "../../Jobs/Alive";

/*
 * WHAT WENT WRONG ON THIS PROBE, SENT WITH ITS CHECK-INS (#12964).
 *
 * A probe cut off from OneUptime keeps, in memory, from when to when it
 * could not reach it, how many requests failed, where they stalled and its
 * self-test's stages, and sends it with the check-in after a request gets
 * through again. Each check-in carries the warnings and errors logged since
 * the last one OneUptime answered, and the settings the probe started with,
 * keys and passwords redacted: once, and again every hour.
 */

const CUT_OFF_AT: number = Date.parse("2026-12-04T10:02:00.000Z");
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;

// A request that never finished its TCP handshake, as the probe reads it.
function tcpTimeout(elapsedInMs: number): RequestOutcome {
  return {
    method: HTTPMethod.POST,
    url: "https://oneuptime.example.com/probe-ingest/alive",
    elapsedInMs: elapsedInMs,
    attempts: 1,
    timeoutInMs: 45000,
    error: new Error("timeout of 45000ms exceeded"),
    axiosError: {
      code: "ECONNABORTED",
      request: {
        socket: { connecting: true, bytesWritten: 0, bytesRead: 0 },
        res: null,
        reusedSocket: false,
        writableFinished: false,
      },
    } as never,
  };
}

function answered(): RequestOutcome {
  return {
    method: HTTPMethod.POST,
    url: "https://oneuptime.example.com/probe-ingest/monitor/list",
    elapsedInMs: 120,
    attempts: 1,
    statusCode: 200,
  };
}

function sentReport(body: JSONObject): ProbeRecentProblemsReport | undefined {
  return body[PROBE_RECENT_PROBLEMS_FIELD] as unknown as
    | ProbeRecentProblemsReport
    | undefined;
}

async function flushPromises(): Promise<void> {
  for (let i: number = 0; i < 10; i++) {
    await Promise.resolve();
  }
}

beforeEach(() => {
  ProbeApiDiagnostics.reset();
  ProbeRecentProblems.reset(true);
  // The lines the logger writes stay in its recent lines; the console is kept quiet.
  jest.spyOn(console, "error").mockImplementation(() => {});
  jest.spyOn(console, "warn").mockImplementation(() => {});
  jest.spyOn(console, "info").mockImplementation(() => {});
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
  ProbeApiDiagnostics.reset();
  ProbeRecentProblems.reset(true);
});

describe("the probe's stall phases", () => {
  test("are the ones OneUptime reads, by the same names", () => {
    expect(Object.values(ProbeRequestStallPhase)).toEqual(
      Object.values(ProbeStallPhase),
    );
  });
});

describe("a probe cut off from OneUptime", () => {
  test("after 10 minutes cut off, the check-in after a request gets through says from when to when, how many failed, where they stalled and the self-test's stages", async () => {
    jest.useFakeTimers({
      now: CUT_OFF_AT,
      doNotFake: ["performance", "nextTick", "setImmediate", "queueMicrotask"],
    });

    jest
      .spyOn(ProbeApiDiagnostics, "runConnectivitySelfTest")
      .mockResolvedValue({
        target: "https://oneuptime.example.com/probe-ingest",
        throughProxy: false,
        testedHop: "oneuptime.example.com:443",
        dnsResolution: {
          ok: true,
          elapsedInMs: 4,
          addresses: ["203.0.113.9 (IPv4)"],
        },
        tcpConnect: {
          ok: false,
          elapsedInMs: 10002,
          error: "No TCP handshake within 10000ms",
        },
        tlsHandshake: {
          ok: false,
          skipped: "Not attempted: the TCP stage above never connected.",
        },
        httpRequest: {
          ok: false,
          elapsedInMs: 10001,
          error: "timeout of 10000ms exceeded",
        },
      });

    // A request every 30 seconds, each given up on after its 45-second deadline.
    for (let i: number = 0; i < 20; i++) {
      jest.setSystemTime(CUT_OFF_AT + 45 * SECOND + i * 30 * SECOND);
      ProbeApiDiagnostics.onRequestComplete(i + 1, tcpTimeout(45 * SECOND));
      await flushPromises();
    }

    // Still cut off: the time it could not reach OneUptime is not over.
    expect(sentReport(readRecentProblemsForCheckIn())?.disconnections).toEqual(
      [],
    );

    jest.setSystemTime(CUT_OFF_AT + 10 * MINUTE);
    ProbeApiDiagnostics.onRequestComplete(100, answered());

    const report: ProbeRecentProblemsReport | undefined = sentReport(
      readRecentProblemsForCheckIn(),
    );

    expect(report?.disconnections).toEqual([
      {
        from: "2026-12-04T10:02:00.000Z",
        to: "2026-12-04T10:12:00.000Z",
        failedRequestCount: 20,
        stalledAt: ProbeStallPhase.TcpConnect,
        error: "timeout of 45000ms exceeded",
        // The last self-test it ran while cut off: one every 5 minutes.
        selfTest: {
          testedAt: "2026-12-04T10:08:45.000Z",
          throughProxy: false,
          stages: [
            {
              stage: "dns",
              outcome: ProbeSelfTestOutcome.Passed,
              elapsedInMs: 4,
              error: null,
            },
            {
              stage: "tcp",
              outcome: ProbeSelfTestOutcome.Failed,
              elapsedInMs: 10002,
              error: "No TCP handshake within 10000ms",
            },
            {
              stage: "tls",
              outcome: ProbeSelfTestOutcome.Skipped,
              elapsedInMs: null,
              error: null,
            },
            {
              stage: "http",
              outcome: ProbeSelfTestOutcome.Failed,
              elapsedInMs: 10001,
              error: "timeout of 10000ms exceeded",
            },
          ],
        },
      },
    ]);
    expect(report?.instanceId).toBeTruthy();
    // Its failure reports are among the errors it logged.
    expect(
      report?.lines.some((line: { message: string }) => {
        return line.message.includes("Request to the OneUptime server FAILED");
      }),
    ).toBe(true);
  });

  test(`fewer than ${PROBE_DISCONNECTION_MIN_FAILED_REQUESTS} failed requests in a row is a blip, not a disconnection`, () => {
    ProbeApiDiagnostics.onRequestComplete(1, tcpTimeout(45 * SECOND));
    ProbeApiDiagnostics.onRequestComplete(2, tcpTimeout(45 * SECOND));
    ProbeApiDiagnostics.onRequestComplete(3, answered());

    expect(
      sentReport(readRecentProblemsForCheckIn())?.disconnections || [],
    ).toEqual([]);
  });

  test("a disconnection is sent until a check-in that carried it is answered", () => {
    for (let i: number = 0; i < 3; i++) {
      ProbeRecentProblems.recordRequestFailure({
        startedAtMs: CUT_OFF_AT + i * MINUTE,
        stalledAt: ProbeRequestStallPhase.WaitingForServerResponse,
        error: "timeout of 45000ms exceeded",
      });
    }
    ProbeRecentProblems.recordServerContact(CUT_OFF_AT + 5 * MINUTE);

    // A check-in OneUptime did not answer: the next carries it again.
    expect(
      sentReport(readRecentProblemsForCheckIn())?.disconnections,
    ).toHaveLength(1);
    expect(
      sentReport(readRecentProblemsForCheckIn())?.disconnections[0]?.stalledAt,
    ).toBe(ProbeStallPhase.WaitingForServerResponse);

    ProbeRecentProblems.markCheckInAnswered();

    expect(
      sentReport(readRecentProblemsForCheckIn())?.disconnections || [],
    ).toEqual([]);
  });
});

describe("the warnings and errors the probe logged", () => {
  test("each check-in carries those logged since the last one OneUptime answered", () => {
    // What earlier tests logged counts as sent.
    readRecentProblemsForCheckIn();
    ProbeRecentProblems.markCheckInAnswered();

    logger.warn("Probe event loop was blocked for 2400ms.");
    logger.info("Probe update sent to server successfully.");

    const first: ProbeRecentProblemsReport | undefined = sentReport(
      readRecentProblemsForCheckIn(),
    );

    expect(
      first?.lines.map((line: { level: string; message: string }) => {
        return `${line.level} ${line.message}`;
      }),
    ).toEqual(["WARN Probe event loop was blocked for 2400ms."]);

    ProbeRecentProblems.markCheckInAnswered();
    logger.error("Failed to send probe update to server.");

    expect(
      sentReport(readRecentProblemsForCheckIn())?.lines.map(
        (line: { message: string }) => {
          return line.message;
        },
      ),
    ).toEqual(["Failed to send probe update to server."]);
  });

  test("nothing new is nothing sent", () => {
    readRecentProblemsForCheckIn();
    ProbeRecentProblems.markCheckInAnswered();

    expect(readRecentProblemsForCheckIn()).toEqual({});
  });
});

describe("the settings the probe started with", () => {
  test("are its startup block with the proxy's password and any key redacted, sent once and again an hour later", () => {
    ProxyConfig.configure();
    ProbeApiDiagnostics.logStartupEnvironment();

    const settings: string | null | undefined = sentReport(
      readRecentProblemsForCheckIn(),
    )?.startupSettings;

    expect(settings).toContain('"probeIngestUrl"');
    expect(settings).toContain("proxy.internal:3128");
    expect(settings).not.toContain("hunter2-pass");
    expect(settings).not.toContain("probe-user");
    expect(settings).not.toContain("test-probe-key");

    ProbeRecentProblems.markCheckInAnswered();

    const nowMs: number = Date.now();

    expect(
      ProbeRecentProblems.readForCheckIn({
        instanceId: "replica",
        hostname: "host",
        nowMs: nowMs + MINUTE,
      })[PROBE_RECENT_PROBLEMS_FIELD],
    ).toBeUndefined();
    expect(
      sentReport(
        ProbeRecentProblems.readForCheckIn({
          instanceId: "replica",
          hostname: "host",
          nowMs: nowMs + PROBE_STARTUP_SETTINGS_RESEND_MS,
        }),
      )?.startupSettings,
    ).toBe(settings);
  });

  test("a key in any field is redacted", () => {
    ProbeRecentProblems.recordStartupSettings({
      probeIngestUrl: "https://oneuptime.example.com/probe-ingest",
      registerProbeKey: "rpk-0123456789abcdef",
      proxy: {
        httpsProxyUrl: "http://user:s3cret-pass@proxy.internal:3128",
      },
    });

    const settings: string | null | undefined = sentReport(
      readRecentProblemsForCheckIn(),
    )?.startupSettings;

    expect(settings).not.toContain("rpk-0123456789abcdef");
    expect(settings).not.toContain("s3cret-pass");
    expect(settings).toContain("[REDACTED]");
  });
});

describe("the check-in", () => {
  beforeEach(() => {
    resetAliveCheckInProgress();
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );
  });

  test("carries what went wrong, and once OneUptime answers it, not again", async () => {
    // eslint-disable-next-line @typescript-eslint/typedef
    const postSpy = jest.spyOn(API, "post").mockResolvedValue({
      isSuccess: (): boolean => {
        return true;
      },
      data: {},
      headers: {},
    } as never);

    for (let i: number = 0; i < 3; i++) {
      ProbeRecentProblems.recordRequestFailure({
        startedAtMs: CUT_OFF_AT + i * MINUTE,
        stalledAt: ProbeRequestStallPhase.TlsHandshake,
        error: "socket hang up",
      });
    }
    ProbeRecentProblems.recordServerContact(CUT_OFF_AT + 4 * MINUTE);

    await checkAliveAndReport();
    await checkAliveAndReport();

    const bodies: Array<JSONObject> = postSpy.mock.calls.map(
      (call: Array<unknown>) => {
        return (call[0] as JSONObject)["data"] as JSONObject;
      },
    );

    expect(sentReport(bodies[0]!)?.disconnections[0]?.stalledAt).toBe(
      ProbeStallPhase.TlsHandshake,
    );
    expect(sentReport(bodies[1]!)?.disconnections || []).toEqual([]);
  });
});
