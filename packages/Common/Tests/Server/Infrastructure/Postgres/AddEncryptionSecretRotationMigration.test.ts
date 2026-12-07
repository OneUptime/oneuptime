import { AddEncryptionSecretRotation1809260010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809260010000-AddEncryptionSecretRotation";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import EncryptionSecretPendingRehash from "../../../../Models/DatabaseModels/EncryptionSecretPendingRehash";
import InstanceEncryptionKeyCheck from "../../../../Models/DatabaseModels/InstanceEncryptionKeyCheck";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";

/*
 * The migration behind rotating ENCRYPTION_SECRET (#12875): the table of
 * credentials not hashed again yet (EncryptionSecretPendingRehash), and the
 * key check a rotation writes with the key it rotates to
 * (InstanceEncryptionKeyCheck.rotationKeyCheck).
 *
 * It pins that up() creates that table, its index on the credential's row,
 * and the column - empty, nullable, as long as the check beside it - and
 * nothing else; that down() takes them out again; and that the migration is
 * registered right after the key check's own (#12874). Fake QueryRunner
 * only; the Schema Drift job runs the real statements.
 */

const OWN_CLASS_NAME: string = "AddEncryptionSecretRotation1809260010000";

const OWN_TIMESTAMP: number = 1809260010000;

// The migration registered right before this one.
const PREVIOUS_CLASS_NAME: string =
  "AddInstanceEncryptionKeyCheck1809260000000";

const MIGRATION_FILE: string = "1809260010000-AddEncryptionSecretRotation.ts";

const MIGRATIONS_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "Server",
  "Infrastructure",
  "Postgres",
  "SchemaMigrations",
);

const CLASS_NAME_TIMESTAMP: RegExp = /(\d{13})$/;

type MigrationClass = new () => MigrationInterface;

const registeredNames: Array<string> = (
  SchemaMigrations as unknown as Array<MigrationClass>
).map((migration: MigrationClass): string => {
  return migration.name;
});

function timestampOfClassName(className: string): number | null {
  const match: RegExpMatchArray | null = className.match(CLASS_NAME_TIMESTAMP);
  return match ? Number(match[1]) : null;
}

async function recordQueries(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];

  const queryRunner: QueryRunner = {
    query: async (statement: string): Promise<void> => {
      statements.push(statement);
    },
  } as unknown as QueryRunner;

  await new AddEncryptionSecretRotation1809260010000()[direction](queryRunner);

  return statements;
}

describe("AddEncryptionSecretRotation migration - identity and registration", () => {
  test("lives at its stamp, with a class and name that carry it", () => {
    const source: string = fs.readFileSync(
      path.join(MIGRATIONS_DIR, MIGRATION_FILE),
      "utf8",
    );

    expect(source).toContain(`export class ${OWN_CLASS_NAME}`);
    expect(source).toContain(`public name: string = "${OWN_CLASS_NAME}";`);
    expect(new AddEncryptionSecretRotation1809260010000().name).toBe(
      OWN_CLASS_NAME,
    );
    expect(timestampOfClassName(OWN_CLASS_NAME)).toBe(OWN_TIMESTAMP);
    expect(MIGRATION_FILE.startsWith(`${OWN_TIMESTAMP}-`)).toBe(true);
  });

  test("is the only file on its timestamp", () => {
    expect(
      fs.readdirSync(MIGRATIONS_DIR).filter((file: string): boolean => {
        return file.startsWith(`${OWN_TIMESTAMP}-`);
      }),
    ).toEqual([MIGRATION_FILE]);
  });

  test("runs in a transaction, as a migration that only creates a table and adds a column does", () => {
    expect(
      (
        new AddEncryptionSecretRotation1809260010000() as unknown as {
          transaction?: boolean;
        }
      ).transaction,
    ).toBeUndefined();
  });

  test("is registered once, after the key check's migration, and after every migration registered before it", () => {
    expect(
      registeredNames.filter((name: string): boolean => {
        return name === OWN_CLASS_NAME;
      }),
    ).toHaveLength(1);

    const ownIndex: number = registeredNames.indexOf(OWN_CLASS_NAME);

    expect(registeredNames.indexOf(PREVIOUS_CLASS_NAME)).toBeGreaterThanOrEqual(
      0,
    );
    expect(ownIndex).toBeGreaterThan(
      registeredNames.indexOf(PREVIOUS_CLASS_NAME),
    );
    expect(
      registeredNames.slice(0, ownIndex).filter((className: string) => {
        const timestamp: number | null = timestampOfClassName(className);
        return timestamp !== null && timestamp >= OWN_TIMESTAMP;
      }),
    ).toEqual([]);
  });

  test("is imported and listed in Index.ts", () => {
    const index: string = fs.readFileSync(
      path.join(MIGRATIONS_DIR, "Index.ts"),
      "utf8",
    );

    expect(index).toContain(
      `import { ${OWN_CLASS_NAME} } from "./1809260010000-AddEncryptionSecretRotation";`,
    );
    expect(index.split(`  ${OWN_CLASS_NAME},\n`)).toHaveLength(2);
  });
});

describe("AddEncryptionSecretRotation migration - up() and down()", () => {
  test("up() creates the pending table and its index, and adds the rotation's check, and nothing else", async () => {
    const statements: Array<string> = await recordQueries("up");

    expect(statements).toHaveLength(3);
    expect(
      statements[0]!.startsWith(
        `CREATE TABLE "${new EncryptionSecretPendingRehash().tableName}" (`,
      ),
    ).toBe(true);
    expect(statements[1]).toMatch(
      /^CREATE INDEX "IDX_[0-9a-f]+" ON "EncryptionSecretPendingRehash" \("credentialId"\)/,
    );
    expect(statements[2]).toBe(
      `ALTER TABLE "${new InstanceEncryptionKeyCheck().tableName}" ADD "rotationKeyCheck" character varying(500)`,
    );
  });

  test("up() gives the pending table the base columns, a primary key on _id and the credential's table, column and row", async () => {
    const [createTable] = await recordQueries("up");

    for (const column of [
      `"_id" uuid NOT NULL DEFAULT uuid_generate_v4()`,
      `"createdAt" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT now()`,
      `"deletedAt" TIMESTAMP WITH TIME ZONE`,
      `"version" integer NOT NULL`,
      `"credentialTable" character varying(100) NOT NULL`,
      `"credentialColumn" character varying(100) NOT NULL`,
      `"credentialId" uuid NOT NULL`,
      `PRIMARY KEY ("_id")`,
    ]) {
      expect({ column, created: createTable!.includes(column) }).toEqual({
        column,
        created: true,
      });
    }

    // Nothing ties it to a project or a user, nor to the credential's row.
    expect(createTable).not.toContain("projectId");
    expect(createTable).not.toContain("FOREIGN KEY");
  });

  test("down() takes out the column, the index and the table, in that order", async () => {
    const statements: Array<string> = await recordQueries("down");

    expect(statements).toHaveLength(3);
    expect(statements[0]).toBe(
      `ALTER TABLE "InstanceEncryptionKeyCheck" DROP COLUMN "rotationKeyCheck"`,
    );
    expect(statements[1]).toMatch(/^DROP INDEX "public"\."IDX_[0-9a-f]+"$/);
    expect(statements[2]).toBe(`DROP TABLE "EncryptionSecretPendingRehash"`);
  });
});
