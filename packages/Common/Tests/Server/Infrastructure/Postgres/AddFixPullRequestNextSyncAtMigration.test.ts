import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import { AddFixPullRequestNextSyncAt1809188670000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188670000-AddFixPullRequestNextSyncAt";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * WHEN THE SWEEP NEXT READS A FIX PULL REQUEST (#12368).
 *
 * AIAgentTaskPullRequest.nextSyncAt: AIAgent:SyncPullRequestStates reads
 * the open ones due, and GitHub's pull request webhook says when one merges,
 * closes or gets new commits. Here: the migration's statements against a
 * fake QueryRunner - a nullable column with no default, which rewrites no
 * row and leaves every open pull request due on the next run - its place in
 * Index.ts, and the model declaring the same column, which only OneUptime
 * writes.
 */

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function storedColumn(propertyName: string): ColumnMetadataArgs {
  const declared: Array<ColumnMetadataArgs> =
    getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
      return (
        column.target === AIAgentTaskPullRequest &&
        column.propertyName === propertyName
      );
    });

  expect(declared).toHaveLength(1);

  return declared[0]!;
}

describe("AddFixPullRequestNextSyncAt1809188670000", () => {
  test("adds the column, nullable with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddFixPullRequestNextSyncAt1809188670000().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "AIAgentTaskPullRequest" ADD "nextSyncAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddFixPullRequestNextSyncAt1809188670000().down(runner);
      }),
    ).toEqual([
      `ALTER TABLE "AIAgentTaskPullRequest" DROP COLUMN "nextSyncAt"`,
    ]);
  });

  test("is registered once, after the migrations before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddFixPullRequestNextSyncAt1809188670000;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddLlmProviderFastModelName1809188660000"),
    ).toBeGreaterThan(-1);
    expect(
      names.indexOf("AddFixPullRequestNextSyncAt1809188670000"),
    ).toBeGreaterThan(
      names.indexOf("AddLlmProviderFastModelName1809188660000"),
    );
    expect(new AddFixPullRequestNextSyncAt1809188670000().name).toBe(
      "AddFixPullRequestNextSyncAt1809188670000",
    );
  });
});

describe("the model declares the same column", () => {
  test("a nullable time, as CI Status At is", () => {
    const nextSyncAt: ColumnMetadataArgs = storedColumn("nextSyncAt");
    const ciStatusAt: ColumnMetadataArgs = storedColumn("ciStatusAt");

    expect({
      type: nextSyncAt.options.type,
      nullable: nextSyncAt.options.nullable,
      default: nextSyncAt.options.default,
    }).toEqual({
      type: ciStatusAt.options.type,
      nullable: true,
      default: undefined,
    });
    expect(
      new AIAgentTaskPullRequest().getTableColumnMetadata("nextSyncAt")
        .required,
    ).toBe(false);
  });

  test("only OneUptime writes it; whoever reads CI Status At reads it", () => {
    const pullRequest: AIAgentTaskPullRequest = new AIAgentTaskPullRequest();

    expect(pullRequest.getColumnAccessControlFor("nextSyncAt")).toEqual(
      pullRequest.getColumnAccessControlFor("ciStatusAt"),
    );
    expect(pullRequest.getColumnAccessControlFor("nextSyncAt")?.create).toEqual(
      [],
    );
    expect(pullRequest.getColumnAccessControlFor("nextSyncAt")?.update).toEqual(
      [],
    );
  });
});
