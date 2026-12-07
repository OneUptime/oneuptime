import { JSONObject } from "../JSON";

/*
 * HOW A PING OR IP CHECK WAS MADE BY A PROBE THAT CANNOT PING (#12955).
 *
 * A probe that cannot send ICMP pings - no CAP_NET_RAW and no
 * net.ipv4.ping_group_range, or ICMP blocked on its way out - checks every
 * Ping and IP monitor with a TCP connection to port 80 instead. A router, a
 * switch or a database server answers pings but has nothing on port 80, so
 * it read Offline, and nothing on the result said why. The probe now marks
 * each such result (ProbeMonitorResponse.pingFallback): the port it
 * connected to, why it could not ping, and in the probe's own words what
 * its ICMP self-check found. The monitor's latest result shows it.
 */

export const PING_FALLBACK_PORT: number = 80;

// Longest reason a result carries: the probe's own self-check message.
export const MAX_PING_FALLBACK_REASON_LENGTH: number = 500;

export enum PingFallbackCause {
  /*
   * The probe cannot send ICMP itself: no CAP_NET_RAW, no
   * net.ipv4.ping_group_range, no ping binary.
   */
  NoIcmpOnProbe = "no-icmp-on-probe",
  // It can, but ICMP is blocked between it and what it checks.
  IcmpBlockedOutbound = "icmp-blocked-outbound",
}

export default interface PingFallback {
  // The TCP port the check connected to instead of pinging.
  port: number;
  cause: PingFallbackCause;
  // What the probe's ICMP self-check found, as the probe says it.
  reason: string;
}

export class PingFallbackUtil {
  /*
   * A result's pingFallback, as stored and read back: undefined for a real
   * ping, a result from a probe of before #12955, or anything not this
   * shape.
   */
  public static read(value: unknown): PingFallback | undefined {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return undefined;
    }

    const json: JSONObject = value as JSONObject;
    const port: unknown = json["port"];
    const cause: unknown = json["cause"];
    const reason: unknown = json["reason"];

    if (
      typeof port !== "number" ||
      !Number.isInteger(port) ||
      port < 1 ||
      port > 65535
    ) {
      return undefined;
    }

    if (
      !Object.values(PingFallbackCause).includes(cause as PingFallbackCause)
    ) {
      return undefined;
    }

    return {
      port: port,
      cause: cause as PingFallbackCause,
      reason:
        typeof reason === "string"
          ? reason.trim().slice(0, MAX_PING_FALLBACK_REASON_LENGTH)
          : "",
    };
  }
}
