import { canonicalObservableSql } from "../../../Server/Utils/SecurityEvent/ThreatIntel/IndicatorRangeSql";
import ThreatIntelIndicatorService, {
  ActiveIndicator,
  IndicatorMatchGroup,
  LOOKUP_VALUES_MAX_BYTES,
  RANGE_CANDIDATES_PER_LOOKUP,
  StoredIndicatorVersion,
  chunkLookupValues,
  getBestIndicatorByMatchedValue,
  getIndicatorMatchedValue,
  mergeIndicatorMatchGroups,
} from "../../../Server/Services/ThreatIntelIndicatorService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import AnalyticsTableName from "../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { getJestSpyOn } from "../../Spy";
import {
  findAliasShadows,
  findAliasesSpellingColumns,
} from "../../Helpers/ClickhouseAliasScan";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * The SQL contract of the threat-intel indicator queries. The table is
 * ReplacingMergeTree with asynchronous merges, so every "current state"
 * read here MUST be version-aware — argMax(column, version) GROUP BY the
 * identity — and "active" MUST be a query predicate on the resolved
 * latest version (validity window + not revoked), never an assumption
 * that TTL already removed expired rows. None of that is visible from a
 * TypeScript call site, so this file pins the rendered statements.
 *
 * Every service boundary is stubbed: executeQuery captures the Statement,
 * and the database handle only supplies the schema name. No ClickHouse:
 * App/Tests/Workers/Jobs/ThreatIntel/ThreatIntelClickhouse runs the same
 * statements on a real server, under both of its analyzers.
 *
 * Issue #5157: every one of these statements failed on every ClickHouse
 * with ILLEGAL_AGGREGATION, because an alias spelled a column another
 * aggregate of its SELECT read (`max(confidence) AS confidence` beside
 * `argMax(stixId, confidence)`, `max(version) AS version` beside
 * `argMax(validFrom, version)`). Each statement is held to the strict rule
 * below: no alias is a name its SELECT reads, its own expression included.
 */

// No alias of the statement spells a name its SELECT reads (issue #5157).
function expectNoAliasSpellingAColumn(query: string): void {
  expect(findAliasesSpellingColumns(query)).toEqual([]);
  expect(findAliasShadows(query)).toEqual([]);
}

type Spy = ReturnType<typeof getJestSpyOn>;

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const FEED_ID: ObjectID = new ObjectID("11111111-1111-4111-8111-111111111111");
const NOW: Date = new Date("2026-08-27T12:00:00.000Z");
const DATABASE_NAME: string = "oneuptime";

function stubExecuteQuery(rows?: Array<JSONObject>): Spy {
  getJestSpyOn(
    ThreatIntelIndicatorService.database,
    "getDatasourceOptions",
  ).mockReturnValue({ database: DATABASE_NAME } as never);

  const fakeResult: Results = {
    json: (): Promise<unknown> => {
      return Promise.resolve(rows === undefined ? {} : { data: rows });
    },
  } as unknown as Results;

  return getJestSpyOn(
    ThreatIntelIndicatorService,
    "executeQuery",
  ).mockResolvedValue(fakeResult as never);
}

function capturedQueryText(spy: Spy): string {
  expect(spy).toHaveBeenCalledTimes(1);
  return (spy.mock.calls[0]![0] as Statement).query;
}

// Every query a call made, in order.
function capturedQueryTexts(spy: Spy): Array<string> {
  return spy.mock.calls.map((call: Array<unknown>): string => {
    return (call[0] as Statement).query;
  });
}

// A parameter's text sent hex encoded, kept out of ClickHouse's records (#11623).
const HEX_TEXT_PATTERN: RegExp = /^(?:[0-9a-f]{2})+$/;
// A piece of a long hex parameter: p3_0, p3_1, ...
const PIECE_KEY_PATTERN: RegExp = /^(p\d+)_(\d+)$/;

/*
 * What a statement sends ClickHouse, one text a parameter, as ClickHouse
 * decodes it: a value kept out of the plan goes as hex, a long one in
 * pieces (Statement), and is read back here as the text it was.
 */
function sentTextsOf(statement: Statement): Array<string> {
  const params: Record<string, unknown> = (statement.query_params ||
    {}) as Record<string, unknown>;
  const pieces: Map<string, Array<[number, string]>> = new Map();
  const texts: Array<string> = [];

  for (const [key, value] of Object.entries(params)) {
    const piece: RegExpMatchArray | null = key.match(PIECE_KEY_PATTERN);

    if (piece && typeof value === "string") {
      const list: Array<[number, string]> = pieces.get(piece[1]!) || [];

      list.push([Number(piece[2]), value]);
      pieces.set(piece[1]!, list);
      continue;
    }

    texts.push(
      typeof value === "string" && HEX_TEXT_PATTERN.test(value)
        ? Buffer.from(value, "hex").toString("utf8")
        : JSON.stringify(value),
    );
  }

  for (const list of pieces.values()) {
    list.sort((a: [number, string], b: [number, string]): number => {
      return a[0] - b[0];
    });
    texts.push(
      Buffer.from(
        list
          .map(([, hex]: [number, string]): string => {
            return hex;
          })
          .join(""),
        "hex",
      ).toString("utf8"),
    );
  }

  return texts;
}

/*
 * The read of which lengths a project's or a feed's address ranges have
 * (#11518), which the lookups of addresses and each check ask first.
 */
function isRangeLengthsRead(query: string): boolean {
  return query.includes("SELECT DISTINCT indicatorType AS rangeType");
}

beforeEach(() => {
  // The lookups remember a project's range lengths: each test reads its own.
  ThreatIntelIndicatorService.clearRangePrefixLengthsCache();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("ThreatIntelIndicatorService.hasIndicatorsForProject", () => {
  test("is a bounded existence probe with a bound projectId", async () => {
    const spy: Spy = stubExecuteQuery([{ "1": 1 }]);

    const result: boolean =
      await ThreatIntelIndicatorService.hasIndicatorsForProject(PROJECT_ID);

    expect(result).toBe(true);

    const query: string = capturedQueryText(spy);
    expect(query).toContain("SELECT 1 FROM");
    expect(query).toContain(
      `${DATABASE_NAME}.${AnalyticsTableName.ThreatIntelIndicator}`,
    );
    expect(query).toContain("LIMIT 1");
    // The tenant id is a bound parameter, never inlined.
    expect(query).not.toContain(PROJECT_ID.toString());
  });

  test("no rows means false, including a body with no data key", async () => {
    stubExecuteQuery([]);
    expect(
      await ThreatIntelIndicatorService.hasIndicatorsForProject(PROJECT_ID),
    ).toBe(false);

    jest.restoreAllMocks();

    stubExecuteQuery(undefined);
    expect(
      await ThreatIntelIndicatorService.hasIndicatorsForProject(PROJECT_ID),
    ).toBe(false);
  });
});

describe("ThreatIntelIndicatorService.findActiveIndicatorsByValues", () => {
  test("returns [] for an empty value list without touching the database", async () => {
    const spy: Spy = stubExecuteQuery([]);

    const result: Array<ActiveIndicator> =
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values: [],
        now: NOW,
      });

    expect(result).toEqual([]);
    expect(spy).not.toHaveBeenCalled();
  });

  test("resolves versions per FULL identity, then collapses per (feed, value) keeping any active identity", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: ["evil.example", "198.51.100.7"],
      now: NOW,
    });

    /*
     * The values themselves, then - for the address among them - which
     * lengths the project's ranges have: none here, so nothing more.
     */
    const queries: Array<string> = capturedQueryTexts(spy);

    expect(queries).toHaveLength(2);
    expect(isRangeLengthsRead(queries[1]!)).toBe(true);

    const query: string = queries[0]!;

    // Version-aware current state: argMax over every read column.
    expect(query).toContain("argMax(confidence, version) AS confidenceLatest");
    expect(query).toContain("argMax(feedName, version) AS feedNameLatest");
    expect(query).toContain("argMax(revoked, version) AS revokedLatest");
    expect(query).toContain("argMax(validUntil, version) AS validUntilLatest");
    expect(query).toContain("stixId AS identityStixId");

    /*
     * THE regression pin for the revoked-duplicate masking bug: version
     * resolution must group by the full ReplacingMergeTree identity —
     * stixId INCLUDED — or the latest-modified STIX object sharing a
     * value (a revocation of a superseded duplicate, say) masks another
     * object's still-active claim.
     */
    expect(query).toContain("GROUP BY feedId, indicatorValue, stixId");

    // Active is a predicate over each RESOLVED identity...
    expect(query).toContain("HAVING revokedLatest = false");
    expect(query).toContain("validFromLatest <=");
    expect(query).toContain("validUntilLatest >");

    /*
     * ...and only the surviving (active) identities collapse to one row
     * per (feed, value), the highest-confidence one representing it.
     */
    expect(query).toContain(") GROUP BY feedId, indicatorValue");
    expect(query).toContain(
      "argMax(identityStixId, confidenceLatest) AS stixId",
    );
    expect(query).toContain(
      "argMax(feedNameLatest, confidenceLatest) AS feedName",
    );
    expect(query).toContain("max(confidenceLatest) AS confidence");

    // The value list rides as a bound array parameter.
    expect(query).toContain("indicatorValue IN");
    expect(query).not.toContain("evil.example");
  });

  test("no alias spells a name its SELECT reads, at either level (issue #5157)", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: ["evil.example"],
      now: NOW,
    });

    const query: string = capturedQueryText(spy);

    expectNoAliasSpellingAColumn(query);
    // What issue #5157's statement wrote: an aggregate inside an aggregate.
    expect(query).not.toContain("max(confidence) AS confidence");
    expect(query).not.toContain("argMax(stixId, confidence)");
  });

  test("maps result rows onto ActiveIndicator with numeric confidence", async () => {
    stubExecuteQuery([
      {
        indicatorValue: "evil.example",
        feedId: FEED_ID.toString(),
        feedName: "Test Feed",
        stixId: "indicator--0001",
        indicatorType: "domain-name",
        indicatorName: "C2",
        confidence: "85",
      },
    ]);

    const result: Array<ActiveIndicator> =
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values: ["evil.example"],
        now: NOW,
      });

    expect(result).toEqual([
      {
        indicatorValue: "evil.example",
        feedId: FEED_ID.toString(),
        feedName: "Test Feed",
        stixId: "indicator--0001",
        indicatorType: "domain-name",
        indicatorName: "C2",
        confidence: 85,
      },
    ]);
  });

  /*
   * One lookup's values travel as one query parameter, and ClickHouse
   * refuses one over 128 KiB ("Field value too long"): 5,000 host names,
   * the enricher's chunk, failed the whole lookup, so no event of the
   * batch was tagged. They are asked in lookups ClickHouse takes.
   */
  test("a batch of values larger than one parameter takes is asked in several lookups, every value once", async () => {
    const values: Array<string> = [];

    for (let index: number = 0; index < 5000; index++) {
      values.push(`host-${index}.corp.example.com`);
    }

    const spy: Spy = stubExecuteQuery([]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values,
      now: NOW,
    });

    // What each lookup sent, one text a parameter.
    const lookups: Array<Array<string>> = spy.mock.calls.map(
      (call: Array<unknown>): Array<string> => {
        return sentTextsOf(call[0] as Statement);
      },
    );
    const asked: Array<string> = lookups
      .flat()
      .join(" ")
      .match(/host-\d+\.corp\.example\.com/g) as Array<string>;

    // No address among them: the values' lookups alone.
    expect(lookups.length).toBe(chunkLookupValues(values).length);
    expect(lookups.length).toBeGreaterThan(1);
    // Every value once, in its order.
    expect(asked).toEqual(values);

    for (const texts of lookups) {
      for (const text of texts) {
        expect(text.length).toBeLessThanOrEqual(LOOKUP_VALUES_MAX_BYTES);
      }
    }
  });

  test("each lookup's rows are the answer's, in the values' order", async () => {
    const values: Array<string> = [];

    for (let index: number = 0; index < 4000; index++) {
      values.push(`host-${index}.corp.example.com`);
    }

    const rowOf: (value: string) => JSONObject = (
      value: string,
    ): JSONObject => {
      return {
        indicatorValue: value,
        feedId: FEED_ID.toString(),
        feedName: "Test Feed",
        stixId: "list",
        indicatorType: "domain-name",
        indicatorName: "",
        confidence: 70,
      };
    };
    const chunks: Array<Array<string>> = chunkLookupValues(values);

    getJestSpyOn(
      ThreatIntelIndicatorService.database,
      "getDatasourceOptions",
    ).mockReturnValue({ database: DATABASE_NAME } as never);

    let call: number = 0;

    getJestSpyOn(
      ThreatIntelIndicatorService,
      "executeQuery",
    ).mockImplementation((() => {
      // The first value of each lookup is an indicator.
      const rows: Array<JSONObject> = [rowOf(chunks[call++]![0]!)];

      return Promise.resolve({
        json: (): Promise<unknown> => {
          return Promise.resolve({ data: rows });
        },
      } as unknown as Results);
    }) as never);

    const found: Array<ActiveIndicator> =
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values,
        now: NOW,
      });

    expect(
      found.map((indicator: ActiveIndicator): string => {
        return indicator.indicatorValue;
      }),
    ).toEqual(
      chunks.map((chunk: Array<string>): string => {
        return chunk[0]!;
      }),
    );
  });
});

describe("chunkLookupValues", () => {
  test("keeps every value, in order, each lookup within the bytes given", () => {
    expect(chunkLookupValues([])).toEqual([]);
    // In brackets, each value quoted and separated: 2 bytes, and 3 more than each value.
    expect(chunkLookupValues(["aaaa", "bbbb", "cccc"], 16)).toEqual([
      ["aaaa", "bbbb"],
      ["cccc"],
    ]);
    expect(chunkLookupValues(["aaaa", "bbbb", "cccc"], 23)).toEqual([
      ["aaaa", "bbbb", "cccc"],
    ]);
  });

  test("counts a value's bytes as UTF-8, and its escaped quotes and backslashes", () => {
    // "é" is two bytes; a quote is escaped with one more.
    expect(chunkLookupValues(["éé", "x"], 12)).toEqual([["éé"], ["x"]]);
    expect(chunkLookupValues(["éé", "x"], 13)).toEqual([["éé", "x"]]);
    expect(chunkLookupValues(["o'neil", "x"], 15)).toEqual([["o'neil"], ["x"]]);
    expect(chunkLookupValues(["o'neil", "x"], 16)).toEqual([["o'neil", "x"]]);
  });

  test("a value longer than a lookup takes is a lookup of its own", () => {
    const long: string = "x".repeat(100);

    expect(chunkLookupValues(["a", long, "b"], 50)).toEqual([
      ["a"],
      [long],
      ["b"],
    ]);
  });

  test("5,000 of a batch's host names make lookups well inside ClickHouse's 128 KiB", () => {
    const values: Array<string> = [];

    for (let index: number = 0; index < 5000; index++) {
      values.push(`host-${index}.corp.example.com`);
    }

    // As one parameter they passed the limit, which is why they failed.
    expect(JSON.stringify(values).length).toBeGreaterThan(128 * 1024);

    for (const chunk of chunkLookupValues(values)) {
      expect(JSON.stringify(chunk).length).toBeLessThan(128 * 1024);
    }
  });
});

describe("ThreatIntelIndicatorService.findIndicatorMatches", () => {
  async function callFindIndicatorMatches(): Promise<
    Array<IndicatorMatchGroup>
  > {
    return ThreatIntelIndicatorService.findIndicatorMatches({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
      startTime: new Date("2026-08-27T11:00:00.000Z"),
      endTime: new Date("2026-08-27T12:00:00.000Z"),
      maxGroups: 100,
    });
  }

  test("joins the events window against this feed's active indicators, case-insensitively", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await callFindIndicatorMatches();

    // The join of values, then which lengths the feed's ranges have: none here.
    const queries: Array<string> = capturedQueryTexts(spy);

    expect(queries).toHaveLength(2);
    expect(isRangeLengthsRead(queries[1]!)).toBe(true);

    const query: string = queries[0]!;

    // Events side: the SecurityEvent table, per-value via ARRAY JOIN.
    expect(query).toContain(
      `${DATABASE_NAME}.${AnalyticsTableName.SecurityEvent} AS e`,
    );
    expect(query).toContain("ARRAY JOIN e.observables AS matchedObservable");

    /*
     * GLOBAL join: events and indicators shard differently, so a local
     * per-shard join would silently miss cross-shard matches on a
     * cluster.
     */
    expect(query).toContain("GLOBAL INNER JOIN");

    /*
     * Case-insensitive equality: observables preserve source casing,
     * indicator values are stored lowercased.
     */
    expect(query).toContain(
      `ON ${canonicalObservableSql("matchedObservable")} = i.indicatorValue`,
    );

    /*
     * The indicator side is version-aware PER FULL IDENTITY (stixId in
     * the GROUP BY — the revoked-duplicate masking regression pin),
     * active-filtered per identity, and only then collapsed to one row
     * per value so matchCount counts events, never events x identities.
     */
    expect(query).toContain("argMax(revoked, version) AS revokedLatest");
    expect(query).toContain("GROUP BY indicatorValue, stixId");
    expect(query).toContain("HAVING revokedLatest = false");
    expect(query).toContain(") GROUP BY indicatorValue");
    expect(query).toContain(
      "argMax(identityStixId, confidenceLatest) AS stixId",
    );
    expect(query).toContain("max(confidenceLatest) AS confidence");

    /*
     * Findings never feed the matcher — Sigma's and our own class-2004
     * rows are excluded, which is also what keeps the write-back
     * loop-free.
     */
    expect(query).toContain("e.classUid !=");

    expect(query).toContain("GROUP BY i.indicatorValue");
    expect(query).toContain("ORDER BY matchCount DESC");
  });

  test("no alias spells a name its SELECT reads, at any of its three levels (issue #5157)", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await callFindIndicatorMatches();

    const [query, rangeLengths] = capturedQueryTexts(spy);

    expectNoAliasSpellingAColumn(rangeLengths!);
    expectNoAliasSpellingAColumn(query!);
    expect(query).not.toContain("max(confidence) AS confidence");
    // The outer level reads the joined columns by their table's name.
    expect(query).toContain("any(i.confidence) AS confidence");
    expect(query).toContain("any(i.stixId) AS stixId");
  });

  test("maps grouped rows onto IndicatorMatchGroup", async () => {
    stubExecuteQuery([
      {
        indicatorValue: "evil.example",
        stixId: "indicator--0001",
        indicatorType: "domain-name",
        indicatorName: "C2",
        confidence: 85,
        matchCount: "4",
        sampleMessage: "outbound to evil.example",
        sampleObservables: ["evil.example", "web-01"],
      },
    ]);

    const result: Array<IndicatorMatchGroup> = await callFindIndicatorMatches();

    expect(result).toEqual([
      {
        indicatorValue: "evil.example",
        stixId: "indicator--0001",
        indicatorType: "domain-name",
        indicatorName: "C2",
        confidence: 85,
        matchCount: 4,
        sampleMessage: "outbound to evil.example",
        sampleObservables: ["evil.example", "web-01"],
      },
    ]);
  });

  test("a body with no data key maps to an empty result, not a crash", async () => {
    stubExecuteQuery(undefined);

    expect(await callFindIndicatorMatches()).toEqual([]);
  });
});

describe("ThreatIntelIndicatorService.findLatestVersionsByStixIds", () => {
  test("returns [] for an empty id list without touching the database", async () => {
    const spy: Spy = stubExecuteQuery([]);

    expect(
      await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        stixIds: [],
      }),
    ).toEqual([]);
    expect(spy).not.toHaveBeenCalled();
  });

  test("reads the latest version and the retention high-water mark per (stixId, value) identity", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
      stixIds: ["indicator--0001"],
    });

    const query: string = capturedQueryText(spy);

    expect(query).toContain("GROUP BY stixId, indicatorValue");
    expect(query).toContain("max(version) AS versionLatest");
    /*
     * max, not argMax: the poller's monotonic-retention clamp needs the
     * highest retention any version ever carried, not the latest
     * version's own.
     */
    expect(query).toContain("max(retentionDate) AS retentionDateHighest");
    expect(query).toContain("argMax(validUntil, version) AS validUntilLatest");
    expect(query).toContain("argMax(validFrom, version) AS validFromLatest");
    expect(query).toContain("argMax(confidence, version) AS confidenceLatest");
    // Deliberately NO active predicate — retraction must see dead rows too.
    expect(query).not.toContain("HAVING");
    expect(query).toContain("stixId IN");
    expect(query).not.toContain("indicator--0001");
  });

  test("no alias spells a name its SELECT reads: every aggregate reads version (issue #5157)", async () => {
    const spy: Spy = stubExecuteQuery([]);

    await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
      stixIds: ["indicator--0001"],
    });

    const query: string = capturedQueryText(spy);

    expectNoAliasSpellingAColumn(query);
    // What issue #5157's first line quotes: max(version) inside every argMax.
    expect(query).not.toContain("max(version) AS version,");
  });

  test("maps rows with numeric version and confidence", async () => {
    stubExecuteQuery([
      {
        stixId: "indicator--0001",
        indicatorValue: "evil.example",
        indicatorTypeLatest: "domain-name",
        indicatorNameLatest: "C2",
        confidenceLatest: "85",
        versionLatest: "1756000000000",
        validFromLatest: "2026-08-01 00:00:00",
        validUntilLatest: "2026-12-31 00:00:00",
        retentionDateHighest: "2027-01-01",
      },
    ]);

    const result: Array<StoredIndicatorVersion> =
      await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        stixIds: ["indicator--0001"],
      });

    expect(result).toEqual([
      {
        stixId: "indicator--0001",
        indicatorValue: "evil.example",
        indicatorType: "domain-name",
        indicatorName: "C2",
        confidence: 85,
        version: 1756000000000,
        validFrom: "2026-08-01 00:00:00",
        validUntil: "2026-12-31 00:00:00",
        retentionDate: "2027-01-01",
        revoked: false,
      },
    ]);
  });

  test("says whether the latest version of each identity revoked it", async () => {
    const spy: Spy = stubExecuteQuery([
      {
        stixId: "crowdsec-decision:7",
        indicatorValue: "192.0.2.7",
        revokedLatest: true,
      },
      {
        stixId: "crowdsec-decision:8",
        indicatorValue: "192.0.2.8",
        revokedLatest: false,
      },
    ]);

    const result: Array<StoredIndicatorVersion> =
      await ThreatIntelIndicatorService.findLatestVersionsByStixIds({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        stixIds: ["crowdsec-decision:7", "crowdsec-decision:8"],
      });

    expect(capturedQueryText(spy)).toContain(
      "argMax(revoked, version) AS revokedLatest",
    );
    expect(
      result.map((version: StoredIndicatorVersion): boolean => {
        return version.revoked;
      }),
    ).toEqual([true, false]);
  });
});

describe("ThreatIntelIndicatorService.findActiveValuesForFeed", () => {
  /*
   * The list poller's read: the values one feed's identity (a list's
   * single stixId) holds active now, so a new copy of the list can let go
   * of the values it no longer has.
   */
  test("reads one feed's identity, resolved version-aware, active now and bounded", async () => {
    const spy: Spy = stubExecuteQuery([
      { indicatorValue: "192.0.2.1", indicatorTypeLatest: "ipv4-addr" },
    ]);

    const held: Array<{ indicatorValue: string; indicatorType: string }> =
      await ThreatIntelIndicatorService.findActiveValuesForFeed({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        stixId: "list",
        now: NOW,
        limit: 100000,
      });

    expect(held).toEqual([
      { indicatorValue: "192.0.2.1", indicatorType: "ipv4-addr" },
    ]);

    expect(spy).toHaveBeenCalledTimes(1);
    const statement: Statement = spy.mock.calls[0]![0] as Statement;

    expect(statement.query).toContain("GROUP BY indicatorValue");
    expect(statement.query).toContain(
      "argMax(indicatorType, version) AS indicatorTypeLatest",
    );
    expect(statement.query).toContain("HAVING revokedLatest = false");
    expect(statement.query).toContain("LIMIT");
    expectNoAliasSpellingAColumn(statement.query);

    // Every value is bound as a parameter, never written into the SQL.
    expect(statement.query).not.toContain(PROJECT_ID.toString());
    expect(statement.query).not.toContain(FEED_ID.toString());
    expect(Object.values(statement.query_params)).toEqual(
      expect.arrayContaining(["list", 100000]),
    );
  });

  test("a body with no data key holds nothing", async () => {
    stubExecuteQuery(undefined);

    expect(
      await ThreatIntelIndicatorService.findActiveValuesForFeed({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        stixId: "list",
        now: NOW,
        limit: 10,
      }),
    ).toEqual([]);
  });
});

/*
 * A watchlist that follows a feed matches an event's field against the
 * feed's active indicators of the list's kind, read where the rule runs:
 * the same version-aware resolution as every read here, as a subquery.
 */
describe("ThreatIntelIndicatorService.buildActiveValuesSubquery", () => {
  function subquery(): Statement {
    getJestSpyOn(
      ThreatIntelIndicatorService.database,
      "getDatasourceOptions",
    ).mockReturnValue({ database: DATABASE_NAME } as never);

    return ThreatIntelIndicatorService.buildActiveValuesSubquery({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
      indicatorTypes: ["ipv4-addr", "ipv6-addr"],
      now: NOW,
    });
  }

  test("the feed's values, lowercased, resolved per identity and active now", () => {
    const query: string = subquery().query;

    expect(query.startsWith("SELECT lowerUTF8(indicatorValue) FROM (")).toBe(
      true,
    );
    expect(query).toContain(
      `FROM ${DATABASE_NAME}.${AnalyticsTableName.ThreatIntelIndicator}`,
    );
    expect(query).toContain("argMax(revoked, version) AS revokedLatest");
    expect(query).toContain("GROUP BY indicatorValue, stixId");
    expect(query).toContain("HAVING revokedLatest = false");
    expect(query).toContain("validFromLatest <=");
    expect(query).toContain("validUntilLatest >");
    expect(query).toContain(") WHERE indicatorTypeLatest IN {");
    expectNoAliasSpellingAColumn(query);
  });

  test("the project, the feed, the time and the kinds are bound, never written into the text", () => {
    const statement: Statement = subquery();
    const values: Array<unknown> = Object.values(statement.query_params);

    expect(statement.query).not.toContain(PROJECT_ID.toString());
    expect(statement.query).not.toContain(FEED_ID.toString());
    expect(statement.query).not.toContain("ipv4-addr");
    expect(values).toContain(PROJECT_ID.toString());
    expect(values).toContain(FEED_ID.toString());
    expect(values).toContainEqual(["ipv4-addr", "ipv6-addr"]);
  });

  test("building it reads nothing", () => {
    const spy: Spy = getJestSpyOn(ThreatIntelIndicatorService, "executeQuery");

    subquery();

    expect(spy).not.toHaveBeenCalled();
  });
});

/*
 * ADDRESS RANGES (#11518). A range is kept by its text ("198.51.100.0/24"),
 * so an address is looked up by the text of each range that holds it, of
 * the lengths the project's ranges have; and each check joins the window's
 * addresses against the feed's ranges by the range of each such length an
 * address is in. Both are pinned here as statements; ThreatIntelRangesClickhouse
 * runs them against a real server.
 */
describe("ThreatIntelIndicatorService and address ranges", () => {
  // Answers each query a call makes with the rows given for it, in order.
  function stubQueries(answers: Array<Array<JSONObject> | undefined>): Spy {
    getJestSpyOn(
      ThreatIntelIndicatorService.database,
      "getDatasourceOptions",
    ).mockReturnValue({ database: DATABASE_NAME } as never);

    let call: number = 0;

    return getJestSpyOn(
      ThreatIntelIndicatorService,
      "executeQuery",
    ).mockImplementation((() => {
      const rows: Array<JSONObject> | undefined = answers[call++];

      return Promise.resolve({
        json: (): Promise<unknown> => {
          return Promise.resolve(rows === undefined ? {} : { data: rows });
        },
      } as unknown as Results);
    }) as never);
  }

  // What a call sent, its kept-out values decoded.
  function paramsOf(spy: Spy, call: number): string {
    return sentTextsOf(spy.mock.calls[call]![0] as Statement).join(" ");
  }

  const LENGTH_ROWS: Array<JSONObject> = [
    { rangeType: "ipv4-addr", rangeLength: 24 },
    { rangeType: "ipv6-addr", rangeLength: 64 },
    // Too broad to match, and a full address: never looked up.
    { rangeType: "ipv4-addr", rangeLength: 4 },
    { rangeType: "ipv4-addr", rangeLength: 32 },
    { rangeType: "url", rangeLength: 24 },
  ];

  const RANGE_ROW: JSONObject = {
    indicatorValue: "198.51.100.0/24",
    feedId: FEED_ID.toString(),
    feedName: "CrowdSec Console",
    stixId: "list",
    indicatorType: "ipv4-addr",
    indicatorName: "",
    confidence: 80,
  };

  test("the lengths a project's ranges have are read by family, too broad and full ones left out", async () => {
    const spy: Spy = stubQueries([LENGTH_ROWS]);

    expect(
      await ThreatIntelIndicatorService.findRangePrefixLengths({
        projectId: PROJECT_ID,
      }),
    ).toEqual({ 4: [24], 6: [64] });

    const query: string = capturedQueryText(spy);

    expect(isRangeLengthsRead(query)).toBe(true);
    expect(query).toContain("position(indicatorValue, '/') > 0");
    expect(query).not.toContain("feedId =");
    expect(paramsOf(spy, 0)).toContain(PROJECT_ID.toString());
    expectNoAliasSpellingAColumn(query);
  });

  test("one feed's lengths, given its id", async () => {
    const spy: Spy = stubQueries([[]]);

    await ThreatIntelIndicatorService.findRangePrefixLengths({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
    });

    expect(capturedQueryText(spy)).toContain("feedId =");
    expect(paramsOf(spy, 0)).toContain(FEED_ID.toString());
  });

  test("an address is looked up by each range of the project's lengths that holds it, and the range answers for it", async () => {
    const spy: Spy = stubQueries([[], LENGTH_ROWS, [RANGE_ROW]]);

    const found: Array<ActiveIndicator> =
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values: ["198.51.100.7", "evil.example", "2001:db8:1:2::9"],
        now: NOW,
      });

    const queries: Array<string> = capturedQueryTexts(spy);

    // The values, the lengths, then the ranges: one lookup, by value, as the first.
    expect(queries).toHaveLength(3);
    expect(isRangeLengthsRead(queries[1]!)).toBe(true);
    expect(queries[2]).toBe(queries[0]);
    expect(paramsOf(spy, 2)).toContain("198.51.100.0/24");
    expect(paramsOf(spy, 2)).toContain("2001:db8:1:2::/64");
    expect(paramsOf(spy, 2)).not.toContain("evil.example");
    expect(paramsOf(spy, 2)).not.toContain("198.51.100.7");

    expect(found).toEqual([
      {
        ...RANGE_ROW,
        confidence: 80,
        matchedValue: "198.51.100.7",
      },
    ]);
    expect(getIndicatorMatchedValue(found[0]!)).toBe("198.51.100.7");
  });

  test("a range that holds two of the addresses answers for each", async () => {
    stubQueries([[], LENGTH_ROWS, [RANGE_ROW]]);

    const found: Array<ActiveIndicator> =
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values: ["198.51.100.7", "198.51.100.8"],
        now: NOW,
      });

    expect(
      found.map((indicator: ActiveIndicator): string => {
        return `${getIndicatorMatchedValue(indicator)} in ${indicator.indicatorValue}`;
      }),
    ).toEqual([
      "198.51.100.7 in 198.51.100.0/24",
      "198.51.100.8 in 198.51.100.0/24",
    ]);
  });

  test("values that are no address ask nothing about ranges", async () => {
    const spy: Spy = stubQueries([[]]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: [
        "evil.example",
        "198.51.100.0/24",
        "e3b0c44298fc1c149afbf4c8996fb924",
      ],
      now: NOW,
    });

    expect(capturedQueryTexts(spy)).toHaveLength(1);
  });

  test("a project with no ranges answers with its values' own indicators alone", async () => {
    const spy: Spy = stubQueries([[], []]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: ["198.51.100.7"],
      now: NOW,
    });

    expect(capturedQueryTexts(spy)).toHaveLength(2);
  });

  test("a project's lengths are remembered, and read again once the poller writes its indicators", async () => {
    const spy: Spy = stubQueries([[], [], [], [], []]);

    for (let index: number = 0; index < 2; index++) {
      await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
        projectId: PROJECT_ID,
        values: ["198.51.100.7"],
        now: NOW,
      });
    }

    // The values twice, the lengths once.
    expect(capturedQueryTexts(spy).filter(isRangeLengthsRead)).toHaveLength(1);

    ThreatIntelIndicatorService.forgetRangePrefixLengths(PROJECT_ID);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: ["198.51.100.7"],
      now: NOW,
    });

    expect(capturedQueryTexts(spy).filter(isRangeLengthsRead)).toHaveLength(2);
  });

  test("many addresses' ranges are asked in lookups of at most a thousand", async () => {
    const addresses: Array<string> = [];

    for (let index: number = 0; index < 1500; index++) {
      addresses.push(`10.${Math.floor(index / 256)}.${index % 256}.1`);
    }

    const spy: Spy = stubQueries([
      [],
      [{ rangeType: "ipv4-addr", rangeLength: 24 }],
      [],
      [],
    ]);

    await ThreatIntelIndicatorService.findActiveIndicatorsByValues({
      projectId: PROJECT_ID,
      values: addresses,
      now: NOW,
    });

    const queries: Array<string> = capturedQueryTexts(spy);

    expect(queries).toHaveLength(4);

    const candidates: (call: number) => number = (call: number): number => {
      return (
        sentTextsOf(spy.mock.calls[call]![0] as Statement)
          .join(" ")
          .split("/24").length - 1
      );
    };

    expect(candidates(2)).toBe(RANGE_CANDIDATES_PER_LOOKUP);
    expect(candidates(3)).toBe(500);
  });

  test("a check joins the window's addresses against the feed's ranges, by family, length and range", async () => {
    const spy: Spy = stubQueries([
      [],
      LENGTH_ROWS,
      [
        {
          indicatorValue: "198.51.100.0/24",
          stixId: "list",
          indicatorType: "ipv4-addr",
          indicatorName: "",
          confidence: 80,
          matchCount: "3",
          sampleMessage: "inside the range",
          sampleObservables: ["198.51.100.7", "web-01"],
          rangeAddresses: ["198.51.100.7", "::ffff:198.51.100.9"],
        },
      ],
    ]);

    const matches: Array<IndicatorMatchGroup> =
      await ThreatIntelIndicatorService.findIndicatorMatches({
        projectId: PROJECT_ID,
        feedId: FEED_ID,
        startTime: new Date("2026-08-27T11:00:00.000Z"),
        endTime: NOW,
        maxGroups: 100,
      });

    expect(matches).toEqual([
      {
        indicatorValue: "198.51.100.0/24",
        stixId: "list",
        indicatorType: "ipv4-addr",
        indicatorName: "",
        confidence: 80,
        matchCount: 3,
        sampleMessage: "inside the range",
        sampleObservables: ["198.51.100.7", "web-01"],
        rangeAddresses: ["198.51.100.7", "::ffff:198.51.100.9"],
      },
    ]);

    const [, lengths, join] = capturedQueryTexts(spy);

    // The feed's own lengths: read for each check, never remembered.
    expect(lengths).toContain("feedId =");
    expect(join).toContain(
      `${DATABASE_NAME}.${AnalyticsTableName.SecurityEvent} AS e ARRAY JOIN arrayFlatten(arrayMap(__range_observable`,
    );
    // Each address paired with its family's lengths alone: the floors' lengths left out.
    expect(join).toContain("[(4, 24), (6, 64)]");
    expect(join).toContain("GLOBAL INNER JOIN");
    expect(join).toContain(
      "ON rangeCandidate.2 = i.rangeFamily AND rangeCandidate.3 = i.rangeLength",
    );
    // An event is counted once however many of its addresses a range holds.
    expect(join).toContain("uniqExact(e._id) AS matchCount");
    // A mapped address is IPv4, as NetworkAddressBlock reads one.
    expect(join).toContain("toIPv6('::ffff:0.0.0.0')");
    // The feed's active ranges, version-aware, the too-broad left out whenever stored.
    expect(join).toContain("argMax(revoked, version) AS revokedLatest");
    expect(join).toContain("GROUP BY indicatorValue, stixId");
    expect(join).toContain(">= 8");
    expect(join).toContain(">= 16");
    expect(join).toContain("e.classUid !=");
    expect(join).toContain("ORDER BY matchCount DESC");
    expectNoAliasSpellingAColumn(join!);

    // Every value bound: the project, the feed and the window never written in.
    expect(join).not.toContain(PROJECT_ID.toString());
    expect(join).not.toContain(FEED_ID.toString());
    expect(paramsOf(spy, 2)).toContain(PROJECT_ID.toString());
    expect(paramsOf(spy, 2)).toContain(FEED_ID.toString());
  });

  test("a feed with no ranges is checked by its values alone", async () => {
    const spy: Spy = stubQueries([[], []]);

    await ThreatIntelIndicatorService.findIndicatorMatches({
      projectId: PROJECT_ID,
      feedId: FEED_ID,
      startTime: new Date("2026-08-27T11:00:00.000Z"),
      endTime: NOW,
      maxGroups: 100,
    });

    expect(capturedQueryTexts(spy)).toHaveLength(2);
  });
});

describe("one check's matches of values and of ranges, as one list", () => {
  function group(
    value: string,
    matchCount: number,
    extra: Partial<IndicatorMatchGroup> = {},
  ): IndicatorMatchGroup {
    return {
      indicatorValue: value,
      stixId: "list",
      indicatorType: "ipv4-addr",
      indicatorName: "",
      confidence: 80,
      matchCount,
      sampleMessage: "",
      sampleObservables: [],
      ...extra,
    };
  }

  test("the busiest first, at most the check's bound", () => {
    expect(
      mergeIndicatorMatchGroups(
        [group("203.0.113.7", 2)],
        [group("198.51.100.0/24", 5, { rangeAddresses: ["198.51.100.7"] })],
        10,
      ).map((match: IndicatorMatchGroup): string => {
        return `${match.indicatorValue} ${match.matchCount}`;
      }),
    ).toEqual(["198.51.100.0/24 5", "203.0.113.7 2"]);

    expect(
      mergeIndicatorMatchGroups(
        [group("203.0.113.7", 2)],
        [group("198.51.100.0/24", 5)],
        1,
      ),
    ).toHaveLength(1);
  });

  test("a range an event named as text, and whose addresses others named, is one match of both", () => {
    expect(
      mergeIndicatorMatchGroups(
        [
          group("198.51.100.0/24", 1, {
            sampleMessage: "a firewall rule naming the range",
            sampleObservables: ["198.51.100.0/24"],
          }),
        ],
        [
          group("198.51.100.0/24", 3, {
            sampleMessage: "inside it",
            sampleObservables: ["198.51.100.7"],
            rangeAddresses: ["198.51.100.7"],
          }),
        ],
        10,
      ),
    ).toEqual([
      group("198.51.100.0/24", 4, {
        sampleMessage: "a firewall rule naming the range",
        sampleObservables: ["198.51.100.0/24", "198.51.100.7"],
        rangeAddresses: ["198.51.100.7"],
      }),
    ]);
  });

  test("an exact match keeps its shape: no range's addresses on it", () => {
    expect(
      mergeIndicatorMatchGroups([group("203.0.113.7", 2)], [], 10),
    ).toEqual([group("203.0.113.7", 2)]);
  });
});

describe("which indicator answers for a value", () => {
  function indicator(
    value: string,
    confidence: number,
    matchedValue?: string,
  ): ActiveIndicator {
    return {
      indicatorValue: value,
      ...(matchedValue ? { matchedValue } : {}),
      feedId: FEED_ID.toString(),
      feedName: "Feed",
      stixId: "list",
      indicatorType: "ipv4-addr",
      indicatorName: "",
      confidence,
    };
  }

  test("the most confident, the narrower of two as confident, the value itself before a range", () => {
    const best: Map<string, ActiveIndicator> = getBestIndicatorByMatchedValue([
      indicator("10.0.0.0/8", 80, "10.20.1.1"),
      indicator("10.20.0.0/16", 80, "10.20.1.1"),
      indicator("10.20.1.1", 80),
      indicator("10.0.0.0/8", 90, "10.30.1.1"),
      indicator("10.30.0.0/16", 70, "10.30.1.1"),
    ]);

    expect(best.get("10.20.1.1")?.indicatorValue).toBe("10.20.1.1");
    expect(best.get("10.30.1.1")?.indicatorValue).toBe("10.0.0.0/8");
  });

  test("an indicator with no matchedValue answers for its own value", () => {
    expect(getIndicatorMatchedValue(indicator("evil.example", 50))).toBe(
      "evil.example",
    );
  });
});
