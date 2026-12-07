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
import type { SpyInstance } from "jest-mock";
import Hostname from "Common/Types/API/Hostname";
import IPv4 from "Common/Types/IP/IPv4";
import IPv6 from "Common/Types/IP/IPv6";
import ping from "ping";
import PingMonitor, {
  DeviceReachabilityCheck,
} from "../../../../Utils/Monitors/MonitorTypes/PingMonitor";
import NetworkDeviceBatchPing from "../../../../Utils/NetworkDevice/NetworkDeviceBatchPing";

/*
 * checkReachability with the fping that the devices of one turn share
 * (OneUptime issue #12650, NetworkDeviceBatchPing).
 *
 * fping's answer stands for a device that answered an echo: reachable,
 * with fping's round-trip time and loss, and no ping is run. A device that
 * answered neither is checked with ping, as before, less the try fping
 * made, so ping still says why it failed. A device fping is not used for -
 * alone in its turn, a host name, an IPv6 address, no fping - is checked
 * with ping exactly as before.
 *
 * Neither fping nor the OS ping is run: NetworkDeviceBatchPing.ping and
 * ping.promise.probe are spied on.
 */

function makePingResult(
  overrides?: Partial<ping.PingResponse>,
): ping.PingResponse {
  return {
    inputHost: "10.0.0.5",
    host: "10.0.0.5",
    numeric_host: "10.0.0.5",
    alive: true,
    output: "2 packets transmitted, 2 packets received, 0.0% packet loss",
    time: 1.2,
    times: [1.2, 1.4],
    min: "1.200",
    max: "1.400",
    avg: "1.300",
    stddev: "0.100",
    packetLoss: "0.000",
    ...overrides,
  };
}

function makeDeadResult(
  overrides?: Partial<ping.PingResponse>,
): ping.PingResponse {
  return makePingResult({
    alive: false,
    output: "2 packets transmitted, 0 packets received, 100.0% packet loss",
    time: "unknown",
    times: [],
    min: "unknown",
    max: "unknown",
    avg: "unknown",
    stddev: "unknown",
    packetLoss: "100.000",
    ...overrides,
  });
}

let probeSpy: SpyInstance<typeof ping.promise.probe>;
let batchSpy: SpyInstance<typeof NetworkDeviceBatchPing.ping>;

beforeEach(() => {
  probeSpy = jest
    .spyOn(ping.promise, "probe")
    .mockResolvedValue(makePingResult());
  // Through to the real one unless a test says what fping answered.
  batchSpy = jest.spyOn(NetworkDeviceBatchPing, "ping");
});

afterEach(() => {
  jest.restoreAllMocks();
});

function check(
  data: { timeoutMs?: number; retries?: number } = {},
): Promise<DeviceReachabilityCheck> {
  return PingMonitor.checkReachability({
    host: new IPv4("10.0.0.5"),
    ...data,
  });
}

describe("a device that answered fping", () => {
  test("is reachable with fping's average round trip and no loss, and ping is not run", async () => {
    batchSpy.mockResolvedValue([0.5, 0.7]);

    expect(await check()).toEqual({
      isOnline: true,
      avgRttMs: 0.6,
      packetLossPercent: 0,
      failureCause: "",
    });
    expect(probeSpy).not.toHaveBeenCalled();
  });

  test("one echo of two answered: reachable, with half the echoes lost and the time of the one", async () => {
    batchSpy.mockResolvedValue([null, 1500]);

    expect(await check()).toEqual({
      isOnline: true,
      avgRttMs: 1500,
      packetLossPercent: 50,
      failureCause: "",
    });
    expect(probeSpy).not.toHaveBeenCalled();
  });

  test("the average is kept to three decimals, as ping gives it", async () => {
    batchSpy.mockResolvedValue([0.035, 0.0496]);

    expect((await check()).avgRttMs).toBe(0.042);
  });
});

describe("a device that answered neither echo fping sent", () => {
  test("is checked with ping once - fping's was the first try - and ping's cause is reported", async () => {
    batchSpy.mockResolvedValue([null, null]);
    probeSpy.mockResolvedValue(makeDeadResult());

    const result: DeviceReachabilityCheck = await check();

    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(result.isOnline).toBe(false);
    expect(result.packetLossPercent).toBe(100);
    expect(result.failureCause).toContain("10.0.0.5");
  });

  test("answers ping: reachable, with ping's numbers", async () => {
    batchSpy.mockResolvedValue([null, null]);

    expect(await check()).toEqual({
      isOnline: true,
      avgRttMs: 1.3,
      packetLossPercent: 0,
      failureCause: "",
    });
    expect(probeSpy).toHaveBeenCalledTimes(1);
  });

  test("with no retry asked for, ping still runs once, for the cause", async () => {
    batchSpy.mockResolvedValue([null, null]);
    probeSpy.mockResolvedValue(makeDeadResult());

    await check({ retries: 0 });

    expect(probeSpy).toHaveBeenCalledTimes(1);
  });

  test("with two retries asked for, ping runs twice", async () => {
    batchSpy.mockResolvedValue([null, null]);
    probeSpy.mockResolvedValue(makeDeadResult());

    await check({ retries: 2 });

    expect(probeSpy).toHaveBeenCalledTimes(2);
  });

  test("a broken ping layer is still named as the cause, not 'host down'", async () => {
    batchSpy.mockResolvedValue([null, null]);
    probeSpy.mockResolvedValue(
      makeDeadResult({
        output: "ping: socket: Operation not permitted",
        packetLoss: "unknown",
      }),
    );

    const result: DeviceReachabilityCheck = await check();

    expect(result.isOnline).toBe(false);
    expect(result.failureCause).toContain("ICMP ping is not usable");
  });
});

describe("a device fping is not used for", () => {
  test("is checked with ping as before: two tries when neither answers", async () => {
    batchSpy.mockResolvedValue(null);
    probeSpy.mockResolvedValue(makeDeadResult());

    const result: DeviceReachabilityCheck = await check();

    expect(probeSpy).toHaveBeenCalledTimes(2);
    expect(result.isOnline).toBe(false);
  });

  test("alone in its turn, it is left to ping by the real batch, which runs no fping", async () => {
    const result: DeviceReachabilityCheck = await check();

    expect(batchSpy).toHaveBeenCalledTimes(1);
    expect(await batchSpy.mock.results[0]!.value).toBeNull();
    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(result.isOnline).toBe(true);
  });

  test("a host name and an IPv6 address are left to ping, which reports what a name resolved to", async () => {
    probeSpy.mockResolvedValue(
      makePingResult({
        inputHost: "core-sw-01.example",
        numeric_host: "10.0.0.1",
      }),
    );

    const named: DeviceReachabilityCheck = await PingMonitor.checkReachability({
      host: new Hostname("core-sw-01.example"),
    });
    const v6: DeviceReachabilityCheck = await PingMonitor.checkReachability({
      host: new IPv6("2001:db8::1"),
    });

    expect(await batchSpy.mock.results[0]!.value).toBeNull();
    expect(await batchSpy.mock.results[1]!.value).toBeNull();
    expect(named.resolvedAddress).toBe("10.0.0.1");
    expect(v6.isOnline).toBe(true);
    expect(probeSpy).toHaveBeenCalledTimes(2);
  });

  test("should the batch ever throw, the device is checked with ping and the check still never throws", async () => {
    batchSpy.mockRejectedValue(new Error("unexpected"));

    const result: DeviceReachabilityCheck = await check();

    expect(result.isOnline).toBe(true);
    expect(probeSpy).toHaveBeenCalledTimes(1);
  });
});

describe("what fping is asked", () => {
  test("the device's address, two echoes, and its wait in whole seconds, as ping is given it", async () => {
    batchSpy.mockResolvedValue([1, 1]);

    await check({ timeoutMs: 2500 });

    expect(batchSpy).toHaveBeenCalledWith({
      address: "10.0.0.5",
      echoes: 2,
      replyWaitInMs: 3000,
    });
  });

  test("five seconds when the device gives no wait", async () => {
    batchSpy.mockResolvedValue([1, 1]);

    await check();

    expect(batchSpy).toHaveBeenCalledWith({
      address: "10.0.0.5",
      echoes: 2,
      replyWaitInMs: 5000,
    });
  });
});
