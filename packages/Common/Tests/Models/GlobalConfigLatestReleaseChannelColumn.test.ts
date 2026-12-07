import GlobalConfig from "../../Models/DatabaseModels/GlobalConfig";
import { AddLatestReleaseChannelToGlobalConfig1809272010000 } from "../../Server/Infrastructure/Postgres/SchemaMigrations/1809272010000-AddLatestReleaseChannelToGlobalConfig";
import SchemaMigrations from "../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { ColumnAccessControl } from "../../Types/BaseDatabase/AccessControl";
import ColumnLength from "../../Types/Database/ColumnLength";
import TableColumnType from "../../Types/Database/TableColumnType";
import { describe, expect, test } from "@jest/globals";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * GlobalConfig.latestReleaseChannel (#12895): the release channel the
 * stored latest release was read for, so that the update check reads it
 * again once the installation follows the other channel. Nullable, as every
 * row before it holds a release read for the release channel; written by
 * the root update check only (GlobalConfigService's update-check columns);
 * and its migration adds that column and nothing else.
 */

const COLUMN: string = "latestReleaseChannel";

// The statements a migration direction runs, from a query runner that records them.
async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner;

  await new AddLatestReleaseChannelToGlobalConfig1809272010000()[direction](
    runner,
  );

  return statements;
}

describe("GlobalConfig.latestReleaseChannel", () => {
  test("is a short text column that may be null", () => {
    const column: ColumnMetadataArgs | undefined =
      getMetadataArgsStorage().columns.find((args: ColumnMetadataArgs) => {
        return args.target === GlobalConfig && args.propertyName === COLUMN;
      });

    expect(new GlobalConfig().getTableColumnMetadata(COLUMN).type).toBe(
      TableColumnType.ShortText,
    );
    expect(column?.options.nullable).toBe(true);
    expect(column?.options.length).toBe(ColumnLength.ShortText);
  });

  test("grants no one access through the API, as the other update-check columns do", () => {
    const access: ColumnAccessControl | null =
      new GlobalConfig().getColumnAccessControlFor(COLUMN);

    expect(access).toEqual(
      new GlobalConfig().getColumnAccessControlFor("latestReleaseVersion"),
    );
    expect(access?.create).toEqual([]);
    expect(access?.read).toEqual([]);
    expect(access?.update).toEqual([]);
  });
});

describe("AddLatestReleaseChannelToGlobalConfig1809272010000", () => {
  test("adds the column, nullable, with no default and nothing else, and down drops it", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "GlobalConfig" ADD "latestReleaseChannel" character varying(100)`,
    ]);
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "GlobalConfig" DROP COLUMN "latestReleaseChannel"`,
    ]);
  });

  test("is registered, after the migration that added the releases above the running version", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    expect(new AddLatestReleaseChannelToGlobalConfig1809272010000().name).toBe(
      AddLatestReleaseChannelToGlobalConfig1809272010000.name,
    );
    expect(names).toContain(
      AddLatestReleaseChannelToGlobalConfig1809272010000.name,
    );
    expect(
      names.indexOf(AddLatestReleaseChannelToGlobalConfig1809272010000.name),
    ).toBeGreaterThan(
      names.indexOf("AddNewerReleasesToGlobalConfig1809272000000"),
    );
  });
});
