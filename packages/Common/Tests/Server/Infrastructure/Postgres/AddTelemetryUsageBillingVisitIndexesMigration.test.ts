import TelemetryUsageBilling from "../../../../Models/DatabaseModels/TelemetryUsageBilling";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddTelemetryUsageBillingVisitIndexes1809188630000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188630000-AddTelemetryUsageBillingVisitIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE USAGE TABLE'S INDEXES FOR WHO THE DAILY REPORT VISITS (#12340).
 *
 * The daily usage report visits only the projects with something to report
 * (ee MeteredReportVisits). For each page of 500 projects it asks Postgres
 * which have usage staged in the staging window - ("projectId",
 * "createdAt") - and which hold usage never reported that costs something
 * - ("projectId") WHERE that is so. On 7.8 million usage rows, a page took
 * 1.27 s without them and 26 ms with them.
 *
 * Named as TypeORM names them from the model's declarations, so the schema
 * drift check finds nothing to change, and built online, outside a
 * transaction (OnlineDdl): TelemetryUsageBilling already holds data. Pure
 * SQL-contract assertions against a fake QueryRunner; OnlineDdl's own steps
 * are recorded as "online: <statement>". That Postgres builds them and the
 * report's statement reads through them is shown on Postgres
 * (ee MeteredReportVisitsPostgres).
 */

const UNREPORTED_NAME: string = "IDX_9fe2c644ac819c5fd7bc355e84";
const UNREPORTED_WHERE: string = `"isReportedToBillingProvider" = false AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL`;
const UNREPORTED: string = `CREATE INDEX "${UNREPORTED_NAME}" ON "TelemetryUsageBilling" ("projectId") WHERE ${UNREPORTED_WHERE}`;

const STAGED_NAME: string = "IDX_bb7e98a1b65948cdb60fd75232";
const STAGED: string = `CREATE INDEX "${STAGED_NAME}" ON "TelemetryUsageBilling" ("projectId", "createdAt") `;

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

describe("AddTelemetryUsageBillingVisitIndexes1809188630000", () => {
  test("the indexes are named as TypeORM names them: the drift check finds nothing", () => {
    const naming: DefaultNamingStrategy = new DefaultNamingStrategy();

    expect(
      naming.indexName(
        "TelemetryUsageBilling",
        ["projectId"],
        UNREPORTED_WHERE,
      ),
    ).toBe(UNREPORTED_NAME);
    expect(
      naming.indexName("TelemetryUsageBilling", ["projectId", "createdAt"]),
    ).toBe(STAGED_NAME);
  });

  test("builds both online, outside a transaction - and nothing else", async () => {
    const migration: AddTelemetryUsageBillingVisitIndexes1809188630000 =
      new AddTelemetryUsageBillingVisitIndexes1809188630000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${UNREPORTED}`, `online: ${STAGED}`]);
  });

  test("OnlineDdl reads each as a build it can run concurrently, the partial one keeping its predicate", () => {
    const unreported: OnlineIndex = OnlineDdl.parseCreateIndex(UNREPORTED);

    expect(unreported.name).toBe(UNREPORTED_NAME);
    expect(unreported.quotedTable).toBe(`"TelemetryUsageBilling"`);
    expect(unreported.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(unreported.build).toContain(
      `("projectId") WHERE ${UNREPORTED_WHERE}`,
    );

    const staged: OnlineIndex = OnlineDdl.parseCreateIndex(STAGED);

    expect(staged.name).toBe(STAGED_NAME);
    expect(staged.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(staged.build).toContain(`("projectId", "createdAt")`);
  });

  test("down() takes both away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddTelemetryUsageBillingVisitIndexes1809188630000().down(
          runner,
        );
      }),
    ).toEqual([
      `online: DROP INDEX "public"."${STAGED_NAME}"`,
      `online: DROP INDEX "public"."${UNREPORTED_NAME}"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddTelemetryUsageBillingVisitIndexes1809188630000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddTelemetryUsageBillingVisitIndexes1809188630000"),
    ).toBeGreaterThan(
      names.indexOf(
        "AddProjectPaymentProviderActiveMonitorsCount1809188620000",
      ),
    );
    expect(
      names.indexOf(
        "AddProjectPaymentProviderActiveMonitorsCount1809188620000",
      ),
    ).toBeGreaterThan(-1);
    expect(new AddTelemetryUsageBillingVisitIndexes1809188630000().name).toBe(
      "AddTelemetryUsageBillingVisitIndexes1809188630000",
    );
  });
});

describe("the model declares the same indexes", () => {
  const declared: () => Array<IndexMetadataArgs> =
    (): Array<IndexMetadataArgs> => {
      return getMetadataArgsStorage().indices.filter(
        (index: IndexMetadataArgs) => {
          return index.target === TelemetryUsageBilling;
        },
      );
    };

  test("one of usage never reported that costs something, by project", () => {
    expect(
      declared().filter((index: IndexMetadataArgs): boolean => {
        return (
          JSON.stringify(index.columns) === JSON.stringify(["projectId"]) &&
          index.where === UNREPORTED_WHERE
        );
      }),
    ).toHaveLength(1);
  });

  test("one of a project's usage by the day it is for", () => {
    expect(
      declared().filter((index: IndexMetadataArgs): boolean => {
        return (
          JSON.stringify(index.columns) ===
            JSON.stringify(["projectId", "createdAt"]) && !index.where
        );
      }),
    ).toHaveLength(1);
  });
});
