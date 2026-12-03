import { describe, expect, test } from "@jest/globals";
import { getClickhouseDatabaseName } from "../../../../../Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "../../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  FlowPairSignal,
  ProbeDestinationKind,
  TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS,
  TelemetryScanWindow,
  buildAuditRecordsStatement,
  buildFlowAddressesStatement,
  buildFlowPairsStatement,
  buildFlowsOfAddressesStatement,
  buildMassDeleteStatement,
  buildNetworkSweepsStatement,
  buildProbeDestinationsStatement,
  buildRumUserCountriesStatement,
  buildTraceCandidatesStatement,
} from "../../../../../Server/Utils/SecurityEvent/TelemetryScan/TelemetryScanStatements";
import Includes from "../../../../../Types/BaseDatabase/Includes";
import OneUptimeDate from "../../../../../Types/Date";
import ObjectID from "../../../../../Types/ObjectID";
import { AUDIT_SECURITY_RESOURCE_TYPES } from "../../../../../Utils/SecurityEvent/TelemetryScan/AuditLogSignals";
import {
  EPHEMERAL_PORT_START,
  SWEEP_IGNORED_PORTS,
} from "../../../../../Utils/SecurityEvent/TelemetryScan/FlowSignals";
import {
  PROMPT_INJECTION_PHRASES,
  TRACE_SCAN_ATTRIBUTE_KEYS,
  getTraceScanSecretFileWords,
  getTraceScanSensitiveFileWords,
  getTraceScanUrlMarkers,
} from "../../../../../Utils/SecurityEvent/TelemetryScan/TraceSignals";
import {
  clickHousePlanLogLines,
  echoStatement,
  echoStatementAsPlanned,
  echoStatementAsWritten,
  readStatementValues,
  statementUrlQuery,
} from "../../../../Helpers/StatementEcho";
import { ArrivalPlace } from "../../../../../Server/Utils/SecurityEvent/ArrivalPaging";

/*
 * The reads of "Your OneUptime data": each one project's, bounded twice in
 * time (by arrival, the window, and by when the data happened, which the
 * table prunes on) and bounded in rows - with every value bound as a
 * parameter, never written into the SQL.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-00000000p201",
);

const WINDOW: TelemetryScanWindow = {
  projectId: PROJECT_ID,
  arrivedAfter: new Date("2026-10-27T10:00:00.000Z"),
  arrivedUntil: new Date("2026-10-27T10:05:00.000Z"),
  happenedAfter: new Date("2026-10-27T09:00:00.000Z"),
};

// What each parameter asks for, hex encoded text decoded (Statement).
function bound(statement: Statement): Array<unknown> {
  return readStatementValues(statement);
}

function boundIncludes(statement: Statement): Array<Array<unknown>> {
  return bound(statement)
    .filter((value: unknown): boolean => {
      return value instanceof Includes || Array.isArray(value);
    })
    .map((value: unknown): Array<unknown> => {
      return value instanceof Includes
        ? (value.values as Array<unknown>)
        : (value as Array<unknown>);
    });
}

function expectProjectFirst(statement: Statement): void {
  const where: string = statement.query.slice(
    statement.query.indexOf(" WHERE "),
  );

  expect(where.startsWith(" WHERE projectId = {p")).toBe(true);
  expect(bound(statement)).toContain(PROJECT_ID.toString());
}

function expectTimeLimited(statement: Statement): void {
  expect(statement.query).toContain(
    `max_execution_time = ${TELEMETRY_SCAN_QUERY_TIME_LIMIT_IN_SECONDS}`,
  );
  expect(statement.query).toContain("timeout_overflow_mode = 'throw'");
}

function asBound(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime(date);
}

// Where a page of spans ended: the second the last arrived in, and its ids.
const SPAN_PAGE_END: ArrivalPlace = {
  createdAt: new Date("2026-10-27T10:02:17.000Z"),
  keys: ["4bf92f3577b34da6a3ce929d0e0e4736", "00f067aa0ba902b7"],
};

describe("the trace read", () => {
  const statement: Statement = buildTraceCandidatesStatement({
    ...WINDOW,
    limit: 1000,
  });

  test("reads one project's spans that arrived in the window, pruned by when they started", () => {
    expect(statement.query).toContain(
      `FROM ${getClickhouseDatabaseName()}.SpanItemV3`,
    );
    expectProjectFirst(statement);
    expect(statement.query).toContain("AND startTime >= {");
    expect(statement.query).toContain("AND createdAt > {");
    expect(statement.query).toContain("AND createdAt <= {");
    expect(statement.query).toContain("AND retentionDate >= now()");
    expect(bound(statement)).toContain(asBound(WINDOW.happenedAfter));
    expect(bound(statement)).toContain(asBound(WINDOW.arrivedAfter));
    expect(bound(statement)).toContain(asBound(WINDOW.arrivedUntil));
    expectTimeLimited(statement);
  });

  test("only server spans with an attack in their URL, and LLM spans with an injection, leave the database", () => {
    expect(statement.query).toContain("multiSearchAnyCaseInsensitive(concat(");
    expect(statement.query).toContain(
      "isLlmSpan = 1 AND multiSearchAnyCaseInsensitive(llmUserMessagePreview,",
    );
    expect(bound(statement)).toContain("SPAN_KIND_SERVER");
    expect(boundIncludes(statement)).toContainEqual(getTraceScanUrlMarkers());
    expect(boundIncludes(statement)).toContainEqual([
      ...PROMPT_INJECTION_PHRASES,
    ]);
  });

  /*
   * #10745: a server span whose URL holds a sensitive path's words leaves
   * the database only when its answer was a 4xx, by either attribute a
   * status is written in - so the admin pages a WordPress site serves its
   * people stay there, however many there are.
   */
  test("a server span asking for a sensitive file leaves the database only when it was refused or not found", () => {
    expect(boundIncludes(statement)).toContainEqual(
      getTraceScanSensitiveFileWords(),
    );
    // An attack's, a refused sensitive path's, and a served secret file's (#10912).
    expect(
      statement.query.split("AND multiSearchAnyCaseInsensitive(concat(")
        .length - 1,
    ).toBe(3);
    expect(statement.query).toMatch(
      /\) AND \(startsWith\(attributes\[\{p\d+:String\}\], '4'\) OR startsWith\(attributes\[\{p\d+:String\}\], '4'\)\)\) OR \(kind = /,
    );

    for (const key of TRACE_SCAN_ATTRIBUTE_KEYS.statusCode) {
      expect(bound(statement)).toContain(key);
    }

    // Balanced, so the scan's other conditions AND it as one.
    expect(statement.query.split("(").length).toBe(
      statement.query.split(")").length,
    );
  });

  /*
   * #10912: a server span whose URL holds the words of a file that holds
   * secrets leaves the database when it was answered with a 2xx too, to be
   * read for what the app sent - and an admin page's words are none of
   * those, so a WordPress site's own pages, which it serves, still stay.
   */
  test("a server span asking for a file that holds secrets leaves the database when it was answered with a 2xx", () => {
    expect(boundIncludes(statement)).toContainEqual(
      getTraceScanSecretFileWords(),
    );
    expect(statement.query).toMatch(
      /\) AND \(startsWith\(attributes\[\{p\d+:String\}\], '2'\) OR startsWith\(attributes\[\{p\d+:String\}\], '2'\)\)\) OR \(isLlmSpan = 1 AND /,
    );

    for (const adminWord of [
      "/wp-admin",
      "/wp-login.php",
      "/phpmyadmin",
      "/server-status",
      "/phpinfo.php",
    ]) {
      expect(getTraceScanSecretFileWords()).not.toContain(adminWord);
    }

    // Every word of a file that holds secrets is a sensitive path's too.
    for (const word of getTraceScanSecretFileWords()) {
      expect(getTraceScanSensitiveFileWords()).toContain(word);
    }

    // Its words are sent hex encoded, as the scan's others are (#6419).
    for (const word of getTraceScanSecretFileWords()) {
      expect(statement.query.toLowerCase()).not.toContain(word);
    }
  });

  test("pages in a fixed order, a window's first page from its start", () => {
    expect(statement.query).toContain(
      "ORDER BY createdAt ASC, traceId ASC, spanId ASC LIMIT {",
    );
    expect(bound(statement)).toContain(1000);
    expect(statement.query).not.toContain("OFFSET");
    expect(statement.query).not.toContain("createdAt >=");
  });

  test("reads when each span arrived, which says where a page ended", () => {
    expect(statement.query).toContain("startTime, createdAt, primaryEntityId,");
  });

  /*
   * #12358: the next page goes on from the span the page before ended at,
   * never from an offset into the window, which made ClickHouse read and
   * sort the window up to it again; the bound from below is what the
   * table's index of arrival seconds reads.
   */
  test("a page after the first goes on from the span after the page before's last: a later second, or later ids in its second", () => {
    const next: Statement = buildTraceCandidatesStatement({
      ...WINDOW,
      limit: 1000,
      after: SPAN_PAGE_END,
    });

    expect(echoStatementAsWritten(next)).toContain(
      "AND createdAt <= _CAST('2026-10-27 10:05:00', 'DateTime') AND createdAt >= _CAST('2026-10-27 10:02:17', 'DateTime') AND (createdAt > _CAST('2026-10-27 10:02:17', 'DateTime') OR (traceId > '4bf92f3577b34da6a3ce929d0e0e4736') OR (traceId = '4bf92f3577b34da6a3ce929d0e0e4736' AND spanId > '00f067aa0ba902b7')) AND retentionDate >= now() AND ",
    );
    expect(next.query).toContain(
      "ORDER BY createdAt ASC, traceId ASC, spanId ASC LIMIT {",
    );
    expect(next.query).not.toContain("OFFSET");
    // Balanced, so the candidate condition after it still ANDs as one.
    expect(next.query.split("(").length).toBe(next.query.split(")").length);
  });

  test("a window a scan from before #12358 stopped in, by a count of spans, passes over them once", () => {
    const resumed: Statement = buildTraceCandidatesStatement({
      ...WINDOW,
      limit: 1000,
      offset: 2000,
    });

    expect(resumed.query).toMatch(
      /ORDER BY createdAt ASC, traceId ASC, spanId ASC LIMIT \{p\d+:Int32\} OFFSET \{p\d+:Int32\}/,
    );
    expect(bound(resumed)).toContain(2000);
  });

  test("a place with other than a span's two ids is refused, never read as some other page", () => {
    expect(() => {
      buildTraceCandidatesStatement({
        ...WINDOW,
        limit: 1000,
        after: { createdAt: SPAN_PAGE_END.createdAt, keys: ["only-one"] },
      });
    }).toThrow("has 1 keys, and the read is ordered by 2 columns");
  });

  test("returns only the attributes it reads, not a span's dozens", () => {
    expect(statement.query).toContain("mapFilter((key, value) -> has({");
    expect(statement.query).toContain("attributes) AS attributes");
  });

  test("no marker is written into the SQL", () => {
    for (const marker of getTraceScanUrlMarkers()) {
      expect(statement.query.toLowerCase()).not.toContain(marker);
    }
  });

  /*
   * ClickHouse writes a failed read down with its parameters filled in, and
   * the scan reads the logs it is written in (issue #6419): the markers and
   * phrases go hex encoded, so neither the query it logs nor the URL the
   * client sends holds one. Nor does the plan ClickHouse makes of it and
   * prints at Trace or Debug (issue #10571): each list is decoded only as
   * the read runs, never folded into the condition the planner prints.
   */
  test("no marker or phrase is sent as written, in the query it logs, the URL or the plan it prints", () => {
    const echo: string = echoStatement(statement).toLowerCase();
    const url: string = statementUrlQuery(statement).toLowerCase();
    const planLines: string = clickHousePlanLogLines(
      echoStatementAsPlanned(statement),
    )
      .join("\n")
      .toLowerCase();

    for (const word of [
      ...getTraceScanUrlMarkers(),
      ...PROMPT_INJECTION_PHRASES,
      ...getTraceScanSensitiveFileWords(),
      ...getTraceScanSecretFileWords(),
    ]) {
      const lowered: string = word.toLowerCase();

      expect({ word, inEcho: echo.includes(lowered) }).toEqual({
        word,
        inEcho: false,
      });
      expect({ word, inUrl: url.includes(lowered) }).toEqual({
        word,
        inUrl: false,
      });
      expect({ word, inPlan: planLines.includes(lowered) }).toEqual({
        word,
        inPlan: false,
      });
    }

    expect(statement.query).toContain(
      "multiSearchAnyCaseInsensitive(llmUserMessagePreview, CAST(unhex(identity({p",
    );
  });

  test("each list of words is decoded only as the read runs: all four kept out of the plan", () => {
    const lists: Array<string> =
      statement.query.match(
        /CAST\(unhex\(identity\(\{p\d+:String\}\)\), 'Array\(String\)'\)/g,
      ) || [];

    expect(lists).toHaveLength(4);
    // No hex is left for the planner to fold into the condition it prints.
    expect(statement.query).not.toMatch(/unhex\(\{p\d+(?:_\d+)?:String\}\)/);
  });
});

// How many times a statement reads the network flows table.
function flowTableReads(statement: Statement): number {
  return (
    statement.query.split(` FROM ${getClickhouseDatabaseName()}.NetworkFlowV1 `)
      .length - 1
  );
}

describe("the flow reads", () => {
  test("a window's pairs are read once for port scans and large transfers: a scan counts service ports, a transfer every byte, each at least its threshold", () => {
    const statement: Statement = buildFlowPairsStatement({
      ...WINDOW,
      minPorts: 25,
      minBytes: 5 * 1024 * 1024 * 1024,
      limit: 50,
    });

    expect(flowTableReads(statement)).toBe(1);
    expectProjectFirst(statement);
    expect(statement.query).toContain(
      `uniqExactIf(dstPort, dstPort > 0 AND dstPort < ${EPHEMERAL_PORT_START}) AS ports`,
    );
    expect(statement.query).toContain("argMax(dstPort, octets) AS topPort");
    expect(statement.query).toMatch(
      /ports >= \{p\d+:Int32\} AS isPortScan, bytes >= \{p\d+:Int64\} AS isLargeTransfer/,
    );
    expect(statement.query).toContain(
      "GROUP BY srcIp, dstIp HAVING isPortScan OR isLargeTransfer)",
    );
    expect(statement.query).toContain("AND ingestedAt > {");
    expect(statement.query).toContain("AND flowStartAt >= {");
    expect(bound(statement)).toContain(25);
    // A byte threshold bound as a 64-bit number.
    expect(bound(statement)).toContain(5 * 1024 * 1024 * 1024);
    expect(bound(statement)).toContain(50);
    expectTimeLimited(statement);
  });

  test("each kind of pair is its own rows, the largest of each kind: scans by ports, transfers by bytes", () => {
    const statement: Statement = buildFlowPairsStatement({
      ...WINDOW,
      minPorts: 25,
      minBytes: 1024,
      limit: 50,
    });

    expect(statement.query).toContain(
      `ARRAY JOIN arrayConcat(if(isPortScan, [if(isProbe, '${FlowPairSignal.ProbePortScan}', '${FlowPairSignal.PortScan}')], []), if(isLargeTransfer, ['${FlowPairSignal.LargeTransfer}'], [])) AS signal`,
    );
    expect(statement.query).toContain(
      `ORDER BY signal ASC, if(signal = '${FlowPairSignal.LargeTransfer}', bytes, ports) DESC, srcIp ASC, dstIp ASC LIMIT {`,
    );
    expect(statement.query).toMatch(/LIMIT \{p\d+:Int32\} BY signal SETTINGS /);
  });

  test("a window's sweeps are read once, leaving out the ports clients reach many hosts on", () => {
    const statement: Statement = buildNetworkSweepsStatement({
      ...WINDOW,
      minHosts: 30,
      limit: 50,
    });

    expect(flowTableReads(statement)).toBe(1);
    expectProjectFirst(statement);
    expect(statement.query).toContain(
      `AND dstPort NOT IN (${SWEEP_IGNORED_PORTS.join(", ")})`,
    );
    expect(statement.query).toContain(
      "GROUP BY srcIp, dstPort HAVING hosts >= {",
    );
    expect(statement.query).toMatch(
      /ORDER BY isProbe ASC, hosts DESC, srcIp ASC, dstPort ASC LIMIT \{p\d+:Int32\} BY isProbe SETTINGS /,
    );
    expectTimeLimited(statement);
  });

  test("the threat-intel reads ask for the busiest addresses, then the traffic of the known ones", () => {
    const addresses: Statement = buildFlowAddressesStatement({
      ...WINDOW,
      limit: 5000,
    });
    const traffic: Statement = buildFlowsOfAddressesStatement({
      ...WINDOW,
      addresses: ["203.0.113.50", "198.51.100.9"],
      limit: 50,
    });

    expect(addresses.query).toContain("arrayJoin([srcIp, dstIp]) AS address");
    expect(addresses.query).toContain("ORDER BY flows DESC");
    // A network's addresses, kept out of ClickHouse's records (#11623).
    expect(traffic.query).toContain(
      "AND (srcIp IN ((SELECT arrayJoin(CAST(unhex(identity({",
    );
    expect(traffic.query).toContain(
      "OR dstIp IN ((SELECT arrayJoin(CAST(unhex(identity({",
    );
    expect(boundIncludes(traffic)).toContainEqual([
      "203.0.113.50",
      "198.51.100.9",
    ]);
    expect(traffic.query).not.toContain("203.0.113.50");
  });
});

/*
 * OneUptime's own probes' scans and sweeps, kept apart from everyone's in
 * the window's reads (#10429), and their destinations read again - all of
 * a window's in one read (#12245).
 */
describe("the flow reads of OneUptime's own probes", () => {
  const PROBES: Array<string> = ["10.0.0.250", "203.0.113.7"];

  test("the pairs and the sweeps mark the probes' rows, by the addresses bound as one parameter, and sum every source's flows", () => {
    for (const statement of [
      buildFlowPairsStatement({
        ...WINDOW,
        minPorts: 25,
        minBytes: 1024,
        limit: 50,
        probes: { addresses: PROBES },
      }),
      buildNetworkSweepsStatement({
        ...WINDOW,
        minHosts: 30,
        limit: 50,
        probes: { addresses: PROBES },
      }),
    ]) {
      expectProjectFirst(statement);
      expect(statement.query).toContain("srcIp IN ({");
      expect(statement.query).toContain("}) AS isProbe, ");
      expect(boundIncludes(statement)).toContainEqual(PROBES);
      expect(statement.query).not.toContain("10.0.0.250");
      // No source is held out of the read: a pair's or a sweep's rows are all of its flows.
      expect(statement.query).not.toContain("NOT IN ({");
      expect(statement.query).not.toContain(" AND srcIp IN (");
    }
  });

  test("with no probe addresses, no row is a probe's", () => {
    for (const probes of [undefined, { addresses: [] }]) {
      for (const statement of [
        buildFlowPairsStatement({
          ...WINDOW,
          minPorts: 25,
          minBytes: 1024,
          limit: 50,
          probes,
        }),
        buildNetworkSweepsStatement({
          ...WINDOW,
          minHosts: 30,
          limit: 50,
          probes,
        }),
      ]) {
        expect(statement.query).toContain(" 0 AS isProbe, ");
        expect(statement.query).not.toContain("srcIp IN");
      }
    }
  });

  test("the rows read again, in one read: each sweep's hosts on its port and each scan's service ports of its host, by protocol, in order", () => {
    const statement: Statement = buildProbeDestinationsStatement({
      ...WINDOW,
      sweeps: [
        { srcIp: "10.0.0.250", dstPort: 161 },
        { srcIp: "10.0.0.250", dstPort: 22 },
      ],
      scans: [
        { srcIp: "10.0.0.250", dstIp: "10.0.0.9" },
        { srcIp: "203.0.113.7", dstIp: "10.0.0.9" },
      ],
      limit: 20000,
    })!;

    expect(flowTableReads(statement)).toBe(2);
    expect(statement.query.split(" UNION ALL ")).toHaveLength(2);
    expectProjectFirst(statement);
    expect(statement.query.split(" WHERE projectId = {p")).toHaveLength(3);
    expect(statement.query.split("AND ingestedAt > {")).toHaveLength(3);
    expect(statement.query.split("AND flowStartAt >= {")).toHaveLength(3);
    expect(statement.query).toContain(
      `(SELECT '${ProbeDestinationKind.Sweep}' AS examined, srcIp, dstPort, dstIp, protocol, any(dstName) AS dstName, count() AS flows FROM `,
    );
    expect(statement.query).toContain(
      "GROUP BY srcIp, dstPort, dstIp, protocol ORDER BY srcIp ASC, dstPort ASC, dstIp ASC, protocol ASC LIMIT {",
    );
    expect(statement.query).toMatch(/LIMIT \{p\d+:Int32\} BY srcIp, dstPort\)/);
    expect(statement.query).toContain(
      `AND dstPort > 0 AND dstPort < ${EPHEMERAL_PORT_START} GROUP BY srcIp, dstIp, dstPort, protocol ORDER BY srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC LIMIT {`,
    );
    expect(statement.query).toMatch(/LIMIT \{p\d+:Int32\} BY srcIp, dstIp\)/);
    expect(statement.query).toContain(
      ") ORDER BY examined ASC, srcIp ASC, dstIp ASC, dstPort ASC, protocol ASC SETTINGS ",
    );
    // Each row named by its source and port, or its source and host.
    expect(boundIncludes(statement)).toContainEqual([
      "10.0.0.250 161",
      "10.0.0.250 22",
    ]);
    expect(boundIncludes(statement)).toContainEqual([
      "10.0.0.250 10.0.0.9",
      "203.0.113.7 10.0.0.9",
    ]);
    // Each source and host once, a set the bloom filters prune by.
    expect(boundIncludes(statement)).toContainEqual(["10.0.0.250"]);
    expect(boundIncludes(statement)).toContainEqual([
      "10.0.0.250",
      "203.0.113.7",
    ]);
    expect(boundIncludes(statement)).toContainEqual(["10.0.0.9"]);
    expect(bound(statement)).toContain(20000);
    expectTimeLimited(statement);
  });

  test("the sources, hosts and rows read again are kept out of ClickHouse's records", () => {
    const statement: Statement = buildProbeDestinationsStatement({
      ...WINDOW,
      sweeps: [{ srcIp: "10.0.0.250", dstPort: 161 }],
      scans: [{ srcIp: "10.0.0.250", dstIp: "10.0.0.9" }],
      limit: 20000,
    })!;

    for (const condition of [
      "AND srcIp IN (SELECT arrayJoin(CAST(unhex(identity({",
      "AND concat(srcIp, ' ', toString(dstPort)) IN (SELECT arrayJoin(CAST(unhex(identity({",
      "AND dstIp IN (SELECT arrayJoin(CAST(unhex(identity({",
      "AND concat(srcIp, ' ', dstIp) IN (SELECT arrayJoin(CAST(unhex(identity({",
    ]) {
      expect(statement.query).toContain(condition);
    }

    expect(statement.query).not.toContain("10.0.0.250");
    expect(statement.query).not.toContain("10.0.0.9");
    expect(JSON.stringify(statement.query_params)).not.toContain("10.0.0");
  });

  test("only the kinds of rows asked about are read, and nothing when there are none", () => {
    const sweeps: Statement = buildProbeDestinationsStatement({
      ...WINDOW,
      sweeps: [{ srcIp: "10.0.0.250", dstPort: 161 }],
      scans: [],
      limit: 20000,
    })!;
    const scans: Statement = buildProbeDestinationsStatement({
      ...WINDOW,
      sweeps: [],
      scans: [{ srcIp: "10.0.0.250", dstIp: "10.0.0.9" }],
      limit: 20000,
    })!;

    expect(flowTableReads(sweeps)).toBe(1);
    expect(sweeps.query).not.toContain("UNION ALL");
    expect(sweeps.query).not.toContain(`'${ProbeDestinationKind.Scan}'`);
    expect(flowTableReads(scans)).toBe(1);
    expect(scans.query).not.toContain(`'${ProbeDestinationKind.Sweep}'`);
    expect(
      buildProbeDestinationsStatement({
        ...WINDOW,
        sweeps: [],
        scans: [],
        limit: 20000,
      }),
    ).toBeNull();
  });
});

describe("the audit log reads", () => {
  test("a page of the records about what security cares for, in a fixed order", () => {
    const statement: Statement = buildAuditRecordsStatement({
      projectId: PROJECT_ID,
      arrivedAfter: WINDOW.arrivedAfter,
      arrivedUntil: WINDOW.arrivedUntil,
      limit: 1000,
      offset: 0,
    });

    expect(statement.query).toContain(
      `FROM ${getClickhouseDatabaseName()}.AuditLogV2`,
    );
    expectProjectFirst(statement);
    expect(statement.query).toContain("AND resourceType IN ({");
    expect(boundIncludes(statement)).toContainEqual([
      ...AUDIT_SECURITY_RESOURCE_TYPES,
    ]);
    expect(statement.query).toContain("ORDER BY createdAt ASC, _id ASC");
    expect(statement.query).not.toContain("OFFSET");
    expect(statement.query).not.toContain("API Key");
  });

  test("a page of records after the first goes on from the record after the page before's last (#12358)", () => {
    const statement: Statement = buildAuditRecordsStatement({
      projectId: PROJECT_ID,
      arrivedAfter: WINDOW.arrivedAfter,
      arrivedUntil: WINDOW.arrivedUntil,
      limit: 1000,
      after: {
        createdAt: new Date("2026-10-27T10:03:09.000Z"),
        keys: ["0192f1a0-0000-7000-8000-000000000777"],
      },
    });

    expect(echoStatementAsWritten(statement)).toContain(
      "AND createdAt <= _CAST('2026-10-27 10:05:00', 'DateTime') AND createdAt >= _CAST('2026-10-27 10:03:09', 'DateTime') AND (createdAt > _CAST('2026-10-27 10:03:09', 'DateTime') OR (_id > '0192f1a0-0000-7000-8000-000000000777')) AND resourceType IN (",
    );
    expect(statement.query).toContain(
      "ORDER BY createdAt ASC, _id ASC LIMIT {",
    );
    expect(statement.query).not.toContain("OFFSET");
  });

  test("a mass delete sums one actor's deletes, with aliases that never shadow a column", () => {
    const statement: Statement = buildMassDeleteStatement({
      projectId: PROJECT_ID,
      arrivedAfter: WINDOW.arrivedAfter,
      arrivedUntil: WINDOW.arrivedUntil,
      minDeletes: 25,
      limit: 20,
    });

    expectProjectFirst(statement);
    expect(statement.query).toContain("AND action = {");
    expect(bound(statement)).toContain("Delete");
    expect(statement.query).toContain("toString(userId) AS actorUserId");
    expect(statement.query).not.toMatch(/ AS userId\b/);
  });

  test("a mass delete's actor is its kind and its id: every workflow, and OneUptime itself, apart (#10430)", () => {
    const statement: Statement = buildMassDeleteStatement({
      projectId: PROJECT_ID,
      arrivedAfter: WINDOW.arrivedAfter,
      arrivedUntil: WINDOW.arrivedUntil,
      minDeletes: 25,
      limit: 20,
    });

    expect(statement.query).toContain(
      "GROUP BY userType, userId, apiKeyId, workflowId HAVING deletes >= {",
    );
    expect(statement.query).toContain("ifNull(userType, '') AS actorUserType");
    expect(statement.query).toContain(
      "toString(workflowId) AS actorWorkflowId",
    );
    // A workflow is named as the latest of its entries in the window name it.
    expect(statement.query).toContain(
      "argMax(ifNull(workflowName, ''), createdAt) AS actorWorkflowName",
    );
    expect(statement.query).toContain(
      "argMax(ifNull(workflowRunAs, ''), createdAt) AS actorWorkflowRunAs",
    );
    expect(statement.query).toContain(
      "argMax(ifNull(workflowRunAsGiverName, ''), createdAt) AS actorWorkflowRunAsGivenBy",
    );
    // No alias takes the name of a column it is read from.
    for (const column of [
      "userType",
      "workflowId",
      "workflowName",
      "workflowRunAs",
      "workflowRunAsCustomRoleName",
      "workflowRunAsGiverName",
      "workflowRunAsGiverApiKeyId",
    ]) {
      expect([column, statement.query.includes(` AS ${column},`)]).toEqual([
        column,
        false,
      ]);
    }
  });

  test("a page of records reads which workflow made each change, and what it ran as", () => {
    const statement: Statement = buildAuditRecordsStatement({
      projectId: PROJECT_ID,
      arrivedAfter: WINDOW.arrivedAfter,
      arrivedUntil: WINDOW.arrivedUntil,
      limit: 1000,
      offset: 0,
    });

    expect(statement.query).toContain(
      "mcpClientName, workflowId, workflowName, workflowRunAs, workflowRunAsCustomRoleName, workflowRunAsGiverApiKeyId, workflowRunAsGiverName FROM",
    );
  });
});

describe("the session replay read", () => {
  const statement: Statement = buildRumUserCountriesStatement({
    projectId: PROJECT_ID,
    arrivedAfter: WINDOW.arrivedAfter,
    arrivedUntil: WINDOW.arrivedUntil,
    startedAfter: new Date("2026-10-27T08:05:00.000Z"),
    sessionsPerUser: 20,
    limit: 50,
  });

  test("reads the newest version of each session, then groups them by user", () => {
    expect(statement.query).toContain(
      `FROM ${getClickhouseDatabaseName()}.RumSessionV1`,
    );
    expectProjectFirst(statement);
    expect(statement.query).toContain(
      "argMax(identifiedUserKey, version) AS userKey",
    );
    expect(statement.query).toContain("GROUP BY rumApplicationId, sessionId");
    expect(statement.query).toContain(
      "HAVING uniqExact(country) >= 2 AND max(arrivedAt) > {",
    );
  });

  test("the sessions a user returns is a literal of the aggregate, not a parameter", () => {
    expect(statement.query).toContain("groupArray(20)(tuple(");
  });

  test("no alias reuses a column the inner query filters on", () => {
    expect(statement.query).toContain("min(startTime) AS sessionStart");
    expect(statement.query).not.toMatch(/ AS startTime\b/);
    expect(statement.query).not.toMatch(/ AS countryCode\b/);
  });
});
