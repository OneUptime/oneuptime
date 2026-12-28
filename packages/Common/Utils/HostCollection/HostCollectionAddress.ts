import HostCollectionProtocol, {
  HostCollectionProtocolUtil,
} from "../../Types/HostCollection/HostCollectionProtocol";

/*
 * Normalizes and validates the network address and port a probe connects to
 * for agentless host monitoring (SSH, WinRM, SNMP, Redfish).
 *
 * Accepts bare hostnames ("web-01.internal"), IPv4 ("10.0.1.25"), bracketed
 * or bare IPv6 ("2001:db8::1", "[2001:db8::1]"), or convenience "host:port" /
 * "https://host[:port]" inputs (extracting host and port cleanly when valid).
 */

export const MAX_HOST_COLLECTION_ADDRESS_LENGTH: number = 253;
export const MIN_PORT: number = 1;
export const MAX_PORT: number = 65535;

export interface HostAddressResult {
  address: string;
  port: number;
  endpointKey: string;
  useTls: boolean;
}

export interface HostAddressParseOutcome {
  result?: HostAddressResult | undefined;
  error?: string | undefined;
}

const HOSTNAME_LABEL: RegExp = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i;
const IPV4_PART: RegExp = /^(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)$/;
const IPV6_CHARS: RegExp = /^[0-9a-fA-F:.]+$/;
const IPV6_HEXTET: RegExp = /^[0-9a-fA-F]{1,4}$/;

function isValidIPv4(value: string): boolean {
  const parts: Array<string> = value.split(".");

  if (parts.length !== 4) {
    return false;
  }

  return parts.every((part: string): boolean => {
    return IPV4_PART.test(part);
  });
}

function isValidIPv6(value: string): boolean {
  if (!value.includes(":") || !IPV6_CHARS.test(value)) {
    return false;
  }

  // Reject more than one "::" compression marker.
  const doubleColonParts: Array<string> = value.split("::");

  if (doubleColonParts.length > 2) {
    return false;
  }

  // Basic structural check on hextets (last segment may be dotted IPv4).
  const groups: Array<string> = value
    .split(":")
    .filter((g: string): boolean => {
      return g.length > 0;
    });

  if (groups.length === 0 || groups.length > 8) {
    return false;
  }

  for (let i: number = 0; i < groups.length; i++) {
    const group: string = groups[i]!;

    if (i === groups.length - 1 && group.includes(".")) {
      if (!isValidIPv4(group)) {
        return false;
      }
      continue;
    }

    if (group.length > 4 || !IPV6_HEXTET.test(group)) {
      return false;
    }
  }

  return true;
}

function isValidHostname(value: string): boolean {
  if (
    value.length === 0 ||
    value.length > MAX_HOST_COLLECTION_ADDRESS_LENGTH ||
    value.endsWith(".")
  ) {
    return false;
  }

  const labels: Array<string> = value.split(".");

  return labels.every((label: string): boolean => {
    return HOSTNAME_LABEL.test(label);
  });
}

export default class HostCollectionAddress {
  public static parse(data: {
    rawAddress: string | null | undefined;
    protocol: HostCollectionProtocol;
    port?: number | null | undefined;
    useTls?: boolean | null | undefined;
  }): HostAddressParseOutcome {
    const raw: string = (data.rawAddress || "").trim();

    if (!raw) {
      return { error: "Host address is required." };
    }

    // Reject whitespace or control characters.
    for (let i: number = 0; i < raw.length; i++) {
      const code: number = raw.charCodeAt(i);

      if (code <= 0x20 || code === 0x7f) {
        return {
          error: "Host address must not contain spaces or control characters.",
        };
      }
    }

    let working: string = raw;
    let inferredUseTls: boolean | undefined =
      typeof data.useTls === "boolean" ? data.useTls : undefined;

    // Strip optional http(s):// or ssh:// scheme if an operator pasted a URL.
    const schemeIndex: number = working.indexOf("://");

    if (schemeIndex !== -1) {
      const scheme: string = working.slice(0, schemeIndex).toLowerCase();

      if (
        scheme !== "https" &&
        scheme !== "http" &&
        scheme !== "ssh" &&
        scheme !== "snmp"
      ) {
        return {
          error: `Unsupported address scheme "${scheme}://". Enter a hostname or IP address.`,
        };
      }

      if (
        data.protocol === HostCollectionProtocol.Redfish &&
        scheme === "http"
      ) {
        return {
          error:
            "Redfish requires HTTPS. Enter a hostname, IP address, or https:// address.",
        };
      }

      if (inferredUseTls === undefined) {
        if (scheme === "https") {
          inferredUseTls = true;
        } else if (scheme === "http") {
          inferredUseTls = false;
        }
      }

      working = working.slice(schemeIndex + 3);
    }

    // Strip a lone trailing slash; reject embedded userinfo, paths, or queries.
    if (working.endsWith("/")) {
      working = working.slice(0, -1);
    }

    if (
      working.includes("@") ||
      working.includes("/") ||
      working.includes("?") ||
      working.includes("#")
    ) {
      return {
        error:
          "Enter only a hostname or IP address (no credentials, path, or query string).",
      };
    }

    let host: string = working;
    let extractedPort: number | undefined = undefined;

    if (working.startsWith("[")) {
      const closeIdx: number = working.indexOf("]");

      if (closeIdx === -1) {
        return { error: "Invalid IPv6 address: missing closing bracket ']'." };
      }

      host = working.slice(1, closeIdx);
      const rest: string = working.slice(closeIdx + 1);

      if (rest.length > 0) {
        if (!rest.startsWith(":")) {
          return { error: "Invalid address after IPv6 bracket." };
        }

        const parsedPort: number = Number(rest.slice(1));

        if (
          !Number.isInteger(parsedPort) ||
          parsedPort < MIN_PORT ||
          parsedPort > MAX_PORT
        ) {
          return {
            error: `Port must be a whole number between ${MIN_PORT} and ${MAX_PORT}.`,
          };
        }

        extractedPort = parsedPort;
      }
    } else {
      const firstColon: number = working.indexOf(":");
      const lastColon: number = working.lastIndexOf(":");

      // Exactly one colon means host:port (not bare IPv6).
      if (firstColon !== -1 && firstColon === lastColon) {
        host = working.slice(0, firstColon);
        const portStr: string = working.slice(firstColon + 1);
        const parsedPort: number = Number(portStr);

        if (
          !portStr ||
          !Number.isInteger(parsedPort) ||
          parsedPort < MIN_PORT ||
          parsedPort > MAX_PORT
        ) {
          return {
            error: `Port must be a whole number between ${MIN_PORT} and ${MAX_PORT}.`,
          };
        }

        extractedPort = parsedPort;
      }
    }

    const normalizedHost: string = host.toLowerCase();

    if (
      !isValidIPv4(normalizedHost) &&
      !isValidIPv6(normalizedHost) &&
      !isValidHostname(normalizedHost)
    ) {
      return {
        error: "Enter a valid hostname, IPv4 address, or IPv6 address.",
      };
    }

    const resolvedUseTls: boolean =
      data.protocol === HostCollectionProtocol.Redfish
        ? true
        : data.protocol === HostCollectionProtocol.WinRM
          ? inferredUseTls !== undefined
            ? inferredUseTls
            : true
          : false;

    const explicitPort: number | undefined =
      data.port !== null && data.port !== undefined ? data.port : extractedPort;

    let resolvedPort: number;

    if (explicitPort !== undefined) {
      if (
        typeof explicitPort !== "number" ||
        !Number.isInteger(explicitPort) ||
        explicitPort < MIN_PORT ||
        explicitPort > MAX_PORT
      ) {
        return {
          error: `Port must be a whole number between ${MIN_PORT} and ${MAX_PORT}.`,
        };
      }

      resolvedPort = explicitPort;
    } else {
      resolvedPort = HostCollectionProtocolUtil.getDefaultPort({
        protocol: data.protocol,
        useTls: resolvedUseTls,
      });
    }

    const endpointKey: string = HostCollectionAddress.getEndpointKey(
      normalizedHost,
      resolvedPort,
    );

    return {
      result: {
        address: normalizedHost,
        port: resolvedPort,
        endpointKey,
        useTls: resolvedUseTls,
      },
    };
  }

  public static getEndpointKey(address: string, port: number): string {
    const clean: string = address.trim().toLowerCase();

    if (clean.includes(":") && !clean.startsWith("[")) {
      return `[${clean}]:${port}`;
    }

    return `${clean}:${port}`;
  }
}
