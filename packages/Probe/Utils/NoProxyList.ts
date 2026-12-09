import OutboundProxy from "Common/Server/Utils/OutboundProxy";
import net from "net";

/*
 * HOW A PROBE READS NO_PROXY (#12965)
 *
 * A monitor's requests over HTTP go through the probe's proxy
 * (HTTPS_PROXY_URL, HTTP_PROXY_URL) apart from the hosts NO_PROXY names.
 * Website, API, External Status Page, Custom Code, SSL Certificate and Domain
 * monitors ask ProxyConfig; a Synthetic monitor's browser goes out through
 * its egress proxy (SyntheticEgressProxy). Both ask findEntry, so an entry
 * means the same to every monitor of a probe. Before, ProxyConfig read host
 * names alone and the egress proxy read entries as the server does, so
 * NO_PROXY=10.0.0.0/8 - the chart's own example - sent a Website monitor of
 * https://10.1.2.3 to the proxy, which usually cannot reach it, while a
 * Synthetic monitor of the same address went directly.
 *
 * An entry names a host when either reading names it:
 *
 *   - the probe's own, as it always read NO_PROXY: "*", a host name or an
 *     address, ".example.com" or "*.example.com" for that domain and every
 *     name under it, each with an optional ":port", or a URL
 *     ("https://api.internal:8443") for its host and port;
 *   - the server's (OutboundProxy.isNamedByNoProxy, which is axios's): it
 *     adds address ranges ("10.0.0.0/8", "fd00::/8"), IPv6 addresses in or
 *     out of brackets, IPv4 addresses written as IPv6, names with a trailing
 *     dot, and "localhost" for every loopback address.
 *
 * The decision is made before any name is looked up, so a range names the
 * URLs that hold an address in it, not a host name that resolves into it.
 * describe() says so at startup, and warns of each entry that can name no
 * host at all.
 *
 * Pure: it reads no environment. ProxyConfig passes the probe's NO_PROXY,
 * the egress proxy the list it was handed.
 */

// The port a request goes to when its URL names none.
const DEFAULT_PORTS: Record<string, string> = {
  "http:": "80",
  "ws:": "80",
  "https:": "443",
  "wss:": "443",
};

const SEPARATORS: RegExp = /[\s,]+/;
const PORT_NUMBER: RegExp = /^\d{1,5}$/;
const MAX_PORT: number = 65535;
// A host name or an IPv4 address: labels of letters, digits, "-" and "_".
const HOST_NAME: RegExp = /^[a-z0-9_-]+(?:\.[a-z0-9_-]+)*\.?$/;

const NOT_A_URL: string =
  'it holds "://" but is not a URL. Write the host alone, such as api.internal or api.internal:8443.';
const NOT_A_RANGE: string =
  'it is neither a host name nor an address range: a host name has no "/", and a range is an address and a prefix length, such as 10.0.0.0/8 or fd00::/8.';
const NOT_A_HOST: string =
  "it is not a host name, an address or an address range.";
const WILDCARD_INSIDE: string =
  'a "*" stands for every name only at the start of an entry, as in *.example.com. Write addresses as a range, such as 10.0.0.0/8.';

// What a request is sent to, as NO_PROXY is compared with it.
export interface NoProxyTarget {
  // Lower case, an IPv6 address without its brackets.
  hostname: string;
  // The URL's port, else its scheme's; undefined for a scheme with none.
  port: string | undefined;
}

// What the probe says of one entry when it starts.
export interface NoProxyNotice {
  entry: string;
  // "warn": the entry names no host, so it is ignored. "info": how it reads.
  level: "warn" | "info";
  message: string;
}

export default class NoProxyList {
  // A NO_PROXY value's entries, separated by commas or white space.
  public static parse(value: string | null | undefined): Array<string> {
    return (value || "").split(SEPARATORS).filter((entry: string): boolean => {
      return entry.length > 0;
    });
  }

  /*
   * The entry that names the URL's host, so that a request to it goes
   * directly; null when none does, and it goes through the proxy.
   */
  public static findEntry(
    url: URL,
    entries: ReadonlyArray<string>,
  ): string | null {
    const target: NoProxyTarget = NoProxyList.getTarget(url);

    for (const entry of entries) {
      const trimmed: string = entry.trim();

      if (!trimmed) {
        continue;
      }

      if (
        NoProxyList.namesTarget(trimmed, target) ||
        OutboundProxy.isNamedByNoProxy(url, trimmed)
      ) {
        return entry;
      }
    }

    return null;
  }

  /*
   * findEntry for a target no URL parser reads, such as a host with a port
   * that is not a number: the probe's own reading alone.
   */
  public static findEntryForTarget(
    target: NoProxyTarget,
    entries: ReadonlyArray<string>,
  ): string | null {
    for (const entry of entries) {
      if (NoProxyList.namesTarget(entry, target)) {
        return entry;
      }
    }

    return null;
  }

  public static getTarget(url: URL): NoProxyTarget {
    return {
      hostname: NoProxyList.normalizeHost(url.hostname),
      port: url.port || DEFAULT_PORTS[url.protocol.toLowerCase()],
    };
  }

  public static normalizeHost(host: string): string {
    return host.trim().toLowerCase().replace(/^\[/, "").replace(/\]$/, "");
  }

  /*
   * What the probe logs of its NO_PROXY when it starts: a warning for each
   * entry that can name no host, and is therefore ignored, and a note for
   * each range, which names addresses and not the host names that resolve
   * into it.
   */
  public static describe(entries: ReadonlyArray<string>): Array<NoProxyNotice> {
    const notices: Array<NoProxyNotice> = [];

    for (const rawEntry of entries) {
      const entry: string = rawEntry.trim();

      if (!entry) {
        continue;
      }

      const problem: string | null = NoProxyList.getProblem(entry);

      if (problem) {
        notices.push({
          entry,
          level: "warn",
          message: `Ignoring NO_PROXY entry "${entry}": ${problem}`,
        });
        continue;
      }

      if (entry.includes("/") && !entry.includes("://")) {
        notices.push({
          entry,
          level: "info",
          message: `NO_PROXY entry "${entry}" is an address range: it matches a monitor whose URL holds an address in it, not a host name that resolves into it. List such names too.`,
        });
      }
    }

    return notices;
  }

  // The probe's own reading of one entry, as ProxyConfig always read it.
  private static namesTarget(rawEntry: string, target: NoProxyTarget): boolean {
    const trimmedEntry: string = rawEntry.trim().toLowerCase();

    if (!trimmedEntry) {
      return false;
    }

    if (trimmedEntry === "*") {
      return true;
    }

    let pattern: string = trimmedEntry;

    if (pattern.includes("://")) {
      try {
        // A URL's hostname keeps an IPv6 address's brackets.
        const parsedPattern: URL = new URL(pattern);

        pattern = `${parsedPattern.hostname}${
          parsedPattern.port ? `:${parsedPattern.port}` : ""
        }`;
      } catch {
        // Ignore parsing errors and fall back to raw pattern handling.
      }
    }

    let matchSubdomains: boolean = false;

    if (pattern.startsWith("*.")) {
      matchSubdomains = true;
      pattern = pattern.substring(2);
    } else if (pattern.startsWith(".")) {
      matchSubdomains = true;
      pattern = pattern.substring(1);
    }

    const { host, port: patternPort } = NoProxyList.splitHostAndPort(pattern);
    const normalizedPatternHost: string = NoProxyList.normalizeHost(host);

    if (!normalizedPatternHost) {
      return false;
    }

    const normalizedPatternPort: string | undefined = patternPort
      ? patternPort.trim().toLowerCase()
      : undefined;

    if (
      normalizedPatternPort !== undefined &&
      normalizedPatternPort !== (target.port ?? "")
    ) {
      return false;
    }

    if (matchSubdomains) {
      return (
        target.hostname === normalizedPatternHost ||
        target.hostname.endsWith(`.${normalizedPatternHost}`)
      );
    }

    return target.hostname === normalizedPatternHost;
  }

  private static splitHostAndPort(value: string): {
    host: string;
    port?: string;
  } {
    const trimmedValue: string = value.trim();

    if (!trimmedValue) {
      return {
        host: "",
      };
    }

    if (trimmedValue.startsWith("[") && trimmedValue.includes("]")) {
      const closingIndex: number = trimmedValue.indexOf("]");
      const hostPart: string = trimmedValue.substring(0, closingIndex + 1);
      const remainder: string = trimmedValue.substring(closingIndex + 1).trim();
      const portCandidate: string | undefined = remainder.startsWith(":")
        ? remainder.substring(1).trim() || undefined
        : undefined;

      const result: { host: string; port?: string } = {
        host: hostPart,
      };

      if (portCandidate) {
        result.port = portCandidate;
      }

      return result;
    }

    const firstColonIndex: number = trimmedValue.indexOf(":");
    const lastColonIndex: number = trimmedValue.lastIndexOf(":");

    if (firstColonIndex > -1 && firstColonIndex === lastColonIndex) {
      const hostPart: string = trimmedValue
        .substring(0, firstColonIndex)
        .trim();
      const portPart: string = trimmedValue
        .substring(firstColonIndex + 1)
        .trim();

      const result: { host: string; port?: string } = {
        host: hostPart,
      };

      if (portPart) {
        result.port = portPart;
      }

      return result;
    }

    return {
      host: trimmedValue,
    };
  }

  // Why an entry can name no host, or null when it can name one.
  private static getProblem(rawEntry: string): string | null {
    const entry: string = rawEntry.toLowerCase();

    if (entry === "*") {
      return null;
    }

    if (entry.includes("://")) {
      try {
        return new URL(entry).hostname ? null : NOT_A_URL;
      } catch {
        return NOT_A_URL;
      }
    }

    if (entry.includes("/")) {
      return NoProxyList.isAddressRange(entry) ? null : NOT_A_RANGE;
    }

    let pattern: string = entry;

    if (pattern.startsWith("*.")) {
      pattern = pattern.substring(2);
    } else if (pattern.startsWith(".") || pattern.startsWith("*")) {
      pattern = pattern.substring(1);
    }

    const { host, port } = NoProxyList.splitHostAndPort(pattern);

    if (
      port !== undefined &&
      (!PORT_NUMBER.test(port) || Number(port) < 1 || Number(port) > MAX_PORT)
    ) {
      return `"${port}" is not a port number from 1 to ${MAX_PORT}.`;
    }

    const hostname: string = NoProxyList.normalizeHost(host);

    if (!hostname) {
      return "it names no host.";
    }

    if (hostname.includes("*")) {
      return WILDCARD_INSIDE;
    }

    if (hostname.includes(":")) {
      return net.isIPv6(hostname) ? null : NOT_A_HOST;
    }

    return HOST_NAME.test(hostname) ? null : NOT_A_HOST;
  }

  /*
   * Whether an entry with a "/" is a range the server's reading takes. A
   * range holds the address it is written with, so one that does not name
   * even that address names none.
   */
  private static isAddressRange(entry: string): boolean {
    let base: string = entry.slice(0, entry.lastIndexOf("/"));

    if (base.startsWith("[") && base.endsWith("]")) {
      base = base.slice(1, -1);
    }

    if (!base) {
      return false;
    }

    let url: URL;

    try {
      url = new URL(`http://${base.includes(":") ? `[${base}]` : base}/`);
    } catch {
      return false;
    }

    return OutboundProxy.isNamedByNoProxy(url, entry);
  }
}
