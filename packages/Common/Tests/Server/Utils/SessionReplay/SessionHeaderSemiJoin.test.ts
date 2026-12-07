import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  appendSessionHeaderSemiJoin,
  SessionHeaderMatch,
  SessionHeaderWindow,
} from "../../../../Server/Utils/SessionReplay/SessionHeaderSemiJoin";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import ObjectID from "../../../../Types/ObjectID";
import { describe, expect, test } from "@jest/globals";

/*
 * The WHERE pre-filter of the per-session header reads (issue #12240),
 * without a database. The real-ClickHouse suite
 * (App/Tests/Telemetry/SessionReplayListSemiJoinClickhouse.test.ts) proves
 * the lists it narrows are the lists it did not; this one pins the shape
 * that makes that so: GLOBAL IN by sessionId alone, over exactly the
 * window the read groups, every value bound.
 */

const WINDOW: SessionHeaderWindow = {
  projectId: new ObjectID("6600000000000000000000e1"),
  rumApplicationId: new ObjectID("6600000000000000000000e2"),
  startTime: new Date("2026-11-01T00:00:00.000Z"),
  endTime: new Date("2026-12-01T00:00:00.000Z"),
};

function squash(query: string): string {
  return query.replace(/\s+/g, " ").trim();
}

function semiJoin(
  matches: Array<SessionHeaderMatch>,
  window: SessionHeaderWindow = WINDOW,
): Statement {
  const statement: Statement = SQL`SELECT 1 FROM t WHERE x = 1`;

  appendSessionHeaderSemiJoin(statement, window, matches);

  return statement;
}

// The text after the base statement, with each bound parameter as {P}.
function appended(statement: Statement): string {
  return squash(
    statement.query
      .substring("SELECT 1 FROM t WHERE x = 1".length)
      .replace(/\{p\d+:[A-Za-z0-9()]+\}/g, "{P}"),
  );
}

describe("appendSessionHeaderSemiJoin", () => {
  test("appends nothing without a match, so an unfiltered read is unchanged", () => {
    const statement: Statement = semiJoin([]);

    expect(statement.query).toBe("SELECT 1 FROM t WHERE x = 1");
    expect(Object.keys(statement.query_params)).toHaveLength(0);
  });

  test("keeps the sessions one version of which matches, by sessionId alone, through GLOBAL IN", () => {
    const statement: Statement = semiJoin([
      { kind: "equals", column: "visitorId", value: "a".repeat(32) },
    ]);

    expect(appended(statement)).toBe(
      "AND sessionId GLOBAL IN ( SELECT sessionId FROM {P} WHERE projectId = {P} AND rumApplicationId = {P} AND startTime >= {P} AND startTime <= {P} AND retentionDate >= now() AND visitorId = {P} )",
    );
    /* Never the (startTime, sessionId) tuple: a session's versions can disagree on it. */
    expect(statement.query).not.toContain("(startTime, sessionId)");
    /* Never a plain IN: RumSessionV1 is Distributed, and two shards refuse it. */
    expect(statement.query).not.toMatch(/sessionId IN/);
  });

  test("reads exactly the window the read groups, every value bound", () => {
    const statement: Statement = semiJoin([
      { kind: "userKeys", identifiedUserKeys: ["k".repeat(64)] },
    ]);
    const values: Array<unknown> = Object.values(statement.query_params);

    expect(values).toEqual([
      AnalyticsTableName.RumSession,
      WINDOW.projectId.toString(),
      WINDOW.rumApplicationId.toString(),
      "2026-11-01 00:00:00.000000000",
      "2026-12-01 00:00:00.000000000",
      "k".repeat(64),
    ]);
    expect(statement.query).not.toContain("k".repeat(64));
    expect(statement.query).toMatch(
      /startTime >= \{p\d+:DateTime64\(9\)\}\s+AND startTime <= \{p\d+:DateTime64\(9\)\}/,
    );
  });

  test("a keyset cursor bounds the subquery as it bounds the read", () => {
    const statement: Statement = semiJoin(
      [{ kind: "equals", column: "visitorId", value: "a".repeat(32) }],
      { ...WINDOW, startTimeAtMost: new Date("2026-11-20T12:00:00.000Z") },
    );

    expect(appended(statement)).toBe(
      "AND sessionId GLOBAL IN ( SELECT sessionId FROM {P} WHERE projectId = {P} AND rumApplicationId = {P} AND startTime >= {P} AND startTime <= {P} AND startTime <= {P} AND retentionDate >= now() AND visitorId = {P} )",
    );
    expect(Object.values(statement.query_params)).toContain(
      "2026-11-20 12:00:00.000000000",
    );
  });

  test("array membership is has() over the raw array, which its bloom filter prunes", () => {
    const routes: Statement = semiJoin([
      { kind: "has", column: "routes", value: "https://shop.example.com/cart" },
    ]);
    const signals: Statement = semiJoin([
      { kind: "has", column: "customSignalNames", value: "Payment failed" },
    ]);

    expect(appended(routes)).toContain("AND has(routes, {P}) )");
    expect(Object.values(routes.query_params)).toContain(
      "https://shop.example.com/cart",
    );
    expect(appended(signals)).toContain("AND has(customSignalNames, {P}) )");
    expect(signals.query).not.toContain("Payment failed");
  });

  /*
   * A person by their key, as ever; during an ENCRYPTION_SECRET rotation by
   * the key the previous secret made as well, which their sessions from
   * before it carry (#13027). A set the bloom filter prunes by, like the key.
   */
  test("a person is their key, or during a rotation one of their keys", () => {
    const one: Statement = semiJoin([
      { kind: "userKeys", identifiedUserKeys: ["a".repeat(64)] },
    ]);
    const both: Statement = semiJoin([
      {
        kind: "userKeys",
        identifiedUserKeys: ["a".repeat(64), "b".repeat(64)],
      },
    ]);

    expect(appended(one)).toContain(
      "AND retentionDate >= now() AND identifiedUserKey = {P} )",
    );
    expect(appended(both)).toContain(
      "AND retentionDate >= now() AND identifiedUserKey IN ({P}) )",
    );
    expect(Object.values(both.query_params)).toContainEqual([
      "a".repeat(64),
      "b".repeat(64),
    ]);
    expect(both.query).not.toContain("a".repeat(64));
  });

  test("an error is the one flag it reads, and only ever as true", () => {
    const statement: Statement = semiJoin([{ kind: "hasError" }]);

    expect(appended(statement)).toContain(
      "AND retentionDate >= now() AND hasError = true )",
    );
    expect(statement.query).not.toContain("hasError = false");
  });

  test("several matches are one subquery: a session one version of which matches them all", () => {
    const statement: Statement = semiJoin([
      { kind: "equals", column: "visitorId", value: "a".repeat(32) },
      { kind: "has", column: "routes", value: "/checkout" },
      { kind: "hasError" },
    ]);
    const text: string = appended(statement);

    expect(text.match(/GLOBAL IN/g)).toHaveLength(1);
    expect(text.match(/SELECT sessionId/g)).toHaveLength(1);
    expect(text).toContain(
      "AND retentionDate >= now() AND visitorId = {P} AND has(routes, {P}) AND hasError = true )",
    );
  });

  test("a value that looks like SQL stays a bound value", () => {
    const value: string = "o'brien') OR (sessionId != '";
    const statement: Statement = semiJoin([
      { kind: "equals", column: "visitorId", value: value },
      { kind: "has", column: "routes", value: value },
    ]);

    expect(statement.query).not.toContain("o'brien");
    expect(statement.query).not.toContain("sessionId != ");
    expect(
      Object.values(statement.query_params).filter((bound: unknown) => {
        return bound === value;
      }),
    ).toHaveLength(2);
  });
});
