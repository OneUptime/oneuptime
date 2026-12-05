import Entities from "../../../../Models/DatabaseModels/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { IndexOnlyRowsStillToNotify1809188880000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188880000-IndexOnlyRowsStillToNotify";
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
  QueryRunner,
} from "typeorm";
import { IndexMetadata } from "typeorm/metadata/IndexMetadata";

/*
 * THE "NOTIFY ONCE" FLAGS #12215 INDEXES BY THEIR BACKLOG: WHICH, HOW, AND IN
 * WHAT ORDER.
 *
 * IndexOnlyRowsStillToNotify1809188880000, generated from the models, for
 * each flag a notification job reads the rows it has still to tell of by -
 * a state change's, a note's, an announcement's, a record's creation, a
 * member's addition:
 *
 *   - builds a partial index of the rows still to tell of, in the job's
 *     order: ("createdAt", "_id") WHERE the flag is false and the row is not
 *     deleted;
 *   - then drops the full index of the flag, which held an entry for every
 *     row ever written - all told but a handful - and a second for every row
 *     the job marked told.
 *
 * The flag no job read then - an episode's public note's, whose owners no
 * job told of it - loses its full index and gains none: it stayed false on
 * every row, so an index of the rows still to tell of would have held every
 * row. #12667's job reads it now, and IndexIncidentEpisodePublicNotesStillToTell
 * builds its backlog index once the notes already published are marked told
 * (MarkIncidentEpisodePublicNotesAsToldMigration): the models below declare
 * it.
 *
 * Online and outside a transaction (OnlineDdl); down() builds the full ones
 * again as the migrations that first built them did, then drops the partial
 * ones. Pure assertions against a fake QueryRunner and the models' metadata;
 * IndexOnlyRowsStillToNotifyPostgres runs it on Postgres.
 */

const MIGRATION_NAME: string = "IndexOnlyRowsStillToNotify1809188880000";

const MIGRATION_DIRECTORY: string = path.join(
  __dirname,
  "../../../../Server/Infrastructure/Postgres/SchemaMigrations",
);

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// A migration's file, by the timestamp that orders it.
const MIGRATION_FILE: RegExp = /^(\d{13})-.*\.ts$/;

// The timestamp a migration's name ends with.
const TIMESTAMP_OF_NAME: RegExp = /(\d{13})$/;

// A CREATE INDEX as the generator writes it, and as the migrations before ran it.
const CREATE_INDEX: RegExp =
  /CREATE (UNIQUE )?INDEX (?:CONCURRENTLY )?(?:IF NOT EXISTS )?"(\w+)" ON "(\w+)" \(([^)]+)\)/g;

// The flags the issue names that a job reads, on the tables that grow with what happens.
const EXPECTED_FLAGS: ReadonlyArray<[string, string]> = [
  ["MonitorStatusTimeline", "isOwnerNotified"],
  ["AlertStateTimeline", "isOwnerNotified"],
  ["IncidentStateTimeline", "isOwnerNotified"],
  ["AlertEpisodeStateTimeline", "isOwnerNotified"],
  ["IncidentEpisodeStateTimeline", "isOwnerNotified"],
  ["ScheduledMaintenanceStateTimeline", "isOwnerNotified"],
  ["IncidentInternalNote", "isOwnerNotified"],
  ["IncidentPublicNote", "isOwnerNotified"],
  ["AlertInternalNote", "isOwnerNotified"],
  ["AlertEpisodeInternalNote", "isOwnerNotified"],
  ["IncidentEpisodeInternalNote", "isOwnerNotified"],
  ["ScheduledMaintenanceInternalNote", "isOwnerNotified"],
  ["ScheduledMaintenancePublicNote", "isOwnerNotified"],
  ["StatusPageAnnouncement", "isOwnerNotified"],
  ["Incident", "isOwnerNotifiedOfResourceCreation"],
  ["Monitor", "isOwnerNotifiedOfResourceCreation"],
  ["ScheduledMaintenance", "isOwnerNotifiedOfResourceCreation"],
  ["StatusPage", "isOwnerNotifiedOfResourceCreation"],
  ["Alert", "isOwnerNotifiedOfAlertCreation"],
  ["AlertEpisode", "isOwnerNotifiedOfEpisodeCreation"],
  ["IncidentEpisode", "isOwnerNotifiedOfEpisodeCreation"],
  ["IncidentMember", "isMemberNotified"],
];

/*
 * The flag the issue names that no job read when this migration was
 * generated: no job told an episode's owners of its public notes then
 * (#12667's does now).
 */
const UNREAD_FLAGS: ReadonlyArray<[string, string]> = [
  ["IncidentEpisodePublicNote", "isOwnerNotified"],
];

const ALL_FLAGS: ReadonlyArray<[string, string]> = [
  ...EXPECTED_FLAGS,
  ...UNREAD_FLAGS,
];

function whereOf(flag: string): string {
  return `"${flag}" = false AND "deletedAt" IS NULL`;
}

// The full index TypeORM named for the flag: the one that goes.
function fullIndexOf(table: string, flag: string): string {
  return NAMING.indexName(table, [flag]);
}

// The partial index TypeORM names for the backlog: the one built.
function backlogIndexOf(table: string, flag: string): string {
  return NAMING.indexName(table, ["createdAt", "_id"], whereOf(flag));
}

function createBacklogIndex(table: string, flag: string): string {
  return `CREATE INDEX "${backlogIndexOf(table, flag)}" ON "${table}" ("createdAt", "_id") WHERE ${whereOf(flag)}`;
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
      statements.push(`online: ${statement.trim()}`);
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
  const migration: IndexOnlyRowsStillToNotify1809188880000 =
    new IndexOnlyRowsStillToNotify1809188880000();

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

  test("up() builds every backlog index before it drops any full one: each job has an index to read all the while", async () => {
    const up: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      { isTransactionActive: false },
    );

    expect(up.slice(0, EXPECTED_FLAGS.length).sort()).toEqual(
      EXPECTED_FLAGS.map(([table, flag]: [string, string]): string => {
        return `online: ${createBacklogIndex(table, flag)}`;
      }).sort(),
    );
    expect(up.slice(EXPECTED_FLAGS.length).sort()).toEqual(
      ALL_FLAGS.map(([table, flag]: [string, string]): string => {
        return `online: ${drop(fullIndexOf(table, flag))}`;
      }).sort(),
    );
  });

  test("up() drops the full index of the flag no job read then, and builds nothing in its place", async () => {
    const up: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      { isTransactionActive: false },
    );

    for (const [table, flag] of UNREAD_FLAGS) {
      expect(up).toContain(`online: ${drop(fullIndexOf(table, flag))}`);
      expect(
        up.filter((statement: string): boolean => {
          return statement.includes(`ON "${table}"`);
        }),
      ).toEqual([]);
    }
  });

  test("down() builds each full index again as the migration that first built it did, then drops the backlog ones", async () => {
    const down: Array<string> = await statementsOf(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      { isTransactionActive: true },
    );
    const built: Map<string, string> = builtBefore(
      Number(TIMESTAMP_OF_NAME.exec(MIGRATION_NAME)![1]),
    );
    const full: Array<string> = ALL_FLAGS.map(
      ([table, flag]: [string, string]): string => {
        return fullIndexOf(table, flag);
      },
    );

    expect(down.slice(0, full.length).sort()).toEqual(
      full
        .map((name: string): string => {
          expect({ name, built: built.has(name) }).toEqual({
            name,
            built: true,
          });
          return built.get(name)!;
        })
        .sort(),
    );
    expect(down.slice(full.length).sort()).toEqual(
      EXPECTED_FLAGS.map(([table, flag]: [string, string]): string => {
        return `online: ${drop(backlogIndexOf(table, flag))}`;
      }).sort(),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      IndexOnlyRowsStillToNotify1809188880000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === IndexOnlyRowsStillToNotify1809188880000;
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

describe("the models #12215's migration, and #12667's after it, were generated from", () => {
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

  function indexesOf(table: string): Array<IndexMetadata> {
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

    return metadata.indices;
  }

  // The indexes of a table that hold the flag: as a column, or in their predicate.
  function indexesOnFlag(table: string, flag: string): Array<IndexMetadata> {
    return indexesOf(table).filter((index: IndexMetadata): boolean => {
      return (
        index.columns.some((indexed: { databaseName: string }) => {
          return indexed.databaseName === flag;
        }) || (index.where || "").includes(`"${flag}"`)
      );
    });
  }

  /*
   * Every flag, the one no job read then too: #12667's job reads it now,
   * and a later migration builds its backlog index.
   */
  test.each(ALL_FLAGS)(
    "%s indexes %s only as its backlog: the rows still to tell of, in the job's order, under TypeORM's name for it",
    (table: string, flag: string) => {
      const onTheFlag: Array<IndexMetadata> = indexesOnFlag(table, flag);

      expect(
        onTheFlag.map((index: IndexMetadata): Record<string, unknown> => {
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
        }),
      ).toEqual([
        {
          name: backlogIndexOf(table, flag),
          columns: ["createdAt", "_id"],
          where: whereOf(flag),
          isUnique: false,
        },
      ]);
    },
  );
});
