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
import API from "Common/Utils/API";
import { JSONObject } from "Common/Types/JSON";
import logger from "Common/Server/Utils/Logger";
import OnlineCheck from "../../Utils/OnlineCheck";
import ProbeCapabilityCheck from "../../Utils/ProbeCapabilityCheck";
import Register from "../../Services/Register";

/*
 * WHEN A PROBE REPORTS ITSELF OFFLINE, AT EACH START (#12968).
 *
 * A probe that only cannot ping - no CAP_NET_RAW, or ICMP blocked on its
 * way out - is not offline: it checks ping monitors over TCP port 80, and
 * its ICMP self-check shows on its page and in OneUptime Health. It reports
 * nothing, so nobody is emailed "Probe Offline" at each start of each of its
 * replicas. One that cannot reach websites or ports reports what failed,
 * ping included.
 */

const STATUS_REPORT_ROUTE: string = "/probe/status-report/offline";

/*
 * API.fetch is generic, so its spy is read through the calls it saw: the
 * requests the probe sent.
 */
interface FetchSpy {
  mock: { calls: Array<Array<unknown>> };
}

let fetch: FetchSpy;

function given(data: {
  icmpCapable: boolean;
  canPing: boolean;
  canReachWebsites: boolean;
  canReachPorts: boolean;
}): void {
  jest.spyOn(ProbeCapabilityCheck, "checkIcmpCapability").mockResolvedValue({
    icmpCapable: data.icmpCapable,
    icmpError: data.icmpCapable
      ? null
      : "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
    icmpFallbackActive: false,
    checkedAt: new Date(),
  });
  jest
    .spyOn(OnlineCheck, "canProbeMonitorPingMonitors")
    .mockResolvedValue(data.canPing);
  jest
    .spyOn(OnlineCheck, "canProbeMonitorWebsiteMonitors")
    .mockResolvedValue(data.canReachWebsites);
  jest
    .spyOn(OnlineCheck, "canProbeMonitorPortMonitors")
    .mockResolvedValue(data.canReachPorts);
}

// The status reports the probe sent, as it sent them.
function reports(): Array<JSONObject> {
  return fetch.mock.calls
    .map((call: Array<unknown>) => {
      return call[0] as { url: { toString: () => string }; data: JSONObject };
    })
    .filter((request: { url: { toString: () => string } }) => {
      return request.url.toString().endsWith(STATUS_REPORT_ROUTE);
    })
    .map((request: { data: JSONObject }) => {
      return request.data["statusReport"] as JSONObject;
    });
}

beforeEach(() => {
  ProbeCapabilityCheck.resetForTests();
  jest.spyOn(logger, "warn").mockImplementation(() => {});
  jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "info").mockImplementation(() => {});
  jest.spyOn(logger, "debug").mockImplementation(() => {});
  fetch = jest.spyOn(API, "fetch").mockResolvedValue({} as never);
});

afterEach(() => {
  ProbeCapabilityCheck.resetForTests();
  jest.restoreAllMocks();
});

describe("Register.reportIfOffline", () => {
  test("a probe without CAP_NET_RAW, started 5 times, reports nothing", async () => {
    given({
      icmpCapable: false,
      canPing: false,
      canReachWebsites: true,
      canReachPorts: true,
    });

    for (let start: number = 0; start < 5; start++) {
      await Register.reportIfOffline();
    }

    expect(reports()).toEqual([]);
    // It still checks ping monitors over TCP port 80, and says why.
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);
    expect(ProbeCapabilityCheck.getSnapshot().icmpError).toContain(
      "CAP_NET_RAW",
    );
  });

  test("a probe whose ping is blocked on its way out reports nothing", async () => {
    given({
      icmpCapable: true,
      canPing: false,
      canReachWebsites: true,
      canReachPorts: true,
    });

    await Register.reportIfOffline();

    expect(reports()).toEqual([]);
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);
  });

  test("a probe that cannot reach websites reports it, and that it cannot ping", async () => {
    given({
      icmpCapable: false,
      canPing: false,
      canReachWebsites: false,
      canReachPorts: true,
    });

    await Register.reportIfOffline();

    expect(reports()).toHaveLength(1);
    expect(reports()[0]).toMatchObject({
      isWebsiteCheckOffline: true,
      isPingCheckOffline: true,
      isPortCheckOffline: false,
    });
  });

  test("a probe that cannot reach ports reports it", async () => {
    given({
      icmpCapable: true,
      canPing: true,
      canReachWebsites: true,
      canReachPorts: false,
    });

    await Register.reportIfOffline();

    expect(reports()).toHaveLength(1);
    expect(reports()[0]).toMatchObject({
      isWebsiteCheckOffline: false,
      isPingCheckOffline: false,
      isPortCheckOffline: true,
    });
  });

  test("a probe that reaches everything reports nothing", async () => {
    given({
      icmpCapable: true,
      canPing: true,
      canReachWebsites: true,
      canReachPorts: true,
    });

    await Register.reportIfOffline();

    expect(reports()).toEqual([]);
  });
});
