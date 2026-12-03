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
import Hostname from "Common/Types/API/Hostname";
import URL from "Common/Types/API/URL";
import IPv4 from "Common/Types/IP/IPv4";
import IPv6 from "Common/Types/IP/IPv6";
import MonitorStep, {
  DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS,
  DEFAULT_PING_REQUEST_TIMEOUT_IN_MS,
} from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import Port from "Common/Types/Port";
import logger from "Common/Server/Utils/Logger";
import MonitorUtil from "../../../Utils/Monitors/Monitor";
import PingMonitor, {
  PingResponse,
} from "../../../Utils/Monitors/MonitorTypes/PingMonitor";
import PortMonitor, {
  PingOptions,
  PortMonitorResponse,
} from "../../../Utils/Monitors/MonitorTypes/PortMonitor";
import ProbeCapabilityCheck from "../../../Utils/ProbeCapabilityCheck";

/*
 * THE TIMEOUT A PING OR IP STEP IS CHECKED WITH (OneUptime issue #12301).
 *
 * A Ping or IP step that sets no Request Timeout waits 5 seconds for a
 * reply: the wait starts after the last of an attempt's echo requests, and
 * the 60 seconds every other check waits only made an attempt at a host
 * that is down last a minute. A step that sets a timeout keeps it, and the
 * port-80 check that stands in when the probe cannot ping waits as long,
 * since it is the same field. Every other type keeps its 60 seconds.
 */

const ONLINE: PingResponse & PortMonitorResponse = {
  isOnline: true,
  failureCause: "",
  probeAttempts: [],
  totalAttempts: 1,
};

let timeoutsInMs: Array<number> = [];
let pingedBy: Array<"icmp" | "port"> = [];

function makeStep(requestTimeoutInMs?: number): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.id = ObjectID.generate();
  step.data = {
    ...(step.data as NonNullable<MonitorStep["data"]>),
    monitorDestination: new IPv4("192.0.2.5"),
    monitorDestinationPort: new Port(443),
    retryCount: 0,
  };

  if (requestTimeoutInMs !== undefined) {
    step.setRequestTimeoutInMs(requestTimeoutInMs);
  }

  return step;
}

async function check(
  monitorType: MonitorType,
  requestTimeoutInMs?: number,
): Promise<void> {
  timeoutsInMs = [];
  pingedBy = [];

  await MonitorUtil.probeMonitorStep({
    monitorStep: makeStep(requestTimeoutInMs),
    monitorType: monitorType,
    monitorId: ObjectID.generate(),
    projectId: ObjectID.generate(),
  });
}

beforeEach(() => {
  jest.spyOn(logger, "debug").mockImplementation(() => {});
  jest.spyOn(logger, "info").mockImplementation(() => {});
  jest
    .spyOn(ProbeCapabilityCheck, "isIcmpFallbackActive")
    .mockReturnValue(false);

  jest
    .spyOn(PingMonitor, "ping")
    .mockImplementation(
      async (
        _host: Hostname | IPv4 | IPv6 | URL,
        options?: { timeout?: { toNumber: () => number } | undefined },
      ): Promise<PingResponse> => {
        timeoutsInMs.push(Number(options?.timeout?.toNumber()));
        pingedBy.push("icmp");
        return ONLINE;
      },
    );

  jest
    .spyOn(PortMonitor, "ping")
    .mockImplementation(
      async (
        _host: Hostname | IPv4 | IPv6 | URL,
        _port: Port,
        options?: PingOptions,
      ): Promise<PortMonitorResponse> => {
        timeoutsInMs.push(Number(options?.timeout?.toNumber()));
        pingedBy.push("port");
        return ONLINE;
      },
    );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the request timeout a Ping or IP step is checked with (#12301)", () => {
  test.each([MonitorType.Ping, MonitorType.IP])(
    "%s waits 5 s for a reply when the step sets no timeout",
    async (monitorType: MonitorType) => {
      await check(monitorType);

      expect(DEFAULT_PING_REQUEST_TIMEOUT_IN_MS).toBe(5000);
      expect(pingedBy).toEqual(["icmp"]);
      expect(timeoutsInMs).toEqual([DEFAULT_PING_REQUEST_TIMEOUT_IN_MS]);
    },
  );

  test.each([MonitorType.Ping, MonitorType.IP])(
    "%s keeps a timeout the step sets, up to the maximum",
    async (monitorType: MonitorType) => {
      await check(monitorType, 30000);
      expect(timeoutsInMs).toEqual([30000]);

      await check(monitorType, 2000);
      expect(timeoutsInMs).toEqual([2000]);

      await check(monitorType, 120000);
      expect(timeoutsInMs).toEqual([60000]);
    },
  );

  test("the port-80 check that stands in when the probe cannot ping waits as long", async () => {
    jest
      .spyOn(ProbeCapabilityCheck, "isIcmpFallbackActive")
      .mockReturnValue(true);

    await check(MonitorType.Ping);
    expect(pingedBy).toEqual(["port"]);
    expect(timeoutsInMs).toEqual([DEFAULT_PING_REQUEST_TIMEOUT_IN_MS]);

    await check(MonitorType.IP, 30000);
    expect(pingedBy).toEqual(["port"]);
    expect(timeoutsInMs).toEqual([30000]);
  });

  test("a Port step still waits 60 s when it sets no timeout", async () => {
    await check(MonitorType.Port);

    expect(pingedBy).toEqual(["port"]);
    expect(timeoutsInMs).toEqual([DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS]);
    expect(DEFAULT_MONITOR_REQUEST_TIMEOUT_IN_MS).toBe(60000);
  });
});
