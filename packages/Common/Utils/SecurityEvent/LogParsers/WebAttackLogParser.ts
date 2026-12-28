import { JSONObject } from "../../../Types/JSON";
import NormalizedSecurityEvent from "../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../Types/SecurityEvent/OcsfSeverity";
import SecurityLogFormat from "../../../Types/SecurityEvent/SecurityLogFormat";
import SecurityEventRequestOutcome, {
  SECURITY_REQUEST_ATTRIBUTES,
} from "../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import {
  ClientAddressReading,
  ClientAddressTrust,
  NO_CLIENT_ADDRESS,
  TrustedProxies,
  isTrustedProxy,
  markClientAddressTrust,
  readAddressText,
  readClientAddressEvidence,
  resolveClientAddress,
} from "../ClientAddressTrust";
import { readString, readValue } from "../NormalizerHelpers";
import { requestOutcomeFromStatusCode } from "../RequestOutcome";
import {
  SENSITIVE_FILE_PROBE_WORDS,
  SensitiveFileAnswer,
  SensitiveFileRequest,
  readBodySize,
  readContentType,
  readSensitiveFileRequest,
} from "../SensitiveFileProbe";
import {
  MAX_SCRUBBED_ADDRESS_LENGTH,
  ScrubbedAddress,
  ScrubbedAddressPlace,
  markClientAddressScrubbed,
  readScrubbedAddress,
} from "../ScrubbedAddress";
import {
  ACCESS_LOG_VARIABLES,
  AccessLogFormat,
  readAccessLogFields,
} from "./AccessLogFormat";
import {
  HAPROXY_BACKEND_ATTRIBUTE,
  HAPROXY_FRONTEND_ATTRIBUTE,
  HAPROXY_SERVER_ATTRIBUTE,
  HaproxyLogLine,
  HaproxyRoute,
  readHaproxyLogClient,
  readHaproxyLogLine,
} from "./HaproxyLogFormat";
import {
  MAX_JSON_LINE_LENGTH,
  MAX_TEXT_LINE_LENGTH,
  SecurityLogLine,
  buildLogSecurityEvent,
  cutText,
  readAttribute,
  readIpAddressOnly,
  readRemoteIpAddressOnly,
  readWord,
} from "./SecurityLogLine";

/*
 * Attacks in a web server's access log - the requests the rule library's
 * web rules look for:
 *
 *   203.0.113.7 - - [19/Oct/2026:10:00:00 +0000] "GET /item?id=1%27%20or%201%3D1 HTTP/1.1" 200 512 "-" "sqlmap/1.7"
 *
 * A web server logs every request, so only a line that carries an attack
 * string becomes a security event: SQL injection, path traversal, or a
 * Log4Shell JNDI lookup (which an attacker also puts in headers, so it is
 * looked for in any log line, access log or not - as a lookup, "${jndi:"
 * and where to look, never the bare string a rule or a query names) - or
 * a request for a well-known sensitive file or admin page, such as /.env
 * or /wp-admin, that the site refused or does not have (#10745,
 * Utils/SecurityEvent/SensitiveFileProbe): a scanner's first move - or a
 * file that holds secrets the site answered, read for what it sent: the
 * file itself, a leak and Critical, or its own page (#10912).
 *
 * Common and combined log format lines, JSON access logs (nginx, Caddy,
 * Envoy and the like) and HAProxy's own HTTP log lines (#11387) are read
 * for the client address, the method, the request target and the status;
 * an application's own log line written
 * inside a request is read for the same from its OpenTelemetry attributes.
 * Behind a trusted proxy, the client is the one it forwarded: from a JSON
 * line's X-Forwarded-For field, or - when the project says its access logs
 * end with one - from the X-Forwarded-For a combined line ends with
 * (readTrailingForwardedFor, #10548).
 * The request target is the event's target resource, which the rules match
 * on. A line with no request in it - an application's "Page not found -
 * /x?id=1' or 1=1" error, JSON and stack trace and all - keeps the word that
 * carries the attack there instead (readAttackPayload), so the rules still
 * see it and a person reads the request, not the stack.
 *
 * The message is a one-line summary of the attack and the request, and the
 * severity follows how far the request got (severityForWebAttack): a probe
 * the app turned away is Low, one that broke something is High. The status
 * a line records says that much; the request's trace says the rest
 * (Server/Utils/SecurityEvent/RequestTrace/SecurityRequestTrace.ts).
 */

export const WEB_HTTP_ACTIVITY_CLASS_UID: number = 4002;

// The attack a request carried (WebAttackKind), on every event this parser makes.
export const WEB_ATTACK_KIND_ATTRIBUTE: string = "web.attack.kind";

/*
 * The word that carries the attack, when the event's target does not hold
 * it - a JNDI lookup in a header of an access log line - so the message can
 * still say it after the request is followed.
 */
export const WEB_ATTACK_PAYLOAD_ATTRIBUTE: string = "web.attack.payload";

export enum WebAttackKind {
  SqlInjection = "sql-injection",
  PathTraversal = "path-traversal",
  Log4Shell = "log4shell",
  /*
   * A request for a well-known sensitive file or admin page the site
   * refused or does not have (#10745): read from its path and its status
   * (SensitiveFileProbe), never from a marker anywhere in the line.
   */
  SensitiveFile = "sensitive-file",
}

/*
 * The sensitive path a SensitiveFile request asked for, as it is counted
 * ("/.env", "/wp-admin"): what the Rule Library's rule counts distinct
 * values of per address.
 */
export const WEB_SENSITIVE_FILE_PATH_ATTRIBUTE: string =
  "web.sensitive_file.path";

/*
 * What the site answered a SensitiveFile request with (#10912,
 * SensitiveFileAnswer): "refused", "file" - the file itself, which the
 * Rule Library's "Sensitive file served" rule opens a case on - "own-page"
 * or "empty". A log line's or a span's "unconfirmed" is decided before the
 * event is stored, or the event is not stored (SensitiveFileAnswers); only
 * a Cloudflare firewall event, stored whatever it holds, keeps one.
 */
export const WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE: string =
  "web.sensitive_file.answer";

// A sensitive file the site served, said plainly: what its event's message opens with.
export const SENSITIVE_FILE_SERVED_LABEL: string = "Sensitive file served";

/*
 * Matched lowercased, as written in requests: raw, and URL-encoded the way
 * a browser or a scanner sends them. The rule library's web rules carry
 * the same strings.
 */
export const WEB_ATTACK_MARKERS: ReadonlyArray<{
  kind: WebAttackKind;
  markers: ReadonlyArray<string>;
}> = [
  {
    kind: WebAttackKind.Log4Shell,
    markers: ["${jndi:", "%24%7bjndi"],
  },
  {
    kind: WebAttackKind.SqlInjection,
    markers: [
      "' or '1'='1",
      "' or 1=1",
      "%27%20or%201%3d1",
      "%27+or+1%3d1",
      "union select",
      "union all select",
      "union%20select",
      "union+select",
      "sleep(",
      "benchmark(",
      "information_schema",
    ],
  },
  {
    kind: WebAttackKind.PathTraversal,
    markers: ["../../", "..%2f", "%2e%2e%2f", "/etc/passwd"],
  },
];

// Where a marker is in a lowercased text: its first character and the one past it.
interface MarkerMatch {
  start: number;
  end: number;
}

function isHexDigit(character: string | undefined): boolean {
  return (
    character !== undefined &&
    character.length === 1 &&
    "0123456789abcdef".indexOf(character) !== -1
  );
}

/*
 * Whether a JNDI lookup's name starts at `index` of a lowercased text:
 * where to look - a protocol ("ldap://", "dns://"), a nested lookup that
 * spells one ("${lower:l}dap://"), an escape ("ldap://") - raw or
 * percent-encoded. A "%" that encodes nothing is SQL's wildcard
 * ("LIKE '%${jndi:%'"), somebody searching for the string.
 */
function isLookupNameStart(lower: string, index: number): boolean {
  let character: string = lower[index] || "";

  // A percent-encoded character, read as the character it encodes.
  if (character === "%") {
    if (!isHexDigit(lower[index + 1]) || !isHexDigit(lower[index + 2])) {
      return false;
    }

    character = String.fromCharCode(
      parseInt(lower.slice(index + 1, index + 3), 16),
    ).toLowerCase();
  }

  const code: number = character.charCodeAt(0);

  return (
    (code >= 97 && code <= 122) ||
    (code >= 48 && code <= 57) ||
    character === "$" ||
    character === "\\"
  );
}

/*
 * The first Log4Shell marker in a lowercased text that starts a lookup:
 * "${jndi:" followed by a name to look up, or "%24%7bjndi" followed by
 * its colon (":" or "%3a") and one. The bare marker followed by a quote,
 * a comma, a bracket, a space or nothing is somebody NAMING the string -
 * a detection rule, a WAF's configuration, a query that looks for it
 * (issue #6419) - and looks nothing up.
 */
function findLog4ShellLookup(
  lower: string,
  marker: string,
): MarkerMatch | null {
  let index: number = lower.indexOf(marker);

  while (index !== -1) {
    let end: number = index + marker.length;

    // An encoded marker stops before its colon.
    if (!marker.endsWith(":")) {
      if (lower[end] === ":") {
        end += 1;
      } else if (lower.startsWith("%3a", end)) {
        end += 3;
      } else {
        end = -1;
      }
    }

    if (end !== -1 && isLookupNameStart(lower, end)) {
      return { start: index, end };
    }

    index = lower.indexOf(marker, index + marker.length);
  }

  return null;
}

// The first marker of a group in a lowercased text that counts, or null.
function findWebAttackMarker(
  lower: string,
  group: { kind: WebAttackKind; markers: ReadonlyArray<string> },
): MarkerMatch | null {
  let first: MarkerMatch | null = null;

  for (const marker of group.markers) {
    let match: MarkerMatch | null = null;

    if (group.kind === WebAttackKind.Log4Shell) {
      match = findLog4ShellLookup(lower, marker);
    } else {
      const index: number = lower.indexOf(marker);
      match =
        index === -1 ? null : { start: index, end: index + marker.length };
    }

    if (match && (!first || match.start < first.start)) {
      first = match;
    }
  }

  return first;
}

// The attack a line carries, the first kind in the list's order.
export function readWebAttackKind(text: string): WebAttackKind | null {
  const lower: string = text.toLowerCase();

  for (const group of WEB_ATTACK_MARKERS) {
    if (findWebAttackMarker(lower, group)) {
      return group.kind;
    }
  }

  return null;
}

export interface AccessLogRequest {
  clientIp: string;
  /*
   * What a scrub rule left in the line's client field, when it hid the
   * client's address there (#10397): the line's client is hidden, never
   * read from elsewhere in it. Absent otherwise.
   */
  scrubbedClient?: ScrubbedAddress | undefined;
  /*
   * The forwarding headers a JSON access log recorded, as recorded: read
   * only to tell whether a proxy the project trusts forwarded the client's
   * address (ClientAddressTrust, #10416), never as the client.
   */
  forwardedFor?: string | undefined;
  forwarded?: string | undefined;
  /*
   * The client a web server worked out for itself, when the line logs it
   * beside the address that really connected (#11048): nginx's realip
   * module's $remote_addr, beside $realip_remote_addr. A claim, as an
   * instrumentation's client.address is: OneUptime decides by its own trust.
   */
  forwardedClient?: string | undefined;
  forwardedClientFrom?: string | undefined;
  /*
   * The X-Forwarded-For a combined log line ends with, as written
   * (readTrailingForwardedFor, #10548): read only when the project says its
   * access logs end with one, and only behind a proxy it trusts
   * (readAccessLogClient). Absent when the line ends with no such field.
   */
  trailingForwardedFor?: string | undefined;
  /*
   * For the request a line's own attributes describe: the client's address
   * as ClientAddressTrust decided it, with what the request only claimed.
   */
  clientReading?: ClientAddressReading | undefined;
  method: string;
  target: string;
  status: number;
  userAgent: string;
  /*
   * What the answer carried, when the line records it (#10912): its body's
   * size in bytes (null when not recorded) and its Content-Type ('' when
   * not recorded) - what tells a sensitive file the site served from its
   * own page for a path it does not have.
   */
  bodySize?: number | null | undefined;
  contentType?: string | undefined;
  /*
   * Which of the sites behind HAProxy the request was for, when the line
   * is HAProxy's own (#11387): the frontend that took it, the backend it
   * was sent to and the server that answered. Absent otherwise.
   */
  haproxy?: HaproxyRoute | undefined;
  /*
   * Whether the line's client is its client field alone, so no label in its
   * text is looked for (readLineClient): an HAProxy line's (#11387), read
   * whole or not, whose captured cookies and headers come before its
   * request, as the sender wrote them.
   */
  isClientFieldOnly?: boolean | undefined;
}

type ClientField = Pick<AccessLogRequest, "clientIp" | "scrubbedClient">;

/*
 * A client field's value: the address it holds, or what a scrub rule left
 * of one - the field's own, so the line's client is hidden. An address
 * with a port, in brackets or written as IPv6 (::ffff:203.0.113.7) is read
 * as the address alone, as an access log's first word always was.
 */
function readClientField(value: string): ClientField {
  const clientIp: string = readIpAddressOnly(value) || readAddressText(value);

  if (clientIp) {
    return { clientIp };
  }

  const scrubbedClient: ScrubbedAddress | null = readScrubbedAddress(value);

  return scrubbedClient ? { clientIp: "", scrubbedClient } : { clientIp: "" };
}

const HTTP_METHODS: ReadonlyArray<string> = [
  "GET",
  "POST",
  "PUT",
  "PATCH",
  "DELETE",
  "HEAD",
  "OPTIONS",
  "CONNECT",
  "TRACE",
];

function readStatus(value: string): number {
  if (value.length !== 3) {
    return 0;
  }

  const status: number = Number(value);

  return Number.isInteger(status) && status >= 100 && status <= 599
    ? status
    : 0;
}

/*
 * ---------------------------------------------------------------------------
 * The X-Forwarded-For a combined log line ends with (#10548)
 * ---------------------------------------------------------------------------
 *
 * Behind a load balancer, many web servers log the forwarded address after
 * the user agent, as nginx's own main format does:
 *
 *   log_format main '$remote_addr - $remote_user [$time_local] "$request" '
 *                   '$status $body_bytes_sent "$http_referer" '
 *                   '"$http_user_agent" "$http_x_forwarded_for"';
 *
 * The line's first field is then the load balancer, and the client is in
 * its last. A line never says what its fields are, so that field is read
 * only when it can be nothing else:
 *
 *   - the line is a combined log line with exactly one quoted field after
 *     its user agent, and nothing after it: a format with more fields, or
 *     unquoted ones after the user agent (ingress-nginx's, Traefik's), is
 *     read as it always was;
 *   - each field is read as the servers that quote it write it: a quote a
 *     backslash escapes (Apache's \", nginx's \x22) is inside its field, so
 *     nothing a request wrote ends a field early;
 *   - the field is "-" (no header) or a list of hops whose last - the hop
 *     the proxy in front appended - is an address with no port, or what a
 *     scrub rule left of one: a request time, a host name, an upstream's
 *     address and port, an id or a cookie is no X-Forwarded-For.
 *
 * Even so, a line's field is read as X-Forwarded-For only when the project
 * says its access logs end with one (TrustedProxies
 * .readsAccessLogForwardedFor): a server that does not escape quotes -
 * Express's morgan writes the user agent as sent - lets a request's user
 * agent, `x" "192.0.2.44`, add a field to a plain combined line, which
 * would then read as its proxy's X-Forwarded-For. With the format said, the
 * same request makes one field too many, and nothing is read. So is a
 * format that ends with another address, an X-Real-IP or a Host.
 *
 * Read so, it is a forwarded-for header like any other
 * (readAccessLogClient): only a proxy the project trusts in the line's
 * first field makes it worth reading, and only the rightmost hop no trusted
 * proxy wrote is verified. What the sender wrote left of it is a claim.
 */

// A combined log line's quoted fields after its status and size: the referrer, the user agent, one more.
export const COMBINED_FIELDS_WITH_FORWARDED_FOR: number = 3;

// The most quoted fields after the size a line is read for: past them it is no shape that is read.
const MAX_COMBINED_TRAILING_FIELDS: number = 16;

/*
 * A field quoted from the opening quote at `start`: its text, and where its
 * closing quote is. A backslash escapes the character after it, as Apache
 * writes \" and \\ inside a field; nginx writes neither bare (\x22, \x5C).
 */
function readQuotedField(
  text: string,
  start: number,
): { value: string; end: number } | null {
  if (start < 0 || text[start] !== '"') {
    return null;
  }

  for (let index: number = start + 1; index < text.length; index++) {
    const character: string = text[index]!;

    if (character === "\\") {
      index++;
      continue;
    }

    if (character === '"') {
      return { value: text.slice(start + 1, index), end: index };
    }
  }

  return null;
}

function isDigitsOnly(text: string): boolean {
  if (!text) {
    return false;
  }

  for (let index: number = 0; index < text.length; index++) {
    const code: number = text.charCodeAt(index);

    if (code < 48 || code > 57) {
      return false;
    }
  }

  return true;
}

/*
 * The quoted fields that end a common or combined log line, in order: what
 * follows its request line's closing quote, a space, the status, a space,
 * the size (or "-"), then each field after one space - and nothing but
 * spaces after the last. Null for any other shape: one with an unquoted
 * field after the user agent, with two spaces between fields, or whose
 * fields do not close.
 */
export function readCombinedLogTrailingFields(
  text: string,
): Array<string> | null {
  const request: { value: string; end: number } | null = readQuotedField(
    text,
    text.indexOf('"'),
  );

  if (!request) {
    return null;
  }

  // " 404 153": the status and the size, one space before each.
  let position: number = request.end + 1;

  if (text[position] !== " ") {
    return null;
  }

  const statusEnd: number = text.indexOf(" ", position + 1);

  if (statusEnd === -1) {
    return null;
  }

  const status: string = text.slice(position + 1, statusEnd);

  if (status.length !== 3 || !isDigitsOnly(status)) {
    return null;
  }

  let sizeEnd: number = text.indexOf(" ", statusEnd + 1);

  if (sizeEnd === -1) {
    sizeEnd = text.length;
  }

  const size: string = text.slice(statusEnd + 1, sizeEnd);

  if (size !== "-" && !isDigitsOnly(size)) {
    return null;
  }

  position = sizeEnd;

  // Where the line's text ends, spaces after it left out.
  const end: number = text.trimEnd().length;
  const fields: Array<string> = [];

  while (position < end) {
    if (
      text[position] !== " " ||
      fields.length >= MAX_COMBINED_TRAILING_FIELDS
    ) {
      return null;
    }

    const field: { value: string; end: number } | null = readQuotedField(
      text,
      position + 1,
    );

    if (!field) {
      return null;
    }

    fields.push(field.value);
    position = field.end + 1;
  }

  return fields;
}

/*
 * One hop of a forwarding header that is an address and nothing more: an
 * IPv4 or IPv6 address, bracketed or not, with no port. An upstream's
 * "10.0.0.7:8080" is no client a proxy forwarded.
 */
function isAddressWithoutPort(hop: string): boolean {
  if (hop.startsWith("[")) {
    return hop.endsWith("]") && Boolean(readAddressText(hop));
  }

  const colon: number = hop.indexOf(":");

  // One colon is an IPv4 address and its port; more is IPv6.
  if (colon !== -1 && hop.indexOf(":", colon + 1) === -1) {
    return false;
  }

  return Boolean(readAddressText(hop));
}

/*
 * A combined log line's last field read as an X-Forwarded-For: "" for "-",
 * the header for a list of hops whose last is an address with no port or
 * what a scrub rule left of one, null for anything else. The hops before
 * the last are the sender's and earlier proxies', kept as written: the
 * header is walked from the right (resolveClientAddress).
 */
export function readTrailingForwardedFor(field: string): string | null {
  const value: string = field.trim();

  if (value === "-") {
    return "";
  }

  if (!value) {
    return null;
  }

  const hops: Array<string> = value.split(",");
  const last: string = (hops[hops.length - 1] || "").trim();

  if (!last) {
    return null;
  }

  if (isAddressWithoutPort(last) || readScrubbedAddress(last)) {
    return value;
  }

  return null;
}

/*
 * Common or combined log format: an address first, the request line in the
 * first quotes, the status after them and the user agent in the last - or,
 * in a line that ends with an X-Forwarded-For (readTrailingForwardedFor), the
 * one before it. A line cut to be read (`isCut`) is read as it always was.
 */
export function readCommonLogFormat(
  text: string,
  options?: { isCut?: boolean | undefined } | undefined,
): AccessLogRequest | null {
  const openQuote: number = text.indexOf('"');

  if (openQuote === -1) {
    return null;
  }

  const closeQuote: number = text.indexOf('"', openQuote + 1);

  if (closeQuote === -1) {
    return null;
  }

  const requestLine: string = text.slice(openQuote + 1, closeQuote);
  const firstSpace: number = requestLine.indexOf(" ");

  if (firstSpace === -1) {
    return null;
  }

  const method: string = requestLine.slice(0, firstSpace);

  if (!HTTP_METHODS.includes(method)) {
    return null;
  }

  const lastSpace: number = requestLine.lastIndexOf(" ");
  const target: string =
    lastSpace > firstSpace
      ? requestLine.slice(firstSpace + 1, lastSpace)
      : requestLine.slice(firstSpace + 1);

  /*
   * The address is the first word, or - behind a syslog prefix - the word
   * right before the " - " that common log format puts after it. Either
   * may hold what a scrub rule left of the address instead.
   *
   * A line HAProxy wrote that is not read as its own (#11387) - a
   * log-format of one's own, or a captured cookie that spells fields of its
   * own - names its client before its date, before anything a client
   * sends: the cookie's " - " is never looked at for it.
   */
  const haproxyClient: string | null = readHaproxyLogClient(text);
  let client: ClientField = readClientField(haproxyClient ?? readWord(text, 0));

  if (haproxyClient === null && !client.clientIp && !client.scrubbedClient) {
    const identityIndex: number = text.indexOf(" - ");

    if (identityIndex !== -1 && identityIndex < openQuote) {
      const before: string = text.slice(0, identityIndex);
      client = readClientField(before.slice(before.lastIndexOf(" ") + 1));
    }
  }

  const statusWord: string = readWord(text, closeQuote + 2);
  const status: number = readStatus(statusWord);
  /*
   * The body's size follows the status (%b, $body_bytes_sent: "-" for
   * none) - what tells a sensitive file the site served from its own page
   * (#10912). Unread when no status precedes it.
   */
  const bodySize: number | null = status
    ? readBodySize(readWord(text, closeQuote + 2 + statusWord.length + 1))
    : null;

  // The user agent is the last quoted string of a combined format line.
  let userAgent: string = "";
  const lastQuote: number = text.lastIndexOf('"');

  if (lastQuote > closeQuote) {
    const agentStart: number = text.lastIndexOf('"', lastQuote - 1);

    if (agentStart > closeQuote) {
      userAgent = text.slice(agentStart + 1, lastQuote);
    }
  }

  /*
   * A combined line that ends with an X-Forwarded-For: its user agent is
   * the field before it, and the field is kept for readAccessLogClient to
   * decide whether it may be read. An HAProxy line ends with none: HAProxy
   * names the client in its own field once told who it is.
   */
  const trailingFields: Array<string> | null =
    options?.isCut || haproxyClient !== null
      ? null
      : readCombinedLogTrailingFields(text);
  const trailingForwardedFor: string | null =
    trailingFields &&
    trailingFields.length === COMBINED_FIELDS_WITH_FORWARDED_FOR
      ? readTrailingForwardedFor(trailingFields[2]!)
      : null;

  if (trailingFields && trailingForwardedFor !== null) {
    userAgent = trailingFields[1]!;
  }

  return {
    ...client,
    method,
    target,
    status,
    userAgent,
    bodySize,
    ...(trailingForwardedFor ? { trailingForwardedFor } : {}),
    ...(haproxyClient !== null ? { isClientFieldOnly: true } : {}),
  };
}

/*
 * ---------------------------------------------------------------------------
 * A line in the project's own log format (#11048)
 * ---------------------------------------------------------------------------
 *
 * When the project gave its nginx log_format, a line in it is read field by
 * field (LogParsers/AccessLogFormat): the address that connected from
 * $remote_addr - or from $realip_remote_addr, when the format logs it, the
 * realip module's $remote_addr being only a claim - and X-Forwarded-For from
 * $http_x_forwarded_for, wherever it is, read as a forwarding header always
 * is: only behind a proxy the project trusts, from the right. Nothing else
 * of the line is ever taken for either. The request, the status, the
 * answer's size and type and the user agent are read from their own fields.
 * A line not in the format is read as it always was (readCommonLogFormat).
 */
export function readAccessLogByFormat(
  text: string,
  format: AccessLogFormat,
): AccessLogRequest | null {
  const fields: Map<string, string> | null = readAccessLogFields(text, format);

  if (!fields) {
    return null;
  }

  // A field as written, "-" (nginx's empty value) as nothing.
  const value: (name: string) => string = (name: string): string => {
    const written: string | undefined = fields.get(name);

    return written === undefined || written === "-" ? "" : written;
  };

  const connection: string = value(format.connectionVariable);
  const client: ClientField = readClientField(connection);
  const workedOut: string =
    format.connectionVariable === ACCESS_LOG_VARIABLES.realConnection
      ? value(ACCESS_LOG_VARIABLES.connection)
      : "";

  let method: string = "";
  let target: string = "";
  const requestLine: string = value(ACCESS_LOG_VARIABLES.request);

  if (requestLine) {
    const firstSpace: number = requestLine.indexOf(" ");
    const lastSpace: number = requestLine.lastIndexOf(" ");
    const candidate: string =
      firstSpace === -1 ? "" : requestLine.slice(0, firstSpace);

    if (HTTP_METHODS.includes(candidate)) {
      method = candidate;
      target =
        lastSpace > firstSpace
          ? requestLine.slice(firstSpace + 1, lastSpace)
          : requestLine.slice(firstSpace + 1);
    }
  } else {
    const candidate: string = value(ACCESS_LOG_VARIABLES.method).toUpperCase();

    if (HTTP_METHODS.includes(candidate)) {
      method = candidate;
    }

    target = value(ACCESS_LOG_VARIABLES.target);
  }

  /*
   * A connection's address a scrub rule hid cannot be told to be a proxy
   * (#10548): its line is the hidden client's, whatever it forwarded.
   */
  const isConnectionRead: boolean = Boolean(client.clientIp);
  const forwardedFor: string = isConnectionRead
    ? value(ACCESS_LOG_VARIABLES.forwardedFor)
    : "";
  const status: number = readStatus(value(ACCESS_LOG_VARIABLES.status));
  const bodySize: number | null = fields.has(ACCESS_LOG_VARIABLES.bodySize)
    ? readBodySize(fields.get(ACCESS_LOG_VARIABLES.bodySize)!)
    : null;

  return {
    ...client,
    method,
    target,
    status,
    userAgent: value(ACCESS_LOG_VARIABLES.userAgent),
    bodySize,
    contentType: value(ACCESS_LOG_VARIABLES.contentType),
    ...(forwardedFor ? { forwardedFor } : {}),
    ...(isConnectionRead && workedOut && workedOut !== connection
      ? {
          forwardedClient: workedOut,
          forwardedClientFrom: ACCESS_LOG_VARIABLES.connection,
        }
      : {}),
  };
}

/*
 * ---------------------------------------------------------------------------
 * HAProxy's own HTTP log line (#11387)
 * ---------------------------------------------------------------------------
 *
 * An `option httplog` or `option httpslog` line, behind any syslog header,
 * read field by field (LogParsers/HaproxyLogFormat): the client from %ci -
 * the address that connected, as an access log's first field is - the
 * request from %r, and the status from %ST, which HAProxy writes before the
 * request, where a common log format line has none. Its frontend, backend
 * and server say which of the sites behind it was asked.
 *
 * Nothing else is read. The bytes HAProxy logs count the headers too, so
 * they are no body's size (SensitiveFileProbe). A header it captured is in
 * braces with no name, so nothing says which one is X-Forwarded-For: behind
 * a proxy, HAProxy names the client itself, in %ci, once it is told to
 * (the PROXY protocol, `http-request set-src`).
 */
export function readHaproxyAccessLog(text: string): AccessLogRequest | null {
  const line: HaproxyLogLine | null = readHaproxyLogLine(text);

  if (!line) {
    return null;
  }

  return {
    ...readClientField(line.client),
    method: line.method,
    target: line.target,
    status: line.status,
    userAgent: "",
    bodySize: null,
    haproxy: {
      frontend: line.frontend,
      backend: line.backend,
      server: line.server,
    },
    isClientFieldOnly: true,
  };
}

/*
 * The client field alone of a line that starts as HAProxy writes one
 * (readHaproxyLogClient), for a line nothing else of which was read as a
 * request - a captured cookie with a quote in it, a method no reader knows
 * - so its client is still the one HAProxy named, never a label further on
 * (readLineClient). Null for any other line.
 */
function readHaproxyClientFieldOnly(text: string): AccessLogRequest | null {
  const client: string | null = readHaproxyLogClient(text);

  if (client === null) {
    return null;
  }

  return {
    ...readClientField(client),
    method: "",
    target: "",
    status: 0,
    userAgent: "",
    isClientFieldOnly: true,
  };
}

/*
 * The fields a JSON log line names its client's address by, the most
 * telling first: nginx's, Caddy's, Envoy's and Traefik's, the ECS and
 * OpenTelemetry names, and the labels the free-text reader knows
 * (CLIENT_ADDRESS_LABELS), so the shapes people use keep their client
 * (#10486). Never a forwarded-for header's, which whoever sent the request
 * wrote: those are JSON_FORWARDED_FOR_FIELDS, read only to tell whether a
 * proxy the project trusts forwarded the address.
 */
export const JSON_CLIENT_FIELDS: ReadonlyArray<string> = [
  "remote_addr",
  "client_ip",
  "clientIp",
  "remoteAddr",
  "remote_ip",
  "remoteIp",
  "client.address",
  "client.ip",
  "request.remote_ip",
  "client_addr",
  "clientAddr",
  "client_address",
  "clientAddress",
  "remote_address",
  "remoteAddress",
  "remote.address",
  "remote.ip",
  "source_ip",
  "sourceIp",
  "src_ip",
  "srcIp",
  "source.address",
  "source.ip",
  "downstream_remote_address",
  "ClientAddr",
  "ClientHost",
  "httpRequest.remoteIp",
  "client",
  "remote",
  "src",
  "ip",
];

/*
 * The X-Forwarded-For and Forwarded headers, as JSON access logs record
 * them: nginx's variables, Caddy's and Traefik's header maps, OpenTelemetry's
 * names.
 */
export const JSON_FORWARDED_FOR_FIELDS: ReadonlyArray<string> = [
  "http_x_forwarded_for",
  "x_forwarded_for",
  "x-forwarded-for",
  "X-Forwarded-For",
  "xForwardedFor",
  "forwarded_for",
  "http.request.header.x-forwarded-for",
  "request.headers.X-Forwarded-For",
  "request.headers.x-forwarded-for",
  "headers.X-Forwarded-For",
  "headers.x-forwarded-for",
  "request_X-Forwarded-For",
];

export const JSON_FORWARDED_FIELDS: ReadonlyArray<string> = [
  "http_forwarded",
  "http.request.header.forwarded",
  "request.headers.Forwarded",
  "request.headers.forwarded",
  "headers.Forwarded",
  "headers.forwarded",
  "request_Forwarded",
];
const JSON_METHOD_FIELDS: Array<string> = [
  "method",
  "request_method",
  "http.request.method",
  "request.method",
];
const JSON_TARGET_FIELDS: Array<string> = [
  "request_uri",
  "uri",
  "url",
  "path",
  "url.original",
  "request.uri",
  "request",
];
const JSON_STATUS_FIELDS: Array<string> = [
  "status",
  "status_code",
  "http.response.status_code",
  "response.status",
];
const JSON_AGENT_FIELDS: Array<string> = [
  "http_user_agent",
  "user_agent",
  "userAgent",
  "user_agent.original",
  "request.headers.User-Agent",
];

/*
 * The answer's body size, as JSON access logs record it (#10912): nginx's
 * $body_bytes_sent, Caddy's size, ECS's and OpenTelemetry's names,
 * Traefik's, and last nginx's $bytes_sent, which counts the headers too -
 * still the same for the same page, which is what it is compared by.
 */
export const JSON_BODY_SIZE_FIELDS: ReadonlyArray<string> = [
  "body_bytes_sent",
  "size",
  "response_size",
  "resp_body_size",
  "responseSize",
  "response_bytes",
  "http.response.body.bytes",
  "http.response.body.size",
  "response.bytes",
  "DownstreamContentSize",
  "bytes_sent",
];

/*
 * The answer's Content-Type, as JSON access logs record it: nginx's
 * $sent_http_content_type (never $content_type, which is the request's),
 * Caddy's and Traefik's response headers, ECS's and OpenTelemetry's names.
 */
export const JSON_CONTENT_TYPE_FIELDS: ReadonlyArray<string> = [
  "sent_http_content_type",
  "resp_content_type",
  "response_content_type",
  "resp_headers.Content-Type",
  "resp_headers.content-type",
  "response.headers.Content-Type",
  "response.headers.content-type",
  "downstream_Content-Type",
  "http.response.mime_type",
  "http.response.header.content-type",
];

/*
 * A field of a JSON log line, as its values: its own key first - JSON logs
 * write "client.address" as one key as often as nested - else the path
 * through nested objects. A list is its values, in order.
 */
function readJsonField(record: JSONObject, field: string): Array<string> {
  const own: unknown = Object.prototype.hasOwnProperty.call(record, field)
    ? record[field]
    : undefined;
  const value: unknown = own !== undefined ? own : readValue(record, field);

  if (value === null || value === undefined) {
    return [];
  }

  if (Array.isArray(value)) {
    return value
      .filter((item: unknown): boolean => {
        return item !== null && item !== undefined && typeof item !== "object";
      })
      .map((item: unknown): string => {
        return String(item);
      });
  }

  if (typeof value === "object") {
    return [];
  }

  return [String(value)];
}

function readFirstField(
  record: JSONObject,
  fields: ReadonlyArray<string>,
): string {
  for (const field of fields) {
    const value: string = (readJsonField(record, field)[0] || "").trim();

    if (value) {
      return value;
    }
  }

  return "";
}

// A header a JSON log line recorded, its values joined in order: '' when it has none.
function readHeaderField(
  record: JSONObject,
  fields: ReadonlyArray<string>,
): string {
  for (const field of fields) {
    const values: Array<string> = readJsonField(record, field)
      .map((value: string): string => {
        return value.trim();
      })
      .filter((value: string): boolean => {
        return Boolean(value);
      });

    if (values.length > 0) {
      return values.join(", ");
    }
  }

  return "";
}

/*
 * A JSON line's client: the first of its client fields that holds an
 * address, or what a scrub rule left of one - never a field that holds a
 * name or a word ("source": "web").
 */
function readJsonClient(record: JSONObject): ClientField {
  for (const field of JSON_CLIENT_FIELDS) {
    for (const value of readJsonField(record, field)) {
      const client: ClientField = readClientField(value);

      if (client.clientIp || client.scrubbedClient) {
        return client;
      }
    }
  }

  return { clientIp: "" };
}

// A JSON access log line (nginx log_format escape=json, Caddy, Envoy).
export function readJsonAccessLog(text: string): AccessLogRequest | null {
  if (!text.startsWith("{") || text.length > MAX_JSON_LINE_LENGTH) {
    return null;
  }

  let parsed: unknown;

  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }

  const record: JSONObject = parsed as JSONObject;
  let target: string = readFirstField(record, JSON_TARGET_FIELDS);
  let method: string = readFirstField(record, JSON_METHOD_FIELDS).toUpperCase();

  // nginx's $request is the whole request line: "GET /path HTTP/1.1".
  const firstSpace: number = target.indexOf(" ");

  if (firstSpace !== -1 && HTTP_METHODS.includes(target.slice(0, firstSpace))) {
    method = method || target.slice(0, firstSpace);
    const lastSpace: number = target.lastIndexOf(" ");
    target =
      lastSpace > firstSpace
        ? target.slice(firstSpace + 1, lastSpace)
        : target.slice(firstSpace + 1);
  }

  if (!target) {
    return null;
  }

  const forwardedFor: string = readHeaderField(
    record,
    JSON_FORWARDED_FOR_FIELDS,
  );
  const forwarded: string = readHeaderField(record, JSON_FORWARDED_FIELDS);

  return {
    ...readJsonClient(record),
    ...(forwardedFor ? { forwardedFor } : {}),
    ...(forwarded ? { forwarded } : {}),
    method: HTTP_METHODS.includes(method) ? method : "",
    target,
    status: readStatus(readFirstField(record, JSON_STATUS_FIELDS)),
    userAgent: readFirstField(record, JSON_AGENT_FIELDS),
    bodySize: readBodySize(readFirstField(record, JSON_BODY_SIZE_FIELDS)),
    contentType: readContentType(
      readFirstField(record, JSON_CONTENT_TYPE_FIELDS),
    ),
  };
}

/*
 * The client of a JSON line that is no access log - an application's own
 * JSON log - read from its fields alone, as an access log's is: never from
 * a label in its text, which can hold the request the sender wrote
 * (#10486). Null for a line that is no JSON object.
 */
export function readJsonLineClient(text: string): ClientField | null {
  if (!text.startsWith("{") || text.length > MAX_JSON_LINE_LENGTH) {
    return null;
  }

  let parsed: unknown;

  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return null;
  }

  return readJsonClient(parsed as JSONObject);
}

/*
 * The words a line names its client's address after, the most telling
 * first: nginx's error log ("client: 203.0.113.7,"), Apache's ("[client
 * 203.0.113.7:51234]"), key=value lines ("remote_addr=203.0.113.7",
 * "src=203.0.113.7") and an application's own words ("... from
 * 203.0.113.7"). Never a forwarded-for header's value, which whoever sent
 * the request wrote.
 */
export const CLIENT_ADDRESS_LABELS: ReadonlyArray<string> = [
  "client_ip",
  "clientip",
  "client_addr",
  "client.address",
  "client.ip",
  "client",
  "remote_addr",
  "remoteaddr",
  "remote_ip",
  "remoteip",
  "remote_address",
  "remote.address",
  "remote",
  "source_ip",
  "sourceip",
  "src_ip",
  "srcip",
  "source.address",
  "source.ip",
  "source",
  "src",
  "from",
  "ip",
];

// How many times one label is looked at in a line before the next is tried.
const MAX_LABEL_OCCURRENCES: number = 64;

// The longest address a label is followed by, with its brackets and port.
const MAX_ADDRESS_TOKEN_LENGTH: number = 64;

// What may stand between a label and its address: "client: ", "ip=", '"ip":"'.
const LABEL_SEPARATORS: string = " :=\"'";

// What ends an address: the space, comma or bracket after it.
const ADDRESS_ENDS: string = " \t\r\n,;)]\"'|&<>";

function isLabelCharacter(character: string | undefined): boolean {
  if (!character) {
    return false;
  }

  const code: number = character.charCodeAt(0);

  return (
    (code >= 48 && code <= 57) ||
    (code >= 97 && code <= 122) ||
    character === "_" ||
    character === "." ||
    character === "-"
  );
}

/*
 * An address as a line writes it, without what is around it: the port of
 * "203.0.113.7:51234", the brackets and port of "[2001:db8::7]:443", the
 * full stop that ends a sentence. Read as the client's
 * (readRemoteIpAddressOnly: never this machine's own, an IPv4 address
 * written as IPv6 read as IPv4). What a scrub rule left is told apart where
 * it is read (readClientAddressReading), never taken for an address here.
 */
export function readAddressToken(token: string): string {
  let address: string = token;

  if (address.startsWith("[")) {
    const close: number = address.indexOf("]");
    address = close === -1 ? address.slice(1) : address.slice(1, close);
  } else {
    const colon: number = address.indexOf(":");

    if (colon !== -1 && address.indexOf(":", colon + 1) === -1) {
      address = address.slice(0, colon);
    }
  }

  while (address.endsWith(".")) {
    address = address.slice(0, -1);
  }

  return readRemoteIpAddressOnly(address);
}

// The address that follows the label at `labelEnd` of a lowercased text, else "".
function readAddressAfterLabel(lower: string, labelEnd: number): string {
  let index: number = labelEnd;

  while (
    index < lower.length &&
    index - labelEnd < 4 &&
    LABEL_SEPARATORS.indexOf(lower[index]!) !== -1
  ) {
    // "from ::ffff:203.0.113.7" (Node's remoteAddress): the "::" is the address's.
    if (lower.startsWith("::", index)) {
      break;
    }

    index++;
  }

  if (index === labelEnd) {
    return "";
  }

  let end: number = index;

  // "[2001:db8::7]:443": the brackets hold the address, a port may follow.
  if (lower[index] === "[") {
    const close: number = lower
      .slice(index, index + MAX_ADDRESS_TOKEN_LENGTH)
      .indexOf("]");

    if (close === -1) {
      return "";
    }

    end = index + close + 1;
  }

  while (end < lower.length && ADDRESS_ENDS.indexOf(lower[end]!) === -1) {
    end++;

    if (end - index > MAX_ADDRESS_TOKEN_LENGTH) {
      return "";
    }
  }

  return end === index ? "" : readAddressToken(lower.slice(index, end));
}

/*
 * What ends a value a scrub rule left after a label: what ends an address,
 * but a bracket - "[REDACTED]" and a Hash rule's token are bracketed.
 */
const SCRUBBED_ADDRESS_ENDS: string = " \t\r\n,;)\"'|&<>";

/*
 * What a scrub rule left after the label at `labelEnd`, read from the text
 * as written - OneUptime's rules write "[REDACTED]" and a token's hex in
 * one case - else null. A bracket that closes around it ("[client
 * [REDACTED]:51234]", Apache's error log) is the line's, not the value's.
 */
function readScrubbedAfterLabel(
  text: string,
  lower: string,
  labelEnd: number,
): ScrubbedAddress | null {
  let index: number = labelEnd;

  while (
    index < lower.length &&
    index - labelEnd < 4 &&
    LABEL_SEPARATORS.indexOf(lower[index]!) !== -1
  ) {
    if (lower.startsWith("::", index)) {
      break;
    }

    index++;
  }

  if (index === labelEnd) {
    return null;
  }

  let end: number = index;

  while (
    end < text.length &&
    SCRUBBED_ADDRESS_ENDS.indexOf(text[end]!) === -1
  ) {
    end++;

    if (end - index > MAX_SCRUBBED_ADDRESS_LENGTH) {
      return null;
    }
  }

  const token: string = text.slice(index, end);

  if (!token) {
    return null;
  }

  return (
    readScrubbedAddress(token) ||
    (token.endsWith("]") ? readScrubbedAddress(token.slice(0, -1)) : null)
  );
}

/*
 * What a line in no known format says of its client: its address, else
 * what a scrub rule left where the address was (#10397), else nothing.
 */
export interface ClientAddressReadingOfText {
  address: string;
  scrubbed: ScrubbedAddress | null;
}

/*
 * The client's address of a line in no known format: its first word, when
 * that is an address, else the first address a line names after one of
 * CLIENT_ADDRESS_LABELS. Never just any word that reads as one - a version
 * ("ClickHouse 26.7.38.18", issue #6419), a server's own address or an
 * upstream's is no client.
 *
 * An address wins wherever it is: only a line that names none says what a
 * scrub rule left in one of those places - its first word, else the first
 * label (in the labels' order) followed by one - so the address a line
 * names is the one it always was.
 */
export function readClientAddressReading(
  text: string,
): ClientAddressReadingOfText {
  const firstWord: string = readWord(text, 0);
  const firstAddress: string = readAddressToken(firstWord);

  if (firstAddress) {
    return { address: firstAddress, scrubbed: null };
  }

  let scrubbed: ScrubbedAddress | null = readScrubbedAddress(firstWord);
  const lower: string = text.toLowerCase();
  /*
   * A label's value is read again as written, at the places the lower-case
   * copy found it - which are the same places while lowering kept the
   * text's length.
   */
  const canReadAsWritten: boolean = lower.length === text.length;

  for (const label of CLIENT_ADDRESS_LABELS) {
    let index: number = lower.indexOf(label);
    let looked: number = 0;

    while (index !== -1 && looked < MAX_LABEL_OCCURRENCES) {
      if (!isLabelCharacter(lower[index - 1])) {
        const address: string = readAddressAfterLabel(
          lower,
          index + label.length,
        );

        if (address) {
          return { address, scrubbed: null };
        }

        if (!scrubbed && canReadAsWritten) {
          scrubbed = readScrubbedAfterLabel(text, lower, index + label.length);
        }
      }

      index = lower.indexOf(label, index + label.length);
      looked++;
    }
  }

  return { address: "", scrubbed };
}

export function readClientAddress(text: string): string {
  return readClientAddressReading(text).address;
}

// The client of a line with an attack in it, and what a scrub rule left of it.
interface LineClient {
  ip: string;
  scrubbed: { scrubbed: ScrubbedAddress; place: ScrubbedAddressPlace } | null;
  /*
   * How the client's address was known, and what the request only claimed
   * (ClientAddressTrust): null for an address read from the line's words,
   * whose source does not say.
   */
  reading: ClientAddressReading | null;
}

/*
 * The X-Forwarded-For a combined line ends with, when it may be read
 * (#10548): the project says its access logs end with one, and the line's
 * first field is an address the project trusts as a proxy. Undefined
 * otherwise: a line whose first field is an address no proxy of the
 * project's is that address's, whatever it ends with, and a first field a
 * scrub rule hid cannot be told to be a proxy.
 */
function readTrailingForwardedForBehindTrustedProxy(
  accessLog: AccessLogRequest,
  trustedProxies: TrustedProxies | undefined,
): string | undefined {
  if (
    !accessLog.trailingForwardedFor ||
    !trustedProxies?.readsAccessLogForwardedFor ||
    !accessLog.clientIp ||
    !isTrustedProxy(accessLog.clientIp, trustedProxies)
  ) {
    return undefined;
  }

  return accessLog.trailingForwardedFor;
}

/*
 * An access log's client field is the connection's address as the server
 * saw it: its peer. A proxy the project trusts in front of it is told
 * apart by the forwarding header the line recorded (#10416), or the one a
 * combined line ends with (#10548): the client is then the one that proxy
 * forwarded, and what the request wrote is a claim.
 */
function readAccessLogClient(
  accessLog: AccessLogRequest,
  trustedProxies: TrustedProxies | undefined,
): ClientAddressReading | null {
  const peer: string =
    accessLog.clientIp || accessLog.scrubbedClient?.value || "";

  if (!peer) {
    return null;
  }

  return resolveClientAddress(
    {
      peer,
      forwardedClient: accessLog.forwardedClient,
      forwardedClientFrom: accessLog.forwardedClientFrom,
      forwardedFor:
        accessLog.forwardedFor ??
        readTrailingForwardedForBehindTrustedProxy(accessLog, trustedProxies),
      forwarded: accessLog.forwarded,
    },
    trustedProxies,
  );
}

/*
 * The client of a line with an attack in it, the most telling first: the
 * access log's own client field, the address the line's attributes verify
 * (OpenTelemetry's peer, or one a trusted proxy forwarded), then the line's
 * own words. An address wins wherever it is read. When none is, what a
 * scrub rule left of one says the client was hidden (#10397): the access
 * log's field first - it is the line's client - then the attributes', then
 * the line's words.
 *
 * An address the request only claimed - client.address from
 * X-Forwarded-For, a JSON access log's X-Forwarded-For - is never the
 * client (ClientAddressTrust, #10416).
 *
 * An access log's client is its client field. What a common log format
 * line holds after its request line opens - the target, the referrer, the
 * user agent - is what the sender wrote ("GET /?from=198.51.100.9"), so a
 * label is looked for only before it; a JSON line's client is its client
 * fields alone, never a label in its text, which holds the request
 * (#10486), and an HAProxy line's its client field alone (#11387), however
 * much of the rest was read; and a line whose client field a scrub rule
 * hid is looked at for no other address at all.
 */
function readLineClient(data: {
  text: string;
  accessLog: AccessLogRequest | null;
  fromAttributes: AccessLogRequest;
  trustedProxies: TrustedProxies | undefined;
}): LineClient {
  const { text, accessLog, fromAttributes } = data;
  const clientField: AccessLogRequest | null =
    accessLog || readHaproxyClientFieldOnly(text);
  const accessReading: ClientAddressReading | null = clientField
    ? readAccessLogClient(clientField, data.trustedProxies)
    : null;
  const attributesReading: ClientAddressReading =
    fromAttributes.clientReading || NO_CLIENT_ADDRESS;

  /*
   * Whatever names the client, the request's claim is kept: the reading's
   * own, else the access log's, else the one its attributes recorded. A
   * client the line's words name, or hide, says nothing of how it was
   * known; only a line that names none at all is said to be claimed.
   */
  const withClaim: (
    reading: ClientAddressReading | null,
    isNamed: boolean,
  ) => ClientAddressReading | null = (
    reading: ClientAddressReading | null,
    isNamed: boolean,
  ): ClientAddressReading | null => {
    const claimant: ClientAddressReading | undefined = [
      reading,
      accessReading,
      attributesReading,
    ].find((candidate: ClientAddressReading | null): boolean => {
      return Boolean(candidate?.claimed);
    }) as ClientAddressReading | undefined;

    if (!claimant || claimant === reading) {
      return reading;
    }

    const base: ClientAddressReading = reading || {
      ...NO_CLIENT_ADDRESS,
      trust: isNamed ? null : ClientAddressTrust.Claimed,
    };

    return {
      ...base,
      claimed: claimant.claimed,
      claimedFrom: claimant.claimedFrom,
    };
  };

  const named: (
    ip: string,
    reading: ClientAddressReading | null,
  ) => LineClient = (
    ip: string,
    reading: ClientAddressReading | null,
  ): LineClient => {
    return { ip, scrubbed: null, reading: withClaim(reading, Boolean(ip)) };
  };

  const hidden: (
    scrubbed: ScrubbedAddress,
    place: ScrubbedAddressPlace,
    reading: ClientAddressReading | null,
  ) => LineClient = (
    scrubbed: ScrubbedAddress,
    place: ScrubbedAddressPlace,
    reading: ClientAddressReading | null,
  ): LineClient => {
    return {
      ip: "",
      scrubbed: { scrubbed, place },
      reading: withClaim(reading, true),
    };
  };

  if (accessReading?.address) {
    return named(accessReading.address, accessReading);
  }

  if (attributesReading.address) {
    return named(attributesReading.address, attributesReading);
  }

  if (accessReading?.scrubbed) {
    return hidden(
      accessReading.scrubbed,
      ScrubbedAddressPlace.LogBody,
      accessReading,
    );
  }

  /*
   * A client field that came through a trusted proxy, with nothing
   * verified: the request's claim is all there is. No other place in the
   * line is the client's.
   */
  if (accessReading) {
    return named("", accessReading);
  }

  const isJsonText: boolean = text.startsWith("{");
  const jsonClient: ClientField | null =
    isJsonText && !accessLog ? readJsonLineClient(text) : null;
  const isJsonObject: boolean =
    (Boolean(accessLog) && isJsonText) || jsonClient !== null;

  if (jsonClient?.clientIp) {
    return named(jsonClient.clientIp, null);
  }

  /*
   * An HAProxy line's client is its client field alone (#11387), as a JSON
   * line's is its client fields: before its request are the cookies and
   * headers it captured, as the sender wrote them.
   */
  const isClientFieldOnly: boolean =
    isJsonObject || Boolean(clientField?.isClientFieldOnly);
  const requestLineStart: number =
    accessLog && !isJsonText ? text.indexOf('"') : -1;
  const labelled: ClientAddressReadingOfText = isClientFieldOnly
    ? { address: "", scrubbed: null }
    : readClientAddressReading(
        requestLineStart === -1 ? text : text.slice(0, requestLineStart),
      );

  if (labelled.address) {
    return named(labelled.address, null);
  }

  if (attributesReading.scrubbed) {
    return hidden(
      attributesReading.scrubbed,
      ScrubbedAddressPlace.LogAttributes,
      attributesReading,
    );
  }

  // The line's own words, or its JSON client field, hold what a rule left.
  const scrubbed: ScrubbedAddress | null =
    jsonClient?.scrubbedClient || labelled.scrubbed;

  if (scrubbed) {
    return hidden(scrubbed, ScrubbedAddressPlace.LogBody, null);
  }

  // What a request claimed in the line's attributes, when nothing named its client.
  return named("", attributesReading.trust ? attributesReading : null);
}

/*
 * What a person reads first: the attack, said plainly. The same words open
 * the event's message and name it wherever it is listed.
 */
export const WEB_ATTACK_LABELS: Record<WebAttackKind, string> = {
  [WebAttackKind.SqlInjection]: "SQL injection attempt",
  [WebAttackKind.PathTraversal]: "Path traversal attempt",
  [WebAttackKind.Log4Shell]: "Log4Shell exploit attempt",
  [WebAttackKind.SensitiveFile]: "Request for a sensitive file",
};

export function isWebAttackKind(value: unknown): value is WebAttackKind {
  return (
    typeof value === "string" &&
    (Object.values(WebAttackKind) as Array<string>).includes(value)
  );
}

// The SQL injection markers, lowercased: what a query holding the payload holds.
export function getSqlInjectionMarkers(): Array<string> {
  const group: { markers: ReadonlyArray<string> } | undefined =
    WEB_ATTACK_MARKERS.find((item: { kind: WebAttackKind }): boolean => {
      return item.kind === WebAttackKind.SqlInjection;
    });

  return (group?.markers || [])
    .filter((marker: string): boolean => {
      // Encoded markers are how a URL carries SQL, never how a query does.
      return marker.indexOf("%") === -1 && marker.indexOf("+") === -1;
    })
    .map((marker: string): string => {
      return marker.toLowerCase();
    });
}

/*
 * Where OpenTelemetry writes an answer's body size and its Content-Type
 * (#10912): the semantic conventions' names, and the older ones
 * instrumentation still writes. Shared by a log line's attributes and a
 * span's (TraceSignals).
 */
export const RESPONSE_SIZE_KEYS: ReadonlyArray<string> = [
  "http.response.body.size",
  "http.response_content_length",
  "http.response_content_length_uncompressed",
];

export const RESPONSE_CONTENT_TYPE_KEYS: ReadonlyArray<string> = [
  "http.response.header.content-type",
  "http.response.header.content_type",
];

/*
 * The request as the line's own attributes describe it - OpenTelemetry's
 * names, and the older ones instrumentation still writes: what an
 * application's log line carries when it was written inside a request.
 */
export function readRequestFromAttributes(
  attributes: JSONObject,
  trustedProxies?: TrustedProxies | undefined,
): AccessLogRequest {
  const url: string =
    readAttribute(attributes, ["url.full", "http.url", "url.original"]) ||
    readAttribute(attributes, ["url.path", "http.target"]);
  const query: string = readAttribute(attributes, ["url.query"]);
  /*
   * Where the request came from, as the trace scan reads a span's
   * (ClientAddressTrust): the connection's address - source.address too,
   * as ECS names it - or one a trusted proxy forwarded; client.address
   * alone is only a claim.
   */
  const clientReading: ClientAddressReading = resolveClientAddress(
    readClientAddressEvidence(attributes, {
      extraPeerKeys: ["source.address"],
    }),
    trustedProxies,
  );

  return {
    clientIp: clientReading.address,
    ...(clientReading.scrubbed
      ? { scrubbedClient: clientReading.scrubbed }
      : {}),
    clientReading,
    method: readAttribute(attributes, ["http.request.method", "http.method"])
      .trim()
      .toUpperCase(),
    target:
      url && query && url.indexOf("?") === -1 && url.indexOf("://") === -1
        ? `${url}?${query}`
        : url,
    status: readStatus(
      readAttribute(attributes, [
        "http.response.status_code",
        "http.status_code",
      ]),
    ),
    userAgent: readAttribute(attributes, [
      "user_agent.original",
      "http.user_agent",
    ]),
    // What the answer carried, by OpenTelemetry's names old and new (#10912).
    bodySize: readBodySize(readAttribute(attributes, [...RESPONSE_SIZE_KEYS])),
    contentType: readContentType(
      readAttribute(attributes, [...RESPONSE_CONTENT_TYPE_KEYS]),
    ),
  };
}

// The longest stretch of text a payload is read across, either side of its marker.
export const MAX_PAYLOAD_REACH: number = 2000;

/*
 * Characters a payload never runs across: a request target or a header
 * value ends at a space or a double quote (a single quote is part of SQL).
 */
function endsPayload(character: string): boolean {
  return (
    character === " " ||
    character === "\t" ||
    character === "\n" ||
    character === "\r" ||
    character === '"' ||
    character === "<" ||
    character === ">" ||
    character === "`"
  );
}

/*
 * The word around the first marker of `kind` in `text`: the request target,
 * header value or parameter that carries the attack - say
 * "/sitemap.xml?offset=1;SELECT%20IF((SLEEP(16)),1,2356)" out of an
 * application's "Page not found - /sitemap.xml?..." error. A word quoted
 * in single quotes ("Failed to decode param '/%c0%ae/etc/passwd'") is read
 * without them. '' when no marker of the kind is there.
 */
export function readAttackPayload(text: string, kind: WebAttackKind): string {
  const group:
    | { kind: WebAttackKind; markers: ReadonlyArray<string> }
    | undefined = WEB_ATTACK_MARKERS.find(
    (item: { kind: WebAttackKind }): boolean => {
      return item.kind === kind;
    },
  );
  const match: MarkerMatch | null = group
    ? findWebAttackMarker(text.toLowerCase(), group)
    : null;

  if (!match) {
    return "";
  }

  const markerStart: number = match.start;
  const markerEnd: number = match.end;

  let start: number = markerStart;

  while (
    start > 0 &&
    markerStart - start < MAX_PAYLOAD_REACH &&
    !endsPayload(text[start - 1]!)
  ) {
    start--;
  }

  let end: number = markerEnd;

  while (
    end < text.length &&
    end - markerEnd < MAX_PAYLOAD_REACH &&
    !endsPayload(text[end]!)
  ) {
    end++;
  }

  let payload: string = text.slice(start, end);

  if (
    payload.length > 2 &&
    payload.startsWith("'") &&
    payload.endsWith("'") &&
    markerStart > start
  ) {
    payload = payload.slice(1, -1);
  }

  return payload;
}

// The message fields an application's JSON log line says what happened in.
const JSON_MESSAGE_FIELDS: Array<string> = [
  "message",
  "msg",
  "error.message",
  "err.message",
  "error",
];

/*
 * The payload, read from where it is most likely a request: the message of
 * an application's JSON log line (its stack repeats it, among frames), and
 * else anywhere in the line.
 */
function readPayload(text: string, kind: WebAttackKind): string {
  if (text.startsWith("{") && text.length <= MAX_JSON_LINE_LENGTH) {
    let parsed: unknown = null;

    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = null;
    }

    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      for (const field of JSON_MESSAGE_FIELDS) {
        const value: string = readString(parsed as JSONObject, field);
        const payload: string = value ? readAttackPayload(value, kind) : "";

        if (payload) {
          return payload;
        }
      }
    }
  }

  return readAttackPayload(text, kind);
}

function holdsAttackMarker(value: string): boolean {
  return Boolean(value) && readWebAttackKind(value) !== null;
}

// A request target as an address: a path or a full URL.
function isUrlLike(value: string): boolean {
  return (
    value.startsWith("/") ||
    value.startsWith("http://") ||
    value.startsWith("https://")
  );
}

// How long a target may be in a message before it is cut.
export const MAX_MESSAGE_TARGET_LENGTH: number = 400;

/*
 * An attack's one-line summary:
 *
 *   SQL injection attempt: GET /item?id=1%27%20or%201%3D1 → 200
 *   Log4Shell exploit attempt: GET / → 200 · ${jndi:ldap://attacker/a}
 *
 * The request as it arrived, so the rules that read a message for the
 * attack string still find it: when the target does not hold it, the
 * payload follows.
 */
export function buildWebAttackMessage(data: {
  kind: WebAttackKind;
  method?: string | undefined;
  target?: string | undefined;
  statusCode?: number | undefined;
  payload?: string | undefined;
  // A sensitive file the site served (#10912): said as what it is.
  isServed?: boolean | undefined;
}): string {
  const target: string = cutText(
    (data.target || "").trim(),
    MAX_MESSAGE_TARGET_LENGTH,
  );
  const method: string = (data.method || "").trim().toUpperCase();
  const request: string = [method, target]
    .filter((part: string): boolean => {
      return Boolean(part);
    })
    .join(" ");
  const label: string =
    data.isServed && data.kind === WebAttackKind.SensitiveFile
      ? SENSITIVE_FILE_SERVED_LABEL
      : WEB_ATTACK_LABELS[data.kind];

  let message: string = request ? `${label}: ${request}` : label;

  if (data.statusCode) {
    message = `${message} → ${data.statusCode}`;
  }

  const payload: string = (data.payload || "").trim();

  if (payload && !holdsAttackMarker(target)) {
    message = `${message} · ${cutText(payload, MAX_MESSAGE_TARGET_LENGTH)}`;
  }

  return message;
}

/*
 * How serious an attack is, by what it is and how far it got. A probe the
 * app turned away is noise; one that reached a handler is worth a look;
 * one that broke something, or ran in the database, is somebody's
 * evening. Log4Shell is the exception: the lookup runs when a vulnerable
 * logger writes the string, whatever the app answered.
 */
export function severityForWebAttack(
  kind: WebAttackKind,
  outcome: SecurityEventRequestOutcome | undefined,
): OcsfSeverity {
  if (outcome === SecurityEventRequestOutcome.ReachedDatabase) {
    return OcsfSeverity.Critical;
  }

  if (kind === WebAttackKind.Log4Shell) {
    return OcsfSeverity.High;
  }

  switch (outcome) {
    case SecurityEventRequestOutcome.Rejected:
      return OcsfSeverity.Low;
    case SecurityEventRequestOutcome.Errored:
      return OcsfSeverity.High;
    default:
      return OcsfSeverity.Medium;
  }
}

export default class WebAttackLogParser {
  public static parse(line: SecurityLogLine): Array<NormalizedSecurityEvent> {
    const body: string = (line.body || "").trim();

    if (!body) {
      return [];
    }

    const text: string =
      body.length > MAX_TEXT_LINE_LENGTH
        ? body.slice(0, MAX_TEXT_LINE_LENGTH)
        : body;
    const attackKind: WebAttackKind | null = readWebAttackKind(text);
    const lower: string = text.toLowerCase();

    /*
     * Neither an attack string nor a sensitive path's words: nothing to
     * read, before any of the line is parsed.
     */
    if (
      !attackKind &&
      !SENSITIVE_FILE_PROBE_WORDS.some((word: string): boolean => {
        return lower.indexOf(word) !== -1;
      })
    ) {
      return [];
    }

    /*
     * The request: from an access log line - JSON, the project's own log
     * format (#11048), HAProxy's own (#11387), the common or combined
     * format - else from the line's attributes. A line cut to be read never
     * says what it ended with, so it is no line of a format.
     */
    const isCut: boolean = text.length < body.length;
    const format: AccessLogFormat | null | undefined =
      line.trustedProxies?.accessLogFormat;
    const accessLog: AccessLogRequest | null =
      readJsonAccessLog(text) ||
      (format && !isCut ? readAccessLogByFormat(text, format) : null) ||
      (isCut ? null : readHaproxyAccessLog(text)) ||
      readCommonLogFormat(text, { isCut });
    const fromAttributes: AccessLogRequest = readRequestFromAttributes(
      line.attributes || {},
      line.trustedProxies,
    );

    /*
     * No attack string: a request for a sensitive file, read from the
     * request the line records - its path and its status, and what the
     * answer carried (#10912): refused or not there (#10745), or for a
     * file that holds secrets, what the site sent - or nothing.
     */
    const sensitive: SensitiveFileRequest | null = attackKind
      ? null
      : readSensitiveFileRequest({
          target: accessLog?.target || fromAttributes.target,
          statusCode: accessLog?.status || fromAttributes.status,
          ...readLineResponse(accessLog, fromAttributes),
        });
    const sensitivePath: string | null = sensitive?.path || null;

    if (!attackKind && !sensitivePath) {
      return [];
    }

    const kind: WebAttackKind = attackKind || WebAttackKind.SensitiveFile;
    const payload: string = attackKind ? readPayload(text, attackKind) : "";

    /*
     * The target is the request an access log line records, as it always
     * was - a JNDI lookup in its user agent leaves it the path it asked for.
     * A line with no request in it takes the URL its attributes name when
     * that carries the attack, and else the payload: so a rule that looks
     * for the attack string in the target (the rule library's do) finds it
     * there whenever the line holds no request saying otherwise.
     */
    const target: string = accessLog
      ? accessLog.target
      : sensitivePath || holdsAttackMarker(fromAttributes.target)
        ? fromAttributes.target
        : payload || text;

    // The address asked for, when the line names one.
    const url: string =
      accessLog?.target ||
      fromAttributes.target ||
      (isUrlLike(target) ? target : "");

    const method: string = accessLog?.method || fromAttributes.method;
    const statusCode: number = accessLog?.status || fromAttributes.status;
    const userAgent: string = accessLog?.userAgent || fromAttributes.userAgent;
    const client: LineClient = readLineClient({
      text,
      accessLog,
      fromAttributes,
      trustedProxies: line.trustedProxies,
    });
    const outcome: SecurityEventRequestOutcome | undefined =
      requestOutcomeFromStatusCode(statusCode);

    const attributes: JSONObject = {
      [WEB_ATTACK_KIND_ATTRIBUTE]: kind,
    };

    if (sensitive) {
      markSensitiveFileRequest(
        attributes,
        sensitive,
        readLineResponse(accessLog, fromAttributes),
      );
    }

    // A scrub rule hid the client's address: the event says so, and names none.
    if (client.scrubbed) {
      markClientAddressScrubbed(attributes, client.scrubbed);
    }

    // How the client's address was known, and what the request only claimed.
    if (client.reading) {
      markClientAddressTrust(attributes, client.reading);
    }

    // The attack, when what the message names as the request does not hold it.
    if (payload && !holdsAttackMarker(url || target)) {
      attributes[WEB_ATTACK_PAYLOAD_ATTRIBUTE] = cutText(payload, 1000);
    }

    if (method) {
      attributes[SECURITY_REQUEST_ATTRIBUTES.method] = method;
    }

    if (isUrlLike(url)) {
      attributes[SECURITY_REQUEST_ATTRIBUTES.url] = cutText(url, 2000);
    }

    if (statusCode) {
      attributes[SECURITY_REQUEST_ATTRIBUTES.statusCode] = String(statusCode);
    }

    if (userAgent) {
      attributes[SECURITY_REQUEST_ATTRIBUTES.userAgent] = cutText(
        userAgent,
        1000,
      );
    }

    // Which of the sites behind HAProxy was asked (#11387): its line names no host.
    if (accessLog?.haproxy) {
      attributes[HAPROXY_FRONTEND_ATTRIBUTE] = accessLog.haproxy.frontend;
      attributes[HAPROXY_BACKEND_ATTRIBUTE] = accessLog.haproxy.backend;
      attributes[HAPROXY_SERVER_ATTRIBUTE] = accessLog.haproxy.server;
    }

    let statusName: string = "";

    if (statusCode) {
      statusName = statusCode >= 400 ? "Failure" : "Success";
    }

    const event: NormalizedSecurityEvent = buildLogSecurityEvent({
      line,
      format: SecurityLogFormat.WebAttack,
      classUid: WEB_HTTP_ACTIVITY_CLASS_UID,
      activityName: method,
      statusName,
      severity: sensitive
        ? severityForSensitiveFile(sensitive.answer)
        : severityForWebAttack(kind, outcome),
      message: buildWebAttackMessage({
        kind,
        method,
        target: url || target,
        statusCode,
        payload,
        isServed: sensitive?.answer === SensitiveFileAnswer.File,
      }),
      principalIp: client.ip,
      targetResource: cutText(target, 2000),
      attributes,
    });

    const requestOutcome: SecurityEventRequestOutcome | undefined = sensitive
      ? outcomeForSensitiveFile(sensitive.answer, outcome)
      : outcome;

    if (requestOutcome) {
      event.requestOutcome = requestOutcome;
    }

    return [event];
  }
}

/*
 * What a line's answer carried: what the access log records, else what the
 * line's own attributes say (#10912).
 */
function readLineResponse(
  accessLog: AccessLogRequest | null,
  fromAttributes: AccessLogRequest,
): { bodySize: number | null; contentType: string } {
  return {
    bodySize: accessLog?.bodySize ?? fromAttributes.bodySize ?? null,
    contentType: accessLog?.contentType || fromAttributes.contentType || "",
  };
}

/*
 * A SensitiveFile event's facts (#10912): the path as it is counted, what
 * the site answered, and what the answer carried when the source recorded
 * it - its body's size and its type - so a person reads why it was judged
 * so, and the store can compare it with what the same site answered other
 * paths (SensitiveFileAnswers).
 */
export function markSensitiveFileRequest(
  attributes: JSONObject,
  sensitive: SensitiveFileRequest,
  response: { bodySize: number | null; contentType: string },
): void {
  attributes[WEB_SENSITIVE_FILE_PATH_ATTRIBUTE] = sensitive.path;
  attributes[WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE] = sensitive.answer;

  // A refusal carried nothing the judgement reads.
  if (sensitive.answer === SensitiveFileAnswer.Refused) {
    return;
  }

  if (response.bodySize !== null) {
    attributes[SECURITY_REQUEST_ATTRIBUTES.responseBodySize] = String(
      response.bodySize,
    );
  }

  if (response.contentType) {
    attributes[SECURITY_REQUEST_ATTRIBUTES.responseContentType] =
      response.contentType;
  }
}

/*
 * How serious a request for a sensitive file is, by what the site sent
 * (#10912): the file itself is a leak - its secrets are the asker's now -
 * and Critical, as injected SQL that ran is; what is not yet decided reads
 * as any request that reached the app; everything else is a probe that
 * found nothing, as one turned away is.
 */
export function severityForSensitiveFile(
  answer: SensitiveFileAnswer,
): OcsfSeverity {
  switch (answer) {
    case SensitiveFileAnswer.File:
      return OcsfSeverity.Critical;
    case SensitiveFileAnswer.Unconfirmed:
      return OcsfSeverity.Medium;
    default:
      return OcsfSeverity.Low;
  }
}

/*
 * How far a request for a sensitive file got (#10912): one the site
 * answered with its own page, or with nothing, was turned away - the site
 * does not have the file - however its status reads, so a single-page
 * app's scanner never reads as getting through. Anything else is as its
 * status says.
 */
export function outcomeForSensitiveFile(
  answer: SensitiveFileAnswer,
  outcome: SecurityEventRequestOutcome | undefined,
): SecurityEventRequestOutcome | undefined {
  if (
    answer === SensitiveFileAnswer.OwnPage ||
    answer === SensitiveFileAnswer.Empty
  ) {
    return SecurityEventRequestOutcome.Rejected;
  }

  return outcome;
}
