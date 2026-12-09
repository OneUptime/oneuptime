import RunbookExecution from "../../../../Models/DatabaseModels/RunbookExecution";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddRunbookExecutionRequeues1809301000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809301000000-AddRunbookExecutionRequeues";
import { AddRunbookExecutionScheduledIndex1809301010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809301010000-AddRunbookExecutionScheduledIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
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
 * A RUNBOOK RUN WHOSE QUEUE JOB WAS LOST IS QUEUED AGAIN (#12934).
 *
 * A run saved Scheduled whose job never reached a worker - Valkey restarted
 * without keeping its data, or the job failed before the run was marked
 * Running - stayed Scheduled for good, and its runbook's schedule skipped
 * every time after it. Runbook:RequeueLostScheduledRuns now reads the runs
 * Scheduled five minutes or more, by an index of the Scheduled ones, and
 * queues each whose job is gone again, counting the times (requeueCount)
 * and keeping when it last did (lastRequeuedAt), which the run's page
 * shows; lost once too often, the run is failed.
 *
 * The columns are added without rewriting a row: the count's default is a
 * constant, and the date is nullable with none. The index is built online,
 * in a migration of its own, outside a transaction (OnlineDdl): every step
 * of every run writes the table. Pure SQL-contract assertions against a
 * fake QueryRunner; OnlineDdl's own steps are recorded as
 * "online: <statement>".
 */

const COUNT_COLUMN: string = `ALTER TABLE "RunbookExecution" ADD "requeueCount" integer NOT NULL DEFAULT '0'`;
const DATE_COLUMN: string = `ALTER TABLE "RunbookExecution" ADD "lastRequeuedAt" TIMESTAMP WITH TIME ZONE`;
const WHERE: string = `"status" = 'Scheduled' AND "deletedAt" IS NULL`;
const INDEX_NAME: string = "IDX_7bf364fbcde9c8407cbf025b41";
const CREATE_INDEX: string = `CREATE INDEX "${INDEX_NAME}" ON "RunbookExecution" ("updatedAt") WHERE ${WHERE}`;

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

describe("AddRunbookExecutionRequeues1809301000000", () => {
  test("adds how many times a run was queued again, and when it last was - and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionRequeues1809301000000().up(runner);
      }),
    ).toEqual([COUNT_COLUMN, DATE_COLUMN]);
  });

  test("rewrites no row: the count's default is a constant, the date has none, and nothing is updated or indexed", async () => {
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return new AddRunbookExecutionRequeues1809301000000().up(runner);
      },
    );

    for (const statement of statements) {
      expect(statement).not.toMatch(/UPDATE |DELETE |DROP |INDEX|\(\)/);
    }

    expect(DATE_COLUMN).not.toMatch(/DEFAULT|NOT NULL/);
    expect(COUNT_COLUMN).toMatch(/DEFAULT '0'$/);
  });

  test("down() takes the two columns away, and only them", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionRequeues1809301000000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "RunbookExecution" DROP COLUMN "lastRequeuedAt"`,
      `ALTER TABLE "RunbookExecution" DROP COLUMN "requeueCount"`,
    ]);
  });
});

describe("AddRunbookExecutionScheduledIndex1809301010000", () => {
  test("the index is named as TypeORM names it, its predicate with it: the drift check finds nothing", () => {
    expect(
      new DefaultNamingStrategy().indexName(
        "RunbookExecution",
        ["updatedAt"],
        WHERE,
      ),
    ).toBe(INDEX_NAME);
  });

  test("builds it online, outside a transaction - and nothing else", async () => {
    const migration: AddRunbookExecutionScheduledIndex1809301010000 =
      new AddRunbookExecutionScheduledIndex1809301010000();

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
    expect(parsed.build).toContain(`("updatedAt") WHERE ${WHERE}`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddRunbookExecutionScheduledIndex1809301010000().down(
          runner,
        );
      }),
    ).toEqual([`online: DROP INDEX "public"."${INDEX_NAME}"`]);
  });
});

describe("the two are registered", () => {
  test("each once, the index right after the columns, each named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    for (const migration of [
      AddRunbookExecutionRequeues1809301000000,
      AddRunbookExecutionScheduledIndex1809301010000,
    ]) {
      expect(
        registered.filter((candidate: unknown): boolean => {
          return candidate === migration;
        }),
      ).toHaveLength(1);
      expect(new migration().name).toBe(migration.name);
    }

    expect(
      registered.indexOf(AddRunbookExecutionScheduledIndex1809301010000),
    ).toBe(registered.indexOf(AddRunbookExecutionRequeues1809301000000) + 1);
  });
});

describe("the model says the same", () => {
  test("RunbookExecution declares (updatedAt) for its Scheduled live rows, once", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === RunbookExecution &&
          Array.isArray(index.columns) &&
          (index.columns as Array<string>).join(",") === "updatedAt"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.unique).toBeFalsy();
    expect(declared[0]!.where).toBe(WHERE);
    // The status the sweep reads, spelled as the column holds it.
    expect(WHERE).toContain(`'${RunbookExecutionStatus.Scheduled}'`);
  });

  test("how many times, and when, a run was queued again are written by OneUptime alone", () => {
    const execution: RunbookExecution = new RunbookExecution();

    const count: ReturnType<typeof execution.getTableColumnMetadata> =
      execution.getTableColumnMetadata("requeueCount");

    expect(count.type).toBe(TableColumnType.Number);
    expect(count.required).toBe(true);
    expect(count.defaultValue).toBe(0);

    const lastRequeuedAt: ReturnType<typeof execution.getTableColumnMetadata> =
      execution.getTableColumnMetadata("lastRequeuedAt");

    expect(lastRequeuedAt.type).toBe(TableColumnType.Date);
    expect(lastRequeuedAt.required).toBeFalsy();

    for (const column of [count, lastRequeuedAt]) {
      expect(column.serverOwned).toBe(ServerOwned.Always);
      expect(column.volatile).toBe(true);
    }

    for (const name of ["requeueCount", "lastRequeuedAt"]) {
      expect(
        execution.getColumnAccessControlForAllColumns()[name],
      ).toMatchObject({ create: [], update: [] });
    }
  });
});
