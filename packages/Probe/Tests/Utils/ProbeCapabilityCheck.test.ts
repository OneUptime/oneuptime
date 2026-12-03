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
import Hostname from "Common/Types/API/Hostname";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import PositiveNumber from "Common/Types/PositiveNumber";
import LocalCache from "Common/Server/Infrastructure/LocalCache";
import logger from "Common/Server/Utils/Logger";
import MonitorUtil from "../../Utils/Monitors/Monitor";
import PingMonitor from "../../Utils/Monitors/MonitorTypes/PingMonitor";
import PortMonitor from "../../Utils/Monitors/MonitorTypes/PortMonitor";
import OnlineCheck from "../../Utils/OnlineCheck";
import ProbeCapabilityCheck, {
  DevShmStats,
  ExecPingResult,
  IcmpCapabilityStatus,
  MIN_DEV_SHM_FREE_BYTES,
  PlaywrightCapabilityStatus,
  ProbeCapabilityCheckDependencies,
} from "../../Utils/ProbeCapabilityCheck";
import Register from "../../Services/Register";

beforeEach(() => {
  ProbeCapabilityCheck.resetForTests();
  jest.spyOn(logger, "warn").mockImplementation(() => {});
  jest.spyOn(logger, "error").mockImplementation(() => {});
  jest.spyOn(logger, "info").mockImplementation(() => {});
  jest.spyOn(logger, "debug").mockImplementation(() => {});
});

afterEach(() => {
  ProbeCapabilityCheck.resetForTests();
  jest.restoreAllMocks();
});

describe("ProbeCapabilityCheck — ICMP / CAP_NET_RAW self-check", () => {
  test("succeeds when /bin/ping responds from 127.0.0.1", async () => {
    const now: Date = new Date("2026-12-02T12:00:00.000Z");
    const calls: Array<{ binary: string; args: Array<string> }> = [];
    const execPing: (
      binary: string,
      args: Array<string>,
    ) => Promise<ExecPingResult> = async (
      binary: string,
      args: Array<string>,
    ): Promise<ExecPingResult> => {
      calls.push({ binary, args });
      return {
        ok: true,
        stdout: "1 packets transmitted, 1 received, 0% packet loss",
        stderr: "",
      };
    };

    const status: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.checkIcmpCapability({
        platform: "linux",
        findPingBinary: () => {
          return "/bin/ping";
        },
        execPing,
        now: () => {
          return now;
        },
      });

    expect(calls).toEqual([
      {
        binary: "/bin/ping",
        args: ["-n", "-c", "1", "-W", "1", "127.0.0.1"],
      },
    ]);
    expect(status).toEqual({
      icmpCapable: true,
      icmpError: null,
      icmpFallbackActive: false,
      checkedAt: now,
    });
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(false);
    expect(await Register.isPingMonitoringEnabled()).toBe(true);
  });

  test("detects missing CAP_NET_RAW / Operation not permitted", async () => {
    const status: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.checkIcmpCapability({
        platform: "linux",
        findPingBinary: () => {
          return "/bin/ping";
        },
        execPing: async (): Promise<ExecPingResult> => {
          return {
            ok: false,
            stdout: "",
            stderr:
              "ping: socktype: SOCK_RAW\nping: socket: Operation not permitted",
          };
        },
      });

    expect(status.icmpCapable).toBe(false);
    expect(status.icmpError).toContain("CAP_NET_RAW");
    expect(status.icmpError).toContain("Operation not permitted");
    expect(status.checkedAt).not.toBeNull();
  });

  test("detects missing /bin/ping binary", async () => {
    const status: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.checkIcmpCapability({
        platform: "linux",
        findPingBinary: () => {
          return null;
        },
      });

    expect(status.icmpCapable).toBe(false);
    expect(status.icmpError).toContain("/bin/ping");
    expect(status.icmpError).toContain("not found");
  });

  test("recovers automatically from local ICMP failure on periodic recheck", async () => {
    let canPing: boolean = false;
    const execPing: () => Promise<ExecPingResult> =
      async (): Promise<ExecPingResult> => {
        if (!canPing) {
          return {
            ok: false,
            stdout: "",
            stderr: "ping: socket: Operation not permitted",
          };
        }
        return {
          ok: true,
          stdout: "1 packets transmitted, 1 received",
          stderr: "",
        };
      };

    // Start degraded with fallback active.
    ProbeCapabilityCheck.markIcmpDegraded({
      error: "ICMP ping lacks CAP_NET_RAW",
      fallbackActive: true,
    });
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);
    expect(await Register.isPingMonitoringEnabled()).toBe(false);

    // Still broken on first re-check -> remains degraded & in fallback.
    const stillBroken: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.recheckIcmpIfDegraded({
        platform: "linux",
        findPingBinary: () => {
          return "/bin/ping";
        },
        execPing,
      });
    expect(stillBroken.icmpCapable).toBe(false);
    expect(stillBroken.icmpFallbackActive).toBe(true);

    // Permissions restored -> next re-check clears fallback automatically.
    canPing = true;
    const recovered: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.recheckIcmpIfDegraded({
        platform: "linux",
        findPingBinary: () => {
          return "/bin/ping";
        },
        execPing,
      });

    expect(recovered.icmpCapable).toBe(true);
    expect(recovered.icmpError).toBeNull();
    expect(recovered.icmpFallbackActive).toBe(false);
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(false);
    expect(await Register.isPingMonitoringEnabled()).toBe(true);
  });

  test("recovers automatically from SaaS outbound ICMP block when outbound ping succeeds again", async () => {
    let outboundAllowed: boolean = false;

    ProbeCapabilityCheck.markOutboundIcmpBlocked({
      error: "Outbound ICMP blocked",
    });
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);

    const deps: ProbeCapabilityCheckDependencies = {
      platform: "linux",
      findPingBinary: (): string => {
        return "/bin/ping";
      },
      execPing: async (): Promise<ExecPingResult> => {
        return { ok: true, stdout: "ok", stderr: "" };
      },
      isBillingEnabled: (): boolean => {
        return true;
      },
      onlinePingCheck: async (): Promise<boolean> => {
        return outboundAllowed;
      },
    };

    // Outbound still blocked -> stays in fallback.
    const stillBlocked: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.recheckIcmpIfDegraded(deps);
    expect(stillBlocked.icmpCapable).toBe(false);
    expect(stillBlocked.icmpFallbackActive).toBe(true);

    // Outbound ICMP allowed again -> recovers cleanly.
    outboundAllowed = true;
    const recovered: IcmpCapabilityStatus =
      await ProbeCapabilityCheck.recheckIcmpIfDegraded(deps);
    expect(recovered.icmpCapable).toBe(true);
    expect(recovered.icmpError).toBeNull();
    expect(recovered.icmpFallbackActive).toBe(false);
  });

  test("periodic re-check is a no-op when ICMP is already healthy", async () => {
    let pingInvocations: number = 0;
    const execPing: (
      binary: string,
      args: Array<string>,
    ) => Promise<ExecPingResult> = async (): Promise<ExecPingResult> => {
      pingInvocations++;
      return { ok: true, stdout: "", stderr: "" };
    };

    await ProbeCapabilityCheck.recheckIcmpIfDegraded({
      platform: "linux",
      findPingBinary: () => {
        return "/bin/ping";
      },
      execPing,
    });

    expect(pingInvocations).toBe(0);
  });

  test("Register.reportIfOffline runs real ICMP self-check even when OnlineCheck returns true (self-hosted)", async () => {
    jest.spyOn(ProbeCapabilityCheck, "checkIcmpCapability").mockResolvedValue({
      icmpCapable: false,
      icmpError: "ICMP ping lacks CAP_NET_RAW / raw socket privileges",
      icmpFallbackActive: false,
      checkedAt: new Date(),
    });
    jest
      .spyOn(OnlineCheck, "canProbeMonitorWebsiteMonitors")
      .mockResolvedValue(true);
    jest
      .spyOn(OnlineCheck, "canProbeMonitorPortMonitors")
      .mockResolvedValue(true);
    const onlinePingSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(OnlineCheck, "canProbeMonitorPingMonitors")
      .mockResolvedValue(true);
    jest.spyOn(API, "fetch").mockResolvedValue({} as never);

    await Register.reportIfOffline();

    // Did not waste outbound ping calls once local ICMP already failed.
    expect(onlinePingSpy).not.toHaveBeenCalled();
    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);
    expect(ProbeCapabilityCheck.getSnapshot().icmpCapable).toBe(false);
    expect(ProbeCapabilityCheck.getSnapshot().icmpError).toContain(
      "CAP_NET_RAW",
    );
    expect(await Register.isPingMonitoringEnabled()).toBe(false);
  });

  test("Register.reportIfOffline activates recoverable fallback when local ICMP passes but outbound ICMP is blocked", async () => {
    jest.spyOn(ProbeCapabilityCheck, "checkIcmpCapability").mockResolvedValue({
      icmpCapable: true,
      icmpError: null,
      icmpFallbackActive: false,
      checkedAt: new Date(),
    });
    jest
      .spyOn(OnlineCheck, "canProbeMonitorWebsiteMonitors")
      .mockResolvedValue(true);
    jest
      .spyOn(OnlineCheck, "canProbeMonitorPortMonitors")
      .mockResolvedValue(true);
    jest
      .spyOn(OnlineCheck, "canProbeMonitorPingMonitors")
      .mockResolvedValue(false);
    jest.spyOn(API, "fetch").mockResolvedValue({} as never);

    await Register.reportIfOffline();

    expect(ProbeCapabilityCheck.isIcmpFallbackActive()).toBe(true);
    expect(ProbeCapabilityCheck.getSnapshot().icmpCapable).toBe(false);
    expect(ProbeCapabilityCheck.getSnapshot().icmpError).toContain(
      "Outbound ICMP",
    );
  });
});

describe("ProbeCapabilityCheck — Playwright & /dev/shm readiness check", () => {
  test("reports ready with no warnings when Chromium binary is executable and /dev/shm >= 128 MiB", async () => {
    const status: PlaywrightCapabilityStatus =
      await ProbeCapabilityCheck.checkPlaywrightReadiness({
        platform: "linux",
        resolveChromeExecutablePath: async (): Promise<string> => {
          return "/ms-playwright/chromium-1234/chrome-linux/chrome";
        },
        isFileExecutable: async (): Promise<boolean> => {
          return true;
        },
        statDevShm: async () => {
          return {
            freeBytes: 256 * 1024 * 1024,
            totalBytes: 512 * 1024 * 1024,
          };
        },
      });

    expect(status.playwrightReady).toBe(true);
    expect(status.playwrightError).toBeNull();
    expect(status.devShmFreeBytes).toBe(256 * 1024 * 1024);
    expect(status.devShmTotalBytes).toBe(512 * 1024 * 1024);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("flags warning when Playwright Chromium binary is missing", async () => {
    const status: PlaywrightCapabilityStatus =
      await ProbeCapabilityCheck.checkPlaywrightReadiness({
        platform: "linux",
        resolveChromeExecutablePath: async (): Promise<string> => {
          throw new Error("Chrome executable path not found.");
        },
        statDevShm: async () => {
          return {
            freeBytes: 256 * 1024 * 1024,
            totalBytes: 256 * 1024 * 1024,
          };
        },
      });

    expect(status.playwrightReady).toBe(false);
    expect(status.playwrightError).toContain(
      "Playwright Chromium executable not found",
    );
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("Playwright Chromium executable not found"),
    );
  });

  test("flags warning when Playwright Chromium binary is not executable", async () => {
    const status: PlaywrightCapabilityStatus =
      await ProbeCapabilityCheck.checkPlaywrightReadiness({
        platform: "linux",
        resolveChromeExecutablePath: async (): Promise<string> => {
          return "/ms-playwright/chromium/chrome";
        },
        isFileExecutable: async (): Promise<boolean> => {
          return false;
        },
        statDevShm: async () => {
          return {
            freeBytes: 256 * 1024 * 1024,
            totalBytes: 256 * 1024 * 1024,
          };
        },
      });

    expect(status.playwrightReady).toBe(false);
    expect(status.playwrightError).toContain("not executable");
  });

  test("flags warning when Linux /dev/shm free bytes is below 128 MiB", async () => {
    const sixtyFourMiB: number = 64 * 1024 * 1024;
    expect(sixtyFourMiB).toBeLessThan(MIN_DEV_SHM_FREE_BYTES);

    const status: PlaywrightCapabilityStatus =
      await ProbeCapabilityCheck.checkPlaywrightReadiness({
        platform: "linux",
        resolveChromeExecutablePath: async (): Promise<string> => {
          return "/ms-playwright/chromium/chrome";
        },
        isFileExecutable: async (): Promise<boolean> => {
          return true;
        },
        statDevShm: async () => {
          return {
            freeBytes: sixtyFourMiB,
            totalBytes: sixtyFourMiB,
          };
        },
      });

    expect(status.playwrightReady).toBe(true);
    expect(status.devShmFreeBytes).toBe(sixtyFourMiB);
    expect(logger.warn).toHaveBeenCalledWith(
      expect.stringContaining("/dev/shm has only 64 MiB free"),
    );
  });

  test("skips /dev/shm inspection on non-Linux platforms", async () => {
    let statCalls: number = 0;
    const statDevShm: () => Promise<DevShmStats | null> =
      async (): Promise<DevShmStats | null> => {
        statCalls++;
        return { freeBytes: 1024, totalBytes: 1024 };
      };

    const status: PlaywrightCapabilityStatus =
      await ProbeCapabilityCheck.checkPlaywrightReadiness({
        platform: "darwin",
        resolveChromeExecutablePath: async (): Promise<string> => {
          return "/Users/test/chrome";
        },
        isFileExecutable: async (): Promise<boolean> => {
          return true;
        },
        statDevShm,
      });

    expect(statCalls).toBe(0);
    expect(status.devShmFreeBytes).toBeNull();
    expect(status.devShmTotalBytes).toBeNull();
  });
});

describe("MonitorUtil — dynamic ICMP fallback recovery via ProbeCapabilityCheck", () => {
  test("uses PortMonitor on port 80 while ICMP fallback is active, and resumes PingMonitor after recovery", async () => {
    LocalCache.setString(
      "PROBE",
      "PROBE_ID",
      "11111111-2222-3333-4444-555555555555",
    );

    const pingSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(PingMonitor, "ping")
      .mockResolvedValue({
        isOnline: true,
        responseTimeInMS: new PositiveNumber(5),
        failureCause: "",
      });
    const portSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(PortMonitor, "ping")
      .mockResolvedValue({
        isOnline: true,
        responseTimeInMS: new PositiveNumber(8),
        failureCause: "",
      });

    const step: MonitorStep = new MonitorStep();
    step.data!.monitorDestination = new Hostname("example.com");

    // Degraded -> falls back to TCP port 80.
    ProbeCapabilityCheck.markIcmpDegraded({
      error: "missing CAP_NET_RAW",
      fallbackActive: true,
    });

    await MonitorUtil.probeMonitorStep({
      monitorStep: step,
      monitorType: MonitorType.Ping,
      monitorId: ObjectID.generate(),
      projectId: ObjectID.generate(),
    });

    expect(portSpy).toHaveBeenCalledTimes(1);
    expect(pingSpy).not.toHaveBeenCalled();

    // Recovered -> resumes native ICMP PingMonitor immediately without process restart.
    ProbeCapabilityCheck.markIcmpHealthy();

    await MonitorUtil.probeMonitorStep({
      monitorStep: step,
      monitorType: MonitorType.Ping,
      monitorId: ObjectID.generate(),
      projectId: ObjectID.generate(),
    });

    expect(pingSpy).toHaveBeenCalledTimes(1);
    expect(portSpy).toHaveBeenCalledTimes(1);
  });
});
