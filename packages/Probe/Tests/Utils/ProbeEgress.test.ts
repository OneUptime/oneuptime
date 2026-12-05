import OnlineCheck from "../../Utils/OnlineCheck";
import ProbeEgress, { ReferenceSitesVerdict } from "../../Utils/ProbeEgress";
import ProbeEgressTarget, {
  ProbeEgressCheckTarget,
} from "../../Utils/ProbeEgressTarget";
import WebsiteMonitor from "../../Utils/Monitors/MonitorTypes/WebsiteMonitor";
import PingMonitor from "../../Utils/Monitors/MonitorTypes/PingMonitor";
import PortMonitor from "../../Utils/Monitors/MonitorTypes/PortMonitor";
import logger from "Common/Server/Utils/Logger";
import { ProbeEgress as ProbeEgressReport } from "Common/Types/Probe/ProbeEgress";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  it,
  jest,
} from "@jest/globals";
import type { Mock, SpyInstance } from "jest-mock";

/*
 * A SELF-HOSTED PROBE THAT LEARNS WHETHER IT HAS INTERNET ACCESS (#12957).
 *
 * It asks the reference sites when it starts and every ten minutes. One
 * that never reached them is air-gapped and reports every failed check as
 * it always did. One that reached them and then cannot has lost its access:
 * it says so once, reports when and why, and holds the results of failed
 * checks of public addresses it runs on schedule, while it still reports
 * those of private ones - unless PROBE_HOLD_RESULTS_WHEN_OFFLINE=false.
 */

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    get IsBillingEnabled(): boolean {
      return false;
    },
  };
});

jest.mock("../../Utils/Monitors/MonitorTypes/WebsiteMonitor", () => {
  return { __esModule: true, default: { ping: jest.fn() } };
});

jest.mock("../../Utils/Monitors/MonitorTypes/PingMonitor", () => {
  return { __esModule: true, default: { ping: jest.fn() } };
});

jest.mock("../../Utils/Monitors/MonitorTypes/PortMonitor", () => {
  return { __esModule: true, default: { ping: jest.fn() } };
});

type ReferenceResult = { isOnline: boolean; failureCause?: string } | null;
type ReferenceMock = Mock<
  (...args: Array<unknown>) => Promise<ReferenceResult>
>;

const websitePing: ReferenceMock =
  WebsiteMonitor.ping as unknown as ReferenceMock;
const pingPing: ReferenceMock = PingMonitor.ping as unknown as ReferenceMock;
const portPing: ReferenceMock = PortMonitor.ping as unknown as ReferenceMock;

const PUBLIC_WEBSITE: ProbeEgressCheckTarget = {
  monitorId: "monitor-public-website",
  hosts: ["93.184.216.34"],
};
const PUBLIC_PING: ProbeEgressCheckTarget = {
  monitorId: "monitor-public-ping",
  hosts: ["1.1.1.1"],
};
const PRIVATE_DATABASE: ProbeEgressCheckTarget = {
  monitorId: "monitor-private-database",
  hosts: ["10.0.0.12"],
};

const UNREACHABLE: ReferenceResult = {
  isOnline: false,
  failureCause: "getaddrinfo EAI_AGAIN",
};

let warn: SpyInstance<typeof logger.warn>;
let info: SpyInstance<typeof logger.info>;

// Whether a failed check of `target`, run on schedule, is reported.
function isReported(
  target: ProbeEgressCheckTarget,
  ask: () => Promise<boolean> = (): Promise<boolean> => {
    return OnlineCheck.canProbeMonitorWebsiteMonitors();
  },
): Promise<boolean> {
  return ProbeEgress.runForCheck(target, ask);
}

function start(holdsResults: boolean = true): Promise<void> {
  ProbeEgress.resetForTests({ holdsResults: holdsResults });

  return ProbeEgress.learn(OnlineCheck.checkWebsiteReferences);
}

/*
 * The reference sites stop answering. The answer they gave last is kept 15
 * seconds (OnlineCheck): past them, as ten minutes later.
 */
function loseInternet(): void {
  websitePing.mockResolvedValue(UNREACHABLE);
  OnlineCheck.clearCache();
}

beforeEach(() => {
  OnlineCheck.clearCache();
  ProbeEgress.resetForTests();
  websitePing.mockReset();
  pingPing.mockReset();
  portPing.mockReset();
  websitePing.mockResolvedValue({ isOnline: true });
  pingPing.mockResolvedValue({ isOnline: true });
  portPing.mockResolvedValue({ isOnline: true });
  warn = jest.spyOn(logger, "warn").mockImplementation(() => {});
  info = jest.spyOn(logger, "info").mockImplementation(() => {});
});

afterEach(() => {
  ProbeEgress.resetForTests();
  jest.restoreAllMocks();
});

describe("a probe that never reached the reference sites (air-gapped)", () => {
  it("reports every failed check as it always did, and asks nothing more", async () => {
    websitePing.mockResolvedValue(UNREACHABLE);

    await start();

    expect(websitePing).toHaveBeenCalledTimes(5);
    expect(await isReported(PUBLIC_WEBSITE)).toBe(true);
    expect(
      await isReported(PUBLIC_PING, () => {
        return OnlineCheck.canProbeMonitorPingMonitors();
      }),
    ).toBe(true);
    expect(websitePing).toHaveBeenCalledTimes(5);
    expect(pingPing).not.toHaveBeenCalled();

    const report: ProbeEgressReport | undefined = ProbeEgress.getReport();

    expect(report).toMatchObject({
      reachable: false,
      hasReached: false,
      lostAt: null,
      heldMonitorCount: 0,
    });
    expect(warn).not.toHaveBeenCalled();
  });

  it("reports nothing before it first asked", () => {
    expect(ProbeEgress.getReport()).toBeUndefined();
  });
});

describe("a probe that reached the reference sites and then cannot", () => {
  it("notices within the ten-minute check, and says when and why once", async () => {
    await start();
    expect(ProbeEgress.getReport()).toMatchObject({
      reachable: true,
      hasReached: true,
      lostAt: null,
      error: null,
    });

    loseInternet();
    await ProbeEgress.learn(OnlineCheck.checkWebsiteReferences);
    await ProbeEgress.learn(OnlineCheck.checkWebsiteReferences);

    const report: ProbeEgressReport | undefined = ProbeEgress.getReport();

    expect(report?.reachable).toBe(false);
    expect(report?.hasReached).toBe(true);
    expect(typeof report?.lostAt).toBe("string");
    expect(report?.error).toBe("apple.com: getaddrinfo EAI_AGAIN");
    expect(report?.holdsResults).toBe(true);
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0]![0])).toContain(
      "This probe lost its internet access",
    );
  });

  it("holds the results of failed checks of public addresses, and still reports those of private ones", async () => {
    await start();
    loseInternet();

    expect(await isReported(PUBLIC_WEBSITE)).toBe(false);
    expect(
      await isReported(PUBLIC_PING, () => {
        return OnlineCheck.canProbeMonitorPingMonitors();
      }),
    ).toBe(false);

    const asked: number = websitePing.mock.calls.length;

    expect(await isReported(PRIVATE_DATABASE)).toBe(true);
    expect(
      await isReported({ monitorId: "monitor-redis", hosts: ["redis"] }),
    ).toBe(true);
    expect(
      await isReported({
        monitorId: "monitor-intranet",
        hosts: ["wiki.corp.internal"],
      }),
    ).toBe(true);
    // A private address never makes it ask.
    expect(websitePing.mock.calls.length).toBe(asked);
    // Its own reference sites are asked over HTTPS, whatever the check.
    expect(pingPing).not.toHaveBeenCalled();

    expect(ProbeEgress.getReport()?.heldMonitorCount).toBe(2);
    expect(warn).toHaveBeenCalledTimes(1);
  });

  it("holds from its first failed check of a public address, before the ten-minute check", async () => {
    await start();
    loseInternet();

    expect(await isReported(PUBLIC_WEBSITE)).toBe(false);
    expect(ProbeEgress.getReport()?.lostAt).not.toBeNull();
  });

  it("reports a failed check of a public address when the reference sites answer", async () => {
    await start();

    expect(await isReported(PUBLIC_WEBSITE)).toBe(true);
    expect(ProbeEgress.getReport()?.lostAt).toBeNull();
  });

  it("reports the result of a check it was not handed on schedule, such as a Test Monitor run", async () => {
    await start();
    loseInternet();
    await ProbeEgress.learn(OnlineCheck.checkWebsiteReferences);

    expect(await OnlineCheck.canProbeMonitorWebsiteMonitors()).toBe(true);
  });

  it("with PROBE_HOLD_RESULTS_WHEN_OFFLINE=false, reports every failed check, and still says it lost its access", async () => {
    await start(false);
    loseInternet();
    await ProbeEgress.learn(OnlineCheck.checkWebsiteReferences);

    expect(await isReported(PUBLIC_WEBSITE)).toBe(true);
    expect(ProbeEgress.getReport()).toMatchObject({
      reachable: false,
      hasReached: true,
      holdsResults: false,
      heldMonitorCount: 0,
    });
    expect(String(warn.mock.calls[0]![0])).toContain(
      "PROBE_HOLD_RESULTS_WHEN_OFFLINE=false",
    );
  });

  it("judges them again once it reaches the reference sites again", async () => {
    await start();
    loseInternet();
    expect(await isReported(PUBLIC_WEBSITE)).toBe(false);

    websitePing.mockResolvedValue({ isOnline: true });

    expect(await isReported(PUBLIC_WEBSITE)).toBe(true);
    expect(ProbeEgress.getReport()).toMatchObject({
      reachable: true,
      lostAt: null,
      error: null,
      heldMonitorCount: 0,
    });
    expect(info).toHaveBeenCalledTimes(1);
    expect(String(info.mock.calls[0]![0])).toContain(
      "This probe reaches the internet again",
    );
  });
});

describe("the ten-minute check", () => {
  it("asks when it starts and again every interval", async () => {
    const ask: Mock<() => Promise<ReferenceSitesVerdict>> = jest.fn(
      async (): Promise<ReferenceSitesVerdict> => {
        return { isOnline: true, error: null };
      },
    );

    ProbeEgress.start({
      checkReferenceSites: ask,
      holdsResults: true,
      intervalMs: 20,
    });

    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 75);
    });
    ProbeEgress.stop();

    expect(ask.mock.calls.length).toBeGreaterThanOrEqual(3);
    expect(ProbeEgress.getReport()?.hasReached).toBe(true);
  });
});

describe("what a check reaches", () => {
  it("is public only when every host it reaches is a public address", async () => {
    expect(await ProbeEgressTarget.isPublicHost("93.184.216.34")).toBe(true);
    expect(await ProbeEgressTarget.isPublicHost("2606:4700::1111")).toBe(true);

    for (const host of [
      "10.0.0.12",
      "172.16.4.2",
      "192.168.1.10",
      "100.64.0.1",
      "127.0.0.1",
      "169.254.169.254",
      "fd00::1",
      "redis",
      "grafana.monitoring.svc.cluster.local",
      "printer.local",
      "wiki.corp.internal",
    ]) {
      expect(await ProbeEgressTarget.isPublicHost(host)).toBe(false);
    }

    expect(
      await ProbeEgressTarget.isPublic({
        monitorId: "dnssec",
        hosts: ["1.1.1.1", "10.0.0.53"],
      }),
    ).toBe(false);
    expect(
      await ProbeEgressTarget.isPublic({ monitorId: "none", hosts: [] }),
    ).toBe(false);
    expect(
      await ProbeEgressTarget.isPublic({
        monitorId: "domain",
        hosts: [],
        isAlwaysPublic: true,
      }),
    ).toBe(true);
  });

  it("reads the host of each kind of destination", () => {
    expect(
      ProbeEgressTarget.getHost("https://shop.example.com:8443/health"),
    ).toBe("shop.example.com");
    expect(ProbeEgressTarget.getHost("db.example.com:5432")).toBe(
      "db.example.com",
    );
    expect(ProbeEgressTarget.getHost("[2606:4700::1111]:443")).toBe(
      "2606:4700::1111",
    );
    expect(ProbeEgressTarget.getHost("2606:4700::1111")).toBe(
      "2606:4700::1111",
    );
    expect(ProbeEgressTarget.getHost("Example.COM.")).toBe("example.com");
    expect(ProbeEgressTarget.getHost("")).toBeNull();
  });
});
