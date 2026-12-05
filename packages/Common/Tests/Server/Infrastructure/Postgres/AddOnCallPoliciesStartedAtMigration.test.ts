import { MakeSparseLogKeyIndexesPartial1809188580000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188580000-MakeSparseLogKeyIndexesPartial";
import { AddOnCallPoliciesStartedAt1809188590000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188590000-AddOnCallPoliciesStartedAt";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import Alert from "../../../../Models/DatabaseModels/Alert";
import Incident from "../../../../Models/DatabaseModels/Incident";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { MigrationInterface, QueryRunner } from "typeorm";
import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";

/*
 * The migration behind the mark that a new incident's or alert's on-call
 * policies started (onCallPoliciesStartedAt, #12323): claimed before
 * anything is paged, so a later run of the record's create steps pages only
 * what has not run. The column is nullable with no default, so it is added
 * without rewriting either table, and every existing record reads as before
 * - never started by a run that could come again. Statements are recorded
 * against a fake QueryRunner.
 */

const MIGRATION: string = "AddOnCallPoliciesStartedAt1809188590000";
const TRAILING_TIMESTAMP: RegExp = /(\d{13})$/;

type MigrationClass = new () => MigrationInterface;

async function record(
  migration: MigrationInterface,
  direction: "up" | "down",
): Promise<Array<string>> {
  const steps: Array<string> = [];

  const runner: QueryRunner = {
    isTransactionActive: false,
    query: async (sql: string): Promise<void> => {
      steps.push(sql);
    },
  } as unknown as QueryRunner;

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return steps;
}

function timestampOf(migration: MigrationClass): number {
  const match: RegExpMatchArray | null =
    migration.name.match(TRAILING_TIMESTAMP);

  return match ? parseInt(match[1]!, 10) : 0;
}

describe("the on-call policies' start mark migration", () => {
  test("names itself after its timestamp", () => {
    expect(new AddOnCallPoliciesStartedAt1809188590000().name).toBe(MIGRATION);
  });

  test("is registered once, after every earlier migration", () => {
    const registered: Array<MigrationClass> =
      SchemaMigrations as Array<MigrationClass>;
    const at: number = registered.indexOf(
      AddOnCallPoliciesStartedAt1809188590000,
    );

    expect(
      registered.filter((candidate: MigrationClass): boolean => {
        return candidate === AddOnCallPoliciesStartedAt1809188590000;
      }),
    ).toHaveLength(1);
    expect(at).toBeGreaterThan(
      registered.indexOf(MakeSparseLogKeyIndexesPartial1809188580000),
    );

    for (let before: number = 0; before < at; before++) {
      expect(timestampOf(registered[before]!)).toBeLessThan(
        timestampOf(AddOnCallPoliciesStartedAt1809188590000),
      );
    }
  });

  test("is backed by exactly one file", () => {
    const files: Array<string> = fs.readdirSync(
      path.join(
        __dirname,
        "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
      ),
    );

    expect(
      files.filter((file: string): boolean => {
        return file.startsWith(
          `${timestampOf(AddOnCallPoliciesStartedAt1809188590000)}-`,
        );
      }),
    ).toHaveLength(1);
  });

  test("adds the two columns, nullable, with no default, no index and nothing backfilled", async () => {
    const steps: Array<string> = await record(
      new AddOnCallPoliciesStartedAt1809188590000(),
      "up",
    );

    expect(steps).toEqual([
      `ALTER TABLE "Incident" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
      `ALTER TABLE "Alert" ADD "onCallPoliciesStartedAt" TIMESTAMP WITH TIME ZONE`,
    ]);

    for (const step of steps) {
      expect(step).not.toMatch(/NOT NULL|DEFAULT|UPDATE |INDEX/);
    }
  });

  test("down drops the columns in the reverse order", async () => {
    expect(
      await record(new AddOnCallPoliciesStartedAt1809188590000(), "down"),
    ).toEqual([
      `ALTER TABLE "Alert" DROP COLUMN "onCallPoliciesStartedAt"`,
      `ALTER TABLE "Incident" DROP COLUMN "onCallPoliciesStartedAt"`,
    ]);
  });

  test.each([
    ["Incident", Incident],
    ["Alert", Alert],
  ])(
    "%s declares onCallPoliciesStartedAt as the migration builds it, and nobody may read or write it through the API",
    (_name: string, model: { new (): BaseModel }) => {
      const record: BaseModel = new model();

      expect(
        record.getTableColumnMetadata("onCallPoliciesStartedAt")?.type,
      ).toBe(TableColumnType.Date);
      expect(
        record.getColumnAccessControlFor("onCallPoliciesStartedAt"),
      ).toEqual({ create: [], read: [], update: [] });
    },
  );
});
