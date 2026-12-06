import { PROBE_SEND_RECENT_LOGS } from "../Config";
import logger, { RecentLogEntry } from "Common/Server/Utils/Logger";
import { redactLogValue } from "Common/Server/Utils/LogRedaction";
import { JSONObject } from "Common/Types/JSON";
import ProbeRecentProblemsUtil, {
  MAX_PROBE_DISCONNECTIONS,
  MAX_PROBE_RECENT_LOG_LINES,
  MAX_PROBE_RECENT_LOG_LINE_LENGTH,
  MAX_PROBE_STARTUP_SETTINGS_LENGTH,
  PROBE_RECENT_PROBLEMS_FIELD,
  PROBE_STARTUP_SETTINGS_RESEND_MS,
  ProbeDisconnection,
  ProbeRecentLogLevel,
  ProbeRecentLogLine,
  ProbeRecentProblemsReport,
  ProbeSelfTest,
  ProbeStallPhase,
} from "Common/Types/Probe/ProbeRecentProblems";

/*
 * WHAT WENT WRONG ON THIS PROBE, SENT WITH ITS CHECK-INS (#12964).
 *
 * What this probe logs is on its host only, and the person reading its page
 * in OneUptime often has no shell there. So it keeps, in memory, what it
 * sends with each check-in (Jobs/Alive, Types/Probe/ProbeRecentProblems):
 *
 *   - the warnings and errors it logged since the last check-in OneUptime
 *     answered, the latest MAX_PROBE_RECENT_LOG_LINES, from the logger's
 *     recent lines, which the logger redacted as it wrote them;
 *   - each time it could not reach OneUptime: from the first request that
 *     failed (ProbeApiDiagnostics) to the first that reached OneUptime
 *     again, with how many failed, where they stalled, the last error and
 *     the last connectivity self-test. One counts once
 *     PROBE_DISCONNECTION_MIN_FAILED_REQUESTS failed in a row, as many as
 *     the self-test waits for, and is sent once it is over, with the next
 *     check-in: while the probe cannot reach OneUptime, nothing can be sent;
 *   - the settings it started with, the block it prints at startup, keys
 *     and passwords redacted: once, and again every
 *     PROBE_STARTUP_SETTINGS_RESEND_MS, so OneUptime keeps them while it
 *     runs.
 *
 * What a check-in carried counts as sent only once OneUptime answered it;
 * else the next check-in carries it again. With PROBE_SEND_RECENT_LOGS=false
 * nothing of it is sent.
 */

export const PROBE_DISCONNECTION_MIN_FAILED_REQUESTS: number = 3;

interface OpenDisconnection {
  fromMs: number;
  failedRequestCount: number;
  stallCounts: Map<ProbeStallPhase, number>;
  lastStalledAt: ProbeStallPhase;
  error: string | null;
  selfTest: ProbeSelfTest | null;
}

// What the check-in in flight carries, counted as sent once it is answered.
interface CheckInContents {
  lastLine: RecentLogEntry | null;
  disconnections: Array<ProbeDisconnection>;
  hasStartupSettings: boolean;
  builtAtMs: number;
}

const LEVELS_SENT: ReadonlyArray<string> = Object.values(ProbeRecentLogLevel);

export default class ProbeRecentProblems {
  private static isEnabled: boolean = PROBE_SEND_RECENT_LOGS;
  private static openDisconnection: OpenDisconnection | null = null;
  private static unsentDisconnections: Array<ProbeDisconnection> = [];
  private static startupSettings: string | null = null;
  private static startupSettingsSentAtMs: number | null = null;
  private static lastSentLine: RecentLogEntry | null = null;
  private static inFlight: CheckInContents | null = null;

  // Exported for tests: forgets everything, and sends or not as told.
  public static reset(isEnabled: boolean = PROBE_SEND_RECENT_LOGS): void {
    this.isEnabled = isEnabled;
    this.openDisconnection = null;
    this.unsentDisconnections = [];
    this.startupSettings = null;
    this.startupSettingsSentAtMs = null;
    this.lastSentLine = null;
    this.inFlight = null;
  }

  /*
   * The block the probe printed at startup (ProbeApiDiagnostics
   * .logStartupEnvironment), redacted as its log is: a key or a password
   * is never sent, whatever field holds it.
   */
  public static recordStartupSettings(environment: JSONObject): void {
    try {
      this.startupSettings = ProbeRecentProblemsUtil.cut(
        JSON.stringify(redactLogValue(environment), null, 2),
        MAX_PROBE_STARTUP_SETTINGS_LENGTH,
      );
      this.startupSettingsSentAtMs = null;
    } catch (err) {
      logger.debug("Could not keep this probe's startup settings.");
      logger.debug(err);
    }
  }

  // A request to OneUptime that got no answer at all (ProbeApiDiagnostics).
  public static recordRequestFailure(data: {
    // When the request was sent.
    startedAtMs: number;
    stalledAt: string;
    error: string | null;
  }): void {
    const stalledAt: ProbeStallPhase = Object.values(ProbeStallPhase).includes(
      data.stalledAt as ProbeStallPhase,
    )
      ? (data.stalledAt as ProbeStallPhase)
      : ProbeStallPhase.Unknown;

    if (!this.openDisconnection) {
      this.openDisconnection = {
        fromMs: data.startedAtMs,
        failedRequestCount: 0,
        stallCounts: new Map(),
        lastStalledAt: stalledAt,
        error: null,
        selfTest: null,
      };
    }

    const open: OpenDisconnection = this.openDisconnection;

    open.failedRequestCount++;
    open.fromMs = Math.min(open.fromMs, data.startedAtMs);
    open.stallCounts.set(stalledAt, (open.stallCounts.get(stalledAt) || 0) + 1);
    open.lastStalledAt = stalledAt;
    open.error = data.error
      ? ProbeRecentProblemsUtil.cut(
          String(redactLogValue(data.error)),
          MAX_PROBE_RECENT_LOG_LINE_LENGTH,
        )
      : open.error;
  }

  /*
   * A connectivity self-test that ran while requests failed: kept with the
   * time the probe could not reach OneUptime, or, when a request got
   * through before it finished, with the time that just ended.
   */
  public static recordSelfTest(data: {
    result: JSONObject;
    startedAtMs: number;
  }): void {
    const selfTest: ProbeSelfTest | null =
      ProbeRecentProblemsUtil.fromSelfTestResult(
        redactLogValue(data.result),
        new Date(data.startedAtMs),
      );

    if (!selfTest) {
      return;
    }

    if (this.openDisconnection) {
      this.openDisconnection.selfTest = selfTest;
      return;
    }

    const last: ProbeDisconnection | undefined =
      this.unsentDisconnections[this.unsentDisconnections.length - 1];

    if (last && data.startedAtMs <= Date.parse(last.to)) {
      last.selfTest = selfTest;
    }
  }

  /*
   * Any answer from OneUptime: a time the probe could not reach it is over.
   * Kept to send when enough requests failed in a row; a blip is not.
   */
  public static recordServerContact(atMs: number = Date.now()): void {
    const open: OpenDisconnection | null = this.openDisconnection;

    if (!open) {
      return;
    }

    this.openDisconnection = null;

    if (open.failedRequestCount < PROBE_DISCONNECTION_MIN_FAILED_REQUESTS) {
      return;
    }

    this.unsentDisconnections.push({
      from: new Date(open.fromMs).toISOString(),
      to: new Date(Math.max(atMs, open.fromMs)).toISOString(),
      failedRequestCount: open.failedRequestCount,
      stalledAt: ProbeRecentProblems.getMostCommonStall(open),
      error: open.error,
      selfTest: open.selfTest,
    });

    this.unsentDisconnections = this.unsentDisconnections.slice(
      -MAX_PROBE_DISCONNECTIONS,
    );
  }

  /*
   * What the next check-in carries ({} for nothing): the replica's id and
   * host, the lines logged since the last check-in OneUptime answered, the
   * times it could not reach OneUptime that it has not sent, and its
   * startup settings when they are due.
   */
  public static readForCheckIn(data: {
    instanceId: string;
    hostname: string;
    nowMs?: number | undefined;
  }): JSONObject {
    this.inFlight = null;

    if (!this.isEnabled) {
      return {};
    }

    try {
      const nowMs: number = data.nowMs ?? Date.now();
      const newLines: Array<RecentLogEntry> = this.readNewLines();
      const lines: Array<ProbeRecentLogLine> = [];

      for (const entry of newLines.slice(-MAX_PROBE_RECENT_LOG_LINES)) {
        const line: ProbeRecentLogLine | null =
          ProbeRecentProblemsUtil.readLine(entry);

        if (line) {
          lines.push(line);
        }
      }

      const hasStartupSettings: boolean =
        this.startupSettings !== null &&
        (this.startupSettingsSentAtMs === null ||
          nowMs - this.startupSettingsSentAtMs >=
            PROBE_STARTUP_SETTINGS_RESEND_MS);

      const disconnections: Array<ProbeDisconnection> = [
        ...this.unsentDisconnections,
      ];

      if (
        lines.length === 0 &&
        disconnections.length === 0 &&
        !hasStartupSettings
      ) {
        return {};
      }

      const report: ProbeRecentProblemsReport = {
        instanceId: data.instanceId,
        hostname: data.hostname,
        startupSettings: hasStartupSettings ? this.startupSettings : null,
        lines,
        disconnections,
      };

      this.inFlight = {
        lastLine:
          newLines.length > 0
            ? (newLines[newLines.length - 1] as RecentLogEntry)
            : this.lastSentLine,
        disconnections,
        hasStartupSettings,
        builtAtMs: nowMs,
      };

      return {
        [PROBE_RECENT_PROBLEMS_FIELD]: report as unknown as JSONObject,
      };
    } catch (err) {
      logger.debug("Could not read this probe's recent problems for check-in.");
      logger.debug(err);
      return {};
    }
  }

  // OneUptime answered the check-in: what it carried is sent.
  public static markCheckInAnswered(): void {
    const sent: CheckInContents | null = this.inFlight;

    this.inFlight = null;

    if (!sent) {
      return;
    }

    this.lastSentLine = sent.lastLine;

    this.unsentDisconnections = this.unsentDisconnections.filter(
      (disconnection: ProbeDisconnection): boolean => {
        return !sent.disconnections.includes(disconnection);
      },
    );

    if (sent.hasStartupSettings) {
      this.startupSettingsSentAtMs = sent.builtAtMs;
    }
  }

  /*
   * The warnings and errors in the logger's recent lines since the last one
   * a check-in that was answered carried: all of them when that one is no
   * longer there.
   */
  private static readNewLines(): Array<RecentLogEntry> {
    const recent: Array<RecentLogEntry> = logger.getRecentLogs();
    const lastSentIndex: number = this.lastSentLine
      ? recent.lastIndexOf(this.lastSentLine)
      : -1;

    return recent
      .slice(lastSentIndex + 1)
      .filter((entry: RecentLogEntry): boolean => {
        return LEVELS_SENT.includes(entry.level);
      });
  }

  // Where most of its requests stalled: a phase read off the socket first.
  private static getMostCommonStall(open: OpenDisconnection): ProbeStallPhase {
    let mostCommon: ProbeStallPhase = ProbeStallPhase.Unknown;
    let mostCount: number = 0;

    for (const [phase, count] of open.stallCounts.entries()) {
      if (phase === ProbeStallPhase.Unknown) {
        continue;
      }

      if (
        count > mostCount ||
        (count === mostCount && phase === open.lastStalledAt)
      ) {
        mostCommon = phase;
        mostCount = count;
      }
    }

    return mostCommon;
  }
}
