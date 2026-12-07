"use strict";

/**
 * The release before a Postgres schema migration keeps running on the schema
 * it leaves - its pods serve during a Helm rollout, and it runs there after a
 * rollback - so a new migration may not drop, rename or retype what that
 * release still reads and writes. What a later major version drops says
 * since which release nothing uses it: // contract: unused since <version>
 * (#12888, Docs/migrations/README.md, "The release before keeps working").
 *
 * Scripts/Postgres/MigrationContract.js reads the migrations; this fails a
 * pull request whose new migration breaks the rule.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const ts = require("typescript");
const {
  MIGRATION_FILE,
  firstMajorThatMayDrop,
  nextRelease,
  readMigration,
  statementsOf,
  contractChangesOf,
  contractProblemsOf,
  whyItBreaks,
  migrationNumberOf,
} = require("../../Scripts/Postgres/MigrationContract");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const MIGRATIONS = path.join(
  REPO_ROOT,
  "packages/Common/Server/Infrastructure/Postgres/SchemaMigrations",
);
const VERSION = fs.readFileSync(path.join(REPO_ROOT, "VERSION"), "utf8").trim();

/*
 * The newest migration when the rule came in (IndexDataAssetLateTables). The
 * migrations up to it shipped before it, and 80 of them drop, rename or
 * retype something the release before used - the last,
 * DropIncidentTemplateOwnerNotifiedFlag, in 17.1.0. They have run
 * everywhere, so they stay as they are.
 */
const NEWEST_MIGRATION_BEFORE_THE_RULE = 1809189510000;

/*
 * How many migrations were numbered up to it. A migration numbered below it
 * later - TypeORM stamps a new one with the time, which is behind these
 * numbers - would pass as one of them, so the count holds them to the ones
 * there were. Number a new migration after the last one in Index.ts.
 */
const MIGRATIONS_BEFORE_THE_RULE = 1333;

const migrationFiles = (directory) => {
  return fs
    .readdirSync(directory)
    .filter((file) => {
      return MIGRATION_FILE.test(file);
    })
    .sort();
};

/*
 * The check CI runs: what is wrong with each migration of `directory`
 * numbered after the rule came in, shipped in a release of `version`.
 */
const problemsOfNewMigrations = (directory, version) => {
  const problems = [];

  for (const file of migrationFiles(directory)) {
    if (migrationNumberOf(file) <= NEWEST_MIGRATION_BEFORE_THE_RULE) {
      continue;
    }

    const source = fs.readFileSync(path.join(directory, file), "utf8");

    for (const problem of contractProblemsOf(source, version)) {
      problems.push(`${file} ${problem}`);
    }
  }

  return problems;
};

// A migration as `npm run generate-postgres-migration` writes one.
const migration = (options) => {
  const query = (statement) => {
    return `        await queryRunner.query(\`${statement}\`);`;
  };

  return [
    options.comment || "",
    'import { MigrationInterface, QueryRunner } from "typeorm";',
    "",
    "export class MigrationName1809999990000 implements MigrationInterface {",
    "    public name = 'MigrationName1809999990000'",
    "",
    "    public async up(queryRunner: QueryRunner): Promise<void> {",
    (options.up || []).map(query).join("\n"),
    "    }",
    "",
    "    public async down(queryRunner: QueryRunner): Promise<void> {",
    (options.down || []).map(query).join("\n"),
    "    }",
    "}",
    "",
  ].join("\n");
};

const kindsOf = (source) => {
  return contractChangesOf(source).map((change) => {
    return `${change.kind} ${change.table}${change.column ? `.${change.column}` : ""}`;
  });
};

// TypeScript's reading of a migration: the statements of up() (all but down()) and down().
const readWithTypeScript = (source) => {
  const file = ts.createSourceFile(
    "migration.ts",
    source,
    ts.ScriptTarget.Latest,
    true,
  );
  const up = [];
  const down = [];
  const textOf = (node) => {
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      return node.text;
    }

    if (ts.isTemplateExpression(node)) {
      return node.templateSpans.reduce((text, span) => {
        return `${text}\${...}${span.literal.text}`;
      }, node.head.text);
    }

    return null;
  };
  const visit = (node, inDown) => {
    const nowInDown =
      inDown ||
      (ts.isMethodDeclaration(node) && node.name.getText(file) === "down");
    const text = textOf(node);

    if (text !== null) {
      (nowInDown ? down : up).push(text);
    }

    ts.forEachChild(node, (child) => {
      visit(child, nowInDown);
    });
  };

  visit(file, false);

  return { up: statementsOf(up), down: statementsOf(down) };
};

describe("the migrations", () => {
  const files = migrationFiles(MIGRATIONS);

  test("are read as TypeScript reads them: every statement of up() and of down()", () => {
    const misread = files.filter((file) => {
      const source = fs.readFileSync(path.join(MIGRATIONS, file), "utf8");
      const read = readMigration(source);
      const expected = readWithTypeScript(source);

      return (
        JSON.stringify(read.up) !== JSON.stringify(expected.up) ||
        JSON.stringify(read.down) !== JSON.stringify(expected.down)
      );
    });

    expect(files.length).toBeGreaterThan(MIGRATIONS_BEFORE_THE_RULE - 1);
    expect(misread).toEqual([]);
  });

  test("that shipped before the rule are found dropping what the release before used", () => {
    const breaking = files.filter((file) => {
      return (
        contractChangesOf(fs.readFileSync(path.join(MIGRATIONS, file), "utf8"))
          .length > 0
      );
    });

    // 14.0.85's four Project columns, and 17.1.0's isOwnerNotified.
    expect(breaking).toContain(
      "1805830000000-MoveFixPullRequestSwitchesIntoRules.ts",
    );
    expect(breaking).toContain(
      "1809185210000-DropIncidentTemplateOwnerNotifiedFlag.ts",
    );
    expect(breaking.length).toBe(80);
    expect(
      breaking.every((file) => {
        return migrationNumberOf(file) <= NEWEST_MIGRATION_BEFORE_THE_RULE;
      }),
    ).toBe(true);
  });

  test("numbered up to the rule's are the ones there were when it came in", () => {
    const before = files.filter((file) => {
      return migrationNumberOf(file) <= NEWEST_MIGRATION_BEFORE_THE_RULE;
    });

    expect({
      numberedUpTo: NEWEST_MIGRATION_BEFORE_THE_RULE,
      migrations: before.length,
    }).toEqual({
      numberedUpTo: NEWEST_MIGRATION_BEFORE_THE_RULE,
      migrations: MIGRATIONS_BEFORE_THE_RULE,
    });
  });

  test("added since the rule leave the release before working, or say since when nothing uses what they drop", () => {
    expect(problemsOfNewMigrations(MIGRATIONS, VERSION)).toEqual([]);
  });
});

describe("the check of a pull request", () => {
  let directory;

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "schema-contracts-"));

    // Two that shipped: one breaking the release before, one not.
    for (const file of [
      "1809185210000-DropIncidentTemplateOwnerNotifiedFlag.ts",
      "1809189510000-IndexDataAssetLateTables.ts",
    ]) {
      fs.copyFileSync(path.join(MIGRATIONS, file), path.join(directory, file));
    }
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  const add = (file, source) => {
    fs.writeFileSync(path.join(directory, file), source);
  };

  test("passes the migrations that shipped before the rule", () => {
    expect(problemsOfNewMigrations(directory, "18.3.0")).toEqual([]);
  });

  test("fails a new migration that drops a column without a contract marker", () => {
    add(
      "1809271000000-DropMonitorNote.ts",
      migration({
        up: ['ALTER TABLE "Monitor" DROP COLUMN "note"'],
        down: ['ALTER TABLE "Monitor" ADD "note" character varying(500)'],
      }),
    );

    const problems = problemsOfNewMigrations(directory, "18.3.0");

    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain(
      '1809271000000-DropMonitorNote.ts drops the column "note" of "Monitor", and the release before runs on this schema - during a Helm rollout, and after a rollback - with what it had. Keep the column, nullable or with a default, and drop it in a later major version.',
    );
    expect(problems[0]).toContain("// contract: unused since");
  });

  test("passes it when the marker names a release one major version back", () => {
    add(
      "1809271000000-DropMonitorNote.ts",
      migration({
        comment: "// contract: unused since 17.0.0",
        up: ['ALTER TABLE "Monitor" DROP COLUMN "note"'],
        down: ['ALTER TABLE "Monitor" ADD "note" character varying(500)'],
      }),
    );

    expect(problemsOfNewMigrations(directory, "18.3.0")).toEqual([]);
  });

  test("fails it when a release of the major version before still uses what it drops", () => {
    add(
      "1809271000000-DropMonitorNote.ts",
      migration({
        comment:
          "/*\n * The notes went in 17.2.0.\n *\n * contract: unused since 17.2.0\n */",
        up: ['ALTER TABLE "Monitor" DROP COLUMN "note"'],
      }),
    );

    const problems = problemsOfNewMigrations(directory, "18.3.0");

    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain(
      "drops what is unused since 17.2.0, but it ships in 18.x (VERSION is 18.3.0)",
    );
    expect(problems[0]).toContain("Keep it until 19.x, and drop it then.");
  });
});

describe("what the release before cannot run on", () => {
  test("is a column, table or type up() drops, renames or changes", () => {
    expect(
      kindsOf(
        migration({
          up: [
            'ALTER TABLE "Monitor" DROP COLUMN "a", DROP COLUMN IF EXISTS "b"',
            'ALTER TABLE "public"."Probe" DROP "c"',
            'DROP TABLE "OldThing"',
            'DROP TABLE IF EXISTS "public"."One", "Two" CASCADE',
            'ALTER TABLE "Monitor" RENAME COLUMN "d" TO "e"',
            'ALTER TABLE "Monitor" RENAME "f" TO "g"',
            'ALTER TABLE "Incident" RENAME TO "Case"',
            'ALTER TABLE "Monitor" ALTER COLUMN "h" TYPE integer USING "h"::integer',
            'ALTER TABLE "Monitor" ALTER COLUMN "i" SET DATA TYPE bigint',
          ],
          down: [
            'ALTER TABLE "Monitor" ALTER COLUMN "i" TYPE integer',
            'ALTER TABLE "Monitor" ALTER COLUMN "h" TYPE character varying',
          ],
        }),
      ),
    ).toEqual([
      "drops a column Monitor.a",
      "drops a column Monitor.b",
      "drops a column Probe.c",
      "drops a table OldThing",
      "drops a table One",
      "drops a table Two",
      "renames a column Monitor.d",
      "renames a column Monitor.f",
      "renames a table Incident",
      "changes a column's type Monitor.h",
      "changes a column's type Monitor.i",
    ]);
  });

  test("is a column dropped and added back: what TypeORM writes for a new type or length, which empties it", () => {
    expect(
      kindsOf(
        migration({
          up: [
            'ALTER TABLE "Monitor" DROP COLUMN "note"',
            'ALTER TABLE "Monitor" ADD "note" text',
          ],
        }),
      ),
    ).toEqual(["recreates a column Monitor.note"]);
  });

  test("is a table a template fills in", () => {
    const source = [
      'const TABLES: Array<string> = ["Monitor"];',
      "export class X1809999990000 {",
      "  public async up(queryRunner: QueryRunner): Promise<void> {",
      "    for (const table of TABLES) {",
      '      await queryRunner.query(`ALTER TABLE "${table}" DROP COLUMN "note"`);',
      "    }",
      "  }",
      "  public async down(): Promise<void> {}",
      "}",
    ].join("\n");

    expect(kindsOf(source)).toEqual(["drops a column ${...}.note"]);
  });

  test("is not what down() does, what a comment says, nor what up() creates or adds first", () => {
    expect(
      kindsOf(
        migration({
          comment:
            '// The generator wrote ALTER TABLE "Monitor" DROP COLUMN "note"; it stays.',
          up: [
            'CREATE TABLE "Scratch" ("_id" uuid NOT NULL)',
            'ALTER TABLE "Scratch" DROP COLUMN "_id"',
            'DROP TABLE "Scratch"',
            'ALTER TABLE "Monitor" ADD COLUMN IF NOT EXISTS "draft" text',
            'ALTER TABLE "Monitor" ALTER COLUMN "draft" TYPE character varying(10)',
            'ALTER TABLE "Monitor" DROP COLUMN "draft"',
          ],
          down: [
            'ALTER TABLE "Monitor" DROP COLUMN "note"',
            'DROP TABLE "Monitor"',
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("is not a constraint, default or NOT NULL dropped, nor an index or constraint renamed", () => {
    expect(
      kindsOf(
        migration({
          up: [
            'ALTER TABLE "Monitor" DROP CONSTRAINT "FK_1"',
            'ALTER TABLE "Monitor" DROP CONSTRAINT IF EXISTS "FK_2"',
            'ALTER TABLE "Monitor" ALTER COLUMN "a" DROP DEFAULT',
            'ALTER TABLE "Monitor" ALTER COLUMN "a" DROP NOT NULL',
            'ALTER TABLE "Monitor" RENAME CONSTRAINT "FK_3" TO "FK_4"',
            'ALTER INDEX "IDX_1" RENAME TO "IDX_2"',
            'DROP INDEX "public"."IDX_3"',
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("is not a type the release before reads and writes as before: a longer character varying, text, or a uuid made text", () => {
    expect(
      kindsOf(
        migration({
          up: [
            'ALTER TABLE "Monitor" ALTER COLUMN "a" TYPE character varying(500)',
            'ALTER TABLE "Monitor" ALTER COLUMN "b" TYPE text',
            'ALTER TABLE "Monitor" ALTER COLUMN "c" TYPE text USING "c"::text',
            'ALTER TABLE "Monitor" ALTER COLUMN "d" TYPE character varying(255)',
          ],
          down: [
            'ALTER TABLE "Monitor" ALTER COLUMN "d" TYPE uuid USING "d"::uuid',
            'ALTER TABLE "Monitor" ALTER COLUMN "c" TYPE uuid USING "c"::uuid',
            'ALTER TABLE "Monitor" ALTER COLUMN "b" TYPE character varying(100)',
            'ALTER TABLE "Monitor" ALTER COLUMN "a" TYPE character varying(100)',
          ],
        }),
      ),
    ).toEqual([]);
  });

  test("is a type made shorter or other, or one down() does not say it changes from", () => {
    expect(
      kindsOf(
        migration({
          up: [
            'ALTER TABLE "Monitor" ALTER COLUMN "a" TYPE character varying(50)',
            'ALTER TABLE "Monitor" ALTER COLUMN "b" TYPE bigint',
            'ALTER TABLE "Monitor" ALTER COLUMN "c" TYPE text',
            'ALTER TABLE "Monitor" ALTER COLUMN "d" TYPE text USING lower("d")',
          ],
          down: [
            'ALTER TABLE "Monitor" ALTER COLUMN "d" TYPE character varying(100)',
            'ALTER TABLE "Monitor" ALTER COLUMN "b" TYPE integer',
            'ALTER TABLE "Monitor" ALTER COLUMN "a" TYPE character varying(100)',
          ],
        }),
      ),
    ).toEqual([
      "changes a column's type Monitor.a",
      "changes a column's type Monitor.b",
      "changes a column's type Monitor.c",
      "changes a column's type Monitor.d",
    ]);
  });
});

describe("a contract marker", () => {
  const dropping = (comment) => {
    return migration({
      comment: comment,
      up: ['ALTER TABLE "Monitor" DROP COLUMN "note"'],
    });
  };

  test("names the first release of the major version before, or earlier", () => {
    expect(
      contractProblemsOf(
        dropping("// contract: unused since 17.0.0"),
        "18.3.0",
      ),
    ).toEqual([]);
    expect(
      contractProblemsOf(
        dropping("// contract: unused since 16.4.2"),
        "18.0.0",
      ),
    ).toEqual([]);
    expect(
      contractProblemsOf(
        dropping("// contract: unused since 18.3.1"),
        "20.0.0",
      ),
    ).toEqual([]);
    expect(
      contractProblemsOf(
        dropping("// contract: unused since 18.3.1"),
        "19.9.9",
      ),
    ).toHaveLength(1);
    expect(
      contractProblemsOf(
        dropping("// contract: unused since 18.0.0"),
        "18.3.0",
      ),
    ).toHaveLength(1);
  });

  test("says which major version may drop what is unused since a release", () => {
    expect(firstMajorThatMayDrop("17.0.0")).toBe(18);
    expect(firstMajorThatMayDrop("17.2.0")).toBe(19);
    expect(firstMajorThatMayDrop("18.3.1")).toBe(20);
    expect(nextRelease("18.3.0")).toBe("18.3.1");
  });

  test("is read only from a comment, and written wrong it says so", () => {
    const inAString = migration({
      up: [
        'ALTER TABLE "Monitor" DROP COLUMN "note"',
        "SELECT 'contract: unused since 1.0.0'",
      ],
    });

    expect(contractProblemsOf(inAString, "18.3.0")).toHaveLength(1);
    expect(
      contractProblemsOf(
        dropping("// contract: unused since a while"),
        "18.3.0",
      )[0],
    ).toContain("reads like a contract marker but names no release");
    expect(
      contractProblemsOf(
        dropping(
          "// contract: unused since 16.0.0\n// contract: unused since 17.0.0",
        ),
        "18.3.0",
      )[0],
    ).toContain("has contract markers that name 16.0.0 and 17.0.0");
  });
});

describe("whether a release runs on what a migration leaves", () => {
  test("is yes for a migration that breaks nothing", () => {
    expect(
      whyItBreaks(
        migration({ up: ['ALTER TABLE "Monitor" ADD "note" text'] }),
        "18.2.0",
      ),
    ).toBeNull();
  });

  test("is no, for a release older than its marker, for one that drops what it used", () => {
    const marked = migration({
      comment: "// contract: unused since 18.3.1",
      up: ['ALTER TABLE "Monitor" DROP COLUMN "note"'],
    });

    expect(whyItBreaks(marked, "18.3.0")).toBe(
      "it drops what OneUptime has not used since 18.3.1, and 18.3.0 is older",
    );
    expect(whyItBreaks(marked, "18.3.1")).toBeNull();
    expect(whyItBreaks(marked, "19.0.0")).toBeNull();
  });

  test("is no, for any release, for one that broke the rule before there was one", () => {
    expect(
      whyItBreaks(
        fs.readFileSync(
          path.join(
            MIGRATIONS,
            "1809185210000-DropIncidentTemplateOwnerNotifiedFlag.ts",
          ),
          "utf8",
        ),
        "17.0.0",
      ),
    ).toBe(
      'it drops the column "isOwnerNotified" of "IncidentTemplateOwnerTeam"',
    );
  });
});
