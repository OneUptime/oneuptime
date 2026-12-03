import NetworkDeviceRole from "../../../../Models/DatabaseModels/NetworkDeviceRole";
import { AddNetworkDeviceRoleTopologyIcon1809188752555 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188752555-AddNetworkDeviceRoleTopologyIcon";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import ColumnLength from "../../../../Types/Database/ColumnLength";
import ColumnType from "../../../../Types/Database/ColumnType";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ICON A DEVICE ROLE IS DRAWN WITH (#12555).
 *
 * NetworkDeviceRole.topologyIcon: the key of the icon drawn inside a role's
 * shape on the network map. Here: the migration's statements against a fake
 * QueryRunner - a nullable short text column with no default, which rewrites
 * nothing and leaves every role drawn as it was until the data migration
 * gives it an icon - its place in Index.ts, and the model declaring the same
 * column, so no generated migration changes it.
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

describe("AddNetworkDeviceRoleTopologyIcon1809188752555", () => {
  test("adds the column, nullable short text with no default, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddNetworkDeviceRoleTopologyIcon1809188752555().up(runner);
      }),
    ).toEqual([
      `ALTER TABLE "NetworkDeviceRole" ADD "topologyIcon" character varying(100)`,
    ]);
  });

  test("down() takes it away", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddNetworkDeviceRoleTopologyIcon1809188752555().down(runner);
      }),
    ).toEqual([`ALTER TABLE "NetworkDeviceRole" DROP COLUMN "topologyIcon"`]);
  });

  test("is registered once, after the migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const names: Array<string> = registered.map((migration: unknown) => {
      return (migration as { name: string }).name;
    });

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddNetworkDeviceRoleTopologyIcon1809188752555;
      }),
    ).toHaveLength(1);
    expect(
      names.indexOf("AddCloudResourceLowerIdentifierAndNameIndexes1809188740000"),
    ).toBeGreaterThan(-1);
    expect(
      names.indexOf("AddNetworkDeviceRoleTopologyIcon1809188752555"),
    ).toBeGreaterThan(
      names.indexOf("AddCloudResourceLowerIdentifierAndNameIndexes1809188740000"),
    );
    expect(new AddNetworkDeviceRoleTopologyIcon1809188752555().name).toBe(
      "AddNetworkDeviceRoleTopologyIcon1809188752555",
    );
  });
});

describe("the model declares the same column", () => {
  test("NetworkDeviceRole.topologyIcon is nullable short text with no default", () => {
    const declared: Array<ColumnMetadataArgs> =
      getMetadataArgsStorage().columns.filter((column: ColumnMetadataArgs) => {
        return (
          column.target === NetworkDeviceRole &&
          column.propertyName === "topologyIcon"
        );
      });

    expect(declared).toHaveLength(1);
    expect(declared[0]!.options.type).toBe(ColumnType.ShortText);
    expect(declared[0]!.options.length).toBe(ColumnLength.ShortText);
    expect(declared[0]!.options.nullable).toBe(true);
    expect(declared[0]!.options.default).toBeUndefined();
  });

  // The 100 the statement adds is the column's own length.
  test("the length the migration writes is the model's", () => {
    expect(ColumnLength.ShortText).toBe(100);
  });
});
