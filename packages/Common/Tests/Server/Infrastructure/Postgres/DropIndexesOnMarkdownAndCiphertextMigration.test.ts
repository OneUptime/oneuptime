import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropIndexesOnMarkdownAndCiphertext1809188830000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188830000-DropIndexesOnMarkdownAndCiphertext";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { getNotEncryptedSql } from "../../../../Types/Database/EncryptedValue";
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
  QueryRunner,
} from "typeorm";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";

/*
 * THE INDEXES #12210 DROPS, AND THE ONES IT MAKES PARTIAL: WHICH, HOW, AND IN
 * WHAT ORDER.
 *
 * DropIndexesOnMarkdownAndCiphertext1809188830000, generated from the models:
 *
 *   - drops the B-trees on eight Markdown columns, which nothing reads by
 *     their value and which refused a value too long for a B-tree entry;
 *   - drops the B-trees on two keys kept encrypted that nothing reads by
 *     their value: each is checked on the record its id names;
 *   - makes the B-trees on four presented keys partial, holding only the
 *     keys stored as written, which DatabaseService finds by their value
 *     while one may be stored so (getNotEncryptedSql) - built before the
 *     full ones go, so that lookup has an index all the while.
 *
 * Online and outside a transaction (OnlineDdl); down() builds the full ones
 * again as the migrations that first built them did, then drops the partial
 * ones. Pure assertions against a fake QueryRunner and the models' metadata;
 * IndexesOnMarkdownAndCiphertextPostgres runs it on Postgres, and
 * IndexesOnMarkdownAndCiphertextGuard keeps such indexes out of the models.
 */

const MIGRATION_NAME: string =
  "DropIndexesOnMarkdownAndCiphertext1809188830000";

// The columns whose index goes: text a person writes, and keys nothing reads by their value.
const DROPPED: ReadonlyArray<[string, string]> = [
  ["AlertStateTimeline", "rootCause"],
  ["AlertEpisodeStateTimeline", "rootCause"],
  ["IncidentEpisodeStateTimeline", "rootCause"],
  ["AlertNoteTemplate", "note"],
  ["IncidentNoteTemplate", "note"],
  ["ScheduledMaintenanceNoteTemplate", "note"],
  ["IncidentPostmortemTemplate", "postmortemNote"],
  ["StatusPage", "overviewPageDescription"],
  ["IoTDeviceCredential", "secretKey"],
  ["StatusPage", "embeddedOverallStatusToken"],
];

// The keys found by their value while stored as written: their index becomes partial.
const MADE_PARTIAL: ReadonlyArray<[string, string]> = [
  ["Monitor", "serverMonitorSecretKey"],
  ["Monitor", "incomingRequestSecretKey"],
  ["Monitor", "incomingEmailSecretKey"],
  ["TelemetryIngestionKey", "secretKey"],
];

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// A migration's file, by the timestamp that orders it.
const MIGRATION_FILE: RegExp = /^(\d{13})-.*\.ts$/;

// The timestamp a migration's name ends with.
const TIMESTAMP_OF_NAME: RegExp = /(\d{13})$/;

// A CREATE INDEX on one column, as the generator writes it, and the ones earlier migrations ran.
const CREATE_INDEX: RegExp =
  /CREATE (UNIQUE )?INDEX (?:CONCURRENTLY )?(?:IF NOT EXISTS )?"(\w+)" ON "(\w+)" \(([^)]+)\)/g;

function whereOf(column: string): string {
  return getNotEncryptedSql(`"${column}"`);
}

// The full index TypeORM named for the column: the one that goes.
function fullIndexOf(table: string, column: string): string {
  return NAMING.indexName(table, [column]);
}

// The partial index TypeORM names for the column and its WHERE: the one built.
function partialIndexOf(table: string, column: string): string {
  return NAMING.indexName(table, [column], whereOf(column));
}

function createPartial(table: string, column: string): string {
  return `CREATE INDEX "${partialIndexOf(table, column)}" ON "${table}" ("${column}") WHERE ${whereOf(column)}`;
}

function drop(name: string): string {
  return `DROP INDEX "public"."${name}"`;
}

// What a migration runs: through OnlineDdl ("online: ..."), or by itself.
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

  try {
    await run({
      isTransactionActive: options.isTransactionActive,
      query: (sql: string): Promise<undefined> => {
        statements.push(sql.trim());
        return Promise.resolve(undefined);
      },
    } as unknown as QueryRunner);
  } finally {
    jest.restoreAllMocks();
  }

  return statements;
}

// Each index's CREATE INDEX as the migrations before this one last ran it, by name.
function builtBefore(timestamp: number): Map<string, string> {
  const built: Map<string, string> = new Map();

  for (const file of fs.readdirSync(MIGRATION_DIRECTORY).sort()) {
    const own: RegExpExecArray | null = MIGRATION_FILE.exec(file);

    if (!own || Number(own[1]) >= timestamp) {
      continue;
    }

    const up: string = fs
      .readFileSync(path.join(MIGRATION_DIRECTORY, file), "utf8")
      .split(/public async down\(/)[0]!;

    for (const match of up.matchAll(CREATE_INDEX)) {
      built.set(
        match[2]!,
        `CREATE ${match[1] || ""}INDEX "${match[2]}" ON "${match[3]}" (${match[4]})`,
      );
    }
  }

  return built;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe(MIGRATION_NAME, () => {
  const migration: DropIndexesOnMarkdownAndCiphertext1809188830000 =
    new DropIndexesOnMarkdownAndCiphertext1809188830000();

  test("runs outside a transaction, and only through OnlineDdl", async () => {
    const up: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      { isTransactionActive: false },
    );

    expect(migration.transaction).toBe(false);
    expect(
      up.filter((statement: string): boolean => {
        return !statement.startsWith("online: ");
      }),
    ).toEqual([]);
  });

  test("up() builds each partial index before it drops any index: a key stored as written always has one to be found by", async () => {
    const up: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      { isTransactionActive: false },
    );

    expect(up.slice(0, MADE_PARTIAL.length).sort()).toEqual(
      MADE_PARTIAL.map(([table, column]: [string, string]): string => {
        return `online: ${createPartial(table, column)}`;
      }).sort(),
    );
    expect(up.slice(MADE_PARTIAL.length).sort()).toEqual(
      [...DROPPED, ...MADE_PARTIAL]
        .map(([table, column]: [string, string]): string => {
          return `online: ${drop(fullIndexOf(table, column))}`;
        })
        .sort(),
    );
  });

  test("down() builds each full index again as the migration that first built it did, in the transaction TypeORM reverts in, then drops the partial ones", async () => {
    const down: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      { isTransactionActive: true },
    );
    const built: Map<string, string> = builtBefore(
      Number(TIMESTAMP_OF_NAME.exec(MIGRATION_NAME)![1]),
    );
    const full: Array<string> = [...DROPPED, ...MADE_PARTIAL].map(
      ([table, column]: [string, string]): string => {
        return fullIndexOf(table, column);
      },
    );

    expect(down.slice(0, full.length).sort()).toEqual(
      full
        .map((name: string): string => {
          // Each was built before: the CREATE INDEX that built it last.
          expect({ name, built: built.has(name) }).toEqual({
            name,
            built: true,
          });
          return built.get(name)!;
        })
        .sort(),
    );
    expect(down.slice(full.length).sort()).toEqual(
      MADE_PARTIAL.map(([table, column]: [string, string]): string => {
        return `online: ${drop(partialIndexOf(table, column))}`;
      }).sort(),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      DropIndexesOnMarkdownAndCiphertext1809188830000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === DropIndexesOnMarkdownAndCiphertext1809188830000;
      }),
    ).toHaveLength(1);
    expect(migration.name).toBe(MIGRATION_NAME);

    for (const earlier of registered.slice(0, position)) {
      const timestamp: string | undefined = TIMESTAMP_OF_NAME.exec(
        (earlier as { name: string }).name,
      )?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(
          Number(TIMESTAMP_OF_NAME.exec(MIGRATION_NAME)![1]),
        );
      }
    }
  });
});

describe("the models #12210's migration was generated from", () => {
  let metadatas: ReadonlyArray<EntityMetadata> = [];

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
    // Every model, compiled and read: over the 5 s default on a busy runner.
  }, 300_000);

  function indexesOn(table: string, column: string): Array<IndexMetadata> {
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

    return metadata.indices.filter((index: IndexMetadata): boolean => {
      return index.columns.some((indexed: { databaseName: string }) => {
        return indexed.databaseName === column;
      });
    });
  }

  test.each(DROPPED)(
    "%s.%s is in no index",
    (table: string, column: string) => {
      expect(indexesOn(table, column)).toEqual([]);
    },
  );

  test.each(MADE_PARTIAL)(
    "%s.%s is in one index: the partial one the migration builds, under TypeORM's name for it",
    (table: string, column: string) => {
      expect(
        indexesOn(table, column).map(
          (index: IndexMetadata): Record<string, unknown> => {
            return {
              name: index.name,
              columns: index.columns.map(
                (indexed: { databaseName: string }): string => {
                  return indexed.databaseName;
                },
              ),
              where: index.where,
              isUnique: index.isUnique,
            };
          },
        ),
      ).toEqual([
        {
          name: partialIndexOf(table, column),
          columns: [column],
          where: whereOf(column),
          isUnique: false,
        },
      ]);
    },
  );
});
