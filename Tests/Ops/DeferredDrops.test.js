"use strict";

/**
 * npm run generate-postgres-migration leaves out the drop of a column the
 * release before still uses, and records it for a later major version in
 * Scripts/Postgres/DeferredDrops.json; the schema drift check accepts what
 * that file lists; --contract writes the drops whose major version has come
 * (#12888, Docs/migrations/README.md, "The release before keeps working").
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const {
  isNpmInstallStep,
  stepCommand,
  stepWorkingDirectory,
} = require("./Utils/WorkflowStep");
const {
  REGISTRY,
  readRegistry,
  writeRegistry,
  queryStatementsOf,
  deferDrops,
  driftOf,
  runDriftCheck,
} = require("../../Scripts/Postgres/DeferredDrops");
const { run } = require("../../Scripts/Postgres/GenerateMigration");
const {
  contractProblemsOf,
  readMigration,
} = require("../../Scripts/Postgres/MigrationContract");

const REPO_ROOT = path.resolve(__dirname, "..", "..");

// A migration as TypeORM's migration:generate writes one.
const generated = (up, down) => {
  const query = (statement) => {
    return `        await queryRunner.query(\`${statement}\`);`;
  };

  return [
    'import { MigrationInterface, QueryRunner } from "typeorm";',
    "",
    "export class MigrationName1809999990000 implements MigrationInterface {",
    "    name = 'MigrationName1809999990000'",
    "",
    "    public async up(queryRunner: QueryRunner): Promise<void> {",
    up.map(query).join("\n"),
    "    }",
    "",
    "    public async down(queryRunner: QueryRunner): Promise<void> {",
    down.map(query).join("\n"),
    "    }",
    "",
    "}",
    "",
  ].join("\n");
};

// What TypeORM writes when Monitor.note (indexed) and Monitor.ownerId (a
// required relation) come off the model, Monitor.summary comes on, and
// Probe.size turns from integer to bigint.
const DROP_NOTE_INDEX = 'DROP INDEX "public"."IDX_note"';
const DROP_OWNER_KEY = 'ALTER TABLE "Monitor" DROP CONSTRAINT "FK_owner"';
const DROP_NOTE = 'ALTER TABLE "Monitor" DROP COLUMN "note"';
const DROP_OWNER = 'ALTER TABLE "Monitor" DROP COLUMN "ownerId"';
const ADD_SUMMARY =
  'ALTER TABLE "Monitor" ADD "summary" character varying(500)';
const NOTE_BACK = 'ALTER TABLE "Monitor" ADD "note" character varying(500)';
const NOTE_INDEX_BACK = 'CREATE INDEX "IDX_note" ON "Monitor" ("note") ';
const OWNER_BACK = 'ALTER TABLE "Monitor" ADD "ownerId" uuid NOT NULL';
const OWNER_KEY_BACK =
  'ALTER TABLE "Monitor" ADD CONSTRAINT "FK_owner" FOREIGN KEY ("ownerId") REFERENCES "User"("_id") ON DELETE CASCADE ON UPDATE NO ACTION';

const MODEL_CHANGE = generated(
  [
    DROP_NOTE_INDEX,
    DROP_OWNER_KEY,
    DROP_NOTE,
    DROP_OWNER,
    ADD_SUMMARY,
    'ALTER TABLE "Probe" DROP COLUMN "size"',
    'ALTER TABLE "Probe" ADD "size" bigint NOT NULL DEFAULT 0',
  ],
  [
    'ALTER TABLE "Probe" DROP COLUMN "size"',
    'ALTER TABLE "Probe" ADD "size" integer NOT NULL DEFAULT 0',
    'ALTER TABLE "Monitor" DROP COLUMN "summary"',
    OWNER_BACK,
    NOTE_BACK,
    OWNER_KEY_BACK,
    NOTE_INDEX_BACK,
  ],
);

const NOTE_ENTRY = {
  table: "Monitor",
  column: "note",
  unusedSince: "18.3.1",
  up: [DROP_NOTE_INDEX, DROP_NOTE],
  down: [NOTE_BACK, NOTE_INDEX_BACK.trim()],
};

const OWNER_ENTRY = {
  table: "Monitor",
  column: "ownerId",
  unusedSince: "18.3.1",
  up: [DROP_OWNER_KEY, DROP_OWNER],
  down: [OWNER_BACK, OWNER_KEY_BACK],
};

const strip = (entry) => {
  return {
    table: entry.table,
    column: entry.column,
    unusedSince: entry.unusedSince,
    up: entry.up,
    down: entry.down,
  };
};

describe("a generated migration, less the drops the release before needs", () => {
  test("leaves out each column drop with its index and key, and records them", () => {
    const result = deferDrops(
      MODEL_CHANGE,
      { drops: [] },
      { version: "18.3.0", contract: false },
    );
    const read = queryStatementsOf(result.source);

    expect(result.registry.drops).toEqual([NOTE_ENTRY, OWNER_ENTRY]);
    expect(result.deferred.map(strip)).toEqual([NOTE_ENTRY, OWNER_ENTRY]);
    expect(read.up).toEqual([
      ADD_SUMMARY,
      'ALTER TABLE "Probe" DROP COLUMN "size"',
      'ALTER TABLE "Probe" ADD "size" bigint NOT NULL DEFAULT 0',
      'ALTER TABLE "Monitor" ALTER COLUMN "ownerId" DROP NOT NULL',
    ]);
    expect(read.down).toEqual([
      'ALTER TABLE "Monitor" ALTER COLUMN "ownerId" SET NOT NULL',
      'ALTER TABLE "Probe" DROP COLUMN "size"',
      'ALTER TABLE "Probe" ADD "size" integer NOT NULL DEFAULT 0',
      'ALTER TABLE "Monitor" DROP COLUMN "summary"',
    ]);
  });

  test("makes nullable only a NOT NULL column with no default: the release's inserts leave it out", () => {
    const result = deferDrops(
      MODEL_CHANGE,
      { drops: [] },
      { version: "18.3.0", contract: false },
    );

    expect(
      result.deferred.map((entry) => {
        return [entry.column, entry.madeNullable];
      }),
    ).toEqual([
      ["note", false],
      ["ownerId", true],
    ]);
  });

  test("keeps a column TypeORM drops and adds back, which the check of migrations then fails", () => {
    const result = deferDrops(
      MODEL_CHANGE,
      { drops: [] },
      { version: "18.3.0", contract: false },
    );
    const problems = contractProblemsOf(result.source, "18.3.0");

    expect(problems).toHaveLength(1);
    expect(problems[0]).toContain(
      'drops the column "size" of "Probe" and adds it back, which empties it',
    );
    expect(problems[0]).toContain(
      "Change its type in place (ALTER COLUMN ... TYPE) where the release before reads and writes the new type",
    );
  });

  test("leaves out again a drop it recorded, and writes nothing when nothing else changed", () => {
    const registry = { drops: [NOTE_ENTRY, OWNER_ENTRY] };
    const result = deferDrops(
      generated(
        [DROP_NOTE_INDEX, DROP_OWNER_KEY, DROP_NOTE, DROP_OWNER],
        [
          'ALTER TABLE "Monitor" ADD "ownerId" uuid',
          NOTE_BACK,
          OWNER_KEY_BACK,
          NOTE_INDEX_BACK,
        ],
      ),
      registry,
      { version: "18.4.0", contract: false },
    );

    expect(result.source).toBeNull();
    expect(result.deferred).toEqual([]);
    expect(
      result.stillDeferred.map((entry) => {
        return entry.column;
      }),
    ).toEqual(["note", "ownerId"]);
    expect(
      result.registry.drops.map((entry) => {
        return [entry.column, entry.unusedSince];
      }),
    ).toEqual([
      ["note", "18.3.1"],
      ["ownerId", "18.3.1"],
    ]);
  });
});

describe("--contract", () => {
  const LATER = generated(
    [DROP_NOTE_INDEX, DROP_NOTE],
    [NOTE_BACK, NOTE_INDEX_BACK],
  );

  test("leaves a drop out until its major version has come", () => {
    const result = deferDrops(
      LATER,
      { drops: [NOTE_ENTRY] },
      { version: "19.4.0", contract: true },
    );

    expect(result.source).toBeNull();
    expect(result.waiting.map(strip)).toEqual([NOTE_ENTRY]);
    expect(result.registry.drops).toEqual([NOTE_ENTRY]);
  });

  test("then writes it, marked, and takes it off the file", () => {
    const result = deferDrops(
      LATER,
      { drops: [NOTE_ENTRY] },
      { version: "20.0.0", contract: true },
    );
    const read = queryStatementsOf(result.source);

    expect(readMigration(result.source).marker).toBe("18.3.1");
    expect(read.up).toEqual([DROP_NOTE_INDEX, DROP_NOTE]);
    expect(read.down).toEqual([NOTE_BACK, NOTE_INDEX_BACK.trim()]);
    expect(result.registry.drops).toEqual([]);
    expect(contractProblemsOf(result.source, "20.0.0")).toEqual([]);
    expect(contractProblemsOf(result.source, "19.9.0")).toHaveLength(1);
  });
});

describe("the schema drift check", () => {
  // What `typeorm migration:generate --check` prints, colours and all.
  const checkOutput = (up) => {
    return `\u001b[33mUnexpected changes in database schema were found in check mode:\n\n\u001b[37m${generated(up, [])}\u001b[39m\u001b[39m\n`;
  };

  test("accepts the drops the file lists, and fails on anything else", () => {
    const registry = { drops: [NOTE_ENTRY] };

    expect(
      driftOf(checkOutput([DROP_NOTE_INDEX, DROP_NOTE]), registry),
    ).toEqual({
      remaining: [],
      kept: [NOTE_ENTRY],
      stale: [],
    });
    expect(
      driftOf(checkOutput([DROP_NOTE_INDEX, DROP_NOTE, ADD_SUMMARY]), registry)
        .remaining,
    ).toEqual([ADD_SUMMARY]);
  });

  test("fails on a drop the file lists that the schema no longer has to make", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "deferred-drops-"));
    const file = path.join(directory, "DeferredDrops.json");
    const lines = [];

    try {
      writeRegistry({ drops: [NOTE_ENTRY] }, file);

      expect(
        runDriftCheck(
          "No changes in database schema were found\n",
          file,
          (line) => {
            lines.push(line);
          },
        ),
      ).toBe(2);
      expect(lines.join("\n")).toContain(
        "Scripts/Postgres/DeferredDrops.json lists drops the schema no longer has to make",
      );
      expect(lines.join("\n")).toContain('"Monitor"."note"');
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("says which drops it left for later, and when they may go", () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "deferred-drops-"));
    const file = path.join(directory, "DeferredDrops.json");
    const lines = [];

    try {
      writeRegistry({ drops: [NOTE_ENTRY] }, file);

      expect(
        runDriftCheck(
          checkOutput([DROP_NOTE_INDEX, DROP_NOTE]),
          file,
          (line) => {
            lines.push(line);
          },
        ),
      ).toBe(0);
      expect(lines).toEqual([
        "Left for a later major version, because the release before still uses them (Scripts/Postgres/DeferredDrops.json):",
        '  "Monitor"."note": unused since 18.3.1, so 20.x may drop it',
      ]);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });

  test("runs as CheckSchemaDrift.sh runs it, on the file in the repository", () => {
    const drift = spawnSync(
      process.execPath,
      [path.join(REPO_ROOT, "Scripts/Postgres/DeferredDrops.js"), "--drift"],
      { input: checkOutput([ADD_SUMMARY]), encoding: "utf8" },
    );
    const none = spawnSync(
      process.execPath,
      [path.join(REPO_ROOT, "Scripts/Postgres/DeferredDrops.js"), "--drift"],
      { input: "No changes in database schema were found\n", encoding: "utf8" },
    );

    expect([drift.status, drift.stdout]).toEqual([1, `${ADD_SUMMARY}\n`]);
    expect([none.status, none.stdout]).toEqual([0, ""]);
  });

  test("reads a file in the repository that holds only drops it can make", () => {
    const registry = readRegistry(REGISTRY);

    expect(Array.isArray(registry.drops)).toBe(true);
    expect(() => {
      return readRegistry(path.join(REPO_ROOT, "package.json"));
    }).toThrow('has no "drops" list');
  });
});

describe("npm run generate-postgres-migration", () => {
  let directory;
  let registryFile;
  let lines;

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "generate-migration-"));
    registryFile = path.join(directory, "DeferredDrops.json");
    writeRegistry({ drops: [] }, registryFile);
    fs.mkdirSync(path.join(directory, "SchemaMigrations"));
    lines = [];
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  // TypeORM's CLI, writing `source` as migration:generate does.
  const typeOrmWriting = (source, calls) => {
    return (args) => {
      calls.push(args);

      if (source !== null) {
        fs.writeFileSync(
          path.join(
            directory,
            "SchemaMigrations",
            "1809999990000-MigrationName.ts",
          ),
          source,
        );
      }

      return 0;
    };
  };

  const generate = (argv, source, calls) => {
    return run(argv, {
      runTypeOrm: typeOrmWriting(source, calls || []),
      registry: registryFile,
      version: "18.3.0",
      log: (line) => {
        lines.push(line);
      },
    });
  };

  const ARGS = [
    "migration:generate",
    "SchemaMigrations/MigrationName",
    "-d",
    "./DataSource.ts",
  ];

  test("passes TypeORM its arguments, and rewrites the migration it wrote", () => {
    const calls = [];
    const argv = ARGS.slice();

    argv[1] = path.join(directory, "SchemaMigrations", "MigrationName");

    expect(generate(argv.concat(["--contract"]), MODEL_CHANGE, calls)).toBe(0);
    expect(calls).toEqual([argv]);

    const written = fs.readFileSync(
      path.join(
        directory,
        "SchemaMigrations",
        "1809999990000-MigrationName.ts",
      ),
      "utf8",
    );

    expect(queryStatementsOf(written).up[0]).toBe(ADD_SUMMARY);
    expect(readRegistry(registryFile).drops).toEqual([NOTE_ENTRY, OWNER_ENTRY]);
    expect(lines.join("\n")).toContain(
      'Left out: the drop of "Monitor"."note", which the release before still reads and writes.',
    );
    expect(lines.join("\n")).toContain(
      "unused since 18.3.1, so 20.x may drop it",
    );
    expect(lines.join("\n")).toContain(
      '"Monitor"."ownerId" is NOT NULL with no default, and this release\'s inserts leave it out: the migration makes it nullable.',
    );
    expect(lines.join("\n")).toContain(
      '"Monitor" gets "summary", and keeps "note", "ownerId" for the release before. If a new column takes over from an old one, copy the values over',
    );
    expect(lines.join("\n")).toContain(
      '1809999990000-MigrationName.ts: it drops the column "size" of "Probe" and adds it back, which empties it, and the release before runs on this schema',
    );
  });

  test("removes a migration that only drops what the release before needs", () => {
    const argv = ARGS.slice();

    argv[1] = path.join(directory, "SchemaMigrations", "MigrationName");

    expect(
      generate(
        argv,
        generated([DROP_NOTE_INDEX, DROP_NOTE], [NOTE_BACK, NOTE_INDEX_BACK]),
      ),
    ).toBe(0);
    expect(fs.readdirSync(path.join(directory, "SchemaMigrations"))).toEqual(
      [],
    );
    expect(readRegistry(registryFile).drops).toEqual([NOTE_ENTRY]);
  });

  test("stops where TypeORM stops, and leaves a dry run alone", () => {
    const argv = ARGS.slice();

    argv[1] = path.join(directory, "SchemaMigrations", "MigrationName");

    expect(
      run(argv, {
        runTypeOrm: () => {
          return 1;
        },
        registry: registryFile,
        version: "18.3.0",
        log: () => {},
      }),
    ).toBe(1);
    expect(generate(argv.concat(["--dryrun"]), null)).toBe(0);
    expect(readRegistry(registryFile).drops).toEqual([]);
  });
});

describe("TypeORM, as the generator runs it", () => {
  test("writes no column rename: it drops the old column and adds the new one", async () => {
    const schemaBuilder = path.join(
      path.dirname(require.resolve("typeorm", { paths: [REPO_ROOT] })),
      "schema-builder",
      "RdbmsSchemaBuilder.js",
    );
    const { RdbmsSchemaBuilder } = require(schemaBuilder);
    const original = RdbmsSchemaBuilder.prototype.renameColumns;
    const renamed = [];

    // A table whose one column has another name in its model.
    const builder = Object.create(RdbmsSchemaBuilder.prototype);
    const column = {
      name: "note",
      type: "text",
      isNullable: true,
      isUnique: false,
    };

    column.clone = () => {
      return Object.assign({}, column);
    };
    builder.queryRunner = {
      loadedTables: [
        { tablePath: "Monitor", name: "Monitor", columns: [column] },
      ],
      renameColumn: async (table, from, to) => {
        renamed.push(`${from.name} -> ${to.name}`);
      },
    };
    builder.connection = {
      entityMetadatas: [
        {
          synchronize: true,
          tableType: "regular",
          tablePath: "Monitor",
          columns: [
            {
              databaseName: "notes",
              type: "text",
              isNullable: true,
              isVirtualProperty: false,
            },
          ],
        },
      ],
      driver: {
        normalizeType: (meta) => {
          return meta.type;
        },
        normalizeIsUnique: () => {
          return false;
        },
      },
      logger: { logSchemaBuild: () => {} },
    };
    builder.getTablePath = (target) => {
      return target.tablePath;
    };

    await original.call(builder);
    expect(renamed).toEqual(["note -> notes"]);

    require("../../Scripts/Postgres/TypeOrmWithoutRenames");
    await RdbmsSchemaBuilder.prototype.renameColumns.call(builder);
    expect(renamed).toEqual(["note -> notes"]);
  });

  /*
   * The generator, and TypeOrmWithoutRenames.js, run the repository's
   * typeorm, as the test above does. Ops Config Test, which runs this suite
   * on every pull request, did not install the repository's dependencies:
   * there the test above failed on "Cannot resolve module 'typeorm'", while
   * it passed in any checkout with the root's npm install done.
   */
  test("Ops Config Test installs the repository's dependencies, typeorm among them, before its jest step", () => {
    const steps = yaml.load(
      fs.readFileSync(
        path.join(REPO_ROOT, ".github", "workflows", "test.ops.yaml"),
        "utf8",
      ),
    ).jobs.test.steps;
    const jest = steps.findIndex((step) => {
      return stepCommand(step) === "cd Tests/Ops && npm run test";
    });
    const install = steps.findIndex((step) => {
      return isNpmInstallStep(step) && stepWorkingDirectory(step) === "";
    });
    const root = JSON.parse(
      fs.readFileSync(path.join(REPO_ROOT, "package.json"), "utf8"),
    );

    expect(jest).toBeGreaterThan(-1);
    expect(install).toBeGreaterThan(-1);
    expect(install).toBeLessThan(jest);
    expect(
      Object.keys({ ...root.dependencies, ...root.devDependencies }),
    ).toContain("typeorm");
  });
});
