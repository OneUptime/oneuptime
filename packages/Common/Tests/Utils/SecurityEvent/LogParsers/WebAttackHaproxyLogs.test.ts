import { describe, expect, test } from "@jest/globals";
import {
  DETECTION_RULE_LIBRARY,
  DetectionRuleLibraryEntry,
} from "../../../../Types/SecurityEvent/DetectionRuleLibrary";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import OcsfSeverity from "../../../../Types/SecurityEvent/OcsfSeverity";
import SecurityEventRequestOutcome, {
  SECURITY_REQUEST_ATTRIBUTES,
} from "../../../../Types/SecurityEvent/SecurityEventRequestOutcome";
import { SecurityLogLineCheckResult } from "../../../../Types/SecurityEvent/SecurityLogLineCheck";
import SigmaRule from "../../../../Types/SecurityEvent/SigmaRule";
import ScrubHashToken from "../../../../Server/Utils/Telemetry/ScrubHashToken";
import NetworkAddressBlockUtil from "../../../../Utils/NetworkTraffic/NetworkAddressBlock";
import {
  ClientAddressTrust,
  TrustedProxies,
  readClientAddressTrust,
} from "../../../../Utils/SecurityEvent/ClientAddressTrust";
import {
  AccessLogFormat,
  KNOWN_ACCESS_LOG_FORMATS,
  KnownAccessLogFormat,
  readAccessLogFormat,
} from "../../../../Utils/SecurityEvent/LogParsers/AccessLogFormat";
import {
  HAPROXY_BACKEND_ATTRIBUTE,
  HAPROXY_FRONTEND_ATTRIBUTE,
  HAPROXY_SERVER_ATTRIBUTE,
  readHaproxyLogClient,
} from "../../../../Utils/SecurityEvent/LogParsers/HaproxyLogFormat";
import SecurityLogParser, {
  matchesSecurityLogPrefilter,
} from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogParser";
import { MAX_TEXT_LINE_LENGTH } from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogLine";
import {
  AccessLogRequest,
  WEB_ATTACK_KIND_ATTRIBUTE,
  WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE,
  WEB_SENSITIVE_FILE_PATH_ATTRIBUTE,
  WebAttackKind,
  readCommonLogFormat,
  readHaproxyAccessLog,
} from "../../../../Utils/SecurityEvent/LogParsers/WebAttackLogParser";
import {
  HiddenClientAddress,
  ScrubbedAddressKind,
  ScrubbedAddressPlace,
  readHiddenClientAddress,
} from "../../../../Utils/SecurityEvent/ScrubbedAddress";
import { checkSecurityLogLines } from "../../../../Utils/SecurityEvent/SecurityLogLineCheck";
import { judgeSensitiveFileAnswers } from "../../../../Utils/SecurityEvent/SensitiveFileAnswers";
import { SensitiveFileAnswer } from "../../../../Utils/SecurityEvent/SensitiveFileProbe";
import SigmaRuleParser from "../../../../Utils/SecurityEvent/Sigma/SigmaRuleParser";
import { NO_TRUSTED_PROXY_SOURCES } from "../../../../Utils/SecurityEvent/TrustedProxySources";
import {
  IPV4_ADDRESS_MASK,
  IPV6_ADDRESS_MASK,
} from "../../../../Utils/Telemetry/ScrubIpAddress";
import {
  HAPROXY_LINES,
  RSYSLOG_HEADER,
  haproxyLine,
} from "./HaproxyLogFixtures";
import { logLine } from "./LogParserFixtures";
import { sigmaRuleMatchesEvent } from "./SigmaTestMatcher";

/*
 * #11387: ATTACKS IN HAPROXY'S OWN ACCESS LOG LINES.
 *
 * A self-hosted install read millions of HAProxy lines from its hosts and
 * found next to nothing. An `option httplog` line puts its status before
 * its request, so no line ever said what the site answered; behind the
 * syslog header rsyslog writes into /var/log/haproxy.log, no line named its
 * client either, so the Rule Library's web rules - Path traversal attempts,
 * SQL injection attempts, Scanning for sensitive files - which count per
 * address, never fired; and a request for /.env, with no status read, was
 * no event at all.
 *
 * Now a line HAProxy wrote is read as what it is, with no format to give:
 * the client from its own field, the status, the request, and which
 * frontend, backend and server it went through. The log scan asks the
 * database for the lines that make events, the rules fire, and Check a log
 * line reads a pasted line the same way. Nothing a client sends - a cookie
 * HAProxy captured, a header, the request - names the client.
 */

const CLIENT: string = "203.0.113.7";
// An address an attacker wants blamed: someone else's.
const INNOCENT: string = "192.0.2.44";

function parse(
  body: string,
  trustedProxies?: TrustedProxies | undefined,
): Array<NormalizedSecurityEvent> {
  return SecurityLogParser.parse({ ...logLine(body), trustedProxies });
}

function parseOne(
  body: string,
  trustedProxies?: TrustedProxies | undefined,
): NormalizedSecurityEvent {
  const events: Array<NormalizedSecurityEvent> = parse(body, trustedProxies);

  expect(events).toHaveLength(1);

  return events[0]!;
}

function attribute(event: NormalizedSecurityEvent, key: string): unknown {
  return event.attributes[key];
}

/*
 * The formats a project behind HAProxy gives for the nginx servers behind
 * it: nginx's and ingress-nginx's own, and one with X-Forwarded-For before
 * the request's duration (#11048).
 */
const WEB_SERVER_FORMATS: Array<[string, string]> = [
  ...KNOWN_ACCESS_LOG_FORMATS.map(
    (format: KnownAccessLogFormat): [string, string] => {
      return [format.name, format.text];
    },
  ),
  [
    "a format with X-Forwarded-For before the request's duration",
    `log_format timed '$remote_addr - $remote_user [$time_local] "$request" '
                 '$status $body_bytes_sent "$http_referer" '
                 '"$http_user_agent" "$http_x_forwarded_for" $request_time';`,
  ],
];

function formatOf(text: string): AccessLogFormat {
  const format: AccessLogFormat | null = readAccessLogFormat(text).format;

  expect(format).not.toBeNull();

  return format!;
}

function ruleTitled(title: string): SigmaRule {
  const entry: DetectionRuleLibraryEntry | undefined =
    DETECTION_RULE_LIBRARY.find(
      (candidate: DetectionRuleLibraryEntry): boolean => {
        return candidate.title === title;
      },
    );

  expect(entry).toBeDefined();

  return SigmaRuleParser.parse(entry!.sigmaRuleYaml);
}

describe("the issue's lines, as rsyslog writes them into /var/log/haproxy.log", () => {
  test("a path traversal names its client, what HAProxy answered and where it went", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.pathTraversal,
    );

    expect(event.principalIp).toBe(CLIENT);
    expect(event.message).toBe(
      "Path traversal attempt: GET /static/../../etc/passwd → 404",
    );
    expect(event.targetResource).toBe("/static/../../etc/passwd");
    expect(attribute(event, WEB_ATTACK_KIND_ATTRIBUTE)).toBe(
      WebAttackKind.PathTraversal,
    );
    expect(attribute(event, SECURITY_REQUEST_ATTRIBUTES.method)).toBe("GET");
    expect(attribute(event, SECURITY_REQUEST_ATTRIBUTES.url)).toBe(
      "/static/../../etc/passwd",
    );
    expect(attribute(event, SECURITY_REQUEST_ATTRIBUTES.statusCode)).toBe(
      "404",
    );
    expect(attribute(event, HAPROXY_FRONTEND_ATTRIBUTE)).toBe("www");
    expect(attribute(event, HAPROXY_BACKEND_ATTRIBUTE)).toBe("app");
    expect(attribute(event, HAPROXY_SERVER_ATTRIBUTE)).toBe("web1");
    expect(readClientAddressTrust(event)).toBe(ClientAddressTrust.Peer);
    expect(event.observables).toContain(CLIENT);
  });

  test("what the site answered says how bad it was: refused is Low, served is Medium, broken is High", () => {
    const cases: Array<[string, OcsfSeverity, SecurityEventRequestOutcome]> = [
      [
        HAPROXY_LINES.pathTraversal,
        OcsfSeverity.Low,
        SecurityEventRequestOutcome.Rejected,
      ],
      [
        HAPROXY_LINES.sqlInjectionServed,
        OcsfSeverity.Medium,
        SecurityEventRequestOutcome.ReachedApp,
      ],
      [
        HAPROXY_LINES.sqlInjectionErrored,
        OcsfSeverity.High,
        SecurityEventRequestOutcome.Errored,
      ],
    ];

    for (const [line, severity, outcome] of cases) {
      const event: NormalizedSecurityEvent = parseOne(line);

      expect([event.severityName, event.requestOutcome]).toEqual([
        severity,
        outcome,
      ]);
      expect(event.principalIp).toBe(CLIENT);
    }
  });

  test("a Log4Shell lookup HAProxy refused is High all the same", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.log4ShellInUrl,
    );

    expect(attribute(event, WEB_ATTACK_KIND_ATTRIBUTE)).toBe(
      WebAttackKind.Log4Shell,
    );
    expect(event.severityName).toBe(OcsfSeverity.High);
    expect(event.requestOutcome).toBe(SecurityEventRequestOutcome.Rejected);
  });

  test("an injection HAProxy cut at its log's length is still found, with its client and status", () => {
    const event: NormalizedSecurityEvent = parseOne(HAPROXY_LINES.cutInjection);

    expect(attribute(event, WEB_ATTACK_KIND_ATTRIBUTE)).toBe(
      WebAttackKind.SqlInjection,
    );
    expect(event.principalIp).toBe(CLIENT);
    expect(attribute(event, SECURITY_REQUEST_ATTRIBUTES.statusCode)).toBe(
      "200",
    );
  });

  test("a request nobody attacked is no event", () => {
    expect(parse(HAPROXY_LINES.healthCheck)).toEqual([]);
    expect(parse(HAPROXY_LINES.manualExample)).toEqual([]);
  });

  test("a frontend that took TLS, and a request HAProxy denied itself, are named as HAProxy names them", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.sensitiveFileDenied,
    );

    expect(attribute(event, HAPROXY_BACKEND_ATTRIBUTE)).toBe("www");
    expect(attribute(event, HAPROXY_SERVER_ATTRIBUTE)).toBe("<NOSRV>");
    expect(
      attribute(
        parseOne(HAPROXY_LINES.pathTraversal),
        HAPROXY_FRONTEND_ATTRIBUTE,
      ),
    ).toBe("www");
  });
});

describe("requests for sensitive files", () => {
  test("a /.env HAProxy's site has not is a refused probe, from its client", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.sensitiveFileRefused,
    );

    expect(event.message).toBe("Request for a sensitive file: GET /.env → 404");
    expect(event.principalIp).toBe(CLIENT);
    expect(attribute(event, WEB_SENSITIVE_FILE_PATH_ATTRIBUTE)).toBe("/.env");
    expect(attribute(event, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE)).toBe(
      SensitiveFileAnswer.Refused,
    );
    expect(event.severityName).toBe(OcsfSeverity.Low);
    expect(event.requestOutcome).toBe(SecurityEventRequestOutcome.Rejected);
  });

  test("a deny rule's 403 for /.git/config is one too", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.sensitiveFileDenied,
    );

    expect(attribute(event, WEB_SENSITIVE_FILE_PATH_ATTRIBUTE)).toBe("/.git");
    expect(attribute(event, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE)).toBe(
      SensitiveFileAnswer.Refused,
    );
  });

  test("No Content for /.env sent nothing", () => {
    const event: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.sensitiveFileNoContent,
    );

    expect(attribute(event, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE)).toBe(
      SensitiveFileAnswer.Empty,
    );
    expect(event.severityName).toBe(OcsfSeverity.Low);
  });

  /*
   * HAProxy counts the headers in the bytes it logs, so a 200 for /.env
   * says nothing of what was sent: an empty answer and the file look the
   * same. It is never said to be the file - never a Critical "Sensitive
   * file served" a site's empty answer would raise - even beside a 404 for
   * another path, which would make a common log format line's size the
   * file's.
   */
  test("a 200 for /.env is never said to be the file: HAProxy's bytes count its headers", () => {
    const served: NormalizedSecurityEvent = parseOne(
      HAPROXY_LINES.sensitiveFileServed,
    );

    expect(attribute(served, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE)).toBe(
      SensitiveFileAnswer.Unconfirmed,
    );

    const kept: Array<NormalizedSecurityEvent> = judgeSensitiveFileAnswers([
      served,
      parseOne(HAPROXY_LINES.sensitiveFileDenied),
      parseOne(
        `${RSYSLOG_HEADER}${haproxyLine({ request: '"GET /.git/config HTTP/1.1"' })}`,
      ),
    ]);

    expect(
      kept.map((event: NormalizedSecurityEvent): unknown => {
        return attribute(event, WEB_SENSITIVE_FILE_ANSWER_ATTRIBUTE);
      }),
    ).toEqual([SensitiveFileAnswer.Refused, SensitiveFileAnswer.Refused]);
  });

  test("a WordPress site's own admin page, which it serves, is no event", () => {
    expect(parse(HAPROXY_LINES.ownAdminPageServed)).toEqual([]);
  });
});

describe("the Rule Library's web rules fire on HAProxy's lines", () => {
  const MATCHES: Array<[string, string]> = [
    ["Path traversal attempts", HAPROXY_LINES.pathTraversal],
    ["SQL injection attempts", HAPROXY_LINES.sqlInjectionServed],
    ["SQL injection attempts", HAPROXY_LINES.cutInjection],
    ["Log4Shell exploit attempt", HAPROXY_LINES.log4ShellInUrl],
    ["Scanning for sensitive files", HAPROXY_LINES.sensitiveFileRefused],
    ["Scanning for sensitive files", HAPROXY_LINES.sensitiveFileDenied],
  ];

  test.each(MATCHES)(
    "%s, on an event with the client it counts by",
    (title: string, line: string) => {
      const event: NormalizedSecurityEvent = parseOne(line);

      expect(sigmaRuleMatchesEvent(ruleTitled(title), event)).toBe(true);
      // The rules count per address: an event with none is left out (#10415).
      expect(event.principalIp).toBe(CLIENT);
    },
  );

  test("Sensitive file served never fires on HAProxy's 200 for /.env", () => {
    const kept: Array<NormalizedSecurityEvent> = judgeSensitiveFileAnswers(
      parse(HAPROXY_LINES.sensitiveFileServed),
    );
    const rule: SigmaRule = ruleTitled("Sensitive file served");

    expect(
      kept.some((event: NormalizedSecurityEvent): boolean => {
        return sigmaRuleMatchesEvent(rule, event);
      }),
    ).toBe(false);
  });
});

describe("the log scan asks the database for HAProxy's lines", () => {
  const EVENT_LINES: Array<[string, string]> = [
    ["a path traversal", HAPROXY_LINES.pathTraversal],
    ["a SQL injection served", HAPROXY_LINES.sqlInjectionServed],
    ["a SQL injection that broke the app", HAPROXY_LINES.sqlInjectionErrored],
    ["a Log4Shell lookup", HAPROXY_LINES.log4ShellInUrl],
    ["an injection HAProxy cut", HAPROXY_LINES.cutInjection],
    ["a /.env the site has not", HAPROXY_LINES.sensitiveFileRefused],
    ["a deny rule's 403", HAPROXY_LINES.sensitiveFileDenied],
    ["No Content for /.env", HAPROXY_LINES.sensitiveFileNoContent],
    ["option httpslog", HAPROXY_LINES.httpslog],
  ];

  test.each(EVENT_LINES)(
    "%s: a line that makes an event is one it asks for",
    (_name: string, line: string) => {
      const kept: Array<NormalizedSecurityEvent> = judgeSensitiveFileAnswers(
        parse(line),
      );

      expect(kept).toHaveLength(1);
      expect(matchesSecurityLogPrefilter(line)).toBe(true);
    },
  );

  test("every refused status, for every sensitive path's request, is asked for", () => {
    for (let status: number = 400; status <= 499; status++) {
      const line: string = `${RSYSLOG_HEADER}${haproxyLine({ status: String(status) })}`;
      const kept: Array<NormalizedSecurityEvent> = judgeSensitiveFileAnswers(
        parse(line),
      );

      expect([status, kept.length, matchesSecurityLogPrefilter(line)]).toEqual([
        status,
        1,
        true,
      ]);
    }
  });

  test("a line that can make no event is not fetched: a 200 for /.env nothing can judge, a health check", () => {
    expect(matchesSecurityLogPrefilter(HAPROXY_LINES.sensitiveFileServed)).toBe(
      false,
    );
    expect(matchesSecurityLogPrefilter(HAPROXY_LINES.healthCheck)).toBe(false);
  });

  /*
   * The scan's words are loose, as words are: a byte count or a timer that
   * reads as a refused status fetches a line, and the line is then read
   * for the status it has.
   */
  test("a byte count that reads as a refused status fetches a 200, which is still read as the 200 it is", () => {
    const line: string = `${RSYSLOG_HEADER}${haproxyLine({ status: "200", bytes: "412" })}`;

    expect(matchesSecurityLogPrefilter(line)).toBe(true);
    expect(judgeSensitiveFileAnswers(parse(line))).toEqual([]);
  });
});

describe("the client is the one HAProxy names, and nobody else", () => {
  test("an IPv6 client, which HAProxy writes unbracketed, its port after it", () => {
    expect(
      parseOne(haproxyLine({ client: "2001:db8::7:51234" })).principalIp,
    ).toBe("2001:db8::7");
  });

  test("an IPv4 client on an IPv6 listener is its IPv4 address", () => {
    expect(
      parseOne(haproxyLine({ client: "::ffff:198.51.100.9:51234" }))
        .principalIp,
    ).toBe("198.51.100.9");
  });

  test("HAProxy's short format to stdout, a priority against the client", () => {
    expect(parseOne(`<134>${haproxyLine()}`).principalIp).toBe(CLIENT);
  });

  test("a connection to a UNIX socket names no client: not a label in a captured header, nor one in the request", () => {
    const event: NormalizedSecurityEvent = parseOne(
      `${RSYSLOG_HEADER}${haproxyLine({
        client: "unix:1",
        captures: `{client=${INNOCENT}} {client: ${INNOCENT}} `,
        request: `"GET /../../etc/passwd?client=${INNOCENT} HTTP/1.1"`,
      })}`,
    );

    expect(event.principalIp).toBe("");
    expect(event.observables).not.toContain(INNOCENT);
  });

  test("a captured header that names an address never names the client", () => {
    const event: NormalizedSecurityEvent = parseOne(
      haproxyLine({ captures: `{${INNOCENT}|client=${INNOCENT}} ` }),
    );

    expect(event.principalIp).toBe(CLIENT);
  });

  /*
   * A captured cookie is written as sent, spaces, quotes and all. One that
   * spells fields of its own makes the line none HAProxy's reading takes
   * whole; the line is read as it always was, but its client is still the
   * one HAProxy wrote before its date - never the address the cookie spells
   * in a common log format line's place, nor a label in it.
   */
  const HOSTILE_COOKIES: Array<[string, string, string]> = [
    [
      "a request of its own",
      'a=b - ---- 1/1/1/1/0 0/0 "GET / HTTP/1.1" -',
      '"GET /../../etc/passwd HTTP/1.1"',
    ],
    [
      "a common log format line blaming someone else",
      `x= ${INNOCENT} - - [x] "GET /../../etc/passwd HTTP/1.1" 404 1 "-" "-" -`,
      '"GET / HTTP/1.1"',
    ],
    [
      "a label, after a quote no reader takes for a request",
      `a="x client=${INNOCENT} -`,
      '"GET /../../etc/passwd HTTP/1.1"',
    ],
    [
      "an X-Forwarded-For at the end of a combined line",
      `a=b "GET / HTTP/1.1" 200 1 "-" "curl" "${INNOCENT}" -`,
      '"GET /../../etc/passwd HTTP/1.1"',
    ],
  ];

  test.each(HOSTILE_COOKIES)(
    "a captured cookie that spells %s",
    (_name: string, cookies: string, request: string) => {
      for (const header of ["", RSYSLOG_HEADER]) {
        const line: string = `${header}${haproxyLine({ cookies, request })}`;
        const trusting: TrustedProxies = {
          blocks: [NetworkAddressBlockUtil.parse(`${CLIENT}/32`)!],
          readsAccessLogForwardedFor: true,
        };
        // With a format given for the web servers behind HAProxy, too.
        const trustingWithFormats: Array<TrustedProxies> =
          WEB_SERVER_FORMATS.map(
            ([, format]: [string, string]): TrustedProxies => {
              return { ...trusting, accessLogFormat: formatOf(format) };
            },
          );

        for (const trustedProxies of [
          undefined,
          trusting,
          ...trustingWithFormats,
        ]) {
          const events: Array<NormalizedSecurityEvent> = parse(
            line,
            trustedProxies,
          );

          expect(events.length).toBeGreaterThan(0);

          for (const event of events) {
            expect([header, event.principalIp]).not.toEqual([header, INNOCENT]);
            expect(event.observables).not.toContain(INNOCENT);
          }
        }

        expect(parse(line)[0]!.principalIp).toBe(CLIENT);
      }
    },
  );

  test("a line HAProxy's reading passes over names HAProxy's client to the common log format's reading", () => {
    const line: string = `${RSYSLOG_HEADER}${haproxyLine({
      cookies: `x= ${INNOCENT} - - [x] "GET /../../etc/passwd HTTP/1.1" 404 1 "-" "-" -`,
    })}`;
    const read: AccessLogRequest | null = readCommonLogFormat(line);

    expect(readHaproxyAccessLog(line)).toBeNull();
    expect(read?.clientIp).toBe(CLIENT);
    expect(read?.isClientFieldOnly).toBe(true);
    expect(read?.trailingForwardedFor).toBeUndefined();
  });

  test("a line longer than is read, cut before its request ends, still names HAProxy's client", () => {
    const line: string = `${RSYSLOG_HEADER}${haproxyLine({
      request: `"GET /../../etc/passwd?${"a".repeat(MAX_TEXT_LINE_LENGTH)} HTTP/1.1"`,
    })}`;

    expect(parseOne(line).principalIp).toBe(CLIENT);
  });

  test("a common log format line keeps the client it always had", () => {
    expect(readHaproxyLogClient(HAPROXY_LINES.clf)).toBeNull();
    expect(parseOne(HAPROXY_LINES.clf).principalIp).toBe(CLIENT);
    expect(
      parseOne(
        `Nov 20 10:00:00 lb-1 nginx: ${CLIENT} - - [20/Nov/2026:10:00:00 +0000] "GET /.env HTTP/1.1" 404 0 "-" "zgrab"`,
      ).principalIp,
    ).toBe(CLIENT);
  });
});

describe("an HAProxy line's client is trusted as an access log's first field is", () => {
  const CLIENTS: Array<string> = [
    CLIENT,
    "10.0.0.5",
    "2001:db8::7",
    "104.16.1.1",
  ];

  // The same request, as nginx's combined format writes it.
  function combinedLine(client: string): string {
    return `${client} - - [02/Dec/2026:15:51:47 +0000] "GET /static/../../etc/passwd HTTP/1.1" 404 162 "-" "-"`;
  }

  test.each(CLIENTS)(
    "%s, trusted or not, is read the same",
    (client: string) => {
      const trusting: TrustedProxies = {
        blocks: [NetworkAddressBlockUtil.parse("104.16.0.0/13")!],
      };

      for (const trustedProxies of [undefined, trusting]) {
        const haproxy: NormalizedSecurityEvent = parseOne(
          `${RSYSLOG_HEADER}${haproxyLine({
            client: `${client}:51234`,
            request: '"GET /static/../../etc/passwd HTTP/1.1"',
          })}`,
          trustedProxies,
        );
        const combined: NormalizedSecurityEvent = parseOne(
          combinedLine(client),
          trustedProxies,
        );

        expect([haproxy.principalIp, readClientAddressTrust(haproxy)]).toEqual([
          combined.principalIp,
          readClientAddressTrust(combined),
        ]);
      }
    },
  );
});

describe("a client address a scrub rule hid", () => {
  const SCRUBBED: ReadonlyArray<[string, ScrubbedAddressKind]> = [
    ["[REDACTED]", ScrubbedAddressKind.Redacted],
    [IPV4_ADDRESS_MASK, ScrubbedAddressKind.Masked],
    [IPV6_ADDRESS_MASK, ScrubbedAddressKind.Masked],
    [
      ScrubHashToken.ofIpAddress({
        projectId: "0192f1a0-0000-7000-8000-00000000a0a1",
        address: CLIENT,
      }),
      ScrubbedAddressKind.Hashed,
    ],
  ];

  test.each(SCRUBBED)(
    "%s: the event names no address, and says a rule hid it in the line",
    (scrubbed: string, kind: ScrubbedAddressKind) => {
      for (const header of ["", RSYSLOG_HEADER]) {
        const event: NormalizedSecurityEvent = parseOne(
          `${header}${haproxyLine({ client: `${scrubbed}:51234` })}`,
        );
        const hidden: HiddenClientAddress | null =
          readHiddenClientAddress(event);

        expect(event.principalIp).toBe("");
        expect(hidden).not.toBeNull();
        expect({
          kind: hidden!.kind,
          value: hidden!.value,
          place: hidden!.place,
        }).toEqual({
          kind,
          value: scrubbed,
          place: ScrubbedAddressPlace.LogBody,
        });
      }
    },
  );

  test("and no label in what a client sent takes its place", () => {
    const event: NormalizedSecurityEvent = parseOne(
      haproxyLine({
        client: "[REDACTED]:51234",
        captures: `{client=${INNOCENT}} `,
      }),
    );

    expect(event.principalIp).toBe("");
    expect(event.observables).not.toContain(INNOCENT);
  });
});

describe("a Log Format given for the web servers behind HAProxy", () => {
  /*
   * Log Format is nginx's: a project with nginx behind HAProxy gives
   * nginx's format and keeps it. HAProxy's lines are no lines of it, so
   * each is read as HAProxy's, as if no format were given.
   */
  const ATTACKS: Array<string> = [
    HAPROXY_LINES.pathTraversal,
    HAPROXY_LINES.sqlInjectionErrored,
    HAPROXY_LINES.log4ShellInUrl,
    HAPROXY_LINES.sensitiveFileRefused,
    HAPROXY_LINES.sensitiveFileNoContent,
    HAPROXY_LINES.httpslog,
    HAPROXY_LINES.cutInjection,
  ];

  function readingOf(
    line: string,
    trustedProxies?: TrustedProxies | undefined,
  ): Array<Array<unknown>> {
    return parse(line, trustedProxies).map(
      (event: NormalizedSecurityEvent): Array<unknown> => {
        return [
          event.message,
          event.principalIp,
          event.severityName,
          readClientAddressTrust(event),
          attribute(event, SECURITY_REQUEST_ATTRIBUTES.statusCode),
          attribute(event, HAPROXY_FRONTEND_ATTRIBUTE),
          attribute(event, HAPROXY_BACKEND_ATTRIBUTE),
          attribute(event, HAPROXY_SERVER_ATTRIBUTE),
        ];
      },
    );
  }

  test.each(WEB_SERVER_FORMATS)(
    "%s leaves HAProxy's lines as they are",
    (_name: string, format: string) => {
      for (const line of ATTACKS) {
        const asIs: Array<Array<unknown>> = readingOf(line);

        expect(asIs.length).toBeGreaterThan(0);

        for (const readsAccessLogForwardedFor of [false, true]) {
          expect(
            readingOf(line, {
              blocks: [],
              readsAccessLogForwardedFor,
              accessLogFormat: formatOf(format),
            }),
          ).toEqual(asIs);
        }
      }
    },
  );

  test.each(WEB_SERVER_FORMATS)(
    "%s leaves HAProxy's client its own, behind a proxy the project trusts",
    (_name: string, format: string) => {
      const event: NormalizedSecurityEvent = parseOne(
        HAPROXY_LINES.pathTraversal,
        {
          blocks: [NetworkAddressBlockUtil.parse(`${CLIENT}/32`)!],
          readsAccessLogForwardedFor: true,
          accessLogFormat: formatOf(format),
        },
      );

      expect(event.principalIp).toBe(CLIENT);
      expect(event.message).toBe(
        "Path traversal attempt: GET /static/../../etc/passwd → 404",
      );
    },
  );
});

describe("Check a log line reads a pasted HAProxy log as the scan does", () => {
  test("lines pasted from /var/log/haproxy.log each make the event the scan stores", () => {
    const pasted: string = [
      HAPROXY_LINES.pathTraversal,
      HAPROXY_LINES.healthCheck,
      HAPROXY_LINES.sensitiveFileRefused,
      HAPROXY_LINES.sensitiveFileServed,
      HAPROXY_LINES.sqlInjectionErrored,
    ].join("\n");
    const result: SecurityLogLineCheckResult = checkSecurityLogLines({
      text: pasted,
      sources: NO_TRUSTED_PROXY_SOURCES,
      now: new Date("2026-12-02T16:00:00.000Z"),
    });

    expect(
      result.events.map((event: NormalizedSecurityEvent): Array<unknown> => {
        return [event.message, event.principalIp, event.severityName];
      }),
    ).toEqual([
      [
        "Path traversal attempt: GET /static/../../etc/passwd → 404",
        CLIENT,
        OcsfSeverity.Low,
      ],
      [
        "Request for a sensitive file: GET /.env → 404",
        CLIENT,
        OcsfSeverity.Low,
      ],
      [
        "SQL injection attempt: POST /search?q=1%27+union+select+password+from+users → 500",
        CLIENT,
        OcsfSeverity.High,
      ],
    ]);
  });
});
