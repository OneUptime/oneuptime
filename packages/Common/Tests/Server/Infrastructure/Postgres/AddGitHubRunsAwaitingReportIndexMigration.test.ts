import AIRun from "../../../../Models/DatabaseModels/AIRun";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddGitHubRunsAwaitingReportIndex1809188680000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188680000-AddGitHubRunsAwaitingReportIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  gitHubRunAwaitingReportSql,
  gitHubTaskTypeSql,
} from "../../../../Server/Utils/CodeRepository/GitHub/GitHubRunReply";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE INDEX OF THE GITHUB RUNS STILL OWED AN ANSWER (#12369).
 *
 * AIAgent:ReportGitHubRunOutcomes reads, every minute, the GitHub runs not
 * yet answered, the longest waiting first
 * (GitHubRunReply.findRunsAwaitingReport), through a partial index of
 * exactly those runs. Postgres reads a partial index only for a query whose
 * conditions include the index's own, so the conditions the sweep sends
 * (gitHubTaskTypeSql, gitHubRunAwaitingReportSql), the predicate AIRun's
 * @Index declares and the one the migration builds are held to be the same,
 * word for word. A GitHub task type added later changes the conditions the
 * sweep sends: this fails until a new migration builds the index again. The
 * name is the one TypeORM gives the declaration, so the drift check finds
 * nothing to change.
 *
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's own
 * steps are recorded as "online: <statement>". GitHubRunsAwaitingReportPostgres
 * reads the plan Postgres makes for the sweep's query.
 */

const naming: DefaultNamingStrategy = new DefaultNamingStrategy();

const TABLE: string = "AIRun";
const COLUMNS: Array<string> = ["completedAt"];
const WHERE: string = `${gitHubTaskTypeSql('"codeFixTaskType"')} AND ${gitHubRunAwaitingReportSql('"taskContext"')} AND "deletedAt" IS NULL`;
const NAME: string = "IDX_9fbe9136e250ffab4db732267b";
const CREATE: string = `CREATE INDEX "${NAME}" ON "AIRun" ("completedAt") WHERE ${WHERE}`;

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

describe("AddGitHubRunsAwaitingReportIndex1809188680000", () => {
  test("the predicate is the sweep's conditions: the three GitHub task types, a GitHub context, no answer yet", () => {
    expect(WHERE).toBe(
      `"codeFixTaskType" IN ('GitHubIssueFix', 'GitHubPullRequestRevision', 'GitHubPullRequestReview') AND ("taskContext" -> 'github') IS NOT NULL AND ("taskContext" #>> '{github,reportedToGitHubAt}') IS NULL AND "deletedAt" IS NULL`,
    );
  });

  test("the index is named as TypeORM names it, predicate included: the drift check finds nothing", () => {
    expect(naming.indexName(TABLE, COLUMNS, WHERE)).toBe(NAME);
  });

  test("builds the one index online, outside a transaction - and nothing else", async () => {
    const migration: AddGitHubRunsAwaitingReportIndex1809188680000 =
      new AddGitHubRunsAwaitingReportIndex1809188680000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([`online: ${CREATE}`]);
  });

  test("OnlineDdl reads the build as one it can run concurrently, predicate and all", () => {
    const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(CREATE);

    expect(parsed.name).toBe(NAME);
    expect(parsed.quotedTable).toBe(`"${TABLE}"`);
    expect(parsed.build).toContain("CREATE INDEX CONCURRENTLY");
    expect(parsed.build).toContain(`WHERE ${WHERE}`);
  });

  test("down() takes it away, online", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddGitHubRunsAwaitingReportIndex1809188680000().down(runner);
      }),
    ).toEqual([`online: DROP INDEX "public"."${NAME}"`]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddGitHubRunsAwaitingReportIndex1809188680000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddGitHubRunsAwaitingReportIndex1809188680000"),
    ).toBeGreaterThan(
      names.indexOf("AddCoveredAlertsToInvestigations1809188560000"),
    );
    expect(
      names.indexOf("AddCoveredAlertsToInvestigations1809188560000"),
    ).toBeGreaterThan(-1);
    expect(new AddGitHubRunsAwaitingReportIndex1809188680000().name).toBe(
      "AddGitHubRunsAwaitingReportIndex1809188680000",
    );
  });
});

describe("the model declares the same index", () => {
  test("AIRun holds the GitHub runs still owed an answer by when they finished, under the same predicate", () => {
    const declared: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter((index: IndexMetadataArgs) => {
        return (
          index.target === AIRun &&
          typeof index.where === "string" &&
          index.where.includes("reportedToGitHubAt")
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.columns).toEqual(COLUMNS);
    expect(declared[0]!.where).toBe(WHERE);
    expect(declared[0]!.unique).toBeFalsy();
  });
});
