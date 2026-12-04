import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropIndexesRepeatingAUniqueKey1809188760000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188760000-DropIndexesRepeatingAUniqueKey";
import { DropRedundantTimelineAndFeedIndexes1809188770000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188770000-DropRedundantTimelineAndFeedIndexes";
import { DropIndexesLeadingAnotherIndex1809188780000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188780000-DropIndexesLeadingAnotherIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  DataSource,
  DefaultNamingStrategy,
  EntityMetadata,
  MigrationInterface,
  QueryRunner,
} from "typeorm";
import { ColumnMetadata } from "typeorm/metadata/ColumnMetadata";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";
import { UniqueMetadata } from "typeorm/metadata/UniqueMetadata";

/*
 * THE INDEXES #12209 DROPS: WHICH, HOW, AND WHAT SERVES THEIR READS.
 *
 * A B-tree whose columns lead another B-tree of its table serves no read
 * the longer one cannot (Postgres reads ("projectId", "name") for
 * "projectId" = $1, and for the delete of a project), and one on the same
 * columns as a unique key is that key's index again; each costs an entry on
 * every insert and every update that is not HOT. Three migrations, each
 * generated from the models with the decorators taken off, drop 334:
 *
 *   DropIndexesRepeatingAUniqueKey1809188760000 - an @Index() beside
 *     `unique: true` on fifteen slugs and EmailVerificationToken's token,
 *     and a unique index beside a unique key on the refresh token of four
 *     session tables and EnterpriseLicense's key;
 *   DropRedundantTimelineAndFeedIndexes1809188770000 - on the state
 *     timelines and activity feeds, the tables every change of an incident,
 *     alert or monitor writes: the parent's own index beside (parent,
 *     "postedAt") or (parent, "startsAt"), and the timeline triples
 *     (parent, "projectId", "startsAt") beside (parent, "startsAt"), as a
 *     parent belongs to one project;
 *   DropIndexesLeadingAnotherIndex1809188780000 - every other single-column
 *     index (mostly "projectId") whose column leads a composite or a unique
 *     key of its table, and InventoryItem's two composites that lead its
 *     longer ones.
 *
 * Each drops online (DROP INDEX CONCURRENTLY through OnlineDdl) outside a
 * transaction, and builds each again in down() as the migration that first
 * built it did. Pure assertions against a fake QueryRunner and the models'
 * metadata; DropRedundantIndexesPostgres.test.ts plans every read on
 * Postgres before and after, and RedundantIndexesGuard keeps new ones out.
 */

interface DroppingMigration {
  name: string;
  create: () => MigrationInterface;
  type: unknown;
  drops: number;
}

const MIGRATIONS: Array<DroppingMigration> = [
  {
    name: "DropIndexesRepeatingAUniqueKey1809188760000",
    create: (): MigrationInterface => {
      return new DropIndexesRepeatingAUniqueKey1809188760000();
    },
    type: DropIndexesRepeatingAUniqueKey1809188760000,
    drops: 21,
  },
  {
    name: "DropRedundantTimelineAndFeedIndexes1809188770000",
    create: (): MigrationInterface => {
      return new DropRedundantTimelineAndFeedIndexes1809188770000();
    },
    type: DropRedundantTimelineAndFeedIndexes1809188770000,
    drops: 33,
  },
  {
    name: "DropIndexesLeadingAnotherIndex1809188780000",
    create: (): MigrationInterface => {
      return new DropIndexesLeadingAnotherIndex1809188780000();
    },
    type: DropIndexesLeadingAnotherIndex1809188780000,
    drops: 280,
  },
];

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// The DROP INDEX the generator writes, as OnlineDdl takes it.
const DROP_INDEX: RegExp =
  /^online: DROP INDEX "public"\."(IDX_[0-9a-f]{26})"$/;

// The generator's CREATE INDEX, and the ones earlier migrations ran.
const CREATE_INDEX: RegExp =
  /CREATE (UNIQUE )?INDEX (?:CONCURRENTLY )?(?:IF NOT EXISTS )?"(\w+)" ON "(\w+)" \(([^)]+)\)/g;

interface IndexDefinition {
  name: string;
  table: string;
  columns: Array<string>;
  unique: boolean;
}

function definitionsIn(sql: string): Array<IndexDefinition> {
  return Array.from(sql.matchAll(CREATE_INDEX)).map(
    (match: RegExpMatchArray): IndexDefinition => {
      return {
        unique: Boolean(match[1]),
        name: match[2]!,
        table: match[3]!,
        columns: match[4]!.split(",").map((column: string): string => {
          return column.trim().replace(/^"|"$/g, "");
        }),
      };
    },
  );
}

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
  options: { isTransactionActive: boolean },
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: options.isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

async function droppedBy(
  migration: DroppingMigration,
): Promise<Array<IndexDefinition>> {
  const statements: Array<string> = await statementsOf(
    (runner: QueryRunner) => {
      return migration.create().down(runner);
    },
    { isTransactionActive: true },
  );

  return definitionsIn(statements.join("\n"));
}

// An index a migration renames, in a list of its own ({ from, to }) or a statement.
const RENAMED_INDEX: RegExp =
  /from: "(IDX_\w+)",\s*to: "(IDX_\w+)"|ALTER INDEX (?:"public"\.)?"(IDX_\w+)" RENAME TO "(IDX_\w+)"/g;

const RENAMED_TABLE: RegExp = /ALTER TABLE "(\w+)" RENAME TO "(\w+)"/g;

// A migration's file, by the timestamp that orders it.
const MIGRATION_FILE: RegExp = /^(\d{13})-.*\.ts$/;

// The timestamp a migration's name ends with.
const TIMESTAMP_OF_NAME: RegExp = /(\d{13})$/;

// A table that holds a feed or a timeline.
const FEED_OR_TIMELINE: RegExp = /(Feed|Timeline)$/;

/*
 * Each index as the migrations before `timestamp` left it: built by the
 * CREATE INDEX statements of their up(), in order, and renamed with its
 * table where one renamed them (migration 1786800000000, which renamed the
 * Inventory product's tables, gave InventoryItem's indexes their names).
 */
function builtBefore(timestamp: number): Map<string, IndexDefinition> {
  const built: Map<string, IndexDefinition> = new Map();

  for (const file of fs.readdirSync(MIGRATION_DIRECTORY).sort()) {
    const own: RegExpExecArray | null = MIGRATION_FILE.exec(file);

    if (!own || Number(own[1]) >= timestamp) {
      continue;
    }

    const up: string = fs
      .readFileSync(path.join(MIGRATION_DIRECTORY, file), "utf8")
      .split(/public async down\(/)[0]!;

    for (const definition of definitionsIn(up)) {
      built.set(definition.name, definition);
    }

    for (const match of up.matchAll(RENAMED_INDEX)) {
      const from: string = (match[1] || match[3])!;
      const to: string = (match[2] || match[4])!;
      const definition: IndexDefinition | undefined = built.get(from);

      if (definition) {
        built.delete(from);
        built.set(to, { ...definition, name: to });
      }
    }

    for (const match of up.matchAll(RENAMED_TABLE)) {
      for (const [name, definition] of built) {
        if (definition.table === match[1]) {
          built.set(name, { ...definition, table: match[2]! });
        }
      }
    }
  }

  return built;
}

function timestampOf(name: string): number {
  return Number(TIMESTAMP_OF_NAME.exec(name)![1]);
}

function columnsOf(columns: Array<ColumnMetadata>): Array<string> {
  return columns.map((column: ColumnMetadata): string => {
    return column.databaseName;
  });
}

function leads(shorter: Array<string>, longer: Array<string>): boolean {
  return (
    shorter.length <= longer.length &&
    shorter.every((column: string, position: number): boolean => {
      return longer[position] === column;
    })
  );
}

// The timeline triples: (parent, "projectId", "startsAt"), beside (parent, "startsAt").
function isTriple(index: IndexDefinition): boolean {
  return (
    index.columns.length === 3 &&
    index.columns[1] === "projectId" &&
    index.columns[2] === "startsAt"
  );
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe.each(MIGRATIONS)("$name", (migration: DroppingMigration) => {
  test("drops its indexes online, outside a transaction - and nothing else", async () => {
    const instance: MigrationInterface = migration.create();
    const statements: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return instance.up(runner);
      },
      { isTransactionActive: false },
    );

    expect(instance.transaction).toBe(false);
    expect(statements).toHaveLength(migration.drops);
    expect(
      statements.filter((statement: string): boolean => {
        return !DROP_INDEX.test(statement);
      }),
    ).toEqual([]);
    expect(new Set(statements).size).toBe(migration.drops);
  });

  test("down() builds each again, in the transaction TypeORM reverts in, as the migration that first built it did", async () => {
    const up: Array<string> = (
      await statementsOf(
        (runner: QueryRunner) => {
          return migration.create().up(runner);
        },
        { isTransactionActive: false },
      )
    ).map((statement: string): string => {
      return DROP_INDEX.exec(statement)![1]!;
    });
    jest.restoreAllMocks();

    const down: Array<IndexDefinition> = await droppedBy(migration);
    const built: Map<string, IndexDefinition> = builtBefore(
      timestampOf(migration.name),
    );

    expect(
      down
        .map((index: IndexDefinition): string => {
          return index.name;
        })
        .sort(),
    ).toEqual([...up].sort());

    // Column order and all: the generator writes a composite's in the table's order.
    expect(
      down.filter((index: IndexDefinition): boolean => {
        return JSON.stringify(index) !== JSON.stringify(built.get(index.name));
      }),
    ).toEqual([]);
  });

  test("each index it drops is the one TypeORM named for its table and columns", async () => {
    expect(
      (await droppedBy(migration)).filter((index: IndexDefinition): boolean => {
        return NAMING.indexName(index.table, index.columns) !== index.name;
      }),
    ).toEqual([]);
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(migration.type);

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === migration.type;
      }),
    ).toHaveLength(1);
    expect(migration.create().name).toBe(migration.name);

    for (const earlier of registered.slice(0, position)) {
      const timestamp: string | undefined = TIMESTAMP_OF_NAME.exec(
        (earlier as { name: string }).name,
      )?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(timestampOf(migration.name));
      }
    }
  });
});

describe("the models #12209's migrations were generated from", () => {
  let metadatas: ReadonlyArray<EntityMetadata> = [];
  const dropped: Array<IndexDefinition & { migration: string }> = [];

  beforeAll(async () => {
    // Metadata is built without connecting to any database.
    const dataSource: DataSource = new DataSource({
      type: "postgres",
      entities: Entities,
    });

    await (
      dataSource as unknown as { buildMetadatas: () => Promise<void> }
    ).buildMetadatas();
    metadatas = dataSource.entityMetadatas;

    for (const migration of MIGRATIONS) {
      dropped.push(
        ...(await droppedBy(migration)).map(
          (index: IndexDefinition): IndexDefinition & { migration: string } => {
            return { ...index, migration: migration.name };
          },
        ),
      );
      jest.restoreAllMocks();
    }
    // Every model, compiled and read: over the 5 s default on a busy runner.
  }, 300_000);

  function metadataOf(table: string): EntityMetadata {
    const metadata: EntityMetadata | undefined = metadatas.find(
      (candidate: EntityMetadata): boolean => {
        return (
          candidate.tableName === table && candidate.tableType !== "junction"
        );
      },
    );

    if (!metadata) {
      throw new Error(`No model is the table ${table}`);
    }

    return metadata;
  }

  test("334 indexes, none dropped twice", () => {
    expect(dropped).toHaveLength(334);
    expect(
      new Set(
        dropped.map((index: IndexDefinition): string => {
          return index.name;
        }),
      ).size,
    ).toBe(334);
  });

  test("no model declares any of them any more", () => {
    expect(
      dropped
        .filter((index: IndexDefinition): boolean => {
          return metadataOf(index.table).indices.some(
            (declared: IndexMetadata): boolean => {
              return declared.name === index.name;
            },
          );
        })
        .map((index: IndexDefinition): string => {
          return `${index.table}.${index.name}`;
        }),
    ).toEqual([]);
  });

  test("each one's reads keep an index the models declare in full, which leads with the same columns: built as declared, a unique key, or the primary key", () => {
    const uncovered: Array<string> = [];

    for (const index of dropped) {
      const metadata: EntityMetadata = metadataOf(index.table);
      // The triples' reads lead with the parent alone, and range over "startsAt".
      const columns: Array<string> = isTriple(index)
        ? [index.columns[0]!, "startsAt"]
        : index.columns;
      const longer: Array<{ columns: Array<string>; unique: boolean }> = [
        ...metadata.indices
          .filter((declared: IndexMetadata): boolean => {
            return (
              declared.synchronize !== false &&
              !declared.givenName &&
              !declared.where
            );
          })
          .map((declared: IndexMetadata) => {
            return {
              columns: columnsOf(declared.columns),
              unique: declared.isUnique,
            };
          }),
        ...metadata.uniques.map((unique: UniqueMetadata) => {
          return { columns: columnsOf(unique.columns), unique: true };
        }),
        { columns: columnsOf(metadata.primaryColumns), unique: true },
      ];

      const served: boolean = longer.some(
        (key: { columns: Array<string>; unique: boolean }): boolean => {
          if (!leads(columns, key.columns)) {
            return false;
          }

          // A unique index goes only beside the same uniqueness.
          return (
            !index.unique ||
            (key.unique && key.columns.length === columns.length)
          );
        },
      );

      if (!served) {
        uncovered.push(`${index.table} (${index.columns.join(", ")})`);
      }
    }

    expect(uncovered).toEqual([]);
  });

  test("the first migration drops only indexes on a unique key's columns, the second only timelines' and feeds'", () => {
    expect(
      dropped
        .filter((index: IndexDefinition & { migration: string }): boolean => {
          return index.migration === MIGRATIONS[0]!.name;
        })
        .filter((index: IndexDefinition): boolean => {
          return !metadataOf(index.table).uniques.some(
            (unique: UniqueMetadata): boolean => {
              return (
                columnsOf(unique.columns).join(",") === index.columns.join(",")
              );
            },
          );
        }),
    ).toEqual([]);

    expect(
      dropped
        .filter((index: IndexDefinition & { migration: string }): boolean => {
          return index.migration === MIGRATIONS[1]!.name;
        })
        .filter((index: IndexDefinition): boolean => {
          return !FEED_OR_TIMELINE.test(index.table);
        }),
    ).toEqual([]);
  });

  test("the three timeline triples go, each beside (parent, startsAt)", () => {
    expect(
      dropped
        .filter(isTriple)
        .map((index: IndexDefinition): string => {
          return `${index.table} (${index.columns.join(", ")})`;
        })
        .sort(),
    ).toEqual([
      "IncidentStateTimeline (incidentId, projectId, startsAt)",
      "MonitorStatusTimeline (monitorId, projectId, startsAt)",
      "NetworkSiteStatusTimeline (siteId, projectId, startsAt)",
    ]);
  });
});
