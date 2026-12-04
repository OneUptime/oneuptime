import { describe, expect, test } from "@jest/globals";
import {
  granulesWithAnyAttributeKey,
  rowsWithAttribute,
} from "../../../../Server/Utils/AnalyticsDatabase/AttributeKeyPrefilter";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import { TRACE_JOB_ATTRIBUTES } from "../../../../Server/Utils/DataObservability/TraceJobDiscovery";
import { STATEMENT_TEXT_ATTRIBUTES } from "../../../../Server/Utils/CodeRepository/ProductionReview/ProductionReviewDataImpact";
import { DATABASE_SYSTEM_ATTRIBUTES } from "../../../../Types/DatabaseServer/DatabaseTelemetryResolver";

/*
 * A read that wants only the spans holding one of a few attributes names
 * their keys, so the bloom filter over attributeKeys skips the granules
 * that hold none (#12348). It narrows granules only, never rows: an index
 * hint, which reads nothing but the index. And it prunes by a constant
 * only: the keys go as a plain Array(String) parameter, which ClickHouse
 * puts in the query before it plans the read, never hex encoded, which it
 * would decode as the read runs.
 */

const PLAIN_KEYS_HINT: RegExp =
  /^indexHint\(hasAny\(attributeKeys, \{p0:Array\(String\)\}\)\)$/;

describe("granulesWithAnyAttributeKey", () => {
  test("names the keys as one plain Array(String) parameter, inside an index hint", () => {
    const statement: Statement = granulesWithAnyAttributeKey([
      "db.system.name",
      "db.system",
    ]);

    expect(statement.query).toMatch(PLAIN_KEYS_HINT);
    expect(statement.query_params).toEqual({
      p0: ["db.system.name", "db.system"],
    });
  });

  test.each([
    ["the jobs' attributes", TRACE_JOB_ATTRIBUTES],
    ["a database system's", DATABASE_SYSTEM_ATTRIBUTES],
    ["a statement's", STATEMENT_TEXT_ATTRIBUTES],
    ["an endpoint's route", ["http.route"]],
  ])(
    "%s go as a constant the index prunes by, never hex encoded",
    (_name: string, keys: ReadonlyArray<string>) => {
      const statement: Statement = granulesWithAnyAttributeKey(keys);

      expect(statement.query).toMatch(PLAIN_KEYS_HINT);
      expect(statement.query).not.toContain("unhex");
      expect(statement.query_params["p0"]).toEqual([...keys]);
    },
  );

  test("the list is a copy: the constant it was made from is never changed", () => {
    const keys: Array<string> = ["resource.k8s.job.name"];
    const statement: Statement = granulesWithAnyAttributeKey(keys);

    (statement.query_params["p0"] as Array<string>).push("changed");

    expect(keys).toEqual(["resource.k8s.job.name"]);
  });
});

/*
 * A facet of an attribute, or a group by one, counts the rows that hold it:
 * the granules holding its key by the index alone, then the rows whose map
 * holds it (#12510). has(attributeKeys, key) in the WHERE picked the same
 * rows, but read and decompressed every kept row's whole key array beside
 * its map.
 */
describe("rowsWithAttribute", () => {
  test("keeps the key's granules by the index alone, then the rows whose map holds it", () => {
    const statement: Statement = rowsWithAttribute("http.route");

    expect(statement.query).toBe(
      "indexHint(hasAny(attributeKeys, {p0:Array(String)})) AND mapContains(attributes, {p1:String})",
    );
    expect(statement.query_params).toEqual({
      p0: ["http.route"],
      p1: "http.route",
    });
  });

  test.each(["http.route", "messaging.system", "db.system.name"])(
    "never tests a row's key array for %s, and names the key as a constant the index prunes by",
    (key: string) => {
      const statement: Statement = rowsWithAttribute(key);

      expect(statement.query).not.toMatch(/(^|[^A-Za-z])has\(attributeKeys/);
      expect(statement.query).not.toContain("unhex");
      expect(statement.query_params["p0"]).toEqual([key]);
    },
  );

  test("numbers its parameters after those of the statement it joins", () => {
    const statement: Statement = granulesWithAnyAttributeKey(["db.system"]);

    statement.append(" AND ");
    statement.append(rowsWithAttribute("http.route"));

    expect(statement.query).toBe(
      "indexHint(hasAny(attributeKeys, {p0:Array(String)})) AND indexHint(hasAny(attributeKeys, {p1:Array(String)})) AND mapContains(attributes, {p2:String})",
    );
    expect(statement.query_params).toEqual({
      p0: ["db.system"],
      p1: ["http.route"],
      p2: "http.route",
    });
  });
});
