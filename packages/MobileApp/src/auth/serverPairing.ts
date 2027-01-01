import { parseQueryString } from "../sso/callbackUrl";

/*
 * QR & Server Pairing URI (`oneuptime://connect?server=<url>`).
 *
 * Self-hosted responders can scan a QR code or tap a pairing link to set
 * their OneUptime server URL without typing a long internal hostname on a
 * phone keyboard. The URI carries only the server address (never a secret);
 * authentication still happens through sign-in, passkey, OAuth, or SSO.
 *
 * Parsed by hand using parseQueryString rather than `new URL(...)` so
 * React Native's cut-down URL implementation and Node under Jest execute the
 * exact same code.
 */

export const SERVER_PAIRING_SCHEME: string = "oneuptime";
export const SERVER_PAIRING_HOST: string = "connect";
export const SERVER_PAIRING_PREFIX: string = `${SERVER_PAIRING_SCHEME}://${SERVER_PAIRING_HOST}`;

/*
 * No user part, and no backslash, which a client may read as a slash: an address that begins with
 * one server's name must not lead to another.
 */
const HTTP_URL_PATTERN: RegExp = /^https?:\/\/[^/\\\s?#@]+(?:\/[^\s?#]*)?$/i;
const BARE_HTTP_PATTERN: RegExp = /^https?:\/\/$/i;

export interface ServerPairingResult {
  serverUrl: string;
}

/**
 * Normalizes a server URL by trimming whitespace and stripping trailing slashes.
 * Returns null if the address is not a valid http(s) URL with a host.
 */
export function normalizePairingServerUrl(
  rawUrl: string | null | undefined,
): string | null {
  if (!rawUrl) {
    return null;
  }

  const trimmed: string = rawUrl.trim();

  if (!trimmed || !HTTP_URL_PATTERN.test(trimmed)) {
    return null;
  }

  // Strip any query/fragment and trailing slashes.
  const withoutFragment: string = trimmed.split("#")[0]!;
  const withoutQuery: string = withoutFragment.split("?")[0]!;
  const normalized: string = withoutQuery.replace(/\/+$/, "");

  // Reject bare "https://" or "http://" with no hostname.
  if (BARE_HTTP_PATTERN.test(normalized)) {
    return null;
  }

  return normalized;
}

/**
 * True when `url` is a `oneuptime://connect` server pairing URI.
 */
export function isServerPairingUrl(url: string | null | undefined): boolean {
  if (!url) {
    return false;
  }

  const trimmed: string = url.trim();
  const withoutQuery: string = trimmed.split("?")[0]!.split("#")[0]!;
  const lower: string = withoutQuery.toLowerCase();

  return (
    lower === SERVER_PAIRING_PREFIX || lower === `${SERVER_PAIRING_PREFIX}/`
  );
}

/**
 * Parses `oneuptime://connect?server=<url>` (also accepts `serverUrl=` or `url=`
 * aliases) and returns the normalized server URL, or null when invalid.
 */
export function parseServerPairingUrl(
  url: string | null | undefined,
): ServerPairingResult | null {
  if (!isServerPairingUrl(url)) {
    return null;
  }

  const withoutFragment: string = url!.trim().split("#")[0]!;
  const queryIndex: number = withoutFragment.indexOf("?");

  if (queryIndex === -1) {
    return null;
  }

  const params: Record<string, string> = parseQueryString(
    withoutFragment.slice(queryIndex + 1),
  );
  const candidate: string | undefined =
    params["server"] || params["serverUrl"] || params["url"];
  const normalized: string | null = normalizePairingServerUrl(candidate);

  if (!normalized) {
    return null;
  }

  return { serverUrl: normalized };
}

/**
 * Builds a `oneuptime://connect?server=<encoded>` pairing URI for a server URL.
 * Returns null if `serverUrl` is not a valid http(s) address.
 */
export function buildServerPairingUrl(serverUrl: string): string | null {
  const normalized: string | null = normalizePairingServerUrl(serverUrl);

  if (!normalized) {
    return null;
  }

  return `${SERVER_PAIRING_PREFIX}?server=${encodeURIComponent(normalized)}`;
}
