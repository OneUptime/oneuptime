import { AddEnterpriseLicenseCustomerAccess1809353779000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809353779000-AddEnterpriseLicenseCustomerAccess";
import { AddPostmortemMentionedByUserIds1809352000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809352000000-AddPostmortemMentionedByUserIds";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import EnterpriseLicense from "../../../../Models/DatabaseModels/EnterpriseLicense";
import EnterpriseLicenseAccessLink from "../../../../Models/DatabaseModels/EnterpriseLicenseAccessLink";
import EnterpriseLicenseActivity from "../../../../Models/DatabaseModels/EnterpriseLicenseActivity";
import { describe, expect, test } from "@jest/globals";
import {
  MigrationInterface,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";

// A model's class, as TypeORM's metadata names it.
type ModelClass = new () => unknown;

/*
 * THE MIGRATION BEHIND AN ENTERPRISE LICENSE'S CUSTOMER ACCESS (#13779).
 *
 * The SQL is generated, and the schema drift job proves it matches the
 * models, so this does not re-spell TypeORM. It pins what a regeneration
 * could quietly undo, each a security or correctness promise no other test
 * would notice going:
 *
 *  1. A license page link is kept only as the hash of its token, and that
 *     hash is UNIQUE: a token opens one link, and nothing in the table
 *     opens the page by itself.
 *  2. An automatic email is claimed by (license, dedupKey) under a UNIQUE
 *     index before it is sent: that is what makes each expiry reminder go
 *     once, whichever server runs the job and however often it reruns.
 *     A manual send has no key, and Postgres lets NULLs repeat.
 *  3. Deleting a license deletes its links and its activity with it.
 *  4. The license's three new columns are nullable or default to a
 *     constant, so Postgres adds them without rewriting the table, the
 *     release before keeps working, and no license from before is emailed
 *     on upgrade (isLicenseEmailPending is false).
 */

const recordingQueryRunner: () => {
  queryRunner: QueryRunner;
  statements: Array<string>;
} = (): { queryRunner: QueryRunner; statements: Array<string> } => {
  const statements: Array<string> = [];

  return {
    statements: statements,
    queryRunner: {
      query: async (sql: string): Promise<[]> => {
        statements.push(sql);
        return [];
      },
    } as unknown as QueryRunner,
  };
};

const upStatements: () => Promise<Array<string>> = async (): Promise<
  Array<string>
> => {
  const { queryRunner, statements } = recordingQueryRunner();
  await new AddEnterpriseLicenseCustomerAccess1809353779000().up(queryRunner);
  return statements;
};

const downStatements: () => Promise<Array<string>> = async (): Promise<
  Array<string>
> => {
  const { queryRunner, statements } = recordingQueryRunner();
  await new AddEnterpriseLicenseCustomerAccess1809353779000().down(queryRunner);
  return statements;
};

const createTable: (statements: Array<string>, table: string) => string = (
  statements: Array<string>,
  table: string,
): string => {
  const statement: string | undefined = statements.find(
    (candidate: string): boolean => {
      return candidate.startsWith(`CREATE TABLE "${table}"`);
    },
  );

  expect(statement).toBeDefined();

  return statement!;
};

/*
 * A CREATE TABLE's column definitions by name, split on a comma that comes
 * before a quoted name or CONSTRAINT: every separator in a generated
 * statement, and no comma inside one definition.
 */
const columnsOf: (statement: string) => Map<string, string> = (
  statement: string,
): Map<string, string> => {
  const body: string = statement.slice(
    statement.indexOf("(") + 1,
    statement.lastIndexOf(")"),
  );
  const columns: Map<string, string> = new Map<string, string>();

  for (const part of body.split(/,\s(?=(?:"|CONSTRAINT\s))/)) {
    const match: RegExpMatchArray | null = part.match(/^"(\w+)"\s([\s\S]+)$/);

    if (match) {
      columns.set(match[1]!, match[2]!);
    }
  }

  return columns;
};

const modelColumn: (
  model: ModelClass,
  propertyName: string,
) => ColumnMetadataArgs = (
  model: ModelClass,
  propertyName: string,
): ColumnMetadataArgs => {
  const column: ColumnMetadataArgs | undefined = getMetadataArgsStorage()
    .columns.filter((candidate: ColumnMetadataArgs): boolean => {
      return candidate.target === model;
    })
    .find((candidate: ColumnMetadataArgs): boolean => {
      return candidate.propertyName === propertyName;
    });

  expect({ propertyName, found: Boolean(column) }).toEqual({
    propertyName,
    found: true,
  });

  return column!;
};

const modelColumnNames: (model: ModelClass) => Array<string> = (
  model: ModelClass,
): Array<string> => {
  return getMetadataArgsStorage()
    .columns.filter((candidate: ColumnMetadataArgs): boolean => {
      return candidate.target === model;
    })
    .map((candidate: ColumnMetadataArgs): string => {
      return candidate.propertyName;
    });
};

describe("AddEnterpriseLicenseCustomerAccess", () => {
  test("a page link is kept as the hash of its token, unique, and never as the token", async () => {
    const statement: string = createTable(
      await upStatements(),
      "EnterpriseLicenseAccessLink",
    );
    const columns: Map<string, string> = columnsOf(statement);

    expect(columns.get("tokenHash")).toBe("character varying(100) NOT NULL");
    expect(statement).toMatch(
      /CONSTRAINT "UQ_[0-9a-f]+" UNIQUE \("tokenHash"\)/,
    );
    expect(
      [...columns.keys()].filter((name: string): boolean => {
        return name.toLowerCase().includes("token") && name !== "tokenHash";
      }),
    ).toEqual([]);

    // Each link is for one person, ends, and can be revoked.
    expect(columns.get("email")).toBe("character varying(100) NOT NULL");
    expect(columns.get("expiresAt")).toBe("TIMESTAMP WITH TIME ZONE NOT NULL");
    expect(columns.get("revokedAt")).toBe("TIMESTAMP WITH TIME ZONE");
    expect(columns.get("enterpriseLicenseId")).toBe("uuid NOT NULL");
  });

  test("an automatic email is claimed once per license and key: the unique index the reminders rely on", async () => {
    const statements: Array<string> = await upStatements();
    const columns: Map<string, string> = columnsOf(
      createTable(statements, "EnterpriseLicenseActivity"),
    );

    expect(statements).toContainEqual(
      expect.stringMatching(
        /^CREATE UNIQUE INDEX "IDX_[0-9a-f]+" ON "EnterpriseLicenseActivity" \("enterpriseLicenseId", "dedupKey"\)$/,
      ),
    );
    // A manual send has no key, and may happen any number of times.
    expect(columns.get("dedupKey")).toBe("character varying(100)");
    expect(columns.get("activityType")).toBe("character varying(100) NOT NULL");
    expect(columns.get("recipients")).toBe("jsonb");
  });

  test("deleting a license deletes its links and its activity", async () => {
    const statements: Array<string> = await upStatements();

    for (const table of [
      "EnterpriseLicenseAccessLink",
      "EnterpriseLicenseActivity",
    ]) {
      expect(statements).toContainEqual(
        expect.stringMatching(
          new RegExp(
            `^ALTER TABLE "${table}" ADD CONSTRAINT "FK_[0-9a-f]+" FOREIGN KEY \\("enterpriseLicenseId"\\) REFERENCES "EnterpriseLicense"\\("_id"\\) ON DELETE CASCADE ON UPDATE NO ACTION$`,
          ),
        ),
      );
    }
  });

  test("the license's new columns rewrite no row, and no license from before is emailed on upgrade", async () => {
    const added: Array<string> = (await upStatements()).filter(
      (statement: string): boolean => {
        return statement.startsWith(`ALTER TABLE "EnterpriseLicense" ADD`);
      },
    );

    expect(added).toEqual([
      `ALTER TABLE "EnterpriseLicense" ADD "otherContactEmails" character varying(500)`,
      `ALTER TABLE "EnterpriseLicense" ADD "isLicenseEmailPending" boolean NOT NULL DEFAULT false`,
      `ALTER TABLE "EnterpriseLicense" ADD "customerNotifiedExpiresAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("touches no table but its own two and the license's", async () => {
    for (const statement of await upStatements()) {
      const tables: Array<string> = [
        ...statement.matchAll(/(?:TABLE|ON|REFERENCES) "(\w+)"/g),
      ].map((match: RegExpMatchArray): string => {
        return match[1]!;
      });

      for (const table of tables) {
        expect([
          "EnterpriseLicense",
          "EnterpriseLicenseAccessLink",
          "EnterpriseLicenseActivity",
        ]).toContain(table);
      }
    }
  });

  test("down() undoes up(): the keys first, then the columns, the indexes and the tables", async () => {
    const statements: Array<string> = await downStatements();

    expect(statements.slice(0, 2)).toEqual([
      expect.stringMatching(
        /^ALTER TABLE "EnterpriseLicenseActivity" DROP CONSTRAINT "FK_/,
      ),
      expect.stringMatching(
        /^ALTER TABLE "EnterpriseLicenseAccessLink" DROP CONSTRAINT "FK_/,
      ),
    ]);
    expect(statements).toContain(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "otherContactEmails"`,
    );
    expect(statements).toContain(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "isLicenseEmailPending"`,
    );
    expect(statements).toContain(
      `ALTER TABLE "EnterpriseLicense" DROP COLUMN "customerNotifiedExpiresAt"`,
    );
    expect(statements.slice(-1)).toEqual([
      `DROP TABLE "EnterpriseLicenseAccessLink"`,
    ]);
    expect(statements).toContain(`DROP TABLE "EnterpriseLicenseActivity"`);

    // Every index up() makes, down() drops.
    const made: Array<string> = (await upStatements())
      .map((statement: string): string | undefined => {
        return statement.match(/^CREATE (?:UNIQUE )?INDEX "(IDX_\w+)"/)?.[1];
      })
      .filter((name: string | undefined): name is string => {
        return Boolean(name);
      });

    expect(made).toHaveLength(3);

    for (const name of made) {
      expect(statements).toContain(`DROP INDEX "public"."${name}"`);
    }
  });

  test("is registered, after the migration it was numbered after", () => {
    const names: Array<string> = SchemaMigrations.map(
      (migration: { new (): MigrationInterface }): string => {
        return migration.name;
      },
    );
    const own: number = names.indexOf(
      AddEnterpriseLicenseCustomerAccess1809353779000.name,
    );

    expect(own).toBeGreaterThan(
      names.indexOf(AddPostmortemMentionedByUserIds1809352000000.name),
    );
    expect(
      names.indexOf(AddPostmortemMentionedByUserIds1809352000000.name),
    ).toBeGreaterThan(-1);
    expect(new AddEnterpriseLicenseCustomerAccess1809353779000().name).toBe(
      "AddEnterpriseLicenseCustomerAccess1809353779000",
    );
  });

  test("matches the models: every column the models declare, the migration makes", async () => {
    const statements: Array<string> = await upStatements();

    for (const [model, table] of [
      [EnterpriseLicenseAccessLink, "EnterpriseLicenseAccessLink"],
      [EnterpriseLicenseActivity, "EnterpriseLicenseActivity"],
    ] as Array<[ModelClass, string]>) {
      const made: Array<string> = [
        ...columnsOf(createTable(statements, table)).keys(),
      ];

      for (const name of modelColumnNames(model)) {
        expect({ table, name, made: made.includes(name) }).toEqual({
          table,
          name,
          made: true,
        });
      }
    }

    expect(
      modelColumn(EnterpriseLicenseAccessLink, "tokenHash").options.unique,
    ).toBe(true);
    expect(
      modelColumn(EnterpriseLicense, "isLicenseEmailPending").options.default,
    ).toBe(false);
    expect(
      modelColumn(EnterpriseLicense, "customerNotifiedExpiresAt").options
        .nullable,
    ).toBe(true);
    expect(
      getMetadataArgsStorage().indices.some(
        (index: IndexMetadataArgs): boolean => {
          return (
            index.target === EnterpriseLicenseActivity &&
            Boolean(index.unique) &&
            JSON.stringify(index.columns) ===
              JSON.stringify(["enterpriseLicenseId", "dedupKey"])
          );
        },
      ),
    ).toBe(true);
  });
});
