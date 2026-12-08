import { AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809348000000-AddShowRelatedIncidentsOnEpisodesToStatusPage";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import StatusPage from "../../../../Models/DatabaseModels/StatusPage";
import ColumnType from "../../../../Types/Database/ColumnType";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import type { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";

/*
 * Show Related Incidents on Episodes (StatusPage.showRelatedIncidentsOnEpisodes):
 * on by default for both existing and new status pages, so existing pages keep
 * listing related incidents on episodes until someone turns the toggle off.
 */

const OWN_CLASS_NAME: string =
  "AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000";

const MIGRATION_PATH: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "Server",
  "Infrastructure",
  "Postgres",
  "SchemaMigrations",
  "1809348000000-AddShowRelatedIncidentsOnEpisodesToStatusPage.ts",
);

function timestampOfClassName(className: string): number | null {
  const match: RegExpMatchArray | null = className.match(/(\d{13})$/);
  return match ? Number(match[1]) : null;
}

const registeredNames: Array<string> = (
  SchemaMigrations as unknown as Array<{ name: string }>
).map((migration: { name: string }): string => {
  return migration.name;
});

async function recordQueries(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];

  const queryRunner: QueryRunner = {
    query: async (statement: string): Promise<void> => {
      statements.push(statement);
    },
  } as unknown as QueryRunner;

  await new AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000()[
    direction
  ](queryRunner);

  return statements;
}

function declaredColumn(property: string): ColumnMetadataArgs {
  const declared: ColumnMetadataArgs | undefined =
    getMetadataArgsStorage().columns.find(
      (column: ColumnMetadataArgs): boolean => {
        return column.target === StatusPage && column.propertyName === property;
      },
    );

  if (!declared) {
    throw new Error(`StatusPage declares no column ${property}`);
  }

  return declared;
}

describe("AddShowRelatedIncidentsOnEpisodesToStatusPage migration - identity and registration", () => {
  test("its class and name carry its stamp", () => {
    const source: string = fs.readFileSync(MIGRATION_PATH, "utf8");

    expect(source).toContain(`export class ${OWN_CLASS_NAME}`);
    expect(source).toContain(`"${OWN_CLASS_NAME}"`);
    expect(
      new AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000().name,
    ).toBe(OWN_CLASS_NAME);
  });

  test("is registered, so the column reaches every database", () => {
    expect(registeredNames).toContain(OWN_CLASS_NAME);
  });

  test("runs after every migration registered before it", () => {
    const ownIndex: number = registeredNames.indexOf(OWN_CLASS_NAME);
    const ownTimestamp: number = timestampOfClassName(OWN_CLASS_NAME)!;

    expect(ownIndex).toBeGreaterThan(0);

    const notBehind: Array<string> = registeredNames
      .slice(0, ownIndex)
      .filter((className: string): boolean => {
        const timestamp: number | null = timestampOfClassName(className);
        return timestamp !== null && timestamp >= ownTimestamp;
      });

    expect(notBehind).toEqual([]);
  });
});

describe("AddShowRelatedIncidentsOnEpisodesToStatusPage migration - up()", () => {
  test("adds the column on by default in a single instant DDL statement", async () => {
    expect(await recordQueries("up")).toEqual([
      `ALTER TABLE "StatusPage" ADD "showRelatedIncidentsOnEpisodes" boolean NOT NULL DEFAULT true`,
    ]);
  });

  test("matches the model: a non-null boolean, true by default", () => {
    const declared: ColumnMetadataArgs = declaredColumn(
      "showRelatedIncidentsOnEpisodes",
    );

    expect(declared.options.type).toBe(ColumnType.Boolean);
    expect(declared.options.nullable).toBe(false);
    expect(declared.options.default).toBe(true);
  });

  test("the model metadata declares defaultValue true", () => {
    const page: StatusPage = new StatusPage();

    expect(
      page.getTableColumnMetadata("showRelatedIncidentsOnEpisodes")
        ?.defaultValue,
    ).toBe(true);
    expect(
      page.getTableColumnMetadata("showRelatedIncidentsOnEpisodes")
        ?.isDefaultValueColumn,
    ).toBe(true);
  });

  test("writes no rows and builds no index or foreign key", async () => {
    for (const statement of await recordQueries("up")) {
      expect(statement).toMatch(/^ALTER TABLE "StatusPage" /);
      expect(statement).not.toMatch(/^(UPDATE|INSERT|DELETE)/i);
      expect(statement).not.toMatch(/CREATE INDEX|FOREIGN KEY|CONSTRAINT/);
    }
  });
});

describe("AddShowRelatedIncidentsOnEpisodesToStatusPage migration - down()", () => {
  test("drops the column again", async () => {
    expect(await recordQueries("down")).toEqual([
      `ALTER TABLE "StatusPage" DROP COLUMN "showRelatedIncidentsOnEpisodes"`,
    ]);
  });
});
