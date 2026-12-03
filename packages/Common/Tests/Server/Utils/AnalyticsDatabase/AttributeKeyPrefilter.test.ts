import { describe, expect, test } from "@jest/globals";
import { granulesWithAnyAttributeKey } from "../../../../Server/Utils/AnalyticsDatabase/AttributeKeyPrefilter";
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
