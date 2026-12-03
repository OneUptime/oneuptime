import { ClickHouseError } from "@clickhouse/client";
import type { ClickhouseExecuteOptions } from "../../../../Server/Services/AnalyticsDatabaseService";
import RowDeletion, {
  LIGHTWEIGHT_DELETE_SETTINGS,
  RowDeletionExecutor,
  RowDeletionKind,
  RowDeletionStatements,
} from "../../../../Server/Utils/AnalyticsDatabase/RowDeletion";
import {
  SQL,
  Statement,
} from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import logger from "../../../../Server/Utils/Logger";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../Server/Utils/Logger");

/*
 * A DELETE OF ANALYTICS ROWS MARKS THEM (#12235).
 *
 * RowDeletion sends a lightweight DELETE on the local table, ON CLUSTER,
 * and the ALTER ... DELETE mutation where ClickHouse will not take it. Its
 * statements, and which it sends when, are pinned here with a stand-in for
 * the service that runs them. That ClickHouse 24.8 and 26.7 run them as
 * this expects, on a cluster of two replicas, is
 * RowDeletionKeeperClickhouse.test.ts's.
 */

const DATABASE: string = "oneuptime";
const TABLE: string = "LogItemV3";

// What ClickHouse 26.7 answers a lightweight DELETE on a table with projections.
function refusedBy267(): ClickHouseError {
  return new ClickHouseError({
    message:
      "DELETE query is not allowed for table oneuptime.LogItemV3Local because as it has projections and setting lightweight_mutation_projection_mode is set to THROW. User should change lightweight_mutation_projection_mode OR drop all the projections manually before running the query. ",
    code: "344",
    type: "SUPPORT_IS_DISABLED",
  });
}

// What ClickHouse 24.8 answers it, as a message from elsewhere carries it.
function refusedBy248(): Error {
  return new Error(
    "Code: 48. DB::Exception: DELETE query is not supported for table oneuptime.LogItemV3Local as it has projections. User should drop all the projections manually before running the query. (NOT_IMPLEMENTED) (version 24.8.14.39 (official build))",
  );
}

function where(): Statement {
  return SQL`TRUE AND projectId = ${{
    type: TableColumnType.ObjectID,
    value: "6600000000000000000000a1",
  }}`;
}

function statements(): RowDeletionStatements {
  return RowDeletion.toStatements({
    databaseName: DATABASE,
    tableName: TABLE,
    where: where(),
  });
}

interface Sent {
  statement: Statement;
  options: ClickhouseExecuteOptions | undefined;
}

// Stands in for an analytics service: records what it is sent, and fails as told.
function executor(answers: Array<Error | null>): {
  executor: RowDeletionExecutor;
  sent: Array<Sent>;
} {
  const sent: Array<Sent> = [];

  return {
    sent: sent,
    executor: {
      execute: async (
        statement: Statement,
        options?: ClickhouseExecuteOptions | undefined,
      ): Promise<unknown> => {
        sent.push({ statement: statement, options: options });

        const answer: Error | null | undefined = answers.shift();

        if (answer) {
          throw answer;
        }

        return {};
      },
    },
  };
}

function kindsSent(sent: Array<Sent>): Array<string> {
  return sent.map((entry: Sent): string => {
    return entry.statement.query.startsWith("DELETE FROM")
      ? "lightweight"
      : "mutation";
  });
}

const savedClusterName: string | undefined =
  process.env["CLICKHOUSE_CLUSTER_NAME"];

beforeEach(() => {
  RowDeletion.refusedUntil.clear();
  delete process.env["CLICKHOUSE_CLUSTER_NAME"];
});

afterEach(() => {
  RowDeletion.refusedUntil.clear();
  jest.restoreAllMocks();
  jest.clearAllMocks();

  if (savedClusterName === undefined) {
    delete process.env["CLICKHOUSE_CLUSTER_NAME"];
  } else {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = savedClusterName;
  }
});

describe("RowDeletion.toStatements", () => {
  test("the lightweight DELETE names the local table, ON CLUSTER", () => {
    const deletion: RowDeletionStatements = statements();

    expect(deletion.lightweight.query).toBe(
      "DELETE FROM {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' WHERE TRUE AND projectId = {p2:String}",
    );
    expect(deletion.lightweight.query_params).toStrictEqual({
      p0: DATABASE,
      p1: "LogItemV3Local",
      p2: "6600000000000000000000a1",
    });
  });

  test("the mutation deletes the same rows from the same table", () => {
    const deletion: RowDeletionStatements = statements();

    expect(deletion.mutation.query).toBe(
      "ALTER TABLE {p0:Identifier}.{p1:Identifier} ON CLUSTER 'oneuptime' DELETE WHERE TRUE AND projectId = {p2:String}",
    );
    expect(deletion.mutation.query_params).toStrictEqual(
      deletion.lightweight.query_params,
    );
  });

  test("names the table by database and local name, and never the Distributed one", () => {
    const deletion: RowDeletionStatements = statements();

    expect(deletion.table).toBe("oneuptime.LogItemV3Local");
    expect(Object.values(deletion.lightweight.query_params)).not.toContain(
      TABLE,
    );
  });

  test("the cluster is the one CLICKHOUSE_CLUSTER_NAME names", () => {
    process.env["CLICKHOUSE_CLUSTER_NAME"] = "analytics";

    const deletion: RowDeletionStatements = statements();

    expect(deletion.lightweight.query).toContain("ON CLUSTER 'analytics'");
    expect(deletion.mutation.query).toContain("ON CLUSTER 'analytics'");
  });

  test("leaves the WHERE it is given as it was", () => {
    const condition: Statement = where();
    const before: string = condition.query;

    RowDeletion.toStatements({
      databaseName: DATABASE,
      tableName: TABLE,
      where: condition,
    });

    expect(condition.query).toBe(before);
  });
});

describe("RowDeletion.run", () => {
  test("a DELETE ClickHouse takes is all it sends: the rows are marked", async () => {
    const run: ReturnType<typeof executor> = executor([null]);

    const kind: RowDeletionKind = await RowDeletion.run({
      executor: run.executor,
      statements: statements(),
    });

    expect(kind).toBe("lightweight");
    expect(kindsSent(run.sent)).toEqual(["lightweight"]);
  });

  test("the DELETE is not waited for, as the mutation was not", async () => {
    const run: ReturnType<typeof executor> = executor([null]);

    await RowDeletion.run({ executor: run.executor, statements: statements() });

    expect(run.sent[0]!.options?.clickhouseSettings).toStrictEqual(
      LIGHTWEIGHT_DELETE_SETTINGS,
    );
    expect(LIGHTWEIGHT_DELETE_SETTINGS).toStrictEqual({
      lightweight_deletes_sync: "0",
    });
  });

  test("the caller's options go with both statements; only the DELETE adds its setting", async () => {
    const options: ClickhouseExecuteOptions = {
      useMigrationConnection: true,
      queryId: "delete-1",
      clickhouseSettings: { max_query_size: "1048576" },
    };
    const run: ReturnType<typeof executor> = executor([refusedBy267(), null]);

    await RowDeletion.run({
      executor: run.executor,
      statements: statements(),
      options: options,
    });

    expect(run.sent[0]!.options).toStrictEqual({
      useMigrationConnection: true,
      queryId: "delete-1",
      clickhouseSettings: {
        max_query_size: "1048576",
        lightweight_deletes_sync: "0",
      },
    });
    expect(run.sent[1]!.options).toBe(options);
    // Not changed for the DELETE.
    expect(options.clickhouseSettings).toStrictEqual({
      max_query_size: "1048576",
    });
  });

  test("a table 26.7 refuses it on (projections, no mode) has its rows deleted by the mutation", async () => {
    const run: ReturnType<typeof executor> = executor([refusedBy267(), null]);

    const kind: RowDeletionKind = await RowDeletion.run({
      executor: run.executor,
      statements: statements(),
    });

    expect(kind).toBe("mutation");
    expect(kindsSent(run.sent)).toEqual(["lightweight", "mutation"]);
    expect(logger.debug).toHaveBeenCalledTimes(1);
    expect(logger.warn).not.toHaveBeenCalled();
  });

  test("so has a table 24.8 refuses it on", async () => {
    const run: ReturnType<typeof executor> = executor([refusedBy248(), null]);

    expect(
      await RowDeletion.run({
        executor: run.executor,
        statements: statements(),
      }),
    ).toBe("mutation");
    expect(kindsSent(run.sent)).toEqual(["lightweight", "mutation"]);
  });

  test("a table that refused it is sent the mutation alone, until the refusal is an hour old", async () => {
    let now: number = Date.UTC(2026, 11, 3, 12, 0, 0);
    jest.spyOn(Date, "now").mockImplementation(() => {
      return now;
    });

    const first: ReturnType<typeof executor> = executor([refusedBy267(), null]);
    await RowDeletion.run({
      executor: first.executor,
      statements: statements(),
    });

    now += 59 * 60 * 1000;
    const second: ReturnType<typeof executor> = executor([null]);
    expect(
      await RowDeletion.run({
        executor: second.executor,
        statements: statements(),
      }),
    ).toBe("mutation");
    expect(kindsSent(second.sent)).toEqual(["mutation"]);

    now += 2 * 60 * 1000;
    const third: ReturnType<typeof executor> = executor([null]);
    expect(
      await RowDeletion.run({
        executor: third.executor,
        statements: statements(),
      }),
    ).toBe("lightweight");
    expect(kindsSent(third.sent)).toEqual(["lightweight"]);
    expect(RowDeletion.refusedUntil.size).toBe(0);
  });

  test("a refusal is remembered for its own table only", async () => {
    const refused: ReturnType<typeof executor> = executor([
      refusedBy267(),
      null,
    ]);
    await RowDeletion.run({
      executor: refused.executor,
      statements: statements(),
    });

    const other: ReturnType<typeof executor> = executor([null]);
    expect(
      await RowDeletion.run({
        executor: other.executor,
        statements: RowDeletion.toStatements({
          databaseName: DATABASE,
          tableName: "MetricItemV3",
          where: where(),
        }),
      }),
    ).toBe("lightweight");
  });

  test("any other failure of the DELETE is logged, the mutation is sent, and the next delete tries the DELETE again", async () => {
    const timedOut: Error = new Error("Timeout error.");
    const run: ReturnType<typeof executor> = executor([timedOut, null]);

    expect(
      await RowDeletion.run({
        executor: run.executor,
        statements: statements(),
      }),
    ).toBe("mutation");
    expect(kindsSent(run.sent)).toEqual(["lightweight", "mutation"]);
    expect(logger.warn).toHaveBeenCalledTimes(1);
    expect(RowDeletion.refusedUntil.size).toBe(0);

    const next: ReturnType<typeof executor> = executor([null]);
    expect(
      await RowDeletion.run({
        executor: next.executor,
        statements: statements(),
      }),
    ).toBe("lightweight");
  });

  test("a mutation that fails fails the delete, as it always did", async () => {
    const run: ReturnType<typeof executor> = executor([
      refusedBy267(),
      new Error("Too many mutations"),
    ]);

    await expect(
      RowDeletion.run({ executor: run.executor, statements: statements() }),
    ).rejects.toThrow("Too many mutations");
  });
});

describe("RowDeletion.isRefusal", () => {
  test("names ClickHouse's refusals of a DELETE", () => {
    expect(RowDeletion.isRefusal(refusedBy267())).toBe(true);
    expect(RowDeletion.isRefusal(refusedBy248())).toBe(true);
    expect(
      RowDeletion.isRefusal(
        new ClickHouseError({
          message:
            "Lightweight delete mutate is disabled. Set `enable_lightweight_delete` setting to enable it. ",
          code: "344",
          type: "SUPPORT_IS_DISABLED",
        }),
      ),
    ).toBe(true);
    expect(
      RowDeletion.isRefusal(
        new ClickHouseError({
          message:
            "Setting lightweight_deletes_sync is neither a builtin setting nor started with the prefix 'SQL_'. ",
          code: "115",
          type: "UNKNOWN_SETTING",
        }),
      ),
    ).toBe(true);
  });

  test("and nothing else", () => {
    expect(
      RowDeletion.isRefusal(
        new ClickHouseError({
          message: "Too many unfinished mutations (1001) in table. ",
          code: "692",
          type: "TOO_MANY_MUTATIONS",
        }),
      ),
    ).toBe(false);
    expect(RowDeletion.isRefusal(new Error("Timeout error."))).toBe(false);
    expect(RowDeletion.isRefusal("socket hang up")).toBe(false);
    expect(RowDeletion.isRefusal(null)).toBe(false);
    expect(RowDeletion.isRefusal(undefined)).toBe(false);
  });
});
