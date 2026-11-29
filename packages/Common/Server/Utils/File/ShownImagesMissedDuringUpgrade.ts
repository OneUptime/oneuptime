import PostgresAdminConnection, {
  PostgresAdminClient,
  PostgresRow,
} from "../../Infrastructure/Postgres/PostgresAdminConnection";
import {
  SHOWN_IMAGE_SOURCES,
  SHOWN_IMAGE_TOKEN_PATTERN,
  ShownImageSource,
} from "../../Infrastructure/Postgres/SchemaMigrations/1809187821479-BackfillShownImages";
import DataMigrationService from "../../Services/DataMigrationService";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import {
  SETTLE_PERIOD_MS,
  SqlRunner,
} from "../PresentedKey/PresentedKeysAtRest";
import DataMigration from "../../../Models/DatabaseModels/DataMigration";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AllModelTypes from "../../../Models/DatabaseModels/Index";
import {
  canShowImages,
  getImageColumns,
} from "../../../Types/File/MarkdownRecords";

/*
 * THE IMAGES SHOWN BY RECORDS THAT A SERVER OF THE RELEASE BEFORE SAVED
 * WHILE THE UPGRADE ROLLED OUT, RECORDED A DAY LATER (#11554).
 *
 * A private inline image's address opens it only for its uploader and for
 * the people who may read a record that shows it (#11478, FileViewerAccess),
 * and the image route finds those records in ShownImage. DatabaseService
 * fills it after every write (ShownImages), and BackfillShownImages
 * 1809187821479 filled it once for the records already there.
 *
 * Only servers that have ShownImages fill it. While an upgrade from a
 * release before it rolls out, the migrations run when the first server of
 * the new release starts (on Helm, the migrate Job; with Docker Compose, the
 * first container), and the servers of the release before keep taking
 * writes until each is replaced - a pod at a time on Helm, for as long as
 * the rollout takes. A record one of them saves after the backfill read its
 * table gets no row: its newly pasted image opens for its uploader alone,
 * and is refused to everyone else as if it did not exist, until the record
 * is saved again.
 *
 * So the ShownImages:RecordMissedDuringUpgrade job, a day after a server of
 * this release first ran it (SETTLE_PERIOD_MS, the day the keys presented
 * to OneUptime and the credentials kept at rest wait too: long past any
 * rolling upgrade, so no server of the release before can still be
 * saving), reads every record saved since SAVED_SINCE again, and records
 * the images each shows by the rule the backfill and every write follow:
 *
 *   - the tables and columns the backfill read (SHOWN_IMAGE_SOURCES), each
 *     a table whose records a server of the release before could save with
 *     an image; those a later release no longer has are left out
 *     (getSources), and so are the feeds and the timelines, as the backfill
 *     leaves them: an image a feed entry copied from a note is found through
 *     the note;
 *   - a record's image is a file of the record's own project, not deleted,
 *     that the record's text names by its address now, and the record is
 *     not deleted: a token of another project, of a deleted file or of no
 *     file names nothing, and an image a record no longer shows gets no row.
 *
 * A row opens nothing by itself, so this can never show an image to anyone
 * the rule does not: every request for an image reads each record the rows
 * name again, as the person asking, through its own service
 * (ShownImageAccess), and the image must be named in what they may read of
 * it. A row only says where to look.
 *
 * WHEN
 *
 * The wait starts at the job's first run on a server of this release,
 * recorded as FIRST_RUN_MARKER in the DataMigrations table (the data
 * migration runner reads only the names of its own migrations). A new
 * release's workers run it only once they have started, after the schema
 * migrations: on Helm a rollout whose new pods are not ready keeps the old
 * ones serving, and the day starts only when the new ones are. An install
 * that skips releases - from one before ShownImage straight to this one -
 * runs AddShownImages, BackfillShownImages and this in the same upgrade,
 * and waits the same day. One that upgraded to 18.1.0 before this existed
 * has its rollout's records read again a day after this upgrade.
 *
 * WHAT IS READ
 *
 * Every record saved since SAVED_SINCE, by its "updatedAt", which Postgres
 * sets on every write through DatabaseService, a server of the release
 * before's included. ShownImage was first recorded by builds of
 * 2026-11-28, so no record a server missed was saved before; a week more
 * leaves room for a database clock that is behind. Each table is read in
 * one statement (getRecordMissedSql): one sequential read of its rows, and
 * the text of only those saved since then - measured on real Postgres with
 * 1,000,000 incidents at a sixth of what the backfill's read of the table
 * takes (ShownImagesMissedDuringUpgradePostgres). One statement sees each
 * record once, as it stands: a record that a write moves while the table is
 * read is read where it was. It runs on a connection of its own, outside
 * the app's pool (runOnOwnConnection), with a statement timeout of
 * TABLE_STATEMENT_TIMEOUT_MS within the run's time limit and a lock timeout
 * of LOCK_TIMEOUT_MS, so a big table is not cut off at the pool's 35
 * seconds and a table a migration is changing is left for the next run.
 *
 * Each table read is recorded (getTableMarkerName), so a table is read
 * once, and once every table is, RECORDED_MARKER: every run after it is one
 * read of the DataMigrations table. A table whose read fails is logged and
 * read again at the next run; the others go on. Writing a row twice is
 * nothing (ON CONFLICT DO NOTHING), so two runs at once - with no Valkey to
 * keep them apart - write each row once.
 *
 * A server of the release before still saving a day after the upgrade -
 * one never replaced - is not waited for: what it saves after its table was
 * read shows a new image to its uploader alone until the record is saved
 * again, as before. The upgrade notes say to replace every server within
 * the day.
 */

// What the job is called, in the log and in each of its markers.
export const RECORD_MISSED_JOB_NAME: string =
  "ShownImages:RecordMissedDuringUpgrade";

// Recorded at the job's first run on a server of this release: the day's wait starts.
export const FIRST_RUN_MARKER: string = `${RECORD_MISSED_JOB_NAME}:FirstRun`;

// Recorded once every table is read: from then on every run does nothing.
export const RECORDED_MARKER: string = RECORD_MISSED_JOB_NAME;

/*
 * Records saved since this are read again. Builds of main recorded
 * ShownImage rows from 2026-11-28 (#11528), so a record that a server
 * missed was saved after it; a week before leaves room for a database
 * clock that is behind.
 */
export const SAVED_SINCE: Date = new Date("2026-11-21T00:00:00.000Z");

// The longest one table's read may take: a sequential read of tens of gigabytes.
export const TABLE_STATEMENT_TIMEOUT_MS: number = 30 * 60 * 1000;

// How long a table's read waits for a lock before it is left for the next run.
export const LOCK_TIMEOUT_MS: number = 3 * 1000;

// A table's read is started only with at least this much of the run left.
export const MIN_STATEMENT_TIME_MS: number = 60 * 1000;

/*
 * How much longer than its statement timeout the connection waits for an
 * answer: Postgres stops the statement first, and says so.
 */
export const CLIENT_TIMEOUT_MARGIN_MS: number = 15 * 1000;

// How the connection the tables are read on names itself to Postgres.
export const APPLICATION_NAME: string = "oneuptime-shown-images";

// A table or column name as the backfill's list writes them: nothing to quote.
const PLAIN_NAME: RegExp = /^[A-Za-z_][A-Za-z0-9_]*$/;

// Where a run stopped.
export enum RecordMissedOutcome {
  // Every table read before, and recorded so: nothing left to do, ever.
  AlreadyRecorded = "already-recorded",
  // Within the day after the first run: a server of the release before may still be saving.
  Waiting = "waiting",
  // Every table read now, and recorded so.
  Recorded = "recorded",
  // Some tables read, or none; the rest wait for the next run.
  NotDoneYet = "not-done-yet",
}

// One table's statement, in a transaction of its own, with its own timeouts.
export type RecordMissedStatementRunner = (data: {
  sql: string;
  params: Array<unknown>;
  statementTimeoutInMs: number;
  lockTimeoutInMs: number;
}) => Promise<Array<PostgresRow>>;

// Records a marker in the DataMigrations table, as the data migration runner records a migration.
export type RecordMissedMarkerWriter = (
  name: string,
  at: Date,
) => Promise<void>;

// The markers recorded, by name: when each was first recorded.
export const READ_MARKERS_SQL: string = `SELECT "name", MIN("executedAt") AS "executedAt" FROM "DataMigrations" WHERE "name" = ANY($1::text[]) AND "executed" = true AND "deletedAt" IS NULL GROUP BY "name"`;

// A table's marker: "ShownImages:RecordMissedDuringUpgrade:Incident".
export function getTableMarkerName(table: string): string {
  return `${RECORD_MISSED_JOB_NAME}:${table}`;
}

// A whole number of milliseconds, at least 1: what a SET LOCAL takes.
const wholeMilliseconds: (value: number) => number = (
  value: number,
): number => {
  return Math.max(1, Math.floor(Number.isFinite(value) ? value : 1));
};

const assertPlainName: (name: string) => string = (name: string): string => {
  if (!PLAIN_NAME.test(name)) {
    throw new Error(
      `${RECORD_MISSED_JOB_NAME}: "${name}" is not a table or column name the backfill could have listed.`,
    );
  }

  return name;
};

const describeError: (error: unknown) => string = (error: unknown): string => {
  if (error instanceof Error) {
    const code: unknown = (error as Error & { code?: unknown }).code;

    return typeof code === "string" && code
      ? `${error.message} (SQLSTATE ${code})`
      : error.message;
  }

  return String(error);
};

export default class ShownImagesMissedDuringUpgrade {
  /*
   * The tables and columns a run reads: the backfill's
   * (SHOWN_IMAGE_SOURCES), as far as the models still have them - a table
   * whose records can still show images, the columns of it that still can,
   * its project in the same column. Today that is the backfill's list
   * whole; a later release that drops one leaves this nothing to read
   * there, as a server of the release before saved nothing it still has.
   */
  public static getSources(
    models: Array<BaseModel> = ShownImagesMissedDuringUpgrade.getModels(),
  ): Array<ShownImageSource> {
    const sources: Array<ShownImageSource> = [];

    for (const source of SHOWN_IMAGE_SOURCES) {
      const model: BaseModel | undefined = models.find(
        (candidate: BaseModel): boolean => {
          return candidate.tableName === source.table;
        },
      );

      if (!model || !canShowImages(model)) {
        continue;
      }

      if ((source.tenantColumn || "projectId") !== model.getTenantColumn()) {
        continue;
      }

      const imageColumns: Array<string> = getImageColumns(model);
      const columns: Array<string> = source.columns.filter(
        (column: string): boolean => {
          return imageColumns.includes(column);
        },
      );

      if (columns.length === 0) {
        continue;
      }

      sources.push({
        table: source.table,
        columns: columns,
        ...(source.tenantColumn ? { tenantColumn: source.tenantColumn } : {}),
      });
    }

    return sources;
  }

  /*
   * One table's records saved since $1, each with the images of its own
   * project its text names, recorded - the backfill's statement for that
   * table (BackfillShownImages1809187821479), with the records saved
   * before $1 left out before their text is read. Answers with how many
   * rows it wrote.
   */
  public static getRecordMissedSql(source: ShownImageSource): string {
    const table: string = assertPlainName(source.table);
    const tenantColumn: string = assertPlainName(
      source.tenantColumn || "projectId",
    );

    const text: string = `concat_ws(' ', ${source.columns
      .map((column: string): string => {
        return `"${assertPlainName(column)}"::text`;
      })
      .join(", ")})`;

    return `WITH "recorded" AS (INSERT INTO "ShownImage" ("projectId", "fileId", "recordTableName", "recordId", "version") SELECT DISTINCT "shown"."projectId", "file"."_id", "shown"."recordTableName", "shown"."recordId", 1 FROM (SELECT "${tenantColumn}" AS "projectId", '${table}'::text AS "recordTableName", "_id" AS "recordId", (regexp_matches(${text}, '${SHOWN_IMAGE_TOKEN_PATTERN}', 'g'))[1] AS "token" FROM "${table}" WHERE "deletedAt" IS NULL AND "updatedAt" >= $1::timestamptz AND ${text} LIKE '%/file/image/access-token/%') AS "shown" INNER JOIN "File" AS "file" ON "file"."imageAccessToken" = "shown"."token" AND "file"."projectId" = "shown"."projectId" AND "file"."deletedAt" IS NULL WHERE "shown"."projectId" IS NOT NULL ON CONFLICT ("fileId", "recordTableName", "recordId") DO NOTHING RETURNING 1) SELECT count(*)::int AS "recorded" FROM "recorded"`;
  }

  /**
   * One run of the job (see the top of this file): records the first run,
   * waits out the day after it, then reads each table not read yet, as far
   * as the run's deadline goes, and once every table is read, records
   * RECORDED_MARKER. A table whose read fails is logged and left for the
   * next run. Throws only when the markers cannot be read or written.
   */
  public static async run(data: {
    runner: SqlRunner;
    now: Date;
    deadline?: JobDeadline | undefined;
    sources?: Array<ShownImageSource> | undefined;
    settlePeriodInMs?: number | undefined;
    runStatement?: RecordMissedStatementRunner | undefined;
    recordMarker?: RecordMissedMarkerWriter | undefined;
  }): Promise<RecordMissedOutcome> {
    const sources: Array<ShownImageSource> =
      data.sources || ShownImagesMissedDuringUpgrade.getSources();
    const recordMarker: RecordMissedMarkerWriter =
      data.recordMarker || ShownImagesMissedDuringUpgrade.recordMarker;
    const runStatement: RecordMissedStatementRunner =
      data.runStatement || ShownImagesMissedDuringUpgrade.runOnOwnConnection;
    const deadline: JobDeadline = data.deadline || JobDeadline.none();

    const markers: Map<string, Date> =
      await ShownImagesMissedDuringUpgrade.readMarkers(data.runner, [
        RECORDED_MARKER,
        FIRST_RUN_MARKER,
        ...sources.map((source: ShownImageSource): string => {
          return getTableMarkerName(source.table);
        }),
      ]);

    if (markers.has(RECORDED_MARKER)) {
      return RecordMissedOutcome.AlreadyRecorded;
    }

    const firstRunAt: Date | undefined = markers.get(FIRST_RUN_MARKER);

    if (!firstRunAt) {
      await recordMarker(FIRST_RUN_MARKER, data.now);

      logger.info(
        `${RECORD_MISSED_JOB_NAME}: the first run on a server of this release. A day from now, once no server of the release before can still be saving, the records saved since ${SAVED_SINCE.toISOString()} are read again, and the images each shows are recorded for the people who may read it.`,
      );

      return RecordMissedOutcome.Waiting;
    }

    if (
      data.now.getTime() - firstRunAt.getTime() <
      (data.settlePeriodInMs ?? SETTLE_PERIOD_MS)
    ) {
      return RecordMissedOutcome.Waiting;
    }

    let isDone: boolean = true;
    let recordedRows: number = 0;

    for (const source of sources) {
      const marker: string = getTableMarkerName(source.table);

      if (markers.has(marker)) {
        continue;
      }

      const statementTimeoutInMs: number | null =
        ShownImagesMissedDuringUpgrade.getStatementTimeoutInMs(deadline);

      if (statementTimeoutInMs === null) {
        isDone = false;
        break;
      }

      let rows: Array<PostgresRow>;

      try {
        rows = await runStatement({
          sql: ShownImagesMissedDuringUpgrade.getRecordMissedSql(source),
          params: [SAVED_SINCE.toISOString()],
          statementTimeoutInMs: statementTimeoutInMs,
          lockTimeoutInMs: LOCK_TIMEOUT_MS,
        });
      } catch (error) {
        isDone = false;

        logger.error(
          `${RECORD_MISSED_JOB_NAME}: could not read the ${source.table} records saved since ${SAVED_SINCE.toISOString()}; the next run reads them again, and the other tables go on: ${describeError(error)}`,
        );

        continue;
      }

      const recorded: number = Number(rows[0]?.["recorded"] || 0);
      recordedRows += Number.isFinite(recorded) ? recorded : 0;

      await recordMarker(marker, data.now);
      markers.set(marker, data.now);
    }

    if (!isDone) {
      return RecordMissedOutcome.NotDoneYet;
    }

    await recordMarker(RECORDED_MARKER, data.now);

    logger.info(
      `${RECORD_MISSED_JOB_NAME}: every record saved since ${SAVED_SINCE.toISOString()} is read again, and the images it shows are recorded (${recordedRows} more in this run): a record a server of the release before saved while the upgrade rolled out shows its images to the people who may read it (#11554).`,
    );

    return RecordMissedOutcome.Recorded;
  }

  /*
   * How long the next table's read may take: TABLE_STATEMENT_TIMEOUT_MS,
   * within what is left of the run. Null when too little is left to start
   * one: the next run reads it.
   */
  public static getStatementTimeoutInMs(
    deadline: JobDeadline,
    now: Date = new Date(),
  ): number | null {
    if (deadline.hasPassed()) {
      return null;
    }

    const remainingInMs: number | null = deadline.getRemainingMs(now);

    if (remainingInMs === null) {
      return TABLE_STATEMENT_TIMEOUT_MS;
    }

    const usable: number = remainingInMs - CLIENT_TIMEOUT_MARGIN_MS;

    if (usable < MIN_STATEMENT_TIME_MS) {
      return null;
    }

    return Math.min(TABLE_STATEMENT_TIMEOUT_MS, usable);
  }

  // The markers recorded, of these names: when each was first recorded.
  public static async readMarkers(
    runner: SqlRunner,
    names: Array<string>,
  ): Promise<Map<string, Date>> {
    const found: Map<string, Date> = new Map();
    const result: unknown = await runner.query(READ_MARKERS_SQL, [names]);

    if (!Array.isArray(result)) {
      return found;
    }

    for (const row of result as Array<Record<string, unknown>>) {
      const name: unknown = row?.["name"];
      const executedAt: unknown = row?.["executedAt"];

      if (typeof name !== "string" || !executedAt) {
        continue;
      }

      const at: Date = new Date(executedAt as string | Date);

      if (!Number.isNaN(at.getTime())) {
        found.set(name, at);
      }
    }

    return found;
  }

  // A marker in the DataMigrations table, as the data migration runner records a migration.
  public static async recordMarker(name: string, at: Date): Promise<void> {
    const marker: DataMigration = new DataMigration();
    marker.name = name;
    marker.executed = true;
    marker.executedAt = at;

    await DataMigrationService.create({
      data: marker,
      props: {
        isRoot: true,
      },
    });
  }

  /*
   * One table's statement on a connection of its own (PostgresAdminConnection:
   * the app's server, user and TLS, outside its pool, whose client gives up
   * on a statement after 35 seconds), in a transaction whose statement and
   * lock timeouts are set on it alone. The connection waits a little longer
   * than the statement timeout, so Postgres stops the statement and says
   * why; it is closed afterwards whatever happened.
   */
  public static async runOnOwnConnection(data: {
    sql: string;
    params: Array<unknown>;
    statementTimeoutInMs: number;
    lockTimeoutInMs: number;
  }): Promise<Array<PostgresRow>> {
    return await PostgresAdminConnection.withClient(
      PostgresAdminConnection.getAppTarget(),
      async (client: PostgresAdminClient): Promise<Array<PostgresRow>> => {
        return await ShownImagesMissedDuringUpgrade.runInTransaction(
          client,
          data,
        );
      },
      {
        applicationName: APPLICATION_NAME,
        queryTimeoutInMs:
          wholeMilliseconds(data.statementTimeoutInMs) +
          CLIENT_TIMEOUT_MARGIN_MS,
      },
    );
  }

  // The statement in a transaction of its own, with its timeouts; rolled back if it fails.
  public static async runInTransaction(
    client: PostgresAdminClient,
    data: {
      sql: string;
      params: Array<unknown>;
      statementTimeoutInMs: number;
      lockTimeoutInMs: number;
    },
  ): Promise<Array<PostgresRow>> {
    await client.query("BEGIN");

    try {
      await client.query(
        `SET LOCAL statement_timeout = ${wholeMilliseconds(data.statementTimeoutInMs)}`,
      );
      await client.query(
        `SET LOCAL lock_timeout = ${wholeMilliseconds(data.lockTimeoutInMs)}`,
      );

      const rows: Array<PostgresRow> = await client.query(
        data.sql,
        data.params,
      );

      await client.query("COMMIT");

      return rows;
    } catch (error) {
      try {
        await client.query("ROLLBACK");
      } catch {
        // The connection is gone: closing it ends the transaction.
      }

      throw error;
    }
  }

  // Every model, each once: the tables a run may read.
  private static getModels(): Array<BaseModel> {
    return AllModelTypes.map((modelType: { new (): BaseModel }): BaseModel => {
      return new modelType();
    });
  }
}
