import { describe, expect, test } from "@jest/globals";
import {
  HAPROXY_NO_CONTENT_STATUS_WORDS,
  HAPROXY_REFUSED_STATUS_WORDS,
  HaproxyLogLine,
  readHaproxyLogLine,
} from "../../../../Utils/SecurityEvent/LogParsers/HaproxyLogFormat";
import { MAX_TEXT_LINE_LENGTH } from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogLine";
import {
  IPV4_ADDRESS_MASK,
  IPV6_ADDRESS_MASK,
} from "../../../../Utils/Telemetry/ScrubIpAddress";
import { FastestRun, fastestRun } from "../../../Helpers/FastestRun";
import { HAPROXY_LINES, haproxyLine } from "./HaproxyLogFixtures";

/*
 * #11387: HAPROXY'S OWN HTTP LOG LINE, READ FIELD BY FIELD.
 *
 * An `option httplog` or `option httpslog` line puts its status before its
 * request, where a common log format line has none, and reaches OneUptime
 * behind whatever syslog header carried it. Each field is read from where
 * HAProxy writes it and held to what HAProxy writes there; a line in any
 * other layout is none of these, and nothing a client sends - a header, a
 * cookie, a request - can move a field.
 */

function read(text: string): HaproxyLogLine {
  const line: HaproxyLogLine | null = readHaproxyLogLine(text);

  expect(line).not.toBeNull();

  return line!;
}

describe("the lines HAProxy writes", () => {
  test("HAProxy's own example of option httplog, as its configuration manual prints it", () => {
    expect(read(HAPROXY_LINES.manualExample)).toEqual({
      client: "10.0.1.2",
      frontend: "http-in",
      backend: "static",
      server: "srv1",
      status: 200,
      method: "GET",
      target: "/index.html",
    });
  });

  test("option httpslog, whose TLS fields after the request are let be", () => {
    expect(read(HAPROXY_LINES.httpslog)).toEqual({
      client: "203.0.113.7",
      frontend: "www",
      backend: "app",
      server: "web1",
      status: 404,
      method: "GET",
      target: "/.env",
    });
  });

  test("a frontend that took TLS is named without the ~ HAProxy writes after it", () => {
    expect(read(haproxyLine({ frontend: "www~" })).frontend).toBe("www");
  });

  test("a request HAProxy answered itself names no server: <NOSRV>, <STATS>, <CACHE>", () => {
    for (const server of ["<NOSRV>", "<STATS>", "<CACHE>", "<PROMEX>"]) {
      const line: HaproxyLogLine = read(
        haproxyLine({ route: `www/${server}` }),
      );

      expect([line.backend, line.server]).toEqual(["www", server]);
    }
  });

  test("names of every character HAProxy allows in one", () => {
    const line: HaproxyLogLine = read(
      haproxyLine({
        frontend: "fe_https-v2.0:443~",
        route: "be.api_v2-blue:8443/srv-1_a.b:c",
      }),
    );

    expect([line.frontend, line.backend, line.server]).toEqual([
      "fe_https-v2.0:443",
      "be.api_v2-blue:8443",
      "srv-1_a.b:c",
    ]);
  });

  test("timers, bytes and retries as HAProxy writes them: -1 for a stage never reached, + before a total logged early or a request sent elsewhere", () => {
    const line: HaproxyLogLine = read(
      haproxyLine({
        timers: "-1/-1/-1/-1/+3000",
        bytes: "+212",
        connections: "1/1/1/1/+3",
      }),
    );

    expect(line.status).toBe(404);
  });

  test("a status HAProxy never sent, -1, is none", () => {
    expect(read(haproxyLine({ status: "-1" })).status).toBe(0);
  });

  test("each termination state HAProxy writes", () => {
    for (const state of [
      "----",
      "PR--",
      "CD--",
      "cD--",
      "SH--",
      "LR--",
      "CDNI",
      "sQ-N",
    ]) {
      expect(read(haproxyLine({ termination: state })).status).toBe(404);
    }
  });

  test("a captured cookie, as HAProxy writes it, is passed over", () => {
    const line: HaproxyLogLine = read(
      haproxyLine({ cookies: "SESSID=0123456789abcdef -" }),
    );

    expect(line.target).toBe("/.env");
  });

  test("the request's own method and target, a whole URL over HTTP/2 included", () => {
    expect(
      read(
        haproxyLine({
          request:
            '"POST https://shop.example/search?q=1%27+or+1%3d1 HTTP/2.0"',
        }),
      ),
    ).toMatchObject({
      method: "POST",
      target: "https://shop.example/search?q=1%27+or+1%3d1",
    });
  });

  test("a request HAProxy could not read, <BADREQ>, has no method and no target", () => {
    expect(
      read(haproxyLine({ request: '"<BADREQ>"', status: "400" })),
    ).toMatchObject({
      status: 400,
      method: "",
      target: "",
    });
  });

  test("a request with no protocol, as HTTP/0.9 sends it, asked for what follows the method", () => {
    expect(read(haproxyLine({ request: '"GET /.env"' })).target).toBe("/.env");
  });
});

describe("a request HAProxy cut", () => {
  test("a request cut at the log's length, closing quote and all, runs to the end of the line", () => {
    const line: HaproxyLogLine = read(HAPROXY_LINES.cutInjection);

    expect(line.client).toBe("203.0.113.7");
    expect(line.status).toBe(200);
    expect(line.method).toBe("GET");
    expect(HAPROXY_LINES.cutInjection.length).toBeLessThanOrEqual(1024);
    expect(HAPROXY_LINES.cutInjection.endsWith('"')).toBe(false);
    expect(
      line.target.startsWith("/item?id=1%20union%20select%20password,col"),
    ).toBe(true);
    expect(line.target.endsWith("%20where%201=1%20and")).toBe(true);
  });

  test("cut inside its protocol, it asked for what came before", () => {
    expect(read(haproxyLine({ request: '"GET /.env HTT' })).target).toBe(
      "/.env",
    );
  });

  test("cut right after its method, it asked for nothing yet", () => {
    expect(read(haproxyLine({ request: '"GET' }))).toMatchObject({
      method: "GET",
      target: "",
    });
  });
});

describe("behind the header that carried the line", () => {
  const HEADERS: Array<[string, string]> = [
    ["none: the journal's MESSAGE, a syslog receiver's message", ""],
    ["HAProxy's own tag", "haproxy[14389]: "],
    [
      "rsyslog's traditional file format",
      "Dec  2 15:51:47 lb1 haproxy[14389]: ",
    ],
    [
      "rsyslog's high-precision file format",
      "2026-12-02T15:51:47.120456+00:00 lb1 haproxy[14389]: ",
    ],
    ["RFC 3164 on the wire", "<134>Dec  2 15:51:47 haproxy[14389]: "],
    ["HAProxy's short format to stdout: a priority alone", "<134>"],
    [
      "RFC 5424 with structured data",
      '<134>1 2026-12-02T15:51:47.120Z lb1 haproxy 14389 - [meta sequenceId="7"] ',
    ],
    [
      "RFC 5424 without",
      "<134>1 2026-12-02T15:51:47.120Z lb1 haproxy 14389 - - ",
    ],
    [
      "a long host name",
      `Dec  2 15:51:47 ${"edge-".repeat(40)}lb1.example haproxy[14389]: `,
    ],
  ];

  test.each(HEADERS)("%s", (_name: string, header: string) => {
    expect(read(`${header}${haproxyLine()}`)).toEqual({
      client: "203.0.113.7",
      frontend: "www",
      backend: "app",
      server: "web1",
      status: 404,
      method: "GET",
      target: "/.env",
    });
  });

  test("a header longer than any syslog header writes is no header", () => {
    expect(
      readHaproxyLogLine(`${"x".repeat(700)} ${haproxyLine()}`),
    ).toBeNull();
  });
});

describe("the client, as %ci and %cp write it", () => {
  const CLIENTS: Array<[string, string, string]> = [
    ["an IPv4 address", "203.0.113.7:51234", "203.0.113.7"],
    [
      "an IPv6 address, which HAProxy writes unbracketed",
      "2001:db8::7:51234",
      "2001:db8::7",
    ],
    [
      "an IPv6 address whose port reads as one more group",
      "2001:db8::7:4433",
      "2001:db8::7",
    ],
    [
      "an IPv4 client on an IPv6 listener",
      "::ffff:198.51.100.9:51234",
      "::ffff:198.51.100.9",
    ],
    ["a connection to a UNIX socket, by its listener", "unix:1", "unix"],
    ["Redact's [REDACTED]", "[REDACTED]:51234", "[REDACTED]"],
    [
      "a Hash rule's token",
      "[HASHED:3f9a1c0be27d4e5a]:51234",
      "[HASHED:3f9a1c0be27d4e5a]",
    ],
    ["Mask's IPv4 mask", `${IPV4_ADDRESS_MASK}:51234`, IPV4_ADDRESS_MASK],
    ["Mask's IPv6 mask", `${IPV6_ADDRESS_MASK}:51234`, IPV6_ADDRESS_MASK],
  ];

  test.each(CLIENTS)("%s", (_name: string, field: string, client: string) => {
    expect(read(haproxyLine({ client: field })).client).toBe(client);
  });

  const NOT_CLIENTS: Array<[string, string]> = [
    ["no port", "203.0.113.7"],
    ["a port that is no number", "203.0.113.7:http"],
    ["a port of six digits", "203.0.113.7:123456"],
    ["a host name", "lb1.example:51234"],
    ["no address", "-:-"],
    ["a priority that is no number", "<x>203.0.113.7:51234"],
  ];

  test.each(NOT_CLIENTS)(
    "is no line with %s",
    (_name: string, field: string) => {
      expect(readHaproxyLogLine(haproxyLine({ client: field }))).toBeNull();
    },
  );
});

describe("the headers HAProxy captured", () => {
  test("none, the request's, or the request's and the response's", () => {
    for (const captures of [
      "",
      "{example.com} ",
      "{example.com} {} ",
      "{|curl/8.5.0} {text/html} ",
    ]) {
      expect(read(haproxyLine({ captures })).target).toBe("/.env");
    }
  });

  test("a captured header's spaces, and the quotes and braces HAProxy encodes in one, move nothing", () => {
    const line: HaproxyLogLine = read(
      haproxyLine({
        captures:
          "{example.com|Mozilla/5.0 (X11; Linux x86_64) #22 192.0.2.44 #22 #7Bx#7D client=192.0.2.44} {} ",
      }),
    );

    expect(line.client).toBe("203.0.113.7");
    expect(line.target).toBe("/.env");
  });

  test("a capture holding a bare quote or brace is no capture HAProxy wrote", () => {
    expect(
      readHaproxyLogLine(haproxyLine({ captures: '{curl "x"} ' })),
    ).toBeNull();
    expect(readHaproxyLogLine(haproxyLine({ captures: "{a{b} " }))).toBeNull();
  });

  test("a capture that never closes is none", () => {
    expect(
      readHaproxyLogLine(haproxyLine({ captures: "{example.com " })),
    ).toBeNull();
  });

  test("three captures are one more than HAProxy writes", () => {
    expect(
      readHaproxyLogLine(haproxyLine({ captures: "{a} {b} {c} " })),
    ).toBeNull();
  });
});

describe("what nobody but HAProxy writes before the request", () => {
  /*
   * A cookie HAProxy captured is written as it was sent. One that spells a
   * request of its own leaves the real request after it, in quotes: the
   * line is not read as HAProxy's, so the cookie never names the request.
   */
  test("a captured cookie that spells a request of its own makes the line none of HAProxy's", () => {
    expect(readHaproxyLogLine(HAPROXY_LINES.cookieSpellsRequest)).toBeNull();
  });

  test("so does one that opens a quote and leaves the real request to close it", () => {
    expect(
      readHaproxyLogLine(
        haproxyLine({
          cookies: 'a=b - ---- 1/1/1/1/0 0/0 "GET / -',
          request: '"GET /../../etc/passwd HTTP/1.1"',
        }),
      ),
    ).toBeNull();
  });

  test("text after the request that holds a quote, as a log-format's quoted field or a client's own SNI would, makes the line none", () => {
    expect(
      readHaproxyLogLine(`${haproxyLine()} 0/0/0/0/0 "evil"/TLSv1.3/x`),
    ).toBeNull();
    expect(readHaproxyLogLine(`${haproxyLine()} "-"`)).toBeNull();
  });

  test("text right against the request's closing quote is no field HAProxy wrote", () => {
    expect(readHaproxyLogLine(`${haproxyLine()}x`)).toBeNull();
  });

  test("unquoted fields a log-format adds after the request are let be", () => {
    expect(read(`${haproxyLine()} 7f3a-0001 example.com`).target).toBe("/.env");
  });
});

describe("lines in any other layout are none", () => {
  const OTHERS: Array<[string, string]> = [
    ["HAProxy's tcplog, which records no request", HAPROXY_LINES.tcplog],
    ["HAProxy's option httplog clf", HAPROXY_LINES.clf],
    [
      "the common log format",
      '203.0.113.7 - - [02/Dec/2026:15:51:47 +0000] "GET /.env HTTP/1.1" 404 153',
    ],
    [
      "a JSON access log",
      '{"remote_addr":"203.0.113.7","request":"GET /.env HTTP/1.1","status":404}',
    ],
    [
      "an SSH sign-in",
      "Failed password for root from 203.0.113.7 port 22 ssh2",
    ],
    ["a date with no milliseconds", haproxyLine().replace(".120]", "]")],
    ["a date against its client", haproxyLine().replace(":51234 [", ":51234[")],
    [
      "two spaces between two fields",
      haproxyLine().replace(" app/web1 ", "  app/web1 "),
    ],
    ["four timers", haproxyLine({ timers: "0/0/1/13" })],
    ["a timer that is no number", haproxyLine({ timers: "0/0/x/12/13" })],
    ["a status of four digits", haproxyLine({ status: "4040" })],
    ["a status that is a word", haproxyLine({ status: "OK" })],
    ["bytes that are no number", haproxyLine({ bytes: "12k" })],
    ["a termination state of five", haproxyLine({ termination: "-----" })],
    [
      "a termination state holding a digit",
      haproxyLine({ termination: "--1-" }),
    ],
    ["four connection counts", haproxyLine({ connections: "3/3/0/0" })],
    ["one queue", haproxyLine({ queues: "0" })],
    ["no server", haproxyLine({ route: "app" })],
    [
      "a backend with a space-free name HAProxy never allows",
      haproxyLine({ route: "a$p/web1" }),
    ],
    ["a frontend named with a quote", haproxyLine({ frontend: 'w"w' })],
    ["no request", haproxyLine({ request: "" }).trimEnd()],
    ["a request unquoted", haproxyLine({ request: "GET /.env HTTP/1.1" })],
    ["an empty line", ""],
  ];

  test.each(OTHERS)("%s", (_name: string, text: string) => {
    expect(readHaproxyLogLine(text)).toBeNull();
  });
});

describe("the log scan's words for an HAProxy line's status", () => {
  test("every 4xx, as a word of its own, and nothing else", () => {
    expect(HAPROXY_REFUSED_STATUS_WORDS).toHaveLength(100);
    expect(HAPROXY_REFUSED_STATUS_WORDS[0]).toBe(" 400 ");
    expect(HAPROXY_REFUSED_STATUS_WORDS[99]).toBe(" 499 ");
    expect(new Set(HAPROXY_REFUSED_STATUS_WORDS).size).toBe(100);
  });

  test("No Content alone for a file that holds secrets", () => {
    expect(HAPROXY_NO_CONTENT_STATUS_WORDS).toEqual([" 204 "]);
  });

  test("each is found in the line HAProxy writes for its status", () => {
    for (const word of [
      ...HAPROXY_REFUSED_STATUS_WORDS,
      ...HAPROXY_NO_CONTENT_STATUS_WORDS,
    ]) {
      const line: string = haproxyLine({ status: word.trim() });

      expect([word, line.includes(word)]).toEqual([word, true]);
      expect(read(line).status).toBe(Number(word.trim()));
    }
  });
});

describe("time that grows with the line", () => {
  test("a header of brackets, a line of fields and a request of quotes each read in time in line with their length", () => {
    const length: number = MAX_TEXT_LINE_LENGTH * 25;
    const cases: Array<string> = [
      `${"[".repeat(length)}`,
      `${" [".repeat(length / 2)}${haproxyLine()}`,
      `203.0.113.7:51234 [02/Dec/2026:15:51:47.120] ${"a ".repeat(length / 2)}`,
      haproxyLine({ captures: `{${"x ".repeat(length / 2)}} ` }),
      haproxyLine({ request: `"GET /${'"'.repeat(length)}` }),
      haproxyLine({ cookies: `${"a".repeat(length)} -` }),
    ];

    for (const text of cases) {
      const run: FastestRun<HaproxyLogLine | null> = fastestRun({
        run: (): HaproxyLogLine | null => {
          return readHaproxyLogLine(text);
        },
        limitInMs: 2000,
      });

      expect(run.inMs).toBeLessThan(2000);
    }
  });
});
