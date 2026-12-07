import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddCustomCertificateExpiresAt1809330000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809330000000-AddCustomCertificateExpiresAt";
import DashboardDomain from "../../../../Models/DatabaseModels/DashboardDomain";
import FormDomain from "../../../../Models/DatabaseModels/FormDomain";
import StatusPageDomain from "../../../../Models/DatabaseModels/StatusPageDomain";
import BaseModel from "../../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind keeping when an uploaded certificate expires
 * (#12972): customCertificateExpiresAt, on every kind of custom domain a
 * certificate can be uploaded for - a status page's, a dashboard's and a
 * form's.
 *
 * The statements are executed against a fake QueryRunner, so up() and down()
 * are told apart. The column is nullable with no default, so Postgres adds
 * it without rewriting the table; the data migration of the same name fills
 * it in for the certificates saved before. The migration has to be
 * registered, named for its class and ordered after every migration before
 * it, or it never runs; the schema drift check holds its statements to the
 * models.
 */

const MIGRATION_TIMESTAMP: string = "1809330000000";
const MIGRATION_BASE_NAME: string = "AddCustomCertificateExpiresAt";
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;

// The last migration before it.
const PREVIOUS_TIMESTAMP: number = 1809189510000;

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

// Every kind of custom domain a certificate can be uploaded for.
const MODELS: Array<BaseModel> = [
  new StatusPageDomain(),
  new DashboardDomain(),
  new FormDomain(),
];

const TABLES: Array<string> = MODELS.map((model: BaseModel): string => {
  return model.tableName!;
});

async function statementsOf(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];
  const runner: QueryRunner = {
    query: async (sql: string): Promise<void> => {
      statements.push(sql);
    },
  } as unknown as QueryRunner;
  const migration: MigrationInterface =
    new AddCustomCertificateExpiresAt1809330000000();

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return statements;
}

describe("AddCustomCertificateExpiresAt1809330000000", () => {
  test("adds customCertificateExpiresAt to every kind of custom domain, nullable, with no default", async () => {
    expect([...(await statementsOf("up"))].sort()).toEqual(
      TABLES.map((table: string): string => {
        return `ALTER TABLE "${table}" ADD "customCertificateExpiresAt" TIMESTAMP WITH TIME ZONE`;
      }).sort(),
    );
  });

  test("builds no index, adds no key, backfills nothing and touches no other table", async () => {
    for (const statement of await statementsOf("up")) {
      expect(statement).not.toMatch(
        /CREATE (UNIQUE )?INDEX|FOREIGN KEY|DEFAULT|NOT NULL|UPDATE /i,
      );
      expect(statement).toMatch(
        /^ALTER TABLE "[A-Za-z]+" ADD "customCertificateExpiresAt" TIMESTAMP WITH TIME ZONE$/,
      );
    }
  });

  test("down drops every column up added, in reverse, and nothing else", async () => {
    const tablesOfUp: Array<string> = (await statementsOf("up")).map(
      (statement: string): string => {
        return statement.match(/^ALTER TABLE "([A-Za-z]+)"/)![1]!;
      },
    );

    expect(await statementsOf("down")).toEqual(
      [...tablesOfUp].reverse().map((table: string): string => {
        return `ALTER TABLE "${table}" DROP COLUMN "customCertificateExpiresAt"`;
      }),
    );
  });

  test.each(
    MODELS.map((model: BaseModel): [string, BaseModel] => {
      return [model.tableName!, model];
    }),
  )(
    "the %s model declares the column it adds, as a date",
    (_name: string, model: BaseModel) => {
      expect(model.getTableColumns().columns).toContain(
        "customCertificateExpiresAt",
      );
      expect(
        model.getTableColumnMetadata("customCertificateExpiresAt").type,
      ).toBe(TableColumnType.Date);
      expect(
        model.getTableColumnMetadata("customCertificateExpiresAt").required,
      ).toBe(false);
    },
  );

  test("is registered once, under its own name, after every migration before it", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { name: string }): string => {
        return migration.name;
      },
    );

    expect(
      names.filter((name: string): boolean => {
        return name === MIGRATION_CLASS_NAME;
      }),
    ).toHaveLength(1);
    expect(new AddCustomCertificateExpiresAt1809330000000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(names.indexOf(MIGRATION_CLASS_NAME)).toBeGreaterThan(
      names.indexOf(`IndexDataAssetLateTables${PREVIOUS_TIMESTAMP}`),
    );

    const timestamps: Array<number> = fs
      .readdirSync(MIGRATION_DIRECTORY)
      .map((file: string): number => {
        return Number(file.split("-")[0]);
      })
      .filter((value: number): boolean => {
        return Number.isFinite(value) && value > 0;
      });

    expect(Number(MIGRATION_TIMESTAMP)).toBeGreaterThan(
      Math.max(
        ...timestamps.filter((value: number): boolean => {
          return value <= PREVIOUS_TIMESTAMP;
        }),
      ),
    );
    expect(
      fs.existsSync(
        path.join(
          MIGRATION_DIRECTORY,
          `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`,
        ),
      ),
    ).toBe(true);
  });
});
