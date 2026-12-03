import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DefaultNamingStrategy, getMetadataArgsStorage } from "typeorm";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import InventoryItem from "../../../../Models/DatabaseModels/InventoryItem";
import InventoryItemRelationship from "../../../../Models/DatabaseModels/InventoryItemRelationship";

/*
 * The TelemetryEntity -> InventoryItem table rename is the one migration in
 * this change that cannot be generated, and the one that is dangerous to get
 * wrong in a way nothing notices:
 *
 *   - Postgres does not rename a table's indexes and constraints along with
 *     the table. They keep names derived from the old table name, while
 *     TypeORM starts expecting names derived from the new one. The tables and
 *     the data are fine; the Schema Drift CI job is what fails, and only after
 *     the fact.
 *   - A missed index is invisible locally and only shows up as drift.
 *   - A DROP+CREATE instead of a RENAME loses every row, silently, on deploy.
 *
 * So rather than restating the hashes the migration already contains, this
 * derives them from TypeORM's own naming strategy and from the models'
 * declared indexes, and checks the migration against that. If TypeORM ever
 * changes how it names things, or someone adds an index to either model
 * without extending the migration, this fails.
 */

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
  "1786800000000-RenameTelemetryEntityToInventoryItem.ts",
);

const MIGRATIONS_INDEX_PATH: string = path.join(
  path.dirname(MIGRATION_PATH),
  "Index.ts",
);

const MIGRATION_SOURCE: string = fs.readFileSync(MIGRATION_PATH, "utf8");

/*
 * What TypeORM's metadata storage keys entities by: the class itself. Only
 * ever compared by identity against `index.target`, so `unknown` states the
 * requirement exactly — and avoids `Function`/`object`, both of which this
 * repo's eslint config bans.
 */
type ModelClass = unknown;

const namingStrategy: DefaultNamingStrategy = new DefaultNamingStrategy();

interface TableRename {
  oldTable: string;
  newTable: string;
  modelType: ModelClass;
}

const TABLES: Array<TableRename> = [
  {
    oldTable: "TelemetryEntity",
    newTable: "InventoryItem",
    modelType: InventoryItem,
  },
  {
    oldTable: "TelemetryEntityRelationship",
    newTable: "InventoryItemRelationship",
    modelType: InventoryItemRelationship,
  },
];

/**
 * The relation columns that carried a foreign key WHEN THE RENAME RAN. Both
 * tables had exactly the standard trio then. `archivedByUserId` is absent on
 * purpose: it is added by a later migration, so the rename had nothing to
 * rename for it.
 */
const FOREIGN_KEY_COLUMNS: Array<Array<string>> = [
  ["projectId"],
  ["createdByUserId"],
  ["deletedByUserId"],
];

interface DeclaredIndex {
  columns: Array<string>;
  /*
   * The name the model pins with `@Index("NAME", [...])`, when it pins one.
   *
   * Only TypeORM's derived names contain the table name and so had to be
   * renamed. A pinned name reads the same before and after the rename, so the
   * rename has nothing to do for it - and must not claim to, or it would try
   * to rename a name that never existed.
   */
  name: string | undefined;
  /*
   * A partial index's condition (`@Index([...], { where })`). TypeORM hashes
   * it into the derived name along with the table and the columns, so the
   * names below are derived with it, as TypeORM derives them.
   */
  where: string | undefined;
}

type DeclaredIndexesFunction = (modelType: ModelClass) => Array<DeclaredIndex>;

/*
 * The indexes a model actually declares, read out of TypeORM's decorator
 * metadata rather than out of a list written here. Class-level
 * `@Index([...])` carries its columns; a column-level `@Index()` records the
 * property it decorates instead.
 */
const getDeclaredIndexes: DeclaredIndexesFunction = (
  modelType: ModelClass,
): Array<DeclaredIndex> => {
  return getMetadataArgsStorage()
    .indices.filter((index: IndexMetadataArgs): boolean => {
      return index.target === modelType;
    })
    .map((index: IndexMetadataArgs): DeclaredIndex => {
      const columns: Array<string> = Array.isArray(index.columns)
        ? (index.columns as Array<string>)
        : [String((index as { propertyName?: string }).propertyName)];

      return { columns: columns, name: index.name, where: index.where };
    });
};

type NamePairsFunction = (source: string) => Array<[string, string]>;

/** Every `{ from: "...", to: "..." }` pair declared in the migration. */
const getRenamePairs: NamePairsFunction = (
  source: string,
): Array<[string, string]> => {
  const pairs: Array<[string, string]> = [];
  const pattern: RegExp = /\{\s*from:\s*"([^"]+)",\s*to:\s*"([^"]+)",?\s*\}/g;

  let match: RegExpExecArray | null = pattern.exec(source);

  while (match) {
    pairs.push([match[1]!, match[2]!]);
    match = pattern.exec(source);
  }

  return pairs;
};

const RENAME_PAIRS: Array<[string, string]> = getRenamePairs(MIGRATION_SOURCE);

const MIGRATION_TIMESTAMP: number = 1786800000000;

/*
 * Indexes on these tables created by a LATER migration.
 *
 * The rename could not have renamed them — they did not exist when it ran —
 * but the models declare them today, so deriving the expected set purely from
 * the model would demand a rename pair for an index that had not been created
 * yet. Read out of the migration directory rather than hand-listed, so a
 * future migration adding an index does not require editing this test.
 */
/** The source of every migration that runs after the rename. */
function getMigrationSourcesAfterTheRename(): Array<string> {
  const directory: string = path.dirname(MIGRATION_PATH);
  const sources: Array<string> = [];

  for (const file of fs.readdirSync(directory)) {
    const timestamp: number = Number(file.split("-")[0]);

    if (!Number.isFinite(timestamp) || timestamp <= MIGRATION_TIMESTAMP) {
      continue;
    }

    sources.push(fs.readFileSync(path.join(directory, file), "utf8"));
  }

  return sources;
}

const MIGRATIONS_AFTER_THE_RENAME: Array<string> =
  getMigrationSourcesAfterTheRename();

function getIndexesCreatedAfterTheRename(): Set<string> {
  const created: Set<string> = new Set<string>();

  for (const source of MIGRATIONS_AFTER_THE_RENAME) {
    for (const table of ["InventoryItem", "InventoryItemRelationship"]) {
      /*
       * `IF NOT EXISTS` is allowed for: a migration that has to be safe to
       * re-run still creates the index, and skipping it here would demand a
       * rename pair for an index that did not exist when the rename ran.
       */
      const pattern: RegExp = new RegExp(
        `CREATE (?:UNIQUE )?INDEX (?:IF NOT EXISTS )?"(IDX_[a-f0-9]+)" ON "${table}"`,
        "g",
      );

      let match: RegExpExecArray | null = pattern.exec(source);

      while (match) {
        created.add(match[1]!);
        match = pattern.exec(source);
      }
    }
  }

  return created;
}

const INDEXES_ADDED_LATER: Set<string> = getIndexesCreatedAfterTheRename();

/*
 * Indexes a LATER migration drops, in its up() (its down() builds them
 * again): the rename renamed them - they existed when it ran - but the
 * models no longer declare them, as #12209 dropped InventoryItem's and
 * InventoryItemRelationship's indexes that a longer one leads with.
 */
function getIndexesDroppedAfterTheRename(): Set<string> {
  const dropped: Set<string> = new Set<string>();
  const pattern: RegExp =
    /DROP INDEX (?:CONCURRENTLY )?(?:IF EXISTS )?(?:"public"\.)?"(IDX_[a-f0-9]+)"/g;

  for (const source of MIGRATIONS_AFTER_THE_RENAME) {
    const down: number = source.indexOf("public async down(");
    const up: string = down === -1 ? source : source.slice(0, down);

    for (const match of up.matchAll(pattern)) {
      dropped.add(match[1]!);
    }
  }

  return dropped;
}

const INDEXES_DROPPED_LATER: Set<string> = getIndexesDroppedAfterTheRename();

type PinnedIndexCreatedFunction = (indexName: string) => boolean;

/*
 * Whether some migration after the rename creates the index a model pins by
 * name. Matched by the name appearing anywhere in that migration rather than
 * by a CREATE INDEX pattern: a pinned name is normally held in an exported
 * constant and interpolated into the statement, so the statement itself
 * carries `${THE_CONSTANT}` and only the declaration carries the literal.
 */
const isPinnedIndexCreatedAfterTheRename: PinnedIndexCreatedFunction = (
  indexName: string,
): boolean => {
  return MIGRATIONS_AFTER_THE_RENAME.some((source: string): boolean => {
    return source.includes(indexName);
  });
};

type PairMapFunction = (prefix: string) => Map<string, string>;

const pairsWithPrefix: PairMapFunction = (
  prefix: string,
): Map<string, string> => {
  return new Map<string, string>(
    RENAME_PAIRS.filter((pair: [string, string]): boolean => {
      return pair[0].startsWith(prefix);
    }),
  );
};

describe("the migration file is where the test expects it", () => {
  test("reads", () => {
    expect(fs.existsSync(MIGRATION_PATH)).toBe(true);
    expect(MIGRATION_SOURCE.length).toBeGreaterThan(0);
  });

  test("it declares rename pairs at all", () => {
    // Everything below would pass vacuously against an empty list.
    expect(RENAME_PAIRS.length).toBeGreaterThan(0);
  });
});

describe("the data survives", () => {
  test("the tables are renamed, not recreated", () => {
    /*
     * The whole reason this migration is hand-written: a generator emits
     * DROP + CREATE for a rename, which would discard every row.
     */
    expect(MIGRATION_SOURCE).toContain(
      'ALTER TABLE "TelemetryEntity" RENAME TO "InventoryItem"',
    );
    expect(MIGRATION_SOURCE).toContain(
      'ALTER TABLE "TelemetryEntityRelationship" RENAME TO "InventoryItemRelationship"',
    );
  });

  test("nothing is dropped or created", () => {
    expect(MIGRATION_SOURCE).not.toContain("DROP TABLE");
    expect(MIGRATION_SOURCE).not.toContain("CREATE TABLE");
    expect(MIGRATION_SOURCE).not.toContain("DROP INDEX");
    expect(MIGRATION_SOURCE).not.toContain("DROP COLUMN");
    // Renaming rather than re-adding is what preserves the backing data.
    expect(MIGRATION_SOURCE).not.toContain("DROP CONSTRAINT");
  });
});

describe("index names match TypeORM's naming strategy", () => {
  for (const table of TABLES) {
    const declared: Array<DeclaredIndex> = getDeclaredIndexes(table.modelType);

    test(`${table.newTable} declares indexes to rename`, () => {
      expect(declared.length).toBeGreaterThan(0);
    });

    for (const index of declared) {
      const columns: Array<string> = index.columns;
      const pinnedName: string | undefined = index.name;

      if (pinnedName) {
        /*
         * A pinned name carries no table name, so the rename had nothing to
         * change and must not claim otherwise. What still has to hold is that
         * a migration creates it - otherwise the model declares an index that
         * only ever exists on a schema the builder synchronizes, and these are
         * declared `synchronize: false` precisely so it does not.
         */
        test(`${table.newTable} (${columns.join(", ")}) is pinned by name, so the rename leaves it alone`, () => {
          const indexPairs: Map<string, string> = pairsWithPrefix("IDX_");

          expect(indexPairs.has(pinnedName)).toBe(false);
          expect(Array.from(indexPairs.values())).not.toContain(pinnedName);
          expect(isPinnedIndexCreatedAfterTheRename(pinnedName)).toBe(true);
        });
        continue;
      }

      const oldName: string = namingStrategy.indexName(
        table.oldTable,
        columns,
        index.where,
      );
      const newName: string = namingStrategy.indexName(
        table.newTable,
        columns,
        index.where,
      );

      test(`${table.newTable} (${columns.join(", ")}) is renamed or created later`, () => {
        const indexPairs: Map<string, string> = pairsWithPrefix("IDX_");

        if (INDEXES_ADDED_LATER.has(newName)) {
          // Created after the rename, so there is nothing for it to rename.
          expect(indexPairs.has(oldName)).toBe(false);
          return;
        }

        expect(indexPairs.has(oldName)).toBe(true);
        expect(indexPairs.get(oldName)).toBe(newName);
      });
    }
  }

  test("no index rename pair is left over", () => {
    /*
     * A pair for an index that no longer exists would fail at deploy time
     * with "relation does not exist", taking the whole migration with it.
     */
    const expected: Set<string> = new Set<string>();

    for (const table of TABLES) {
      for (const index of getDeclaredIndexes(table.modelType)) {
        if (index.name) {
          // Pinned name: table-independent, so the rename never touched it.
          continue;
        }

        if (
          INDEXES_ADDED_LATER.has(
            namingStrategy.indexName(
              table.newTable,
              index.columns,
              index.where,
            ),
          )
        ) {
          continue;
        }

        expected.add(
          namingStrategy.indexName(table.oldTable, index.columns, index.where),
        );
      }
    }

    // Renamed, then dropped by a later migration: it existed when the rename ran.
    for (const [oldName, newName] of pairsWithPrefix("IDX_")) {
      if (INDEXES_DROPPED_LATER.has(newName)) {
        expected.add(oldName);
      }
    }

    for (const oldName of pairsWithPrefix("IDX_").keys()) {
      expect(expected.has(oldName)).toBe(true);
    }

    expect(pairsWithPrefix("IDX_").size).toBe(expected.size);
  });
});

describe("foreign key names match TypeORM's naming strategy", () => {
  for (const table of TABLES) {
    for (const columns of FOREIGN_KEY_COLUMNS) {
      const oldName: string = namingStrategy.foreignKeyName(
        table.oldTable,
        columns,
      );
      const newName: string = namingStrategy.foreignKeyName(
        table.newTable,
        columns,
      );

      test(`${table.newTable} FK (${columns.join(", ")}) is renamed`, () => {
        const fkPairs: Map<string, string> = pairsWithPrefix("FK_");

        expect(fkPairs.has(oldName)).toBe(true);
        expect(fkPairs.get(oldName)).toBe(newName);
      });
    }
  }

  test("there is exactly one FK rename per relation column per table", () => {
    expect(pairsWithPrefix("FK_").size).toBe(
      TABLES.length * FOREIGN_KEY_COLUMNS.length,
    );
  });
});

describe("primary keys", () => {
  test("both are renamed to match their table", () => {
    const pkPairs: Map<string, string> = pairsWithPrefix("PK_");

    expect(pkPairs.get("PK_TelemetryEntity")).toBe("PK_InventoryItem");
    expect(pkPairs.get("PK_TelemetryEntityRelationship")).toBe(
      "PK_InventoryItemRelationship",
    );
  });
});

describe("names are internally consistent", () => {
  test("no old name is reused as a new name, or vice versa", () => {
    /*
     * A collision would make the rename order load-bearing and could produce
     * a duplicate-name error halfway through.
     */
    const olds: Set<string> = new Set<string>(
      RENAME_PAIRS.map((pair: [string, string]): string => {
        return pair[0];
      }),
    );
    const news: Set<string> = new Set<string>(
      RENAME_PAIRS.map((pair: [string, string]): string => {
        return pair[1];
      }),
    );

    expect(olds.size).toBe(RENAME_PAIRS.length);
    expect(news.size).toBe(RENAME_PAIRS.length);

    for (const name of news) {
      expect(olds.has(name)).toBe(false);
    }
  });

  test("every new name fits Postgres's 63-byte identifier limit", () => {
    // Past 63 bytes Postgres truncates silently, which would produce drift.
    for (const [, newName] of RENAME_PAIRS) {
      expect(Buffer.byteLength(newName, "utf8")).toBeLessThanOrEqual(63);
    }
  });
});

describe("the migration is reversible", () => {
  test("down() reverses the table renames", () => {
    const down: string = MIGRATION_SOURCE.slice(
      MIGRATION_SOURCE.indexOf("public async down"),
    );

    expect(down).toContain(
      'ALTER TABLE "InventoryItem" RENAME TO "TelemetryEntity"',
    );
    expect(down).toContain(
      'ALTER TABLE "InventoryItemRelationship" RENAME TO "TelemetryEntityRelationship"',
    );
  });

  test("down() reverses every index and constraint rename", () => {
    /*
     * The helpers take a `reverse` flag rather than duplicating the pair
     * lists, so this checks that down() actually passes it — the mistake
     * would otherwise be a down() that renames everything the same way twice.
     */
    const down: string = MIGRATION_SOURCE.slice(
      MIGRATION_SOURCE.indexOf("public async down"),
    );
    const up: string = MIGRATION_SOURCE.slice(
      MIGRATION_SOURCE.indexOf("public async up"),
      MIGRATION_SOURCE.indexOf("public async down"),
    );

    expect(up).toContain("false,");
    expect(up).not.toContain("true,");
    expect(down).toContain("true,");
    expect(down).not.toContain("false,");
  });
});

describe("the migration runs at all", () => {
  test("it is registered, or nothing executes it on startup", () => {
    const index: string = fs.readFileSync(MIGRATIONS_INDEX_PATH, "utf8");

    expect(index).toContain(
      'from "./1786800000000-RenameTelemetryEntityToInventoryItem"',
    );
    expect(index).toContain(
      "RenameTelemetryEntityToInventoryItem1786800000000,",
    );
  });

  test("its class name carries its timestamp, as the runner expects", () => {
    expect(MIGRATION_SOURCE).toContain(
      "export class RenameTelemetryEntityToInventoryItem1786800000000",
    );
    expect(MIGRATION_SOURCE).toContain(
      'public name = "RenameTelemetryEntityToInventoryItem1786800000000"',
    );
  });

  test("it sorts after every migration it depends on", () => {
    /*
     * The rename must run after the migrations that created the indexes it
     * renames; migrations run in timestamp order.
     */
    const dependencies: Array<number> = [
      1781200000000, // creates TelemetryEntity
      1781200000001, // creates TelemetryEntityRelationship
      1781250074195, // replaces the hand-named indexes with hashed ones
      1781750000000, // drops the duplicate hand-named foreign keys
      1786551733814, // adds the `source` column and its index
    ];

    for (const dependency of dependencies) {
      expect(1786800000000).toBeGreaterThan(dependency);
    }
  });
});
