import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { Results } from "../../../../Server/Services/AnalyticsDatabaseService";
import LogService, {
  LogService as LogServiceClass,
} from "../../../../Server/Services/LogService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import SigmaClickhouseCompiler from "../../../../Server/Utils/SecurityEvent/Sigma/SigmaClickhouseCompiler";
import {
  buildIpInRangeExpression,
  buildTextMatchesValue,
} from "../../../../Server/Utils/SecurityEvent/SecurityValueMatch";
import {
  TelemetryScanWindow,
  buildAuditRecordsStatement,
  buildTraceCandidatesStatement,
} from "../../../../Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanStatements";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import {
  DETECTION_RULE_LIBRARY,
  DetectionRuleLibraryEntry,
} from "../../../../Types/SecurityEvent/DetectionRuleLibrary";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import SecurityLogParser, {
  SECURITY_LOG_PREFILTER,
} from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogParser";
import SigmaRuleSetParser, {
  sigmaRulesOf,
} from "../../../../Utils/SecurityEvent/Sigma/SigmaRuleSetParser";
import { SECURITY_SCAN_WORDS } from "../../../../Utils/SecurityEvent/SecurityScanWords";
import {
  CLICKHOUSE_VERSION,
  clickHouseErrorLogLine,
  clickHousePlanLogLines,
  echoStatement,
  echoStatementAsPlanned,
  echoStatementAsWritten,
  readStatementValues,
  statementUrlQuery,
} from "../../../Helpers/StatementEcho";
import { getJestSpyOn } from "../../../Spy";
import { logLine } from "../../../Utils/SecurityEvent/LogParsers/LogParserFixtures";

/*
 * ISSUE #6419, AS A GUARD OVER EVERY QUERY THE SECURITY SCANS SEND.
 *
 * A scan's query holds the words it looks for. Whatever writes that query
 * down - ClickHouse's error line and query_log, an ORM's debug line, a
 * proxy's access log of the URL the client sends - then holds them too, and
 * the scan read its own query back as an attack: "Log4Shell exploit
 * attempt" from 26.7.38.18, ClickHouse's version. So each query the scans
 * build is written down here every way it can be, and read the way the
 * log scan reads a line:
 *
 *   - no scan word is in the echo, the query or the URL as written;
 *   - nor in the condition as ClickHouse's planner prints it, constants
 *     folded, at Trace or Debug (issue #10571: 24.8 as it moves it to
 *     PREWHERE, 25.8 to 26.7 in the query condition cache's line);
 *   - no parser makes an event of any of those lines;
 *   - the values the query computes are still the words.
 *
 * The same query with the words sent as written is the control: it would
 * read as an attack again. So is the log scan's read with its hex left for
 * ClickHouse to fold, as it was sent before #10571: its plan spells them.
 */

/*
 * A statement with every text kept out of the plan sent foldable again, as
 * hex alone sent it before #10571: the control for the planned echo.
 */
function foldedAsBefore(statement: Statement): Statement {
  return {
    query: statement.query.replace(
      /unhex\(identity\((\{p\d+(?:_\d+)?:String\})\)\)/g,
      "unhex($1)",
    ),
    query_params: statement.query_params,
  } as Statement;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000006419",
);

const WINDOW: TelemetryScanWindow = {
  projectId: PROJECT_ID,
  arrivedAfter: new Date("2026-11-08T09:07:44.000Z"),
  arrivedUntil: new Date("2026-11-08T09:12:44.000Z"),
  happenedAfter: new Date("2026-11-08T08:12:44.000Z"),
};

afterEach(() => {
  jest.restoreAllMocks();
});

// Every way a query is written down, as the log lines that carry it.
function linesOf(echo: string, url: string): Record<string, string> {
  return {
    clickHouseErrorLine: clickHouseErrorLogLine(echo),
    ormDebugLine: `DEBUG [clickhouse] executing query: ${echo}`,
    queryLogJson: JSON.stringify({
      type: "ExceptionWhileProcessing",
      query: echo,
    }),
    proxyAccessLine: `10.42.0.17 - - [08/Nov/2026:09:12:44 +0000] "POST /?${url} HTTP/1.1" 500 512 "-" "clickhouse-js/1.12.1"`,
    urlInAppLine: `WARN request to http://clickhouse:8123/?${url} failed from 10.42.0.17`,
  };
}

function wordsIn(text: string): Array<string> {
  const lower: string = text.toLowerCase();

  return SECURITY_SCAN_WORDS.filter((word: string): boolean => {
    return lower.includes(word);
  });
}

function eventsOf(line: string): Array<NormalizedSecurityEvent> {
  return SecurityLogParser.parse(logLine(line));
}

// What the guard holds every scan query to.
function expectReadsBackAsNothing(name: string, statement: Statement): void {
  const echo: string = echoStatement(statement);
  const url: string = statementUrlQuery(statement);
  const planned: string = echoStatementAsPlanned(statement);

  expect({ name, words: wordsIn(echo) }).toEqual({ name, words: [] });
  expect({ name, words: wordsIn(statement.query) }).toEqual({
    name,
    words: [],
  });
  expect({ name, words: wordsIn(url) }).toEqual({ name, words: [] });
  expect({ name, words: wordsIn(decodeURIComponent(url)) }).toEqual({
    name,
    words: [],
  });
  expect({ name, plannedWords: wordsIn(planned) }).toEqual({
    name,
    plannedWords: [],
  });

  const lines: Record<string, string> = linesOf(echo, url);

  clickHousePlanLogLines(planned).forEach(
    (line: string, index: number): void => {
      lines[`clickHousePlanLine${index}`] = line;
    },
  );

  for (const [form, line] of Object.entries(lines)) {
    const events: Array<NormalizedSecurityEvent> = eventsOf(line);

    expect({ name, form, events: events.length }).toEqual({
      name,
      form,
      events: 0,
    });
  }
}

async function captureLogScanRead(): Promise<Statement> {
  getJestSpyOn(LogService.database, "getDatasourceOptions").mockReturnValue({
    database: "oneuptime",
  } as never);

  const spy: ReturnType<typeof getJestSpyOn> = getJestSpyOn(
    LogService,
    "executeQuery",
  ).mockResolvedValue({
    json: (): Promise<unknown> => {
      return Promise.resolve({ data: [] as Array<JSONObject> });
    },
  } as unknown as Results as never);

  await LogService.findSecurityLogCandidates({
    projectId: PROJECT_ID,
    arrivedAfter: WINDOW.arrivedAfter,
    arrivedUntil: WINDOW.arrivedUntil,
    happenedAfter: WINDOW.happenedAfter,
    limit: 1000,
    offset: 0,
  });

  expect(spy).toHaveBeenCalledTimes(1);

  return spy.mock.calls[0]![0] as Statement;
}

describe("the log scan's query, written down, reads as nothing", () => {
  test("the prefilter alone", () => {
    expectReadsBackAsNothing(
      "prefilter",
      LogServiceClass.buildSecurityLogPrefilter(),
    );
  });

  test("every word of the prefilter goes in hex, kept out of the plan, a group's words too", () => {
    const query: string = LogServiceClass.buildSecurityLogPrefilter().query;
    const withoutHex: string = query
      .split(/unhex\(identity\(\{p\d+(?:_\d+)?:String\}\)\)/)
      .join("");

    expect(query).toContain("unhex(identity({p");
    expect(withoutHex).not.toContain(":String}");
    expect(withoutHex).not.toContain(":Array(String)}");

    /*
     * Neither the echo nor the planned condition quotes a group's word:
     * 'audit.k8s.io/', '4625'. (A short id like 4697 can turn up inside a
     * hex string by chance, so a word is looked for as the quoted literal
     * a plain parameter, or a folded constant, would be.)
     */
    const prefilter: Statement = LogServiceClass.buildSecurityLogPrefilter();
    const forms: Record<string, string> = {
      echo: echoStatement(prefilter).toLowerCase(),
      planned: echoStatementAsPlanned(prefilter).toLowerCase(),
    };

    for (const group of SECURITY_LOG_PREFILTER.groups) {
      for (const word of [
        group.requires,
        ...(group.requiresAnyOf || []),
        ...group.anyOf,
        ...(group.noneOf || []),
        ...(group.unlessAnyOf || []),
      ]) {
        const literal: string = `'${word
          .toLowerCase()
          .split("\\")
          .join("\\\\")
          .split("'")
          .join("\\'")}'`;

        for (const [form, text] of Object.entries(forms)) {
          expect({ word, form, found: text.includes(literal) }).toEqual({
            word,
            form,
            found: false,
          });
        }
      }
    }
  });

  test("control: its hex left for ClickHouse to fold, as before #10571, the plan spells every group's words", () => {
    const planned: string = echoStatementAsPlanned(
      foldedAsBefore(LogServiceClass.buildSecurityLogPrefilter()),
    ).toLowerCase();

    expect(wordsIn(planned)).toEqual(
      expect.arrayContaining(["${jndi:", "%24%7bjndi", "union select"]),
    );
    expect(planned).toContain("'audit.k8s.io/'");

    // Every line that prints the plan carries them.
    for (const line of clickHousePlanLogLines(planned)) {
      expect(wordsIn(line)).toEqual(
        expect.arrayContaining(["${jndi:", "union select"]),
      );
    }
  });

  test("the whole read, as the scan sends it", async () => {
    expectReadsBackAsNothing(
      "findSecurityLogCandidates",
      await captureLogScanRead(),
    );
  });

  test("the line of issue #6419 is not made again: no Log4Shell case from the version", async () => {
    const line: string = clickHouseErrorLogLine(
      echoStatement(await captureLogScanRead()),
    );

    expect(line).toContain(`(version ${CLICKHOUSE_VERSION} (official build))`);
    expect(line).toContain(
      "multiSearchAnyCaseInsensitive(body, CAST(unhex(identity('",
    );
    expect(line.toLowerCase()).not.toContain("${jndi:");
    expect(line.toLowerCase()).not.toContain("%24%7bjndi");
    expect(eventsOf(line)).toEqual([]);
  });

  test("the words are still what the query looks for", () => {
    const values: Array<unknown> = readStatementValues(
      LogServiceClass.buildSecurityLogPrefilter(),
    );

    expect(values[0]).toEqual([...SECURITY_LOG_PREFILTER.anyOf]);
    expect(values.flat()).toEqual(
      expect.arrayContaining(["${jndi:", "%24%7bjndi", "union select"]),
    );
  });

  test("control: sent as written, the same query reads as an attack again", () => {
    const asWritten: string = echoStatementAsWritten(
      LogServiceClass.buildSecurityLogPrefilter(),
    );

    expect(wordsIn(asWritten)).toEqual(
      expect.arrayContaining(["${jndi:", "%24%7bjndi", "union select"]),
    );
    expect(
      eventsOf(`DEBUG [clickhouse] executing query: ${asWritten}`).length,
    ).toBeGreaterThan(0);
  });
});

describe("the telemetry scans' queries, written down, read as nothing", () => {
  test("the trace read", () => {
    expectReadsBackAsNothing(
      "buildTraceCandidatesStatement",
      buildTraceCandidatesStatement({ ...WINDOW, limit: 1000, offset: 0 }),
    );
  });

  test("the audit log read", () => {
    expectReadsBackAsNothing(
      "buildAuditRecordsStatement",
      buildAuditRecordsStatement({ ...WINDOW, limit: 1000, offset: 0 }),
    );
  });

  test("control: the trace read sent as written would read as an attack", () => {
    const asWritten: string = echoStatementAsWritten(
      buildTraceCandidatesStatement({ ...WINDOW, limit: 1000, offset: 0 }),
    );

    expect(
      eventsOf(`DEBUG [clickhouse] executing query: ${asWritten}`).length,
    ).toBeGreaterThan(0);
  });
});

/*
 * The detection rules read the security events with the same words in
 * their selections - the Log4Shell rule of issue #6419's case among them -
 * so each rule of the library, compiled as it runs, is held to the same.
 */
describe("the detection rule library's queries, written down, read as nothing", () => {
  // Each rule a library entry evaluates - a correlation's steps one by one - compiled as it runs.
  const compiled: Array<{
    entry: DetectionRuleLibraryEntry;
    statement: Statement;
  }> = [];
  const notCompiled: Array<string> = [];

  for (const entry of DETECTION_RULE_LIBRARY) {
    try {
      for (const rule of sigmaRulesOf(
        SigmaRuleSetParser.parse(entry.sigmaRuleYaml),
      )) {
        compiled.push({
          entry,
          statement: SigmaClickhouseCompiler.compile(rule),
        });
      }
    } catch {
      // A rule that reads a watchlist compiles only once its project's lists are bound.
      notCompiled.push(entry.id);
    }
  }

  test("the library compiles, correlations and all", () => {
    expect(notCompiled).toEqual([]);
    expect(compiled.length).toBeGreaterThanOrEqual(
      DETECTION_RULE_LIBRARY.length,
    );
    expect(
      compiled.some((item: { entry: DetectionRuleLibraryEntry }): boolean => {
        return item.entry.id === "866b7566-304e-442b-b1ad-ca08264af493";
      }),
    ).toBe(true);
  });

  test("every compiled rule", () => {
    for (const { entry, statement } of compiled) {
      expectReadsBackAsNothing(entry.id, statement);
    }
  });

  test("the Log4Shell rule's words are decoded only as the read runs, and the plan prints no word of it", () => {
    const log4Shell: Statement = compiled.find(
      (item: { entry: DetectionRuleLibraryEntry }): boolean => {
        return item.entry.id === "866b7566-304e-442b-b1ad-ca08264af493";
      },
    )!.statement;

    expect(log4Shell.query).toContain("unhex(identity({p");
    expect(wordsIn(echoStatementAsPlanned(log4Shell))).toEqual([]);
    // Its hex left to fold, as before #10571, the plan spelled them.
    expect(
      wordsIn(echoStatementAsPlanned(foldedAsBefore(log4Shell))).length,
    ).toBeGreaterThan(0);
  });

  test("control: the Log4Shell rule sent as written would read as an attack", () => {
    const log4Shell: Statement = compiled.find(
      (item: { entry: DetectionRuleLibraryEntry }): boolean => {
        return item.entry.id === "866b7566-304e-442b-b1ad-ca08264af493";
      },
    )!.statement;
    const asWritten: string = echoStatementAsWritten(log4Shell);
    const values: Array<string> = readStatementValues(log4Shell)
      .flat()
      .map((value: unknown): string => {
        return String(value);
      });

    expect(wordsIn(asWritten).length).toBeGreaterThan(0);
    // The rule still looks for the string, in whatever pattern it compiles to.
    expect(
      values.some((value: string): boolean => {
        return value.toLowerCase().includes("jndi");
      }),
    ).toBe(true);
  });
});

/*
 * Values a team writes down - a rule exception's value, an address range,
 * a rule's text - are compared through SecurityValueMatch and the Sigma
 * compiler. What holds a scan word is kept out of the plan (issue
 * #10571); so is every other value SecurityValueMatch compares (issues
 * #11622, #11623) - a user's name, an address, a range - which it reads
 * through lowerUTF8 or isIPAddressInRange, where no index reads it.
 */
describe("values a team writes down: what holds a scan word stays out of the plan", () => {
  function column(name: string): Statement {
    return new Statement([name], []);
  }

  test("a rule exception's value, as a pattern and whole, and an address range", () => {
    for (const statement of [
      buildTextMatchesValue(column("targetResource"), "/?x=${jndi:*", {
        isAddressRange: false,
      }),
      buildTextMatchesValue(column("targetIp"), "169.254.169.254", {
        isAddressRange: false,
      }),
      buildIpInRangeExpression(column("targetIp"), "169.254.169.254/32"),
    ]) {
      expect(statement.query).toContain("unhex(identity({p");
      expect(wordsIn(echoStatementAsPlanned(statement))).toEqual([]);
      expect(wordsIn(echoStatement(statement))).toEqual([]);
    }
  });

  test("any other value is kept out of the plan too: no index reads it there (#11623)", () => {
    for (const [statement, value] of [
      [
        buildTextMatchesValue(column("principalUser"), "alice", {
          isAddressRange: false,
        }),
        "alice",
      ],
      [
        buildTextMatchesValue(column("targetResource"), "/health*", {
          isAddressRange: false,
        }),
        "/health",
      ],
      [
        buildIpInRangeExpression(column("principalIp"), "10.0.0.0/8"),
        "10.0.0.0/8",
      ],
    ] as Array<[Statement, string]>) {
      expect(statement.query).toContain("unhex(identity({p");
      expect(echoStatement(statement)).not.toContain(value);
      expect(echoStatementAsPlanned(statement)).not.toContain(value);
    }
  });
});
