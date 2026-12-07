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
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import { PingFallbackCause } from "Common/Types/Probe/PingFallback";
import ProbeMonitorResponse from "Common/Types/Probe/ProbeMonitorResponse";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger from "Common/Server/Utils/Logger";
import MonitorUtil from "../../Utils/Monitors/Monitor";
import PingMonitor from "../../Utils/Monitors/MonitorTypes/PingMonitor";
import PortMonitor from "../../Utils/Monitors/MonitorTypes/PortMonitor";
import ProbeCapabilityCheck from "../../Utils/ProbeCapabilityCheck";

/*
 * A PING CHECKED OVER TCP PORT 80 SAYS SO, AND WHY (#12955).
 *
 * A probe that cannot send ICMP pings checks Ping and IP monitors with a
 * TCP connection to port 80. Its result now says so - the port, whether
 * the probe cannot ping or ICMP is blocked on its way out, and what its
 * ICMP self-check found - so the monitor's latest result can show why a
 * host that answers pings reads Offline. A real ping says nothing of it.
 */

async function checkPing(
  monitorType: MonitorType = MonitorType.Ping,
): Promise<ProbeMonitorResponse> {
  const step: MonitorStep = new MonitorStep();
  step.data!.monitorDestination = new Hostname("router.example.com");

  const result: ProbeMonitorResponse | null =
    await MonitorUtil.probeMonitorStep({
      monitorStep: step,
      monitorType: monitorType,
      monitorId: ObjectID.generate(),
      projectId: ObjectID.generate(),
    });

  expect(result).not.toBeNull();

  return result!;
}

beforeEach(() => {
  ProbeCapabilityCheck.resetForTests();
  LocalCache.setString(
    "PROBE",
    "PROBE_ID",
    "11111111-2222-3333-4444-555555555555",
  );
  jest.spyOn(logger, "warn").mockImplementation(() => {});
  jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "info").mockImplementation(() => {});
  jest.spyOn(logger, "debug").mockImplementation(() => {});
  jest.spyOn(PingMonitor, "ping").mockResolvedValue({
    isOnline: true,
    responseTimeInMS: new PositiveNumber(5),
    failureCause: "",
  });
  jest.spyOn(PortMonitor, "ping").mockResolvedValue({
    isOnline: false,
    responseTimeInMS: new PositiveNumber(8),
    failureCause: "connect ECONNREFUSED 10.0.0.1:80",
  });
});

afterEach(() => {
  ProbeCapabilityCheck.resetForTests();
  jest.restoreAllMocks();
});

describe("a Ping or IP check's result", () => {
  test("on a probe without CAP_NET_RAW, says it was a TCP connection to port 80, and why", async () => {
    ProbeCapabilityCheck.markIcmpDegraded({
      error: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      fallbackActive: true,
    });

    for (const monitorType of [MonitorType.Ping, MonitorType.IP]) {
      const result: ProbeMonitorResponse = await checkPing(monitorType);

      expect(result.pingFallback).toEqual({
        port: 80,
        cause: PingFallbackCause.NoIcmpOnProbe,
        reason: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      });
      // What the port check found is the result, as it was.
      expect(result.isOnline).toBe(false);
      expect(result.failureCause).toBe("connect ECONNREFUSED 10.0.0.1:80");
    }
  });

  test("on a probe whose ICMP is blocked on its way out, says that", async () => {
    ProbeCapabilityCheck.markOutboundIcmpBlocked({
      error:
        "Outbound ICMP checks are blocked by the network or cloud provider; temporarily falling back to TCP port 80 checks until ICMP recovers.",
    });

    const result: ProbeMonitorResponse = await checkPing();

    expect(result.pingFallback?.cause).toBe(
      PingFallbackCause.IcmpBlockedOutbound,
    );
    expect(result.pingFallback?.reason).toContain("Outbound ICMP");
  });

  test("a real ping says nothing of it", async () => {
    const result: ProbeMonitorResponse = await checkPing();

    expect(result.pingFallback).toBeUndefined();
    expect(result.isOnline).toBe(true);
  });

  test("once ICMP recovers, the next check is a ping again", async () => {
    ProbeCapabilityCheck.markIcmpDegraded({
      error: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      fallbackActive: true,
    });
    expect((await checkPing()).pingFallback).toBeDefined();

    ProbeCapabilityCheck.markIcmpHealthy();
    expect((await checkPing()).pingFallback).toBeUndefined();
  });
});
