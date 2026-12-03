import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddRunbookExecutionStuckAfter1809188701570 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188701570-AddRunbookExecutionStuckAfter";
import { AddRunbookExecutionStuckAfterIndex1809188701571 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188701571-AddRunbookExecutionStuckAfterIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddDataStoreWatchedTables1809188692552 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188692552-AddDataStoreWatchedTables";
import ServerOwned from "../../../../Types/Database/ServerOwned";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import RunbookExecutionStatus from "../../../../Types/Runbook/RunbookExecutionStatus";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * WHEN A RUNNING RUNBOOK EXECUTION IS STUCK (#12157).
 *
 * Runbook:TimeoutStuckExecutions read the newest hundred Running
 * executions every minute - their step outputs with them - and worked out
 * in JavaScript which had outlived their running step's window. Past a
 * hundred, the oldest - the ones most likely stuck - were never read. An
 * execution now keeps when it is stuck (stuckAfter), written by every write
 * that leaves it Running, and the sweep reads the ones whose time has come
 * by an index of the Running ones (which #12214 asked for, for this sweep).
 *
 * The column is added nullable with no default: no row is rewritten, and an
 * execution Running when the upgrade lands has none until the sweep gives it
 * its deadline. The index is built online, in a migration of its own,
 * outside a transaction (OnlineDdl): every step of every run writes the
 * table. Pure SQL-contract assertions against a fake QueryRunner;
 * OnlineDdl's own steps are recorded as "online: <statement>".
 */

const COLUMN: string = `ALTER TABLE "RunbookExecution" ADD "stuckAfter" TIMESTAMP WITH TIME ZONE`;
const WHERE: string = `"status" = 'Running' AND "deletedAt" IS NULL`;
const INDEX_NAME: string = "IDX_e138e1ef73f1b335a2ef1b9aa9";
const CREATE_INDEX: string = `CREATE INDEX "${INDEX_NAME}" ON "RunbookExecution" ("stuckAfter") WHERE ${WHERE}`;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddRunbookExecutionStuckAfter1809188701570", () => {
  test("adds when a Running execution is stuck - and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionStuckAfter1809188701570().up(runner);
      }),
    ).toEqual([COLUMN]);
  });

  test("rewrites no row and holds the table no longer than adding a column does: no default, no update, no index", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddRunbookExecutionStuckAfter1809188701570().up(runner);
      },
    );

    for (const statement of statements) {
      expect(statement).not.toMatch(
        /UPDATE |DELETE |DROP |INDEX|DEFAULT|NOT NULL/,
      );
    }
  });

  test("down() takes the column away, and only it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionStuckAfter1809188701570().down(runner);
      }),
    ).toEqual([`ALTER TABLE "RunbookExecution" DROP COLUMN "stuckAfter"`]);
  });
});

describe("AddRunbookExecutionStuckAfterIndex1809188701571", () => {
  test("the index is named as TypeORM names it, its predicate with it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName(
        "RunbookExecution",
        ["stuckAfter"],
        WHERE,
      ),
    ).toBe(INDEX_NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddRunbookExecutionStuckAfterIndex1809188701571 =
      new AddRunbookExecutionStuckAfterIndex1809188701571();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE_INDEX}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE_INDEX);

    expect(parsed.name).toBe(INDEX_NAME);
    expect(parsed.quotedTable).toBe(`"RunbookExecution"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`("stuckAfter") WHERE ${WHERE}`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionStuckAfterIndex1809188701571().down(
          runner,
        );
      }),
    ).toEqual([`online: DROP INDEX "public"."${INDEX_NAME}"`]);
  });
});

describe("the two are registered", () => {
  test("each once, the column after the last migration before it and the index after the column, each named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const positionOf: (migration: unknown) => number = (
      migration: unknown,
    ): number => {
      return registered.indexOf(migration);
    };

    for (const migration of [
      AddRunbookExecutionStuckAfter1809188701570,
      AddRunbookExecutionStuckAfterIndex1809188701571,
    ]) {
      expect(
        registered.filter((candidate: unknown): boolean => {
          return candidate === migration;
        }),
      ).toHaveLength(1);
      expect(new migration().name).toBe(migration.name);
    }

    expect(
      positionOf(AddRunbookExecutionStuckAfter1809188701570),
    ).toBeGreaterThan(
      positionOf(AddDataStoreWatchedTables1809188692552),
    );
    expect(
      positionOf(AddRunbookExecutionStuckAfterIndex1809188701571),
    ).toBeGreaterThan(positionOf(AddRunbookExecutionStuckAfter1809188701570));
  });
});

describe("the model says the same", () => {
  test("RunbookExecution declares (stuckAfter) for its Running live rows, once", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === RunbookExecution &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "stuckAfter"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.unique).toBeFalsy();
    expect(declared[0]!.where).toBe(WHERE);
    // The status the sweep reads, spelled as the column holds it.
    expect(WHERE).toContain(`'${RunbookExecutionStatus.Running}'`);
  });

  test("when it is stuck is a date written by OneUptime alone, empty until then, and moves as the run goes on", () => {
    const execution: RunbookExecution = new RunbookExecution();
    const column: ReturnType<typeof execution.getTableColumnMetadata> =
      execution.getTableColumnMetadata("stuckAfter");

    expect(column.type).toBe(TableColumnType.Date);
    expect(column.required).toBeFalsy();
    expect(column.serverOwned).toBe(ServerOwned.Always);
    expect(column.volatile).toBe(true);
    expect(
      execution.getColumnAccessControlForAllColumns()["stuckAfter"],
    ).toMatchObject({ create: [], update: [] });
  });
});
