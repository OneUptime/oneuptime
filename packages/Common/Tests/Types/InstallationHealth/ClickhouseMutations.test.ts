import { describe, expect, test } from "@jest/globals";
import {
  ClickhouseMutationsAnswer,
  getKillMutationStatement,
  parseClickhouseMutationsAnswer,
  quoteClickhouseString,
  UNCHECKED_CLICKHOUSE_MUTATIONS,
} from "../../../Types/InstallationHealth/ClickhouseMutations";

/*
 * The ClickHouse page's "Mutations and merges" card (#12791): the
 * statement that kills one mutation, and the answer the browser reads.
 */

describe("the statement that kills a mutation", () => {
  test("names the mutation by its database, table and ID, so it kills that one and no other", () => {
    expect(
      getKillMutationStatement({
        database: "oneuptime",
        table: "LogItemV2",
        mutationId: "mutation_1042.txt",
      }),
    ).toBe(
      "KILL MUTATION WHERE database = 'oneuptime' AND table = 'LogItemV2' AND mutation_id = 'mutation_1042.txt';",
    );
  });

  test("escapes a quote or a backslash in a name, so the statement stays one statement", () => {
    expect(quoteClickhouseString("it's")).toBe("'it\\'s'");
    expect(quoteClickhouseString("a\\b")).toBe("'a\\\\b'");
    expect(
      getKillMutationStatement({
        database: "db",
        table: "t'; DROP TABLE x; --",
        mutationId: "m",
      }),
    ).toBe(
      "KILL MUTATION WHERE database = 'db' AND table = 't\\'; DROP TABLE x; --' AND mutation_id = 'm';",
    );
  });
});

describe("the answer the browser reads", () => {
  test("keeps each mutation with why it failed, the merges and the settings", () => {
    const answer: ClickhouseMutationsAnswer | null =
      parseClickhouseMutationsAnswer({
        checked: true,
        unfinished: 2,
        failed: 1,
        mutations: [
          {
            database: "oneuptime",
            table: "LogItemV2",
            mutationId: "mutation_7.txt",
            partsToDo: 12,
            createdAt: "2026-12-04T08:00:00.000Z",
            failedAt: "2026-12-04T09:00:00.000Z",
            failReason: "Code: 243. Not enough space on disk.",
          },
          {
            database: "oneuptime",
            table: "SpanItemV2",
            mutationId: "mutation_8.txt",
            partsToDo: "3",
            createdAt: "2026-12-04T08:30:00.000Z",
            failedAt: null,
            failReason: "",
          },
          // Not a mutation: left out.
          { database: "oneuptime", table: "" },
          "mutation_9.txt",
        ],
        activeMerges: 4,
        settings: [
          { name: "background_pool_size", value: "16" },
          { name: "", value: "1" },
        ],
      });

    expect(answer).toEqual({
      checked: true,
      unfinished: 2,
      failed: 1,
      mutations: [
        {
          database: "oneuptime",
          table: "LogItemV2",
          mutationId: "mutation_7.txt",
          partsToDo: 12,
          createdAt: "2026-12-04T08:00:00.000Z",
          failedAt: "2026-12-04T09:00:00.000Z",
          failReason: "Code: 243. Not enough space on disk.",
        },
        {
          database: "oneuptime",
          table: "SpanItemV2",
          mutationId: "mutation_8.txt",
          partsToDo: 3,
          createdAt: "2026-12-04T08:30:00.000Z",
          failedAt: null,
          failReason: null,
        },
      ],
      activeMerges: 4,
      settings: [{ name: "background_pool_size", value: "16" }],
    });
  });

  test("is no answer when it is not one", () => {
    expect(parseClickhouseMutationsAnswer(null)).toBeNull();
    expect(parseClickhouseMutationsAnswer("<html>")).toBeNull();
    expect(parseClickhouseMutationsAnswer({ mutations: [] })).toBeNull();
  });

  test("says when ClickHouse did not answer, with nothing read", () => {
    expect(
      parseClickhouseMutationsAnswer(
        JSON.parse(JSON.stringify(UNCHECKED_CLICKHOUSE_MUTATIONS)),
      ),
    ).toEqual(UNCHECKED_CLICKHOUSE_MUTATIONS);
    expect(UNCHECKED_CLICKHOUSE_MUTATIONS.checked).toBe(false);
  });
});
