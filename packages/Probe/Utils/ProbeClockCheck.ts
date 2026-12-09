import logger, { OPERATOR_NOTICE } from "Common/Server/Utils/Logger";
import { ClockSkewAmount } from "Common/Types/InstallationHealth/ClockSkew";
import Dictionary from "Common/Types/Dictionary";
import ProbeClockSkewUtil, {
  PROBE_CLOCK_SKEW_WARN_MS,
} from "Common/Types/Probe/ProbeClockSkew";

/*
 * WHETHER THIS PROBE'S CLOCK AGREES WITH ONEUPTIME'S, IN ITS OWN LOG (#12967).
 *
 * OneUptime compares each probe's clock with its own as the probe checks in
 * and says so in OneUptime Health and on a custom probe's page
 * (Types/Probe/ProbeClockSkew). The person who runs the probe looks in its
 * log first, so the probe says so there too, from the Date header of
 * OneUptime's answer to its check-in: OneUptime's time to the second,
 * written somewhere between when the probe sent the check-in and when the
 * answer came back. Only what is past that window counts, so a slow answer
 * never makes clocks that agree look apart.
 *
 * Past PROBE_CLOCK_SKEW_WARN_MS it warns at any LOG_LEVEL, once: again only
 * once the clocks have agreed in between, so a clock that stays off does
 * not fill the log every minute.
 */

export interface ProbeClockReading {
  // The answer's headers, as the probe's HTTP client gives them.
  headers: Dictionary<string> | undefined;
  // This probe's clock when it sent the check-in, and when the answer came.
  sentAtMs: number;
  answeredAtMs: number;
}

export default class ProbeClockCheck {
  private static isWarned: boolean = false;

  /*
   * How far behind OneUptime's this probe's clock is, at the least, by the
   * reading: negative when it is ahead, 0 when they may agree. Null when
   * the answer said no time.
   */
  public static getProvenSkewMs(reading: ProbeClockReading): number | null {
    const date: unknown =
      reading.headers?.["date"] ?? reading.headers?.["Date"];

    if (typeof date !== "string" || !date.trim()) {
      return null;
    }

    const serverMs: number = Date.parse(date);

    if (
      !Number.isFinite(serverMs) ||
      !Number.isFinite(reading.sentAtMs) ||
      !Number.isFinite(reading.answeredAtMs) ||
      reading.answeredAtMs < reading.sentAtMs
    ) {
      return null;
    }

    /*
     * OneUptime's clock read between serverMs and a second later (the
     * header drops the milliseconds) while this probe's read between
     * sentAtMs and answeredAtMs.
     */
    const behindMs: number = serverMs - reading.answeredAtMs;
    const aheadMs: number = reading.sentAtMs - (serverMs + 1000);

    if (behindMs > 0) {
      return behindMs;
    }

    return aheadMs > 0 ? -aheadMs : 0;
  }

  // Warns once when the reading proves the clocks more than 30 seconds apart.
  public static check(reading: ProbeClockReading): void {
    const skewMs: number | null = ProbeClockCheck.getProvenSkewMs(reading);

    if (skewMs === null) {
      return;
    }

    if (Math.abs(skewMs) <= PROBE_CLOCK_SKEW_WARN_MS) {
      ProbeClockCheck.isWarned = false;
      return;
    }

    if (ProbeClockCheck.isWarned) {
      return;
    }

    ProbeClockCheck.isWarned = true;
    logger.warn(ProbeClockCheck.getWarning(skewMs), OPERATOR_NOTICE);
  }

  public static getWarning(skewMs: number): string {
    const amount: ClockSkewAmount = ProbeClockSkewUtil.getAmount(skewMs);
    const howFar: string = `${amount.count} ${amount.unit}${amount.count === 1 ? "" : "s"}`;

    return `This probe's clock is ${howFar} ${skewMs > 0 ? "behind" : "ahead of"} OneUptime's, by the time OneUptime wrote on its answer to the probe's check-in. One-time codes the probe makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much. Turn on NTP (chrony, systemd-timesyncd) on its host.`;
  }

  // For tests: as a probe that has not warned yet.
  public static reset(): void {
    ProbeClockCheck.isWarned = false;
  }
}
