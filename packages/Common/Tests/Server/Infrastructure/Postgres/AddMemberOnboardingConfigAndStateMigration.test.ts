import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import { AddMemberOnboardingConfigAndState1809188200000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188200000-AddMemberOnboardingConfigAndState";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";

describe("AddMemberOnboardingConfigAndState1809188200000 migration", () => {
  test("is registered in SchemaMigrations/Index", () => {
    expect(SchemaMigrations).toContain(
      AddMemberOnboardingConfigAndState1809188200000,
    );
  });

  test("adds and drops nullable jsonb columns on Project and ProjectUserPreference", async () => {
    const queries: Array<string> = [];
    const runner: QueryRunner = {
      query: async (sql: string): Promise<void> => {
        queries.push(sql);
      },
    } as unknown as QueryRunner;

    const migration: AddMemberOnboardingConfigAndState1809188200000 =
      new AddMemberOnboardingConfigAndState1809188200000();

    await migration.up(runner);
    expect(queries).toEqual([
      `ALTER TABLE "Project" ADD "memberOnboardingConfig" jsonb`,
      `ALTER TABLE "ProjectUserPreference" ADD "memberOnboardingState" jsonb`,
    ]);

    queries.length = 0;
    await migration.down(runner);
    expect(queries).toEqual([
      `ALTER TABLE "ProjectUserPreference" DROP COLUMN "memberOnboardingState"`,
      `ALTER TABLE "Project" DROP COLUMN "memberOnboardingConfig"`,
    ]);
  });
});
