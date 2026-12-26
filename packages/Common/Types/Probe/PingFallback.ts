import { JSONObject } from "../JSON";

/*
 * HOW A PING OR IP CHECK WAS MADE BY A PROBE THAT CANNOT PING (#12955).
 *
 * A probe that cannot send ICMP pings - no CAP_NET_RAW and no
 * net.ipv4.ping_group_range, or ICMP blocked on its way out - checks every
 * Ping and IP monitor with a TCP connection to port 80 instead. The probe
 * marks each such result (ProbeMonitorResponse.pingFallback): the port it
 * connected to, why it could not ping, and in the probe's own words what
 * its ICMP self-check found. The monitor's latest result shows it.
 *
 * A router, a switch or a database server answers pings but has nothing on
 * port 80. A host that refuses the connection is online all the same. One
 * that is silent there is offline only if it answered there before
 * (hasAnsweredBefore); otherwise its result has no isOnline, and nothing is
 * judged by it (#17751).
 *
 * A global probe is no project's: the server's operator runs it, and it
 * checks the monitors of every project that picks it. Its self-check is
 * for the server's admins, in OneUptime Health, as its page's is (#13049).
 * OneUptime keeps its result without it, marked as a global probe's
 * (toKept), and the monitor's result tells the project's members what they
 * can do instead of a fix only the operator can make.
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
  /*
   * The TCP port the check connected to instead of pinging. None in the
   * result of a network device whose probe, from before 18.8.0, did not try.
   */
  port?: number | undefined;
  cause: PingFallbackCause;
  /*
   * What the probe's ICMP self-check found, as the probe says it. Empty in
   * a global probe's result, and in one whose probe OneUptime could not
   * tell.
   */
  reason: string;
  /*
   * Set by OneUptime, never by a probe, as it keeps the result of a global
   * probe (#13049).
   */
  isGlobalProbe?: boolean | undefined;
  // Set by OneUptime: the host, silent now, answered on this port before.
  hasAnsweredBefore?: boolean | undefined;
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
    const port: unknown = json["port"] ?? undefined;
    const cause: unknown = json["cause"];
    const reason: unknown = json["reason"];

    if (
      port !== undefined &&
      (typeof port !== "number" ||
        !Number.isInteger(port) ||
        port < 1 ||
        port > 65535)
    ) {
      return undefined;
    }

    if (
      !Object.values(PingFallbackCause).includes(cause as PingFallbackCause)
    ) {
      return undefined;
    }

    return {
      ...(port === undefined ? {} : { port: port }),
      cause: cause as PingFallbackCause,
      reason:
        typeof reason === "string"
          ? reason.trim().slice(0, MAX_PING_FALLBACK_REASON_LENGTH)
          : "",
      ...(json["isGlobalProbe"] === true ? { isGlobalProbe: true } : {}),
      ...(json["hasAnsweredBefore"] === true
        ? { hasAnsweredBefore: true }
        : {}),
    };
  }

  /*
   * A result's pingFallback as OneUptime keeps it, read as above (#13049):
   * with what the probe's self-check found only for a project's own probe.
   * A global probe's leaves it out and says it is a global probe's. When
   * OneUptime could not tell whose probe it is (isGlobalProbe null), it
   * leaves it out too and says nothing of whose it is. A probe that marks
   * its own result as a global probe's is not taken at its word.
   */
  public static toKept(
    value: unknown,
    data: { isGlobalProbe: boolean | null },
  ): PingFallback | undefined {
    const fallback: PingFallback | undefined = PingFallbackUtil.read(value);

    if (!fallback) {
      return undefined;
    }

    return {
      ...(fallback.port === undefined ? {} : { port: fallback.port }),
      cause: fallback.cause,
      reason: data.isGlobalProbe === false ? fallback.reason : "",
      ...(data.isGlobalProbe === true ? { isGlobalProbe: true } : {}),
    };
  }
}
