import { readAddressText } from "../ClientAddressTrust";
import { readScrubbedAddress } from "../ScrubbedAddress";

/*
 * HAPROXY'S OWN HTTP LOG LINES (#11387).
 *
 * HAProxy writes each request in a layout of its own, not the common log
 * format's: its `option httplog` line puts the client's address and port
 * first, the status before the request, and the request last.
 *
 *   203.0.113.7:51234 [02/Dec/2026:15:51:47.120] www~ app/web1 0/0/1/12/13 404 162 - - ---- 3/3/0/0/0 0/0 "GET /.env HTTP/1.1"
 *
 * Read as a common log format line, its status was never found: that format
 * writes it after the request. So a request for a sensitive file was no
 * event, and an attack's severity never said what the site answered. Behind
 * the syslog header rsyslog writes into /var/log/haproxy.log, its client was
 * never found either, so the Rule Library's web rules, which count per
 * address, never fired on it.
 *
 * So the line HAProxy writes for `option httplog`, and for `option
 * httpslog`, which adds the connection's TLS after the request, is read as
 * what it is, with no format to give. Its fields have kept their places
 * since HAProxy 1.5:
 *
 *   %ci:%cp [%tr] %ft %b/%s %TR/%Tw/%Tc/%Tr/%Ta %ST %B %CC %CS %tsc %ac/%fc/%bc/%sc/%rc %sq/%bq %hr %hs %{+Q}r
 *
 * How a line is read, so that nothing a client sends can move a field:
 *
 *   - What HAProxy knows comes first, before anything a client writes: the
 *     client's address and port, the date, the frontend, the backend and
 *     the server, the timers, the status and the bytes. Each is read from
 *     the left, one word after another, and held to what HAProxy writes
 *     there; a line whose word is not is no line of this layout.
 *   - What a client writes comes after: the cookies HAProxy captured, the
 *     headers it captured, in braces, and the request, in quotes. HAProxy
 *     writes a quote in a header or in the request as #22, and a brace or a
 *     bar in a header as #7B, #7D and #7C, so the braces and the request's
 *     quotes are its own, and a space in a header ends nothing.
 *   - The request is the last field a quote can be in, so nothing after it
 *     may hold one. A captured cookie, which HAProxy writes as it was sent,
 *     can spell a request of its own; the real one then follows it, quotes
 *     and all, and the line is not read as HAProxy's.
 *   - HAProxy cuts a line at its log length, 1,024 characters unless its
 *     `log` line says more, so a long request - an injection's - is cut,
 *     its closing quote with it: the request then runs to the end of the
 *     line, and the client and the status, before it, are read as ever.
 *   - A syslog header may come first: a priority, a time, a host and a tag,
 *     as rsyslog writes them into a file, or a priority alone, as HAProxy
 *     writes to stdout. The line starts at its client's address, the word
 *     before the first bracket within the header's reach that holds
 *     HAProxy's date.
 *
 * A line in any other layout - HAProxy's tcplog, which records no request,
 * its CLF, which reads as the common log format it is, or a log-format of
 * one's own that moves these fields - is read as it always was, but for
 * its client: a line that starts with HAProxy's client and date names its
 * client there (readHaproxyLogClient), never in a word after the date.
 * Fields a log-format adds after the request are let be, unquoted.
 *
 * Read with indexOf and slices over bounded text, never a regular
 * expression with a repeat: these are lines anybody can write into a log.
 */

// Which site behind HAProxy a request was for: what each event made from its line says (#11387).
export const HAPROXY_FRONTEND_ATTRIBUTE: string = "haproxy.frontend_name";
export const HAPROXY_BACKEND_ATTRIBUTE: string = "haproxy.backend_name";
export const HAPROXY_SERVER_ATTRIBUTE: string = "haproxy.server_name";

/*
 * How an HAProxy line writes a refused or not-found answer: a 4xx status as
 * a word of its own, before the request. What the log scan asks the
 * database for beside a sensitive path's words (SECURITY_LOG_PREFILTER), as
 * it asks for REFUSED_STATUS_LOG_WORDS after a common log format line's
 * request. Loose on purpose: the line is read for its status exactly.
 */
export const HAPROXY_REFUSED_STATUS_WORDS: ReadonlyArray<string> = Array.from(
  { length: 100 },
  (_value: unknown, index: number): string => {
    return ` ${400 + index} `;
  },
);

/*
 * And the one answer to a request for a file that holds secrets that an
 * HAProxy line tells by itself: No Content. HAProxy counts the headers in
 * the bytes it logs, so no body's size is read from them, and what any
 * other 2xx carried is never decided (SensitiveFileAnswers): such a request
 * is no event, and its line need not leave the database.
 */
export const HAPROXY_NO_CONTENT_STATUS_WORDS: ReadonlyArray<string> = [" 204 "];

// How far into a line HAProxy's own may start: past a priority, a time, a host and a tag.
const MAX_HEADER_LENGTH: number = 512;

// The longest client field read: an IPv6 address and its port, or what a scrub rule left.
const MAX_CLIENT_LENGTH: number = 128;

// The longest name of a frontend, a backend or a server read.
const MAX_NAME_LENGTH: number = 255;

// The longest method read: the methods HTTP names are at most seven letters.
const MAX_METHOD_LENGTH: number = 32;

// HAProxy's date, as %tr and %t write it.
const REQUEST_DATE_SHAPE: string = "[00/Aaa/0000:00:00:00.000]";

/*
 * The words between the date and what follows them: %ft, %b/%s, the timers,
 * %ST, %B, %CC, %CS, %tsc, the connections and the queues.
 */
const WORDS_AFTER_DATE: number = 10;

// A request's frontend, backend and server, as HAProxy names them.
export interface HaproxyRoute {
  // The frontend that took the request, without the "~" HAProxy writes after one that took TLS.
  frontend: string;
  // The backend it was sent to.
  backend: string;
  // The server that answered, or what HAProxy writes when none did, such as "<NOSRV>".
  server: string;
}

export interface HaproxyLogLine extends HaproxyRoute {
  /*
   * The client field without its port, as written: an address, "unix" for
   * a connection to a UNIX socket, or what a scrub rule left of the address.
   */
  client: string;
  // The status HAProxy sent the client; 0 when it sent none (-1).
  status: number;
  // The request's method, as sent; "" when HAProxy could not read the request (<BADREQ>).
  method: string;
  // What it asked for: a path and its query, or a whole URL over HTTP/2; cut where HAProxy cut it.
  target: string;
}

function isDigit(character: string | undefined): boolean {
  return character !== undefined && character >= "0" && character <= "9";
}

function isLetter(character: string | undefined): boolean {
  return (
    character !== undefined &&
    ((character >= "a" && character <= "z") ||
      (character >= "A" && character <= "Z"))
  );
}

function holdsOnly(
  value: string,
  test: (character: string) => boolean,
): boolean {
  for (const character of value) {
    if (!test(character)) {
      return false;
    }
  }

  return true;
}

// A name HAProxy gives a frontend, a backend or a server: letters, digits and "-_.:".
function isName(value: string): boolean {
  return (
    value.length > 0 &&
    value.length <= MAX_NAME_LENGTH &&
    holdsOnly(value, (character: string): boolean => {
      return (
        isLetter(character) || isDigit(character) || "-_.:".includes(character)
      );
    })
  );
}

// A server's name, or what HAProxy writes where none answered: "<NOSRV>", "<STATS>", "<CACHE>".
function isServerName(value: string): boolean {
  if (value.startsWith("<") && value.endsWith(">")) {
    return isName(value.slice(1, -1));
  }

  return isName(value);
}

/*
 * A count or a time as HAProxy writes one: digits; "-1" for a stage the
 * request never reached; a "+" before a total `option logasap` logged
 * early, or before the retries of a request sent to another server.
 */
function isCount(value: string): boolean {
  const digits: string =
    value.startsWith("+") || value.startsWith("-") ? value.slice(1) : value;

  return digits.length > 0 && digits.length <= 20 && holdsOnly(digits, isDigit);
}

// `count` counts joined by "/": the timers, the connections, the queues.
function isCounts(value: string, count: number): boolean {
  const parts: Array<string> = value.split("/");

  return parts.length === count && parts.every(isCount);
}

// The state the session ended in, %tsc: four letters or dashes ("----", "PR--", "cD--").
function isTerminationState(value: string): boolean {
  return (
    value.length === 4 &&
    holdsOnly(value, (character: string): boolean => {
      return isLetter(character) || character === "-";
    })
  );
}

// Whether HAProxy's date, "[02/Dec/2026:15:51:47.120]", starts at `at`.
function isRequestDate(text: string, at: number): boolean {
  if (at + REQUEST_DATE_SHAPE.length > text.length) {
    return false;
  }

  for (let index: number = 0; index < REQUEST_DATE_SHAPE.length; index++) {
    const expected: string = REQUEST_DATE_SHAPE[index]!;
    const character: string = text[at + index]!;

    if (expected === "0") {
      if (!isDigit(character)) {
        return false;
      }
    } else if (expected === "A" || expected === "a") {
      if (!isLetter(character)) {
        return false;
      }
    } else if (character !== expected) {
      return false;
    }
  }

  return true;
}

/*
 * Where HAProxy's date opens, at the first bracket within the header's
 * reach that holds one after a space; -1 when none does. A tag's
 * "haproxy[14389]:" and RFC 5424's structured data are passed over.
 */
function findRequestDate(text: string): number {
  for (
    let open: number = text.indexOf("[");
    open !== -1 && open <= MAX_HEADER_LENGTH + MAX_CLIENT_LENGTH;
    open = text.indexOf("[", open + 1)
  ) {
    if (open > 0 && text[open - 1] === " " && isRequestDate(text, open)) {
      return open;
    }
  }

  return -1;
}

/*
 * The client field's address, without its port: the word before the date,
 * past a syslog priority written against it ("<134>203.0.113.7:51234", as
 * HAProxy writes to stdout in its short format). The port is after the last
 * colon - HAProxy writes an IPv6 address unbracketed, "2001:db8::7:51234" -
 * and the address must be one, "unix", or what a scrub rule left of one.
 * Null for any other word.
 */
function readClient(text: string, date: number): string | null {
  const end: number = date - 1;
  const start: number = end > 0 ? text.lastIndexOf(" ", end - 1) + 1 : 0;
  let field: string = text.slice(start, end);

  if (field.startsWith("<")) {
    const close: number = field.indexOf(">");
    const priority: string = close === -1 ? "" : field.slice(1, close);

    if (!priority || priority.length > 3 || !holdsOnly(priority, isDigit)) {
      return null;
    }

    field = field.slice(close + 1);
  }

  if (!field || field.length > MAX_CLIENT_LENGTH) {
    return null;
  }

  const colon: number = field.lastIndexOf(":");
  const port: string = colon === -1 ? "" : field.slice(colon + 1);

  if (colon <= 0 || !port || port.length > 5 || !holdsOnly(port, isDigit)) {
    return null;
  }

  const client: string = field.slice(0, colon);

  if (
    client === "unix" ||
    readAddressText(client) ||
    readScrubbedAddress(client)
  ) {
    return client;
  }

  return null;
}

// The status HAProxy sent: three digits, or -1 for none (0). Null for anything else.
function readStatus(value: string): number | null {
  if (value === "-1") {
    return 0;
  }

  if (value.length !== 3 || !holdsOnly(value, isDigit)) {
    return null;
  }

  const status: number = Number(value);

  return status >= 100 && status <= 599 ? status : 0;
}

/*
 * The request line's method and what it asked for. A method is a word of
 * letters, as HAProxy took it; anything else - HAProxy's "<BADREQ>" for a
 * request it could not read - is no request. What it asked for runs from
 * the first space to the last, or, in a request HAProxy cut before its
 * protocol, to the end.
 */
function readRequest(request: string): { method: string; target: string } {
  const firstSpace: number = request.indexOf(" ");
  const method: string =
    firstSpace === -1 ? request : request.slice(0, firstSpace);

  if (
    !method ||
    method.length > MAX_METHOD_LENGTH ||
    !holdsOnly(method, isLetter)
  ) {
    return { method: "", target: "" };
  }

  if (firstSpace === -1) {
    return { method, target: "" };
  }

  const lastSpace: number = request.lastIndexOf(" ");

  return {
    method,
    target:
      lastSpace > firstSpace
        ? request.slice(firstSpace + 1, lastSpace)
        : request.slice(firstSpace + 1),
  };
}

/*
 * The client field of a line that starts as HAProxy writes one, past any
 * syslog header - its client's address and port, then its date - whatever
 * follows: the address, "unix" or what a scrub rule left, without the
 * port. Null for a line that does not start so.
 *
 * What a line whose other fields are not read as HAProxy's (a log-format
 * of one's own, a captured cookie that spells fields of its own) names as
 * its client: HAProxy wrote this word before anything a client sends.
 */
export function readHaproxyLogClient(text: string): string | null {
  const date: number = findRequestDate(text);

  return date === -1 ? null : readClient(text, date);
}

/*
 * An HAProxy HTTP log line's fields (`option httplog`, `option httpslog`),
 * behind any syslog header; null for a line in any other layout.
 */
export function readHaproxyLogLine(text: string): HaproxyLogLine | null {
  const date: number = findRequestDate(text);

  if (date === -1) {
    return null;
  }

  const client: string | null = readClient(text, date);

  if (client === null) {
    return null;
  }

  let position: number = date + REQUEST_DATE_SHAPE.length;

  if (text[position] !== " ") {
    return null;
  }

  position++;

  // Each word after the date, one space after each.
  const words: Array<string> = [];

  while (words.length < WORDS_AFTER_DATE) {
    const end: number = text.indexOf(" ", position);

    if (end === -1 || end === position) {
      return null;
    }

    words.push(text.slice(position, end));
    position = end + 1;
  }

  const frontendField: string = words[0]!;
  const route: string = words[1]!;
  const slash: number = route.indexOf("/");
  const frontend: string = frontendField.endsWith("~")
    ? frontendField.slice(0, -1)
    : frontendField;
  const backend: string = slash === -1 ? "" : route.slice(0, slash);
  const server: string = slash === -1 ? "" : route.slice(slash + 1);
  const status: number | null = readStatus(words[3]!);

  if (
    !isName(frontend) ||
    !isName(backend) ||
    !isServerName(server) ||
    !isCounts(words[2]!, 5) ||
    status === null ||
    !isCount(words[4]!) ||
    !isTerminationState(words[7]!) ||
    !isCounts(words[8]!, 5) ||
    !isCounts(words[9]!, 2)
  ) {
    return null;
  }

  /*
   * The headers HAProxy captured, request's then response's, each in
   * braces: none of a header's own braces or quotes is written bare.
   */
  for (let capture: number = 0; capture < 2; capture++) {
    if (text[position] !== "{") {
      break;
    }

    const close: number = text.indexOf("}", position + 1);

    if (close === -1 || text[close + 1] !== " ") {
      return null;
    }

    const captured: string = text.slice(position + 1, close);

    if (captured.indexOf("{") !== -1 || captured.indexOf('"') !== -1) {
      return null;
    }

    position = close + 2;
  }

  if (text[position] !== '"') {
    return null;
  }

  /*
   * The request, to its closing quote - or, where HAProxy cut the line
   * before it, to the end. After it, nothing may hold a quote.
   */
  const close: number = text.indexOf('"', position + 1);
  const request: string =
    close === -1 ? text.slice(position + 1) : text.slice(position + 1, close);

  if (close !== -1) {
    const rest: string = text.slice(close + 1);

    if (rest && (rest[0] !== " " || rest.indexOf('"') !== -1)) {
      return null;
    }
  }

  return {
    client,
    frontend,
    backend,
    server,
    status,
    ...readRequest(request),
  };
}
