/*
 * WHETHER ONEUPTIME CAN RESOLVE NAMES AND REACH THE SERVICES IT USES (#12778).
 *
 * OneUptime sends through services outside the server: its email server or
 * provider, Twilio or an SMS and call gateway, WhatsApp, Telegram, Slack,
 * Microsoft Teams, Let's Encrypt, the update server, an LLM provider, the
 * licence server, oneuptime.com's daily check-in and the push relay or
 * Expo for the mobile app (#12982). On a locked-down network each fails on its own, in its
 * own log, at the moment it is needed - an incident's SMS - for one of a few
 * reasons: names that do not resolve inside the containers, a firewall or
 * NetworkPolicy that refuses or drops the connection, an outbound proxy
 * that refuses the tunnel, or a proxy that intercepts TLS with a
 * certificate authority OneUptime does not trust.
 *
 * The Network check (Server/Utils/Network/NetworkCheck) asks, when an admin
 * does and never on its own: for each host the server's settings use, it
 * resolves the name, opens a TCP connection and, for a TLS service, shakes
 * hands - through the outbound proxy where one carries the request - each
 * step within NETWORK_CHECK_STEP_TIMEOUT_MS, every host at once, and sends
 * nothing else. What it found is kept for NETWORK_CHECK_KEEP_FOR_MS, for
 * the Health page to show and the doctor to read.
 *
 * Pure, with no Node or browser APIs.
 */

// What OneUptime uses a host for: each is a feature the server's settings turn on.
export enum NetworkCheckService {
  Email = "email",
  SmsAndCalls = "sms-and-calls",
  WhatsApp = "whatsapp",
  Telegram = "telegram",
  Slack = "slack",
  MicrosoftTeams = "microsoft-teams",
  Certificates = "certificates",
  Updates = "updates",
  Ai = "ai",
  License = "license",
  // The daily check-in with oneuptime.com, unless DISABLE_INSTANCE_CHECK_IN (#12982).
  CheckIn = "check-in",
  // Pushes to the mobile app: through Expo, or the push relay (#12982).
  Push = "push",
}

// What came of one host.
export enum NetworkCheckOutcome {
  Reachable = "reachable",
  // The name did not resolve: ENOTFOUND, EAI_AGAIN.
  DnsFailed = "dns-failed",
  // Something refused the connection: ECONNREFUSED, ECONNRESET.
  Refused = "refused",
  // Nothing answered in time: a firewall that drops it.
  TimedOut = "timed-out",
  // No route to it from this server: ENETUNREACH, EHOSTUNREACH.
  NoRoute = "no-route",
  // Connected, and the TLS handshake failed or its certificate is not trusted.
  TlsFailed = "tls-failed",
  // The outbound proxy did not open the tunnel, or could not be reached.
  ProxyFailed = "proxy-failed",
  // Any other failure, with its code.
  Failed = "failed",
  /*
   * The check could not be made for it - an outbound proxy setting that
   * is not a usable URL: neither reachable nor not.
   */
  NotChecked = "not-checked",
}

// Each step - resolving, connecting, the TLS handshake, the proxy's tunnel - waits this long at most.
export const NETWORK_CHECK_STEP_TIMEOUT_MS: number = 5 * 1000;

// What the check found is kept, and shown, this long.
export const NETWORK_CHECK_KEEP_FOR_MS: number = 24 * 60 * 60 * 1000;

// At most this many hosts are checked: the settings name a handful.
export const NETWORK_CHECK_MAX_HOSTS: number = 30;

// One host the server's settings use.
export interface NetworkCheckTarget {
  service: NetworkCheckService;
  host: string;
  port: number;
  // Whether OneUptime speaks TLS to it from the start (https, SMTPS).
  isTls: boolean;
  /*
   * Whether OneUptime's requests to it go through the outbound proxy, when
   * one is set (every HTTP API), or always directly (SMTP).
   */
  usesProxy: boolean;
}

export interface NetworkCheckHostResult extends NetworkCheckTarget {
  outcome: NetworkCheckOutcome;
  /*
   * The outbound proxy the connection went through, as host:port and never
   * with its user name or password; null when it went directly.
   */
  via: string | null;
  // How long connecting (and the TLS handshake) took, when it was reachable.
  latencyMs: number | null;
  /*
   * The addresses the name resolved to. None through a proxy: the proxy
   * looks the name up.
   */
  addresses: Array<string>;
  // Who issued the certificate it was served, when it served one.
  issuer: string | null;
  // What failed, as Node or the proxy said it: "ENOTFOUND", "HTTP 403".
  error: string | null;
}

export interface NetworkCheckResult {
  checkedAt: string;
  // The name servers /etc/resolv.conf names: whom the containers ask.
  resolvers: Array<string>;
  hosts: Array<NetworkCheckHostResult>;
}

const DNS_CODES: ReadonlyArray<string> = [
  "ENOTFOUND",
  "EAI_AGAIN",
  "EAI_FAIL",
  "EAI_NODATA",
  "EAI_NONAME",
  "ENODATA",
  "ESERVFAIL",
  "ETIMEOUT",
  "ECONNREFUSED_DNS",
];

const REFUSED_CODES: ReadonlyArray<string> = [
  "ECONNREFUSED",
  "ECONNRESET",
  "EPIPE",
];

const TIMED_OUT_CODES: ReadonlyArray<string> = ["ETIMEDOUT", "ESOCKETTIMEDOUT"];

const NO_ROUTE_CODES: ReadonlyArray<string> = [
  "ENETUNREACH",
  "EHOSTUNREACH",
  "EHOSTDOWN",
  "EADDRNOTAVAIL",
  "ENETDOWN",
];

// Node's names for a certificate it does not trust, and for a handshake that failed.
const TLS_CODE: RegExp =
  /^(?:CERT_|UNABLE_TO_|SELF_SIGNED_|DEPTH_ZERO_SELF_SIGNED_CERT|ERR_TLS_|ERR_SSL_|HOSTNAME_MISMATCH|ERR_OSSL_)/;

const HOST_NAME: RegExp = /^[a-z0-9.-]{1,253}$/i;

const isObject: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
};

const readText: (value: unknown, limit: number) => string | null = (
  value: unknown,
  limit: number,
): string | null => {
  return typeof value === "string" && value.trim()
    ? value.trim().slice(0, limit)
    : null;
};

export default class NetworkCheckUtil {
  /*
   * What a failed step's error code means for the host: a name that did not
   * resolve, a connection refused, dropped or with no route, a certificate
   * not trusted, or something else.
   */
  public static getOutcomeOfError(
    code: string | null | undefined,
  ): NetworkCheckOutcome {
    const name: string = (code || "").trim().toUpperCase();

    if (DNS_CODES.includes(name)) {
      return NetworkCheckOutcome.DnsFailed;
    }

    if (REFUSED_CODES.includes(name)) {
      return NetworkCheckOutcome.Refused;
    }

    if (TIMED_OUT_CODES.includes(name)) {
      return NetworkCheckOutcome.TimedOut;
    }

    if (NO_ROUTE_CODES.includes(name)) {
      return NetworkCheckOutcome.NoRoute;
    }

    if (TLS_CODE.test(name)) {
      return NetworkCheckOutcome.TlsFailed;
    }

    return NetworkCheckOutcome.Failed;
  }

  // A host the check found something wrong with.
  public static isFailure(outcome: NetworkCheckOutcome): boolean {
    return (
      outcome !== NetworkCheckOutcome.Reachable &&
      outcome !== NetworkCheckOutcome.NotChecked
    );
  }

  // Found within the last NETWORK_CHECK_KEEP_FOR_MS: still shown.
  public static isFresh(result: NetworkCheckResult, now: Date): boolean {
    const checkedAt: number = Date.parse(result.checkedAt);

    return (
      Number.isFinite(checkedAt) &&
      now.getTime() - checkedAt < NETWORK_CHECK_KEEP_FOR_MS &&
      checkedAt <= now.getTime() + 60 * 1000
    );
  }

  // The targets, each host and port once, in the order given.
  public static withoutRepeats(
    targets: Array<NetworkCheckTarget>,
  ): Array<NetworkCheckTarget> {
    const seen: Set<string> = new Set<string>();

    return targets
      .filter((target: NetworkCheckTarget): boolean => {
        const key: string = `${target.service} ${target.host.toLowerCase()}:${target.port}`;

        if (seen.has(key)) {
          return false;
        }

        seen.add(key);

        return true;
      })
      .slice(0, NETWORK_CHECK_MAX_HOSTS);
  }

  /*
   * A target for a URL a setting holds - "https://api.example.com/v1" - or
   * null for one that is not an http or https URL with a host.
   */
  public static getTargetOfUrl(
    service: NetworkCheckService,
    url: string | null | undefined,
  ): NetworkCheckTarget | null {
    if (!url || typeof url !== "string") {
      return null;
    }

    let parsed: URL;

    try {
      parsed = new URL(url.trim());
    } catch {
      return null;
    }

    if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
      return null;
    }

    const host: string = parsed.hostname.replace(/^\[|\]$/g, "");

    if (!host) {
      return null;
    }

    const isTls: boolean = parsed.protocol === "https:";

    return {
      service: service,
      host: host,
      port: parsed.port ? Number(parsed.port) : isTls ? 443 : 80,
      isTls: isTls,
      usesProxy: true,
    };
  }

  // A stored or answered result, read back; null when it is not one.
  public static parse(value: unknown): NetworkCheckResult | null {
    if (!isObject(value)) {
      return null;
    }

    const checkedAt: string | null = readText(value["checkedAt"], 64);

    if (!checkedAt || !Number.isFinite(Date.parse(checkedAt))) {
      return null;
    }

    const services: Array<string> = Object.values(NetworkCheckService);
    const outcomes: Array<string> = Object.values(NetworkCheckOutcome);
    const hosts: Array<NetworkCheckHostResult> = [];

    for (const row of Array.isArray(value["hosts"]) ? value["hosts"] : []) {
      if (!isObject(row)) {
        continue;
      }

      const host: string | null = readText(row["host"], 253);
      const port: unknown = row["port"];

      if (
        !host ||
        !HOST_NAME.test(host.replace(/:/g, "")) ||
        typeof port !== "number" ||
        !Number.isInteger(port) ||
        port < 1 ||
        port > 65535 ||
        !services.includes(String(row["service"])) ||
        !outcomes.includes(String(row["outcome"]))
      ) {
        continue;
      }

      hosts.push({
        service: row["service"] as NetworkCheckService,
        host: host,
        port: port,
        isTls: row["isTls"] === true,
        usesProxy: row["usesProxy"] === true,
        outcome: row["outcome"] as NetworkCheckOutcome,
        via: readText(row["via"], 300),
        latencyMs:
          typeof row["latencyMs"] === "number" &&
          Number.isFinite(row["latencyMs"]) &&
          row["latencyMs"] >= 0
            ? Math.round(row["latencyMs"])
            : null,
        addresses: (Array.isArray(row["addresses"]) ? row["addresses"] : [])
          .map((address: unknown): string | null => {
            return readText(address, 64);
          })
          .filter((address: string | null): address is string => {
            return Boolean(address);
          })
          .slice(0, 10),
        issuer: readText(row["issuer"], 300),
        error: readText(row["error"], 300),
      });
    }

    return {
      checkedAt: checkedAt,
      resolvers: (Array.isArray(value["resolvers"]) ? value["resolvers"] : [])
        .map((resolver: unknown): string | null => {
          return readText(resolver, 64);
        })
        .filter((resolver: string | null): resolver is string => {
          return Boolean(resolver);
        })
        .slice(0, 10),
      hosts: hosts.slice(0, NETWORK_CHECK_MAX_HOSTS),
    };
  }
}
