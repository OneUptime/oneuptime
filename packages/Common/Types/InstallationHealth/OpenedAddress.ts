import HostAddressUtil from "../../Utils/HostAddressUtil";
import { ServerInstallKind } from "../ServerSetup/ServerSetupChecklist";

/*
 * WHERE ONEUPTIME WAS OPENED, AGAINST HOST AND HTTP_PROTOCOL (#12777).
 *
 * Every link OneUptime builds - in an email, an SMS, a page's own requests
 * to the API - starts with HTTP_PROTOCOL://HOST. An admin who opens the
 * Admin Dashboard at https://oneuptime.example.com while HOST is localhost
 * and HTTP_PROTOCOL is http gets emails whose links point at
 * http://localhost, and nothing said so.
 *
 * The comparison is made where the address is known for sure: the browser
 * that opened the page (window.location.origin). The Admin Dashboard makes
 * it itself, so it is said even when the page's own requests to
 * HTTP_PROTOCOL://HOST fail because of the mismatch, and sends the address
 * to GET /api/admin/health/doctor (`openedAt`), whose answer then says the
 * fix for how this server was installed. The request's own Host and
 * protocol are not compared: the Admin Dashboard sends every request to
 * HTTP_PROTOCOL://HOST, so they could only agree - or, behind a proxy that
 * does not send X-Forwarded-Proto, disagree when nothing is wrong. The
 * cluster-key POST of `npm run doctor` and diagnose.sh, and a status page's
 * custom domain, never carry the address: they are never compared.
 *
 * Opened on this computer (localhost, 127.0.0.1, [::1]) while HOST is
 * another name is not a mismatch: that is the server itself, or a tunnel
 * to it, and the links still point where everyone else opens OneUptime.
 *
 * Pure, with no Node or browser APIs.
 */

export type OpenedAddressProtocol = "http" | "https";

// An address as a browser opens it: a protocol, a host and a port.
export interface OpenedAddress {
  protocol: OpenedAddressProtocol;
  // Lower case, without a trailing dot; an IPv6 address in its brackets.
  hostname: string;
  // The port written, or null for the protocol's own (80, 443).
  port: number | null;
}

// Where OneUptime was opened, and what HOST and HTTP_PROTOCOL make of it.
export interface InstallationHealthAddressMismatch {
  // Where it was opened: "https://oneuptime.example.com".
  openedAt: string;
  // HOST, as set: "localhost".
  host: string;
  // HTTP_PROTOCOL, as OneUptime reads it.
  httpProtocol: OpenedAddressProtocol;
  // Where OneUptime's links point: "http://localhost".
  linksAt: string;
  // What HOST and HTTP_PROTOCOL would be, to match where it was opened.
  openedHost: string;
  openedProtocol: OpenedAddressProtocol;
  // How the server was installed, for its fix: unknown when left out.
  installKind?: ServerInstallKind | undefined;
}

// The longest address read: a host name's 253 characters, a protocol and a port.
const MAX_ADDRESS_LENGTH: number = 300;

const ORIGIN: RegExp = /^(https?):\/\/([^/?#\s@\\]+)\/?$/i;

const HOSTNAME: RegExp =
  /^[a-z0-9_](?:[a-z0-9_-]{0,61}[a-z0-9_])?(?:\.[a-z0-9_](?:[a-z0-9_-]{0,61}[a-z0-9_])?)*$/;

const PORT: RegExp = /^\d{1,5}$/;

const IPV4_LOOPBACK: RegExp = /^127(?:\.\d{1,3}){3}$/;

const DEFAULT_PORTS: Record<OpenedAddressProtocol, number> = {
  http: 80,
  https: 443,
};

export default class OpenedAddressUtil {
  // HTTP_PROTOCOL as OneUptime reads it: https only when it says https.
  public static readHttpProtocol(
    value: string | null | undefined,
  ): OpenedAddressProtocol {
    return (value || "").trim() === "https" ? "https" : "http";
  }

  /*
   * A host with an optional port, as HOST holds it and as an address's
   * authority writes it: "oneuptime.example.com", "localhost:8080",
   * "[2001:db8::1]:8080". Null for anything else.
   */
  public static readAuthority(
    value: string | null | undefined,
  ): { hostname: string; port: number | null } | null {
    const authority: string = (value || "").trim().toLowerCase();

    if (!authority || authority.length > MAX_ADDRESS_LENGTH) {
      return null;
    }

    let hostname: string = authority;
    let portText: string = "";

    if (authority.startsWith("[")) {
      const closingBracket: number = authority.indexOf("]");

      if (closingBracket === -1) {
        return null;
      }

      hostname = authority.substring(0, closingBracket + 1);

      const rest: string = authority.substring(closingBracket + 1);

      if (rest) {
        if (!rest.startsWith(":")) {
          return null;
        }

        portText = rest.substring(1);
      }

      if (!HostAddressUtil.isIPv6(hostname)) {
        return null;
      }
    } else if (
      authority.indexOf(":") !== authority.lastIndexOf(":") &&
      HostAddressUtil.isIPv6(authority)
    ) {
      // An IPv6 address without brackets has no port: its colons are its own.
      hostname = `[${authority}]`;
    } else {
      const colon: number = authority.indexOf(":");

      if (colon !== -1) {
        hostname = authority.substring(0, colon);
        portText = authority.substring(colon + 1);
      }

      hostname = hostname.endsWith(".") ? hostname.slice(0, -1) : hostname;

      if (!HOSTNAME.test(hostname)) {
        return null;
      }
    }

    if (!portText) {
      return { hostname: hostname, port: null };
    }

    if (!PORT.test(portText)) {
      return null;
    }

    const port: number = Number(portText);

    if (port < 1 || port > 65535) {
      return null;
    }

    return { hostname: hostname, port: port };
  }

  /*
   * An address a browser opened, as window.location.origin writes it:
   * "https://oneuptime.example.com", "http://localhost:8080". Null for
   * anything that is not an http or https origin - a path, a user name, the
   * "null" of a sandboxed page.
   */
  public static readOrigin(value: unknown): OpenedAddress | null {
    if (typeof value !== "string" || value.length > MAX_ADDRESS_LENGTH) {
      return null;
    }

    const match: RegExpMatchArray | null = value.trim().match(ORIGIN);

    if (!match) {
      return null;
    }

    const protocol: OpenedAddressProtocol =
      (match[1] as string).toLowerCase() === "https" ? "https" : "http";
    const authority: { hostname: string; port: number | null } | null =
      OpenedAddressUtil.readAuthority(match[2]);

    if (!authority) {
      return null;
    }

    return {
      protocol: protocol,
      hostname: authority.hostname,
      port: authority.port === DEFAULT_PORTS[protocol] ? null : authority.port,
    };
  }

  // The host and the port people would set HOST to: "localhost:8080".
  public static toHost(address: OpenedAddress): string {
    return address.port === null
      ? address.hostname
      : `${address.hostname}:${address.port}`;
  }

  // The address as a browser writes it: "https://oneuptime.example.com".
  public static toOrigin(address: OpenedAddress): string {
    return `${address.protocol}://${OpenedAddressUtil.toHost(address)}`;
  }

  // This computer: localhost, 127.0.0.0/8, [::1].
  public static isLoopback(hostname: string): boolean {
    return (
      hostname === "localhost" ||
      hostname.endsWith(".localhost") ||
      IPV4_LOOPBACK.test(hostname) ||
      hostname === "[::1]"
    );
  }

  /*
   * Where OneUptime was opened, when HOST and HTTP_PROTOCOL make its links
   * point somewhere else; null when they agree, and when either side cannot
   * be read - an unreadable HOST is another check's to say, and a check that
   * cannot compare says nothing rather than a guess.
   */
  public static getMismatch(data: {
    openedAt: unknown;
    host: string | null | undefined;
    httpProtocol: string | null | undefined;
    installKind?: ServerInstallKind | undefined;
  }): InstallationHealthAddressMismatch | null {
    const opened: OpenedAddress | null = OpenedAddressUtil.readOrigin(
      data.openedAt,
    );
    const host: string = (data.host || "").trim();
    const httpProtocol: OpenedAddressProtocol =
      OpenedAddressUtil.readHttpProtocol(data.httpProtocol);
    const configured: { hostname: string; port: number | null } | null =
      OpenedAddressUtil.readAuthority(host);

    if (!opened || !configured) {
      return null;
    }

    if (
      OpenedAddressUtil.isLoopback(opened.hostname) &&
      !OpenedAddressUtil.isLoopback(configured.hostname)
    ) {
      return null;
    }

    const openedPort: number = opened.port ?? DEFAULT_PORTS[opened.protocol];
    const configuredPort: number =
      configured.port ?? DEFAULT_PORTS[httpProtocol];

    if (
      opened.protocol === httpProtocol &&
      opened.hostname === configured.hostname &&
      openedPort === configuredPort
    ) {
      return null;
    }

    const mismatch: InstallationHealthAddressMismatch = {
      openedAt: OpenedAddressUtil.toOrigin(opened),
      host: host,
      httpProtocol: httpProtocol,
      linksAt: `${httpProtocol}://${host}`,
      openedHost: OpenedAddressUtil.toHost(opened),
      openedProtocol: opened.protocol,
    };

    if (data.installKind) {
      mismatch.installKind = data.installKind;
    }

    return mismatch;
  }
}
