import { JSONObject } from "../JSON";
import { translationKey } from "../Translator";

/*
 * WHETHER A PROBE STILL HAS ITS WAY OUT TO THE INTERNET (#12957).
 *
 * A probe that loses its way out - a firewall or proxy change, a DNS
 * resolver failing on its host, a NAT gateway outage - fails every check of
 * a public address at once. OneUptime Cloud's probes ask well-known sites
 * whether they can reach them before they report such a failure
 * (Probe/Utils/OnlineCheck), and hold the result when they cannot. A
 * self-hosted probe never asked, so that one in an air-gapped network is
 * never called offline: a lost uplink became one incident per monitor, and
 * nothing said why.
 *
 * Now a self-hosted probe learns (Probe/Utils/ProbeEgress): when it starts
 * and every ten minutes it asks the same sites over HTTPS, through its own
 * proxy settings. One that never reached them is taken to be air-gapped
 * and reports its failed checks as it always did. One that did, and then
 * cannot, has lost its internet access: it says so in one line of its log
 * and in its diagnostics (egress), with when and why, and - unless
 * PROBE_HOLD_RESULTS_WHEN_OFFLINE is false - holds the results of failed
 * checks of public addresses, as Cloud's probes do, while it still reports
 * those of private ones. OneUptime Health says so of each probe
 * (InstallationHealth's probeFleetFindings), and a custom probe's page of
 * its own (ProbeSelfChecks).
 *
 * A network kept off the internet on purpose wants no probe asking those
 * sites at all (#16655): PROBE_INTERNET_ACCESS_CHECK_ENABLED=false has it
 * ask none of them, ever, and report every failed check as it is.
 */

export const MAX_PROBE_EGRESS_ERROR_LENGTH: number = 500;

// No probe holds the results of more monitors than this: a count past it is no reading.
const MAX_PROBE_EGRESS_HELD_MONITORS: number = 1000000;

export interface ProbeEgress {
  // Whether it reached one of the reference sites when it last asked.
  reachable: boolean;
  /*
   * Whether it has reached one since it started. False is a probe taken to
   * be air-gapped, which reports its failed checks as it always did.
   */
  hasReached: boolean;
  // When it found it could not reach them, having reached them before.
  lostAt: string | null;
  // What the last of them it asked answered, when it reached none.
  error: string | null;
  /*
   * Whether it holds the results of failed checks of public addresses
   * while it cannot reach them (PROBE_HOLD_RESULTS_WHEN_OFFLINE).
   */
  holdsResults: boolean;
  // The monitors of public addresses whose results it held since it lost access.
  heldMonitorCount: number;
  // When it last asked, on its own clock.
  checkedAt: string;
}

// A probe's lost internet access, over its replicas.
export interface ProbeEgressLoss {
  // When the first of them lost it.
  lostAt: string;
  // What that replica's last reference site answered.
  error: string | null;
  holdsResults: boolean;
  // The most monitors one of them held: each holds those it was handed.
  heldMonitorCount: number;
  lostReplicaCount: number;
  replicaCount: number;
}

/*
 * The finding's words when the probe does not hold the results of public
 * addresses (PROBE_HOLD_RESULTS_WHEN_OFFLINE=false); the catalogue's
 * (INSTALLATION_HEALTH_WORDS) say it does, as it does unless told not to.
 */
export const PROBE_EGRESS_LOST_NOT_HOLDING_WORDS: string = translationKey(
  "Probe {{probe}} lost its internet access at {{time}} ({{error}}). Its checks of public addresses fail until it is back, and their monitors read as down.",
);

// "{{error}}" when the probe did not say why.
export const PROBE_EGRESS_UNKNOWN_ERROR: string = "no answer";

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return trimmed ? trimmed.slice(0, MAX_PROBE_EGRESS_ERROR_LENGTH) : null;
};

const readTime: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" || !value.trim()) {
    return null;
  }

  const time: Date = new Date(value);

  return Number.isNaN(time.getTime()) ? null : time.toISOString();
};

export default class ProbeEgressUtil {
  /*
   * A replica's egress as it reported it, bounded; null when it did not
   * report one - a probe from before #12957, or one that has not asked yet.
   */
  public static read(value: unknown): ProbeEgress | null {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return null;
    }

    const record: Record<string, unknown> = value as Record<string, unknown>;

    if (
      typeof record["reachable"] !== "boolean" ||
      typeof record["hasReached"] !== "boolean"
    ) {
      return null;
    }

    const checkedAt: string | null = readTime(record["checkedAt"]);

    if (!checkedAt) {
      return null;
    }

    const held: unknown = record["heldMonitorCount"];

    return {
      reachable: record["reachable"],
      hasReached: record["hasReached"],
      lostAt: readTime(record["lostAt"]),
      error: readText(record["error"]),
      holdsResults: record["holdsResults"] === true,
      heldMonitorCount:
        typeof held === "number" && Number.isFinite(held) && held > 0
          ? Math.min(Math.floor(held), MAX_PROBE_EGRESS_HELD_MONITORS)
          : 0,
      checkedAt: checkedAt,
    };
  }

  public static toJSON(egress: ProbeEgress): JSONObject {
    return {
      reachable: egress.reachable,
      hasReached: egress.hasReached,
      lostAt: egress.lostAt,
      error: egress.error,
      holdsResults: egress.holdsResults,
      heldMonitorCount: egress.heldMonitorCount,
      checkedAt: egress.checkedAt,
    };
  }

  // Whether it lost the internet access it had: never so of an air-gapped probe.
  public static isLost(egress: ProbeEgress | null | undefined): boolean {
    return Boolean(
      egress && egress.hasReached && !egress.reachable && egress.lostAt,
    );
  }

  /*
   * Of a probe's replicas' egress, its loss: null unless one of them lost
   * the access it had.
   */
  public static getLoss(
    egresses: ReadonlyArray<ProbeEgress | null | undefined>,
  ): ProbeEgressLoss | null {
    let first: ProbeEgress | null = null;
    let lostReplicaCount: number = 0;
    let heldMonitorCount: number = 0;

    for (const egress of egresses) {
      if (!egress || !ProbeEgressUtil.isLost(egress)) {
        continue;
      }

      lostReplicaCount++;
      heldMonitorCount = Math.max(heldMonitorCount, egress.heldMonitorCount);

      if (
        !first ||
        new Date(egress.lostAt!).getTime() < new Date(first.lostAt!).getTime()
      ) {
        first = egress;
      }
    }

    if (!first) {
      return null;
    }

    return {
      lostAt: first.lostAt!,
      error: first.error,
      holdsResults: first.holdsResults,
      heldMonitorCount: heldMonitorCount,
      lostReplicaCount: lostReplicaCount,
      replicaCount: egresses.length,
    };
  }
}
