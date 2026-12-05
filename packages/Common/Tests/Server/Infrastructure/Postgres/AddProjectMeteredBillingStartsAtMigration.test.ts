import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import Project from "../../../../Models/DatabaseModels/Project";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddProjectMeteredBillingStartsAt1809188430000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188430000-AddProjectMeteredBillingStartsAt";
import ColumnType from "../../../../Types/Database/ColumnType";
import TableColumnType from "../../../../Types/Database/TableColumnType";

/*
 * The migration behind Project.meteredBillingStartsAt: when the project's
 * first authorized telemetry billing pass ran, kept from its payment
 * provider's customer the first time the daily usage report reads it, so the
 * report reads it from the row and not from Stripe after that (#12351).
 *
 * The statements are EXECUTED against a fake QueryRunner rather than read as
 * text, so up() and down() are told apart. The column is nullable with no
 * default and nothing is backfilled: every project starts with none, and its
 * next report keeps the provider's. Beyond the SQL, the migration has to be
 * registered, named consistently and ordered after every migration already
 * registered, or it silently never runs.
 */

const MIGRATION_TIMESTAMP: string = "1809188430000";

const MIGRATION_BASE_NAME: string = "AddProjectMeteredBillingStartsAt";

const MIGRATION_FILE_NAME: string = `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`;

const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

const CLASS_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(step: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];

  const runner: QueryRunner = {
    query: (...args: Array<unknown>): Promise<undefined> => {
      statements.push(String(args[0]));
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner;

  await new AddProjectMeteredBillingStartsAt1809188430000()[step](runner);

  return statements;
}

describe("executing it", () => {
  test("up() adds exactly the one nullable timestamp column", async () => {
    expect(await statementsOf("up")).toEqual([
      `ALTER TABLE "Project" ADD "meteredBillingStartsAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("down() drops exactly that column", async () => {
    expect(await statementsOf("down")).toEqual([
      `ALTER TABLE "Project" DROP COLUMN "meteredBillingStartsAt"`,
    ]);
  });

  test("it does not backfill, set a default, or build an index: every project starts with none", async () => {
    for (const statement of [
      ...(await statementsOf("up")),
      ...(await statementsOf("down")),
    ]) {
      expect(statement).not.toContain("UPDATE");
      expect(statement).not.toContain("DEFAULT");
      expect(statement).not.toContain("INDEX");
      expect(statement).not.toContain("NOT NULL");
      expect(statement).not.toContain(";");
      expect(statement).not.toContain("\n");
    }
  });

  test("is a MigrationInterface whose two steps are still named up and down", () => {
    const migration: MigrationInterface =
      new AddProjectMeteredBillingStartsAt1809188430000();

    expect(typeof migration.up).toBe("function");
    expect(typeof migration.down).toBe("function");
    expect(
      Object.getOwnPropertyNames(
        AddProjectMeteredBillingStartsAt1809188430000.prototype,
      ).sort(),
    ).toEqual(["constructor", "down", "up"]);
  });
});

describe("the column it adds is the one the model names", () => {
  test("Project.meteredBillingStartsAt is an internal, nullable date column: no one reads or writes it through the API", () => {
    const project: Project = new Project();

    expect(project.getColumnAccessControlFor("meteredBillingStartsAt")).toEqual(
      {
        create: [],
        read: [],
        update: [],
      },
    );

    const tableColumn: {
      type?: TableColumnType;
      required?: boolean;
      hideColumnInDocumentation?: boolean;
    } = project.getTableColumnMetadata("meteredBillingStartsAt") as {
      type?: TableColumnType;
      required?: boolean;
      hideColumnInDocumentation?: boolean;
    };

    expect(tableColumn.type).toBe(TableColumnType.Date);
    expect(tableColumn.required).toBe(false);
    expect(tableColumn.hideColumnInDocumentation).toBe(true);
    expect(ColumnType.Date).toBe("timestamptz");
  });
});

describe("the migration runs", () => {
  test("it is imported and listed in Index.ts", () => {
    const index: string = fs.readFileSync(
      path.join(MIGRATION_DIRECTORY, "Index.ts"),
      "utf8",
    );

    expect(index).toContain(
      `import { ${MIGRATION_CLASS_NAME} } from "./${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}";`,
    );
    expect(index).toContain(`  ${MIGRATION_CLASS_NAME},\n`);
  });

  test("it is in the exported migration list, exactly once", () => {
    expect(
      SchemaMigrations.filter((migration: unknown): boolean => {
        return migration === AddProjectMeteredBillingStartsAt1809188430000;
      }),
    ).toHaveLength(1);
  });

  // TypeORM records applied migrations by `name`: a mismatch re-runs it.
  test("its declared name, its class name and its timestamp agree", () => {
    expect(new AddProjectMeteredBillingStartsAt1809188430000().name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(AddProjectMeteredBillingStartsAt1809188430000.name).toBe(
      MIGRATION_CLASS_NAME,
    );
    expect(
      AddProjectMeteredBillingStartsAt1809188430000.name.match(
        CLASS_TIMESTAMP,
      )?.[1],
    ).toBe(MIGRATION_TIMESTAMP);
  });

  test("exactly one file on disk carries its timestamp, and it is this one", () => {
    const matching: Array<string> = fs
      .readdirSync(MIGRATION_DIRECTORY)
      .filter((file: string): boolean => {
        return file.startsWith(`${MIGRATION_TIMESTAMP}-`);
      });

    expect(matching).toEqual([MIGRATION_FILE_NAME]);
  });

  test("its timestamp sorts after every migration registered before it", () => {
    const position: number = SchemaMigrations.indexOf(
      AddProjectMeteredBillingStartsAt1809188430000,
    );

    expect(position).toBeGreaterThan(-1);

    const earlierTimestamps: Array<number> = [];

    for (const migrationClass of SchemaMigrations.slice(0, position)) {
      const match: RegExpMatchArray | null = (
        migrationClass as { name: string }
      ).name.match(CLASS_TIMESTAMP);

      if (match) {
        earlierTimestamps.push(Number(match[1]));
      }
    }

    expect(earlierTimestamps.length).toBeGreaterThan(100);
    expect(Number(MIGRATION_TIMESTAMP)).toBeGreaterThan(
      Math.max(...earlierTimestamps),
    );
  });
});
