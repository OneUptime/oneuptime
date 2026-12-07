import { describe, expect, jest, test, beforeEach } from "@jest/globals";

/*
 * How the data migrations that drop a projection find which a table has
 * (ClickHouseMigrationUtil.getProjectionNames), on a server without
 * system.projections. ClickHouse 24.8 has none: asking it failed the
 * migration at every run, and a failed migration holds back every one after
 * it. There the names are read from the table's definition.
 *
 * The definitions here are what ClickHouse 24.8.14.39 wrote in
 * system.tables.create_table_query for a table made with
 *
 *   CREATE TABLE probe12231.t (projectId String COMMENT 'see, PROJECTION
 *   fake (x)', traceId String, x UInt64, INDEX idx_trace_id traceId TYPE
 *   bloom_filter(0.01) GRANULARITY 1, PROJECTION p_agg (...), PROJECTION
 *   `p-odd name` (...)) ENGINE = MergeTree ORDER BY (projectId, x)
 *
 * and after ALTER TABLE ... DROP PROJECTION p_agg; ClickHouse 26.7.38.18
 * wrote the same. DropReplacedHistogramProjections.test.ts pins the read on
 * a server that has system.projections;
 * DropTraceByIdAndExceptionGroupProjectionsClickhouse.test.ts runs both
 * against real servers.
 */

jest.mock("Common/Server/Services/MetricService", () => {
  return {
    __esModule: true,
    default: { execute: jest.fn(), executeQuery: jest.fn() },
  };
});

import { MigrationExecuteOptions } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import { JSONObject } from "Common/Types/JSON";
import ClickHouseMigrationUtil from "../../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";

type MockFunction = ReturnType<typeof jest.fn>;

const executeQuery: MockFunction = (
  MetricService as unknown as { executeQuery: MockFunction }
).executeQuery;

const DEFINITION_ON_24_8: string =
  "CREATE TABLE probe12231.t (`projectId` String COMMENT 'see, PROJECTION fake (x)', `traceId` String, `x` UInt64, INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1, PROJECTION p_agg (SELECT projectId, count() GROUP BY projectId), PROJECTION `p-odd name` (SELECT projectId, traceId, x ORDER BY traceId)) ENGINE = MergeTree ORDER BY (projectId, x) SETTINGS index_granularity = 8192";

const DEFINITION_AFTER_DROP_ON_24_8: string =
  "CREATE TABLE probe12231.t (`projectId` String COMMENT 'see, PROJECTION fake (x)', `traceId` String, `x` UInt64, INDEX idx_trace_id traceId TYPE bloom_filter(0.01) GRANULARITY 1, PROJECTION `p-odd name` (SELECT projectId, traceId, x ORDER BY traceId)) ENGINE = MergeTree ORDER BY (projectId, x) SETTINGS index_granularity = 8192";

const CHECK_QUERY: string =
  "SELECT count() AS found FROM system.tables WHERE database = 'system' AND name = 'projections'";

// What each query is answered with: the check, then the table's row.
function answer(data: {
  found: Array<JSONObject>;
  table: Array<JSONObject>;
}): void {
  executeQuery.mockImplementation((async (query: string) => {
    return {
      json: async () => {
        return { data: query === CHECK_QUERY ? data.found : data.table };
      },
    };
  }) as never);
}

function queries(): Array<string> {
  return executeQuery.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

beforeEach(() => {
  executeQuery.mockReset();
});

describe("ClickHouseMigrationUtil.serverListsProjections", () => {
  test("asks the server whether it has system.projections, through the migration connection", async () => {
    answer({ found: [{ found: "1" }], table: [] });

    expect(await ClickHouseMigrationUtil.serverListsProjections()).toBe(true);
    expect(executeQuery.mock.calls).toEqual([
      [CHECK_QUERY, MigrationExecuteOptions],
    ]);
  });

  test("a server that has it says so as a string or a number", async () => {
    answer({ found: [{ found: 1 }], table: [] });

    expect(await ClickHouseMigrationUtil.serverListsProjections()).toBe(true);
  });

  test("ClickHouse 24.8 has not", async () => {
    answer({ found: [{ found: "0" }], table: [] });

    expect(await ClickHouseMigrationUtil.serverListsProjections()).toBe(false);
  });

  test("an empty answer is read as a server without it", async () => {
    answer({ found: [], table: [] });

    expect(await ClickHouseMigrationUtil.serverListsProjections()).toBe(false);
  });
});

describe("ClickHouseMigrationUtil.getProjectionNames on a server without system.projections", () => {
  test("reads the table's definition from system.tables, through the migration connection", async () => {
    answer({
      found: [{ found: "0" }],
      table: [{ create_table_query: DEFINITION_ON_24_8 }],
    });

    await ClickHouseMigrationUtil.getProjectionNames("t");

    expect(executeQuery.mock.calls).toEqual([
      [CHECK_QUERY, MigrationExecuteOptions],
      [
        "SELECT create_table_query FROM system.tables WHERE database = currentDatabase() AND name = 't'",
        MigrationExecuteOptions,
      ],
    ]);
  });

  test("never asks system.projections, which would fail", async () => {
    answer({
      found: [{ found: "0" }],
      table: [{ create_table_query: DEFINITION_ON_24_8 }],
    });

    await ClickHouseMigrationUtil.getProjectionNames("t");

    for (const query of queries()) {
      expect(query).not.toContain("system.projections");
    }
  });

  test("answers the projections the definition declares, sorted, and none a column's comment names", async () => {
    answer({
      found: [{ found: "0" }],
      table: [{ create_table_query: DEFINITION_ON_24_8 }],
    });

    expect(await ClickHouseMigrationUtil.getProjectionNames("t")).toEqual([
      "p-odd name",
      "p_agg",
    ]);
  });

  test("answers without a projection once it is dropped", async () => {
    answer({
      found: [{ found: "0" }],
      table: [{ create_table_query: DEFINITION_AFTER_DROP_ON_24_8 }],
    });

    expect(await ClickHouseMigrationUtil.getProjectionNames("t")).toEqual([
      "p-odd name",
    ]);
  });

  test("answers none for a table that does not exist, and quotes the name it is given", async () => {
    answer({ found: [{ found: "0" }], table: [] });

    expect(
      await ClickHouseMigrationUtil.getProjectionNames("Odd'Table"),
    ).toEqual([]);
    expect(queries()[1]).toContain("name = 'Odd''Table'");
  });
});

describe("ClickHouseMigrationUtil.getProjectionNamesOfDefinition", () => {
  const read: (definition: string) => Array<string> = (
    definition: string,
  ): Array<string> => {
    return ClickHouseMigrationUtil.getProjectionNamesOfDefinition(definition);
  };

  test("reads each projection's name, bare or backquoted", () => {
    expect(read(DEFINITION_ON_24_8)).toEqual(["p-odd name", "p_agg"]);
  });

  test("a table without projections has none, its skip indexes and engine aside", () => {
    expect(
      read(
        "CREATE TABLE db.t (`projectId` String, `x` UInt64, INDEX idx_x x TYPE minmax GRANULARITY 1) ENGINE = MergeTree ORDER BY (projectId, x) SETTINGS index_granularity = 8192",
      ),
    ).toEqual([]);
  });

  test("names nothing written in a quoted string, however its quotes are escaped", () => {
    expect(
      read(
        "CREATE TABLE db.t (`a` String COMMENT 'it''s a PROJECTION x (', `b` String COMMENT 'it\\'s a PROJECTION y (', `c` String DEFAULT 'PROJECTION z (') ENGINE = MergeTree ORDER BY a",
      ),
    ).toEqual([]);
  });

  test("names nothing written in a quoted name", () => {
    expect(
      read(
        'CREATE TABLE db.t (`PROJECTION w (` String, "PROJECTION v (" String) ENGINE = MergeTree ORDER BY tuple()',
      ),
    ).toEqual([]);
  });

  test("names nothing where PROJECTION ends a longer word", () => {
    expect(
      read(
        "CREATE TABLE db.t (`a` String, INDEX NOPROJECTION a TYPE set(10) GRANULARITY 1) ENGINE = MergeTree ORDER BY a",
      ),
    ).toEqual([]);
  });

  test("unescapes a backquoted name", () => {
    expect(
      read(
        "CREATE TABLE db.t (`a` String, PROJECTION `odd\\`one` (SELECT a ORDER BY a), PROJECTION `doubled``one` (SELECT a ORDER BY a), PROJECTION `back\\\\slash` (SELECT a ORDER BY a)) ENGINE = MergeTree ORDER BY a",
      ),
    ).toEqual(["back\\slash", "doubled`one", "odd`one"]);
  });

  test("sorts the names as system.projections orders them", () => {
    expect(
      read(
        "CREATE TABLE db.t (`a` String, PROJECTION proj_trace_by_id (SELECT a ORDER BY a), PROJECTION proj_agg_by_service (SELECT a, count() GROUP BY a), PROJECTION proj_hist_by_minute_v2 (SELECT a, count() GROUP BY a)) ENGINE = MergeTree ORDER BY a",
      ),
    ).toEqual([
      "proj_agg_by_service",
      "proj_hist_by_minute_v2",
      "proj_trace_by_id",
    ]);
  });

  test("reads a projection however much space ClickHouse leaves before its query", () => {
    expect(
      read(
        "CREATE TABLE db.t\n(\n    `a` String,\n    PROJECTION p\n    (\n        SELECT a ORDER BY a\n    )\n)\nENGINE = MergeTree ORDER BY a",
      ),
    ).toEqual(["p"]);
  });
});
