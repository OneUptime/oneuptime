import ClockSkewUtil, {
  ClockSkewAmount,
} from "../InstallationHealth/ClockSkew";
import { translationKey } from "../Translator";

/*
 * WHETHER A PROBE'S CLOCK AGREES WITH ONEUPTIME'S (#12967).
 *
 * A probe's clock does more than stamp its results (monitoredAt). A
 * monitor that signs in with a one-time code gets one made on the probe's
 * clock, for a 30-second window; certificate revocation answers are judged
 * on it, with five minutes to spare. Nothing compared it with OneUptime's,
 * and one consequence hid itself: a replica's diagnostics carry the time
 * the probe read on its own clock (reportedAt), and OneUptime kept them
 * only while that was under five minutes old, so a probe whose clock ran
 * more than five minutes slow dropped out of every fleet finding without a
 * word.
 *
 * Now OneUptime notes when it received each snapshot, on its own clock
 * (receivedAt, ProbeReplicaDiagnosticsStore), keeps it by that, and keeps
 * how far apart the two are: clockSkewMs, receivedAt less reportedAt, so
 * positive when the probe's clock is behind. The time the request took is
 * in it too, a second or so. Past PROBE_CLOCK_SKEW_WARN_MS one-time codes
 * can fail: worth a look. Past PROBE_CLOCK_SKEW_FIX_MS revocation answers
 * are judged out of date too: something to fix. OneUptime Health says so
 * of each probe (InstallationHealth's probeFleetFindings), a custom probe's
 * page says so of its own (ProbeSelfChecks), and the probe logs it once
 * from the Date header of OneUptime's answers (Probe/Utils/ProbeClockCheck).
 * How far apart is said as WP05's datastore clocks are (ClockSkewUtil).
 */

export const PROBE_CLOCK_SKEW_WARN_MS: number = 30 * 1000;
export const PROBE_CLOCK_SKEW_FIX_MS: number = 5 * 60 * 1000;

// No clock is this far off: a value past it is no reading.
const MAX_PROBE_CLOCK_SKEW_MS: number = 10 * 365 * 24 * 60 * 60 * 1000;

// The replica furthest off, past PROBE_CLOCK_SKEW_WARN_MS.
export interface ProbeClockSkewVerdict {
  // How far apart the clocks are, either way.
  skewMs: number;
  // The probe's clock is ahead of OneUptime's (else behind it).
  isProbeAhead: boolean;
  isFix: boolean;
}

/*
 * The finding's words when the probe's clock is ahead of OneUptime's; the
 * catalogue's (INSTALLATION_HEALTH_WORDS) say it is behind, as a clock that
 * stopped syncing mostly is.
 */
export const PROBE_CLOCK_SKEW_AHEAD_WORDS: string = translationKey(
  "Probe {{probe}}'s clock is {{amount}} ahead of OneUptime's. One-time codes it makes for monitors that sign in with them can fail, and the times it stamps on its checks are off by as much.",
);

export default class ProbeClockSkewUtil {
  /*
   * How far the probe's clock is behind OneUptime's, from a snapshot the
   * probe stamped at `reportedAt` and OneUptime received at `receivedAt`:
   * negative when it is ahead. Null when `reportedAt` is no time.
   */
  public static getSkewMs(data: {
    reportedAt: string;
    receivedAt: Date;
  }): number | null {
    const reportedAtMs: number = new Date(data.reportedAt).getTime();

    if (!Number.isFinite(reportedAtMs)) {
      return null;
    }

    return ProbeClockSkewUtil.readSkewMs(
      data.receivedAt.getTime() - reportedAtMs,
    );
  }

  // A skew kept with a snapshot, read strictly: null for anything else.
  public static readSkewMs(value: unknown): number | null {
    if (
      typeof value !== "number" ||
      !Number.isFinite(value) ||
      Math.abs(value) > MAX_PROBE_CLOCK_SKEW_MS
    ) {
      return null;
    }

    return Math.round(value);
  }

  /*
   * The replica furthest off, past PROBE_CLOCK_SKEW_WARN_MS, of the skews
   * its replicas were received with; null when every one agrees, or none
   * was read.
   */
  public static getVerdict(
    skews: ReadonlyArray<number | null | undefined>,
  ): ProbeClockSkewVerdict | null {
    let worst: ProbeClockSkewVerdict | null = null;

    for (const value of skews) {
      const skewMs: number | null = ProbeClockSkewUtil.readSkewMs(value);

      if (skewMs === null) {
        continue;
      }

      const distanceMs: number = Math.abs(skewMs);

      if (
        distanceMs > PROBE_CLOCK_SKEW_WARN_MS &&
        (!worst || distanceMs > worst.skewMs)
      ) {
        worst = {
          skewMs: distanceMs,
          isProbeAhead: skewMs < 0,
          isFix: distanceMs > PROBE_CLOCK_SKEW_FIX_MS,
        };
      }
    }

    return worst;
  }

  /*
   * How far apart, as a finding says it: the nearest whole second under a
   * minute, then whole minutes, hours or days (ClockSkewUtil.getAmount).
   */
  public static getAmount(skewMs: number): ClockSkewAmount {
    return ClockSkewUtil.getAmount(Math.abs(skewMs));
  }
}
