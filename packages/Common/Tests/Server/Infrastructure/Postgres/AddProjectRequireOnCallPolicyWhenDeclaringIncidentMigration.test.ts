import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { MigrationInterface, QueryRunner } from "typeorm";
import Project from "../../../../Models/DatabaseModels/Project";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188311488-AddProjectRequireOnCallPolicyWhenDeclaringIncident";
import { ColumnAccessControl } from "../../../../Types/BaseDatabase/AccessControl";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import Permission from "../../../../Types/Permission";

/*
 * The migration behind Project.requireOnCallPolicyWhenDeclaringIncident
 * (#11488): whether anyone declaring an open incident by hand in the
 * dashboard, Slack or Microsoft Teams must pick at least one on-call policy.
 */

const MIGRATION_TIMESTAMP: string = "1809188311488";
const MIGRATION_BASE_NAME: string =
  "AddProjectRequireOnCallPolicyWhenDeclaringIncident";
const MIGRATION_FILE_NAME: string = `${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}.ts`;
const MIGRATION_CLASS_NAME: string = `${MIGRATION_BASE_NAME}${MIGRATION_TIMESTAMP}`;

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

const UP_SQL: Array<string> = [
  `ALTER TABLE "Project" ADD "requireOnCallPolicyWhenDeclaringIncident" boolean NOT NULL DEFAULT false`,
];

const DOWN_SQL: Array<string> = [
  `ALTER TABLE "Project" DROP COLUMN "requireOnCallPolicyWhenDeclaringIncident"`,
];

const CLASS_TIMESTAMP: RegExp = /(\d{13})$/;

type MakeQueryRunnerResult = {
  runner: QueryRunner;
  statements: Array<string>;
};

const makeQueryRunner: () => MakeQueryRunnerResult =
  (): MakeQueryRunnerResult => {
    const statements: Array<string> = [];

    const query: (...args: Array<unknown>) => Promise<undefined> = (
      ...args: Array<unknown>
    ): Promise<undefined> => {
      statements.push(String(args[0]));
      return Promise.resolve(undefined);
    };

    return {
      runner: { query } as unknown as QueryRunner,
      statements,
    };
  };

async function upStatements(): Promise<Array<string>> {
  const { runner, statements } = makeQueryRunner();
  await new AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488().up(
    runner,
  );
  return statements;
}

async function downStatements(): Promise<Array<string>> {
  const { runner, statements } = makeQueryRunner();
  await new AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488().down(
    runner,
  );
  return statements;
}

describe("AddProjectRequireOnCallPolicyWhenDeclaringIncident migration", () => {
  test("up() adds exactly the one column off by default and does nothing else", async () => {
    expect(await upStatements()).toEqual(UP_SQL);
  });

  test("down() drops exactly that column", async () => {
    expect(await downStatements()).toEqual(DOWN_SQL);
  });

  test("does not backfill, build an index or add a foreign key, and defaults to false", async () => {
    const statements: Array<string> = [
      ...(await upStatements()),
      ...(await downStatements()),
    ];

    for (const statement of statements) {
      expect(statement).not.toContain("UPDATE");
      expect(statement).not.toContain("INDEX");
      expect(statement).not.toContain("CONSTRAINT");
      expect(statement).not.toContain("FOREIGN KEY");
      expect(statement).not.toContain(";");
      expect(statement).not.toContain("\n");
      expect(statement.trim()).toBe(statement);
    }

    expect(
      (await upStatements()).filter((statement: string): boolean => {
        return statement.includes("NOT NULL DEFAULT false");
      }),
    ).toEqual(UP_SQL);
  });

  test("implements MigrationInterface with up and down", () => {
    const migration: MigrationInterface =
      new AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488();

    expect(typeof migration.up).toBe("function");
    expect(typeof migration.down).toBe("function");
    expect(
      Object.getOwnPropertyNames(
        AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488.prototype,
      ).sort(),
    ).toEqual(["constructor", "down", "up"]);
  });

  test("is imported and listed exactly once in SchemaMigrations/Index.ts", () => {
    const index: string = fs.readFileSync(
      path.join(MIGRATION_DIRECTORY, "Index.ts"),
      "utf8",
    );

    expect(index).toContain(
      `import { ${MIGRATION_CLASS_NAME} } from "./${MIGRATION_TIMESTAMP}-${MIGRATION_BASE_NAME}";`,
    );
    expect(index).toContain(`  ${MIGRATION_CLASS_NAME},\n`);

    expect(
      SchemaMigrations.filter((migration: unknown): boolean => {
        return (
          migration ===
          AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488
        );
      }),
    ).toHaveLength(1);
  });

  test("declared name, class name, filename and timestamp agree and sort last", () => {
    expect(
      new AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488()
        .name,
    ).toBe(MIGRATION_CLASS_NAME);
    expect(
      AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488.name,
    ).toBe(MIGRATION_CLASS_NAME);
    expect(
      AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488.name.match(
        CLASS_TIMESTAMP,
      )?.[1],
    ).toBe(MIGRATION_TIMESTAMP);

    const matching: Array<string> = fs
      .readdirSync(MIGRATION_DIRECTORY)
      .filter((file: string): boolean => {
        return file.startsWith(`${MIGRATION_TIMESTAMP}-`);
      });

    expect(matching).toEqual([MIGRATION_FILE_NAME]);

    const position: number = SchemaMigrations.indexOf(
      AddProjectRequireOnCallPolicyWhenDeclaringIncident1809188311488,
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

describe("Project.requireOnCallPolicyWhenDeclaringIncident column", () => {
  const project: Project = new Project();

  const READERS: Array<Permission> = [
    Permission.ProjectOwner,
    Permission.ProjectAdmin,
    Permission.ProjectMember,
    Permission.Viewer,
    Permission.ReadProject,
    Permission.ProjectApiKey,
    Permission.ProjectUser,
  ];

  test("is readable by project members, updatable only by owners and admins, and never at create", () => {
    const control: ColumnAccessControl | null =
      project.getColumnAccessControlFor(
        "requireOnCallPolicyWhenDeclaringIncident",
      );

    expect(control).not.toBeNull();
    expect([...(control?.read || [])].sort()).toEqual([...READERS].sort());
    expect(control?.update).toEqual([
      Permission.ProjectOwner,
      Permission.ProjectAdmin,
    ]);
    expect(control?.create).toEqual([]);
  });

  test("is a required boolean column defaulting to false", () => {
    const metadata: ReturnType<Project["getTableColumnMetadata"]> =
      project.getTableColumnMetadata(
        "requireOnCallPolicyWhenDeclaringIncident",
      );

    expect(metadata.type).toBe(TableColumnType.Boolean);
    expect(metadata.defaultValue).toBe(false);
    expect(metadata.isDefaultValueColumn).toBe(true);
    expect(metadata.required).toBe(true);
    expect(
      new Project().requireOnCallPolicyWhenDeclaringIncident,
    ).toBeUndefined();
  });
});
