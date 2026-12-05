import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import OneUptimeDate from "../../../Types/Date";
import {
  LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION,
  LogRetentionKind,
} from "../../../Types/Retention/LogRetention";
import DatabaseService, {
  ServerLogRetentionOfTable,
} from "../../Services/DatabaseService";
import Query from "../../Types/Database/Query";
import QueryHelper from "../../Types/Database/QueryHelper";
import JobDeadline from "../JobDeadline";
import logger from "../Logger";
import TablePurgeWalk, {
  TablePurgeOfTable,
  TablePurgeSummary,
  getPurgedTableName,
  readPurgedCount,
} from "./TablePurgeWalk";

/*
 * DELETING THE ROWS OLDER THAN THEIR TABLE KEEPS THEM (OneUptime issue
 * #8894), for the daily Workers job HardDelete:HardDeleteOlderItemsInDatabase.
 *
 * A service says how long its table keeps a row, and by which of its
 * columns (DatabaseService.hardDeleteItemsOlderThanInDays): the email, SMS,
 * call and chat logs for a few days, the feeds and rules for three years, a
 * session for 30 days after its refresh token expired, and so on. Most say
 * so only where billing is on (OneUptime Cloud); some on every installation
 * - sessions, monitor tests, OAuth grants, scans. A row whose column is
 * older than that is deleted for good by its service's hardDeleteBy, as
 * OneUptime: the database's ON DELETE rules take what the row carries, the
 * service lets go of what it showed (status page caches, published images,
 * attached and custom field files), a table that keeps some rows from a
 * delete by query keeps them (a state timeline's current row), and nobody
 * is notified. The windows are the services' own; nothing here changes one.
 *
 * A self-hosted server's own lengths (issue #12202, Types/Retention/
 * LogRetention): its master admin sets how long it keeps notification logs,
 * run logs and AI history (#12205), and the job hands them to a run where
 * billing is off. A log
 * table that says which kind it holds (DatabaseService.serverLogRetention)
 * and has no window of its own is purged by its kind's length; one with a
 * window of its own - OneUptime Cloud's - keeps it. A length of 0, or none,
 * keeps every log of its kind.
 *
 * A server's monitor status history (issue #12211, Types/Retention/
 * MonitorStatusHistoryRetention) is kept in full unless its master admin
 * picks a length, and the length applies on OneUptime Cloud too: the job
 * hands it to every run, and it shortens the feed's own window where that
 * is the longer. A status change is purged once it has ended before the
 * cutoff; a monitor's current status, and every change that covers part of
 * the last 90 days, stay (keepRowsOnDeleteByQuery).
 *
 * A table that holds rows still in flight - a workflow run waiting on a
 * Sleep, an on-call run still paging - says which rows the purge may take
 * (DatabaseService.getRowsPurgedByAge), and every batch takes only those: a
 * run in flight stays however old it is, on every installation. It is told
 * the batch's cutoff, so a row that goes with others - a Code task's turns,
 * a chat's runs (#12205) - stays while one of them is not due.
 *
 * WHICH TABLES
 *
 * Every database service that names a column and a window of more than 0
 * days, or a kind of log with a length of more than 0 days, in the order of
 * the job's service list. One with neither, or one whose window cannot be
 * read as a number of days, is never read: a negative window would put the
 * cut-off in the future, and take every row.
 *
 * HOW MUCH, HOW OFTEN
 *
 * Daily, with the walk the purge of soft-deleted rows uses (TablePurgeWalk):
 * a table's rows due go OLDER_ROWS_PURGE_BATCH_SIZE a statement, the next
 * batch once one is done, until a batch removes nothing. This used to be up
 * to 10,000 rows a statement (LIMIT_MAX), with no time budget: on a big
 * table one such DELETE, with its cascades, held locks for long, and a
 * backlog could outlive the job's time limit, so the tables after it were
 * never reached. Now a run spends at most OLDER_ROWS_PURGE_TIME_BUDGET_MS
 * draining backlogs; once that is spent each table left still gets one
 * batch, and what is left goes the next day. The job's deadline - its time
 * limit, or a lost lock - stops the run before its next batch. A table whose
 * purge fails is logged and tried again the next day; the others go on.
 */

// Rows one statement deletes, at most.
export const OLDER_ROWS_PURGE_BATCH_SIZE: number = 1000;

/*
 * What a run may spend draining backlogs. Once it is spent, each table left
 * gets one batch; the job's own timeout is longer, so those batches, and the
 * one in flight, finish.
 */
export const OLDER_ROWS_PURGE_TIME_BUDGET_MS: number = 20 * 60 * 1000;

// What one table's purge did in a run.
export type OlderRowsPurgeOfTable = TablePurgeOfTable;

// What a run did; `tables` counts the tables with a window it worked on.
export type OlderRowsPurgeSummary = TablePurgeSummary;

/*
 * How long a self-hosted server keeps each kind of log, for a run: a length
 * in days for a kind, 0 or none to keep every log of it.
 */
export type OlderRowsPurgeLogRetention = Partial<
  Record<LogRetentionKind, number>
>;

// What a table's rows are deleted by: the column their age is read from, and the days they are kept.
export interface OlderRowsPurgeWindow {
  columnName: string;
  days: number;
}

// A number of days a window can be: more than 0, and finite.
function isWindowDays(days: unknown): days is number {
  return typeof days === "number" && Number.isFinite(days) && days > 0;
}

export default class OlderRowsPurge {
  // The clock, a seam for tests.
  public static now: () => Date = (): Date => {
    return new Date();
  };

  /*
   * What the service's table is purged by, or null when it keeps its rows:
   * its own window - a column and a number of days greater than 0 - or, for
   * a log table with none, the server's length for its kind of log, when
   * greater than 0. A length every installation follows (monitor status
   * history) is used instead of the table's own window where it is the
   * shorter. Anything in the service list that is not a database service
   * has no rows.
   */
  public static getWindow(
    service: unknown,
    logRetention?: OlderRowsPurgeLogRetention | undefined,
  ): OlderRowsPurgeWindow | null {
    if (!(service instanceof DatabaseService)) {
      return null;
    }

    const ownDays: unknown = service.hardDeleteItemsOlderThanDays;
    const ownWindow: OlderRowsPurgeWindow | null =
      service.hardDeleteItemByColumnName && isWindowDays(ownDays)
        ? {
            columnName: service.hardDeleteItemByColumnName,
            days: ownDays,
          }
        : null;

    const kindOfLog: ServerLogRetentionOfTable | null =
      service.serverLogRetention;
    const serverDays: unknown = kindOfLog
      ? logRetention?.[kindOfLog.kind]
      : undefined;
    const serverWindow: OlderRowsPurgeWindow | null =
      kindOfLog && kindOfLog.columnName && isWindowDays(serverDays)
        ? {
            columnName: kindOfLog.columnName,
            days: serverDays,
          }
        : null;

    /*
     * A length every installation follows (monitor status history, #12211)
     * shortens a window of the table's own by the same column: OneUptime
     * Cloud's three years of a monitor's feed, set shorter. The other kinds
     * never do: where a table has a window of its own, it keeps it.
     */
    if (
      ownWindow &&
      serverWindow &&
      kindOfLog &&
      LOG_RETENTION_KINDS_ON_EVERY_INSTALLATION.includes(kindOfLog.kind) &&
      serverWindow.columnName === ownWindow.columnName &&
      serverWindow.days < ownWindow.days
    ) {
      return serverWindow;
    }

    return ownWindow || serverWindow;
  }

  // Whether the service's table has rows to delete by age: whether it has a window (getWindow).
  public static isPurged(
    service: unknown,
    logRetention?: OlderRowsPurgeLogRetention | undefined,
  ): service is DatabaseService<BaseModel> {
    return this.getWindow(service, logRetention) !== null;
  }

  // When a row's column must be before, for the row to be due under `window`.
  public static getCutoffOf(window: OlderRowsPurgeWindow): Date {
    return OneUptimeDate.getSomeDaysAgoFromDate(this.now(), window.days);
  }

  /*
   * When a row's column must be before, for the row to be due: the service's
   * window, or the server's length for its kind of log. Now, for a service
   * that keeps its rows - no batch is ever sent for one.
   */
  public static getCutoff(
    service: DatabaseService<BaseModel>,
    logRetention?: OlderRowsPurgeLogRetention | undefined,
  ): Date {
    const window: OlderRowsPurgeWindow | null = this.getWindow(
      service,
      logRetention,
    );

    return window ? this.getCutoffOf(window) : this.now();
  }

  /*
   * One batch of a table: up to OLDER_ROWS_PURGE_BATCH_SIZE of its rows whose
   * column is older than its window - those of them the table lets the
   * purge take (DatabaseService.getRowsPurgedByAge) - deleted for good
   * as OneUptime, from the first row due. How many went: none, with nothing
   * sent, for a table that keeps its rows.
   */
  public static async purgeBatch(
    service: DatabaseService<BaseModel>,
    logRetention?: OlderRowsPurgeLogRetention | undefined,
  ): Promise<number> {
    const window: OlderRowsPurgeWindow | null = this.getWindow(
      service,
      logRetention,
    );

    if (!window) {
      return 0;
    }

    const cutoff: Date = this.getCutoffOf(window);
    const query: Record<string, unknown> = {
      [window.columnName]: QueryHelper.lessThan(cutoff),
    };

    // Rows still in flight stay; the age is never narrowed away.
    const purgedRows: Query<BaseModel> | null =
      service.getRowsPurgedByAge(cutoff);

    for (const [column, condition] of Object.entries(purgedRows || {})) {
      if (column !== window.columnName && condition !== undefined) {
        query[column] = condition;
      }
    }

    return readPurgedCount(
      await service.hardDeleteBy({
        query: query as Query<BaseModel>,
        props: {
          isRoot: true,
        },
        limit: OLDER_ROWS_PURGE_BATCH_SIZE,
        skip: 0,
        unordered: true,
      }),
    );
  }

  /*
   * A table's rows due, a batch at a time, until a batch removes nothing or
   * - after a batch, so every table gets one - isOutOfTime says the run is
   * to stop draining. A failed batch is thrown to the caller.
   */
  public static async purgeTable(data: {
    service: DatabaseService<BaseModel>;
    isOutOfTime: () => boolean;
    logRetention?: OlderRowsPurgeLogRetention | undefined;
  }): Promise<OlderRowsPurgeOfTable> {
    return await TablePurgeWalk.purgeTable({
      purgeBatch: (): Promise<number> => {
        return this.purgeBatch(data.service, data.logRetention);
      },
      isOutOfTime: data.isOutOfTime,
    });
  }

  /*
   * Every table with a window, in the order of `services`, as far as the
   * time budget and the deadline go (see the header). `logRetention` is a
   * self-hosted server's lengths for its log tables with no window of their
   * own; left out, only the services' own windows are purged. One table's
   * failure is logged and the rest go on: it is tried again next run.
   */
  public static async run(data: {
    services: ReadonlyArray<unknown>;
    deadline?: JobDeadline | undefined;
    timeBudgetMs?: number | undefined;
    logRetention?: OlderRowsPurgeLogRetention | undefined;
  }): Promise<OlderRowsPurgeSummary> {
    return await TablePurgeWalk.run({
      services: data.services.filter(
        (service: unknown): service is DatabaseService<BaseModel> => {
          return this.isPurged(service, data.logRetention);
        },
      ),
      purgeTable: (
        service: DatabaseService<BaseModel>,
        isOutOfTime: () => boolean,
      ): Promise<OlderRowsPurgeOfTable> => {
        return this.purgeTable({
          service: service,
          isOutOfTime: isOutOfTime,
          logRetention: data.logRetention,
        });
      },
      onTableFailed: (
        service: DatabaseService<BaseModel>,
        error: unknown,
      ): void => {
        const days: number | undefined = this.getWindow(
          service,
          data.logRetention,
        )?.days;

        logger.error(
          `Retention: deleting the ${getPurgedTableName(service)} rows older than ${days ?? service.hardDeleteItemsOlderThanDays} days failed. They are tried again next run.`,
        );
        logger.error(error);
      },
      now: (): Date => {
        return this.now();
      },
      deadline: data.deadline,
      timeBudgetMs: data.timeBudgetMs ?? OLDER_ROWS_PURGE_TIME_BUDGET_MS,
    });
  }
}
