import childProcess, { ExecFileException } from "node:child_process";
import fs from "node:fs";
import OnlineCheck from "./OnlineCheck";
import SyntheticMonitor from "./Monitors/MonitorTypes/SyntheticMonitor";
import { IsBillingEnabled } from "Common/Server/EnvironmentConfig";
import logger from "Common/Server/Utils/Logger";
import { PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES } from "Common/Types/Probe/ProbeReplicaDiagnostics";
import PingFallback, {
  MAX_PING_FALLBACK_REASON_LENGTH,
  PING_FALLBACK_PORT,
  PingFallbackCause,
} from "Common/Types/Probe/PingFallback";

/*
 * Lightweight Probe capability self-checks (#12026):
 *
 *   1. Real ICMP / CAP_NET_RAW self-check against 127.0.0.1:
 *      Runs at startup on BOTH self-hosted (BILLING_ENABLED=false) and SaaS
 *      (BILLING_ENABLED=true) probes, and periodically re-checks every 10
 *      minutes while degraded. Replaces the permanent process-lifetime
 *      LocalCache("PROBE", "PING_MONITORING", "PORT") lockout so transient
 *      ICMP outages or restored permissions recover automatically and
 *      POST /alive always reports the exact icmpCapable / icmpError /
 *      icmpFallbackActive state.
 *
 *   2. Lightweight Playwright Chromium & /dev/shm readiness check:
 *      Runs at startup without launching a browser page on heartbeats. Flags
 *      missing Chromium binaries and undersized /dev/shm (< 128 MiB on Linux,
 *      such as Docker's default 64 MiB) so operators see the root cause before
 *      synthetic monitors crash.
 */

export const ICMP_RECHECK_INTERVAL_MS: number = 10 * 60 * 1000;
export const ICMP_CHECK_TIMEOUT_MS: number = 2500;
export const MIN_DEV_SHM_FREE_BYTES: number =
  PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES;

const ICMP_PERMISSION_FAILURE_MARKERS: ReadonlyArray<string> = [
  "operation not permitted",
  "permission denied",
  "must be superuser",
  "lacks privilege",
  "cap_net_raw",
  "socket:",
  "eperm",
  "eacces",
];

const UNIX_PING_CANDIDATES: ReadonlyArray<string> = [
  "/bin/ping",
  "/usr/bin/ping",
  "/sbin/ping",
];

export interface IcmpCapabilityStatus {
  icmpCapable: boolean;
  icmpError: string | null;
  icmpFallbackActive: boolean;
  checkedAt: Date | null;
}

export interface PlaywrightCapabilityStatus {
  playwrightReady: boolean;
  playwrightError: string | null;
  executablePath: string | null;
  devShmFreeBytes: number | null;
  devShmTotalBytes: number | null;
  checkedAt: Date | null;
}

export interface ProbeCapabilitySnapshot {
  icmpCapable: boolean;
  icmpError: string | null;
  icmpFallbackActive: boolean;
  icmpCheckedAt: string | null;
  playwrightReady: boolean;
  playwrightError: string | null;
  devShmFreeBytes: number | null;
  devShmTotalBytes: number | null;
  playwrightCheckedAt: string | null;
}

export interface ExecPingResult {
  ok: boolean;
  stdout: string;
  stderr: string;
  errorMessage?: string | undefined;
  errorCode?: string | undefined;
}

export interface DevShmStats {
  freeBytes: number;
  totalBytes: number;
}

export interface ProbeCapabilityCheckDependencies {
  platform?: NodeJS.Platform | undefined;
  findPingBinary?: ((platform: NodeJS.Platform) => string | null) | undefined;
  execPing?:
    | ((binary: string, args: Array<string>) => Promise<ExecPingResult>)
    | undefined;
  isBillingEnabled?: (() => boolean) | undefined;
  onlinePingCheck?: (() => Promise<boolean>) | undefined;
  resolveChromeExecutablePath?: (() => Promise<string>) | undefined;
  isFileExecutable?: ((filePath: string) => Promise<boolean>) | undefined;
  statDevShm?: (() => Promise<DevShmStats | null>) | undefined;
  now?: (() => Date) | undefined;
}

function defaultFindPingBinary(platform: NodeJS.Platform): string | null {
  if (platform === "win32") {
    return "ping";
  }

  for (const candidate of UNIX_PING_CANDIDATES) {
    try {
      if (fs.existsSync(candidate)) {
        return candidate;
      }
    } catch {
      // Try next candidate.
    }
  }

  return null;
}

function defaultPingArgs(platform: NodeJS.Platform): Array<string> {
  if (platform === "win32") {
    return ["-n", "1", "-w", "1000", "127.0.0.1"];
  }

  if (platform === "darwin" || platform === "freebsd") {
    return ["-n", "-c", "1", "-W", "1000", "127.0.0.1"];
  }

  return ["-n", "-c", "1", "-W", "1", "127.0.0.1"];
}

function defaultExecPing(
  binary: string,
  args: Array<string>,
): Promise<ExecPingResult> {
  return new Promise<ExecPingResult>(
    (resolve: (value: ExecPingResult) => void): void => {
      childProcess.execFile(
        binary,
        args,
        {
          encoding: "utf8",
          timeout: ICMP_CHECK_TIMEOUT_MS,
          killSignal: "SIGKILL",
          maxBuffer: 16 * 1024,
          env: { ...process.env, LANG: "C", LC_ALL: "C" },
        },
        (
          error: ExecFileException | null,
          stdout: string,
          stderr: string,
        ): void => {
          resolve({
            ok: !error,
            stdout: stdout || "",
            stderr: stderr || "",
            errorMessage: error?.message,
            errorCode: typeof error?.code === "string" ? error.code : undefined,
          });
        },
      );
    },
  );
}

async function defaultIsFileExecutable(filePath: string): Promise<boolean> {
  try {
    await fs.promises.access(filePath, fs.constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

async function defaultStatDevShm(): Promise<DevShmStats | null> {
  try {
    const stat: fs.StatsFs = await fs.promises.statfs("/dev/shm");
    const freeBytes: number = Number(stat.bavail) * Number(stat.bsize);
    const totalBytes: number = Number(stat.blocks) * Number(stat.bsize);

    if (!Number.isFinite(freeBytes) || !Number.isFinite(totalBytes)) {
      return null;
    }

    return {
      freeBytes: Math.max(0, Math.floor(freeBytes)),
      totalBytes: Math.max(0, Math.floor(totalBytes)),
    };
  } catch {
    return null;
  }
}

function formatMiB(bytes: number): string {
  return `${Math.round(bytes / (1024 * 1024))} MiB`;
}

export default class ProbeCapabilityCheck {
  private static icmpStatus: IcmpCapabilityStatus = {
    icmpCapable: true,
    icmpError: null,
    icmpFallbackActive: false,
    checkedAt: null,
  };

  private static outboundIcmpBlocked: boolean = false;

  private static playwrightStatus: PlaywrightCapabilityStatus = {
    playwrightReady: true,
    playwrightError: null,
    executablePath: null,
    devShmFreeBytes: null,
    devShmTotalBytes: null,
    checkedAt: null,
  };

  private static recheckTimer: ReturnType<typeof setInterval> | null = null;
  private static recheckInProgress: boolean = false;

  public static resetForTests(): void {
    this.stopPeriodicRecheck();
    this.icmpStatus = {
      icmpCapable: true,
      icmpError: null,
      icmpFallbackActive: false,
      checkedAt: null,
    };
    this.outboundIcmpBlocked = false;
    this.playwrightStatus = {
      playwrightReady: true,
      playwrightError: null,
      executablePath: null,
      devShmFreeBytes: null,
      devShmTotalBytes: null,
      checkedAt: null,
    };
    this.recheckInProgress = false;
  }

  public static getIcmpStatus(): IcmpCapabilityStatus {
    return { ...this.icmpStatus };
  }

  public static getPlaywrightStatus(): PlaywrightCapabilityStatus {
    return { ...this.playwrightStatus };
  }

  public static getSnapshot(): ProbeCapabilitySnapshot {
    return {
      icmpCapable: this.icmpStatus.icmpCapable,
      icmpError: this.icmpStatus.icmpError,
      icmpFallbackActive: this.icmpStatus.icmpFallbackActive,
      icmpCheckedAt: this.icmpStatus.checkedAt
        ? this.icmpStatus.checkedAt.toISOString()
        : null,
      playwrightReady: this.playwrightStatus.playwrightReady,
      playwrightError: this.playwrightStatus.playwrightError,
      devShmFreeBytes: this.playwrightStatus.devShmFreeBytes,
      devShmTotalBytes: this.playwrightStatus.devShmTotalBytes,
      playwrightCheckedAt: this.playwrightStatus.checkedAt
        ? this.playwrightStatus.checkedAt.toISOString()
        : null,
    };
  }

  public static isIcmpFallbackActive(): boolean {
    return this.icmpStatus.icmpFallbackActive;
  }

  public static isIcmpMonitoringEnabled(): boolean {
    return !this.icmpStatus.icmpFallbackActive;
  }

  /*
   * What a Ping or IP check made over TCP port 80 while the fallback is
   * active says of why (#12955): whether this probe cannot ping or ICMP is
   * blocked on its way out, and what its ICMP self-check found.
   */
  public static getPingFallback(): PingFallback {
    return {
      port: PING_FALLBACK_PORT,
      cause: this.outboundIcmpBlocked
        ? PingFallbackCause.IcmpBlockedOutbound
        : PingFallbackCause.NoIcmpOnProbe,
      reason:
        (this.icmpStatus.icmpError || "")
          .trim()
          .slice(0, MAX_PING_FALLBACK_REASON_LENGTH) ||
        "ICMP capability self-check failed.",
    };
  }

  public static markIcmpDegraded(data: {
    error: string;
    fallbackActive: boolean;
    now?: Date | undefined;
  }): void {
    this.outboundIcmpBlocked = false;
    this.icmpStatus = {
      icmpCapable: false,
      icmpError: data.error,
      icmpFallbackActive: data.fallbackActive,
      checkedAt: data.now || new Date(),
    };
  }

  public static markOutboundIcmpBlocked(data: {
    error: string;
    now?: Date | undefined;
  }): void {
    this.outboundIcmpBlocked = true;
    this.icmpStatus = {
      icmpCapable: false,
      icmpError: data.error,
      icmpFallbackActive: true,
      checkedAt: data.now || new Date(),
    };
  }

  public static markIcmpHealthy(now: Date = new Date()): void {
    const wasDegraded: boolean =
      !this.icmpStatus.icmpCapable || this.icmpStatus.icmpFallbackActive;

    this.outboundIcmpBlocked = false;
    this.icmpStatus = {
      icmpCapable: true,
      icmpError: null,
      icmpFallbackActive: false,
      checkedAt: now,
    };

    if (wasDegraded) {
      logger.info(
        "ICMP ping capability recovered on this probe; resuming native ICMP checks instead of TCP port 80 fallback.",
      );
    }
  }

  /*
   * Runs a real lightweight loopback ICMP check (ping 127.0.0.1) to detect
   * missing /bin/ping or missing CAP_NET_RAW / raw socket privileges on BOTH
   * self-hosted and SaaS probes. Never throws.
   */
  public static async checkIcmpCapability(
    deps: ProbeCapabilityCheckDependencies = {},
  ): Promise<IcmpCapabilityStatus> {
    const platform: NodeJS.Platform = deps.platform ?? process.platform;
    const findPingBinary: (p: NodeJS.Platform) => string | null =
      deps.findPingBinary ?? defaultFindPingBinary;
    const execPing: (
      binary: string,
      args: Array<string>,
    ) => Promise<ExecPingResult> = deps.execPing ?? defaultExecPing;
    const now: Date = deps.now ? deps.now() : new Date();

    const binary: string | null = findPingBinary(platform);

    if (!binary) {
      const error: string =
        "ICMP ping binary (/bin/ping) was not found. Install iputils-ping or use the official OneUptime probe image.";
      this.icmpStatus = {
        icmpCapable: false,
        icmpError: error,
        icmpFallbackActive: this.icmpStatus.icmpFallbackActive,
        checkedAt: now,
      };
      return this.getIcmpStatus();
    }

    let result: ExecPingResult;
    try {
      result = await execPing(binary, defaultPingArgs(platform));
    } catch (err: unknown) {
      const message: string = err instanceof Error ? err.message : String(err);
      const code: string | undefined =
        err &&
        typeof err === "object" &&
        typeof (err as { code?: unknown }).code === "string"
          ? (err as { code: string }).code
          : undefined;
      result = {
        ok: false,
        stdout: "",
        stderr: "",
        errorMessage: message,
        errorCode: code,
      };
    }

    const combinedRaw: string = [
      result.stderr,
      result.stdout,
      result.errorMessage || "",
    ]
      .filter((part: string): boolean => {
        return Boolean(part && part.trim());
      })
      .join(" ")
      .trim();
    const combinedLower: string = combinedRaw.toLowerCase();
    const errorCodeUpper: string = (result.errorCode || "").toUpperCase();

    const isMissingBinary: boolean =
      errorCodeUpper === "ENOENT" ||
      combinedLower.includes("enoent") ||
      combinedLower.includes("not found") ||
      combinedLower.includes("no such file");

    if (isMissingBinary) {
      const error: string = `ICMP ping binary (${binary}) could not be executed: ${combinedRaw || "ENOENT"}. Install iputils-ping or use the official OneUptime probe image.`;
      this.icmpStatus = {
        icmpCapable: false,
        icmpError: error,
        icmpFallbackActive: this.icmpStatus.icmpFallbackActive,
        checkedAt: now,
      };
      return this.getIcmpStatus();
    }

    const isPermissionFailure: boolean =
      errorCodeUpper === "EPERM" ||
      errorCodeUpper === "EACCES" ||
      ICMP_PERMISSION_FAILURE_MARKERS.some((marker: string): boolean => {
        return combinedLower.includes(marker);
      });

    if (isPermissionFailure) {
      const detail: string = combinedRaw.slice(0, 240);
      const error: string = `ICMP ping lacks CAP_NET_RAW / raw socket privileges (${detail}). Grant CAP_NET_RAW or configure net.ipv4.ping_group_range to enable native ICMP monitoring.`;
      this.icmpStatus = {
        icmpCapable: false,
        icmpError: error,
        icmpFallbackActive: this.icmpStatus.icmpFallbackActive,
        checkedAt: now,
      };
      return this.getIcmpStatus();
    }

    if (!result.ok) {
      const detail: string = (combinedRaw || "ping exited non-zero").slice(
        0,
        240,
      );
      const error: string = `ICMP loopback self-check against 127.0.0.1 failed: ${detail}`;
      this.icmpStatus = {
        icmpCapable: false,
        icmpError: error,
        icmpFallbackActive: this.icmpStatus.icmpFallbackActive,
        checkedAt: now,
      };
      return this.getIcmpStatus();
    }

    // Local loopback ICMP succeeded.
    if (!this.outboundIcmpBlocked) {
      this.markIcmpHealthy(now);
    } else {
      this.icmpStatus = {
        ...this.icmpStatus,
        checkedAt: now,
      };
    }

    return this.getIcmpStatus();
  }

  /*
   * Periodic recovery check: does nothing when ICMP is healthy; when degraded,
   * re-runs the local loopback check (and outbound check on SaaS when degraded
   * due to cloud ICMP blocking) and automatically clears TCP-80 fallback once
   * ICMP works again.
   */
  public static async recheckIcmpIfDegraded(
    deps: ProbeCapabilityCheckDependencies = {},
  ): Promise<IcmpCapabilityStatus> {
    if (this.icmpStatus.icmpCapable && !this.icmpStatus.icmpFallbackActive) {
      return this.getIcmpStatus();
    }

    if (this.recheckInProgress) {
      return this.getIcmpStatus();
    }

    this.recheckInProgress = true;

    try {
      const now: Date = deps.now ? deps.now() : new Date();
      const wasOutboundBlocked: boolean = this.outboundIcmpBlocked;

      // Temporarily allow checkIcmpCapability to evaluate local loopback cleanly.
      this.outboundIcmpBlocked = false;
      const localResult: IcmpCapabilityStatus = await this.checkIcmpCapability({
        ...deps,
        now: () => {
          return now;
        },
      });

      if (!localResult.icmpCapable) {
        // Still locally incapable; preserve fallback flag.
        this.icmpStatus = {
          ...localResult,
          icmpFallbackActive: true,
        };
        return this.getIcmpStatus();
      }

      const billingEnabled: boolean = deps.isBillingEnabled
        ? deps.isBillingEnabled()
        : IsBillingEnabled;

      if (wasOutboundBlocked && billingEnabled) {
        const onlinePingCheck: () => Promise<boolean> =
          deps.onlinePingCheck ??
          ((): Promise<boolean> => {
            return OnlineCheck.canProbeMonitorPingMonitors();
          });

        const outboundOk: boolean = await onlinePingCheck();

        if (!outboundOk) {
          this.markOutboundIcmpBlocked({
            error:
              this.icmpStatus.icmpError ||
              "Outbound ICMP is blocked by the network or cloud provider; temporarily falling back to TCP port 80 checks until ICMP recovers.",
            now,
          });
          return this.getIcmpStatus();
        }
      }

      this.markIcmpHealthy(now);
      return this.getIcmpStatus();
    } finally {
      this.recheckInProgress = false;
    }
  }

  public static startPeriodicRecheck(
    intervalMs: number = ICMP_RECHECK_INTERVAL_MS,
    deps: ProbeCapabilityCheckDependencies = {},
  ): void {
    if (this.recheckTimer) {
      return;
    }

    this.recheckTimer = setInterval((): void => {
      this.recheckIcmpIfDegraded(deps).catch((err: unknown): void => {
        logger.debug(
          `Periodic ICMP capability re-check failed: ${err instanceof Error ? err.message : String(err)}`,
        );
      });
    }, intervalMs);

    this.recheckTimer.unref?.();
  }

  public static stopPeriodicRecheck(): void {
    if (!this.recheckTimer) {
      return;
    }

    clearInterval(this.recheckTimer);
    this.recheckTimer = null;
  }

  /*
   * Lightweight Playwright Chromium binary and Linux /dev/shm readiness check.
   * Performs filesystem stat/access checks only — never launches a browser.
   */
  public static async checkPlaywrightReadiness(
    deps: ProbeCapabilityCheckDependencies = {},
  ): Promise<PlaywrightCapabilityStatus> {
    const platform: NodeJS.Platform = deps.platform ?? process.platform;
    const resolveChromeExecutablePath: () => Promise<string> =
      deps.resolveChromeExecutablePath ??
      ((): Promise<string> => {
        return SyntheticMonitor.getChromeExecutablePath();
      });
    const isFileExecutable: (filePath: string) => Promise<boolean> =
      deps.isFileExecutable ?? defaultIsFileExecutable;
    const statDevShm: () => Promise<DevShmStats | null> =
      deps.statDevShm ?? defaultStatDevShm;
    const now: Date = deps.now ? deps.now() : new Date();

    let executablePath: string | null = null;
    let playwrightReady: boolean = true;
    let playwrightError: string | null = null;

    try {
      const candidate: string = await resolveChromeExecutablePath();
      executablePath = candidate;

      const canExec: boolean = await isFileExecutable(candidate);
      if (!canExec) {
        playwrightReady = false;
        playwrightError = `Playwright Chromium binary at ${candidate} is not executable. Synthetic monitors will fail until Chromium permissions or PLAYWRIGHT_BROWSERS_PATH are fixed.`;
      }
    } catch (err: unknown) {
      const reason: string = err instanceof Error ? err.message : String(err);
      playwrightReady = false;
      playwrightError = `Playwright Chromium executable not found (${reason}). Synthetic monitors will fail until Playwright browsers are installed or PLAYWRIGHT_BROWSERS_PATH is configured.`;
    }

    let devShmFreeBytes: number | null = null;
    let devShmTotalBytes: number | null = null;

    if (platform === "linux") {
      const shmStats: DevShmStats | null = await statDevShm();
      if (shmStats) {
        devShmFreeBytes = shmStats.freeBytes;
        devShmTotalBytes = shmStats.totalBytes;
      }
    }

    this.playwrightStatus = {
      playwrightReady,
      playwrightError,
      executablePath,
      devShmFreeBytes,
      devShmTotalBytes,
      checkedAt: now,
    };

    if (!playwrightReady && playwrightError) {
      logger.warn(playwrightError);
    }

    if (devShmFreeBytes !== null && devShmFreeBytes < MIN_DEV_SHM_FREE_BYTES) {
      const totalSuffix: string =
        devShmTotalBytes !== null
          ? ` of ${formatMiB(devShmTotalBytes)} total`
          : "";
      logger.warn(
        `/dev/shm has only ${formatMiB(devShmFreeBytes)} free${totalSuffix} (recommended minimum: ${formatMiB(MIN_DEV_SHM_FREE_BYTES)}). Chromium synthetic monitors frequently crash under Docker's default 64 MiB /dev/shm; increase shm_size (e.g. 256m) or mount a Kubernetes Memory-backed emptyDir on /dev/shm.`,
      );
    }

    return this.getPlaywrightStatus();
  }
}
