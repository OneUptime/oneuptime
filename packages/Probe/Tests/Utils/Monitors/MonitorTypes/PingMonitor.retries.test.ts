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
import IPv4 from "Common/Types/IP/IPv4";
import IPv6 from "Common/Types/IP/IPv6";
import ProbeAttempt from "Common/Types/Probe/ProbeAttempt";
import Sleep from "Common/Types/Sleep";
import ping from "ping";
import OnlineCheck from "../../../../Utils/OnlineCheck";
import PingMonitor, {
  PingResponse,
} from "../../../../Utils/Monitors/MonitorTypes/PingMonitor";

/*
 * PingMonitor.ping's retry option counts retries AFTER the first attempt:
 * 0 probes once, 2 probes up to three times. It used to be read with `||`
 * and compared with `<`, so 0 probed five times and 2 probed twice.
 *
 * The OS ping binary is never forked: ping.promise.probe is spied on, and
 * the one-second sleep between attempts is mocked out.
 */

function makePingResult(
  overrides?: Partial<ping.PingResponse>,
): ping.PingResponse {
  return {
    inputHost: "10.0.0.5",
    host: "10.0.0.5",
    numeric_host: "10.0.0.5",
    alive: true,
    output: "5 packets transmitted, 5 packets received, 0.0% packet loss",
    time: 1.2,
    times: [1.2, 1.4, 1.3, 1.2, 1.4],
    min: "1.200",
    max: "1.400",
    avg: "1.300",
    stddev: "0.100",
    packetLoss: "0.000",
    ...overrides,
  };
}

function makeDeadResult(): ping.PingResponse {
  return makePingResult({
    alive: false,
    output: "5 packets transmitted, 0 packets received, 100.0% packet loss",
    time: "unknown",
    times: [],
    min: "unknown",
    max: "unknown",
    avg: "unknown",
    stddev: "unknown",
    packetLoss: "100.000",
  });
}

function attemptNumbers(response: PingResponse | null): Array<number> {
  return (response?.probeAttempts || []).map(
    (attempt: ProbeAttempt): number => {
      return attempt.attemptNumber;
    },
  );
}

// eslint-disable-next-line @typescript-eslint/typedef
let probeSpy = jest.spyOn(ping.promise, "probe");
// eslint-disable-next-line @typescript-eslint/typedef
let sleepSpy = jest.spyOn(Sleep, "sleep");

beforeEach(() => {
  probeSpy = jest
    .spyOn(ping.promise, "probe")
    .mockResolvedValue(makeDeadResult());
  sleepSpy = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
  jest
    .spyOn(OnlineCheck, "canProbeMonitorPingMonitors")
    .mockResolvedValue(true);
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("PingMonitor.ping retries on a host that never answers", () => {
  test("retry 0 probes exactly once", async () => {
    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { retry: 0, isOnlineCheckRequest: true },
    );

    expect(response?.isOnline).toBe(false);
    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(response?.totalAttempts).toBe(1);
    expect(attemptNumbers(response)).toEqual([1]);
    expect(sleepSpy).not.toHaveBeenCalled();
  });

  test("retry 2 probes exactly three times", async () => {
    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { retry: 2, isOnlineCheckRequest: true },
    );

    expect(response?.isOnline).toBe(false);
    expect(probeSpy).toHaveBeenCalledTimes(3);
    expect(response?.totalAttempts).toBe(3);
    expect(attemptNumbers(response)).toEqual([1, 2, 3]);
    expect(sleepSpy).toHaveBeenCalledTimes(2);
  });

  test("no retry option keeps the five-attempt default", async () => {
    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { isOnlineCheckRequest: true },
    );

    expect(probeSpy).toHaveBeenCalledTimes(5);
    expect(response?.totalAttempts).toBe(5);
  });

  test("retry 0 does not retry a rejected probe either", async () => {
    probeSpy.mockRejectedValue(new Error("spawn ping ENOENT"));

    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { retry: 0, isOnlineCheckRequest: true },
    );

    expect(response?.isOnline).toBe(false);
    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(response?.totalAttempts).toBe(1);
  });

  test("the timeout cause counts every attempt made", async () => {
    probeSpy.mockRejectedValue(new Error("timeout exceeded"));

    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { retry: 2, isOnlineCheckRequest: true },
    );

    expect(probeSpy).toHaveBeenCalledTimes(3);
    expect(response?.isTimeout).toBe(true);
    expect(response?.failureCause).toBe(
      "Request was tried 3 times and it timed out.",
    );
  });
});

describe("PingMonitor.ping retries on a slow reply", () => {
  test.each([
    [0, 1],
    [1, 2],
  ])(
    "a reply slower than ten seconds with retry %i is probed %i time(s)",
    async (retry: number, expectedAttempts: number) => {
      probeSpy.mockResolvedValue(
        makePingResult({
          time: 10001,
          times: [10001],
          min: "10001.000",
          max: "10001.000",
          avg: "10001.000",
        }),
      );

      const response: PingResponse | null = await PingMonitor.ping(
        new IPv4("10.0.0.5"),
        { retry, isOnlineCheckRequest: true },
      );

      expect(response?.isOnline).toBe(true);
      expect(probeSpy).toHaveBeenCalledTimes(expectedAttempts);
      expect(response?.totalAttempts).toBe(expectedAttempts);
    },
  );
});

test("recovers after a timed-out ping and keeps the failed attempt", async () => {
  probeSpy
    .mockRejectedValueOnce(new Error("timeout exceeded"))
    .mockResolvedValue(makePingResult());
  const response: PingResponse | null = await PingMonitor.ping(
    new IPv4("10.0.0.5"),
    { retry: 3, isOnlineCheckRequest: true },
  );
  expect(response?.isOnline).toBe(true);
  expect(response?.totalAttempts).toBe(2);
  expect(response?.probeAttempts?.[0]?.failureCause).toContain("timeout");
  expect(response?.probeAttempts?.[1]?.isOnline).toBe(true);
  expect(probeSpy).toHaveBeenCalledTimes(2);
  expect(sleepSpy).toHaveBeenCalledTimes(1);
});

describe("PingMonitor.ping fast-fail on permanent probe infra errors (#12027)", () => {
  test.each([
    ["Operation not permitted", "ping: socket: Operation not permitted\n"],
    ["missing CAP_NET_RAW", "ping: missing CAP_NET_RAW capability\n"],
    ["missing ping binary", "ping: not found\n"],
    ["spawn ENOENT in output", "spawn /bin/ping ENOENT\n"],
    ["permission denied", "ping: permission denied\n"],
  ])(
    "fails fast in 1 attempt with 0 sleeps on %s even when retry=4",
    async (_label: string, output: string) => {
      probeSpy.mockResolvedValue(
        makePingResult({
          alive: false,
          output,
          time: "unknown",
          times: [],
          min: "unknown",
          max: "unknown",
          avg: "unknown",
          stddev: "unknown",
          packetLoss: "unknown",
        }),
      );

      const response: PingResponse | null = await PingMonitor.ping(
        new IPv4("10.0.0.5"),
        { retry: 4, isOnlineCheckRequest: true },
      );

      expect(response?.isOnline).toBe(false);
      expect(probeSpy).toHaveBeenCalledTimes(1);
      expect(response?.totalAttempts).toBe(1);
      expect(sleepSpy).not.toHaveBeenCalled();
      expect(response?.failureCause).toContain("ICMP ping is not usable");
    },
  );

  test.each([
    [
      "IPv6 Cannot assign requested address",
      "ping6: connect: Cannot assign requested address\n",
    ],
    [
      "IPv6 disabled in kernel",
      "ping6: socket: Address family not supported by protocol\n",
    ],
    ["IPv6 Network is unreachable", "ping6: connect: Network is unreachable\n"],
  ])(
    "fails fast in 1 attempt with 0 sleeps on missing IPv6 (%s) even when retry=4",
    async (_label: string, output: string) => {
      probeSpy.mockResolvedValue(
        makePingResult({
          inputHost: "2001:db8::1",
          host: "2001:db8::1",
          numeric_host: "2001:db8::1",
          alive: false,
          output,
          time: "unknown",
          times: [],
          min: "unknown",
          max: "unknown",
          avg: "unknown",
          stddev: "unknown",
          packetLoss: "unknown",
        }),
      );

      const response: PingResponse | null = await PingMonitor.ping(
        new IPv6("2001:db8::1"),
        { retry: 4, isOnlineCheckRequest: true },
      );

      expect(response?.isOnline).toBe(false);
      expect(probeSpy).toHaveBeenCalledTimes(1);
      expect(response?.totalAttempts).toBe(1);
      expect(sleepSpy).not.toHaveBeenCalled();
      expect(response?.failureCause).toContain(
        "This probe cannot send IPv6 traffic",
      );
    },
  );

  test.each([
    [
      "ENOENT error code",
      Object.assign(new Error("spawn ping ENOENT"), { code: "ENOENT" }),
    ],
    [
      "EPERM error code",
      Object.assign(new Error("socket failed"), { code: "EPERM" }),
    ],
    [
      "EACCES error code",
      Object.assign(new Error("permission denied"), { code: "EACCES" }),
    ],
    [
      "EAFNOSUPPORT error code",
      Object.assign(new Error("address family unsupported"), {
        code: "EAFNOSUPPORT",
      }),
    ],
    ["CAP_NET_RAW message", new Error("Missing CAP_NET_RAW capability")],
  ])(
    "fails fast when ping.promise.probe rejects with %s even when retry=4",
    async (_label: string, err: Error) => {
      probeSpy.mockRejectedValue(err);

      const response: PingResponse | null = await PingMonitor.ping(
        new IPv4("10.0.0.5"),
        { retry: 4, isOnlineCheckRequest: true },
      );

      expect(response?.isOnline).toBe(false);
      expect(probeSpy).toHaveBeenCalledTimes(1);
      expect(response?.totalAttempts).toBe(1);
      expect(sleepSpy).not.toHaveBeenCalled();
    },
  );

  test("still retries transient failures like uncertain IPv4 No route to host and DNS failures", async () => {
    probeSpy.mockResolvedValue(
      makePingResult({
        alive: false,
        output: "ping: sendto: No route to host\n",
        time: "unknown",
        times: [],
        min: "unknown",
        max: "unknown",
        avg: "unknown",
        stddev: "unknown",
        packetLoss: "unknown",
      }),
    );

    const response: PingResponse | null = await PingMonitor.ping(
      new IPv4("10.0.0.5"),
      { retry: 2, isOnlineCheckRequest: true },
    );

    expect(response?.isOnline).toBe(false);
    expect(probeSpy).toHaveBeenCalledTimes(3);
    expect(sleepSpy).toHaveBeenCalledTimes(2);
  });
});
