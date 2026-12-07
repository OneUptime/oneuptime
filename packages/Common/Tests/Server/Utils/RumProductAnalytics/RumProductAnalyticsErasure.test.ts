import {
  PRODUCT_ANALYTICS_ERASURE_IDS_PER_MUTATION,
  PRODUCT_ANALYTICS_SESSION_ID_TABLES,
  ProductAnalyticsErasureFilter,
  buildProductAnalyticsBatchFilters,
  buildProductAnalyticsCountStatement,
  buildProductAnalyticsDeleteStatement,
  buildProductAnalyticsErasureFilters,
  buildProductAnalyticsSessionIdFilters,
  buildProductAnalyticsUserSessionLookup,
} from "../../../../Server/Utils/RumProductAnalytics/RumProductAnalyticsErasure";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { RumSessionErasureRequestType } from "../../../../Models/DatabaseModels/RumSessionErasureRequest";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * What a session replay erasure request takes from product analytics
 * (issue #6444). The tables keep a session's summary for 13 months - longer
 * than most recordings - so these filters are how a subject the recordings
 * no longer name is still erased. Part two adds the events table, every
 * session's events, recorded or not: it goes wherever the summaries go,
 * and a user's events by key too. Every filter is pinned to the project,
 * and to the application when the request names one: a filter that lost
 * either would erase other people's rows.
 */

const projectId: ObjectID = new ObjectID("6600000000000000000000a1");
const applicationId: ObjectID = new ObjectID("6600000000000000000000b1");
const userKey: string = "a".repeat(64);
const databaseName: string = "oneuptime";

function params(statement: Statement): Array<unknown> {
  return Object.values(statement.query_params);
}

function idsOf(count: number): Array<string> {
  return Array.from({ length: count }, (_unused: unknown, index: number) => {
    return index.toString(16).padStart(32, "0");
  });
}

function tablesOf(
  filters: Array<ProductAnalyticsErasureFilter>,
): Array<AnalyticsTableName> {
  return filters.map((filter: ProductAnalyticsErasureFilter) => {
    return filter.tableName;
  });
}

function boundArrays(statement: Statement): Array<Array<string>> {
  return params(statement).filter((value: unknown): boolean => {
    return Array.isArray(value);
  }) as Array<Array<string>>;
}

describe("buildProductAnalyticsErasureFilters", () => {
  test("a list of sessions is removed from the summaries and the events by id, in mutations of at most 1000", () => {
    const ids: Array<string> = idsOf(2500);

    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.BySessionId,
        sessionIds: ids,
      });

    expect(PRODUCT_ANALYTICS_ERASURE_IDS_PER_MUTATION).toBe(1000);
    expect(PRODUCT_ANALYTICS_SESSION_ID_TABLES).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    // Each chunk of ids, from the summaries and then from the events.
    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(filter.where.query).toContain("projectId = ");
      expect(filter.where.query).toContain("sessionId IN ");
      expect(filter.where.query).not.toContain("rumApplicationId");
      expect(params(filter.where)).toContain(projectId.toString());
    }

    expect(
      filters.map((filter: ProductAnalyticsErasureFilter): number => {
        return boundArrays(filter.where)[0]!.length;
      }),
    ).toEqual([1000, 1000, 1000, 1000, 500, 500]);

    for (const tableName of PRODUCT_ANALYTICS_SESSION_ID_TABLES) {
      expect(
        filters
          .filter((filter: ProductAnalyticsErasureFilter): boolean => {
            return filter.tableName === tableName;
          })
          .flatMap((filter: ProductAnalyticsErasureFilter) => {
            return boundArrays(filter.where)[0]!;
          }),
      ).toEqual(ids);
    }
  });

  test("a list's duplicates and empty ids are dropped, and no ids means no delete", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.BySessionId,
        sessionIds: ["s1", "", "s1", "s2"],
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(boundArrays(filter.where)).toEqual([["s1", "s2"]]);
    }

    expect(
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.BySessionId,
        sessionIds: [],
      }),
    ).toEqual([]);
  });

  test("a request scoped to one application stays in it", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        rumApplicationId: applicationId,
        requestType: RumSessionErasureRequestType.BySessionId,
        sessionIds: ["s1"],
      });

    expect(filters).toHaveLength(2);

    for (const filter of filters) {
      expect(filter.where.query).toContain("AND rumApplicationId = ");
      expect(params(filter.where)).toContain(applicationId.toString());
    }
  });

  test("a user: the sessions found for them by id, their monthly rows by key, and every event that named them", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: ` ${userKey} `,
        sessionIds: ["s1", "s2"],
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
      AnalyticsTableName.RumProductAnalyticsUser,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    expect(boundArrays(filters[0]!.where)).toEqual([["s1", "s2"]]);
    expect(boundArrays(filters[1]!.where)).toEqual([["s1", "s2"]]);

    const months: Statement = filters[2]!.where;

    expect(months.query).toContain("personKey = ");
    expect(params(months)).toContain(`u:${userKey}`);
    expect(params(months)).toContain(projectId.toString());

    /*
     * The events by the key itself, trimmed: the sessions found by id are
     * capped per run, this is not.
     */
    const events: Statement = filters[3]!.where;

    expect(events.query).toContain("identifiedUserKey = ");
    expect(events.query).not.toContain("sessionId");
    expect(params(events)).toContain(userKey);
    expect(params(events)).toContain(projectId.toString());
  });

  /*
   * After an ENCRYPTION_SECRET rotation, the user's rows from before it
   * carry the key the previous secret made (#13027): the job finds it, and
   * their monthly rows and events go under both keys.
   */
  test("a user's rows under each of their keys go: the request's own and the one from before a rotation", () => {
    const keyBefore: string = "b".repeat(64);
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        otherUserKeys: [keyBefore, userKey, " "],
        sessionIds: ["s1"],
      });

    const months: Statement = filters[2]!.where;

    expect(months.query).toMatch(/personKey IN \(\{p\d+:Array\(String\)\}\)/);
    expect(boundArrays(months)).toEqual([[`u:${userKey}`, `u:${keyBefore}`]]);

    const events: Statement = filters[3]!.where;

    expect(events.query).toMatch(
      /identifiedUserKey IN \(\{p\d+:Array\(String\)\}\)/,
    );
    expect(boundArrays(events)).toEqual([[userKey, keyBefore]]);
  });

  test("a user with no sessions left still loses their monthly rows and their events", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        rumApplicationId: applicationId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsUser,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(filter.where.query).toContain("AND rumApplicationId = ");
      expect(params(filter.where)).toContain(applicationId.toString());
    }
  });

  test("a user request without a key is refused, not run as every anonymous person", () => {
    for (const targetValue of [undefined, "", "   "]) {
      expect(() => {
        return buildProductAnalyticsErasureFilters({
          projectId: projectId,
          requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
          targetValue: targetValue,
        });
      }).toThrow("no user key");
    }
  });

  test("an application: every row of it, in every table", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByRumApplication,
        targetValue: applicationId.toString(),
      });

    expect(
      filters.map((filter: ProductAnalyticsErasureFilter) => {
        return filter.tableName;
      }),
    ).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsUser,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(filter.where.query).toContain("projectId = ");
      expect(filter.where.query).toContain("AND rumApplicationId = ");
      expect(params(filter.where)).toContain(applicationId.toString());
      expect(params(filter.where)).toContain(projectId.toString());
    }
  });

  test("an application request reads the id from the relation when targetValue is empty, and refuses with neither", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByRumApplication,
        rumApplicationId: applicationId,
      });

    expect(params(filters[0]!.where)).toContain(applicationId.toString());

    expect(() => {
      return buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByRumApplication,
      });
    }).toThrow("no application id");
  });

  test("a date range: the sessions that started in it and the events that happened in it; the monthly rows stay", () => {
    const startDate: Date = new Date("2026-01-01T00:00:00.000Z");
    const endDate: Date = new Date("2026-01-31T23:59:59.000Z");

    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        rumApplicationId: applicationId,
        requestType: RumSessionErasureRequestType.ByDateRange,
        startDate: startDate,
        endDate: endDate,
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    const where: Statement = filters[0]!.where;

    expect(where.query).toContain("startTime >= ");
    expect(where.query).toContain("startTime <= ");
    expect(where.query).toContain("AND rumApplicationId = ");
    expect(params(where)).toContain(applicationId.toString());
    expect(where.query).not.toContain("personKey");

    const events: Statement = filters[1]!.where;

    expect(events.query).toContain("time >= ");
    expect(events.query).toContain("time <= ");
    expect(events.query).not.toContain("startTime");
    expect(events.query).toContain("AND rumApplicationId = ");
    expect(params(events)).toContain(applicationId.toString());
    // Both ends bound, to the nanosecond the time column holds.
    expect(params(events)).toContain("2026-01-01 00:00:00.000000000");
    expect(params(events)).toContain("2026-01-31 23:59:59.000000000");
  });

  test("a date range without both ends is refused", () => {
    expect(() => {
      return buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByDateRange,
        startDate: new Date(),
      });
    }).toThrow("no start or end date");
  });

  test("a request type it does not know is refused, never guessed at", () => {
    expect(() => {
      return buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: "ByEverything" as RumSessionErasureRequestType,
      });
    }).toThrow("Unsupported erasure request type");
  });

  test("ids, keys and dates are bound, never written into the SQL", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        sessionIds: ["11111111111111111111111111111111"],
      });

    for (const filter of filters) {
      expect(filter.where.query).not.toContain(userKey);
      expect(filter.where.query).not.toContain(projectId.toString());
      expect(filter.where.query).not.toContain(
        "11111111111111111111111111111111",
      );
    }
  });
});

describe("buildProductAnalyticsUserSessionLookup", () => {
  test("reads the user's sessions across the cluster, scoped and capped", () => {
    const statement: Statement = buildProductAnalyticsUserSessionLookup({
      databaseName: databaseName,
      projectId: projectId,
      identifiedUserKey: userKey,
      rumApplicationId: applicationId,
      limit: 10000,
    });

    expect(statement.query).toContain(
      "SELECT DISTINCT sessionId AS paSessionId",
    );
    expect(statement.query).toContain("identifiedUserKey = ");
    expect(statement.query).toContain("AND rumApplicationId = ");
    expect(statement.query).toContain("LIMIT ");

    /*
     * The Distributed table, not the shard's own: the lookup has to see
     * every shard, and the deletes then go to every shard ON CLUSTER.
     */
    expect(params(statement)).toContain(
      AnalyticsTableName.RumProductAnalyticsSession,
    );
    expect(params(statement)).not.toContain(
      `${AnalyticsTableName.RumProductAnalyticsSession}Local`,
    );
    expect(params(statement)).toContain(databaseName);
    expect(params(statement)).toContain(userKey);
    expect(params(statement)).toContain(10000);
    expect(params(statement)).toContain(applicationId.toString());
  });

  test("reads the events instead when asked: they hold the sessions no recording kept", () => {
    const statement: Statement = buildProductAnalyticsUserSessionLookup({
      databaseName: databaseName,
      projectId: projectId,
      identifiedUserKey: userKey,
      limit: 10000,
      tableName: AnalyticsTableName.RumProductAnalyticsEvent,
    });

    expect(statement.query).toContain(
      "SELECT DISTINCT sessionId AS paSessionId",
    );
    expect(params(statement)).toContain(
      AnalyticsTableName.RumProductAnalyticsEvent,
    );
    expect(params(statement)).not.toContain(
      AnalyticsTableName.RumProductAnalyticsSession,
    );
    expect(params(statement)).toContain(userKey);
  });

  test("an empty key is refused: it is every session in which nobody signed in", () => {
    for (const identifiedUserKey of ["", "  "]) {
      expect(() => {
        return buildProductAnalyticsUserSessionLookup({
          databaseName: databaseName,
          projectId: projectId,
          identifiedUserKey: identifiedUserKey,
          // Other keys do not stand in for the request's own.
          otherUserKeys: ["b".repeat(64)],
          limit: 10,
        });
      }).toThrow("no user key");
    }
  });

  test("with the user's other keys, the sessions that named them under any of them (#13027)", () => {
    const keyBefore: string = "b".repeat(64);
    const statement: Statement = buildProductAnalyticsUserSessionLookup({
      databaseName: databaseName,
      projectId: projectId,
      identifiedUserKey: userKey,
      otherUserKeys: [keyBefore],
      limit: 10000,
    });

    expect(statement.query).toMatch(
      /AND identifiedUserKey IN \(\{p\d+:Array\(String\)\}\) LIMIT \{p\d+:Int32\}/,
    );
    expect(boundArrays(statement)).toEqual([[userKey, keyBefore]]);
  });
});

describe("buildProductAnalyticsDeleteStatement", () => {
  test("a mutation on each table's LOCAL storage, ON CLUSTER, with the filter as its WHERE", () => {
    for (const tableName of [
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsUser,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]) {
      const filters: Array<ProductAnalyticsErasureFilter> =
        buildProductAnalyticsErasureFilters({
          projectId: projectId,
          requestType: RumSessionErasureRequestType.ByRumApplication,
          targetValue: applicationId.toString(),
        }).filter((filter: ProductAnalyticsErasureFilter): boolean => {
          return filter.tableName === tableName;
        });

      const statement: Statement = buildProductAnalyticsDeleteStatement({
        databaseName: databaseName,
        filter: filters[0]!,
      });

      expect(statement.query).toMatch(/^ALTER TABLE /);
      expect(statement.query).toContain(" ON CLUSTER ");
      expect(statement.query).toContain(" DELETE WHERE projectId = ");
      expect(statement.query).toContain("AND rumApplicationId = ");
      expect(params(statement)).toContain(`${tableName}Local`);
      expect(params(statement)).not.toContain(tableName);
      expect(params(statement)).toContain(databaseName);
      expect(params(statement)).toContain(projectId.toString());
      expect(params(statement)).toContain(applicationId.toString());
    }
  });
});

describe("buildProductAnalyticsErasureFilters - a user's pass that leaves more for the next (issue #6628)", () => {
  test("takes only the sessions it found, by id: the rows by key wait for the last pass", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: userKey,
        sessionIds: ["s1", "s2"],
        isFinalPass: false,
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(filter.where.query).toContain("sessionId IN ");
      expect(filter.where.query).not.toContain("personKey");
      expect(filter.where.query).not.toContain("identifiedUserKey");
    }
  });

  test("the last pass, said or left out, takes the rows by key too", () => {
    for (const isFinalPass of [true, undefined]) {
      expect(
        tablesOf(
          buildProductAnalyticsErasureFilters({
            projectId: projectId,
            requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
            targetValue: userKey,
            sessionIds: ["s1"],
            isFinalPass: isFinalPass,
          }),
        ),
      ).toEqual([
        AnalyticsTableName.RumProductAnalyticsSession,
        AnalyticsTableName.RumProductAnalyticsEvent,
        AnalyticsTableName.RumProductAnalyticsUser,
        AnalyticsTableName.RumProductAnalyticsEvent,
      ]);
    }
  });

  test("a pass that is not the last still refuses a request without a key", () => {
    expect(() => {
      return buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByIdentifiedUserKey,
        targetValue: " ",
        isFinalPass: false,
      });
    }).toThrow("no user key");
  });
});

describe("buildProductAnalyticsBatchFilters (issue #6628)", () => {
  const ids: Array<string> = ["s1", "s2"];

  test("an id list's and a user's batches take their sessions' summaries and events by id", () => {
    for (const requestType of [
      RumSessionErasureRequestType.BySessionId,
      RumSessionErasureRequestType.ByIdentifiedUserKey,
    ]) {
      const filters: Array<ProductAnalyticsErasureFilter> =
        buildProductAnalyticsBatchFilters({
          projectId: projectId,
          requestType: requestType,
          sessionIds: ids,
        });

      expect(tablesOf(filters)).toEqual([
        AnalyticsTableName.RumProductAnalyticsSession,
        AnalyticsTableName.RumProductAnalyticsEvent,
      ]);

      for (const filter of filters) {
        expect(filter.where.query).toContain("projectId = ");
        expect(filter.where.query).toContain("sessionId IN ");
        expect(boundArrays(filter.where)).toEqual([ids]);
      }
    }
  });

  test("an application's batches take nothing: its application-wide deletes take every row once", () => {
    expect(
      buildProductAnalyticsBatchFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByRumApplication,
        sessionIds: ids,
      }),
    ).toEqual([]);
  });

  test("a date range's batches take their sessions' events outside the range, by id, and no summary", () => {
    const startDate: Date = new Date("2026-01-01T00:00:00.000Z");
    const endDate: Date = new Date("2026-01-31T23:59:59.000Z");

    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsBatchFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByDateRange,
        sessionIds: ids,
        startDate: startDate,
        endDate: endDate,
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    const where: Statement = filters[0]!.where;

    expect(where.query).toContain("sessionId IN ");
    expect(where.query).toContain(" AND (time < ");
    expect(where.query).toContain(" OR time > ");
    expect(params(where)).toContain("2026-01-01 00:00:00.000000000");
    expect(params(where)).toContain("2026-01-31 23:59:59.000000000");
  });

  test("its events outside the range and the range deletes' events never meet", () => {
    const startDate: Date = new Date("2026-01-01T00:00:00.000Z");
    const endDate: Date = new Date("2026-01-31T23:59:59.000Z");

    const batch: Statement = buildProductAnalyticsBatchFilters({
      projectId: projectId,
      requestType: RumSessionErasureRequestType.ByDateRange,
      sessionIds: ids,
      startDate: startDate,
      endDate: endDate,
    })[0]!.where;

    const range: Statement = buildProductAnalyticsErasureFilters({
      projectId: projectId,
      requestType: RumSessionErasureRequestType.ByDateRange,
      startDate: startDate,
      endDate: endDate,
    })[1]!.where;

    /* One takes time < start OR time > end, the other start <= time <= end. */
    expect(range.query).toContain("time >= ");
    expect(range.query).toContain("time <= ");
    expect(batch.query).toMatch(
      /\(time < \{p\d+:[^}]+\} OR time > \{p\d+:[^}]+\}\)$/,
    );
  });

  test("a date range batch without both ends is refused", () => {
    expect(() => {
      return buildProductAnalyticsBatchFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByDateRange,
        sessionIds: ids,
        startDate: new Date(),
      });
    }).toThrow("no start or end date");
  });

  test("a batch with no sessions takes nothing", () => {
    expect(
      buildProductAnalyticsBatchFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.BySessionId,
        sessionIds: [],
      }),
    ).toEqual([]);
  });
});

describe("buildProductAnalyticsSessionIdFilters", () => {
  test("names only the tables asked for, scoped, with what it is given added to every WHERE", () => {
    const filters: Array<ProductAnalyticsErasureFilter> =
      buildProductAnalyticsSessionIdFilters({
        projectId: projectId,
        rumApplicationId: applicationId,
        sessionIds: idsOf(1500),
        tableNames: [AnalyticsTableName.RumProductAnalyticsEvent],
        extra: (): Statement => {
          return new Statement([" AND 1 = 1"]);
        },
      });

    expect(tablesOf(filters)).toEqual([
      AnalyticsTableName.RumProductAnalyticsEvent,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]);

    for (const filter of filters) {
      expect(filter.where.query).toContain("AND rumApplicationId = ");
      expect(filter.where.query).toMatch(/ AND 1 = 1$/);
    }
  });
});

describe("buildProductAnalyticsCountStatement (issue #6628)", () => {
  function countFor(tableName: AnalyticsTableName): Statement {
    const filter: ProductAnalyticsErasureFilter =
      buildProductAnalyticsErasureFilters({
        projectId: projectId,
        requestType: RumSessionErasureRequestType.ByRumApplication,
        targetValue: applicationId.toString(),
      }).find((entry: ProductAnalyticsErasureFilter): boolean => {
        return entry.tableName === tableName;
      })!;

    return buildProductAnalyticsCountStatement({
      databaseName: databaseName,
      filter: filter,
    });
  }

  test("counts a session summary once, however many of its writes are unmerged", () => {
    const statement: Statement = countFor(
      AnalyticsTableName.RumProductAnalyticsSession,
    );

    expect(statement.query).toMatch(
      /^SELECT toFloat64\(uniqExact\(sessionId\)\) AS paRows FROM /,
    );
  });

  test("counts a person's month once", () => {
    expect(countFor(AnalyticsTableName.RumProductAnalyticsUser).query).toMatch(
      /^SELECT toFloat64\(uniqExact\(personKey, month\)\) AS paRows FROM /,
    );
  });

  test("counts every event", () => {
    expect(countFor(AnalyticsTableName.RumProductAnalyticsEvent).query).toMatch(
      /^SELECT toFloat64\(count\(\)\) AS paRows FROM /,
    );
  });

  test("reads the Distributed table under the delete's own WHERE, everything bound", () => {
    for (const tableName of [
      AnalyticsTableName.RumProductAnalyticsSession,
      AnalyticsTableName.RumProductAnalyticsUser,
      AnalyticsTableName.RumProductAnalyticsEvent,
    ]) {
      const statement: Statement = countFor(tableName);

      expect(statement.query).toContain(" WHERE projectId = ");
      expect(statement.query).toContain("AND rumApplicationId = ");
      expect(params(statement)).toContain(tableName);
      expect(params(statement)).not.toContain(`${tableName}Local`);
      expect(params(statement)).toContain(databaseName);
      expect(params(statement)).toContain(projectId.toString());
      expect(statement.query).not.toContain(projectId.toString());
    }
  });

  test("refuses a table erasure does not count, rather than guess", () => {
    expect(() => {
      return buildProductAnalyticsCountStatement({
        databaseName: databaseName,
        filter: {
          tableName: AnalyticsTableName.RumSession,
          where: new Statement(["1 = 1"]),
        },
      });
    }).toThrow("not a product analytics table");
  });
});
