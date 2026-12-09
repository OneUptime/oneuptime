import RumSessionService from "../../../../Server/Services/RumSessionService";
import RumSessionChunkService from "../../../../Server/Services/RumSessionChunkService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import SessionReplayReadService from "../../../../Server/Utils/SessionReplay/SessionReplayReadService";
import SessionReplayUserFlowReadService, {
  clampUserFlowMaxSessions,
  UserFlowJourneysRequest,
  UserFlowJourneysScope,
} from "../../../../Server/Utils/SessionReplay/SessionReplayUserFlowReadService";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  readUserFlowJourneysResponse,
  USER_FLOW_DEFAULT_MAX_SESSIONS,
  USER_FLOW_MAX_PAGES_PER_JOURNEY,
  USER_FLOW_MAX_SESSIONS,
  UserFlowJourneysResponseDto,
} from "../../../../Types/Rum/UserFlow";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * The User Flows read, without a database: the statements it would run and
 * the dictionary encoding of what comes back. The real-ClickHouse suite
 * (App/Tests/Telemetry/SessionReplayUserFlowClickhouse.test.ts) proves the
 * server accepts the SQL; this one pins the properties a later edit could
 * quietly lose - the payload column is never named, the chunk read is
 * keyed by the header read's session ids, and retried deliveries collapse.
 */

const REQUEST: UserFlowJourneysRequest = {
  projectId: new ObjectID("6600000000000000000000d1"),
  rumApplicationId: new ObjectID("6600000000000000000000d2"),
  startTime: new Date("2026-09-20T00:00:00.000Z"),
  endTime: new Date("2026-09-21T00:00:00.000Z"),
};

function fakeResultSet(rows: Array<JSONObject>): unknown {
  return {
    json: async (): Promise<JSONObject> => {
      return { data: rows } as unknown as JSONObject;
    },
  };
}

function boundValues(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

function squash(query: string): string {
  return query.replace(/\s+/g, " ");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("clampUserFlowMaxSessions", () => {
  test("defaults, floors and caps", () => {
    expect(clampUserFlowMaxSessions(undefined)).toBe(
      USER_FLOW_DEFAULT_MAX_SESSIONS,
    );
    expect(clampUserFlowMaxSessions(Number.NaN)).toBe(
      USER_FLOW_DEFAULT_MAX_SESSIONS,
    );
    expect(clampUserFlowMaxSessions(0)).toBe(1);
    expect(clampUserFlowMaxSessions(12.7)).toBe(12);
    expect(clampUserFlowMaxSessions(10 ** 9)).toBe(USER_FLOW_MAX_SESSIONS);
  });
});

describe("statements", () => {
  test("the header read is the sort-key prefix plus retention, newest first, capped", () => {
    const statement: Statement =
      SessionReplayUserFlowReadService.buildHeaderStatement(REQUEST, 250);
    const query: string = squash(statement.query);

    expect(query).toContain("WHERE projectId = ");
    expect(query).toContain("AND rumApplicationId = ");
    expect(query).toContain("AND startTime >= ");
    expect(query).toContain("AND startTime <= ");
    expect(query).toContain("AND retentionDate >= now()");
    expect(query).toContain("GROUP BY sessionId");
    expect(query).toContain(
      "ORDER BY flowStartUnixMs DESC, flowSessionId DESC",
    );
    /* Header columns are argMax'd: a provisional and a finalized row count once. */
    expect(query).toContain("argMax(deviceType, version) AS flowDeviceType");
    expect(boundValues(statement)).toContain(AnalyticsTableName.RumSession);
    expect(boundValues(statement)).toContain(250);
    expect(query).toContain("timeout_overflow_mode = 'throw'");
  });

  test("the chunk read never names the payload and is keyed by the newest sessions", () => {
    const statement: Statement =
      SessionReplayUserFlowReadService.buildChunkStatement(REQUEST, 250);
    const query: string = squash(statement.query);

    expect(query).not.toMatch(/\bpayload\b/);
    expect(boundValues(statement)).toContain(
      AnalyticsTableName.RumSessionChunk,
    );
    expect(boundValues(statement)).toContain(AnalyticsTableName.RumSession);
    expect(query).toContain(
      "AND sessionId GLOBAL IN ( SELECT sessionId FROM (",
    );
    expect(query).toContain(
      "ORDER BY flowNewestStart DESC, sessionId DESC LIMIT",
    );
    /* A retried delivery or a pinned copy collapses to one row per chunk. */
    expect(query).toContain(
      "ORDER BY version DESC LIMIT 1 BY sessionId, tabId, chunkIndex",
    );
    /* Chunks are ordered by wall clock across tabs, then by tab and index. */
    expect(query).toContain(
      "flowChunk -> (flowChunk.1, flowChunk.2, flowChunk.3)",
    );
    expect(query).toContain(
      "groupArray((chunkStartTime, tabId, chunkIndex, flowChunkRoutes))",
    );
    /*
     * Every chunk's list ends on the page it was flushed from, so a return
     * in a session's last chunk is where the journey ends even in a
     * recording whose list holds each page once.
     */
    expect(query).toContain(
      "if(url = '' OR routes[-1] = url, routes, arrayPushBack(routes, url)) AS flowChunkRoutes",
    );
    /* Back-to-back repeats are collapsed in the statement. */
    expect(query).toContain(
      "(flowRoute, flowAt) -> flowAt = 1 OR flowRoute != flowRawRoutes[flowAt - 1]",
    );
    /* One page over the cap: how a cut journey is told from a long one. */
    expect(boundValues(statement)).toContain(
      USER_FLOW_MAX_PAGES_PER_JOURNEY + 1,
    );
    expect(query).toContain("AND retentionDate >= now()");
  });

  /*
   * Issue #6443: a page where the application's own frustration signals
   * fire is a frustrating page, as it is on the session list. Marker-only
   * signals (customSignalCount) never count.
   */
  test("the application's own frustration signals count toward a page's frustration", () => {
    const statement: Statement =
      SessionReplayUserFlowReadService.buildChunkStatement(REQUEST, 250);
    const query: string = squash(statement.query);

    expect(query).toContain(
      "toFloat64(sum(rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount)) AS flowFrustrationTotal",
    );
    expect(query).toContain(
      "url != '' AND (errorCount + rageClickCount + deadClickCount + errorClickCount + refreshRageCount + customSignalFrustrationCount) > 0",
    );
    expect(query).not.toMatch(/\bcustomSignalCount\b/);
  });

  test("the count reads the same window", () => {
    const statement: Statement =
      SessionReplayUserFlowReadService.buildCountStatement(REQUEST);
    const query: string = squash(statement.query);

    /*
     * Each id by a 64-bit hash: half the state of uniqExact over the
     * strings, which keeps a 128-bit hash of each (#12538).
     */
    expect(query).toContain(
      "SELECT toFloat64(uniqExact(cityHash64(sessionId))) AS flowSessionCount",
    );
    expect(query).toContain("AND startTime >= ");
    expect(query).toContain("AND retentionDate >= now()");
    expect(query).not.toContain("GROUP BY");
  });

  test("every statement binds the tenant and the application", () => {
    for (const statement of [
      SessionReplayUserFlowReadService.buildHeaderStatement(REQUEST, 10),
      SessionReplayUserFlowReadService.buildChunkStatement(REQUEST, 10),
      SessionReplayUserFlowReadService.buildCountStatement(REQUEST),
    ]) {
      const values: Array<string> = boundValues(statement).map(
        (value: unknown): string => {
          return String(value);
        },
      );

      expect(values).toContain(REQUEST.projectId.toString());
      expect(values).toContain(REQUEST.rumApplicationId.toString());
    }
  });
});

describe("narrowed statements", () => {
  const SCOPES: Array<UserFlowJourneysScope> = [
    { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
    { kind: "visitor", visitorId: "v".repeat(32) },
    { kind: "session", sessionId: "s".repeat(32) },
  ];

  function statementsFor(request: UserFlowJourneysRequest): Array<Statement> {
    return [
      SessionReplayUserFlowReadService.buildHeaderStatement(request, 10),
      SessionReplayUserFlowReadService.buildChunkStatement(request, 10),
      SessionReplayUserFlowReadService.buildCountStatement(request),
    ];
  }

  test("every statement takes the same narrowing, so they agree on the sessions", () => {
    for (const scope of SCOPES) {
      // A person's one key, a visitor id or a session id.
      const named: unknown = Object.values(scope)[1];
      const value: string = (Array.isArray(named) ? named[0] : named) as string;

      for (const statement of statementsFor({ ...REQUEST, scope: scope })) {
        expect(boundValues(statement)).toContain(value);
      }
    }
  });

  /*
   * On a sharded install both tables are Distributed, and a plain IN whose
   * subquery reads one is refused (Code 288), which fails the whole request
   * (#12485). The real-ClickHouse proof is the two-shard block of
   * App/Tests/Telemetry/SessionReplayListSemiJoinClickhouse.test.ts.
   */
  test("every IN over a subquery is GLOBAL, so a sharded install can run it", () => {
    const requests: Array<UserFlowJourneysRequest> = [
      REQUEST,
      ...SCOPES.map((scope: UserFlowJourneysScope): UserFlowJourneysRequest => {
        return { ...REQUEST, scope: scope };
      }),
    ];

    for (const request of requests) {
      const [header, chunk, count] = statementsFor(request).map(
        (statement: Statement): string => {
          return squash(statement.query);
        },
      );

      for (const query of [header!, chunk!, count!]) {
        const subqueryIns: Array<string> =
          query.match(/\b\w+ (?:NOT )?IN \( SELECT\b/g) || [];

        expect([request.scope, subqueryIns]).toEqual([
          request.scope,
          subqueryIns.map((found: string): string => {
            return found.replace(/^\w+/, "GLOBAL");
          }),
        ]);
      }

      // Not vacuous: the chunk read is keyed by a subquery, whatever the scope.
      expect(chunk).toMatch(/AND sessionId GLOBAL IN \( SELECT sessionId\b/);
    }
  });

  /*
   * The person's semi-join (issue #12240): the sessions some header
   * version of which names them, by sessionId, over the window's rows.
   */
  const SEMI_JOIN: RegExp =
    /sessionId GLOBAL IN \( SELECT sessionId FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} AND startTime >= \{p\d+:DateTime64\(9\)\} AND startTime <= \{p\d+:DateTime64\(9\)\} AND retentionDate >= now\(\) AND (identifiedUserKey|visitorId) = \{p\d+:String\} \)/g;

  // The statement with its person's semi-join taken out.
  function withoutSemiJoin(query: string): string {
    return query.replace(SEMI_JOIN, "");
  }

  test("a person is judged on the newest header, and the WHERE names them only in the semi-join", () => {
    for (const statement of statementsFor({
      ...REQUEST,
      scope: { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
    })) {
      const query: string = squash(statement.query);

      expect(query).toContain("HAVING argMax(identifiedUserKey, version) = ");
      expect(query.match(SEMI_JOIN)).toHaveLength(1);
      expect(query.match(SEMI_JOIN)![0]).toContain("AND identifiedUserKey = ");
      expect(withoutSemiJoin(query)).not.toMatch(
        /WHERE[^)]*\bidentifiedUserKey\s*=/,
      );
      expect(withoutSemiJoin(query)).not.toMatch(/\bidentifiedUserKey\s*=/);
    }

    for (const statement of statementsFor({
      ...REQUEST,
      scope: { kind: "visitor", visitorId: "v".repeat(32) },
    })) {
      const query: string = squash(statement.query);

      expect(query).toContain("HAVING argMax(visitorId, version) = ");
      expect(query.match(SEMI_JOIN)).toHaveLength(1);
      expect(query.match(SEMI_JOIN)![0]).toContain("AND visitorId = ");
      expect(withoutSemiJoin(query)).not.toMatch(/\bvisitorId\s*=/);
    }
  });

  test("the semi-join sits in the header window, before the GROUP BY its HAVING follows", () => {
    for (const scope of SCOPES.slice(0, 2)) {
      const query: string = squash(
        SessionReplayUserFlowReadService.buildHeaderStatement(
          { ...REQUEST, scope: scope },
          10,
        ).query,
      );
      const semiJoinAt: number = query.search(SEMI_JOIN);

      expect(semiJoinAt).toBeGreaterThan(query.indexOf("retentionDate"));
      expect(semiJoinAt).toBeLessThan(query.indexOf("GROUP BY sessionId"));
      expect(query.indexOf("GROUP BY sessionId")).toBeLessThan(
        query.indexOf("HAVING"),
      );
    }
  });

  test("the semi-join reads the window the statement groups, the person bound in both places", () => {
    const key: string = "k".repeat(64);

    for (const statement of statementsFor({
      ...REQUEST,
      scope: { kind: "user", identifiedUserKeys: [key] },
    })) {
      const values: Array<unknown> = boundValues(statement);

      // Once in the semi-join, once in the HAVING.
      expect(
        values.filter((value: unknown): boolean => {
          return value === key;
        }),
      ).toHaveLength(2);
      expect(statement.query).not.toContain(key);
      // The tenant, the application and both edges: once in the window, once in the semi-join.
      for (const edge of [
        REQUEST.projectId.toString(),
        REQUEST.rumApplicationId.toString(),
        "2026-09-20 00:00:00.000000000",
        "2026-09-21 00:00:00.000000000",
      ]) {
        expect(
          values.filter((value: unknown): boolean => {
            return value === edge;
          }).length,
        ).toBeGreaterThanOrEqual(2);
      }
    }
  });

  test("a session scope and a read over everyone take no semi-join", () => {
    for (const request of [
      { ...REQUEST, scope: SCOPES[2]! },
      REQUEST,
      { ...REQUEST, includeIdentifiedUserLabel: true },
    ]) {
      for (const statement of statementsFor(request)) {
        expect(squash(statement.query)).not.toMatch(SEMI_JOIN);
        expect(statement.query).not.toMatch(
          /GLOBAL IN \(\s*SELECT sessionId\s+FROM \{p\d+:Identifier\}\s+WHERE/,
        );
      }
    }
  });

  /*
   * During an ENCRYPTION_SECRET rotation a person is their key under either
   * secret (#13027): their journeys from before it carry the previous one.
   */
  test("a person with two keys is either of them, on the newest header and in the semi-join", () => {
    const keyNow: string = "a".repeat(64);
    const keyBefore: string = "b".repeat(64);

    for (const statement of statementsFor({
      ...REQUEST,
      scope: { kind: "user", identifiedUserKeys: [keyNow, keyBefore] },
    })) {
      const query: string = squash(statement.query);

      expect(query).toMatch(
        /HAVING argMax\(identifiedUserKey, version\) IN \(\{p\d+:Array\(String\)\}\)/,
      );
      expect(query).toMatch(
        /AND retentionDate >= now\(\) AND identifiedUserKey IN \(\{p\d+:Array\(String\)\}\) \)/,
      );
      // Both keys, once in the semi-join and once in the HAVING.
      expect(
        boundValues(statement).filter((value: unknown): boolean => {
          return (
            Array.isArray(value) &&
            value.length === 2 &&
            value[0] === keyNow &&
            value[1] === keyBefore
          );
        }),
      ).toHaveLength(2);
      expect(statement.query).not.toContain(keyBefore);
    }
  });

  test("getScopeSemiJoinMatches names the person in their raw column, and nobody else", () => {
    expect(
      SessionReplayUserFlowReadService.getScopeSemiJoinMatches({
        kind: "user",
        identifiedUserKeys: ["k"],
      }),
    ).toEqual([{ kind: "userKeys", identifiedUserKeys: ["k"] }]);
    expect(
      SessionReplayUserFlowReadService.getScopeSemiJoinMatches({
        kind: "visitor",
        visitorId: "v",
      }),
    ).toEqual([{ kind: "equals", column: "visitorId", value: "v" }]);
    expect(
      SessionReplayUserFlowReadService.getScopeSemiJoinMatches({
        kind: "session",
        sessionId: "s",
      }),
    ).toEqual([]);
    expect(
      SessionReplayUserFlowReadService.getScopeSemiJoinMatches(undefined),
    ).toEqual([]);
  });

  test("a session id goes in the WHERE, which the sort key can prune on", () => {
    for (const statement of statementsFor({
      ...REQUEST,
      scope: { kind: "session", sessionId: "s".repeat(32) },
    })) {
      const query: string = squash(statement.query);

      expect(query).toContain("AND sessionId = ");
      expect(query).not.toContain("HAVING");
    }
  });

  test("the count counts sessions, because a narrowing is judged per session", () => {
    const query: string = squash(
      SessionReplayUserFlowReadService.buildCountStatement({
        ...REQUEST,
        scope: { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
      }).query,
    );

    expect(query).toContain("toFloat64(count()) AS flowSessionCount");
    expect(query).toContain("GROUP BY sessionId HAVING");
    expect(query).not.toContain("uniqExact");
  });

  test("the label is named only when the caller may read it, and only then", () => {
    const scope: UserFlowJourneysScope = {
      kind: "session",
      sessionId: "s".repeat(32),
    };

    const denied: string =
      SessionReplayUserFlowReadService.buildHeaderStatement(
        { ...REQUEST, scope: scope, includeIdentifiedUserLabel: false },
        10,
      ).query;
    const allowed: string =
      SessionReplayUserFlowReadService.buildHeaderStatement(
        { ...REQUEST, scope: scope, includeIdentifiedUserLabel: true },
        10,
      ).query;

    expect(denied).not.toContain("identifiedUserLabel");
    expect(allowed).toContain("flowIdentifiedUserLabel");
  });

  test("a read over everyone names no identity column, whatever it was told", () => {
    for (const statement of statementsFor({
      ...REQUEST,
      includeIdentifiedUserLabel: true,
    })) {
      expect(statement.query).not.toMatch(/identifiedUser|visitorId/);
      expect(statement.query).not.toContain("HAVING");
    }
  });

  test("no narrowed statement names the payload", () => {
    for (const scope of SCOPES) {
      for (const statement of statementsFor({
        ...REQUEST,
        scope: scope,
        includeIdentifiedUserLabel: true,
      })) {
        expect(squash(statement.query)).not.toMatch(/\bpayload\b/);
      }
    }
  });
});

describe("toResponse", () => {
  const HEADER: {
    sessionId: string;
    startUnixMs: number;
    deviceType: string;
    browserName: string;
    countryCode: string;
    entryUrl: string;
  } = {
    sessionId: "s-1",
    startUnixMs: 1000,
    deviceType: "desktop",
    browserName: "Chrome",
    countryCode: "DK",
    entryUrl: "https://a.example.com/",
  };

  function pagesFrom(count: number): Array<string> {
    return Array.from({ length: count }, (_value: unknown, index: number) => {
      return `https://a.example.com/step-${index}`;
    });
  }

  function responseFor(data: {
    pages: Array<string>;
    request?: Partial<UserFlowJourneysRequest>;
  }): UserFlowJourneysResponseDto {
    return SessionReplayUserFlowReadService.toResponse({
      headers: [HEADER],
      chunks: new Map([
        [
          "s-1",
          {
            pages: data.pages,
            signals: [],
            errorCount: 0,
            frustrationCount: 0,
            spanMs: 1000,
          },
        ],
      ]),
      sessionsInWindow: 1,
      maxSessions: 5000,
      request: { ...REQUEST, ...(data.request ?? {}) },
    });
  }

  test("a journey at the cap is whole", () => {
    const response: UserFlowJourneysResponseDto = responseFor({
      pages: pagesFrom(USER_FLOW_MAX_PAGES_PER_JOURNEY),
    });

    expect(response.sessions[0]?.pages).toHaveLength(
      USER_FLOW_MAX_PAGES_PER_JOURNEY,
    );
    expect(response.sessions[0]).not.toHaveProperty("isTruncated");
  });

  test("the page over the cap says the journey went on, and is not sent", () => {
    const pages: Array<string> = pagesFrom(USER_FLOW_MAX_PAGES_PER_JOURNEY + 1);
    const response: UserFlowJourneysResponseDto = responseFor({ pages: pages });

    expect(response.sessions[0]?.pages).toHaveLength(
      USER_FLOW_MAX_PAGES_PER_JOURNEY,
    );
    expect(response.sessions[0]?.isTruncated).toBe(true);
    expect(response.pages).not.toContain(pages[pages.length - 1]);
    /* The Dashboard's parser keeps it. */
    expect(
      readUserFlowJourneysResponse(JSON.parse(JSON.stringify(response)))
        .sessions[0]?.isTruncated,
    ).toBe(true);
  });

  test("a read over everyone carries no scope and no recording flag", () => {
    const response: UserFlowJourneysResponseDto = responseFor({
      pages: pagesFrom(2),
    });

    expect(response.scope).toBeNull();
    expect(response.sessions[0]).not.toHaveProperty("hasRecording");
  });

  test("an answer with no sessions still says what was asked", () => {
    const response: UserFlowJourneysResponseDto =
      SessionReplayUserFlowReadService.toResponse({
        headers: [],
        chunks: new Map(),
        sessionsInWindow: 0,
        maxSessions: 5000,
        request: {
          ...REQUEST,
          scope: { kind: "session", sessionId: "s-gone" },
          includeIdentifiedUserLabel: true,
        },
      });

    expect(response.scope).toEqual({
      kind: "session",
      identifiedUserKey: "",
      visitorId: "",
      sessionId: "s-gone",
      identifiedUserLabel: "",
    });
  });

  test("the newest session that names the person names them", () => {
    const response: UserFlowJourneysResponseDto =
      SessionReplayUserFlowReadService.toResponse({
        headers: [
          { ...HEADER, sessionId: "s-new", identifiedUserLabel: "" },
          {
            ...HEADER,
            sessionId: "s-older",
            identifiedUserLabel: "jane@example.com",
          },
          {
            ...HEADER,
            sessionId: "s-oldest",
            identifiedUserLabel: "j.doe@example.com",
          },
        ],
        chunks: new Map(),
        sessionsInWindow: 3,
        maxSessions: 5000,
        request: {
          ...REQUEST,
          scope: { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
          includeIdentifiedUserLabel: true,
        },
      });

    expect(response.scope?.identifiedUserLabel).toBe("jane@example.com");
  });

  test("a visitor is a browser: the answer names no person", () => {
    const response: UserFlowJourneysResponseDto =
      SessionReplayUserFlowReadService.toResponse({
        headers: [{ ...HEADER, identifiedUserLabel: "jane@example.com" }],
        chunks: new Map(),
        sessionsInWindow: 1,
        maxSessions: 5000,
        request: {
          ...REQUEST,
          scope: { kind: "visitor", visitorId: "v".repeat(32) },
          includeIdentifiedUserLabel: true,
        },
      });

    expect(response.scope).toEqual({
      kind: "visitor",
      identifiedUserKey: "",
      visitorId: "v".repeat(32),
      sessionId: "",
    });
  });

  test("the scope survives the Dashboard's parser unchanged", () => {
    const response: UserFlowJourneysResponseDto = responseFor({
      pages: pagesFrom(2),
      request: {
        scope: { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
        includeIdentifiedUserLabel: false,
      },
    });

    expect(
      readUserFlowJourneysResponse(JSON.parse(JSON.stringify(response))),
    ).toEqual(response);
    expect(response.scope).not.toHaveProperty("identifiedUserLabel");
  });
});

describe("readJourneys", () => {
  test("a narrowed read reads who the session is and whether it can be watched", async () => {
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockImplementation(
        async (statement: string | Statement): Promise<never> => {
          const query: string =
            typeof statement === "string" ? statement : statement.query;

          if (query.includes("flowSessionCount")) {
            return fakeResultSet([{ flowSessionCount: "4" }]) as never;
          }

          return fakeResultSet(
            [
              ["s-finalized", true, 3, ""],
              ["s-counting", false, 0, ""],
              ["s-nothing-stored", true, 0, ""],
              ["s-lost", true, 3, "recording-lost"],
            ].map((row: Array<unknown>): JSONObject => {
              return {
                flowSessionId: row[0] as string,
                flowStartUnixMs: 1000,
                flowDeviceType: "desktop",
                flowBrowserName: "Chrome",
                flowCountryCode: "",
                flowEntryUrl: "https://a.example.com/",
                flowIdentifiedUserKey: "k".repeat(64),
                flowVisitorId: "v".repeat(32),
                flowIsFinalized: row[1] as boolean,
                flowChunkCount: row[2] as number,
                flowSealedReason: row[3] as string,
              };
            }),
          ) as never;
        },
      );

    jest
      .spyOn(RumSessionChunkService, "executeQuery")
      .mockImplementation(async (): Promise<never> => {
        return fakeResultSet([]) as never;
      });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys({
        ...REQUEST,
        scope: { kind: "visitor", visitorId: "v".repeat(32) },
      });

    expect(
      response.sessions.map(
        (
          session: UserFlowJourneysResponseDto["sessions"][number],
        ): [string, boolean | undefined] => {
          return [session.sessionId, session.hasRecording];
        },
      ),
    ).toEqual([
      ["s-finalized", true],
      /* Unfinalized: its zero means "not counted yet". */
      ["s-counting", true],
      ["s-nothing-stored", false],
      ["s-lost", false],
    ]);
    expect(response.sessionsInWindow).toBe(4);
  });

  test("joins headers to chunk rollups and dictionary-encodes the pages", async () => {
    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockImplementation(
        async (statement: string | Statement): Promise<never> => {
          const query: string =
            typeof statement === "string" ? statement : statement.query;

          if (query.includes("uniqExact")) {
            return fakeResultSet([{ flowSessionCount: "7" }]) as never;
          }

          // The key read (#12538): the three newest sessions, then an older one.
          if (query.includes("AS newestSessionId")) {
            return fakeResultSet(
              [
                ["s-new", 2000],
                ["s-no-chunks", 1000],
                ["s-nothing", 500],
                ["s-older", 400],
              ].map((row: Array<unknown>): JSONObject => {
                return {
                  newestSessionId: row[0] as string,
                  newestStartTime: row[1] as number,
                };
              }),
            ) as never;
          }

          return fakeResultSet([
            {
              flowSessionId: "s-new",
              flowStartUnixMs: 2000,
              flowDeviceType: "mobile",
              flowBrowserName: "Safari",
              flowCountryCode: "DK",
              flowEntryUrl: "https://a.example.com/",
            },
            {
              flowSessionId: "s-no-chunks",
              flowStartUnixMs: 1000,
              flowDeviceType: "desktop",
              flowBrowserName: "Chrome",
              flowCountryCode: "",
              flowEntryUrl: "https://a.example.com/landing",
            },
            {
              flowSessionId: "s-nothing",
              flowStartUnixMs: 500,
              flowDeviceType: "",
              flowBrowserName: "",
              flowCountryCode: "",
              flowEntryUrl: "",
            },
          ]) as never;
        },
      );

    jest
      .spyOn(RumSessionChunkService, "executeQuery")
      .mockImplementation(async (): Promise<never> => {
        return fakeResultSet([
          {
            flowSessionId: "s-new",
            flowPages: [
              "https://a.example.com/",
              "https://a.example.com/cart",
              "https://a.example.com/",
            ],
            flowSignals: [
              ["https://a.example.com/cart", 1, 0],
              ["https://a.example.com/cart", 2, 3],
              ["", 9, 9],
            ],
            flowErrorTotal: "3",
            flowFrustrationTotal: "3",
            flowSpanMs: "45000",
          },
        ]) as never;
      });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys({
        ...REQUEST,
        maxSessions: 3,
      });

    expect(response.pages).toEqual([
      "https://a.example.com/",
      "https://a.example.com/cart",
      "https://a.example.com/landing",
    ]);
    expect(response.sessions).toEqual([
      {
        sessionId: "s-new",
        startUnixMs: 2000,
        durationMs: 45000,
        deviceType: "mobile",
        browserName: "Safari",
        countryCode: "DK",
        errorCount: 3,
        frustrationCount: 3,
        pages: [0, 1, 0],
        /* Two chunks flushed from /cart fold into one entry. */
        pageSignals: [[1, 3, 3]],
      },
      {
        sessionId: "s-no-chunks",
        startUnixMs: 1000,
        durationMs: 0,
        deviceType: "desktop",
        browserName: "Chrome",
        countryCode: "",
        errorCount: 0,
        frustrationCount: 0,
        pages: [2],
        pageSignals: [],
      },
    ]);
    expect(response.sessionsInWindow).toBe(7);
    expect(response.isSampled).toBe(true);
    expect(response.maxSessions).toBe(3);
    expect(response.startUnixMs).toBe(REQUEST.startTime.getTime());

    /* The wire shape survives the Dashboard's parser unchanged. */
    expect(
      readUserFlowJourneysResponse(JSON.parse(JSON.stringify(response))),
    ).toEqual(response);
  });
});

/*
 * A read over everyone finds the window's newest sessions in the sort key
 * first, and reads only the sessions that read reached (#12538). The
 * real-ClickHouse proof that it answers what the whole window's statements
 * answer is App/Tests/Telemetry/SessionReplayUserFlowNewestClickhouse.test.ts.
 */
describe("a read over everyone, newest sessions first", () => {
  const MAX: number = 3;
  const CAPPED: UserFlowJourneysRequest = { ...REQUEST, maxSessions: MAX };
  // Six hours into the window: where the key read stops.
  const BOUNDARY_MS: number = REQUEST.startTime.getTime() + 6 * 60 * 60 * 1000;
  const BOUNDARY: string = "2026-09-20 06:00:00.000000000";

  type Kind =
    | "key read"
    | "headers of the window"
    | "headers of the sessions reached"
    | "chunks of the window's newest"
    | "chunks of the sessions reached"
    | "count";

  // For a read over everyone, whose statements name no person to narrow to.
  function kindOf(statement: Statement): Kind {
    const query: string = statement.query;

    if (query.includes("AS newestSessionId")) {
      return "key read";
    }

    if (query.includes("AS flowSessionCount")) {
      return "count";
    }

    if (query.includes("AS flowDeviceType")) {
      return query.includes("GLOBAL IN")
        ? "headers of the sessions reached"
        : "headers of the window";
    }

    return query.includes("flowNewestStart")
      ? "chunks of the window's newest"
      : "chunks of the sessions reached";
  }

  // The LIMIT a key read binds: its one number.
  function rowLimitOf(statement: Statement): number {
    return boundValues(statement).find((value: unknown): boolean => {
      return typeof value === "number";
    }) as number;
  }

  function keyRow(sessionId: string, startMs: number): JSONObject {
    return { newestSessionId: sessionId, newestStartTime: startMs };
  }

  function headerRow(sessionId: string, startUnixMs: number): JSONObject {
    return {
      flowSessionId: sessionId,
      flowStartUnixMs: startUnixMs,
      flowDeviceType: "desktop",
      flowBrowserName: "Chrome",
      flowCountryCode: "DK",
      flowEntryUrl: `https://a.example.com/${sessionId}`,
    };
  }

  interface FakeReads {
    key: (rowLimit: number) => Array<JSONObject>;
    headersOfTheSessionsReached?: Array<JSONObject>;
    headersOfTheWindow?: Array<JSONObject>;
    count?: number;
  }

  // Answers each statement by its kind, and keeps them in the order they ran.
  function fakeReads(reads: FakeReads): Array<Statement> {
    const ran: Array<Statement> = [];

    jest
      .spyOn(RumSessionService, "executeQuery")
      .mockImplementation(
        async (statement: string | Statement): Promise<never> => {
          const asked: Statement = statement as Statement;

          ran.push(asked);

          switch (kindOf(asked)) {
            case "key read":
              return fakeResultSet(reads.key(rowLimitOf(asked))) as never;
            case "headers of the sessions reached":
              return fakeResultSet(
                reads.headersOfTheSessionsReached || [],
              ) as never;
            case "headers of the window":
              return fakeResultSet(reads.headersOfTheWindow || []) as never;
            case "count":
              return fakeResultSet([
                { flowSessionCount: String(reads.count ?? 0) },
              ]) as never;
            default:
              throw new Error("A chunk read sent to the header table");
          }
        },
      );

    jest
      .spyOn(RumSessionChunkService, "executeQuery")
      .mockImplementation(
        async (statement: string | Statement): Promise<never> => {
          ran.push(statement as Statement);

          return fakeResultSet([]) as never;
        },
      );

    return ran;
  }

  function kindsOf(ran: Array<Statement>): Array<Kind> {
    return ran.map(kindOf);
  }

  function sessionIdsOf(response: UserFlowJourneysResponseDto): Array<string> {
    return response.sessions.map(
      (session: UserFlowJourneysResponseDto["sessions"][number]): string => {
        return session.sessionId;
      },
    );
  }

  test("finds the newest sessions in the sort key, then groups and reads only the sessions it reached", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        return [
          // Two versions of the newest session.
          keyRow("s3", BOUNDARY_MS + 2000),
          keyRow("s3", BOUNDARY_MS + 2000),
          keyRow("s2", BOUNDARY_MS + 1000),
          keyRow("s1", BOUNDARY_MS),
          keyRow("s0", BOUNDARY_MS - 1000),
        ];
      },
      headersOfTheSessionsReached: [
        headerRow("s3", BOUNDARY_MS + 2000),
        headerRow("s2", BOUNDARY_MS + 1000),
        headerRow("s1", BOUNDARY_MS),
      ],
      count: 40,
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual([
      "key read",
      "headers of the sessions reached",
      "chunks of the sessions reached",
      "count",
    ]);

    // A few rows per session sought, newest first, the list's own key read.
    const keyRead: Statement = ran[0]!;

    expect(squash(keyRead.query)).toContain(
      "ORDER BY startTime DESC, sessionId DESC LIMIT",
    );
    expect(rowLimitOf(keyRead)).toBe(MAX * 4);
    expect(keyRead.query).toBe(
      SessionReplayReadService.buildNewestSessionsStatement(CAPPED, MAX * 4)
        .query,
    );

    // The builders' own reads, narrowed to where the key read stopped.
    const since: Date = new Date(BOUNDARY_MS);

    for (const [asked, built] of [
      [
        ran[1]!,
        SessionReplayUserFlowReadService.buildHeaderStatement(
          CAPPED,
          MAX,
          since,
        ),
      ],
      [
        ran[2]!,
        SessionReplayUserFlowReadService.buildChunkStatement(
          CAPPED,
          MAX,
          since,
        ),
      ],
      // The count is the whole window's.
      [ran[3]!, SessionReplayUserFlowReadService.buildCountStatement(CAPPED)],
    ] as Array<[Statement, Statement]>) {
      expect(asked.query).toBe(built.query);
      expect(asked.query_params).toEqual(built.query_params);
    }

    expect(boundValues(ran[3]!)).not.toContain(BOUNDARY);
    expect(sessionIdsOf(response)).toEqual(["s3", "s2", "s1"]);
    expect(response.sessionsInWindow).toBe(40);
    expect(response.isSampled).toBe(true);
    expect(response.maxSessions).toBe(MAX);
  });

  test("a session whose newest version starts before where the key read stopped has the window read whole", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        return [
          // An older version of s-moved: its newest starts a minute before the boundary.
          keyRow("s-moved", BOUNDARY_MS + 5000),
          keyRow("s2", BOUNDARY_MS + 1000),
          keyRow("s1", BOUNDARY_MS),
          keyRow("s0", BOUNDARY_MS - 1000),
        ];
      },
      headersOfTheSessionsReached: [
        headerRow("s2", BOUNDARY_MS + 1000),
        headerRow("s1", BOUNDARY_MS),
        headerRow("s-moved", BOUNDARY_MS - 60000),
      ],
      headersOfTheWindow: [
        headerRow("s2", BOUNDARY_MS + 1000),
        headerRow("s1", BOUNDARY_MS),
        headerRow("s0", BOUNDARY_MS - 1000),
      ],
      count: 40,
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual([
      "key read",
      "headers of the sessions reached",
      "chunks of the sessions reached",
      "count",
      "headers of the window",
      "chunks of the window's newest",
    ]);
    expect(ran[4]!.query).toBe(
      SessionReplayUserFlowReadService.buildHeaderStatement(CAPPED, MAX).query,
    );
    expect(ran[5]!.query).toBe(
      SessionReplayUserFlowReadService.buildChunkStatement(CAPPED, MAX).query,
    );
    // s0 was not reached, and is the window's third newest.
    expect(sessionIdsOf(response)).toEqual(["s2", "s1", "s0"]);
    // Counted once, by the whole window's count.
    expect(response.sessionsInWindow).toBe(40);
  });

  test("fewer sessions than asked for, where the key read found enough, has the window read whole", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        return [
          keyRow("s3", BOUNDARY_MS + 2000),
          keyRow("s2", BOUNDARY_MS + 1000),
          keyRow("s1", BOUNDARY_MS),
          keyRow("s0", BOUNDARY_MS - 1000),
        ];
      },
      // s1 left retention between the reads.
      headersOfTheSessionsReached: [
        headerRow("s3", BOUNDARY_MS + 2000),
        headerRow("s2", BOUNDARY_MS + 1000),
      ],
      headersOfTheWindow: [
        headerRow("s3", BOUNDARY_MS + 2000),
        headerRow("s2", BOUNDARY_MS + 1000),
        headerRow("s0", BOUNDARY_MS - 1000),
      ],
      count: 3,
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran).slice(4)).toEqual([
      "headers of the window",
      "chunks of the window's newest",
    ]);
    expect(sessionIdsOf(response)).toEqual(["s3", "s2", "s0"]);
  });

  test("sessions tied in the millisecond the key read stopped at keep the read narrowed", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        return [
          keyRow("s3", BOUNDARY_MS + 2000),
          keyRow("s2", BOUNDARY_MS),
          keyRow("s1", BOUNDARY_MS),
          // Tied with the third: reached as well.
          keyRow("s0", BOUNDARY_MS),
          keyRow("s-older", BOUNDARY_MS - 1),
        ];
      },
      headersOfTheSessionsReached: [
        headerRow("s3", BOUNDARY_MS + 2000),
        headerRow("s2", BOUNDARY_MS),
        headerRow("s1", BOUNDARY_MS),
      ],
      count: 9,
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual([
      "key read",
      "headers of the sessions reached",
      "chunks of the sessions reached",
      "count",
    ]);
    expect(sessionIdsOf(response)).toEqual(["s3", "s2", "s1"]);
  });

  test("a window the key read reads to its start is read whole, and counted by that read", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        // Fewer rows than it asked for: every row of the window.
        return [
          keyRow("s2", BOUNDARY_MS + 1000),
          keyRow("s2", BOUNDARY_MS + 1000),
          keyRow("s1", BOUNDARY_MS),
        ];
      },
      headersOfTheWindow: [
        headerRow("s2", BOUNDARY_MS + 1000),
        headerRow("s1", BOUNDARY_MS),
      ],
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual([
      "key read",
      "headers of the window",
      "chunks of the window's newest",
    ]);
    expect(sessionIdsOf(response)).toEqual(["s2", "s1"]);
    expect(response.sessionsInWindow).toBe(2);
    expect(response.isSampled).toBe(false);
  });

  test("an empty window asks nothing past the key read", async () => {
    const ran: Array<Statement> = fakeReads({
      key: (): Array<JSONObject> => {
        return [];
      },
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual(["key read"]);
    expect(response).toEqual({
      pages: [],
      sessions: [],
      sessionsInWindow: 0,
      isSampled: false,
      maxSessions: MAX,
      startUnixMs: REQUEST.startTime.getTime(),
      endUnixMs: REQUEST.endTime.getTime(),
      scope: null,
    });
  });

  test("a window whose newest rows never tell where its newest sessions end is read whole, after three ever longer key reads", async () => {
    const ran: Array<Statement> = fakeReads({
      // One session rewritten more times than any key read takes rows.
      key: (rowLimit: number): Array<JSONObject> => {
        return Array.from({ length: rowLimit }, (): JSONObject => {
          return keyRow("s-busy", BOUNDARY_MS);
        });
      },
      headersOfTheWindow: [headerRow("s-busy", BOUNDARY_MS)],
      count: 1,
    });

    const response: UserFlowJourneysResponseDto =
      await SessionReplayUserFlowReadService.readJourneys(CAPPED);

    expect(kindsOf(ran)).toEqual([
      "key read",
      "key read",
      "key read",
      "headers of the window",
      "chunks of the window's newest",
      "count",
    ]);
    expect(ran.slice(0, 3).map(rowLimitOf)).toEqual([
      MAX * 4,
      MAX * 16,
      MAX * 64,
    ]);
    expect(sessionIdsOf(response)).toEqual(["s-busy"]);
  });

  test("a read narrowed to a person or a session never reads the sort key first", async () => {
    for (const scope of [
      { kind: "user", identifiedUserKeys: ["k".repeat(64)] },
      { kind: "visitor", visitorId: "v".repeat(32) },
      { kind: "session", sessionId: "s".repeat(32) },
    ] as Array<UserFlowJourneysScope>) {
      const ran: Array<Statement> = [];

      jest
        .spyOn(RumSessionService, "executeQuery")
        .mockImplementation(
          async (statement: string | Statement): Promise<never> => {
            ran.push(statement as Statement);

            return fakeResultSet([]) as never;
          },
        );
      jest
        .spyOn(RumSessionChunkService, "executeQuery")
        .mockImplementation(
          async (statement: string | Statement): Promise<never> => {
            ran.push(statement as Statement);

            return fakeResultSet([]) as never;
          },
        );

      const request: UserFlowJourneysRequest = { ...CAPPED, scope: scope };

      await SessionReplayUserFlowReadService.readJourneys(request);

      expect(
        ran.map((statement: Statement): string => {
          return statement.query;
        }),
      ).toEqual([
        SessionReplayUserFlowReadService.buildHeaderStatement(request, MAX)
          .query,
        SessionReplayUserFlowReadService.buildChunkStatement(request, MAX)
          .query,
        SessionReplayUserFlowReadService.buildCountStatement(request).query,
      ]);

      jest.restoreAllMocks();
    }
  });

  describe("the statements narrowed to the sessions reached", () => {
    const since: Date = new Date(BOUNDARY_MS);

    test("the header read groups each session over every version it has in the window", () => {
      const statement: Statement =
        SessionReplayUserFlowReadService.buildHeaderStatement(
          REQUEST,
          250,
          since,
        );
      const query: string = squash(statement.query);

      // The window's WHERE, then the sessions with a version from the boundary on.
      expect(query).toMatch(
        /WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} AND startTime >= \{(p\d+):DateTime64\(9\)\} AND startTime <= \{p\d+:DateTime64\(9\)\} AND retentionDate >= now\(\) AND sessionId GLOBAL IN \( SELECT sessionId FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} AND startTime >= \{(p\d+):DateTime64\(9\)\} AND startTime <= \{p\d+:DateTime64\(9\)\} AND retentionDate >= now\(\) \) GROUP BY sessionId ORDER BY flowStartUnixMs DESC, flowSessionId DESC LIMIT/,
      );

      const [, windowStart, setStart] = query.match(
        /startTime >= \{(p\d+):DateTime64\(9\)\}.*startTime >= \{(p\d+):DateTime64\(9\)\}/,
      )!;

      // The grouping from the window's start, the set from the boundary.
      expect(statement.query_params[windowStart!]).toBe(
        "2026-09-20 00:00:00.000000000",
      );
      expect(statement.query_params[setStart!]).toBe(BOUNDARY);
      expect(boundValues(statement)).toContain(250);
      expect(query).toContain("argMax(deviceType, version) AS flowDeviceType");
      expect(query).toContain("timeout_overflow_mode = 'throw'");
    });

    test("the chunk read takes every session reached, not the window's newest", () => {
      const statement: Statement =
        SessionReplayUserFlowReadService.buildChunkStatement(
          REQUEST,
          777,
          since,
        );
      const query: string = squash(statement.query);

      expect(query).toMatch(
        /AND sessionId GLOBAL IN \( SELECT sessionId FROM \{p\d+:Identifier\} WHERE projectId = \{p\d+:String\} AND rumApplicationId = \{p\d+:String\} AND startTime >= \{p\d+:DateTime64\(9\)\} AND startTime <= \{p\d+:DateTime64\(9\)\} AND retentionDate >= now\(\) \) AND retentionDate >= now\(\)/,
      );
      // No grouping of the headers, and no cap: the header read picks the newest.
      expect(query).not.toContain("flowNewestStart");
      expect(query).not.toContain("argMax(startTime, version)");
      expect(boundValues(statement)).not.toContain(777);
      expect(boundValues(statement)).toContain(BOUNDARY);
      expect(boundValues(statement)).not.toContain(
        "2026-09-20 00:00:00.000000000",
      );
      // The rest is the chunk read's own.
      expect(query).not.toMatch(/\bpayload\b/);
      expect(query).toContain(
        "ORDER BY version DESC LIMIT 1 BY sessionId, tabId, chunkIndex",
      );
    });

    test("every IN over a subquery is GLOBAL, and no identity column is named", () => {
      for (const statement of [
        SessionReplayUserFlowReadService.buildHeaderStatement(
          { ...REQUEST, includeIdentifiedUserLabel: true },
          10,
          since,
        ),
        SessionReplayUserFlowReadService.buildChunkStatement(
          REQUEST,
          10,
          since,
        ),
      ]) {
        const query: string = squash(statement.query);
        const subqueryIns: Array<string> =
          query.match(/\b\w+ (?:NOT )?IN \( SELECT\b/g) || [];

        expect(subqueryIns.length).toBeGreaterThan(0);
        expect(subqueryIns).toEqual(
          subqueryIns.map((found: string): string => {
            return found.replace(/^\w+/, "GLOBAL");
          }),
        );
        expect(statement.query).not.toMatch(/identifiedUser|visitorId/);
        expect(statement.query).not.toContain("HAVING");
      }
    });
  });
});

describe("readUserFlowJourneysResponse", () => {
  test("a scope of an unknown kind is no scope", () => {
    for (const scope of [null, "user", 42, {}, { kind: "everyone" }]) {
      expect(
        readUserFlowJourneysResponse({ pages: [], sessions: [], scope: scope })
          .scope,
      ).toBeNull();
    }
  });

  test("a label that is not there stays not there", () => {
    const scope: unknown = readUserFlowJourneysResponse({
      scope: { kind: "user", identifiedUserKeys: ["k"] },
    }).scope;

    expect(scope).not.toHaveProperty("identifiedUserLabel");
    expect(
      readUserFlowJourneysResponse({
        scope: { kind: "user", identifiedUserLabel: "" },
      }).scope?.identifiedUserLabel,
    ).toBe("");
  });

  test("a recording flag is kept only when it says something", () => {
    const parsed: UserFlowJourneysResponseDto = readUserFlowJourneysResponse({
      pages: ["/a"],
      sessions: [
        { sessionId: "a", pages: [0], hasRecording: false },
        { sessionId: "b", pages: [0], hasRecording: true },
        { sessionId: "c", pages: [0] },
        { sessionId: "d", pages: [0], hasRecording: "yes" },
      ],
    });

    expect(
      parsed.sessions.map(
        (
          session: UserFlowJourneysResponseDto["sessions"][number],
        ): boolean | undefined => {
          return session.hasRecording;
        },
      ),
    ).toEqual([false, true, undefined, undefined]);
  });

  test("drops what it cannot trust instead of rendering it", () => {
    const parsed: UserFlowJourneysResponseDto = readUserFlowJourneysResponse({
      pages: ["/a", "/b"],
      sessions: [
        {
          sessionId: "x",
          startUnixMs: "12",
          pages: [0, 1, 7, -1, "1", 1.5],
          pageSignals: [[1, "2", "nope"], [9, 1, 1], "bad", [0]],
        },
        { pages: [0] },
        null,
      ],
      sessionsInWindow: "3",
      isSampled: 1,
    });

    expect(parsed.sessions).toHaveLength(1);
    expect(parsed.sessions[0]?.startUnixMs).toBe(12);
    expect(parsed.sessions[0]?.pages).toEqual([0, 1, 1]);
    expect(parsed.sessions[0]?.pageSignals).toEqual([[1, 2, 0]]);
    expect(parsed.sessionsInWindow).toBe(3);
    expect(parsed.isSampled).toBe(true);
  });

  test("anything that is not an object reads as empty", () => {
    for (const value of [null, undefined, "x", 42]) {
      const parsed: UserFlowJourneysResponseDto =
        readUserFlowJourneysResponse(value);

      expect(parsed.pages).toEqual([]);
      expect(parsed.sessions).toEqual([]);
      expect(parsed.isSampled).toBe(false);
    }
  });
});
