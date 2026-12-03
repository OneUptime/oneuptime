import {
  SECURITY_EVENTS,
  SECURITY_GETTING_STARTED,
} from "./AiObservabilityDocsPages";
import {
  DOCS_LANGUAGES,
  DocsHeading,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import {
  AccessLogFormatProblemKind,
  readAccessLogFormat,
} from "Common/Utils/SecurityEvent/LogParsers/AccessLogFormat";
import {
  HAPROXY_BACKEND_ATTRIBUTE,
  HAPROXY_FRONTEND_ATTRIBUTE,
  HAPROXY_SERVER_ATTRIBUTE,
} from "Common/Utils/SecurityEvent/LogParsers/HaproxyLogFormat";
import { describe, expect, it } from "@jest/globals";

/*
 * What the docs say about HAProxy's own access logs (#11387), held to the
 * code that reads them: the Security Events page's "HAProxy's own logs",
 * under "Which address an event names", names the lines it reads, the
 * attributes each event keeps and how HAProxy is made to write the client
 * behind a load balancer; both pages' Web attacks rows name HAProxy. In
 * every docs language, where the section sits as it does in English.
 */

const LINE_BREAK: RegExp = /\n/;

function headingsOf(language: string): Array<DocsHeading> {
  return scanMarkdown(readPage(language, SECURITY_EVENTS)).headings;
}

// Where the English page's HAProxy section is among its headings.
const ENGLISH_HEADINGS: Array<DocsHeading> = headingsOf("en");
const HAPROXY_HEADING: number = ENGLISH_HEADINGS.findIndex(
  (heading: DocsHeading): boolean => {
    return heading.text === "HAProxy's own logs";
  },
);

// The section's lines, from its heading to the next heading, in `language`.
function haproxySection(language: string): string {
  const headings: Array<DocsHeading> = headingsOf(language);
  const lines: Array<string> = readPage(language, SECURITY_EVENTS).split(
    LINE_BREAK,
  );

  return lines
    .slice(
      headings[HAPROXY_HEADING]!.line - 1,
      headings[HAPROXY_HEADING + 1]!.line - 1,
    )
    .join("\n");
}

// The line of `page` that the English page's `englishRow` is on, in `language`.
function rowOf(language: string, page: string, englishRow: string): string {
  const line: number = readPage("en", page)
    .split(LINE_BREAK)
    .findIndex((text: string): boolean => {
      return text.startsWith(englishRow);
    });

  expect(line).toBeGreaterThan(0);

  return readPage(language, page).split(LINE_BREAK)[line]!;
}

describe("the Security Events page's HAProxy section", () => {
  it("is found on the English page, after Your own log format and before Hidden by a scrub rule", () => {
    expect(HAPROXY_HEADING).toBeGreaterThan(0);
    expect(ENGLISH_HEADINGS[HAPROXY_HEADING - 1]!.text).toBe(
      "Your own log format",
    );
    expect(ENGLISH_HEADINGS[HAPROXY_HEADING + 1]!.text).toBe(
      "Hidden by a scrub rule",
    );
    expect(DOCS_LANGUAGES).toHaveLength(17);
  });

  it.each(DOCS_LANGUAGES)(
    "%s has it in the same place, under Which address an event names",
    (language: string) => {
      const headings: Array<DocsHeading> = headingsOf(language);

      expect(headings).toHaveLength(ENGLISH_HEADINGS.length);
      expect(headings[HAPROXY_HEADING]!.level).toBe(4);
      expect(headings[HAPROXY_HEADING]!.text).toContain("HAProxy");
      expect(headings[HAPROXY_HEADING + 1]!.level).toBe(3);
    },
  );

  it.each(DOCS_LANGUAGES)(
    "%s names the attributes each event keeps as the reader sets them",
    (language: string) => {
      const section: string = haproxySection(language);

      for (const attribute of [
        HAPROXY_FRONTEND_ATTRIBUTE,
        HAPROXY_BACKEND_ATTRIBUTE,
        HAPROXY_SERVER_ATTRIBUTE,
      ]) {
        expect(section).toContain(`\`${attribute}\``);
      }
    },
  );

  it.each(DOCS_LANGUAGES)(
    "%s names the lines it reads, where rsyslog writes them, and how HAProxy writes the client behind a load balancer",
    (language: string) => {
      const section: string = haproxySection(language);

      for (const code of [
        "`option httplog`",
        "`option httpslog`",
        "`/var/log/haproxy.log`",
        "`accept-proxy`",
        "`bind`",
        "`http-request set-src`",
        "`X-Forwarded-For`",
        "`/.env`",
      ]) {
        expect(section).toContain(code);
      }
    },
  );

  it("says they need no Log Format, which calls the options it names HAProxy's when they are pasted there", () => {
    expect(haproxySection("en")).toContain("need no **Log Format**");

    for (const pasted of ["option httplog", "option httpslog"]) {
      expect(readAccessLogFormat(pasted).problem?.kind).toBe(
        AccessLogFormatProblemKind.HaproxyFormat,
      );
    }
  });
});

describe("the Web attacks rows name HAProxy", () => {
  it.each(DOCS_LANGUAGES)(
    "%s, on the Security Events page and on Get Started",
    (language: string) => {
      expect(rowOf(language, SECURITY_EVENTS, "| Web attacks |")).toContain(
        "HAProxy",
      );
      expect(
        rowOf(language, SECURITY_GETTING_STARTED, "| Web attacks |"),
      ).toContain("HAProxy");
    },
  );
});
