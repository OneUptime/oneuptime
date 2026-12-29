import { JSONObject } from "../JSON";
import ProbeClockSkewUtil, { ProbeClockSkewVerdict } from "./ProbeClockSkew";
import ProbeDisagreementUtil, { ProbeDisagreement } from "./ProbeDisagreement";
import ProbeEgressUtil, { ProbeEgress, ProbeEgressLoss } from "./ProbeEgress";
import {
  MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH,
  PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
  PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES,
  ProbeReplicaDiagnostics,
} from "./ProbeReplicaDiagnostics";

/*
 * WHAT A CUSTOM PROBE'S OWN SELF-CHECKS FOUND, ON ITS PAGE (#12955).
 *
 * With every check-in, each replica of a probe reports whether it can send
 * ICMP pings and run the synthetic browser, with /dev/shm's free space
 * (ProbeReplicaDiagnostics, #12026). Only master admins saw it, as
 * OneUptime Health's findings - while the probe's owners are the people
 * whose ping monitors read Offline and the only ones who can grant the
 * probe CAP_NET_RAW. The probe's page now shows it to them: GET
 * /probe/:id/self-checks (ProbeAPI) answers the members of the probe's own
 * project only - another project's probe, or a global probe, which is no
 * project's, is not answered for.
 *
 * Only what the page shows leaves the server: of each replica that checked
 * in within the last five minutes, its two self-checks and /dev/shm's free
 * space - none of its host name, settings or load. No replicas is "not
 * reported": a probe from before #12026, one that has not checked in, or a
 * Valkey OneUptime could not read.
 *
 * A self-check fails as OneUptime Health's finding says it does
 * (InstallationHealth ProbeIcmpUnavailable, ProbePlaywrightUnavailable),
 * with the same reason.
 *
 * Beside them, how far each replica's clock was off OneUptime's when it
 * checked in (#12967): OneUptime measures that, not the probe, and it is off
 * as Health's ProbeClockSkew finding says, past 30 seconds.
 *
 * And whether it reaches the internet (#12957, ProbeEgress): lost, as
 * Health's ProbeEgressLost finding says, with when, why and what it holds
 * meanwhile, or that it is told not to check (#16655), which is a choice
 * and no failure. With them, when it failed most of its checks of monitors
 * other probes saw up in the last ten minutes (ProbeDisagreement), as
 * OneUptime counted them.
 */

export const PROBE_SELF_CHECKS_ROUTE: string = "/self-checks";

export interface ProbeReplicaSelfChecks {
  icmpCapable: boolean;
  // Ping and IP monitors are checked with a TCP connection to port 80.
  icmpFallbackActive: boolean;
  icmpError: string | null;
  playwrightReady: boolean;
  playwrightError: string | null;
  devShmFreeBytes: number | null;
  /*
   * How far its clock was behind OneUptime's when it last checked in,
   * negative when ahead (ProbeClockSkew); null when that was not noted.
   */
  clockSkewMs: number | null;
  /*
   * Whether it reaches the internet (ProbeEgress); left out when it did
   * not say - it has not asked yet, never asks, or is from before #12957.
   */
  egress?: ProbeEgress | undefined;
  /*
   * False when it never asks: PROBE_INTERNET_ACCESS_CHECK_ENABLED=false.
   * Left out otherwise.
   */
  internetAccessCheckEnabled?: boolean | undefined;
}

export interface ProbeSelfChecks {
  // The replicas that checked in within the last five minutes.
  replicas: Array<ProbeReplicaSelfChecks>;
  /*
   * When it failed most of its checks of monitors another probe saw up in
   * the last ten minutes (ProbeDisagreement); left out otherwise.
   */
  disagreement?: ProbeDisagreement | undefined;
}

export enum ProbeSelfCheckState {
  Passing = "passing",
  Failing = "failing",
  NotReported = "not-reported",
  // The probe is told not to check it: only its internet access can be.
  TurnedOff = "turned-off",
}

export interface ProbeIcmpSelfCheck {
  state: ProbeSelfCheckState;
  // Why the first failing replica cannot ping, as Health says it.
  reason: string | null;
  // Whether that replica checks Ping and IP monitors over TCP port 80.
  fallbackActive: boolean;
  failingReplicaCount: number;
  replicaCount: number;
}

export interface ProbeBrowserSelfCheck {
  state: ProbeSelfCheckState;
  // What the first failing replica's browser self-check found, if it said.
  reason: string | null;
  /*
   * /dev/shm's free space: the first failing replica's, or when none fails
   * the least any replica reported. Null when none reported it (not Linux).
   */
  devShmFreeBytes: number | null;
  failingReplicaCount: number;
  replicaCount: number;
}

export interface ProbeClockSelfCheck {
  /*
   * Not reported when no replica's clock was compared: snapshots kept
   * before OneUptime compared them, for five minutes after it is upgraded.
   */
  state: ProbeSelfCheckState;
  // The replica furthest off, past PROBE_CLOCK_SKEW_WARN_MS.
  verdict: ProbeClockSkewVerdict | null;
  failingReplicaCount: number;
  replicaCount: number;
}

export interface ProbeInternetAccessSelfCheck {
  /*
   * Not reported when no replica said: a probe from before #12957, or one
   * that has not asked yet. Turned off when none said because one of them
   * is told not to ask. Passing is a probe that reaches the internet, or
   * that has not reached it since it started (hasReached false).
   */
  state: ProbeSelfCheckState;
  // Whether one of its replicas reached it since it started.
  hasReached: boolean;
  // When one of its replicas lost the access it had: when, why, what it holds.
  loss: ProbeEgressLoss | null;
  failingReplicaCount: number;
  replicaCount: number;
}

const readText: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string") {
    return null;
  }

  const trimmed: string = value.trim();

  return trimmed
    ? trimmed.slice(0, MAX_REPLICA_DIAGNOSTICS_ERROR_LENGTH)
    : null;
};

const readBytes: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) && value >= 0
    ? Math.floor(value)
    : null;
};

export default class ProbeSelfChecksUtil {
  // Of each replica's diagnostics, only its self-checks.
  public static fromReplicaDiagnostics(
    replicas: Array<ProbeReplicaDiagnostics>,
    disagreement?: ProbeDisagreement | null | undefined,
  ): ProbeSelfChecks {
    return {
      replicas: replicas
        .slice(0, PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE)
        .map((replica: ProbeReplicaDiagnostics): ProbeReplicaSelfChecks => {
          const egress: ProbeEgress | null = ProbeEgressUtil.read(
            replica.egress,
          );

          return {
            icmpCapable: replica.icmpCapable,
            icmpFallbackActive: replica.icmpFallbackActive,
            icmpError: readText(replica.icmpError),
            playwrightReady: replica.playwrightReady,
            playwrightError: readText(replica.playwrightError),
            devShmFreeBytes: readBytes(replica.devShmFreeBytes),
            clockSkewMs: ProbeClockSkewUtil.readSkewMs(replica.clockSkewMs),
            ...(egress ? { egress: egress } : {}),
            ...(replica.internetAccessCheckEnabled === false
              ? { internetAccessCheckEnabled: false }
              : {}),
          };
        }),
      ...(disagreement ? { disagreement: disagreement } : {}),
    };
  }

  public static toJSON(selfChecks: ProbeSelfChecks): JSONObject {
    return {
      replicas: selfChecks.replicas.map(
        (replica: ProbeReplicaSelfChecks): JSONObject => {
          return {
            icmpCapable: replica.icmpCapable,
            icmpFallbackActive: replica.icmpFallbackActive,
            icmpError: replica.icmpError,
            playwrightReady: replica.playwrightReady,
            playwrightError: replica.playwrightError,
            devShmFreeBytes: replica.devShmFreeBytes,
            clockSkewMs: replica.clockSkewMs,
            ...(replica.egress
              ? { egress: ProbeEgressUtil.toJSON(replica.egress) }
              : {}),
            ...(replica.internetAccessCheckEnabled === false
              ? { internetAccessCheckEnabled: false }
              : {}),
          };
        },
      ),
      ...(selfChecks.disagreement
        ? {
            disagreement: ProbeDisagreementUtil.toJSON(selfChecks.disagreement),
          }
        : {}),
    };
  }

  // The server's answer, as the page reads it: anything else is no replica.
  public static fromJSON(json: unknown): ProbeSelfChecks {
    const replicas: unknown =
      json && typeof json === "object" && !Array.isArray(json)
        ? (json as JSONObject)["replicas"]
        : undefined;

    if (!Array.isArray(replicas)) {
      return { replicas: [] };
    }

    const read: Array<ProbeReplicaSelfChecks> = [];

    for (const value of replicas.slice(
      0,
      PROBE_REPLICA_DIAGNOSTICS_MAX_REPLICAS_PER_PROBE,
    )) {
      if (!value || typeof value !== "object" || Array.isArray(value)) {
        continue;
      }

      const replica: JSONObject = value as JSONObject;

      if (
        typeof replica["icmpCapable"] !== "boolean" ||
        typeof replica["playwrightReady"] !== "boolean"
      ) {
        continue;
      }

      const egress: ProbeEgress | null = ProbeEgressUtil.read(
        replica["egress"],
      );

      read.push({
        icmpCapable: replica["icmpCapable"],
        icmpFallbackActive: replica["icmpFallbackActive"] === true,
        icmpError: readText(replica["icmpError"]),
        playwrightReady: replica["playwrightReady"],
        playwrightError: readText(replica["playwrightError"]),
        devShmFreeBytes: readBytes(replica["devShmFreeBytes"]),
        clockSkewMs: ProbeClockSkewUtil.readSkewMs(replica["clockSkewMs"]),
        ...(egress ? { egress: egress } : {}),
        ...(replica["internetAccessCheckEnabled"] === false
          ? { internetAccessCheckEnabled: false }
          : {}),
      });
    }

    const disagreement: ProbeDisagreement | null = ProbeDisagreementUtil.read(
      (json as JSONObject)["disagreement"],
    );

    return {
      replicas: read,
      ...(disagreement ? { disagreement: disagreement } : {}),
    };
  }

  public static isIcmpFailing(replica: ProbeReplicaSelfChecks): boolean {
    return (
      !replica.icmpCapable ||
      replica.icmpFallbackActive ||
      Boolean(replica.icmpError)
    );
  }

  public static isBrowserFailing(replica: ProbeReplicaSelfChecks): boolean {
    return (
      !replica.playwrightReady ||
      Boolean(replica.playwrightError) ||
      (replica.devShmFreeBytes !== null &&
        replica.devShmFreeBytes <
          PROBE_REPLICA_DIAGNOSTICS_MIN_DEV_SHM_FREE_BYTES)
    );
  }

  public static getIcmp(selfChecks: ProbeSelfChecks): ProbeIcmpSelfCheck {
    const failing: Array<ProbeReplicaSelfChecks> = selfChecks.replicas.filter(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return ProbeSelfChecksUtil.isIcmpFailing(replica);
      },
    );
    const first: ProbeReplicaSelfChecks | undefined = failing[0];

    return {
      state: ProbeSelfChecksUtil.getState(selfChecks, failing),
      reason: first
        ? first.icmpError ||
          (first.icmpFallbackActive
            ? "native ICMP unavailable; falling back to TCP port 80."
            : "native ICMP sockets are unavailable.")
        : null,
      fallbackActive: Boolean(first?.icmpFallbackActive),
      failingReplicaCount: failing.length,
      replicaCount: selfChecks.replicas.length,
    };
  }

  public static getBrowser(selfChecks: ProbeSelfChecks): ProbeBrowserSelfCheck {
    const failing: Array<ProbeReplicaSelfChecks> = selfChecks.replicas.filter(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return ProbeSelfChecksUtil.isBrowserFailing(replica);
      },
    );
    const first: ProbeReplicaSelfChecks | undefined = failing[0];

    const reported: Array<number> = selfChecks.replicas
      .map((replica: ProbeReplicaSelfChecks): number | null => {
        return replica.devShmFreeBytes;
      })
      .filter((bytes: number | null): bytes is number => {
        return bytes !== null;
      });

    return {
      state: ProbeSelfChecksUtil.getState(selfChecks, failing),
      reason: first?.playwrightError || null,
      devShmFreeBytes: first
        ? first.devShmFreeBytes
        : reported.length > 0
          ? Math.min(...reported)
          : null,
      failingReplicaCount: failing.length,
      replicaCount: selfChecks.replicas.length,
    };
  }

  public static isClockFailing(replica: ProbeReplicaSelfChecks): boolean {
    return ProbeClockSkewUtil.getVerdict([replica.clockSkewMs]) !== null;
  }

  public static getClock(selfChecks: ProbeSelfChecks): ProbeClockSelfCheck {
    const failing: Array<ProbeReplicaSelfChecks> = selfChecks.replicas.filter(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return ProbeSelfChecksUtil.isClockFailing(replica);
      },
    );
    const isCompared: boolean = selfChecks.replicas.some(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return replica.clockSkewMs !== null;
      },
    );

    return {
      state: isCompared
        ? ProbeSelfChecksUtil.getState(selfChecks, failing)
        : ProbeSelfCheckState.NotReported,
      verdict: ProbeClockSkewUtil.getVerdict(
        selfChecks.replicas.map(
          (replica: ProbeReplicaSelfChecks): number | null => {
            return replica.clockSkewMs;
          },
        ),
      ),
      failingReplicaCount: failing.length,
      replicaCount: selfChecks.replicas.length,
    };
  }

  public static getInternetAccess(
    selfChecks: ProbeSelfChecks,
  ): ProbeInternetAccessSelfCheck {
    const reported: Array<ProbeReplicaSelfChecks> = selfChecks.replicas.filter(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return Boolean(replica.egress);
      },
    );
    const failing: Array<ProbeReplicaSelfChecks> = reported.filter(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return ProbeEgressUtil.isLost(replica.egress);
      },
    );
    const isTurnedOff: boolean = selfChecks.replicas.some(
      (replica: ProbeReplicaSelfChecks): boolean => {
        return replica.internetAccessCheckEnabled === false;
      },
    );

    return {
      state:
        reported.length > 0
          ? ProbeSelfChecksUtil.getState(selfChecks, failing)
          : isTurnedOff
            ? ProbeSelfCheckState.TurnedOff
            : ProbeSelfCheckState.NotReported,
      hasReached: reported.some((replica: ProbeReplicaSelfChecks): boolean => {
        return Boolean(replica.egress?.hasReached);
      }),
      loss: ProbeEgressUtil.getLoss(
        reported.map(
          (replica: ProbeReplicaSelfChecks): ProbeEgress | undefined => {
            return replica.egress;
          },
        ),
      ),
      failingReplicaCount: failing.length,
      replicaCount: selfChecks.replicas.length,
    };
  }

  private static getState(
    selfChecks: ProbeSelfChecks,
    failing: Array<ProbeReplicaSelfChecks>,
  ): ProbeSelfCheckState {
    if (selfChecks.replicas.length === 0) {
      return ProbeSelfCheckState.NotReported;
    }

    return failing.length > 0
      ? ProbeSelfCheckState.Failing
      : ProbeSelfCheckState.Passing;
  }
}
