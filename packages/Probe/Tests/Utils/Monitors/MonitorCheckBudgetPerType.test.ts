// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";
process.env["PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"] = String(15 * 60 * 1000);
delete process.env["PROBE_ALLOW_PRIVATE_NETWORK_MONITORS"];

import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      error: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
    },
  };
});

jest.mock("../../../Utils/OnlineCheck", () => {
  return {
    __esModule: true,
    default: {
      canProbeMonitorWebsiteMonitors: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
      canProbeMonitorPortMonitors: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
      canProbeMonitorPingMonitors: jest.fn(async (): Promise<boolean> => {
        return true;
      }),
    },
  };
});

import net from "net";
import ping from "ping";
import URL from "Common/Types/API/URL";
import IPv4 from "Common/Types/IP/IPv4";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import NetworkPathTrace from "Common/Types/Monitor/NetworkMonitor/NetworkPathTrace";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import PositiveNumber from "Common/Types/PositiveNumber";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import WebsiteRequest from "Common/Types/WebsiteRequest";
import API from "Common/Utils/API";
import { probeMonitorWithDeadline } from "../../../Jobs/Monitor/FetchList";
import MonitorCheckBudget, {
  MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
} from "../../../Utils/Monitors/MonitorCheckBudget";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import ApiMonitor, {
  APIResponse,
} from "../../../Utils/Monitors/MonitorTypes/ApiMonitor";
import NetworkPathMonitor from "../../../Utils/Monitors/MonitorTypes/NetworkPathMonitor";
import PingMonitor, {
  PING_DEFAULT_PACKET_SPACING_IN_MS,
  PING_PACKET_COUNT,
  PingResponse,
} from "../../../Utils/Monitors/MonitorTypes/PingMonitor";
import PortMonitor, {
  PortMonitorResponse,
} from "../../../Utils/Monitors/MonitorTypes/PortMonitor";
import SSLMonitor, {
  SslResponse,
} from "../../../Utils/Monitors/MonitorTypes/SslMonitor";
import WebsiteMonitor, {
  ProbeWebsiteResponse,
} from "../../../Utils/Monitors/MonitorTypes/WebsiteMonitor";
import ProbeResponseBatcher from "../../../Utils/Monitors/ProbeResponseBatcher";

/*
 * A CHECK ENDS WITHIN ITS INTERVAL, WHATEVER ITS TYPE (OneUptime issue #12298).
 *
 * Each type's own check runs here, its own retry loop and its own pause
 * between attempts, against a target that never answers - its transport the
 * only thing replaced - on a fake clock. A step with the default 60 s
 * timeout and 3 retries took 4 x 60 s + 3 x 1 s = 243 s (Ping: 259 s), so a
 * 1-minute monitor was handed out again four times while one check ran.
 *
 * Within a check's time budget - 90% of its interval - the check ends
 * within the interval, and the first attempt keeps its step's full timeout
 * whenever the budget has it. Outside one - a Test Monitor run - it runs as
 * it always did.
 */

const SECOND: number = 1000;
const STEP_TIMEOUT_IN_MS: number = 60 * SECOND;
const RETRIES: number = 3;
const START: number = Date.UTC(2026, 11, 3, 10, 0, 0);
const MAX_CHECK_IN_MS: number = 15 * 60 * SECOND;
const ONE_MINUTE: string = "* * * * *";
const FIVE_MINUTES: string = "*/5 * * * *";

// Four attempts of 60 s, and the 1 s pause before each retry.
const FOUR_FULL_ATTEMPTS_IN_MS: number = 4 * STEP_TIMEOUT_IN_MS + 3 * SECOND;

/*
 * What an attempt's echo requests take before the wait for the last reply:
 * (count - 1) times the spacing its argv asks for with -i, or ping's own
 * second when it asks for none (#12301).
 */
function packetsTakeInMs(config?: ping.PingConfig): number {
  const extra: Array<string> = config?.extra || [];
  const at: number = extra.indexOf("-i");
  const spacingInMs: number =
    at >= 0
      ? Number(extra[at + 1]) * SECOND
      : PING_DEFAULT_PACKET_SPACING_IN_MS;

  return (PING_PACKET_COUNT - 1) * spacingInMs;
}

async function flush(): Promise<void> {
  for (let turn: number = 0; turn < 4; turn++) {
    await new Promise<void>((resolve: () => void) => {
      setImmediate(resolve);
    });
  }
}

// Runs the fake clock, timer by timer, until `work` settles.
async function settle<T>(work: Promise<T>): Promise<T> {
  let isDone: boolean = false;

  work.then(
    () => {
      isDone = true;
    },
    () => {
      isDone = true;
    },
  );

  for (let turn: number = 0; turn < 5000 && !isDone; turn++) {
    await flush();

    if (!isDone) {
      jest.advanceTimersToNextTimer();
    }
  }

  if (!isDone) {
    throw new Error("The check did not end.");
  }

  return work;
}

interface TimedCheck<T> {
  result: T;
  tookInMs: number;
}

/*
 * One check, within the budget of a monitor checked at `monitoringInterval`
 * - or with none, as a Test Monitor run is - and how long it took.
 */
async function timed<T>(
  monitoringInterval: string | null,
  check: () => Promise<T>,
): Promise<TimedCheck<T>> {
  const startedAt: number = Date.now();
  const budgetInMs: number | null =
    monitoringInterval === null
      ? null
      : MonitorCheckBudget.getBudgetInMs({
          monitoringInterval,
          maxInMs: MAX_CHECK_IN_MS,
        });

  const result: T = await settle(MonitorCheckBudget.run(budgetInMs, check));

  return { result: result, tookInMs: Date.now() - startedAt };
}

function sleepOnTheClock(ms: number): Promise<void> {
  return new Promise<void>((resolve: () => void) => {
    setTimeout(resolve, ms);
  });
}

beforeEach(() => {
  jest.useFakeTimers({
    doNotFake: ["performance", "setImmediate", "nextTick", "queueMicrotask"],
  });
  jest.setSystemTime(START);
});

afterEach(() => {
  jest.clearAllTimers();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("Website: a target that never answers", () => {
  let timeouts: Array<number> = [];

  beforeEach(() => {
    timeouts = [];
    jest
      .spyOn(WebsiteRequest, "fetch")
      .mockImplementation(
        (_url: URL, options: { timeout?: number | undefined }) => {
          timeouts.push(Number(options.timeout));
          // A black hole: the check's own deadline is all that ends it.
          return new Promise<never>(() => {});
        },
      );
  });

  function check(): Promise<ProbeWebsiteResponse | null> {
    return WebsiteMonitor.ping(URL.fromString("http://1.1.1.1/status"), {
      retry: RETRIES,
      timeout: new PositiveNumber(STEP_TIMEOUT_IN_MS),
      isOnlineCheckRequest: true,
    });
  }

  test("a 1-minute monitor's check ends within the minute: one attempt, given the 54 s its budget has", async () => {
    const run: TimedCheck<ProbeWebsiteResponse | null> = await timed(
      ONE_MINUTE,
      check,
    );

    expect(run.result?.isOnline).toBe(false);
    expect(run.result?.totalAttempts).toBe(1);
    expect(timeouts).toEqual([54 * SECOND]);
    expect(run.tookInMs).toBe(54 * SECOND);
  });

  test("a 5-minute monitor's first attempt keeps its full 60 s, and all four attempts run, as before", async () => {
    const run: TimedCheck<ProbeWebsiteResponse | null> = await timed(
      FIVE_MINUTES,
      check,
    );

    expect(timeouts).toEqual([
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
    ]);
    expect(run.result?.totalAttempts).toBe(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
    expect(run.tookInMs).toBeLessThanOrEqual(270 * SECOND);
  });

  test("outside a check - a Test Monitor run - four attempts of 60 s, as before", async () => {
    const run: TimedCheck<ProbeWebsiteResponse | null> = await timed(
      null,
      check,
    );

    expect(timeouts).toHaveLength(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });

  test("a target that answers 503 at once is still retried three times within the minute", async () => {
    jest.restoreAllMocks();
    let calls: number = 0;
    jest.spyOn(WebsiteRequest, "fetch").mockImplementation(async () => {
      calls++;
      throw Object.assign(new Error("Request failed with status code 503"), {
        isAxiosError: true,
        response: { status: 503, headers: {}, data: "down" },
      });
    });

    const run: TimedCheck<ProbeWebsiteResponse | null> = await timed(
      ONE_MINUTE,
      check,
    );

    expect(calls).toBe(4);
    expect(run.tookInMs).toBe(3 * SECOND);
  });
});

describe("API: a target that never answers", () => {
  let timeouts: Array<number> = [];

  beforeEach(() => {
    timeouts = [];
    jest.spyOn(API, "fetch").mockImplementation(((fetchOptions: {
      options?: { timeout?: number };
    }) => {
      timeouts.push(Number(fetchOptions.options?.timeout));
      return new Promise<never>(() => {});
    }) as never);
  });

  function check(): Promise<APIResponse | null> {
    return ApiMonitor.ping(URL.fromString("http://1.1.1.1/api/health"), {
      retry: RETRIES,
      timeout: new PositiveNumber(STEP_TIMEOUT_IN_MS),
      isOnlineCheckRequest: true,
    });
  }

  test("a 1-minute monitor's check ends within the minute", async () => {
    const run: TimedCheck<APIResponse | null> = await timed(ONE_MINUTE, check);

    expect(run.result?.isOnline).toBe(false);
    expect(timeouts).toEqual([54 * SECOND]);
    expect(run.tookInMs).toBe(54 * SECOND);
  });

  test("a 5-minute monitor's first attempt keeps its full 60 s, and all four attempts run, as before", async () => {
    const run: TimedCheck<APIResponse | null> = await timed(
      FIVE_MINUTES,
      check,
    );

    expect(timeouts[0]).toBe(STEP_TIMEOUT_IN_MS);
    expect(timeouts).toHaveLength(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });

  test("outside a check, four attempts of 60 s, as before", async () => {
    const run: TimedCheck<APIResponse | null> = await timed(null, check);

    expect(timeouts).toHaveLength(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });
});

describe("Port: a target that never answers", () => {
  let connectsAt: Array<number> = [];

  beforeEach(() => {
    connectsAt = [];
    // A black hole: the connection neither opens nor fails.
    jest.spyOn(net.Socket.prototype, "connect").mockImplementation(function (
      this: net.Socket,
    ): net.Socket {
      connectsAt.push(Date.now());
      return this;
    } as never);
  });

  function check(): Promise<PortMonitorResponse | null> {
    return PortMonitor.ping(new IPv4("192.0.2.25"), new Port(8443), {
      retry: RETRIES,
      timeout: new PositiveNumber(STEP_TIMEOUT_IN_MS),
      isOnlineCheckRequest: true,
    });
  }

  test("a 1-minute monitor's check ends within the minute", async () => {
    const run: TimedCheck<PortMonitorResponse | null> = await timed(
      ONE_MINUTE,
      check,
    );

    expect(run.result?.isOnline).toBe(false);
    expect(connectsAt).toHaveLength(1);
    expect(run.tookInMs).toBe(54 * SECOND);
  });

  test("a 5-minute monitor's attempts keep their full 60 s, and all four run, as before", async () => {
    const run: TimedCheck<PortMonitorResponse | null> = await timed(
      FIVE_MINUTES,
      check,
    );

    expect(
      connectsAt.map((at: number) => {
        return at - START;
      }),
    ).toEqual([0, 61 * SECOND, 122 * SECOND, 183 * SECOND]);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });

  test("outside a check, four attempts of 60 s, as before", async () => {
    const run: TimedCheck<PortMonitorResponse | null> = await timed(
      null,
      check,
    );

    expect(connectsAt).toHaveLength(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });
});

describe("SSL: a target that never answers", () => {
  let timeouts: Array<number> = [];

  function timesOut(timeoutInMs: number): Promise<never> {
    return sleepOnTheClock(timeoutInMs).then(() => {
      const error: NodeJS.ErrnoException = new Error(
        `SSL Monitor - timeout of ${timeoutInMs}ms exceeded`,
      );
      error.code = "ETIMEDOUT";
      throw error;
    });
  }

  beforeEach(() => {
    timeouts = [];
    jest
      .spyOn(SSLMonitor, "getCertificate")
      .mockImplementation(async (data: { timeoutInMs?: number }) => {
        timeouts.push(Number(data.timeoutInMs));
        return await timesOut(Number(data.timeoutInMs));
      });
  });

  function check(): Promise<SslResponse | null> {
    return SSLMonitor.ping(URL.fromString("https://192.0.2.90:8443"), {
      retry: RETRIES,
      timeout: new PositiveNumber(STEP_TIMEOUT_IN_MS),
      isOnlineCheckRequest: true,
    });
  }

  test("a 1-minute monitor's check ends within the minute", async () => {
    const run: TimedCheck<SslResponse | null> = await timed(ONE_MINUTE, check);

    expect(run.result?.isOnline).toBe(false);
    expect(run.result?.isTimeout).toBe(true);
    expect(timeouts).toEqual([54 * SECOND]);
    expect(run.tookInMs).toBe(54 * SECOND);
  });

  test("a 5-minute monitor's first attempt keeps its full 60 s, and all four attempts run, as before", async () => {
    const run: TimedCheck<SslResponse | null> = await timed(
      FIVE_MINUTES,
      check,
    );

    expect(timeouts).toEqual([
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
      STEP_TIMEOUT_IN_MS,
    ]);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });

  test("outside a check, four attempts of 60 s, as before", async () => {
    const run: TimedCheck<SslResponse | null> = await timed(null, check);

    expect(timeouts).toHaveLength(4);
    expect(run.tookInMs).toBe(FOUR_FULL_ATTEMPTS_IN_MS);
  });

  test("a certificate refused late, then a second handshake that never answers: the second gets only what the minute has left", async () => {
    jest.restoreAllMocks();
    timeouts = [];
    jest
      .spyOn(SSLMonitor, "getCertificate")
      .mockImplementation(
        async (data: { timeoutInMs?: number; rejectUnauthorized: boolean }) => {
          timeouts.push(Number(data.timeoutInMs));

          if (data.rejectUnauthorized) {
            // The strict handshake: its certificate refused after 50 s.
            await sleepOnTheClock(50 * SECOND);
            const refused: NodeJS.ErrnoException = new Error(
              "certificate has expired",
            );
            refused.code = "CERT_HAS_EXPIRED";
            throw refused;
          }

          return await timesOut(Number(data.timeoutInMs));
        },
      );

    const run: TimedCheck<SslResponse | null> = await timed(ONE_MINUTE, check);

    // 54 s for the attempt, 4 s of it left for the second handshake.
    expect(timeouts).toEqual([54 * SECOND, 4 * SECOND]);
    expect(run.tookInMs).toBe(54 * SECOND);
  });
});

describe("Ping: a host that never answers", () => {
  let replyWaitsInSeconds: Array<number> = [];

  beforeEach(() => {
    replyWaitsInSeconds = [];
    jest
      .spyOn(ping.promise, "probe")
      .mockImplementation(async (_host: string, config?: ping.PingConfig) => {
        const waitInSeconds: number = Number(config?.timeout);
        replyWaitsInSeconds.push(waitInSeconds);

        // Its packets a spacing apart, then the wait for the last reply.
        await sleepOnTheClock(packetsTakeInMs(config) + waitInSeconds * SECOND);

        return {
          inputHost: "10.0.0.5",
          host: "10.0.0.5",
          numeric_host: "10.0.0.5",
          alive: false,
          output:
            "5 packets transmitted, 0 packets received, 100.0% packet loss",
          time: "unknown",
          times: [],
          min: "unknown",
          max: "unknown",
          avg: "unknown",
          stddev: "unknown",
          packetLoss: "100.000",
        } as ping.PingResponse;
      });
  });

  function check(): Promise<PingResponse | null> {
    return PingMonitor.ping(new IPv4("10.0.0.5"), {
      retry: RETRIES,
      timeout: new PositiveNumber(STEP_TIMEOUT_IN_MS),
      isOnlineCheckRequest: true,
    });
  }

  test("a 1-minute monitor's check ends within the minute: its packets and its wait fit in the 54 s", async () => {
    const run: TimedCheck<PingResponse | null> = await timed(ONE_MINUTE, check);

    expect(run.result?.isOnline).toBe(false);
    // 54 s, less 0.8 s for the packets a fifth of a second apart: 53 s.
    expect(replyWaitsInSeconds).toEqual([53]);
    expect(run.tookInMs).toBe(53 * SECOND + 800);
  });

  test("a 5-minute monitor's first attempt keeps its full 60 s wait, and all four attempts run, as before", async () => {
    const run: TimedCheck<PingResponse | null> = await timed(
      FIVE_MINUTES,
      check,
    );

    expect(replyWaitsInSeconds).toEqual([60, 60, 60, 60]);
    // 4 x (0.8 s of packets + 60 s) + 3 x 1 s.
    expect(run.tookInMs).toBe(246 * SECOND + 200);
    expect(run.tookInMs).toBeLessThanOrEqual(270 * SECOND);
  });

  test("outside a check, four attempts with a 60 s wait, as before", async () => {
    const run: TimedCheck<PingResponse | null> = await timed(null, check);

    expect(replyWaitsInSeconds).toEqual([60, 60, 60, 60]);
    expect(run.tookInMs).toBe(246 * SECOND + 200);
  });
});

describe("Ping: the wait for each reply", () => {
  test("uncut, the step's timeout rounded up to whole seconds, as it always was", () => {
    for (const platform of ["linux", "darwin", "freebsd", "win32"] as const) {
      expect(
        PingMonitor.getReplyWaitInSeconds({
          timeoutInMs: 2500,
          platform,
          isIPv6Target: false,
        }),
      ).toBe(3);
      expect(
        PingMonitor.getReplyWaitInSeconds({
          timeoutInMs: STEP_TIMEOUT_IN_MS,
          platform,
          isIPv6Target: false,
        }),
      ).toBe(60);
    }
  });

  test("cut by the budget, rounded down, so the attempt fits", async () => {
    await MonitorCheckBudget.run(54 * SECOND + 500, async () => {
      // 54.5 s, less 0.8 s for the packets a fifth of a second apart: 53 s.
      expect(
        PingMonitor.getReplyWaitInSeconds({
          timeoutInMs: STEP_TIMEOUT_IN_MS,
          platform: "linux",
          isIPv6Target: false,
        }),
      ).toBe(53);
    });
  });

  test("where ping keeps its own second between packets, the budget keeps 4 s for them", async () => {
    await MonitorCheckBudget.run(54 * SECOND + 500, async () => {
      // FreeBSD, and IPv6 on macOS: 54.5 s, less 4 s: 50.5 s, so 50 s.
      for (const [platform, isIPv6Target] of [
        ["freebsd", false],
        ["darwin", true],
      ] as Array<[NodeJS.Platform, boolean]>) {
        expect(
          PingMonitor.getReplyWaitInSeconds({
            timeoutInMs: STEP_TIMEOUT_IN_MS,
            platform,
            isIPv6Target,
          }),
        ).toBe(50);
      }
    });
  });

  test("on Windows, which waits for each of its five replies in turn, a fifth of what the budget has", async () => {
    await MonitorCheckBudget.run(54 * SECOND, async () => {
      expect(
        PingMonitor.getReplyWaitInSeconds({
          timeoutInMs: STEP_TIMEOUT_IN_MS,
          platform: "win32",
          isIPv6Target: false,
        }),
      ).toBe(10);
    });
  });

  test("never less than a second", async () => {
    await MonitorCheckBudget.run(
      MIN_MONITOR_ATTEMPT_TIMEOUT_IN_MS,
      async () => {
        jest.setSystemTime(Date.now() + 10 * SECOND);
        expect(
          PingMonitor.getReplyWaitInSeconds({
            timeoutInMs: STEP_TIMEOUT_IN_MS,
            platform: "linux",
            isIPv6Target: false,
          }),
        ).toBe(1);
      },
    );
  });
});

describe("a 1-minute Ping monitor checked by the probe, its traceroute included", () => {
  let reported: Array<ProbeMonitorResponse> = [];
  let traceTimeouts: Array<number> = [];

  function makePingMonitor(stepCount: number = 1): Monitor {
    const monitorSteps: MonitorSteps = new MonitorSteps();

    monitorSteps.setMonitorStepsInstanceArray(
      Array.from({ length: stepCount }, (_unused: unknown, index: number) => {
        const step: MonitorStep = new MonitorStep();
        step.id = ObjectID.generate();
        step.data = {
          ...(step.data as NonNullable<MonitorStep["data"]>),
          monitorDestination: new IPv4(`10.0.0.${index + 5}`),
          requestTimeoutInMs: STEP_TIMEOUT_IN_MS,
          retryCount: RETRIES,
        };
        return step;
      }),
    );

    const monitor: Monitor = new Monitor();
    monitor.id = ObjectID.generate();
    monitor.projectId = ObjectID.generate();
    monitor.monitorType = MonitorType.Ping;
    monitor.monitoringInterval = ONE_MINUTE;
    monitor.monitorSteps = monitorSteps;

    return monitor;
  }

  beforeEach(() => {
    reported = [];
    traceTimeouts = [];
    MonitorUtil.resetTracerouteConcurrencyForTesting();

    jest
      .spyOn(ProbeResponseBatcher, "enqueue")
      .mockImplementation(async (data: { result: ProbeMonitorResponse }) => {
        reported.push(data.result);
      });

    jest
      .spyOn(ping.promise, "probe")
      .mockImplementation(async (_host: string, config?: ping.PingConfig) => {
        await sleepOnTheClock(
          packetsTakeInMs(config) + Number(config?.timeout) * SECOND,
        );
        return {
          inputHost: "10.0.0.5",
          host: "10.0.0.5",
          numeric_host: "10.0.0.5",
          alive: false,
          output:
            "5 packets transmitted, 0 packets received, 100.0% packet loss",
          time: "unknown",
          times: [],
          packetLoss: "100.000",
        } as unknown as ping.PingResponse;
      });

    // A traceroute that runs to its timeout.
    jest
      .spyOn(NetworkPathMonitor, "trace")
      .mockImplementation(
        async (
          destination: unknown,
          options?: { timeout?: number },
        ): Promise<NetworkPathTrace> => {
          traceTimeouts.push(Number(options?.timeout));
          await sleepOnTheClock(Number(options?.timeout));
          return {
            timestamp: new Date(),
            traceRoute: {
              hops: [],
              destinationAddress: String(destination),
              destinationHostName: undefined,
              isComplete: false,
              totalHops: 0,
              failedHop: undefined,
              failureMessage: "timed out",
            },
          };
        },
      );
  });

  afterEach(() => {
    MonitorUtil.resetTracerouteConcurrencyForTesting();
  });

  test("its ping and its traceroute both fit in the minute: 39.8 s of pinging, then the 14.2 s left", async () => {
    const startedAt: number = Date.now();

    await settle(probeMonitorWithDeadline(makePingMonitor()));

    // The step's 60 s wait, cut to the 40.5 s its ping may use: 39 s.
    expect(Date.now() - startedAt).toBe(54 * SECOND);
    expect(traceTimeouts).toEqual([14 * SECOND + 200]);
    expect(reported).toHaveLength(1);
    expect(reported[0]?.isOnline).toBe(false);
    expect(reported[0]?.probeAttempts).toHaveLength(1);
  });

  test("with the 5 s default, all four attempts and the whole traceroute fit in the minute (#12301)", async () => {
    const monitor: Monitor = makePingMonitor();
    monitor.monitorSteps!.data!.monitorStepsInstanceArray[0]!.data!.requestTimeoutInMs =
      undefined;
    const startedAt: number = Date.now();

    await settle(probeMonitorWithDeadline(monitor));

    expect(reported).toHaveLength(1);
    expect(reported[0]?.isOnline).toBe(false);
    expect(reported[0]?.probeAttempts).toHaveLength(4);
    expect(traceTimeouts).toEqual([20 * SECOND]);
    // 4 x (0.8 s of packets + 5 s) + 3 x 1 s, and the 20 s traceroute.
    expect(Date.now() - startedAt).toBe(46 * SECOND + 200);
  });

  test("two steps whose hosts never answer: the second still gets its share, so the check takes 81 s, where it took over nine minutes", async () => {
    const startedAt: number = Date.now();

    await settle(probeMonitorWithDeadline(makePingMonitor(2)));

    expect(reported).toHaveLength(2);
    /*
     * The first step uses the 54 s; the second gets its share of them, 27
     * s, rather than the second left. Before: 2 x (259 s + 20 s).
     */
    expect(Date.now() - startedAt).toBe(81 * SECOND);
    expect(traceTimeouts).toHaveLength(2);

    for (const timeout of traceTimeouts) {
      expect(timeout).toBeGreaterThanOrEqual(2 * SECOND);
    }
  });

  test("a step after one whose site never answers still has the time to find its own site up", async () => {
    const DOWN: string = "http://1.1.1.1/down";
    const UP: string = "http://1.1.1.1/up";

    jest.spyOn(WebsiteRequest, "fetch").mockImplementation(async (url: URL) => {
      if (url.toString() !== UP) {
        return await new Promise<never>(() => {});
      }

      // The second step's site: up, and five seconds to answer.
      await sleepOnTheClock(5 * SECOND);

      return {
        url: url,
        requestHeaders: {},
        responseHeaders: {},
        responseStatusCode: 200,
        responseBody: "ok",
        isOnline: true,
      } as never;
    });

    const monitor: Monitor = makePingMonitor(2);
    monitor.monitorType = MonitorType.Website;

    [DOWN, UP].forEach((destination: string, index: number) => {
      monitor.monitorSteps!.data!.monitorStepsInstanceArray[
        index
      ]!.data!.monitorDestination = URL.fromString(destination);
    });

    const startedAt: number = Date.now();

    await settle(probeMonitorWithDeadline(monitor));

    /*
     * The first step used the 54 s. Left only what remained of them, the
     * second would have had a second, and its site would have been
     * reported down; its share is 27 s.
     */
    expect(reported).toHaveLength(2);
    expect(reported[0]?.isOnline).toBe(false);
    expect(reported[1]?.isOnline).toBe(true);
    expect(Date.now() - startedAt).toBe(59 * SECOND);
  });

  test("a monitor with no interval it can read is checked as it always was", async () => {
    const monitor: Monitor = makePingMonitor();
    monitor.monitoringInterval = "not a schedule";
    const startedAt: number = Date.now();

    await settle(probeMonitorWithDeadline(monitor));

    // Four attempts of 60.8 s, three pauses, and the 20 s traceroute.
    expect(Date.now() - startedAt).toBe(246 * SECOND + 200 + 20 * SECOND);
    expect(traceTimeouts).toEqual([20 * SECOND]);
  });
});
