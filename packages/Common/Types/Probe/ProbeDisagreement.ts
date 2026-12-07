import { JSONObject } from "../JSON";

/*
 * A PROBE THAT FAILS WHAT THE OTHER PROBES PASS (#12957).
 *
 * A probe that lost part of its way out - a route, a firewall rule, a
 * resolver - fails its checks of addresses the other probes still reach,
 * and nothing named it: quorum spares a monitor several probes check
 * (#12313), but not the probe. OneUptime now counts, of each probe's checks
 * of a monitor another probe saw up within the last ten minutes, those it
 * failed (Server/Utils/Probe/ProbeAgreementStore). More than 80% of them,
 * across at least 10 monitors, and OneUptime Health names the probe
 * (InstallationHealth's probeFleetFindings), as a custom probe's page does
 * its own (ProbeSelfChecks).
 *
 * A check fails as the probe reported it: it could not reach the monitor or
 * get an answer (isOnline false), not as the monitor's criteria judge it.
 * Only a monitor that more than one probe checks is counted.
 */

export const PROBE_DISAGREEMENT_WINDOW_MINUTES: number = 10;
// More than this share of its checks failed while another probe saw them up.
export const PROBE_DISAGREEMENT_MIN_FAILED_SHARE: number = 0.8;
// Across at least this many monitors.
export const PROBE_DISAGREEMENT_MIN_MONITORS: number = 10;

export interface ProbeDisagreementCounts {
  // Its checks of monitors another probe saw up in the window.
  checkCount: number;
  // Of those, the ones it failed.
  failedCheckCount: number;
  // The monitors it failed while another probe saw them up.
  monitorCount: number;
}

export interface ProbeDisagreement extends ProbeDisagreementCounts {
  // failedCheckCount over checkCount, as a whole percent: 95.
  failedPercent: number;
}

const readCount: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : null;
};

export default class ProbeDisagreementUtil {
  /*
   * The disagreement of a probe's counts over the window: null unless it
   * failed more than PROBE_DISAGREEMENT_MIN_FAILED_SHARE of them, across at
   * least PROBE_DISAGREEMENT_MIN_MONITORS monitors.
   */
  public static getVerdict(
    counts: ProbeDisagreementCounts,
  ): ProbeDisagreement | null {
    if (
      counts.checkCount <= 0 ||
      counts.monitorCount < PROBE_DISAGREEMENT_MIN_MONITORS ||
      counts.failedCheckCount / counts.checkCount <=
        PROBE_DISAGREEMENT_MIN_FAILED_SHARE
    ) {
      return null;
    }

    return {
      checkCount: counts.checkCount,
      failedCheckCount: Math.min(counts.failedCheckCount, counts.checkCount),
      monitorCount: counts.monitorCount,
      failedPercent: Math.min(
        100,
        Math.floor((counts.failedCheckCount / counts.checkCount) * 100),
      ),
    };
  }

  public static toJSON(disagreement: ProbeDisagreement): JSONObject {
    return {
      checkCount: disagreement.checkCount,
      failedCheckCount: disagreement.failedCheckCount,
      monitorCount: disagreement.monitorCount,
      failedPercent: disagreement.failedPercent,
    };
  }

  // A disagreement as the server sent it; null for anything else.
  public static read(value: unknown): ProbeDisagreement | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const record: Record<string, unknown> = value as Record<string, unknown>;
    const checkCount: number | null = readCount(record["checkCount"]);
    const failedCheckCount: number | null = readCount(
      record["failedCheckCount"],
    );
    const monitorCount: number | null = readCount(record["monitorCount"]);

    if (checkCount === null || failedCheckCount === null || !monitorCount) {
      return null;
    }

    return ProbeDisagreementUtil.getVerdict({
      checkCount: checkCount,
      failedCheckCount: failedCheckCount,
      monitorCount: monitorCount,
    });
  }
}
