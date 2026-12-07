import { describe, expect, jest, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import { AddExternalMcpServerToolCallTimeout1809189530000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189530000-AddExternalMcpServerToolCallTimeout";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";

describe("AddExternalMcpServerToolCallTimeout1809189530000", () => {
  test("is registered in SchemaMigrations/Index.ts", () => {
    expect(SchemaMigrations).toContain(
      AddExternalMcpServerToolCallTimeout1809189530000,
    );
  });

  test("up adds nullable integer toolCallTimeoutInSeconds and down drops it", async () => {
    const migration: AddExternalMcpServerToolCallTimeout1809189530000 =
      new AddExternalMcpServerToolCallTimeout1809189530000();
    const queries: Array<string> = [];
    const queryRunner: QueryRunner = {
      query: jest.fn(async (sql: string) => {
        queries.push(sql);
      }),
    } as unknown as QueryRunner;

    await migration.up(queryRunner);
    expect(queries).toEqual([
      `ALTER TABLE "ExternalMcpServer" ADD "toolCallTimeoutInSeconds" integer`,
    ]);

    queries.length = 0;
    await migration.down(queryRunner);
    expect(queries).toEqual([
      `ALTER TABLE "ExternalMcpServer" DROP COLUMN "toolCallTimeoutInSeconds"`,
    ]);
  });
});
