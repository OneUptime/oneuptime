import {
  MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT,
  MarkIncidentEpisodePublicNotesAsTold1809189240000,
} from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189240000-MarkIncidentEpisodePublicNotesAsTold";
import { IndexIncidentEpisodePublicNotesStillToTell1809189250000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189250000-IndexIncidentEpisodePublicNotesStillToTell";
import { IndexOnlyRowsStillToNotify1809188880000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188880000-IndexOnlyRowsStillToNotify";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import IncidentEpisodePublicNote from "../../../../Models/DatabaseModels/IncidentEpisodePublicNote";
import IncidentPublicNote from "../../../../Models/DatabaseModels/IncidentPublicNote";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";

/*
 * AN EPISODE'S PUBLIC NOTES ALREADY PUBLISHED ARE MARKED TOLD, AND THE
 * NOTES STILL TO TELL OF ARE INDEXED (#12667).
 *
 * Every public note posted on an incident episode was written not told of
 * yet (isOwnerNotified false), but no job told the episode's owners of it.
 * The job that does comes in the same release (Workers
 * IncidentEpisodeOwners SendNotePostedNotification), and these migrations
 * run before any worker of the release:
 *
 *   - MarkIncidentEpisodePublicNotesAsTold marks every published note told,
 *     and only those - never a note waiting for approval, whose owners are
 *     told once it is published, nor another column or table - so nobody
 *     is sent news that is months old;
 *   - IndexIncidentEpisodePublicNotesStillToTell then builds, online and
 *     outside a transaction, the index of the notes still to tell of that
 *     every other note has (#12215), under the name the model generates.
 *
 * Registered once each, in that order, after every migration before them.
 * Fake QueryRunner here; MarkIncidentEpisodePublicNotesAsToldPostgres runs
 * them on Postgres, and the Schema Drift job applies them to a migrated
 * database.
 */

const MARK_NAME: string = "MarkIncidentEpisodePublicNotesAsTold1809189240000";
const INDEX_NAME: string =
  "IndexIncidentEpisodePublicNotesStillToTell1809189250000";

const TABLE: string = "IncidentEpisodePublicNote";

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// The rows still to tell of, as every note's backlog index holds them (#12215).
const BACKLOG_WHERE: string =
  '"isOwnerNotified" = false AND "deletedAt" IS NULL';

// The timestamp a migration's name ends with.
const TIMESTAMP_OF_NAME: RegExp = /(\d{13})$/;

// What a migration runs: through OnlineDdl ("online: ..."), or by itself.
async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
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

  await run({
    isTransactionActive: false,
    query: async (statement: string): Promise<void> => {
      statements.push(statement.trim());
    },
  } as unknown as QueryRunner);

  return statements;
}

function registeredNames(): Array<string> {
  return (SchemaMigrations as unknown as Array<{ name: string }>).map(
    (registered: { name: string }): string => {
      return registered.name;
    },
  );
}

function timestampOf(name: string): number {
  return Number(TIMESTAMP_OF_NAME.exec(name)![1]);
}

// A model's column, as its decorators declare it.
function columnOf(
  target: ColumnMetadataArgs["target"],
  property: string,
): ColumnMetadataArgs | undefined {
  return getMetadataArgsStorage().columns.find(
    (column: ColumnMetadataArgs): boolean => {
      return column.target === target && column.propertyName === property;
    },
  );
}

// A model's indexes that hold the flag: as a column, or in their predicate.
function indexesOnFlagOf(
  target: IndexMetadataArgs["target"],
): Array<IndexMetadataArgs> {
  return getMetadataArgsStorage().indices.filter(
    (index: IndexMetadataArgs): boolean => {
      return (
        index.target === target &&
        ((Array.isArray(index.columns) &&
          index.columns.includes("isOwnerNotified")) ||
          (index.where || "").includes(`"isOwnerNotified"`))
      );
    },
  );
}

function backlogIndexName(table: string): string {
  return NAMING.indexName(table, ["createdAt", "_id"], BACKLOG_WHERE);
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe(MARK_NAME, () => {
  const migration: MarkIncidentEpisodePublicNotesAsTold1809189240000 =
    new MarkIncidentEpisodePublicNotesAsTold1809189240000();

  test("up() marks the published notes not told of yet told, in one statement, and nothing else", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `UPDATE "IncidentEpisodePublicNote" SET "isOwnerNotified" = true WHERE "isOwnerNotified" = false AND "isPublished" = true`,
    ]);
    expect(MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT).toBe(
      `UPDATE "IncidentEpisodePublicNote" SET "isOwnerNotified" = true WHERE "isOwnerNotified" = false AND "isPublished" = true`,
    );
  });

  test("leaves a note waiting for approval, or rejected, to be told of once it is published", () => {
    const where: string =
      MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT.split(" WHERE ")[1]!;

    expect(where).toContain(`"isPublished" = true`);
    // Only rows not told of yet: running it again changes nothing.
    expect(where).toContain(`"isOwnerNotified" = false`);
    // Sets the one flag, on the one table.
    expect(
      MARK_INCIDENT_EPISODE_PUBLIC_NOTES_TOLD_STATEMENT.split(" WHERE ")[0],
    ).toBe(`UPDATE "IncidentEpisodePublicNote" SET "isOwnerNotified" = true`);
  });

  test("runs in a transaction of its own, as an ordinary migration", () => {
    expect(
      (migration as unknown as { transaction?: boolean }).transaction,
    ).toBeUndefined();
  });

  test("down() runs nothing: the rows carry no record of which were waiting", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      }),
    ).toEqual([]);
  });

  test("names the model's table and columns: the flag a job sets, false until then, and whether the note is published", () => {
    const model: IncidentEpisodePublicNote = new IncidentEpisodePublicNote();

    expect(model.tableName).toBe(TABLE);

    for (const [property, defaultValue] of [
      ["isOwnerNotified", false],
      ["isPublished", true],
    ] as const) {
      expect({
        property,
        type: model.getTableColumnMetadata(property).type,
        defaultValue: model.getTableColumnMetadata(property).defaultValue,
        // Nobody writes it through the API: OneUptime alone does.
        computed: model.getTableColumnMetadata(property).computed,
        create: model.getColumnAccessControlFor(property)?.create,
        update: model.getColumnAccessControlFor(property)?.update,
        columnDefault: columnOf(IncidentEpisodePublicNote, property)?.options
          .default,
        nullable: columnOf(IncidentEpisodePublicNote, property)?.options
          .nullable,
      }).toEqual({
        property,
        type: TableColumnType.Boolean,
        defaultValue: defaultValue,
        computed: true,
        create: [],
        update: [],
        columnDefault: defaultValue,
        nullable: false,
      });
    }
  });
});

describe(INDEX_NAME, () => {
  const migration: IndexIncidentEpisodePublicNotesStillToTell1809189250000 =
    new IndexIncidentEpisodePublicNotesStillToTell1809189250000();

  test("runs outside a transaction, and only through OnlineDdl", async () => {
    expect(migration.transaction).toBe(false);

    for (const step of [
      (runner: QueryRunner): Promise<void> => {
        return migration.up(runner);
      },
      (runner: QueryRunner): Promise<void> => {
        return migration.down(runner);
      },
    ]) {
      expect(
        (await statementsOf(step)).filter((statement: string): boolean => {
          return !statement.startsWith("online: ");
        }),
      ).toEqual([]);
    }
  });

  test("up() builds the notes still to tell of, in the job's order, under TypeORM's name for it", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual([
      `online: CREATE INDEX "${backlogIndexName(TABLE)}" ON "IncidentEpisodePublicNote" ("createdAt", "_id") WHERE ${BACKLOG_WHERE}`,
    ]);
  });

  test("down() drops it again", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.down(runner);
      }),
    ).toEqual([`online: DROP INDEX "public"."${backlogIndexName(TABLE)}"`]);
  });

  test("is the one index of the flag the model declares, as an incident's public note declares its own", () => {
    for (const [target, table] of [
      [IncidentEpisodePublicNote, TABLE],
      [IncidentPublicNote, "IncidentPublicNote"],
    ] as const) {
      expect({
        table,
        indexes: indexesOnFlagOf(target).map(
          (index: IndexMetadataArgs): Record<string, unknown> => {
            return {
              name: NAMING.indexName(
                table,
                index.columns as Array<string>,
                index.where,
              ),
              columns: index.columns,
              where: index.where,
              unique: Boolean(index.unique),
            };
          },
        ),
      }).toEqual({
        table,
        // No full index of the flag: #12215 dropped it.
        indexes: [
          {
            name: backlogIndexName(table),
            columns: ["createdAt", "_id"],
            where: BACKLOG_WHERE,
            unique: false,
          },
        ],
      });
    }
  });
});

describe("where the two migrations are registered", () => {
  test("each once, named for its class", () => {
    const names: Array<string> = registeredNames();

    for (const [name, migration] of [
      [MARK_NAME, new MarkIncidentEpisodePublicNotesAsTold1809189240000()],
      [
        INDEX_NAME,
        new IndexIncidentEpisodePublicNotesStillToTell1809189250000(),
      ],
    ] as const) {
      expect(migration.name).toBe(name);
      expect(
        names.filter((registered: string): boolean => {
          return registered === name;
        }),
      ).toHaveLength(1);
    }
  });

  test("the notes are marked before the index is built, so it holds the notes still to tell of alone", () => {
    const names: Array<string> = registeredNames();

    expect(names.indexOf(MARK_NAME)).toBeLessThan(names.indexOf(INDEX_NAME));
  });

  test("after #12215's, which dropped the flag's full index, and after every migration before them", () => {
    const names: Array<string> = registeredNames();
    const firstOfThem: number = names.indexOf(MARK_NAME);

    expect(
      names.indexOf(new IndexOnlyRowsStillToNotify1809188880000().name),
    ).toBeLessThan(firstOfThem);

    for (const earlier of names.slice(0, firstOfThem)) {
      if (TIMESTAMP_OF_NAME.test(earlier)) {
        expect({
          earlier,
          isOlder: timestampOf(earlier) < timestampOf(MARK_NAME),
        }).toEqual({ earlier, isOlder: true });
      }
    }

    expect(timestampOf(MARK_NAME)).toBeLessThan(timestampOf(INDEX_NAME));
  });
});
