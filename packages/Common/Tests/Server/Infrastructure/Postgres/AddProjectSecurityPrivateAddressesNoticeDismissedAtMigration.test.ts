import { describe, expect, test } from "@jest/globals";
import { QueryRunner } from "typeorm";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188111499-AddProjectSecurityPrivateAddressesNoticeDismissedAt";
import Project from "../../../../Models/DatabaseModels/Project";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import Permission from "../../../../Types/Permission";

/*
 * AddProjectSecurityPrivateAddressesNoticeDismissedAt (#11499): when
 * someone put away the notice, on Security Events' Overview, that the
 * project still trusts every private address as a proxy. Unset for every
 * project there is - nobody has seen it yet - so the projects from before
 * #11389, which keep Private Addresses on, are each told once. A nullable
 * column with no default: Postgres adds it without rewriting a row of
 * "Project".
 */

const MIGRATION_TIMESTAMP: RegExp = /(\d{13})$/;

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

function timestampOf(migration: unknown): number {
  return Number(
    MIGRATION_TIMESTAMP.exec((migration as { name: string }).name)?.[1] || 0,
  );
}

function up(): Promise<Array<string>> {
  return statementsOf((runner: QueryRunner) => {
    return new AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499().up(
      runner,
    );
  });
}

describe("AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499", () => {
  test("adds the column to Project, unset for every project there is, as generated, and nothing else", async () => {
    expect(await up()).toEqual([
      `ALTER TABLE "Project" ADD "securityPrivateAddressesNoticeDismissedAt" TIMESTAMP WITH TIME ZONE`,
    ]);
  });

  test("no default, index, key or update: no row of Project is rewritten", async () => {
    for (const statement of await up()) {
      expect(statement).not.toMatch(
        /DEFAULT|NOT NULL|CREATE (UNIQUE )?INDEX|FOREIGN KEY|UPDATE |now\(\)|USING /i,
      );
    }
  });

  test("the column is the model's: an optional date, kept out of the API reference", () => {
    const metadata: ReturnType<Project["getTableColumnMetadata"]> =
      new Project().getTableColumnMetadata(
        "securityPrivateAddressesNoticeDismissedAt",
      );

    expect(metadata).toBeDefined();
    expect(metadata.type).toBe(TableColumnType.Date);
    expect(Boolean(metadata.required)).toBe(false);
    expect(Boolean(metadata.isDefaultValueColumn)).toBe(false);
    expect(metadata.hideColumnInDocumentation).toBe(true);
    expect(metadata.description?.length).toBeLessThanOrEqual(150);
  });

  test("whoever may change Private Addresses may put the notice away, and whoever may see the switch may see whether it was", () => {
    const project: Project = new Project();
    const notice: ReturnType<Project["getColumnAccessControlFor"]> =
      project.getColumnAccessControlFor(
        "securityPrivateAddressesNoticeDismissedAt",
      );
    const privateAddresses: ReturnType<Project["getColumnAccessControlFor"]> =
      project.getColumnAccessControlFor("securityTrustPrivateAddresses");

    expect(notice).toBeDefined();
    expect([...(notice!.update || [])].sort()).toEqual(
      [...(privateAddresses!.update || [])].sort(),
    );
    expect([...(notice!.read || [])].sort()).toEqual(
      [...(privateAddresses!.read || [])].sort(),
    );
    expect(notice!.update).toEqual(
      expect.arrayContaining([
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
        Permission.SecurityAdmin,
      ]),
    );
    // Nobody writes it with the project: it is set only by dismissing the notice.
    expect(notice!.create || []).toEqual([]);
  });

  test("down drops what up added", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499().down(
          runner,
        );
      }),
    ).toEqual([
      `ALTER TABLE "Project" DROP COLUMN "securityPrivateAddressesNoticeDismissedAt"`,
    ]);
  });

  test("registered once, numbered after every migration before it", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return (
          candidate ===
          AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499
        );
      }),
    ).toHaveLength(1);

    const position: number = registered.indexOf(
      AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499,
    );

    expect(
      Math.max(...registered.slice(0, position).map(timestampOf)),
    ).toBeLessThan(
      timestampOf(
        AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499,
      ),
    );
    expect(
      new AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499()
        .name,
    ).toBe("AddProjectSecurityPrivateAddressesNoticeDismissedAt1809188111499");
  });
});
